//! Ports of the upload virus scan (M3 phase C).
//!
//! New bytes are scanned while their upload is still open, before they
//! become any file's content: clean content is committed as usual,
//! infected content is refused (403) and held in quarantine for the
//! organization's administrators, and content that could not be scanned
//! is refused (503) with nothing stored. Design and the reasons for
//! scanning during the upload: `docs/architecture/virus-scanning.md`.

use std::pin::Pin;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::Stream;
use uuid::Uuid;

use crate::common::errors::DomainError;

/// The bytes handed to a scanner: the first `len` bytes of the content.
pub type ScanBody = Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>;

/// What a scanner said about content it read to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanVerdict {
    Clean,
    /// `threat` is the scanner's name for what it found (`Eicar-Signature`).
    Infected {
        threat: String,
    },
}

/// Why content could not be scanned. Every kind refuses the upload: an
/// organization that turned scanning on publishes nothing unscanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanFailureKind {
    /// No connection to the scanner.
    Unreachable,
    /// The scan took longer than `OXICLOUD_ANTIVIRUS_SCAN_TIMEOUT_SECS`,
    /// or waited that long for a free worker.
    Timeout,
    /// The scanner answered something this server cannot read as a verdict.
    Protocol,
    /// clamd refused the stream as larger than its `StreamMaxLength`: the
    /// operator's two limits disagree. Loud in the log.
    StreamLimit,
    /// The stored content could not be read back for the scan.
    ContentUnreadable,
}

impl ScanFailureKind {
    /// The audit `reason` key. Stable.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Unreachable => "scanner_unreachable",
            Self::Timeout => "scan_timeout",
            Self::Protocol => "scanner_error",
            Self::StreamLimit => "scanner_stream_limit",
            Self::ContentUnreadable => "content_unreadable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFailure {
    pub kind: ScanFailureKind,
    /// For the server log only; never shown to the uploader.
    pub detail: String,
}

impl ScanFailure {
    pub fn new(kind: ScanFailureKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

/// A virus scanner: clamd or an ICAP server.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait VirusScannerPort: Send + Sync + 'static {
    /// `clamav` or `icap`: recorded with every verdict.
    fn name(&self) -> &'static str;

    /// Scan `body`, which is exactly `len` bytes long. Reads the body to
    /// its end (or the scanner's verdict) and returns within the caller's
    /// timeout only if the scanner does; the caller bounds it.
    async fn scan(&self, body: ScanBody, len: u64) -> Result<ScanVerdict, ScanFailure>;
}

/// Where the scan reads content from, and gives a refused upload's
/// reference back to. Implemented by `BlobHandler`.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait ScanSourcePort: Send + Sync + 'static {
    /// The first `len` bytes of stored content `hash`.
    async fn open_head(&self, hash: &str, len: u64) -> Result<ScanBody, DomainError>;

    /// Give back one uncommitted reference to `hash`.
    async fn release(&self, hash: &str);

    /// Take one more reference to `hash` (a release delivers the held
    /// content with a reference of its own).
    async fn add_reference(&self, hash: &str) -> Result<(), DomainError>;
}

/// The door new bytes came in through. Stored with a quarantined upload
/// and named in the audit log; the strings are stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadDoor {
    RestUpload,
    RestReplace,
    RestChunked,
    Tus,
    WebDav,
    Nextcloud,
    NextcloudChunked,
    Drop,
    Wopi,
    Delta,
    Collab,
    ExternalMount,
    /// A reviewer accepting a suggested edit (M4).
    Suggestion,
    /// A partner organization's server writing into a shared folder
    /// (`/ocm/dav`, M4).
    Partner,
}

impl UploadDoor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RestUpload => "rest_upload",
            Self::RestReplace => "rest_replace",
            Self::RestChunked => "rest_chunked",
            Self::Tus => "tus",
            Self::WebDav => "webdav",
            Self::Nextcloud => "nextcloud",
            Self::NextcloudChunked => "nextcloud_chunked",
            Self::Drop => "drop",
            Self::Wopi => "wopi",
            Self::Delta => "delta",
            Self::Collab => "collab",
            Self::ExternalMount => "external_mount",
            Self::Suggestion => "suggestion",
            Self::Partner => "partner",
        }
    }
}

/// Where the content was going: where a release delivers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadTarget {
    /// A new file in this folder (`None`: the upload named no folder; a
    /// release then fails as the upload itself would have).
    Folder(Option<Uuid>),
    /// New content of this existing file.
    File(Uuid),
    /// Nowhere a release can deliver to (an external storage mount): a
    /// release only allows the content, and the uploader sends it again.
    Elsewhere,
}

impl UploadTarget {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Folder(_) => "folder",
            Self::File(_) => "file",
            Self::Elsewhere => "elsewhere",
        }
    }

    pub fn id(self) -> Option<Uuid> {
        match self {
            Self::Folder(id) => id,
            Self::File(id) => Some(id),
            Self::Elsewhere => None,
        }
    }

    pub fn from_parts(kind: &str, id: Option<Uuid>) -> Self {
        match (kind, id) {
            ("folder", id) => Self::Folder(id),
            ("file", Some(id)) => Self::File(id),
            _ => Self::Elsewhere,
        }
    }
}

