//! Suggested edits to text and Markdown files (M4): someone who may
//! comment proposes a new text; someone who may update the file accepts
//! or rejects it.
//!
//! **Who may do what** (the engine decides each, on the FILE):
//!
//! | action | needs |
//! |---|---|
//! | see suggestions and their text | `Read` |
//! | propose | `Comment` and `Read` |
//! | update or withdraw one's own | its author (`Comment` to update) |
//! | accept or reject | `Update` and `Read` (a reviewer) |
//!
//! So a `commenter` can propose but not apply, and the change only
//! reaches the file through a reviewer. Same switch as comments.
//!
//! **Versions.** A suggestion records the content it was written against
//! (`base_hash`: the file's current content or a version it still keeps).
//! Accepting when the file has not changed writes the proposed text;
//! when it has, the two sets of changes are merged three ways and the
//! result is written only if they touch different lines. A collision, or
//! a starting content no longer kept, refuses the accept
//! (`SuggestionConflict`, 409) and offers the author a text to update the
//! suggestion from (the merge with conflict markers). The server never
//! writes conflict markers into a file.
//!
//! **Writing.** An accept goes through the ordinary save path
//! (`FileTextPort::write_text`): virus scan, quota, the previous content
//! kept as a version, caches, search, sync etags, and a compare-and-swap
//! on the content the merge was computed against, so a save made in
//! between is never overwritten. One accept at a time per suggestion (a
//! lease in the row); the row only becomes `accepted` once the write
//! succeeded, so a failure leaves it open to try again.
//!
//! Design: `docs/architecture/comments-and-suggestions.md`.

use std::sync::Arc;

use uuid::Uuid;

use crate::application::dtos::comment_dto::{
    DecideSuggestionDto, FileSuggestionsDto, SuggestionDetailDto, SuggestionDto, WriteSuggestionDto,
};
use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::ports::comment_ports::{
    FileHead, NewSuggestion, StoredSuggestion, SuggestionClosing, SuggestionRepository,
    SuggestionRevision, SuggestionStatus,
};
use crate::application::services::comment_service::{Action, CommentService, excerpt};
use crate::application::services::suggestion_text::{self, Merge};
use crate::common::errors::{DomainError, ErrorKind};
use crate::domain::entities::notification::{FileDiscussionPayload, kind};
use crate::domain::services::authorization::Permission;

/// Most open suggestions one file keeps.
pub const MAX_OPEN_PER_FILE: i64 = 100;
/// Most open suggestions one person keeps on one file.
pub const MAX_OPEN_PER_AUTHOR: i64 = 20;
/// Longest summary or decision note, in characters.
pub const MAX_NOTE_CHARS: usize = 2_000;
/// How long one accept may hold a suggestion before another may try.
pub const APPLY_LEASE_SECS: i64 = 120;
/// Most suggestions one listing returns (every open one fits: see
/// [`MAX_OPEN_PER_FILE`]; the rest are the latest settled ones).
pub const MAX_LISTED: i64 = 200;

pub struct SuggestionService {
    comments: Arc<CommentService>,
    suggestions: Arc<dyn SuggestionRepository>,
}

/// What an open suggestion would do to the file now.
enum MergeState {
    UpToDate { diff_from: String },
    Clean { current: String, merged: String },
    Conflict { base: String, marked: String },
    BaseGone { current: String },
    Applied,
    Unsupported,
}

impl SuggestionService {
    pub fn new(comments: Arc<CommentService>, suggestions: Arc<dyn SuggestionRepository>) -> Self {
        Self {
            comments,
            suggestions,
        }
    }

    fn supported(head: &FileHead) -> bool {
        suggestion_text::is_text_file(&head.name, &head.mime_type)
            && head.size <= suggestion_text::MAX_TEXT_BYTES
    }

    fn require_supported(head: &FileHead) -> Result<(), DomainError> {
        if Self::supported(head) {
            return Ok(());
        }
        Err(DomainError::new(
            ErrorKind::UnsupportedOperation,
            "Suggestion",
            "suggested edits are for text and Markdown files up to 1 MiB",
        ))
    }

