//! A file's text for AI apps ([`AiFileTextPort`]).
//!
//! Plain text is handed out as it is stored. For documents it is what
//! search kept of them (`storage.blob_extracted_text`); a document nobody
//! read yet is read here, in a helper process (`document_reader.rs`).
//!
//! **When data protection decides** (`judged_only`), nothing leaves that it
//! did not read. The kept text goes out, and only if the verdict is newer
//! than it, so that it is the text the verdict is about. Plain text goes out
//! as it is stored only when the kept text is all of it.
//!
//! **Reading takes turns.** A document can take a core for half a minute, so
//! at most [`READERS`] are read at a time and one per person. A turn lasts
//! until the work has ended, also when nobody waits for it any more: an app
//! that asks and hangs up does not get more than its share. The text is not
//! stored, because storing is the indexing worker's
//! (`content_index_worker.rs`), but the last ones are remembered for a few
//! minutes, so that the parts of one long document are read once.
//!
//! Everything is looked up by the content hash the caller was cleared for,
//! so a save in between cannot change what is handed out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use sqlx::PgPool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::application::ports::ai_connector_ports::{AiFileText, AiFileTextPort};
use crate::application::ports::comment_ports::{FileHead, FileTextPort};
use crate::application::services::suggestion_text;
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantId;
use crate::infrastructure::repositories::pg::pg_error;
use crate::infrastructure::services::blob_handler::BlobHandler;
use crate::infrastructure::services::document_format::{self, DocumentFormat};
use crate::infrastructure::services::search_index::content_index_worker::stored_text;
use crate::infrastructure::services::search_index::document_reader::{DocumentReader, NotNow};
use crate::infrastructure::services::search_index::kept_text::{self, KeptText};
use crate::infrastructure::services::search_index::plain_text;
use crate::infrastructure::services::search_index::text_extractor::{self, ExtractedText};

/// Largest plain-text file read as it is. Bigger ones still have the first
/// part search keeps of them.
const MAX_PLAIN_BYTES: u64 = 4 * 1024 * 1024;

/// Documents read here at the same time: each may be the size of the
/// indexing limit in memory, and take a core for seconds.
const READERS: usize = 2;

/// How long to wait for a turn.
const TURN_WAIT: Duration = Duration::from_secs(5);

/// What the remembered texts may take in memory, and for how long one is.
const REMEMBERED_BYTES: u64 = 32 * 1024 * 1024;
const REMEMBERED_FOR: Duration = Duration::from_secs(5 * 60);

/// What search kept of a content.
#[derive(Debug, Clone)]
enum Kept {
    Text {
        text: KeptText,
        /// Data protection's verdict on this content is about this text.
        judged: bool,
    },
    Empty,
    TooLarge,
    Unreadable,
}

/// Where contents and kept texts come from.
#[async_trait]
trait Shelf: Send + Sync + 'static {
    /// `None`: not read yet.
    async fn kept(&self, hash: &str) -> Result<Option<Kept>, DomainError>;
    async fn content(&self, hash: &str) -> Result<Bytes, DomainError>;
}

struct StoredTexts {
    blobs: Arc<BlobHandler>,
    pool: Arc<PgPool>,
    max_text_bytes: usize,
}

