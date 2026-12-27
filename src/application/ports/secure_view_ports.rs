//! Secure view (M3 phase F): the organization's switch, the grant gate
//! the authorization engine asks, and the page renderer.
//!
//! Design: `docs/architecture/secure-view.md`.

use std::collections::BTreeSet;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;

/// The current organization's secure-view setting. Works on the CURRENT
/// tenant (`tenant_context`), through row-level security.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait SecureViewSettingsStorePort: Send + Sync {
    /// `None` when the organization never stored a setting (off).
    async fn get(&self) -> Result<Option<StoredSecureViewSettings>, DomainError>;

    /// Replace the current organization's setting.
    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSecureViewSettings {
    pub enabled: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// What the authorization engine asks before it writes a secure-viewer
/// grant: whether the current organization has the role turned on. With
/// no gate installed the engine refuses every such grant.
#[async_trait]
pub trait SecureViewGatePort: Send + Sync + 'static {
    /// `Ok(true)` when the current organization turned secure view on. An
    /// error is a refusal.
    async fn role_enabled(&self) -> Result<bool, DomainError>;
}

/// What a secure view can draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    /// PNG, JPEG, GIF (first frame) or WebP.
    Image,
    /// A PDF document, one picture per page.
    Pdf,
}

impl ViewKind {
    /// The kind for a stored MIME type, `None` for anything else.
    pub fn for_mime(mime: &str) -> Option<Self> {
        let mime = mime.split(';').next().unwrap_or("").trim();
        match mime.to_ascii_lowercase().as_str() {
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" => {
                Some(Self::Image)
            }
            "application/pdf" => Some(Self::Pdf),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Pdf => "pdf",
        }
    }
}

/// The kind of a file that is drawn from the PDF an Office editor makes
/// of it. Not a [`ViewKind`]: the renderer only ever sees the PDF.
pub const OFFICE_KIND: &str = "office";

/// Turns Office files into PDFs, for the page renderer to draw.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait OfficePdfPort: Send + Sync {
    /// The file types the current organization's editors can convert, as
    /// lower-case extensions. Empty without such an editor.
    async fn extensions(&self) -> Result<BTreeSet<String>, DomainError>;

    /// The content of a file of type `ext` as a PDF of at most `at_most`
    /// bytes. `CannotPreview` when it cannot be read.
    async fn to_pdf(&self, ext: &str, content: Bytes, at_most: u64) -> Result<Bytes, DomainError>;
}

/// The text drawn across every page: who is looking, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watermark {
    pub lines: Vec<String>,
}

/// A file as a secure view shows it: what it is, never where its bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewableFile {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    /// Seconds since the epoch.
    pub modified_at: u64,
    /// Where the content is (the blob hash). Never leaves the server.
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewableFolder {
    pub id: String,
    pub name: String,
}

/// Where a secure view reads from. No authorization here: the service
/// asks the engine first, and only then calls this.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait SecureViewSourcePort: Send + Sync {
    /// A stored (not trashed) file.
    async fn file(&self, id: &str) -> Result<ViewableFile, DomainError>;
    /// A stored (not trashed) folder.
    async fn folder(&self, id: &str) -> Result<ViewableFolder, DomainError>;
    /// A folder's folders and files, each sorted by name.
    async fn children(
        &self,
        folder_id: &str,
    ) -> Result<(Vec<ViewableFolder>, Vec<ViewableFile>), DomainError>;
    /// The whole content of a file. The caller checked its size.
    async fn content(&self, content_hash: &str) -> Result<Bytes, DomainError>;
}

/// Draws pages of untrusted files. The implementation runs the drawing
/// in a separate process with time and memory limits: a file from
/// anyone must not be able to take the server down with it.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait PageRendererPort: Send + Sync {
    /// How many pages the content has (1 for a picture). Refuses
    /// (`CannotPreview`) what cannot be read.
    async fn page_count(&self, kind: ViewKind, content: Bytes) -> Result<u32, DomainError>;

    /// One page (1-based) as a PNG with the watermark drawn over it.
    async fn render_page(
        &self,
        kind: ViewKind,
        content: Bytes,
        page: u32,
        watermark: &Watermark,
    ) -> Result<Vec<u8>, DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_and_pdfs_can_be_drawn() {
        assert_eq!(ViewKind::for_mime("application/pdf"), Some(ViewKind::Pdf));
        assert_eq!(ViewKind::for_mime("IMAGE/PNG"), Some(ViewKind::Image));
        assert_eq!(ViewKind::for_mime("image/jpeg; q=1"), Some(ViewKind::Image));
        for other in [
            "image/svg+xml",
            "text/html",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/octet-stream",
            "",
        ] {
            assert_eq!(ViewKind::for_mime(other), None, "{other}");
        }
    }
}
