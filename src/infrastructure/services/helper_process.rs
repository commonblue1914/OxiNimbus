//! Reading untrusted files in a process of their own.
//!
//! The parsers for PDF, Office files and pictures take whatever people
//! upload. A broken or hostile file can make one run out of stack, memory
//! or time, and a stack overflow or a failed allocation ends the whole
//! process. So the server starts a copy of its own binary under a hidden
//! first argument and hands the file to that: the worst a file can do is
//! end its own helper.
//!
//! Two helpers use this: secure view's page drawing (`secure_view/child.rs`)
//! and the text of documents (`search_index/document_reader.rs`). `main`
//! asks [`run_if_asked`] before it reads any configuration, starts a
//! runtime or opens a socket.
//!
//! **Protocol.** On stdin, one JSON line (the request, written by the
//! server, so trusted) and then the file's bytes until end of input
//! (untrusted). On stdout, the answer. The exit code says how it went:
//! [`EXIT_OK`], [`EXIT_REFUSED`] with the reason on stderr, anything else a
//! failure. Nothing goes on the command line, so nothing shows in `ps`.
//!
//! **Limits.** The helper limits itself before it reads the file: address
//! space and CPU time as the request says, no file may be written, no core
//! dump, and a few file descriptors. The server clears its environment (it
//! never sees the database URL or any secret), stops it at a wall-clock
//! deadline and caps what it may answer. On Linux the helper also offers
//! itself first when the machine or the container runs out of memory before
//! it reaches its own limit, so that the kernel does not take the server.

use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::infrastructure::services::search_index::document_reader;
use crate::infrastructure::services::secure_view;

pub const EXIT_OK: i32 = 0;
/// The file is refused; the reason is the first line of stderr.
pub const EXIT_REFUSED: i32 = 2;
/// The server sent something the helper does not understand.
pub const EXIT_BAD_REQUEST: i32 = 3;

/// What Rust exits with after a panic nothing caught.
const EXIT_PANICKED: i32 = 101;

/// The request line is short; anything longer is not from the server.
const MAX_REQUEST_LINE: u64 = 64 * 1024;
/// The most of the helper's stderr kept for the reason and the log.
const MAX_STDERR_BYTES: u64 = 4096;

/// If this process was started as a helper, do that work and return the
/// exit code.
pub fn run_if_asked() -> Option<i32> {
    let asked = std::env::args_os().nth(1)?;
    if asked == secure_view::child::SUBCOMMAND {
        Some(secure_view::child::run())
    } else if asked == document_reader::SUBCOMMAND {
        Some(document_reader::run())
    } else {
        None
    }
}

// ── The server's side ──────────────────────────────────────────────────

/// Why a helper gave no answer.
#[derive(Debug)]
pub enum HelperFailure {
    /// It could not be started.
    NotStarted(std::io::Error),
    /// It ran past the deadline and was killed.
    TimedOut,
    /// It refused the file, for this reason (may be empty).
    Refused(String),
    /// It ended without an answer: killed by a limit, a crash, or a program
    /// that is not the helper.
    Died {
        status: ExitStatus,
        reason: String,
    },
    AnsweredTooMuch,
    /// The server lost track of it.
    Lost(std::io::Error),
}

impl HelperFailure {
    /// Whether the file is to blame, so that asking again would end the
    /// same way. `false`: nothing was learned about the file.
    pub fn is_the_files_fault(&self) -> bool {
        match self {
            Self::TimedOut | Self::Refused(_) | Self::AnsweredTooMuch => true,
            Self::NotStarted(_) | Self::Lost(_) => false,
            Self::Died { status, .. } => match status.code() {
                Some(code) => code == EXIT_PANICKED,
                None => !stopped_from_outside(status),
            },
        }
    }
}

impl std::fmt::Display for HelperFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotStarted(e) => write!(f, "cannot start the helper: {e}"),
            Self::TimedOut => f.write_str("took too long"),
            Self::Refused(reason) => write!(f, "refused: {reason}"),
            Self::Died { status, reason } => write!(f, "the helper ended with {status}: {reason}"),
            Self::AnsweredTooMuch => f.write_str("the helper answered too much"),
            Self::Lost(e) => write!(f, "the helper was lost: {e}"),
        }
    }
}