#[async_trait]
impl Shelf for StoredTexts {
    async fn kept(&self, hash: &str) -> Result<Option<Kept>, DomainError> {
        // The worker stores a text and then records the verdict on it, so an
        // older verdict, or "unreadable", is about something else.
        type Row = (Option<String>, Option<bool>, String, bool);
        let row: Option<Row> = sqlx::query_as(
            "SELECT b.text, b.cut_off, b.status,
                    EXISTS (SELECT 1 FROM storage.dlp_content_verdicts v
                             WHERE v.tenant_id = b.tenant_id
                               AND v.blob_hash = b.blob_hash
                               AND v.status <> 'unreadable'
                               AND v.scanned_at >= b.extracted_at)
               FROM storage.blob_extracted_text b
              WHERE b.tenant_id = auth.current_tenant_id() AND b.blob_hash = $1",
        )
        .bind(hash)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            if pg_error::is_transient(&e) {
                DomainError::transient_backend("AiFileText", format!("Database unavailable: {e}"))
            } else {
                DomainError::database_error(format!("extracted text read: {e}"))
            }
        })?;
        Ok(row.map(
            |(text, cut_off, status, judged)| match (status.as_str(), text) {
                ("ok", Some(text)) if !text.is_empty() => Kept::Text {
                    text: stored_text(text, cut_off, self.max_text_bytes),
                    judged,
                },
                ("ok" | "empty", _) => Kept::Empty,
                ("too_large", _) => Kept::TooLarge,
                _ => Kept::Unreadable,
            },
        ))
    }

    async fn content(&self, hash: &str) -> Result<Bytes, DomainError> {
        self.blobs.read_blob_bytes(hash).await
    }
}

// ── Turns ──────────────────────────────────────────────────────────────

/// Who reads a document now.
struct Turns {
    readers: Arc<Semaphore>,
    /// One turn per person. Entries nobody holds or waits for are dropped.
    people: Mutex<HashMap<Uuid, Weak<Semaphore>>>,
    wait: Duration,
}

/// The right to read one document, until dropped.
struct Turn {
    _person: OwnedSemaphorePermit,
    _reader: OwnedSemaphorePermit,
}

impl Turns {
    fn new(readers: usize, wait: Duration) -> Self {
        Self {
            readers: Arc::new(Semaphore::new(readers)),
            people: Mutex::new(HashMap::new()),
            wait,
        }
    }

    /// `None`: no turn came up in time.
    async fn take(&self, person: Uuid) -> Option<Turn> {
        let own = {
            let mut people = self.people.lock().unwrap_or_else(|p| p.into_inner());
            people.retain(|_, own| own.strong_count() > 0);
            people
                .get(&person)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let own = Arc::new(Semaphore::new(1));
                    people.insert(person, Arc::downgrade(&own));
                    own
                })
        };
        // The person's own first: whoever asks for ten documents waits in
        // their own line, not in everybody's.
        let turn = async {
            Some(Turn {
                _person: own.acquire_owned().await.ok()?,
                _reader: self.readers.clone().acquire_owned().await.ok()?,
            })
        };
        tokio::time::timeout(self.wait, turn).await.ok().flatten()
    }
}

// ── The reader ─────────────────────────────────────────────────────────

/// Which text of a content is remembered. The same bytes read differently
/// under another name, so how they were read is part of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextKey {
    tenant: TenantId,
    content_hash: String,
    read_as: ReadAs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ReadAs {
    /// Plain text with everything in it.
    Stored,
    Document(DocumentFormat),
}

pub struct AiTextReader {
    files: Arc<dyn FileTextPort>,
    shelf: Arc<dyn Shelf>,
    documents: Arc<DocumentReader>,
    /// The indexing worker's limits (`ContentSearchConfig`).
    max_file_bytes: u64,
    max_text_bytes: usize,
    turns: Turns,
    remembered: moka::sync::Cache<TextKey, AiFileText>,
}

impl AiTextReader {
    pub fn new(
        files: Arc<dyn FileTextPort>,
        blobs: Arc<BlobHandler>,
        pool: Arc<PgPool>,
        max_file_bytes: u64,
        max_text_bytes: usize,
    ) -> Self {
        Self::with_parts(
            files,
            Arc::new(StoredTexts {
                blobs,
                pool,
                max_text_bytes,
            }),
            DocumentReader::default(),
            Turns::new(READERS, TURN_WAIT),
            max_file_bytes,
            max_text_bytes,
        )
    }

