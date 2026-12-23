//! Secure view's page drawing (M3 phase F).
//!
//! [`ProcessPageRenderer`] is the server's side: it starts the helper
//! process (`child.rs`, the same binary under a hidden argument) for every
//! page, hands it the file on stdin and takes the PNG from stdout. The
//! drawing itself is `render.rs`. A file from anyone is a hostile input to
//! a PDF interpreter and four image decoders; in a separate process with
//! its own limits, the worst it can do is fail its own page.
//!
//! What the server enforces around the helper: at most
//! `OXICLOUD_SECURE_VIEW_WORKERS` at once (a page that cannot get a turn
//! within the timeout is a 503), a wall-clock timeout after which the
//! helper is killed, a cleared environment (the helper never sees the
//! database URL or any secret), and a cap on what it may answer.
//!
//! Design: `docs/architecture/secure-view.md`.

pub mod child;
pub mod render;
pub mod source;

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::application::ports::secure_view_ports::{PageRendererPort, ViewKind, Watermark};
use crate::common::config::SecureViewConfig;
use crate::common::errors::DomainError;

use child::{EXIT_CANNOT_DRAW, EXIT_OK, HelperOp, HelperRequest, SUBCOMMAND};

/// The most a helper may answer: a PNG of the largest page, uncompressed,
/// with room to spare. More is a broken helper.
const MAX_ANSWER_BYTES: u64 = 4096 * 4096 * 4 + 1024 * 1024;
/// The most of the helper's stderr kept for the reason and the log.
const MAX_STDERR_BYTES: u64 = 4096;

pub struct ProcessPageRenderer {
    program: PathBuf,
    config: SecureViewConfig,
    turns: Arc<Semaphore>,
}

impl ProcessPageRenderer {
    pub fn new(config: SecureViewConfig) -> Self {
        Self::with_program(helper_program(), config)
    }

    /// With another program than this one: tests start the server binary
    /// from a test binary.
    pub fn with_program(program: PathBuf, config: SecureViewConfig) -> Self {
        let workers = config.workers.max(1);
        Self {
            program,
            config,
            turns: Arc::new(Semaphore::new(workers)),
        }
    }

    pub fn max_input_size(&self) -> u64 {
        self.config.max_input_size
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.render_timeout_secs.max(1))
    }

    async fn ask(&self, request: HelperRequest, content: Bytes) -> Result<Vec<u8>, DomainError> {
        if content.len() as u64 > self.config.max_input_size {
            return Err(DomainError::cannot_preview("the file is too large to view"));
        }
        let timeout = self.timeout();
        let _turn = tokio::time::timeout(timeout, self.turns.clone().acquire_owned())
            .await
            .map_err(|_| {
                tracing::warn!(
                    workers = self.config.workers,
                    "secure view: every page renderer busy for {timeout:?}; refusing"
                );
                DomainError::transient_backend(
                    "SecureView",
                    "every page renderer is busy; try again shortly",
                )
            })?
            .map_err(|_| DomainError::internal_error("SecureView", "renderer closed"))?;

        let mut line = serde_json::to_vec(&request)
            .map_err(|e| DomainError::internal_error("SecureView", format!("request: {e}")))?;
        line.push(b'\n');

        let mut child = tokio::process::Command::new(&self.program)
            .arg(SUBCOMMAND)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                tracing::error!(
                    program = %self.program.display(),
                    "secure view: cannot start the page renderer: {e}"
                );
                DomainError::internal_error("SecureView", "cannot start the page renderer")
            })?;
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
                    .take(MAX_ANSWER_BYTES + 1)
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
            let status = child.wait().await;
            (status, out, err)
        };

        let (status, out, err) = match tokio::time::timeout(timeout, work).await {
            Ok(done) => done,
            Err(_) => {
                // Dropping `work` drops the child, which kill_on_drop kills.
                tracing::warn!(
                    op = ?request.op,
                    kind = ?request.kind,
                    "secure view: page renderer timed out after {timeout:?}; killed"
                );
                return Err(DomainError::cannot_preview(
                    "the file took too long to draw",
                ));
            }
        };
        let status = status.map_err(|e| {
            DomainError::internal_error("SecureView", format!("page renderer lost: {e}"))
        })?;
        let reason = String::from_utf8_lossy(&err)
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(200)
            .collect::<String>();
        match status.code() {
            Some(EXIT_OK) => {
                let out = out.map_err(|e| {
                    DomainError::internal_error("SecureView", format!("page renderer: {e}"))
                })?;
                if out.len() as u64 > MAX_ANSWER_BYTES {
                    return Err(DomainError::internal_error(
                        "SecureView",
                        "page renderer answered too much",
                    ));
                }
                Ok(out)
            }
            Some(EXIT_CANNOT_DRAW) => Err(DomainError::cannot_preview(if reason.is_empty() {
                "the file cannot be drawn".to_string()
            } else {
                reason
            })),
            code => {
                // Killed (memory or CPU limit, a crash) or a helper that did
                // not understand the request. The first is the file's
                // fault; the second is a bug, and both are logged.
                tracing::warn!(
                    exit_code = ?code,
                    stderr = %reason,
                    op = ?request.op,
                    kind = ?request.kind,
                    "secure view: page renderer failed"
                );
                Err(DomainError::cannot_preview(
                    "the file is too large or too complex to draw",
                ))
            }
        }
    }

    fn request(&self, op: HelperOp, kind: ViewKind, page: u32, lines: &[String]) -> HelperRequest {
        HelperRequest {
            op,
            kind: kind.into(),
            page,
            max_side: self.config.max_side,
            watermark: lines.to_vec(),
            max_input_bytes: self.config.max_input_size,
            memory_bytes: self.config.render_memory,
            cpu_seconds: self.config.render_timeout_secs.max(1),
        }
    }
}

/// This program, to start again as the helper. On Linux `/proc/self/exe`,
/// which still names the running binary after a package upgrade replaced
/// the file on disk (`current_exe` then names a deleted path).
fn helper_program() -> PathBuf {
    let proc_self = PathBuf::from("/proc/self/exe");
    if proc_self.exists() {
        return proc_self;
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("oxicloud"))
}

#[async_trait]
impl PageRendererPort for ProcessPageRenderer {
    async fn page_count(&self, kind: ViewKind, content: Bytes) -> Result<u32, DomainError> {
        let answer = self
            .ask(self.request(HelperOp::Count, kind, 0, &[]), content)
            .await?;
        std::str::from_utf8(&answer)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| DomainError::internal_error("SecureView", "page renderer: bad count"))
    }

    async fn render_page(
        &self,
        kind: ViewKind,
        content: Bytes,
        page: u32,
        watermark: &Watermark,
    ) -> Result<Vec<u8>, DomainError> {
        if render::clean_watermark(&watermark.lines).is_empty() {
            return Err(DomainError::internal_error(
                "SecureView",
                "refusing to draw a page without a watermark",
            ));
        }
        self.ask(
            self.request(HelperOp::Render, kind, page, &watermark.lines),
            content,
        )
        .await
    }
}