/// Whether the helper got a signal that asks a program to stop. Those go to
/// the server's whole process group when it is shut down, so they say
/// nothing about the file.
#[cfg(unix)]
fn stopped_from_outside(status: &ExitStatus) -> bool {
    use rustix::process::Signal;
    use std::os::unix::process::ExitStatusExt;
    status.signal().is_some_and(|signal| {
        [Signal::TERM, Signal::INT, Signal::HUP, Signal::QUIT]
            .iter()
            .any(|s| s.as_raw() == signal)
    })
}

#[cfg(not(unix))]
fn stopped_from_outside(_status: &ExitStatus) -> bool {
    false
}

/// A program to start as a helper, once per file.
#[derive(Debug, Clone)]
pub struct HelperProcess {
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(&'static str, &'static str)>,
}

impl HelperProcess {
    /// This program again, under the hidden argument `subcommand`.
    pub fn new(subcommand: &str) -> Self {
        Self::with_command(this_program(), [subcommand])
    }

    /// Another program than this one: a test binary starts the server
    /// binary, or a stand-in that misbehaves.
    pub fn with_command<A: Into<OsString>>(
        program: impl Into<PathBuf>,
        args: impl IntoIterator<Item = A>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
        }
    }

    /// Set a variable in the helper's environment, which is empty otherwise.
    /// Nothing secret: `/proc` shows it to the server's user.
    pub fn env(mut self, name: &'static str, value: &'static str) -> Self {
        self.env.push((name, value));
        self
    }

    pub fn program(&self) -> &std::path::Path {
        &self.program
    }

    /// Start a helper, hand it `request` and `content`, and return its
    /// answer. The helper has ended when this returns; dropping the future
    /// kills it.
    pub async fn ask(
        &self,
        request: &impl Serialize,
        content: Bytes,
        deadline: Duration,
        max_answer: u64,
    ) -> Result<Vec<u8>, HelperFailure> {
        let mut line = serde_json::to_vec(request)
            .map_err(|e| HelperFailure::NotStarted(std::io::Error::other(e)))?;
        line.push(b'\n');

        let mut child = tokio::process::Command::new(&self.program)
            .args(&self.args)
            .env_clear()
            .envs(self.env.iter().copied())
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(HelperFailure::NotStarted)?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");

        let work = async {
            // Write and read at once: the helper answers only after it has
            // read everything, but a pipe holds little, so a large file
            // written before reading would deadlock on a chatty helper.
            let write = async move {
                // A helper that stops reading (it refused the file) closes
                // the pipe; that is its answer, not an error here.
                let _ = stdin.write_all(&line).await;
                let _ = stdin.write_all(&content).await;
                let _ = stdin.shutdown().await;
            };
            let read_out = async move {
                let mut out = Vec::new();
                stdout
                    .take(max_answer.saturating_add(1))
                    .read_to_end(&mut out)
                    .await
                    .map(|_| out)
            };
            let read_err = async move {
                let mut err = Vec::new();
                let _ = stderr.take(MAX_STDERR_BYTES).read_to_end(&mut err).await;
                err
            };
            let ((), out, err) = tokio::join!(write, read_out, read_err);
            (child.wait().await, out, err)
        };

        let done = tokio::time::timeout(deadline, work).await;
        let Ok((status, out, err)) = done else {
            let _ = child.kill().await;
            return Err(HelperFailure::TimedOut);
        };
        // Before the exit code: the pipe closed on it, so it ended with an
        // error that is not its own.
        if out.as_ref().is_ok_and(|out| out.len() as u64 > max_answer) {
            return Err(HelperFailure::AnsweredTooMuch);
        }
        let status = status.map_err(HelperFailure::Lost)?;
        let reason = || -> String {
            String::from_utf8_lossy(&err)
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .chars()
                .take(200)
                .collect()
        };
        match status.code() {
            Some(EXIT_OK) => out.map_err(HelperFailure::Lost),
            Some(EXIT_REFUSED) => Err(HelperFailure::Refused(reason())),
            _ => Err(HelperFailure::Died {
                status,
                reason: reason(),
            }),
        }
    }
}