    fn dto(s: &StoredSuggestion, current_hash: &str) -> SuggestionDto {
        let open = s.status == SuggestionStatus::Open;
        SuggestionDto {
            id: s.id,
            file_id: s.file_id,
            author_id: s.author_id,
            summary: s.summary.clone(),
            mentions: s.mentioned_user_ids.clone(),
            status: s.status.as_str().to_string(),
            base_content_hash: s.base_hash.clone(),
            behind: open && s.base_hash != current_hash,
            proposed_size: s.proposed_len,
            created_at: s.created_at,
            updated_at: s.updated_at,
            decided_at: s.decided_at,
            decided_by: s.decided_by,
            decision_note: s.decision_note.clone(),
            merged: s.merged,
            applying: open && Self::lease_held(s),
        }
    }

    fn lease_held(s: &StoredSuggestion) -> bool {
        s.applying_since
            .is_some_and(|since| (chrono::Utc::now() - since).num_seconds() < APPLY_LEASE_SECS)
    }

    fn people_of(s: &StoredSuggestion) -> Vec<Uuid> {
        let mut ids = vec![s.author_id];
        ids.extend(s.mentioned_user_ids.iter().copied());
        ids.extend(s.decided_by);
        ids
    }

    async fn get_or_404(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
    ) -> Result<StoredSuggestion, DomainError> {
        self.suggestions
            .get(file_id, suggestion_id)
            .await?
            .ok_or_else(|| DomainError::not_found("Suggestion", suggestion_id.to_string()))
    }

    /// The text `hash` names in this file, if it is still kept and is
    /// text this service handles.
    async fn text(&self, file_id: Uuid, hash: &str) -> Result<Option<String>, DomainError> {
        self.comments
            .files()
            .read_text(file_id, hash, suggestion_text::MAX_TEXT_BYTES)
            .await
    }

    async fn merge_state(
        &self,
        head: &FileHead,
        s: &StoredSuggestion,
    ) -> Result<MergeState, DomainError> {
        if head.content_hash == s.proposed_hash {
            return Ok(MergeState::Applied);
        }
        let Some(current) = self.text(head.id, &head.content_hash).await? else {
            return Ok(MergeState::Unsupported);
        };
        if current == s.proposed_text {
            return Ok(MergeState::Applied);
        }
        if s.base_hash == head.content_hash {
            return Ok(MergeState::UpToDate { diff_from: current });
        }
        let Some(base) = self.text(head.id, &s.base_hash).await? else {
            return Ok(MergeState::BaseGone { current });
        };
        Ok(
            match suggestion_text::three_way(&base, &current, &s.proposed_text) {
                Merge::Clean(merged) => MergeState::Clean { current, merged },
                Merge::Conflict(marked) => MergeState::Conflict { base, marked },
            },
        )
    }

    async fn detail(
        &self,
        head: &FileHead,
        s: StoredSuggestion,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let (merge, (diff, diff_truncated), rebase_text) = if s.status != SuggestionStatus::Open {
            let base = self.text(head.id, &s.base_hash).await?.unwrap_or_default();
            (
                "closed",
                suggestion_text::diff_hunks(&base, &s.proposed_text),
                None,
            )
        } else {
            match self.merge_state(head, &s).await? {
                MergeState::Applied => ("applied", (Vec::new(), false), None),
                MergeState::Unsupported => ("unsupported", (Vec::new(), false), None),
                MergeState::UpToDate { diff_from } => (
                    "up_to_date",
                    suggestion_text::diff_hunks(&diff_from, &s.proposed_text),
                    None,
                ),
                MergeState::Clean { current, merged } => (
                    "clean",
                    suggestion_text::diff_hunks(&current, &merged),
                    Some(merged),
                ),
                MergeState::Conflict { base, marked } => (
                    "conflict",
                    suggestion_text::diff_hunks(&base, &s.proposed_text),
                    Some(marked),
                ),
                MergeState::BaseGone { current } => (
                    "base_gone",
                    suggestion_text::diff_hunks(&current, &s.proposed_text),
                    Some(s.proposed_text.clone()),
                ),
            }
        };
        let people = self.comments.people_dtos(Self::people_of(&s)).await?;
        Ok(SuggestionDetailDto {
            suggestion: Self::dto(&s, &head.content_hash),
            people,
            proposed_text: s.proposed_text,
            merge: merge.to_string(),
            diff,
            diff_truncated,
            rebase_text,
            content_hash: head.content_hash.clone(),
        })
    }

