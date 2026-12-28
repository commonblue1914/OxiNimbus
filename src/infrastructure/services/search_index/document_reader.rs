//! The text of a file, read where a hostile one can do no harm.
//!
//! Documents (PDF, Office, OpenDocument) go through third-party parsers. A
//! PDF whose form draws itself makes one recurse until the stack is gone,
//! and that ends the process whatever is caught in it; other files take
//! hours or all memory. So [`DocumentReader`] hands each to a helper process
//! (`helper_process.rs`): `oxicloud __read-document-text`, which runs
//! `text_extractor.rs` and nothing else. Plain text needs no parser and is
//! read here. The creation date of a PDF that only shows once the file is
//! unpacked comes the same way (`document_date_extractor.rs`): a small file
//! can unpack to any size.
//!
//! **Two kinds of failure.** A helper that crashes, or runs out of time or
//! memory, has shown what the document is: [`ExtractedText::Failed`], for
//! good. A helper that cannot be started has shown nothing: [`NotNow`], and
//! the caller comes back later. For [`START_PAUSE`] after that no other is
//! started, so a server that is out of processes is not asked for one per
//! file.

use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::breaker::Breaker;
use super::kept_text::KeptText;
use super::text_extractor::{self, ExtractedText};
use crate::infrastructure::services::document_date_extractor;
use crate::infrastructure::services::document_format::{self, DocumentFormat};
use crate::infrastructure::services::helper_process::{
    self, HelperLimits, HelperProcess, HelperRequest, HelperWording,
};

/// argv[1] that turns the server binary into the helper. Hidden: not a
/// command for people, so the CLI does not list it.
pub const SUBCOMMAND: &str = "__read-document-text";

/// How long one document may take. Large real ones take a few seconds.
const DEADLINE: Duration = Duration::from_secs(30);

/// Address space of one helper, as for secure view's
/// (`OXICLOUD_SECURE_VIEW_RENDER_MEMORY`), and more for an operator who
/// raised the size limit for documents.
const MEMORY_BYTES: u64 = 1024 * 1024 * 1024;
const MEMORY_PER_INPUT_BYTE: u64 = 32;

/// How much address space the helper's allocator (mimalloc) takes at a time.
/// Its own choice is 1 GiB, all at the start: then nothing would be left
/// under the limit for the stack to grow or a thread to start.
const HEAP_STEP: (&str, &str) = ("MIMALLOC_ARENA_RESERVE", "64MiB");

/// No helper is started for this long after one could not be.
const START_PAUSE: Duration = Duration::from_secs(30);

/// What the answer may hold besides the text.
const MAX_HEADER_BYTES: u64 = 4096;

/// The document was not read, for no fault of its own. Nothing may be
/// recorded about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotNow;

/// The request line. Every field is set by the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ReadRequest {
    wanted: Wanted,
    max_text_bytes: u64,
    max_input_bytes: u64,
    memory_bytes: u64,
    cpu_seconds: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Wanted {
    TextOf(DocumentFormat),
    /// RFC 3339, or nothing.
    PdfCreationDate,
}

impl HelperRequest for ReadRequest {
    fn limits(&self) -> HelperLimits {
        HelperLimits {
            max_input_bytes: self.max_input_bytes,
            memory_bytes: self.memory_bytes,
            cpu_seconds: self.cpu_seconds,
        }
    }
}

/// The first line of the answer. The text follows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
enum AnswerHeader {
    Text { cut_off: bool },
    Empty,
    Failed { reason: String },
}

/// The helper's `main`. Returns the exit code.
pub fn run() -> i32 {
    helper_process::serve(
        HelperWording {
            too_large: "the document is larger than announced",
            panicked: "the parser panicked",
        },
        |request: &ReadRequest, content| {
            // The PDF parser spreads its work over a thread per core. One
            // document gets one core, and no address space for their stacks.
            let _ = rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .use_current_thread()
                .build_global();
            let max_text_bytes = usize::try_from(request.max_text_bytes).unwrap_or(usize::MAX);
            write_answer(match request.wanted {
                Wanted::TextOf(format) => text_extractor::extract(format, &content, max_text_bytes),
                Wanted::PdfCreationDate => {
                    match document_date_extractor::date_in_pdf_objects(&content) {
                        Some(date) => ExtractedText::Text(KeptText {
                            text: date.to_rfc3339(),
                            cut_off: false,
                        }),
                        None => ExtractedText::Empty,
                    }
                }
            })
        },
    )
}

