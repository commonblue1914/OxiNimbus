//! DTOs for a tenant's virus scanning: the switch
//! (`GET/PUT /api/admin/tenant/antivirus`), the quarantine
//! (`/api/admin/tenant/quarantine`) and the list of partly scanned files.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::application::ports::antivirus_ports::{PartlyScannedFile, QuarantineItem};
use crate::application::services::tenant_switch_service::TenantSwitchView;

/// Whether this organization's uploads are scanned for viruses.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct AntivirusSettingDto {
    /// The organization's own switch. Off by default on a multi-tenant
    /// server, on by default on a single-tenant one.
    pub enabled: bool,
    /// Whether the server has a virus scanner
    /// (`OXICLOUD_ANTIVIRUS_SCANNER=clamav` or `icap`). Without one,
    /// `enabled` is kept but nothing is scanned.
    pub available: bool,
}

impl From<TenantSwitchView> for AntivirusSettingDto {
    fn from(v: TenantSwitchView) -> Self {
        Self {
            enabled: v.enabled,
            available: v.available,
        }
    }
}

/// Turn virus scanning on or off for the caller's organization.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetAntivirusSettingDto {
    pub enabled: bool,
}

/// Paging and filter for `GET /api/admin/tenant/quarantine`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct QuarantineListQuery {
    /// Only items in this state: `held`, `releasing`, `released` or `deleted`.
    pub state: Option<String>,
    /// At most this many items (1–200, default 50).
    pub limit: Option<i64>,
    /// Skip this many items first.
    pub offset: Option<i64>,
}

/// Paging for `GET /api/admin/tenant/antivirus/partly-scanned`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct PartlyScannedQuery {
    /// At most this many files (1–200, default 50).
    pub limit: Option<i64>,
    /// Skip this many files first.
    pub offset: Option<i64>,
}

/// An upload the scanner refused, kept for the organization's
/// administrators to release or delete.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct QuarantineItemDto {
    pub id: String,
    /// The name it was uploaded under.
    pub file_name: String,
    pub size: u64,
    pub content_type: String,
    /// BLAKE3 of the content (same key as `FileDto.content_hash`).
    pub content_hash: String,
    /// The way it came in: `rest_upload`, `rest_replace`, `rest_chunked`,
    /// `tus`, `webdav`, `nextcloud`, `nextcloud_chunked`, `drop`, `wopi`,
    /// `delta`, `collab`, `external_mount`, `suggestion` or `partner`.
    pub door: String,
    /// Who sent it; absent for an anonymous upload-link visitor.
    pub uploader_id: Option<String>,
    /// Whose permissions a release delivers with (the uploader, or the
    /// creator of the upload link it came through).
    pub deliver_as: Option<String>,
    /// `folder` (a new file), `file` (a new version of that file) or
    /// `elsewhere` (an external folder: a release only allows the bytes).
    pub target_kind: String,
    /// The folder or file; absent for `elsewhere`.
    pub target_id: Option<String>,
    /// What the scanner reported.
    pub threat: String,
    /// `clamav` or `icap`.
    pub scanner: String,
    /// Only the first part of the content was scanned
    /// (larger than `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE`).
    pub partial: bool,
    /// How many times the same sender tried to send it to the same place.
    pub attempts: i32,
    pub quarantined_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    /// `held`, `releasing`, `released` or `deleted`.
    pub state: String,
    /// The administrator who released or deleted it.
    pub decided_by: Option<String>,
    pub decided_at: Option<DateTime<Utc>>,
    /// The file a release delivered (a new file, or the file that got it
    /// as a new version).
    pub released_file_id: Option<String>,
}

impl From<QuarantineItem> for QuarantineItemDto {
    fn from(i: QuarantineItem) -> Self {
        Self {
            id: i.id.to_string(),
            file_name: i.file_name,
            size: i.size,
            content_type: i.content_type,
            content_hash: i.blob_hash,
            door: i.door,
            uploader_id: i.uploader_id.map(|u| u.to_string()),
            deliver_as: i.deliver_as.map(|u| u.to_string()),
            target_kind: i.target.kind().to_string(),
            target_id: i.target.id().map(|u| u.to_string()),
            threat: i.threat,
            scanner: i.scanner,
            partial: i.partial,
            attempts: i.attempts,
            quarantined_at: i.quarantined_at,
            last_seen_at: i.last_seen_at,
            state: i.state.as_str().to_string(),
            decided_by: i.decided_by.map(|u| u.to_string()),
            decided_at: i.decided_at,
            released_file_id: i.released_file_id.map(|u| u.to_string()),
        }
    }
}

/// A live file whose content was published after only its first part
/// passed the scan.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PartlyScannedFileDto {
    pub file_id: String,
    pub name: String,
    pub size: u64,
    /// How many bytes from the start were scanned.
    pub scanned_bytes: u64,
    pub scanner: String,
    pub scanned_at: DateTime<Utc>,
}

impl From<PartlyScannedFile> for PartlyScannedFileDto {
    fn from(f: PartlyScannedFile) -> Self {
        Self {
            file_id: f.file_id.to_string(),
            name: f.name,
            size: f.size,
            scanned_bytes: f.scanned_bytes,
            scanner: f.scanner,
            scanned_at: f.scanned_at,
        }
    }
}