    fn with_parts(
        files: Arc<dyn FileTextPort>,
        shelf: Arc<dyn Shelf>,
        documents: DocumentReader,
        turns: Turns,
        max_file_bytes: u64,
        max_text_bytes: usize,
    ) -> Self {
        Self {
            files,
            shelf,
            documents: Arc::new(documents),
            max_file_bytes,
            max_text_bytes,
            turns,
            remembered: moka::sync::Cache::builder()
                .max_capacity(REMEMBERED_BYTES)
                .weigher(|key: &TextKey, text: &AiFileText| {
                    let text = match text {
                        AiFileText::Text { text, .. } => text.len(),
                        _ => 0,
                    };
                    (size_of::<TextKey>() + key.content_hash.len() + text) as u32
                })
                .time_to_live(REMEMBERED_FOR)
                // The last ones, not the most popular: the next part of a
                // document is asked for right after the first.
                .eviction_policy(moka::policy::EvictionPolicy::lru())
                .build(),
        }
    }

    /// `None` when the work runs for no tenant: then nothing is remembered.
    fn key(&self, content_hash: &str, read_as: ReadAs) -> Option<TextKey> {
        Some(TextKey {
            tenant: tenant_context::current()?,
            content_hash: content_hash.to_owned(),
            read_as,
        })
    }

    fn recall(&self, key: &Option<TextKey>) -> Option<AiFileText> {
        self.remembered.get(key.as_ref()?)
    }

    /// A plain-text file with all its white space, or `None`: it is another
    /// kind of file, too large for that, or no text after all.
    async fn as_stored(&self, head: &FileHead) -> Result<Option<String>, DomainError> {
        if !suggestion_text::is_text_file(&head.name, &head.mime_type)
            || head.size > MAX_PLAIN_BYTES
        {
            return Ok(None);
        }
        let key = self.key(&head.content_hash, ReadAs::Stored);
        if let Some(AiFileText::Text { text, .. }) = self.recall(&key) {
            return Ok(Some(text));
        }
        let content = self.shelf.content(&head.content_hash).await?;
        let Some(text) = plain_text::decode(&content) else {
            return Ok(None);
        };
        if let Some(key) = key {
            self.remembered.insert(
                key,
                AiFileText::Text {
                    text: text.clone(),
                    cut_off: false,
                },
            );
        }
        Ok(Some(text))
    }

    /// What data protection read of this content, or the file as it is
    /// stored when that is the same text.
    async fn judged(&self, head: &FileHead) -> Result<AiFileText, DomainError> {
        let (kept, judged) = match self.shelf.kept(&head.content_hash).await? {
            Some(Kept::Text { text, judged }) => (text, judged),
            Some(Kept::Empty) => return Ok(AiFileText::Empty),
            Some(Kept::TooLarge) => return Ok(AiFileText::TooLarge),
            Some(Kept::Unreadable) => return Ok(AiFileText::Unsupported),
            None if !text_extractor::supports(&head.name, &head.mime_type) => {
                return Ok(AiFileText::Unsupported);
            }
            None if head.size > self.max_file_bytes => return Ok(AiFileText::TooLarge),
            // The indexing worker gets to it soon.
            None => return Ok(AiFileText::Busy),
        };
        if !judged {
            return Ok(AiFileText::Busy);
        }
        if !kept.cut_off
            && let Some(text) = self.as_stored(head).await?
        {
            // Compared, not concluded from the flag: the same bytes may have
            // been read under another name, as another kind of file.
            let all = kept_text::keep(&text, kept.text.len()) == kept;
            return Ok(if all {
                AiFileText::Text {
                    text,
                    cut_off: false,
                }
            } else {
                AiFileText::Text {
                    text: kept.text,
                    cut_off: true,
                }
            });
        }
        Ok(AiFileText::Text {
            text: kept.text,
            cut_off: kept.cut_off,
        })
    }

