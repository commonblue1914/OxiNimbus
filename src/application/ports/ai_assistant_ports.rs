//! Ports of the built-in AI assistant: what an organization chose, and the
//! language model that answers.
//!
//! The model is spoken to through [`ChatModelPort`] in words of this
//! server's own ([`ChatRequest`], [`ChatReply`]): a question, tools the
//! model may call, what came of the calls. Which exchange goes over the
//! wire is the adapter's business ([`ApiStyle`]), so nothing above this
//! file knows one maker of models from another.
//!
//! Design: `docs/architecture/ai-assistant.md`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

pub use crate::application::ports::ai_connector_ports::AiProtectedFiles;
use crate::common::errors::DomainError;

/// Longest address of a model an administrator can store.
pub const MAX_BASE_URL_CHARS: usize = 2048;
pub const MAX_MODEL_CHARS: usize = 200;
/// Keys of hosted services are well under this.
pub const MAX_API_KEY_CHARS: usize = 1000;

// ── What an organization chose ─────────────────────────────────────────

/// How a model is spoken to. Not who made it: most servers, local and
/// hosted, speak the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApiStyle {
    /// `POST {base}/chat/completions`, as OpenAI defined it and Ollama,
    /// LM Studio, llama.cpp, vLLM and most hosted services answer it.
    Openai,
    /// `POST {base}/v1/messages`, the Messages exchange of Claude.
    Anthropic,
}

impl ApiStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::Openai),
            "anthropic" => Some(Self::Anthropic),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiAssistantChoice {
    pub enabled: bool,
    pub api_style: ApiStyle,
    /// Without a trailing `/`. Empty while nothing was set up.
    pub base_url: String,
    pub model: String,
    pub protected_files: AiProtectedFiles,
}

impl Default for AiAssistantChoice {
    /// What holds for an organization that never chose: off, and careful
    /// once switched on.
    fn default() -> Self {
        Self {
            enabled: false,
            api_style: ApiStyle::Openai,
            base_url: String::new(),
            model: String::new(),
            protected_files: AiProtectedFiles::Block,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAiAssistantChoice {
    pub choice: AiAssistantChoice,
    /// The key for the model's address, sealed. See
    /// `AiAssistantService::seal`.
    pub api_key_sealed: Option<Vec<u8>>,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// What a change of settings does to the stored key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyChange {
    Keep,
    Clear,
    /// Sealed already.
    Set(Vec<u8>),
}

/// The CURRENT tenant's choice (`tenant_context`), under row-level
/// security.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait AiAssistantSettingsPort: Send + Sync + 'static {
    /// `None` when the organization never stored one.
    async fn get(&self) -> Result<Option<StoredAiAssistantChoice>, DomainError>;

    async fn set(
        &self,
        choice: &AiAssistantChoice,
        key: KeyChange,
        updated_by: Uuid,
    ) -> Result<(), DomainError>;
}

// ── The model ──────────────────────────────────────────────────────────

/// Where the model is and how to speak to it, for one request.
#[derive(Clone)]
pub struct ModelAddress {
    pub api_style: ApiStyle,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// The organization that asks: which of the operator's exceptions for
    /// addresses on the server's own network are its own.
    pub tenant: Uuid,
}

impl std::fmt::Debug for ModelAddress {
    /// Without the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelAddress")
            .field("api_style", &self.api_style)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "…"))
            .field("tenant", &self.tenant)
            .finish()
    }
}

/// A tool as the model is told about it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// The model wants a tool run.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// An object. Whatever else the model sent is an empty object here,
    /// and the tool says what it misses.
    pub arguments: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub call_id: String,
    pub content: String,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Turn {
    User(String),
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
        /// The model's own message as it came, when it came from the
        /// model in this request's run. Sent back unchanged: some models
        /// put their reasoning in it and need it returned as it was.
        /// `None` for what the person's browser remembered of an earlier
        /// answer, which is text and nothing else.
        native: Option<Value>,
    },
    ToolResults(Vec<ToolResult>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub system: String,
    pub turns: Vec<Turn>,
    /// Empty: a plain question, as the connection test asks.
    pub tools: Vec<ToolSpec>,
}

/// Why the model stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It is done; `text` is its answer.
    Done,
    /// It wants `calls` run.
    Tools,
    /// It ran out of room mid-sentence. Any call in it may be incomplete.
    Length,
    /// It declined, or a filter of its service did.
    Refused,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatReply {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub stop: Stop,
    /// For [`Turn::Assistant::native`].
    pub native: Value,
}

/// Why the model gave no reply. What its service said in detail goes to
/// the server's log, never to the person: it can quote the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatModelError {
    /// The address is not one this server may call: on its own network
    /// without the operator's exception, plain HTTP, or not an address.
    AddressNotAllowed,
    Unreachable,
    TimedOut,
    /// The service does not accept the key.
    Unauthorized,
    /// No such model there, or no such address (404).
    NotFound,
    RateLimited,
    /// The service found fault with the request (400, 422): mostly a model
    /// that cannot call tools, or the other exchange than `api_style` says.
    Rejected,
    /// The service failed (5xx).
    Failed,
    /// Not an answer of the exchange `api_style` names.
    BadAnswer,
}

impl ChatModelError {
    /// Stable, for logs and for the web app's own wording.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::AddressNotAllowed => "address_not_allowed",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timed_out",
            Self::Unauthorized => "unauthorized",
            Self::NotFound => "not_found",
            Self::RateLimited => "rate_limited",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::BadAnswer => "bad_answer",
        }
    }
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait ChatModelPort: Send + Sync + 'static {
    /// One request, one reply; no stream.
    async fn complete(
        &self,
        address: &ModelAddress,
        request: &ChatRequest,
    ) -> Result<ChatReply, ChatModelError>;

    /// Whether `base_url` is an address [`Self::complete`] would call for
    /// this organization, without calling it. Asked when settings are
    /// stored, so that an administrator learns it then and not from the
    /// first person who asks something.
    fn may_call(&self, tenant: Uuid, base_url: &str) -> bool;

    /// The addresses on the server's own network the operator opened for
    /// this organization, as typed (`http://ollama:11434`).
    fn local_addresses(&self, tenant: Uuid) -> Vec<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_organization_that_never_chose_has_no_assistant() {
        let choice = AiAssistantChoice::default();
        assert!(!choice.enabled);
        assert_eq!(choice.protected_files, AiProtectedFiles::Block);
    }

    #[test]
    fn a_key_is_not_printed() {
        let address = ModelAddress {
            api_style: ApiStyle::Openai,
            base_url: "https://api.example".into(),
            model: "m".into(),
            api_key: Some("sk-secret".into()),
            tenant: Uuid::nil(),
        };
        assert!(!format!("{address:?}").contains("sk-secret"));
    }
}