/// This program, to start again as the helper. On Linux `/proc/self/exe`,
/// which still names the running binary after a package upgrade replaced
/// the file on disk (`current_exe` then names a deleted path).
fn this_program() -> PathBuf {
    let proc_self = PathBuf::from("/proc/self/exe");
    if proc_self.exists() {
        return proc_self;
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("oxicloud"))
}

// ── The helper's side ──────────────────────────────────────────────────

/// What a helper may use, as its request says.
#[derive(Debug, Clone, Copy)]
pub struct HelperLimits {
    /// Bytes of input the helper will read at most; more is refused.
    pub max_input_bytes: u64,
    /// `RLIMIT_AS`.
    pub memory_bytes: u64,
    /// `RLIMIT_CPU`, seconds.
    pub cpu_seconds: u64,
}

/// A helper's request line. It carries the helper's own limits.
pub trait HelperRequest: DeserializeOwned {
    fn limits(&self) -> HelperLimits;
}

/// What a helper says about a file it cannot work on.
pub struct HelperWording {
    pub too_large: &'static str,
    pub panicked: &'static str,
}

/// A helper's `main`: read the request, set the limits, read the file, give
/// the answer. Returns the exit code.
pub fn serve<R: HelperRequest>(
    wording: HelperWording,
    answer: impl FnOnce(&R, Vec<u8>) -> Result<Vec<u8>, String>,
) -> i32 {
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
    let request: R = match serde_json::from_str(line.trim_end()) {
        Ok(r) => r,
        Err(_) => return fail(EXIT_BAD_REQUEST, "malformed request"),
    };
    let limits = request.limits();
    if let Err(e) = limit_self(&limits) {
        return fail(EXIT_BAD_REQUEST, &format!("cannot set limits: {e}"));
    }

    let mut content = Vec::new();
    match (&mut input)
        .take(limits.max_input_bytes.saturating_add(1))
        .read_to_end(&mut content)
    {
        Ok(_) if content.len() as u64 > limits.max_input_bytes => {
            return fail(EXIT_REFUSED, wording.too_large);
        }
        Ok(_) => {}
        Err(_) => return fail(EXIT_BAD_REQUEST, "unreadable content"),
    }

    // A parser that panics on a malformed file is a refusal of the file, not
    // a crash to report. The panic's own message may quote the file, and
    // stderr ends up in the server's log.
    std::panic::set_hook(Box::new(|_| {}));
    let answer = match catch_unwind(AssertUnwindSafe(|| answer(&request, content))) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(reason)) => return fail(EXIT_REFUSED, &reason),
        Err(_) => return fail(EXIT_REFUSED, wording.panicked),
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if out.write_all(&answer).and_then(|()| out.flush()).is_err() {
        return EXIT_BAD_REQUEST;
    }
    EXIT_OK
}

fn fail(code: i32, reason: &str) -> i32 {
    // One line, so the server can show it.
    let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
    let _ = writeln!(std::io::stderr(), "{reason}");
    code
}

#[cfg(unix)]
fn limit_self(limits: &HelperLimits) -> std::io::Result<()> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    // Under a stricter limit of the operator's own, that one stays: only
    // root may raise a hard limit.
    let set = |resource, soft: u64, hard: u64| {
        let ceiling = getrlimit(resource).maximum.unwrap_or(u64::MAX);
        setrlimit(
            resource,
            Rlimit {
                current: Some(soft.min(ceiling)),
                maximum: Some(hard.min(ceiling)),
            },
        )
        .map_err(std::io::Error::from)
    };
    // Best effort, and before the process stops being dumpable, after which
    // this file is root's.
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
    set(Resource::As, limits.memory_bytes, limits.memory_bytes)?;
    // The soft limit sends SIGXCPU; one second later the hard one kills.
    set(
        Resource::Cpu,
        limits.cpu_seconds,
        limits.cpu_seconds.saturating_add(1),
    )?;
    set(Resource::Fsize, 0, 0)?;
    set(Resource::Core, 0, 0)?;
    // The core limit does not count where crashes are piped to a program
    // (systemd-coredump), and a dump would hold the file.
    #[cfg(target_os = "linux")]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(std::io::Error::from)?;
    // stdin, stdout, stderr, and room for what the runtime opens itself.
    set(Resource::Nofile, 16, 16)?;
    Ok(())
}