    /// Read a document nobody read yet. The work goes on when the caller
    /// leaves, holding its turn, and whoever asks again finds the text.
    async fn read_now(
        &self,
        head: &FileHead,
        format: DocumentFormat,
        person: Uuid,
    ) -> Result<AiFileText, DomainError> {
        let key = self.key(&head.content_hash, ReadAs::Document(format));
        if let Some(text) = self.recall(&key) {
            return Ok(text);
        }
        if !self.documents.is_ready_for(&head.name, &head.mime_type) {
            return Ok(AiFileText::Busy);
        }
        let Some(turn) = self.turns.take(person).await else {
            return Ok(AiFileText::Busy);
        };
        // Read while this one waited.
        if let Some(text) = self.recall(&key) {
            return Ok(text);
        }

        let shelf = self.shelf.clone();
        let documents = self.documents.clone();
        let remembered = self.remembered.clone();
        let max_text_bytes = self.max_text_bytes;
        let head = head.clone();
        tenant_context::spawn(async move {
            let _turn = turn;
            let content = shelf.content(&head.content_hash).await?;
            let text = match documents
                .read(&head.name, &head.mime_type, content, max_text_bytes)
                .await
            {
                Ok(ExtractedText::Text(kept)) => AiFileText::Text {
                    text: kept.text,
                    cut_off: kept.cut_off,
                },
                Ok(ExtractedText::Empty) => AiFileText::Empty,
                Ok(ExtractedText::Unsupported | ExtractedText::Failed(_)) => {
                    AiFileText::Unsupported
                }
                Err(NotNow) => return Ok(AiFileText::Busy),
            };
            if let Some(key) = key {
                remembered.insert(key, text.clone());
            }
            Ok(text)
        })
        .await
        .map_err(|e| DomainError::internal_error("AiFileText", format!("reading: {e}")))?
    }
}

#[async_trait]
impl AiFileTextPort for AiTextReader {
    async fn head(&self, file_id: Uuid) -> Result<FileHead, DomainError> {
        self.files.head(file_id).await
    }

