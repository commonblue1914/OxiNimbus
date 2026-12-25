//! Ports for comments and suggestions on files (M4).
//!
//! Storage (`collab.comments`, `collab.suggestions`, the organization's
//! switch), the people a comment names, and the text of a file for
//! suggestions. Every repository method takes the file id the service has
//! just authorized, and every query is scoped by it: an id from another
//! file (or, under row-level security, another organization) answers as
//! missing. Design: `docs/architecture/comments-and-suggestions.md`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;

// ── People ──────────────────────────────────────────────────────────────

/// Someone a comment names: its author, a mentioned person, who resolved a
/// thread. Only what any reader of the file may see next to a comment —
/// never an email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonRef {
    pub id: Uuid,
    pub username: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub is_external: bool,
}

/// The organization's people, as comments need them. Row-level security
/// keeps every lookup inside the caller's organization.
#[async_trait]
pub trait PeopleDirectoryPort: Send + Sync {
    /// Active accounts with these usernames (lowercase), in any order.
    /// Unknown names are simply absent.
    async fn find_active_by_usernames(
        &self,
        usernames: &[String],
    ) -> Result<Vec<PersonRef>, DomainError>;

    /// Accounts with these ids, active or not (a former colleague's
    /// comment keeps its name while the account exists). Deleted accounts
    /// are absent.
    async fn get_people(&self, ids: &[Uuid]) -> Result<Vec<PersonRef>, DomainError>;
}

// ── Comments ────────────────────────────────────────────────────────────

/// Where in the file a thread points. All optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentAnchor {
    /// The text the thread is about, as the commenter saw it.
    pub quote: Option<String>,
    /// A line range (from 1) in a text file.
    pub start_line: Option<i32>,
    pub end_line: Option<i32>,
    /// A page (from 1) of a PDF.
    pub page: Option<i32>,
}

impl CommentAnchor {
    pub fn is_empty(&self) -> bool {
        self.quote.is_none() && self.start_line.is_none() && self.page.is_none()
    }
}

/// Which content a comment was written on, compared with the file now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnchorVersion {
    /// The file's current content.
    Current,
    /// Content the file has since replaced, still kept as this version.
    Earlier {
        version_id: Uuid,
        modified_at: DateTime<Utc>,
    },
    /// Content the file no longer keeps (its version was pruned).
    Gone,
    /// Written before anything was recorded (no content hash).
    Unknown,
}

/// One `collab.comments` row, with its version anchor already resolved.
#[derive(Debug, Clone)]
pub struct StoredComment {
    pub id: Uuid,
    pub file_id: Uuid,
    /// `None` for the first comment of a thread.
    pub thread_id: Option<Uuid>,
    pub author_id: Uuid,
    pub body: String,
    pub mentioned_user_ids: Vec<Uuid>,
    pub anchor: CommentAnchor,
    pub version: AnchorVersion,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<Uuid>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub deleted_by: Option<Uuid>,
}

/// A comment to insert.
#[derive(Debug, Clone)]
pub struct NewComment {
    pub file_id: Uuid,
    pub thread_id: Option<Uuid>,
    pub author_id: Uuid,
    pub body: String,
    pub mentioned_user_ids: Vec<Uuid>,
    /// The file's content hash at the moment of writing.
    pub content_hash: Option<String>,
    pub anchor: CommentAnchor,
}

#[async_trait]
pub trait CommentRepository: Send + Sync {
    /// Every comment on the file, deleted ones included (they keep their
    /// thread's shape), oldest first.
    async fn list_for_file(&self, file_id: Uuid) -> Result<Vec<StoredComment>, DomainError>;

    async fn get(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
    ) -> Result<Option<StoredComment>, DomainError>;

    /// How many comments the file has (deleted ones included): the cap
    /// on a file's discussion counts rows, not what is shown.
    async fn count_for_file(&self, file_id: Uuid) -> Result<i64, DomainError>;

    /// Insert and return the new comment's id.
    async fn insert(&self, comment: &NewComment) -> Result<Uuid, DomainError>;

    /// Replace a live comment's text. `false` when it is missing or
    /// deleted.
    async fn update_body(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
        body: &str,
        mentioned_user_ids: &[Uuid],
    ) -> Result<bool, DomainError>;

    /// Resolve (`Some(by)`) or reopen (`None`) a thread, by its first
    /// comment. `false` when there is no such live thread or it already
    /// is in that state.
    async fn set_resolved(
        &self,
        file_id: Uuid,
        thread_id: Uuid,
        by: Option<Uuid>,
    ) -> Result<bool, DomainError>;

    /// Delete a comment: its text goes, its row stays so the thread keeps
    /// its replies. `false` when it is missing or already deleted.
    async fn soft_delete(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
        by: Uuid,
    ) -> Result<bool, DomainError>;

    /// Who wrote in the thread (its first comment and live replies),
    /// distinct, at most `limit`.
    async fn thread_participants(
        &self,
        file_id: Uuid,
        thread_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Uuid>, DomainError>;
}

// ── Suggestions ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionStatus {
    Open,
    Accepted,
    Rejected,
    Withdrawn,
}

impl SuggestionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Withdrawn => "withdrawn",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            "withdrawn" => Some(Self::Withdrawn),
            _ => None,
        }
    }
}