fn write_answer(read: ExtractedText) -> Result<Vec<u8>, String> {
    let (header, text) = match read {
        ExtractedText::Text(kept) => (
            AnswerHeader::Text {
                cut_off: kept.cut_off,
            },
            kept.text,
        ),
        ExtractedText::Empty | ExtractedText::Unsupported => (AnswerHeader::Empty, String::new()),
        ExtractedText::Failed(reason) => (
            AnswerHeader::Failed {
                reason: reason.chars().take(200).collect(),
            },
            String::new(),
        ),
    };
    let mut answer = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    answer.push(b'\n');
    answer.extend_from_slice(text.as_bytes());
    Ok(answer)
}

/// `None`: not an answer of this helper.
fn read_answer(mut answer: Vec<u8>) -> Option<ExtractedText> {
    let end = answer.iter().position(|&b| b == b'\n')?;
    let header: AnswerHeader = serde_json::from_slice(&answer[..end]).ok()?;
    Some(match header {
        AnswerHeader::Text { cut_off } => {
            answer.drain(..=end);
            ExtractedText::Text(KeptText {
                text: String::from_utf8(answer).ok()?,
                cut_off,
            })
        }
        AnswerHeader::Empty => ExtractedText::Empty,
        AnswerHeader::Failed { reason } => ExtractedText::Failed(reason),
    })
}

/// Reads files for the server, one helper per document. How many at once is
/// the caller's to limit.
pub struct DocumentReader {
    helper: HelperProcess,
    deadline: Duration,
    starting: Breaker,
}

impl Default for DocumentReader {
    fn default() -> Self {
        Self::with_helper(HelperProcess::new(SUBCOMMAND), DEADLINE)
    }
}

impl DocumentReader {
    /// With another program or deadline: tests start the server binary from
    /// a test binary, or a stand-in that misbehaves.
    pub fn with_helper(helper: HelperProcess, deadline: Duration) -> Self {
        Self {
            helper: helper.env(HEAP_STEP.0, HEAP_STEP.1),
            deadline,
            starting: Breaker::new(START_PAUSE),
        }
    }

    /// Whether [`read`](Self::read) can be asked for this file now. `false`:
    /// no helper could be started a moment ago, so do not fetch the content
    /// for nothing.
    pub fn is_ready_for(&self, name: &str, mime: &str) -> bool {
        document_format::classify(name, mime) == Some(DocumentFormat::Plain)
            || self.starting.lets_through()
    }

    /// The text of one file, at most `max_text_bytes` of it.
    pub async fn read(
        &self,
        name: &str,
        mime: &str,
        content: Bytes,
        max_text_bytes: usize,
    ) -> Result<ExtractedText, NotNow> {
        let Some(format) = document_format::classify(name, mime) else {
            return Ok(ExtractedText::Unsupported);
        };
        if format == DocumentFormat::Plain {
            return tokio::task::spawn_blocking(move || {
                text_extractor::extract(format, &content, max_text_bytes)
            })
            .await
            // Only when the runtime is shutting down.
            .map_err(|_| NotNow);
        }
        self.ask(Wanted::TextOf(format), content, max_text_bytes)
            .await
    }

    /// The creation date a PDF claims, wherever in the file it is. `None`
    /// also for a file that cannot be read.
    pub async fn pdf_creation_date(&self, content: Bytes) -> Result<Option<DateTime<Utc>>, NotNow> {
        let read = self.ask(Wanted::PdfCreationDate, content, 0).await?;
        Ok(match read {
            ExtractedText::Text(date) => DateTime::parse_from_rfc3339(&date.text)
                .ok()
                .map(|date| date.to_utc()),
            _ => None,
        })
    }

