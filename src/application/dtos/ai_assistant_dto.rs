//! DTOs of the built-in AI assistant: what a member sees and asks
//! (`/api/ai-assistant…`) and the organization's choice
//! (`/api/admin/tenant/ai-assistant`). Design:
//! `docs/architecture/ai-assistant.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub use crate::application::ports::ai_assistant_ports::{AiProtectedFiles, ApiStyle};

/// `GET /api/ai-assistant`: whether the caller has an assistant here, and
/// where their questions go.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiAssistantDto {
    /// False when the operator or the organization has it off, or nothing
    /// was set up.
    pub enabled: bool,
    /// The model that answers, as the administrator named it. Empty while
    /// off.
    pub model: String,
    /// The host the questions, and text of the files that answer them, are
    /// sent to. Empty while off.
    pub host: String,
}

/// `GET /api/admin/tenant/ai-assistant`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiAssistantSettingsDto {
    /// False when the operator has the assistant off for the whole server.
    pub available: bool,
    pub enabled: bool,
    pub api_style: ApiStyle,
    /// Where the model is. Empty while nothing was set up.
    pub base_url: String,
    pub model: String,
    /// Whether a key is stored. The key itself is never sent back.
    pub has_api_key: bool,
    /// A key is stored but this server can no longer open it (its secret
    /// changed). It has to be typed in again.
    pub api_key_unreadable: bool,
    pub protected_files: AiProtectedFiles,
    /// Addresses on the server's own network that the operator opened for
    /// this organization (`OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES`). Any
    /// other address has to be a public host over HTTPS.
    pub local_addresses: Vec<String>,
    #[schema(nullable)]
    pub updated_by: Option<Uuid>,
    #[schema(nullable)]
    pub updated_at: Option<DateTime<Utc>>,
}

/// `PUT /api/admin/tenant/ai-assistant`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAiAssistantSettingsDto {
    pub enabled: bool,
    pub api_style: ApiStyle,
    pub base_url: String,
    pub model: String,
    /// Left out or `null`: the stored key stays, unless the address moves
    /// to another host, which drops it. `""`: no key. Anything else: the
    /// new key.
    #[serde(default)]
    #[schema(nullable)]
    pub api_key: Option<String>,
    pub protected_files: AiProtectedFiles,
}

/// `POST /api/admin/tenant/ai-assistant/test`: whether the stored model
/// answers.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiAssistantTestDto {
    pub ok: bool,
    /// Why not: `not_set_up`, `api_key_unreadable`, `address_not_allowed`,
    /// `unreachable`, `timed_out`, `unauthorized`, `not_found`,
    /// `rate_limited`, `rejected`, `failed`, `bad_answer`.
    #[schema(nullable)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiAssistantRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AiAssistantMessageDto {
    pub role: AiAssistantRole,
    pub text: String,
}

/// `POST /api/ai-assistant/ask`: the conversation so far, as the browser
/// kept it, ending with the question. The server keeps none of it.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AskAiAssistantDto {
    pub messages: Vec<AiAssistantMessageDto>,
}

/// A file the answer was read from.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiAssistantSourceDto {
    pub id: String,
    pub title: String,
    /// Opens the file in the web app.
    pub url: String,
}

/// How a question ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiAssistantOutcome {
    Answered,
    /// The model, or a filter of its service, declined.
    Refused,
    /// The model ran out of room; `text` is what it got to.
    CutOff,
    /// It kept looking and did not come to an answer.
    GaveUp,
}

/// One event of the answer's stream (`text/event-stream`; each event's
/// data is one of these).
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiAssistantEventDto {
    /// The model searches the person's files for this.
    Searching { query: String },
    /// The model looks into a folder.
    Listing,
    /// The model read this file.
    Reading { title: String },
    /// The end, when there is an answer.
    Answer {
        text: String,
        sources: Vec<AiAssistantSourceDto>,
        outcome: AiAssistantOutcome,
    },
    /// The end, when there is none. `reason`: one of the test's reasons,
    /// or `took_too_long`.
    Error { reason: String },
}
