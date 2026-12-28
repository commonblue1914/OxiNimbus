//! The helper process that draws secure-view pages:
//! `oxicloud __secure-view-render`, started by [`super::ProcessPageRenderer`]
//! and nothing else. How a helper is started, spoken to and limited is
//! `helper_process.rs`; here is what this one is asked and what it answers:
//! the page count in decimal, or the PNG. A file that needs more than its
//! limits is killed by the kernel, which the server reports as "cannot be
//! drawn".

use serde::{Deserialize, Serialize};

use crate::application::ports::secure_view_ports::ViewKind;
use crate::infrastructure::services::helper_process::{self, HelperLimits, HelperWording};

use super::render;

/// argv[1] that turns the server binary into the helper. Hidden: not a
/// command for people, so the CLI does not list it.
pub const SUBCOMMAND: &str = "__secure-view-render";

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

impl helper_process::HelperRequest for HelperRequest {
    fn limits(&self) -> HelperLimits {
        HelperLimits {
            max_input_bytes: self.max_input_bytes,
            memory_bytes: self.memory_bytes,
            cpu_seconds: self.cpu_seconds,
        }
    }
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

/// The helper's `main`. Returns the exit code.
pub fn run() -> i32 {
    helper_process::serve(
        HelperWording {
            too_large: "the file is too large to view",
            panicked: "the file could not be drawn",
        },
        |request: &HelperRequest, content| {
            answer(request, content).map_err(|render::CannotDraw(reason)| reason)
        },
    )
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
