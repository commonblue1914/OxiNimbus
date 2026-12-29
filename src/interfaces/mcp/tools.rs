//! The connector's tools, for its door. What they are and what they do is
//! in `application::services::ai_tools`, which the built-in assistant
//! uses too.

use serde_json::{Map, Value};

use crate::application::services::ai_files_service::AiReader;
use crate::application::services::ai_oauth_wire::Addresses;
use crate::application::services::ai_tools;
pub use crate::application::services::ai_tools::{INSTRUCTIONS, Outcome, TOOLS};
use crate::common::di::AppState;

pub async fn run(
    state: &AppState,
    reader: &AiReader,
    here: &Addresses,
    name: &str,
    arguments: &Map<String, Value>,
) -> Outcome {
    ai_tools::run(
        &state.applications.ai_files_service,
        state.authorization.as_ref(),
        reader,
        here,
        name,
        arguments,
    )
    .await
}