#[cfg(not(unix))]
fn limit_self(_limits: &HelperLimits) -> std::io::Result<()> {
    // Only the wall-clock deadline and the separate process protect the
    // server here; OxiNimbus ships for Linux.
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    async fn ask(script: &str, deadline: Duration) -> Result<Vec<u8>, HelperFailure> {
        HelperProcess::with_command("/bin/sh", ["-c", script])
            .ask(&"request", Bytes::from_static(b"file"), deadline, 100)
            .await
    }

    const LONG: Duration = Duration::from_secs(20);

    // Guards the protocol: the request line, then the file, then the answer.
    #[tokio::test]
    async fn the_request_and_the_file_go_in_and_the_answer_comes_out() {
        let answer = ask("exec /bin/cat", LONG).await.unwrap();
        assert_eq!(answer, b"\"request\"\nfile");
    }

    // Guards the wall-clock deadline: a helper that sleeps uses no CPU time,
    // so no other limit would ever end it.
    #[tokio::test]
    async fn a_helper_past_its_deadline_is_killed_and_the_file_is_to_blame() {
        let started = std::time::Instant::now();
        let failure = ask("exec /bin/sleep 60", Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(matches!(failure, HelperFailure::TimedOut), "{failure}");
        assert!(failure.is_the_files_fault());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    // Guards who is blamed: a file must not be written off because the
    // server had no helper to give it to, or was being shut down.
    #[tokio::test]
    async fn only_a_helper_that_ran_and_broke_is_the_files_fault() {
        let missing = HelperProcess::with_command("/nonexistent/oxicloud", ["x"])
            .ask(&"request", Bytes::new(), LONG, 100)
            .await
            .unwrap_err();
        assert!(matches!(missing, HelperFailure::NotStarted(_)));
        assert!(!missing.is_the_files_fault());

        for (script, files_fault) in [
            // Stack overflow, failed allocation, the CPU limit, out of memory.
            ("kill -SEGV $$", true),
            ("kill -ABRT $$", true),
            ("kill -XCPU $$", true),
            ("kill -KILL $$", true),
            ("exit 101", true),
            // The server is being stopped, and the helper with it.
            ("kill -TERM $$", false),
            ("kill -INT $$", false),
            // A build that does not know this request, or another program.
            ("exit 3", false),
            ("exit 1", false),
            ("exit 127", false),
        ] {
            let failure = ask(script, LONG).await.unwrap_err();
            assert!(matches!(failure, HelperFailure::Died { .. }), "{script}");
            assert_eq!(failure.is_the_files_fault(), files_fault, "{script}");
        }
    }

    // Guards the server's memory: an endless answer is not collected. And the
    // queue: it is the file's fault however the helper ends when the pipe
    // closes on it, or the file would be tried again for ever.
    #[tokio::test]
    async fn an_endless_answer_is_refused() {
        let failure = ask("while :; do echo aaaaaaaaaaaaaaaa; done", LONG)
            .await
            .unwrap_err();
        assert!(
            matches!(failure, HelperFailure::AnsweredTooMuch),
            "{failure}"
        );
        let failure = ask("head -c 200000 /dev/zero; exit 3", LONG)
            .await
            .unwrap_err();
        assert!(failure.is_the_files_fault(), "{failure}");
    }

    #[tokio::test]
    async fn a_refusal_carries_its_reason() {
        match ask("echo no pages >&2; exit 2", LONG).await {
            Err(HelperFailure::Refused(reason)) => assert_eq!(reason, "no pages"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
}