    async fn text(
        &self,
        head: &FileHead,
        person: Uuid,
        judged_only: bool,
    ) -> Result<AiFileText, DomainError> {
        if judged_only {
            return self.judged(head).await;
        }
        if let Some(text) = self.as_stored(head).await? {
            return Ok(if text.trim().is_empty() {
                AiFileText::Empty
            } else {
                AiFileText::Text {
                    text,
                    cut_off: false,
                }
            });
        }
        match self.shelf.kept(&head.content_hash).await? {
            Some(Kept::Text { text, .. }) => {
                return Ok(AiFileText::Text {
                    text: text.text,
                    cut_off: text.cut_off,
                });
            }
            Some(Kept::Empty) => return Ok(AiFileText::Empty),
            Some(Kept::TooLarge) => return Ok(AiFileText::TooLarge),
            Some(Kept::Unreadable) => return Ok(AiFileText::Unsupported),
            None => {}
        }
        let Some(format) = document_format::classify(&head.name, &head.mime_type) else {
            return Ok(AiFileText::Unsupported);
        };
        if head.size > self.max_file_bytes {
            return Ok(AiFileText::TooLarge);
        }
        self.read_now(head, format, person).await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::infrastructure::services::helper_process::HelperProcess;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PDF: &str = "application/pdf";

    struct NoFiles;

    #[async_trait]
    impl FileTextPort for NoFiles {
        async fn head(&self, _: Uuid) -> Result<FileHead, DomainError> {
            unreachable!("the caller has the head")
        }
        async fn read_text(&self, _: Uuid, _: &str, _: u64) -> Result<Option<String>, DomainError> {
            unreachable!()
        }
        async fn knows_content(&self, _: Uuid, _: &str) -> Result<bool, DomainError> {
            unreachable!()
        }
        async fn write_text(
            &self,
            _: Uuid,
            _: Uuid,
            _: String,
            _: &str,
        ) -> Result<String, DomainError> {
            unreachable!()
        }
    }

    /// Contents by hash. Handing one out takes a permit of `gate`, so a test
    /// decides how long reading takes.
    struct FakeShelf {
        kept: HashMap<&'static str, Kept>,
        contents: HashMap<&'static str, &'static [u8]>,
        gate: Semaphore,
        fetched: AtomicUsize,
    }

    #[async_trait]
    impl Shelf for FakeShelf {
        async fn kept(&self, hash: &str) -> Result<Option<Kept>, DomainError> {
            Ok(self.kept.get(hash).cloned())
        }
        async fn content(&self, hash: &str) -> Result<Bytes, DomainError> {
            self.fetched.fetch_add(1, Ordering::SeqCst);
            self.gate.acquire().await.expect("never closed").forget();
            Ok(Bytes::from_static(
                self.contents.get(hash).copied().unwrap_or(b"%PDF"),
            ))
        }
    }

    impl FakeShelf {
        fn new(permits: usize) -> Self {
            Self {
                kept: HashMap::new(),
                contents: HashMap::new(),
                gate: Semaphore::new(permits),
                fetched: AtomicUsize::new(0),
            }
        }

        fn fetched(&self) -> usize {
            self.fetched.load(Ordering::SeqCst)
        }
    }

    /// Documents "read" by a stand-in that says the same of each.
    fn reader(shelf: FakeShelf) -> (Arc<AiTextReader>, Arc<FakeShelf>) {
        let shelf = Arc::new(shelf);
        let script =
            r#"/bin/cat > /dev/null; echo '{"outcome":"text","cut_off":true}'; printf read"#;
        let reader = AiTextReader::with_parts(
            Arc::new(NoFiles),
            shelf.clone(),
            DocumentReader::with_helper(
                HelperProcess::with_command("/bin/sh", ["-c", script]),
                Duration::from_secs(20),
            ),
            Turns::new(2, Duration::from_millis(100)),
            1024,
            64,
        );
        (Arc::new(reader), shelf)
    }

    fn head(name: &str, mime_type: &str, hash: &str) -> FileHead {
        FileHead {
            id: Uuid::new_v4(),
            name: name.into(),
            mime_type: mime_type.into(),
            size: 100,
            content_hash: hash.into(),
            created_by: None,
            updated_by: None,
        }
    }

    fn text(text: &str, cut_off: bool) -> AiFileText {
        AiFileText::Text {
            text: text.into(),
            cut_off,
        }
    }

    async fn ask(reader: &AiTextReader, hash: &str, person: Uuid) -> AiFileText {
        reader
            .text(&head("a.pdf", PDF, hash), person, false)
            .await
            .unwrap()
    }

    /// Ask and leave before the document is read.
    async fn ask_and_leave(reader: &AiTextReader, hash: &str, person: Uuid) {
        let head = head("a.pdf", PDF, hash);
        let asked = reader.text(&head, person, false);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), asked)
                .await
                .is_err()
        );
    }

    // Guards the server's cores: an app that asks and hangs up must not get
    // a new reader each time while the last one still works.
    #[tokio::test]
    async fn a_turn_lasts_until_the_work_ends_not_until_the_caller_leaves() {
        let (reader, shelf) = reader(FakeShelf::new(0));
        let [ada, ben, eve] = [(); 3].map(|()| Uuid::new_v4());

        ask_and_leave(&reader, "one", ada).await;
        // One at a time per person, whichever document.
        assert_eq!(ask(&reader, "two", ada).await, AiFileText::Busy);
        // Another person has the other reader; then there is none left.
        ask_and_leave(&reader, "two", ben).await;
        assert_eq!(ask(&reader, "three", eve).await, AiFileText::Busy);
        assert_eq!(shelf.fetched(), 2);

        // The work went on without its callers: both texts are there, and
        // the turns are free again.
        shelf.gate.add_permits(3);
        assert_eq!(ask(&reader, "three", eve).await, text("read", true));
        assert_eq!(ask(&reader, "one", ada).await, text("read", true));
        assert_eq!(ask(&reader, "two", ada).await, text("read", true));
        assert_eq!(shelf.fetched(), 3);
    }

    // Guards the 100 ms above: waiting for a turn is worth it.
    #[tokio::test]
    async fn a_turn_that_comes_up_in_time_is_taken() {
        let turns = Turns::new(1, Duration::from_secs(20));
        let person = Uuid::new_v4();
        let first = turns.take(person).await.unwrap();
        let (second, ()) = tokio::join!(turns.take(person), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(first);
        });
        assert!(second.is_some());
        drop(second);
        // People who are done are forgotten.
        let _other = turns.take(Uuid::new_v4()).await.unwrap();
        assert_eq!(turns.people.lock().unwrap().len(), 1);
    }

    // Guards tenants from each other: knowing the hash of a document another
    // tenant has read must not bring its text, nor that it was read.
    #[tokio::test]
    async fn texts_are_remembered_per_tenant() {
        let (reader, shelf) = reader(FakeShelf::new(9));
        let person = Uuid::new_v4();
        for (tenant, fetched) in [(1, 1), (1, 1), (2, 2), (1, 2), (2, 2)] {
            let answer = tenant_context::scope(
                TenantId(Uuid::from_u128(tenant)),
                ask(&reader, "same", person),
            )
            .await;
            assert_eq!(answer, text("read", true));
            assert_eq!(shelf.fetched(), fetched);
        }
    }

    // Guards data protection: with it deciding, nothing goes out that it has
    // not read, and a part never passes for the whole.
    #[tokio::test]
    async fn only_what_data_protection_read_goes_out_when_it_decides() {
        let kept = |text: &str, cut_off, judged| Kept::Text {
            text: KeptText {
                text: text.into(),
                cut_off,
            },
            judged,
        };
        let mut shelf = FakeShelf::new(99);
        shelf.contents = HashMap::from([
            ("whole", b"one\n\n  two".as_slice()),
            ("cut", b"one\n\n  two and a card number".as_slice()),
            ("other", b"one\n\n  two and a card number".as_slice()),
        ]);
        shelf.kept = HashMap::from([
            ("whole", kept("one\ntwo", false, true)),
            ("cut", kept("one\ntwo", true, true)),
            // Says that it is all, and is not: these bytes were read under
            // the name of another kind of file.
            ("other", kept("one\ntwo", false, true)),
            ("document", kept("a page", false, true)),
            ("long document", kept("a page", true, true)),
            // The verdict is about an earlier text, or there is none.
            ("unjudged", kept("one\ntwo", false, false)),
            ("nothing in it", Kept::Empty),
        ]);
        let (reader, shelf) = reader(shelf);
        for (name, hash, answer) in [
            ("a.txt", "whole", text("one\n\n  two", false)),
            ("a.txt", "cut", text("one\ntwo", true)),
            ("a.txt", "other", text("one\ntwo", true)),
            ("a.txt", "unjudged", AiFileText::Busy),
            ("a.txt", "not read yet", AiFileText::Busy),
            ("a.pdf", "document", text("a page", false)),
            ("a.pdf", "long document", text("a page", true)),
            ("a.pdf", "unjudged", AiFileText::Busy),
            ("a.pdf", "not read yet", AiFileText::Busy),
            ("a.pdf", "nothing in it", AiFileText::Empty),
            ("a.exe", "not read yet", AiFileText::Unsupported),
        ] {
            let mime = if name == "a.pdf" { PDF } else { "" };
            let got = reader
                .text(&head(name, mime, hash), Uuid::new_v4(), true)
                .await
                .unwrap();
            assert_eq!(got, answer, "{name} {hash}");
        }
        // Not asked for: the content of a document, or of a file it knows to
        // have only a part of.
        assert_eq!(shelf.fetched(), 2);
    }

    // Guards the same file with data protection off: all of it, line for
    // line, in whatever encoding it is stored.
    #[tokio::test]
    async fn plain_text_goes_out_as_it_is_stored() {
        let mut shelf = FakeShelf::new(9);
        shelf.contents = HashMap::from([
            ("utf-8", b"a:\n    b: 1\n".as_slice()),
            ("windows", b"Gr\xfc\xdfe\r\n".as_slice()),
            ("utf-16", b"\xff\xfeh\0i\0".as_slice()),
            ("blank", b" \n".as_slice()),
        ]);
        let (reader, shelf) = reader(shelf);
        let person = Uuid::new_v4();
        for (hash, answer) in [
            ("utf-8", text("a:\n    b: 1\n", false)),
            ("windows", text("Grüße\r\n", false)),
            ("utf-16", text("hi", false)),
            ("blank", AiFileText::Empty),
            // The next part of the same file.
            ("utf-8", text("a:\n    b: 1\n", false)),
        ] {
            let got = reader
                .text(&head("a.yaml", "text/plain", hash), person, false)
                .await
                .unwrap();
            assert_eq!(got, answer, "{hash}");
        }
        assert_eq!(shelf.fetched(), 4);
    }
}