/// Who sent new bytes, and where to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanContext {
    pub door: UploadDoor,
    /// The signed-in sender; `None` for an anonymous drop visitor.
    pub uploader: Option<Uuid>,
    /// Whose permissions a release delivers with: the uploader, or a drop
    /// link's creator (the user a drop writes as).
    pub deliver_as: Option<Uuid>,
    pub file_name: String,
    pub content_type: String,
    pub target: UploadTarget,
}

/// The state of a quarantined upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineState {
    /// Waiting for an administrator. Holds one content reference.
    Held,
    /// An administrator's release is delivering it. Still holds its
    /// reference until the delivery is recorded.
    Releasing,
    /// Delivered (or allowed); the content is allowed in this organization.
    Released,
    /// Deleted by an administrator; the reference is given back.
    Deleted,
}

impl QuarantineState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Releasing => "releasing",
            Self::Released => "released",
            Self::Deleted => "deleted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "held" => Some(Self::Held),
            "releasing" => Some(Self::Releasing),
            "released" => Some(Self::Released),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

/// An infected upload to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewQuarantineItem {
    pub blob_hash: String,
    pub size: u64,
    pub context: ScanContext,
    pub threat: String,
    pub scanner: &'static str,
    /// Only the first part of the content was scanned.
    pub partial: bool,
}

/// What [`QuarantinePort::hold`] did with the caller's reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A new held item took the reference over.
    New { id: Uuid },
    /// The same content from the same sender to the same place is already
    /// held (a sync client retrying): its count went up, and the caller
    /// still owns its reference and must give it back.
    Repeat { id: Uuid, attempts: i32 },
}

/// A quarantined upload, as administrators see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineItem {
    pub id: Uuid,
    pub blob_hash: String,
    pub size: u64,
    pub file_name: String,
    pub content_type: String,
    pub door: String,
    pub uploader_id: Option<Uuid>,
    pub deliver_as: Option<Uuid>,
    pub target: UploadTarget,
    pub threat: String,
    pub scanner: String,
    pub partial: bool,
    pub attempts: i32,
    pub quarantined_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub state: QuarantineState,
    pub decided_by: Option<Uuid>,
    pub decided_at: Option<DateTime<Utc>>,
    pub released_file_id: Option<Uuid>,
}

/// A file whose content was published after only its first part passed
/// the scan (larger than `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartlyScannedFile {
    pub file_id: Uuid,
    pub name: String,
    pub size: u64,
    pub scanned_bytes: u64,
    pub scanner: String,
    pub scanned_at: DateTime<Utc>,
}

/// The current tenant's quarantine (`storage.quarantined_uploads`) and its
/// record of partly scanned content (`storage.partly_scanned_content`).
/// Tenant-scoped by row-level security: every method acts on the tenant
/// the calling task runs for.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait QuarantinePort: Send + Sync + 'static {
    /// Hold infected content. See [`Held`] for who owns the reference after.
    async fn hold(&self, item: NewQuarantineItem) -> Result<Held, DomainError>;

    /// Whether an administrator released this exact content before.
    async fn is_released(&self, blob_hash: &str) -> Result<bool, DomainError>;

    /// Record content published after only its first `scanned_bytes` passed.
    async fn record_partial(
        &self,
        blob_hash: &str,
        scanned_bytes: u64,
        size: u64,
        scanner: &'static str,
    ) -> Result<(), DomainError>;

    /// Items newest first, optionally of one state.
    async fn list(
        &self,
        state: Option<QuarantineState>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<QuarantineItem>, DomainError>;

    /// Move a held item (or one whose release was cut off long ago) to
    /// `releasing`. `None`: no such item, or not held.
    async fn claim_release(
        &self,
        id: Uuid,
        by: Uuid,
    ) -> Result<Option<QuarantineItem>, DomainError>;

    /// Put a claimed item back to `held` (its delivery failed).
    async fn unclaim(&self, id: Uuid) -> Result<(), DomainError>;

    /// Record a claimed item as released. From then on it holds no reference.
    async fn mark_released(
        &self,
        id: Uuid,
        by: Uuid,
        file_id: Option<Uuid>,
    ) -> Result<(), DomainError>;

    /// Move a held item to `deleted` and return it; from then on it holds
    /// no reference. `None`: no such item, or not held.
    async fn mark_deleted(&self, id: Uuid, by: Uuid)
    -> Result<Option<QuarantineItem>, DomainError>;

    /// Live files whose content was only partly scanned, newest scan first.
    async fn list_partly_scanned(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<PartlyScannedFile>, DomainError>;
}

/// Delivers released content as a user: a new file (renamed on a name
/// clash, never replacing anything) or a new version of a file. Owns the
/// reference it is given on every path. Implemented by
/// `FileUploadService`.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait QuarantineDeliveryPort: Send + Sync + 'static {
    async fn deliver_new_file(
        &self,
        as_user: Uuid,
        folder_id: Option<Uuid>,
        name: String,
        content_type: String,
        blob_hash: String,
        size: u64,
    ) -> Result<Uuid, DomainError>;

    async fn deliver_new_version(
        &self,
        as_user: Uuid,
        file_id: Uuid,
        blob_hash: String,
        size: u64,
    ) -> Result<Uuid, DomainError>;
}
