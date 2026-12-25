//! DTOs for comments and suggestions on files (M4):
//! `/api/files/{id}/comments`, `/api/files/{id}/suggestions`,
//! `GET /api/comments/status` and the organization's switch
//! (`GET/PUT /api/admin/tenant/comments`).
//!
//! People are listed once per response (`people`) and named by id
//! elsewhere, so a long discussion does not repeat its participants. A
//! person missing from `people` is a former account. No email address is
//! ever included: anyone who may read the file sees these.
//! Design: `docs/architecture/comments-and-suggestions.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Someone named in a discussion.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentPersonDto {
    pub id: Uuid,
    pub username: String,
    #[schema(nullable)]
    pub given_name: Option<String>,
    #[schema(nullable)]
    pub family_name: Option<String>,
    /// A guest from outside the organization.
    pub is_external: bool,
}

/// Where in the file a thread points. Every field is optional; an empty
/// anchor is a comment on the whole file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommentAnchorDto {
    /// The text the thread is about (at most 1000 characters).
    #[serde(default)]
    #[schema(nullable)]
    pub quote: Option<String>,
    /// First line (from 1) of a range in a text file.
    #[serde(default)]
    #[schema(nullable)]
    pub start_line: Option<i32>,
    /// Last line of the range; needs `start_line`. Defaults to it.
    #[serde(default)]
    #[schema(nullable)]
    pub end_line: Option<i32>,
    /// A page (from 1) of a PDF.
    #[serde(default)]
    #[schema(nullable)]
    pub page: Option<i32>,
}

/// Which content a thread was written on, compared with the file now.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentVersionDto {
    /// `current` (the file's content now), `earlier` (content since
    /// replaced, still kept as `version_id`), `gone` (content no longer
    /// kept) or `unknown`.
    pub state: String,
    /// With `earlier`: the version, as `/api/files/{id}/versions` lists it.
    #[schema(nullable)]
    pub version_id: Option<Uuid>,
    /// With `earlier`: when that content was written.
    #[schema(nullable)]
    pub modified_at: Option<DateTime<Utc>>,
}

/// One comment.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentDto {
    pub id: Uuid,
    pub file_id: Uuid,
    /// The thread's first comment; `null` for that comment itself.
    #[schema(nullable)]
    pub thread_id: Option<Uuid>,
    pub author_id: Uuid,
    /// Plain text. `@username` names someone in `mentions`. Empty once
    /// deleted.
    pub body: String,
    /// People the comment mentions who could see the file when it was
    /// written (and were told).
    pub mentions: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
    #[schema(nullable)]
    pub edited_at: Option<DateTime<Utc>>,
    pub deleted: bool,
    /// Deleted by someone other than its author (a moderator).
    pub moderated: bool,
}

/// A thread: its first comment, its replies, and its state.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentThreadDto {
    /// The first comment's id.
    pub id: Uuid,
    pub root: CommentDto,
    /// Oldest first.
    pub replies: Vec<CommentDto>,
    pub anchor: CommentAnchorDto,
    pub version: CommentVersionDto,
    pub resolved: bool,
    #[schema(nullable)]
    pub resolved_at: Option<DateTime<Utc>>,
    #[schema(nullable)]
    pub resolved_by: Option<Uuid>,
}

/// `GET /api/files/{id}/comments`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct FileCommentsDto {
    pub file_id: Uuid,
    /// Open threads and resolved ones, oldest first. A thread whose every
    /// comment was deleted is left out.
    pub threads: Vec<CommentThreadDto>,
    /// Everyone the threads name.
    pub people: Vec<CommentPersonDto>,
    /// The file's current content hash (what a new comment is anchored to).
    pub content_hash: String,
    /// The caller may write, reply, resolve and reopen.
    pub can_comment: bool,
    /// The caller may delete other people's comments.
    pub can_moderate: bool,
    /// The caller may accept and reject suggestions.
    pub can_review: bool,
    /// The file is text small enough to take suggestions.
    pub suggestions_supported: bool,
    pub open_suggestions: u32,
}

/// Body of `POST /api/files/{id}/comments`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateCommentDto {
    /// 1 to 10,000 characters. `@username` mentions someone.
    pub body: String,
    /// Reply to this thread (its first comment's id). Omit to start one.
    #[serde(default)]
    #[schema(nullable)]
    pub thread_id: Option<Uuid>,
    /// Where a new thread points. Not allowed on a reply.
    #[serde(default)]
    pub anchor: CommentAnchorDto,
}

/// Body of `PATCH /api/files/{id}/comments/{comment_id}`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UpdateCommentDto {
    pub body: String,
}

