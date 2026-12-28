//! DTOs of the AI connector: what a member sees and connects
//! (`/api/ai-connector…`), the consent page's request, and the
//! organization's choice (`/api/admin/tenant/ai-connector`). Design:
//! `docs/architecture/ai-connector.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub use crate::application::ports::ai_connector_ports::{
    AiConnection, AiConnectionKind, AiNetwork, AiProtectedFiles,
};

/// `GET /api/ai-connector`: whether, and where, the caller can connect an
/// AI app.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiConnectorDto {
    /// False when the operator or the organization has it off. Connections
    /// are kept but do not work.
    pub enabled: bool,
    /// The address to paste into an AI app.
    pub url: String,
    /// Whether an app can have the person sign in. Needs a public HTTPS
    /// address; without one, only keys work.
    pub sign_in: bool,
    /// Whether the person may make connection keys.
    pub personal_keys: bool,
    /// Hosts of the apps the organization allows; `localhost` stands for
    /// apps on the person's own computer. Empty: any.
    pub allowed_apps: Vec<String>,
}

/// An AI app or key that can read the person's files.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiConnectionDto {
    pub id: Uuid,
    pub kind: AiConnectionKind,
    /// What the app calls itself, or what the person called the key.
    pub name: String,
    /// Where the app takes its answers; `localhost` for an app on the
    /// person's own computer. `null` for a key.
    #[schema(nullable)]
    pub app_host: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Up to a few minutes old.
    #[schema(nullable)]
    pub last_used_at: Option<DateTime<Utc>>,
    /// When a key ends; `null` for one that does not, and for an app.
    #[schema(nullable)]
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<AiConnection> for AiConnectionDto {
    fn from(connection: AiConnection) -> Self {
        Self {
            id: connection.id,
            kind: connection.kind,
            name: connection.name,
            app_host: connection.app_host,
            created_at: connection.created_at,
            last_used_at: connection.last_used_at,
            expires_at: connection.expires_at,
        }
    }
}

/// Body of `POST /api/ai-connector/keys`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NewAiKeyDto {
    /// 1 to 100 characters, for the person to tell their keys apart.
    pub name: String,
    /// `null` or absent: until it is disconnected or lies unused for 90
    /// days.
    #[serde(default)]
    #[schema(nullable, minimum = 1, maximum = 3650)]
    pub expires_in_days: Option<u16>,
}

/// A new key. The key itself is shown this once; the server keeps only
/// its hash.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CreatedAiKeyDto {
    /// Goes into the app's `Authorization: Bearer …` header.
    pub key: String,
    pub connection: AiConnectionDto,
}

/// `GET /api/ai-connector/requests/{flow}`: which app asks to read the
/// person's files.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiSignInRequestDto {
    /// What the app calls itself. Its own claim: anyone can call an app
    /// anything.
    pub app_name: String,
    /// Where the answer goes; `localhost` for an app on the person's own
    /// computer. This one is certain.
    pub app_host: String,
    /// The host the app publishes its description on. `null` when the app
    /// only told us about itself.
    #[schema(nullable)]
    pub publisher_host: Option<String>,
    pub expires_in_secs: u64,
}

/// Where the browser goes next: back to the app, with the answer.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiSignInAnswerDto {
    /// An `https://` address the app listed, or `http://` on the person's
    /// own computer.
    pub redirect_to: String,
}

/// `GET /api/admin/tenant/ai-connector`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct AiConnectorSettingsDto {
    /// Whether the operator has the connector on. While false the setting
    /// is kept but nothing can be connected.
    pub available: bool,
    pub enabled: bool,
    /// Whether people may make connection keys. Off also stops the ones
    /// they have. A key works in any app, whatever `allowed_apps` says.
    pub personal_keys: bool,
    /// What happens with files data protection keeps inside.
    pub protected_files: AiProtectedFiles,
    /// Whether network rules bind AI apps too.
    pub network: AiNetwork,
    /// Hosts of the apps people may connect; `localhost` stands for apps
    /// on their own computer. Empty: any.
    pub allowed_apps: Vec<String>,
    /// The address people paste into an AI app.
    pub url: String,
    /// Whether an app can have a person sign in here; see
    /// `AiConnectorDto`.
    pub sign_in: bool,
    /// The administrator who last changed it; `null` if never set.
    #[schema(nullable)]
    pub updated_by: Option<Uuid>,
    /// When it was last changed; `null` if never set.
    #[schema(nullable)]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Body of `PUT /api/admin/tenant/ai-connector`. Replaces the whole
/// setting.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetAiConnectorSettingsDto {
    pub enabled: bool,
    pub personal_keys: bool,
    pub protected_files: AiProtectedFiles,
    pub network: AiNetwork,
    /// Host names such as `claude.ai`, or `localhost`. Empty: any app.
    #[serde(default)]
    pub allowed_apps: Vec<String>,
}