/// One `collab.suggestions` row. `proposed_text` is empty in listings
/// (`list_for_file`), which carry only its length.
#[derive(Debug, Clone)]
pub struct StoredSuggestion {
    pub id: Uuid,
    pub file_id: Uuid,
    pub author_id: Uuid,
    pub summary: String,
    pub mentioned_user_ids: Vec<Uuid>,
    pub base_hash: String,
    pub proposed_text: String,
    pub proposed_len: i64,
    pub proposed_hash: String,
    pub status: SuggestionStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    pub decided_by: Option<Uuid>,
    pub decision_note: Option<String>,
    pub result_hash: Option<String>,
    pub merged: bool,
    /// When an accept took the lease, if one holds or held it (a lease
    /// older than the service's limit is free).
    pub applying_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct NewSuggestion {
    pub file_id: Uuid,
    pub author_id: Uuid,
    pub summary: String,
    pub mentioned_user_ids: Vec<Uuid>,
    pub base_hash: String,
    pub proposed_text: String,
    pub proposed_hash: String,
}

/// A change to an open suggestion by its author.
#[derive(Debug, Clone)]
pub struct SuggestionRevision {
    pub summary: String,
    pub mentioned_user_ids: Vec<Uuid>,
    pub base_hash: String,
    pub proposed_text: String,
    pub proposed_hash: String,
}

/// How a suggestion was closed without being applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionClosing {
    Rejected,
    Withdrawn,
}

#[async_trait]
pub trait SuggestionRepository: Send + Sync {
    /// The file's suggestions without their text: open ones first, then
    /// newest first, at most `limit`.
    async fn list_for_file(
        &self,
        file_id: Uuid,
        limit: i64,
    ) -> Result<Vec<StoredSuggestion>, DomainError>;

    /// One suggestion, with its text.
    async fn get(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
    ) -> Result<Option<StoredSuggestion>, DomainError>;

    /// Open suggestions on the file: all, and the author's.
    async fn count_open(&self, file_id: Uuid, author_id: Uuid) -> Result<(i64, i64), DomainError>;

    async fn insert(&self, suggestion: &NewSuggestion) -> Result<Uuid, DomainError>;

    /// Replace an open suggestion's text, by its author. `false` when it
    /// is not open, not theirs, or an accept holds a lease younger than
    /// `lease_secs`.
    async fn revise(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        author_id: Uuid,
        revision: &SuggestionRevision,
        lease_secs: i64,
    ) -> Result<bool, DomainError>;

    /// Take the accept lease: the suggestion must be open and nobody else
    /// may be applying it (a lease older than `lease_secs` is free).
    /// Returns the suggestion, with its text, when taken.
    async fn claim_apply(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        lease_secs: i64,
    ) -> Result<Option<StoredSuggestion>, DomainError>;

    /// Give the lease back after a failed accept: the suggestion stays
    /// open.
    async fn release_apply(&self, file_id: Uuid, suggestion_id: Uuid) -> Result<(), DomainError>;

    /// Record a successful accept, under the lease.
    async fn finish_accept(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        decided_by: Uuid,
        note: Option<&str>,
        result_hash: &str,
        merged: bool,
    ) -> Result<bool, DomainError>;

    /// Reject or withdraw an open suggestion nobody is applying. `false`
    /// when it is not open or an accept is writing it.
    async fn close(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        closing: SuggestionClosing,
        by: Uuid,
        note: Option<&str>,
        lease_secs: i64,
    ) -> Result<bool, DomainError>;
}

// ── The organization's switch ───────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct StoredCommentSettings {
    pub enabled: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait CommentSettingsStorePort: Send + Sync {
    /// The current organization's row, if an administrator ever set one.
    async fn get(&self) -> Result<Option<StoredCommentSettings>, DomainError>;
    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError>;
}

// ── A file's text, for suggestions ──────────────────────────────────────

/// What comments and suggestions need to know about a live file.
#[derive(Debug, Clone)]
pub struct FileHead {
    pub id: Uuid,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    /// The current content hash (the version anchor, the CAS token).
    pub content_hash: String,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
}

#[async_trait]
pub trait FileTextPort: Send + Sync {
    /// The live (not trashed) file, or `NotFound`.
    async fn head(&self, file_id: Uuid) -> Result<FileHead, DomainError>;

    /// The content `hash` names, as text, if it is the file's current
    /// content or one of its retained versions. `Ok(None)` when it is
    /// neither (pruned, or never this file's), or not UTF-8, or longer
    /// than `max_bytes`.
    async fn read_text(
        &self,
        file_id: Uuid,
        hash: &str,
        max_bytes: u64,
    ) -> Result<Option<String>, DomainError>;

    /// Whether `hash` is the file's current content or a retained version.
    async fn knows_content(&self, file_id: Uuid, hash: &str) -> Result<bool, DomainError>;

    /// Make `text` the file's new content on behalf of `caller_id`
    /// through the ordinary save path (virus scan, quota, the previous
    /// content kept as a version, caches, search, sync etags), only if the
    /// file still holds `expected_hash` (`PreconditionFailed` otherwise).
    /// The save path checks `Update` again. Returns the new content hash.
    async fn write_text(
        &self,
        caller_id: Uuid,
        file_id: Uuid,
        text: String,
        expected_hash: &str,
    ) -> Result<String, DomainError>;
}