#[cfg(feature = "integration_tests")]
#[allow(dead_code, unused_imports)]
mod integration_tests {
    use super::*;
    use crate::integration_test_support::test_db_url;

    // Guards the SQL behind the barrier: a verdict counts only for the text
    // it was made from, and an unknown cut near the limit counts as cut.
    #[tokio::test]
    async fn a_verdict_counts_for_the_text_it_is_about() {
        let pool = Arc::new(PgPool::connect(&test_db_url()).await.unwrap());
        let texts = StoredTexts {
            blobs: Arc::new(BlobHandler::new_for_test(pool.clone())),
            pool: pool.clone(),
            max_text_bytes: 10,
        };
        let hash = format!("rust-test-{}", Uuid::new_v4().simple());
        assert!(texts.kept(&hash).await.unwrap().is_none());

        let seen = async || match texts.kept(&hash).await.unwrap() {
            Some(Kept::Text { text, judged }) => (text.text, text.cut_off, judged),
            other => panic!("expected a text, got {other:?}"),
        };
        sqlx::query(
            "INSERT INTO storage.blob_extracted_text
                    (blob_hash, text, status, extractor, extracted_at)
             VALUES ($1, 'nine char', 'ok', 'test', now() - interval '1 hour')",
        )
        .bind(&hash)
        .execute(pool.as_ref())
        .await
        .unwrap();
        assert_eq!(seen().await, ("nine char".into(), true, false));

        for (age, status, judged) in [
            ("2 hours", "clean", false),
            ("0 hours", "clean", true),
            ("0 hours", "matched", true),
            ("0 hours", "unreadable", false),
        ] {
            sqlx::query(
                "INSERT INTO storage.dlp_content_verdicts
                        (blob_hash, policy_version, status, scanned_at)
                 VALUES ($1, 1, $2, now() - $3::interval)
                 ON CONFLICT (tenant_id, blob_hash) DO UPDATE
                    SET status = EXCLUDED.status, scanned_at = EXCLUDED.scanned_at",
            )
            .bind(&hash)
            .bind(status)
            .bind(age)
            .execute(pool.as_ref())
            .await
            .unwrap();
            assert_eq!(seen().await.2, judged, "{age} {status}");
        }

        sqlx::query("UPDATE storage.blob_extracted_text SET cut_off = false WHERE blob_hash = $1")
            .bind(&hash)
            .execute(pool.as_ref())
            .await
            .unwrap();
        assert!(!seen().await.1);

        for cleanup in [
            "DELETE FROM storage.blob_extracted_text WHERE blob_hash = $1",
            "DELETE FROM storage.dlp_content_verdicts WHERE blob_hash = $1",
        ] {
            sqlx::query(cleanup)
                .bind(&hash)
                .execute(pool.as_ref())
                .await
                .unwrap();
        }
    }
}