    async fn ask(
        &self,
        wanted: Wanted,
        content: Bytes,
        max_text_bytes: usize,
    ) -> Result<ExtractedText, NotNow> {
        if !self.starting.lets_through() {
            return Err(NotNow);
        }
        let size = content.len() as u64;
        let request = ReadRequest {
            wanted,
            max_text_bytes: max_text_bytes as u64,
            max_input_bytes: size,
            memory_bytes: MEMORY_BYTES.max(size.saturating_mul(MEMORY_PER_INPUT_BYTE)),
            cpu_seconds: self.deadline.as_secs().max(1),
        };
        let max_answer = request.max_text_bytes.saturating_add(MAX_HEADER_BYTES);
        let trouble = match self
            .helper
            .ask(&request, content, self.deadline, max_answer)
            .await
        {
            Ok(answer) => match read_answer(answer) {
                Some(read) => return Ok(read),
                None => "the helper's answer is not one".to_owned(),
            },
            Err(failure) if failure.is_the_files_fault() => {
                return Ok(ExtractedText::Failed(failure.to_string()));
            }
            Err(failure) => failure.to_string(),
        };
        if self.starting.trip() {
            tracing::error!(
                program = %self.helper.program().display(),
                "documents cannot be read, those that need it wait (next try in {} s): {trouble}",
                START_PAUSE.as_secs()
            );
        }
        Err(NotNow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The request is a wire contract between two builds of the same binary;
    // an unknown field means they differ, and is refused.
    #[test]
    fn the_request_line_round_trips_and_refuses_unknown_fields() {
        let request = ReadRequest {
            wanted: Wanted::TextOf(DocumentFormat::Xlsx),
            max_text_bytes: 1,
            max_input_bytes: 2,
            memory_bytes: 3,
            cpu_seconds: 4,
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<ReadRequest>(&line).unwrap(), request);
        let extra = line.replacen('{', "{\"shell\":\"x\",", 1);
        assert!(serde_json::from_str::<ReadRequest>(&extra).is_err());
    }

    // Guards the cut flag and the line breaks on their way out of the helper.
    #[test]
    fn every_outcome_survives_the_way_back() {
        for read in [
            ExtractedText::Text(KeptText {
                text: "first\nsecond\tcell".into(),
                cut_off: true,
            }),
            ExtractedText::Text(KeptText {
                text: "ü".into(),
                cut_off: false,
            }),
            ExtractedText::Empty,
            ExtractedText::Failed("no\nway".into()),
        ] {
            let answer = write_answer(read.clone()).unwrap();
            assert_eq!(read_answer(answer), Some(read));
        }
        assert_eq!(read_answer(b"Hello, world".to_vec()), None);
        assert_eq!(read_answer(b"Hello\nworld".to_vec()), None);
    }

    fn reader(script: &str) -> DocumentReader {
        DocumentReader::with_helper(
            HelperProcess::with_command("/bin/sh", ["-c", script]),
            Duration::from_millis(500),
        )
    }

    async fn read_pdf(reader: &DocumentReader) -> Result<ExtractedText, NotNow> {
        reader
            .read(
                "a.pdf",
                "application/pdf",
                Bytes::from_static(b"%PDF-1.4"),
                1024,
            )
            .await
    }

    // Guards the worker's queue: a document that takes for ever is a failure
    // of the document, recorded once and not tried again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_document_past_the_deadline_or_that_crashes_its_helper_has_failed() {
        for script in ["exec /bin/sleep 60", "kill -SEGV $$"] {
            let reader = reader(script);
            assert!(
                matches!(read_pdf(&reader).await, Ok(ExtractedText::Failed(_))),
                "{script}"
            );
            assert!(reader.is_ready_for("a.pdf", "application/pdf"));
        }
    }

    // Guards documents against a server that is out of processes, being
    // stopped or half upgraded: none of that may be written down as "this
    // document cannot be read". Plain text goes on meanwhile.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_helper_that_cannot_start_says_nothing_about_the_document() {
        let missing = DocumentReader::with_helper(
            HelperProcess::with_command("/nonexistent/oxicloud", [SUBCOMMAND]),
            DEADLINE,
        );
        for reader in [
            missing,
            reader("kill -TERM $$"),
            reader("exit 3"),
            reader("echo Hello from another program"),
        ] {
            assert!(reader.is_ready_for("a.pdf", "application/pdf"));
            assert_eq!(read_pdf(&reader).await, Err(NotNow));
            // Not asked again for every document that is waiting.
            assert!(!reader.is_ready_for("a.pdf", "application/pdf"));
            assert_eq!(read_pdf(&reader).await, Err(NotNow));

            assert!(reader.is_ready_for("a.txt", "text/plain"));
            let text = reader
                .read("a.txt", "text/plain", Bytes::from_static(b"still here"), 99)
                .await;
            assert!(matches!(text, Ok(ExtractedText::Text(t)) if t.text == "still here"));
        }
    }
}