/// What a write returns: the comment, the people it names, and the
/// `@names` that did not reach anyone (no such person, or they cannot see
/// the file: the two are not told apart).
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentWriteResultDto {
    pub comment: CommentDto,
    pub people: Vec<CommentPersonDto>,
    pub unreachable_mentions: Vec<String>,
}

// ── Suggestions ─────────────────────────────────────────────────────────

/// One suggestion, without its text.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SuggestionDto {
    pub id: Uuid,
    pub file_id: Uuid,
    pub author_id: Uuid,
    /// What it changes and why, in the author's words (may be empty).
    pub summary: String,
    pub mentions: Vec<Uuid>,
    /// `open`, `accepted`, `rejected` or `withdrawn`.
    pub status: String,
    /// The content it was written against.
    pub base_content_hash: String,
    /// The file has changed since (`open` only): accepting merges.
    pub behind: bool,
    /// Size of the proposed text in bytes.
    pub proposed_size: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[schema(nullable)]
    pub decided_at: Option<DateTime<Utc>>,
    #[schema(nullable)]
    pub decided_by: Option<Uuid>,
    #[schema(nullable)]
    pub decision_note: Option<String>,
    /// Accepted through a three-way merge with later changes.
    pub merged: bool,
    /// An accept is writing the file right now.
    pub applying: bool,
}

/// `GET /api/files/{id}/suggestions`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct FileSuggestionsDto {
    pub file_id: Uuid,
    /// Newest first.
    pub suggestions: Vec<SuggestionDto>,
    pub people: Vec<CommentPersonDto>,
    pub content_hash: String,
    /// The caller may propose (and withdraw or update their own).
    pub can_suggest: bool,
    /// The caller may accept and reject.
    pub can_review: bool,
    /// The file is text small enough to take suggestions.
    pub supported: bool,
}

/// One line of a diff.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct DiffLineDto {
    /// `context`, `add` or `remove`.
    pub kind: String,
    /// Without its line ending.
    pub text: String,
}

/// A run of changed lines with context, as in a unified diff.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct DiffHunkDto {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLineDto>,
}

/// `GET /api/files/{id}/suggestions/{suggestion_id}`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct SuggestionDetailDto {
    pub suggestion: SuggestionDto,
    pub people: Vec<CommentPersonDto>,
    pub proposed_text: String,
    /// For an open suggestion, against the file now:
    /// `up_to_date` (written against the current content), `clean` (the
    /// file changed since and the changes merge), `conflict` (they touch
    /// the same lines), `base_gone` (the content it was written against
    /// is no longer kept), `applied` (the file already holds this text),
    /// `unsupported` (the file is no longer text this server merges).
    /// `closed` once accepted, rejected or withdrawn.
    pub merge: String,
    /// What accepting would change in the file now (`up_to_date`,
    /// `clean`); for `conflict` and `closed`, what the author changed in
    /// the content they started from; for `base_gone`, how the proposed
    /// text differs from the file now.
    pub diff: Vec<DiffHunkDto>,
    /// The diff was cut at 5,000 lines.
    pub diff_truncated: bool,
    /// For an open suggestion that is behind: a text to update it from —
    /// the merge with conflict markers where the changes collide, or the
    /// proposed text when the starting content is gone. Base it on
    /// `content_hash`. `null` otherwise.
    #[schema(nullable)]
    pub rebase_text: Option<String>,
    /// The file's current content hash.
    pub content_hash: String,
}

/// Body of `POST /api/files/{id}/suggestions` and
/// `PUT /api/files/{id}/suggestions/{suggestion_id}`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WriteSuggestionDto {
    /// The content hash the text was edited from: the file's current one,
    /// or a version it still keeps.
    pub base_content_hash: String,
    /// The whole new text (UTF-8, at most 1 MiB).
    pub proposed_text: String,
    /// What it changes and why (at most 2,000 characters). `@username`
    /// mentions someone.
    #[serde(default)]
    pub summary: String,
}

/// Body of the accept and reject calls.
#[derive(Debug, Clone, Default, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DecideSuggestionDto {
    /// A word to the author (at most 2,000 characters).
    #[serde(default)]
    #[schema(nullable)]
    pub note: Option<String>,
}

// ── The organization's switch ───────────────────────────────────────────

/// `GET /api/comments/status`: whether the caller's organization has
/// comments on, for any member deciding whether to show them.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentsStatusDto {
    pub enabled: bool,
}

/// Whether this organization lets its people comment and suggest edits.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct CommentSettingsDto {
    pub enabled: bool,
    /// What `enabled` is when no administrator has set it.
    pub default_enabled: bool,
    /// The administrator who last changed it; `null` if never set.
    #[schema(nullable)]
    pub updated_by: Option<Uuid>,
    #[schema(nullable)]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Body of `PUT /api/admin/tenant/comments`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetCommentSettingsDto {
    pub enabled: bool,
}
