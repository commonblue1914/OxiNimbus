//! The helper process that draws secure-view pages:
//! `oxicloud __secure-view-render`, started by [`super::ProcessPageRenderer`]
//! and nothing else. `main` hands over to [`run`] before it reads any
//! configuration, starts a runtime or opens a socket.
//!
//! **Protocol.** On stdin, one JSON line ([`HelperRequest`], written by the
//! server, so trusted) and then the file's bytes until end of input
//! (untrusted). On stdout, the answer: the page count in decimal, or the
//! PNG. The exit code says how it went ([`EXIT_OK`], [`EXIT_CANNOT_DRAW`]
//! with the reason on stderr, anything else a failure). Nothing goes on the
//! command line, so neither the watermark nor anything else shows in `ps`.
//!
//! **Limits, set before the file is read.** Address space and CPU time as
//! the server asks, no file may be written (`RLIMIT_FSIZE` 0), no core
//! dump, and a few file descriptors. A file that needs more is killed by
//! the kernel, which the server reports as "cannot be drawn". The server
//! also clears the environment and enforces a wall-clock timeout.

use std::io::{BufRead, Read, Write};

use serde::{Deserialize, Serialize};

use crate::application::ports::secure_view_ports::ViewKind;

use super::render;

/// argv[1] that turns the server binary into the helper. Hidden: not a
/// command for people, so the CLI does not list it.
pub const SUBCOMMAND: &str = "__secure-view-render";

pub const EXIT_OK: i32 = 0;
/// The file cannot be drawn; the reason is the first line of stderr.
pub const EXIT_CANNOT_DRAW: i32 = 2;
/// The server sent something the helper does not understand.
pub const EXIT_BAD_REQUEST: i32 = 3;

/// The request line. Every field is set by the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HelperRequest {
    pub op: HelperOp,
    pub kind: HelperKind,
    /// 1-based; ignored for `count`.
    pub page: u32,
    pub max_side: u32,
    pub watermark: Vec<String>,
    /// Bytes of input the helper will read at most; more is refused.
    pub max_input_bytes: u64,
    /// `RLIMIT_AS`.
    pub memory_bytes: u64,
    /// `RLIMIT_CPU`, seconds.
    pub cpu_seconds: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HelperOp {
    Count,
    Render,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HelperKind {
    Image,
    Pdf,
}

impl From<ViewKind> for HelperKind {
    fn from(kind: ViewKind) -> Self {
        match kind {
            ViewKind::Image => Self::Image,
            ViewKind::Pdf => Self::Pdf,
        }
    }
}

impl From<HelperKind> for ViewKind {
    fn from(kind: HelperKind) -> Self {
        match kind {
            HelperKind::Image => Self::Image,
            HelperKind::Pdf => Self::Pdf,
        }
    }
}

/// The request line is short; anything longer is not from the server.
const MAX_REQUEST_LINE: u64 = 64 * 1024;

/// The helper's `main`. Returns the exit code.
pub fn run() -> i32 {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();

    let mut line = String::new();
    if (&mut input)
        .take(MAX_REQUEST_LINE)
        .read_line(&mut line)
        .is_err()
    {
        return fail(EXIT_BAD_REQUEST, "unreadable request");
    }
    let request: HelperRequest = match serde_json::from_str(line.trim_end()) {
        Ok(r) => r,
        Err(_) => return fail(EXIT_BAD_REQUEST, "malformed request"),
    };

    if let Err(e) = limit_self(&request) {
        return fail(EXIT_BAD_REQUEST, &format!("cannot set limits: {e}"));
    }

    let mut content = Vec::new();
    match (&mut input)
        .take(request.max_input_bytes.saturating_add(1))
        .read_to_end(&mut content)
    {
        Ok(_) if content.len() as u64 > request.max_input_bytes => {
            return fail(EXIT_CANNOT_DRAW, "the file is too large to view");
        }
        Ok(_) => {}
        Err(_) => return fail(EXIT_BAD_REQUEST, "unreadable content"),
    }

    // A decoder that panics on a malformed file is a file that cannot be
    // drawn, not a crash to report.
    let outcome = std::panic::catch_unwind(move || answer(&request, content));
    let answer = match outcome {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(render::CannotDraw(reason))) => return fail(EXIT_CANNOT_DRAW, &reason),
        Err(_) => return fail(EXIT_CANNOT_DRAW, "the file could not be drawn"),
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if out.write_all(&answer).and_then(|()| out.flush()).is_err() {
        return EXIT_BAD_REQUEST;
    }
    EXIT_OK
}

fn answer(request: &HelperRequest, content: Vec<u8>) -> Result<Vec<u8>, render::CannotDraw> {
    let kind = ViewKind::from(request.kind);
    match request.op {
        HelperOp::Count => render::page_count(kind, content).map(|n| n.to_string().into_bytes()),
        HelperOp::Render => render::render_page(
            kind,
            content,
            request.page,
            request.max_side,
            &request.watermark,
        ),
    }
}

fn fail(code: i32, reason: &str) -> i32 {
    // One line, so the server can show it.
    let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
    let _ = writeln!(std::io::stderr(), "{reason}");
    code
}

#[cfg(unix)]
fn limit_self(request: &HelperRequest) -> std::io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    let set = |resource, value: u64| {
        setrlimit(
            resource,
            Rlimit {
                current: Some(value),
                maximum: Some(value),
            },
        )
        .map_err(std::io::Error::from)
    };
    set(Resource::As, request.memory_bytes)?;
    // The soft limit sends SIGXCPU; one second later the hard one kills.
    setrlimit(
        Resource::Cpu,
        Rlimit {
            current: Some(request.cpu_seconds),
            maximum: Some(request.cpu_seconds.saturating_add(1)),
        },
    )
    .map_err(std::io::Error::from)?;
    set(Resource::Fsize, 0)?;
    set(Resource::Core, 0)?;
    // stdin, stdout, stderr, and room for what the runtime opens itself.
    set(Resource::Nofile, 16)?;
    Ok(())
}

#[cfg(not(unix))]
fn limit_self(_request: &HelperRequest) -> std::io::Result<()> {
    // Only the wall-clock timeout and the separate process protect the
    // server here; OxiNimbus ships for Linux.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The request is a wire contract between two builds of the same
    // binary; an unknown field means they differ, and is refused.
    #[test]
    fn the_request_line_round_trips_and_refuses_unknown_fields() {
        let request = HelperRequest {
            op: HelperOp::Render,
            kind: HelperKind::Pdf,
            page: 3,
            max_side: 1600,
            watermark: vec!["a".into()],
            max_input_bytes: 10,
            memory_bytes: 1 << 30,
            cpu_seconds: 20,
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(
            serde_json::from_str::<HelperRequest>(&line).unwrap(),
            request
        );
        let extra = line.replacen('{', "{\"shell\":\"x\",", 1);
        assert!(serde_json::from_str::<HelperRequest>(&extra).is_err());
    }
}
