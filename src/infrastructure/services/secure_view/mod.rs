//! Secure view's page drawing (M3 phase F).
//!
//! [`ProcessPageRenderer`] is the server's side: it starts the helper
//! process (`child.rs`, the same binary under a hidden argument) for every
//! page, hands it the file on stdin and takes the PNG from stdout. The
//! drawing itself is `render.rs`. A file from anyone is a hostile input to
//! a PDF interpreter and four image decoders; in a separate process with
//! its own limits (`helper_process.rs`), the worst it can do is fail its
//! own page.
//!
//! At most `OXICLOUD_SECURE_VIEW_WORKERS` helpers run at once; a page that
//! cannot get a turn within the timeout is a 503.
//!
//! Design: `docs/architecture/secure-view.md`.

pub mod child;
pub mod render;
pub mod source;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use tokio::sync::Semaphore;

use crate::application::ports::secure_view_ports::{PageRendererPort, ViewKind, Watermark};
use crate::common::config::SecureViewConfig;
use crate::common::errors::DomainError;
use crate::infrastructure::services::helper_process::{HelperFailure, HelperProcess};

use child::{HelperOp, HelperRequest, SUBCOMMAND};

/// The most a helper may answer: a PNG of the largest page, uncompressed,
/// with room to spare. More is a broken helper.
const MAX_ANSWER_BYTES: u64 = 4096 * 4096 * 4 + 1024 * 1024;

pub struct ProcessPageRenderer {
    helper: HelperProcess,
    config: SecureViewConfig,
    turns: Arc<Semaphore>,
}

impl ProcessPageRenderer {
    pub fn new(config: SecureViewConfig) -> Self {
        Self::with_helper(HelperProcess::new(SUBCOMMAND), config)
    }

    /// With another program than this one: tests start the server binary
    /// from a test binary.
    pub fn with_program(program: PathBuf, config: SecureViewConfig) -> Self {
        Self::with_helper(HelperProcess::with_command(program, [SUBCOMMAND]), config)
    }

    fn with_helper(helper: HelperProcess, config: SecureViewConfig) -> Self {
        let workers = config.workers.max(1);
        Self {
            helper,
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

        let (op, kind) = (request.op, request.kind);
        self.helper
            .ask(&request, content, timeout, MAX_ANSWER_BYTES)
            .await
            .map_err(|failure| match failure {
                HelperFailure::NotStarted(e) => {
                    tracing::error!(
                        program = %self.helper.program().display(),
                        "secure view: cannot start the page renderer: {e}"
                    );
                    DomainError::internal_error("SecureView", "cannot start the page renderer")
                }
                HelperFailure::TimedOut => {
                    tracing::warn!(
                        ?op,
                        ?kind,
                        "secure view: page renderer timed out after {timeout:?}; killed"
                    );
                    DomainError::cannot_preview("the file took too long to draw")
                }
                HelperFailure::Lost(e) => {
                    DomainError::internal_error("SecureView", format!("page renderer lost: {e}"))
                }
                HelperFailure::AnsweredTooMuch => {
                    DomainError::internal_error("SecureView", "page renderer answered too much")
                }
                HelperFailure::Refused(reason) if reason.is_empty() => {
                    DomainError::cannot_preview("the file cannot be drawn")
                }
                HelperFailure::Refused(reason) => DomainError::cannot_preview(reason),
                HelperFailure::Died { status, reason } => {
                    // Killed (memory or CPU limit, a crash) or a helper that
                    // did not understand the request. The first is the
                    // file's fault; the second is a bug, and both are logged.
                    tracing::warn!(
                        exit_code = ?status.code(),
                        stderr = %reason,
                        ?op,
                        ?kind,
                        "secure view: page renderer failed"
                    );
                    DomainError::cannot_preview("the file is too large or too complex to draw")
                }
            })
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
