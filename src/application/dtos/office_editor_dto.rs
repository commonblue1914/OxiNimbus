//! DTOs for Office editing: the organization's choice of editors
//! (`GET/PUT /api/admin/tenant/office-editing`) and what a member can open
//! with them (`GET /api/office-editing`). Design:
//! `docs/architecture/office-editors.md`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

pub use crate::application::ports::office_editor_ports::NewDocumentFormat;

/// `GET /api/office-editing`: the Office editors the caller's organization
/// uses.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct OfficeEditorsDto {
    /// False when the server has no editor, or the organization has
    /// Office editing off; `editors` is empty then.
    pub enabled: bool,
    /// What "New document" should make.
    pub new_documents: NewDocumentFormat,
    /// The default editor first, then the others an administrator allows.
    /// One that cannot be reached at the moment is left out.
    pub editors: Vec<OfficeEditorDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct OfficeEditorDto {
    /// Pass it as `editor` to `GET /api/wopi/editor-url`.
    pub id: String,
    pub name: String,
    /// File extension (lower case) to what this editor does with it:
    /// `edit`, `view`, and `convert` for an old format it edits only as a
    /// converted copy.
    pub extensions: BTreeMap<String, Vec<String>>,
}

/// `GET /api/admin/tenant/office-editing`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct OfficeSettingsDto {
    /// Whether the operator set up any editor. While false the setting is
    /// kept but nothing can be opened.
    pub available: bool,
    pub enabled: bool,
    /// Every editor of the server, in the operator's order.
    pub editors: Vec<ServerEditorDto>,
    /// The editors this organization uses. `null`: all, also ones the
    /// operator adds later.
    #[schema(nullable)]
    pub allowed_editors: Option<Vec<String>>,
    /// The one that opens documents. `null`: the first allowed one.
    #[schema(nullable)]
    pub default_editor: Option<String>,
    pub new_documents: NewDocumentFormat,
    /// The administrator who last changed it; `null` if never set.
    pub updated_by: Option<Uuid>,
    /// When it was last changed; `null` if never set.
    pub updated_at: Option<DateTime<Utc>>,
}

/// An editor as an administrator sees it.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct ServerEditorDto {
    pub id: String,
    pub name: String,
    /// Whether it answers.
    pub reachable: bool,
    /// Whether it signs its requests, so that a copied access token is
    /// useless without it. `null` while it cannot be reached.
    #[schema(nullable)]
    pub signs_requests: Option<bool>,
    /// How many file types it opens.
    pub extension_count: usize,
}

/// Body of `PUT /api/admin/tenant/office-editing`. Replaces the whole
/// setting.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetOfficeSettingsDto {
    pub enabled: bool,
    /// `null` or absent: every editor of the server.
    #[serde(default)]
    #[schema(nullable)]
    pub allowed_editors: Option<Vec<String>>,
    /// `null` or absent: the first allowed one.
    #[serde(default)]
    #[schema(nullable)]
    pub default_editor: Option<String>,
    #[serde(default)]
    pub new_documents: NewDocumentFormat,
}