    fn validate_note(note: &str, what: &'static str) -> Result<(), DomainError> {
        if note.chars().count() > MAX_NOTE_CHARS {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Suggestion",
                format!("a {what} holds at most {MAX_NOTE_CHARS} characters"),
            ));
        }
        if note.contains('\0') {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Suggestion",
                format!("a {what} cannot contain a NUL character"),
            ));
        }
        Ok(())
    }

    /// Check a proposed text against the file and its starting content.
    async fn validate_write(
        &self,
        head: &FileHead,
        dto: &WriteSuggestionDto,
    ) -> Result<String, DomainError> {
        Self::require_supported(head)?;
        Self::validate_note(&dto.summary, "summary")?;
        if dto.proposed_text.len() as u64 > suggestion_text::MAX_TEXT_BYTES {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Suggestion",
                "a suggested text holds at most 1 MiB",
            ));
        }
        if !suggestion_text::is_acceptable_text(&dto.proposed_text) {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Suggestion",
                "a suggested text cannot contain a NUL character",
            ));
        }
        if !self
            .comments
            .files()
            .knows_content(head.id, &dto.base_content_hash)
            .await?
        {
            return Err(DomainError::new(
                ErrorKind::PreconditionFailed,
                "Suggestion",
                "the content this was edited from is no longer kept; reload the file and edit again",
            ));
        }
        let proposed_hash = suggestion_text::text_hash(&dto.proposed_text);
        if proposed_hash == dto.base_content_hash {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Suggestion",
                "this suggestion changes nothing",
            ));
        }
        Ok(proposed_hash)
    }

    // ── Reading ────────────────────────────────────────────────────────

    pub async fn list_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
    ) -> Result<FileSuggestionsDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let head = self
            .comments
            .require_read(authorization, caller_id, file_id, Action::List)
            .await?;
        let rows = self.suggestions.list_for_file(file_id, MAX_LISTED).await?;
        let people = self
            .comments
            .people_dtos(rows.iter().flat_map(Self::people_of))
            .await?;
        let can_suggest =
            CommentService::can(authorization, caller_id, file_id, Permission::Comment).await?;
        let can_review =
            CommentService::can(authorization, caller_id, file_id, Permission::Update).await?;
        Ok(FileSuggestionsDto {
            file_id,
            suggestions: rows
                .iter()
                .map(|s| Self::dto(s, &head.content_hash))
                .collect(),
            people,
            supported: Self::supported(&head),
            content_hash: head.content_hash,
            can_suggest,
            can_review,
        })
    }

    pub async fn get_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        suggestion_id: Uuid,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let head = self
            .comments
            .require_read(authorization, caller_id, file_id, Action::List)
            .await?;
        let s = self.get_or_404(file_id, suggestion_id).await?;
        self.detail(&head, s).await
    }

    // ── Proposing ──────────────────────────────────────────────────────

    pub async fn create_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        dto: WriteSuggestionDto,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let head = self
            .comments
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Comment,
                Action::Suggest,
            )
            .await?;
        let proposed_hash = self.validate_write(&head, &dto).await?;
        let (open, mine) = self.suggestions.count_open(file_id, caller_id).await?;
        if open >= MAX_OPEN_PER_FILE || mine >= MAX_OPEN_PER_AUTHOR {
            return Err(CommentService::refuse(
                "too_many",
                ErrorKind::Conflict,
                caller_id,
                file_id,
                file_id,
                "this file has as many open suggestions as it can take; settle some first",
            ));
        }
        let (mentioned, _unreachable) = self
            .comments
            .resolve_mentions(authorization, caller_id, file_id, &dto.summary)
            .await?;
        let mentioned_ids: Vec<Uuid> = mentioned.iter().map(|p| p.id).collect();
        let id = self
            .suggestions
            .insert(&NewSuggestion {
                file_id,
                author_id: caller_id,
                summary: dto.summary.clone(),
                mentioned_user_ids: mentioned_ids.clone(),
                base_hash: dto.base_content_hash.clone(),
                proposed_text: dto.proposed_text,
                proposed_hash,
            })
            .await?;

        // Tell the people likely to review it (whoever created the file
        // and last changed it, if they may update it), and anyone named.
        let mut reviewers = Vec::new();
        for candidate in [head.created_by, head.updated_by].into_iter().flatten() {
            if candidate != caller_id
                && !reviewers.contains(&candidate)
                && CommentService::can(authorization, candidate, file_id, Permission::Update)
                    .await?
            {
                reviewers.push(candidate);
            }
        }
        let payload = FileDiscussionPayload {
            file_id,
            file_name: head.name.clone(),
            actor_id: caller_id,
            actor_name: self.comments.display_name(caller_id).await,
            thread_id: None,
            comment_id: None,
            suggestion_id: Some(id),
            excerpt: (!dto.summary.trim().is_empty()).then(|| excerpt(&dto.summary)),
            outcome: None,
        };
        self.comments
            .notify(
                reviewers.into_iter().chain(mentioned_ids),
                kind::SUGGESTION_CREATED,
                &payload,
            )
            .await;

        let s = self.get_or_404(file_id, id).await?;
        self.detail(&head, s).await
    }

    /// Replace one's own open suggestion (typically to bring it up to date
    /// with the file).
    pub async fn revise_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        suggestion_id: Uuid,
        dto: WriteSuggestionDto,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let head = self
            .comments
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Comment,
                Action::Suggest,
            )
            .await?;
        let existing = self.get_or_404(file_id, suggestion_id).await?;
        if existing.author_id != caller_id {
            return Err(CommentService::refuse(
                "not_author",
                ErrorKind::AccessDenied,
                caller_id,
                file_id,
                suggestion_id,
                "only its author can change a suggestion",
            ));
        }
        if existing.status != SuggestionStatus::Open {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                "this suggestion was already settled",
            ));
        }
        let proposed_hash = self.validate_write(&head, &dto).await?;
        let (mentioned, _unreachable) = self
            .comments
            .resolve_mentions(authorization, caller_id, file_id, &dto.summary)
            .await?;
        let revised = self
            .suggestions
            .revise(
                file_id,
                suggestion_id,
                caller_id,
                &SuggestionRevision {
                    summary: dto.summary,
                    mentioned_user_ids: mentioned.iter().map(|p| p.id).collect(),
                    base_hash: dto.base_content_hash,
                    proposed_text: dto.proposed_text,
                    proposed_hash,
                },
                APPLY_LEASE_SECS,
            )
            .await?;
        if !revised {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                "this suggestion is being applied or was already settled",
            ));
        }
        let s = self.get_or_404(file_id, suggestion_id).await?;
        self.detail(&head, s).await
    }

    /// Take back one's own open suggestion. Needs only `Read`: someone who
    /// lost the right to comment can still withdraw what they proposed.
    pub async fn withdraw_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        suggestion_id: Uuid,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let head = self
            .comments
            .require_read(authorization, caller_id, file_id, Action::Suggest)
            .await?;
        let existing = self.get_or_404(file_id, suggestion_id).await?;
        if existing.author_id != caller_id {
            return Err(CommentService::refuse(
                "not_author",
                ErrorKind::AccessDenied,
                caller_id,
                file_id,
                suggestion_id,
                "only its author can withdraw a suggestion",
            ));
        }
        self.close(
            &head,
            existing,
            SuggestionClosing::Withdrawn,
            caller_id,
            None,
        )
        .await
    }

    // ── Reviewing ──────────────────────────────────────────────────────

    pub async fn reject_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        suggestion_id: Uuid,
        dto: DecideSuggestionDto,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let note = dto.note.filter(|n| !n.trim().is_empty());
        if let Some(n) = &note {
            Self::validate_note(n, "note")?;
        }
        let head = self
            .comments
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Update,
                Action::Review,
            )
            .await?;
        let existing = self.get_or_404(file_id, suggestion_id).await?;
        let author = existing.author_id;
        let detail = self
            .close(
                &head,
                existing,
                SuggestionClosing::Rejected,
                caller_id,
                note.as_deref(),
            )
            .await?;
        self.tell_author(&head, author, caller_id, suggestion_id, "rejected", note)
            .await;
        Ok(detail)
    }

    async fn close(
        &self,
        head: &FileHead,
        existing: StoredSuggestion,
        closing: SuggestionClosing,
        caller_id: Uuid,
        note: Option<&str>,
    ) -> Result<SuggestionDetailDto, DomainError> {
        if existing.status != SuggestionStatus::Open {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                "this suggestion was already settled",
            ));
        }
        if !self
            .suggestions
            .close(
                head.id,
                existing.id,
                closing,
                caller_id,
                note,
                APPLY_LEASE_SECS,
            )
            .await?
        {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                "this suggestion is being applied or was already settled",
            ));
        }
        let s = self.get_or_404(head.id, existing.id).await?;
        self.detail(head, s).await
    }

    async fn tell_author(
        &self,
        head: &FileHead,
        author: Uuid,
        reviewer: Uuid,
        suggestion_id: Uuid,
        outcome: &'static str,
        note: Option<String>,
    ) {
        if author == reviewer {
            return;
        }
        let payload = FileDiscussionPayload {
            file_id: head.id,
            file_name: head.name.clone(),
            actor_id: reviewer,
            actor_name: self.comments.display_name(reviewer).await,
            thread_id: None,
            comment_id: None,
            suggestion_id: Some(suggestion_id),
            excerpt: note.map(|n| excerpt(&n)),
            outcome: Some(outcome.to_string()),
        };
        self.comments
            .notify([author], kind::SUGGESTION_DECIDED, &payload)
            .await;
    }

    /// Apply a suggestion to the file. See the module docs for the merge
    /// and the guarantees around the write.
    pub async fn accept_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        suggestion_id: Uuid,
        dto: DecideSuggestionDto,
    ) -> Result<SuggestionDetailDto, DomainError> {
        let file_id = CommentService::parse_file_id(file_id)?;
        let note = dto.note.filter(|n| !n.trim().is_empty());
        if let Some(n) = &note {
            Self::validate_note(n, "note")?;
        }
        self.comments
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Update,
                Action::Review,
            )
            .await?;

        let Some(claimed) = self
            .suggestions
            .claim_apply(file_id, suggestion_id, APPLY_LEASE_SECS)
            .await?
        else {
            let existing = self.get_or_404(file_id, suggestion_id).await?;
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                if existing.status == SuggestionStatus::Open {
                    "another reviewer is applying this suggestion right now"
                } else {
                    "this suggestion was already settled"
                },
            ));
        };

        let applied = self.apply(caller_id, &claimed).await;
        let (result_hash, merged) = match applied {
            Ok(done) => done,
            Err(e) => {
                if let Err(release) = self.suggestions.release_apply(file_id, suggestion_id).await {
                    tracing::warn!(
                        "suggestion {suggestion_id}: the accept lease could not be released (it expires on its own): {release}"
                    );
                }
                return Err(e);
            }
        };
        if !self
            .suggestions
            .finish_accept(
                file_id,
                suggestion_id,
                caller_id,
                note.as_deref(),
                &result_hash,
                merged,
            )
            .await?
        {
            // The file holds the text; the row could not be closed (the
            // lease expired and someone else settled it meanwhile). A new
            // accept sees the text already applied and closes it.
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "Suggestion",
                "the file was updated, but the suggestion was settled by someone else meanwhile",
            ));
        }
        tracing::debug!(
            target: "oxicloud::comments",
            caller_id = %caller_id,
            file_id = %file_id,
            suggestion_id = %suggestion_id,
            merged,
            "suggestion accepted",
        );
        let head = self.comments.files().head(file_id).await?;
        self.tell_author(
            &head,
            claimed.author_id,
            caller_id,
            suggestion_id,
            "accepted",
            note,
        )
        .await;
        let s = self.get_or_404(file_id, suggestion_id).await?;
        self.detail(&head, s).await
    }

    /// Write the suggestion into the file, merging if the file moved.
    /// Returns the file's content hash afterwards and whether a merge was
    /// needed. Holds the lease; never writes conflict markers.
    async fn apply(
        &self,
        caller_id: Uuid,
        s: &StoredSuggestion,
    ) -> Result<(String, bool), DomainError> {
        let files = self.comments.files();
        let head = files.head(s.file_id).await?;
        Self::require_supported(&head)?;
        let conflict =
            |why: &'static str| DomainError::new(ErrorKind::SuggestionConflict, "Suggestion", why);
        match self.merge_state(&head, s).await? {
            MergeState::Applied => Ok((head.content_hash, false)),
            MergeState::Unsupported => Err(DomainError::new(
                ErrorKind::UnsupportedOperation,
                "Suggestion",
                "the file is no longer text this server can merge",
            )),
            MergeState::UpToDate { .. } => {
                let hash = files
                    .write_text(
                        caller_id,
                        s.file_id,
                        s.proposed_text.clone(),
                        &head.content_hash,
                    )
                    .await?;
                Ok((hash, false))
            }
            MergeState::Clean { current, merged } => {
                if merged == current {
                    return Ok((head.content_hash, true));
                }
                let hash = files
                    .write_text(caller_id, s.file_id, merged, &head.content_hash)
                    .await?;
                Ok((hash, true))
            }
            MergeState::Conflict { .. } => Err(conflict(
                "the file changed since this was suggested and the changes touch the same lines; its author can update it",
            )),
            MergeState::BaseGone { .. } => Err(conflict(
                "the content this was suggested against is no longer kept; its author can update it",
            )),
        }
    }
}
