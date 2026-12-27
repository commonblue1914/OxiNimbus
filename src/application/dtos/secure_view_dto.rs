//! DTOs for secure view (M3 phase F): the organization's switch
//! (`GET/PUT /api/admin/tenant/secure-view`) and what a secure viewer
//! sees (`GET /api/secure-view/...`). None of them carries a byte of
//! content or anything that leads to it (no content hash, no download
//! link). Design: `docs/architecture/secure-view.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Whether this organization lets its people share with the secure viewer
/// role ("can view, watermarked, no download").
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewSettingsDto {
    /// Off (the default): no secure-viewer grant can be made and no page
    /// is drawn. Grants made while it was on are kept, unused, and work
    /// again when it is turned back on.
    pub enabled: bool,
    /// The administrator who last changed it; `null` if never set.
    pub updated_by: Option<Uuid>,
    /// When it was last changed; `null` if never set.
    pub updated_at: Option<DateTime<Utc>>,
}

/// `GET /api/secure-view/status`: whether the caller's organization has
/// secure view on, for any member deciding whether to offer the role.
/// Only the switch; who changed it stays with the administrators.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewStatusDto {
    pub enabled: bool,
}

/// Body of `PUT /api/admin/tenant/secure-view`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetSecureViewSettingsDto {
    pub enabled: bool,
}

/// A file as a secure viewer sees it.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewFileDto {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    /// Seconds since the epoch.
    pub modified_at: u64,
    /// What can be drawn: `image`, `pdf`, or `office` for a document,
    /// spreadsheet or presentation, drawn from the PDF an Office editor of
    /// the organization makes of it. `null` for any other kind of file,
    /// which a secure viewer sees listed but cannot open.
    #[schema(nullable)]
    pub kind: Option<String>,
    /// Pages to draw, numbered from 1. `null` when the file cannot be
    /// drawn (see `problem`) or `kind` is `null`.
    #[schema(nullable)]
    pub page_count: Option<u32>,
    /// Why a file with a `kind` cannot be drawn (too large, unreadable,
    /// password-protected). `null` when it can.
    #[schema(nullable)]
    pub problem: Option<String>,
}

/// An entry of a folder as a secure viewer sees it.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewFileEntryDto {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub modified_at: u64,
    /// `image`, `pdf` or `office` when the file can be opened, else `null`.
    #[schema(nullable)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewFolderEntryDto {
    pub id: String,
    pub name: String,
}

/// A folder shared with the secure viewer role, or one inside it.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SecureViewFolderDto {
    pub id: String,
    pub name: String,
    pub folders: Vec<SecureViewFolderEntryDto>,
    pub files: Vec<SecureViewFileEntryDto>,
}
