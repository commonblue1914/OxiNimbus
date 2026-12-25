//! Comments on files (M4): threads, replies, `@mentions`, resolving and
//! moderation, each thread anchored to the version of the file it was
//! written on. Suggested edits live in `suggestion_service`, which shares
//! the organization's switch, the mention rules and the notifier here.
//!
//! **Who may do what** (the engine decides each, on the FILE):
//!
//! | action | needs |
//! |---|---|
//! | read the discussion | `Read` |
//! | write, reply, resolve, reopen | `Comment` and `Read` |
//! | edit a comment | its author, with `Comment` |
//! | delete a comment | its author with `Comment`, or `Manage` (moderation) |
//!
//! `Comment` is held by the `commenter`, `editor` and `owner` roles; a
//! `viewer` reads the discussion without writing in it. A secure viewer
//! (`View` only) and a public-link visitor see no comments at all: the
//! view-only mode shows the pages and nothing else, as OpenCloud's does.
//! `Read` is asked alongside `Comment` because the engine applies the
//! organization's data protection (DLP) rules to `Read`, and a discussion
//! quotes the file. A drive frozen read-only refuses `Comment` like any
//! write. A stranger gets 404, as everywhere.
//!
//! **Mentions.** `@username` in a comment names someone of the same
//! organization. Only people who can read the file are kept and told; the
//! writer learns which names reached nobody, without learning whether the
//! person exists (`unreachable_mentions`).
//!
//! **The organization's switch.** On by default — [`DEFAULT_ENABLED`] is
//! the one place that says so. Off hides comments and suggestions and
//! refuses new ones (403); nothing is deleted. Read and set by any
//! administrator of the organization; a change is seen at once here and
//! within [`CACHE_TTL`] by every other process.
//!
//! Design: `docs/architecture/comments-and-suggestions.md`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use uuid::Uuid;

use crate::application::dtos::comment_dto::{
    CommentAnchorDto, CommentDto, CommentPersonDto, CommentSettingsDto, CommentThreadDto,
    CommentVersionDto, CommentWriteResultDto, CreateCommentDto, FileCommentsDto, UpdateCommentDto,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::comment_ports::{
    AnchorVersion, CommentAnchor, CommentRepository, CommentSettingsStorePort, FileHead,
    FileTextPort, NewComment, PeopleDirectoryPort, PersonRef, StoredComment, SuggestionRepository,
};
use crate::application::services::notification_application_service::NotificationApplicationService;
use crate::application::services::suggestion_text;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::notification::{FileDiscussionPayload, NewNotification};
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::authorization::{Permission, Resource, Subject};

/// Whether an organization that never chose has comments and suggestions
/// on. The ONE place this default lives: the table stores only an
/// administrator's explicit choice.
pub const DEFAULT_ENABLED: bool = true;

/// How stale the switch may be in a process that did not set it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// Longest comment, in characters.
pub const MAX_BODY_CHARS: usize = 10_000;
/// Longest quoted anchor, in characters.
pub const MAX_QUOTE_CHARS: usize = 1_000;
/// Highest line or page an anchor may name.
pub const MAX_ANCHOR_POSITION: i32 = 10_000_000;
/// Most people one comment or suggestion may mention.
pub const MAX_MENTIONS: usize = 20;
/// Most comments one file keeps (deleted ones count): a discussion past
/// this is a flood, not a conversation, and one listing stays bounded.
pub const MAX_COMMENTS_PER_FILE: i64 = 2_000;
/// Most earlier participants a reply notifies.
pub const MAX_REPLY_NOTIFICATIONS: i64 = 20;
/// Length of the excerpt a notification carries, in characters.
pub const EXCERPT_CHARS: usize = 140;

pub struct CommentService {
    comments: Arc<dyn CommentRepository>,
    suggestions: Arc<dyn SuggestionRepository>,
    settings: Arc<dyn CommentSettingsStorePort>,
    people: Arc<dyn PeopleDirectoryPort>,
    files: Arc<dyn FileTextPort>,
    switch: moka::sync::Cache<TenantId, bool>,
    /// Built after this service (it needs the bus and auth); set once at
    /// boot. Unset (no auth, tests): nobody is notified.
    notifier: OnceLock<Arc<NotificationApplicationService>>,
}

/// Which action a refusal was for, in the audit line.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Action {
    List,
    Write,
    Moderate,
    Suggest,
    Review,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Write => "write",
            Self::Moderate => "moderate",
            Self::Suggest => "suggest",
            Self::Review => "review",
        }
    }
}

impl CommentService {
    pub fn new(
        comments: Arc<dyn CommentRepository>,
        suggestions: Arc<dyn SuggestionRepository>,
        settings: Arc<dyn CommentSettingsStorePort>,
        people: Arc<dyn PeopleDirectoryPort>,
        files: Arc<dyn FileTextPort>,
    ) -> Self {
        Self {
            comments,
            suggestions,
            settings,
            people,
            files,
            switch: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
            notifier: OnceLock::new(),
        }
    }

    /// Wire the in-app notifications (built later in the composition root).
    pub fn set_notifier(&self, notifier: Arc<NotificationApplicationService>) {
        let _ = self.notifier.set(notifier);
    }

    pub(crate) fn files(&self) -> &Arc<dyn FileTextPort> {
        &self.files
    }

    // ── The organization's switch ──────────────────────────────────────

    /// Whether the current organization has comments on. No tenant in
    /// scope (a wiring bug): off.
    async fn enabled(&self) -> Result<bool, DomainError> {
        let Some(tenant) = tenant_context::current() else {
            return Ok(false);
        };
        if let Some(hit) = self.switch.get(&tenant) {
            return Ok(hit);
        }
        let on = self
            .settings
            .get()
            .await?
            .map_or(DEFAULT_ENABLED, |s| s.enabled);
        self.switch.insert(tenant, on);
        Ok(on)
    }

    /// Whether the caller's organization has comments on: for any member,
    /// so a client knows whether to show them.
    pub async fn status(&self) -> Result<bool, DomainError> {
        self.enabled().await
    }

    async fn settings_dto(&self) -> Result<CommentSettingsDto, DomainError> {
        Ok(match self.settings.get().await? {
            Some(s) => CommentSettingsDto {
                enabled: s.enabled,
                default_enabled: DEFAULT_ENABLED,
                updated_by: s.updated_by,
                updated_at: Some(s.updated_at),
            },
            None => CommentSettingsDto {
                enabled: DEFAULT_ENABLED,
                default_enabled: DEFAULT_ENABLED,
                updated_by: None,
                updated_at: None,
            },
        })
    }

    /// The caller's organization's switch, for its administrators.
    pub async fn get_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
    ) -> Result<CommentSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.settings_dto().await
    }

    /// Turn comments and suggestions on or off for the caller's
    /// organization.
    pub async fn set_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        enabled: bool,
    ) -> Result<CommentSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error("Comments", "no tenant in scope to set comments for")
        })?;
        self.settings.set(enabled, caller_id).await?;
        self.switch.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = "tenancy.comments_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled,
            "comments and suggestions turned {}",
            if enabled { "on" } else { "off" },
        );
        self.settings_dto().await
    }

    // ── Shared gates (also used by the suggestion service) ─────────────

    pub(crate) fn parse_file_id(file_id: &str) -> Result<Uuid, DomainError> {
        Uuid::parse_str(file_id).map_err(|_| DomainError::not_found("File", file_id.to_string()))
    }

    /// The organization's switch, after the engine has let the caller see
    /// the file. Off: 403, audited.
    pub(crate) async fn require_enabled(
        &self,
        caller_id: Uuid,
        file_id: Uuid,
        action: Action,
    ) -> Result<(), DomainError> {
        if self.enabled().await? {
            return Ok(());
        }
        tracing::info!(
            target: "audit",
            event = "comment.rejected",
            reason = "comments_off",
            action = action.as_str(),
            caller_id = %caller_id,
            file_id = %file_id,
            "👮🏻‍♂️ comments refused: this organization has them turned off",
        );
        Err(DomainError::new(
            ErrorKind::AccessDenied,
            "Comments",
            "this organization has turned comments and suggestions off",
        ))
    }

    /// `Read` on the file (404 for a stranger, 403 for a secure viewer),
    /// then the switch, then the live file.
    pub(crate) async fn require_read<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: Uuid,
        action: Action,
    ) -> Result<FileHead, DomainError> {
        authorization
            .require(
                Subject::User(caller_id),
                Permission::Read,
                Resource::File(file_id),
            )
            .await?;
        self.require_enabled(caller_id, file_id, action).await?;
        self.files.head(file_id).await
    }

    /// `Read`, the switch, then `perm` (403 when missing: the caller can
    /// see the file).
    pub(crate) async fn require_read_and<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: Uuid,
        perm: Permission,
        action: Action,
    ) -> Result<FileHead, DomainError> {
        let head = self
            .require_read(authorization, caller_id, file_id, action)
            .await?;
        authorization
            .require(Subject::User(caller_id), perm, Resource::File(file_id))
            .await?;
        Ok(head)
    }

    pub(crate) async fn can<A: AuthorizationEngine>(
        authorization: &A,
        caller_id: Uuid,
        file_id: Uuid,
        perm: Permission,
    ) -> Result<bool, DomainError> {
        authorization
            .check(Subject::User(caller_id), perm, Resource::File(file_id))
            .await
    }

    /// A refusal of something the caller can see but may not do, audited.
    pub(crate) fn refuse(
        reason: &'static str,
        kind: ErrorKind,
        caller_id: Uuid,
        file_id: Uuid,
        target_id: Uuid,
        message: &'static str,
    ) -> DomainError {
        tracing::info!(
            target: "audit",
            event = "comment.rejected",
            reason,
            caller_id = %caller_id,
            file_id = %file_id,
            target_id = %target_id,
            "👮🏻‍♂️ comment refused: {message}",
        );
        DomainError::new(kind, "Comment", message)
    }

    // ── Mentions and people ────────────────────────────────────────────

    /// Resolve the `@names` in `text` to people of the organization who
    /// can read the file, other than the writer. Returns them, and the
    /// names that reached nobody (unknown, inactive, or no access: never
    /// told apart).
    pub(crate) async fn resolve_mentions<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        author_id: Uuid,
        file_id: Uuid,
        text: &str,
    ) -> Result<(Vec<PersonRef>, Vec<String>), DomainError> {
        let names = parse_mentions(text);
        if names.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        if names.len() > MAX_MENTIONS {
            return Err(DomainError::new(
                ErrorKind::InvalidInput,
                "Comment",
                format!("mention at most {MAX_MENTIONS} people at once"),
            ));
        }
        let found = self.people.find_active_by_usernames(&names).await?;
        let mut reached = Vec::new();
        let mut reached_names = HashSet::new();
        for person in found {
            if person.id == author_id {
                // Naming yourself is not unreachable; it just tells nobody.
                reached_names.insert(person.username.clone());
                continue;
            }
            if Self::can(authorization, person.id, file_id, Permission::Read).await? {
                reached_names.insert(person.username.clone());
                reached.push(person);
            }
        }
        let unreachable = names
            .into_iter()
            .filter(|n| !reached_names.contains(n))
            .collect();
        Ok((reached, unreachable))
    }

    /// Everyone `ids` names who still has an account, as listed in a
    /// response.
    pub(crate) async fn people_dtos(
        &self,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Vec<CommentPersonDto>, DomainError> {
        let mut seen = HashSet::new();
        let ids: Vec<Uuid> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut people: Vec<CommentPersonDto> = self
            .people
            .get_people(&ids)
            .await?
            .into_iter()
            .map(person_dto)
            .collect();
        people.sort_by(|a, b| a.username.cmp(&b.username));
        Ok(people)
    }

    /// The writer's display name for a notification.
    pub(crate) async fn display_name(&self, id: Uuid) -> String {
        match self.people.get_people(&[id]).await {
            Ok(people) => people
                .into_iter()
                .next()
                .map(|p| display_name(&p))
                .unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// Tell each recipient once. Best effort: the comment is written
    /// whether or not a notification could be.
    pub(crate) async fn notify(
        &self,
        recipients: impl IntoIterator<Item = Uuid>,
        kind: &'static str,
        payload: &FileDiscussionPayload,
    ) {
        let Some(notifier) = self.notifier.get() else {
            return;
        };
        let actor = payload.actor_id;
        let payload = match serde_json::to_value(payload) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("{kind} payload could not be serialized: {e}");
                return;
            }
        };
        let mut seen = HashSet::new();
        for user_id in recipients {
            if user_id == actor || !seen.insert(user_id) {
                continue;
            }
            if let Err(e) = notifier
                .create(NewNotification {
                    user_id,
                    kind: kind.to_string(),
                    payload: payload.clone(),
                })
                .await
            {
                tracing::warn!("{kind} notification for {user_id} failed: {e}");
            }
        }
    }

    // ── Comments ───────────────────────────────────────────────────────

    /// A file's discussion, with what the caller may do in it.
    pub async fn list_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
    ) -> Result<FileCommentsDto, DomainError> {
        let file_id = Self::parse_file_id(file_id)?;
        let head = self
            .require_read(authorization, caller_id, file_id, Action::List)
            .await?;
        let rows = self.comments.list_for_file(file_id).await?;
        let threads = build_threads(rows);
        let people = self.people_dtos(people_in(&threads)).await?;
        let can_comment = Self::can(authorization, caller_id, file_id, Permission::Comment).await?;
        let can_moderate = Self::can(authorization, caller_id, file_id, Permission::Manage).await?;
        let can_review = Self::can(authorization, caller_id, file_id, Permission::Update).await?;
        let (open_suggestions, _) = self.suggestions.count_open(file_id, caller_id).await?;
        Ok(FileCommentsDto {
            file_id,
            threads,
            people,
            suggestions_supported: suggestion_text::is_text_file(&head.name, &head.mime_type)
                && head.size <= suggestion_text::MAX_TEXT_BYTES,
            content_hash: head.content_hash,
            can_comment,
            can_moderate,
            can_review,
            open_suggestions: u32::try_from(open_suggestions).unwrap_or(u32::MAX),
        })
    }

    /// Start a thread, or reply to one (which reopens it if resolved).
    pub async fn create_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        dto: CreateCommentDto,
    ) -> Result<CommentWriteResultDto, DomainError> {
        let file_id = Self::parse_file_id(file_id)?;
        let body = validate_body(&dto.body)?;
        let anchor = validate_anchor(&dto.anchor)?;
        let head = self
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Comment,
                Action::Write,
            )
            .await?;

        let thread = match dto.thread_id {
            None => None,
            Some(thread_id) => {
                if !anchor.is_empty() {
                    return Err(DomainError::new(
                        ErrorKind::InvalidInput,
                        "Comment",
                        "a reply has no anchor of its own: it belongs to its thread's",
                    ));
                }
                let Some(root) = self.comments.get(file_id, thread_id).await? else {
                    return Err(DomainError::not_found(
                        "CommentThread",
                        thread_id.to_string(),
                    ));
                };
                // A reply to a reply joins its thread.
                let root = match root.thread_id {
                    None => root,
                    Some(parent) => self.comments.get(file_id, parent).await?.ok_or_else(|| {
                        DomainError::not_found("CommentThread", parent.to_string())
                    })?,
                };
                if root.deleted_at.is_some() {
                    return Err(Self::refuse(
                        "thread_closed",
                        ErrorKind::Conflict,
                        caller_id,
                        file_id,
                        root.id,
                        "this thread's first comment was deleted; start a new thread",
                    ));
                }
                Some(root)
            }
        };

        if self.comments.count_for_file(file_id).await? >= MAX_COMMENTS_PER_FILE {
            return Err(Self::refuse(
                "too_many",
                ErrorKind::Conflict,
                caller_id,
                file_id,
                file_id,
                "this file has as many comments as it can keep; delete some first",
            ));
        }

        let (mentioned, unreachable) = self
            .resolve_mentions(authorization, caller_id, file_id, &body)
            .await?;
        let mentioned_ids: Vec<Uuid> = mentioned.iter().map(|p| p.id).collect();
        let thread_id = thread.as_ref().map(|t| t.id);
        let id = self
            .comments
            .insert(&NewComment {
                file_id,
                thread_id,
                author_id: caller_id,
                body: body.clone(),
                mentioned_user_ids: mentioned_ids.clone(),
                content_hash: Some(head.content_hash.clone()),
                anchor,
            })
            .await?;

        // A reply brings a resolved thread back.
        if let Some(root) = &thread
            && root.resolved_at.is_some()
        {
            self.comments.set_resolved(file_id, root.id, None).await?;
        }

        let comment = self
            .comments
            .get(file_id, id)
            .await?
            .ok_or_else(|| DomainError::internal_error("Comment", "a new comment vanished"))?;

        // Notifications: the people it mentions, then earlier participants
        // of the thread who can still read the file.
        let payload = FileDiscussionPayload {
            file_id,
            file_name: head.name.clone(),
            actor_id: caller_id,
            actor_name: self.display_name(caller_id).await,
            thread_id: Some(thread_id.unwrap_or(id)),
            comment_id: Some(id),
            suggestion_id: None,
            excerpt: Some(excerpt(&body)),
            outcome: None,
        };
        self.notify(
            mentioned_ids.iter().copied(),
            crate::domain::entities::notification::kind::COMMENT_MENTIONED,
            &payload,
        )
        .await;
        if let Some(thread_id) = thread_id {
            let mentioned: HashSet<Uuid> = mentioned_ids.iter().copied().collect();
            let mut repliers = Vec::new();
            for participant in self
                .comments
                .thread_participants(file_id, thread_id, MAX_REPLY_NOTIFICATIONS + 1)
                .await?
            {
                if participant == caller_id || mentioned.contains(&participant) {
                    continue;
                }
                if repliers.len() as i64 >= MAX_REPLY_NOTIFICATIONS {
                    break;
                }
                if Self::can(authorization, participant, file_id, Permission::Read).await? {
                    repliers.push(participant);
                }
            }
            self.notify(
                repliers,
                crate::domain::entities::notification::kind::COMMENT_REPLIED,
                &payload,
            )
            .await;
        }

        let dto = comment_dto(&comment);
        let people = self
            .people_dtos(std::iter::once(caller_id).chain(mentioned_ids))
            .await?;
        Ok(CommentWriteResultDto {
            comment: dto,
            people,
            unreachable_mentions: unreachable,
        })
    }

    /// Change a comment's text: its author only.
    pub async fn update_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        comment_id: Uuid,
        dto: UpdateCommentDto,
    ) -> Result<CommentWriteResultDto, DomainError> {
        let file_id = Self::parse_file_id(file_id)?;
        let body = validate_body(&dto.body)?;
        let head = self
            .require_read_and(
                authorization,
                caller_id,
                file_id,
                Permission::Comment,
                Action::Write,
            )
            .await?;
        let Some(existing) = self.comments.get(file_id, comment_id).await? else {
            return Err(DomainError::not_found("Comment", comment_id.to_string()));
        };
        if existing.deleted_at.is_some() {
            return Err(DomainError::not_found("Comment", comment_id.to_string()));
        }
        if existing.author_id != caller_id {
            return Err(Self::refuse(
                "not_author",
                ErrorKind::AccessDenied,
                caller_id,
                file_id,
                comment_id,
                "only its author can change a comment",
            ));
        }
        let (mentioned, unreachable) = self
            .resolve_mentions(authorization, caller_id, file_id, &body)
            .await?;
        let mentioned_ids: Vec<Uuid> = mentioned.iter().map(|p| p.id).collect();
        if !self
            .comments
            .update_body(file_id, comment_id, &body, &mentioned_ids)
            .await?
        {
            return Err(DomainError::not_found("Comment", comment_id.to_string()));
        }
        // Only people newly named by the edit are told.
        let already: HashSet<Uuid> = existing.mentioned_user_ids.iter().copied().collect();
        let newly: Vec<Uuid> = mentioned_ids
            .iter()
            .copied()
            .filter(|id| !already.contains(id))
            .collect();
        if !newly.is_empty() {
            let payload = FileDiscussionPayload {
                file_id,
                file_name: head.name.clone(),
                actor_id: caller_id,
                actor_name: self.display_name(caller_id).await,
                thread_id: Some(existing.thread_id.unwrap_or(existing.id)),
                comment_id: Some(comment_id),
                suggestion_id: None,
                excerpt: Some(excerpt(&body)),
                outcome: None,
            };
            self.notify(
                newly,
                crate::domain::entities::notification::kind::COMMENT_MENTIONED,
                &payload,
            )
            .await;
        }
        let comment = self
            .comments
            .get(file_id, comment_id)
            .await?
            .ok_or_else(|| DomainError::not_found("Comment", comment_id.to_string()))?;
        let people = self
            .people_dtos(std::iter::once(caller_id).chain(mentioned_ids))
            .await?;
        Ok(CommentWriteResultDto {
            comment: comment_dto(&comment),
            people,
            unreachable_mentions: unreachable,
        })
    }

    /// Delete a comment: its author (with `Comment`), or anyone who may
    /// manage the file (moderation). Its text goes; its place in the
    /// thread stays, so replies keep their context.
    pub async fn delete_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        comment_id: Uuid,
    ) -> Result<(), DomainError> {
        let file_id = Self::parse_file_id(file_id)?;
        self.require_read(authorization, caller_id, file_id, Action::Moderate)
            .await?;
        let Some(existing) = self.comments.get(file_id, comment_id).await? else {
            return Err(DomainError::not_found("Comment", comment_id.to_string()));
        };
        if existing.deleted_at.is_some() {
            return Ok(());
        }
        let own = existing.author_id == caller_id;
        let perm = if own {
            Permission::Comment
        } else {
            Permission::Manage
        };
        if !Self::can(authorization, caller_id, file_id, perm).await? {
            return Err(Self::refuse(
                if own {
                    "no_comment_permission"
                } else {
                    "not_author"
                },
                ErrorKind::AccessDenied,
                caller_id,
                file_id,
                comment_id,
                if own {
                    "you can no longer comment on this file"
                } else {
                    "only its author or someone who manages the file can delete a comment"
                },
            ));
        }
        self.comments
            .soft_delete(file_id, comment_id, caller_id)
            .await?;
        if !own {
            tracing::info!(
                target: "audit",
                event = "comment.deleted",
                moderated = true,
                caller_id = %caller_id,
                author_id = %existing.author_id,
                file_id = %file_id,
                comment_id = %comment_id,
                "a comment was deleted by a moderator",
            );
        }
        Ok(())
    }

    /// Resolve or reopen a thread (named by any of its comments).
    pub async fn set_resolved_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        caller_id: Uuid,
        file_id: &str,
        comment_id: Uuid,
        resolved: bool,
    ) -> Result<(), DomainError> {
        let file_id = Self::parse_file_id(file_id)?;
        self.require_read_and(
            authorization,
            caller_id,
            file_id,
            Permission::Comment,
            Action::Write,
        )
        .await?;
        let Some(comment) = self.comments.get(file_id, comment_id).await? else {
            return Err(DomainError::not_found(
                "CommentThread",
                comment_id.to_string(),
            ));
        };
        let thread_id = comment.thread_id.unwrap_or(comment.id);
        // Already in that state: nothing to do (idempotent).
        self.comments
            .set_resolved(file_id, thread_id, resolved.then_some(caller_id))
            .await?;
        Ok(())
    }
}

// ── Pure helpers (unit-tested below) ────────────────────────────────────

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'
}

/// The usernames `@mentioned` in `text`, lowercase, in order of first
/// appearance, without repeats. An `@` inside a word (an email address)
/// is not a mention; trailing `.` and `-` are punctuation, not part of
/// the name. Names that cannot be usernames (shorter than 2 or longer
/// than 64 characters) are skipped.
pub fn parse_mentions(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (i == 0 || !(is_name_char(chars[i - 1]) || chars[i - 1] == '@')) {
            let start = i + 1;
            let mut end = start;
            while end < chars.len() && is_name_char(chars[end]) {
                end += 1;
            }
            let mut name: String = chars[start..end].iter().collect();
            while name.ends_with('.') || name.ends_with('-') {
                name.pop();
            }
            let name = name.to_ascii_lowercase();
            let len = name.chars().count();
            if (2..=64).contains(&len) && !out.contains(&name) {
                out.push(name);
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

/// A comment's text: not blank, at most [`MAX_BODY_CHARS`].
fn validate_body(body: &str) -> Result<String, DomainError> {
    if body.trim().is_empty() {
        return Err(DomainError::new(
            ErrorKind::InvalidInput,
            "Comment",
            "a comment needs some text",
        ));
    }
    if body.chars().count() > MAX_BODY_CHARS {
        return Err(DomainError::new(
            ErrorKind::InvalidInput,
            "Comment",
            format!("a comment holds at most {MAX_BODY_CHARS} characters"),
        ));
    }
    if body.contains('\0') {
        return Err(DomainError::new(
            ErrorKind::InvalidInput,
            "Comment",
            "a comment cannot contain a NUL character",
        ));
    }
    Ok(body.to_string())
}

fn invalid_anchor(message: &'static str) -> DomainError {
    DomainError::new(ErrorKind::InvalidInput, "CommentAnchor", message)
}

/// Where a new thread points: a quote of at most [`MAX_QUOTE_CHARS`], a
/// line range, a page. Empty fields are absent.
fn validate_anchor(dto: &CommentAnchorDto) -> Result<CommentAnchor, DomainError> {
    let quote = match dto.quote.as_deref() {
        None => None,
        Some(q) if q.trim().is_empty() => None,
        Some(q) if q.chars().count() > MAX_QUOTE_CHARS => {
            return Err(invalid_anchor("a quote holds at most 1000 characters"));
        }
        Some(q) if q.contains('\0') => {
            return Err(invalid_anchor("a quote cannot contain a NUL character"));
        }
        Some(q) => Some(q.to_string()),
    };
    let (start_line, end_line) = match (dto.start_line, dto.end_line) {
        (None, None) => (None, None),
        (None, Some(_)) => return Err(invalid_anchor("end_line needs start_line")),
        (Some(start), end) => {
            let end = end.unwrap_or(start);
            if !(1..=MAX_ANCHOR_POSITION).contains(&start) || end > MAX_ANCHOR_POSITION {
                return Err(invalid_anchor("lines count from 1"));
            }
            if end < start {
                return Err(invalid_anchor("end_line comes before start_line"));
            }
            (Some(start), Some(end))
        }
    };
    let page = match dto.page {
        None => None,
        Some(p) if (1..=MAX_ANCHOR_POSITION).contains(&p) => Some(p),
        Some(_) => return Err(invalid_anchor("pages count from 1")),
    };
    Ok(CommentAnchor {
        quote,
        start_line,
        end_line,
        page,
    })
}

/// The start of a text, on one line, for a notification.
pub(crate) fn excerpt(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= EXCERPT_CHARS {
        return flat;
    }
    let mut cut: String = flat.chars().take(EXCERPT_CHARS - 1).collect();
    cut.push('…');
    cut
}

pub(crate) fn display_name(person: &PersonRef) -> String {
    let full = format!(
        "{} {}",
        person.given_name.as_deref().unwrap_or_default(),
        person.family_name.as_deref().unwrap_or_default()
    );
    let full = full.trim();
    if full.is_empty() {
        person.username.clone()
    } else {
        full.to_string()
    }
}

pub(crate) fn person_dto(person: PersonRef) -> CommentPersonDto {
    CommentPersonDto {
        id: person.id,
        username: person.username,
        given_name: person.given_name,
        family_name: person.family_name,
        is_external: person.is_external,
    }
}

fn comment_dto(c: &StoredComment) -> CommentDto {
    let deleted = c.deleted_at.is_some();
    CommentDto {
        id: c.id,
        file_id: c.file_id,
        thread_id: c.thread_id,
        author_id: c.author_id,
        body: if deleted {
            String::new()
        } else {
            c.body.clone()
        },
        mentions: if deleted {
            Vec::new()
        } else {
            c.mentioned_user_ids.clone()
        },
        created_at: c.created_at,
        edited_at: c.edited_at,
        deleted,
        moderated: deleted && c.deleted_by.is_some_and(|by| by != c.author_id),
    }
}

fn anchor_dto(a: &CommentAnchor) -> CommentAnchorDto {
    CommentAnchorDto {
        quote: a.quote.clone(),
        start_line: a.start_line,
        end_line: a.end_line,
        page: a.page,
    }
}

fn version_dto(v: &AnchorVersion) -> CommentVersionDto {
    match v {
        AnchorVersion::Current => CommentVersionDto {
            state: "current".into(),
            version_id: None,
            modified_at: None,
        },
        AnchorVersion::Earlier {
            version_id,
            modified_at,
        } => CommentVersionDto {
            state: "earlier".into(),
            version_id: Some(*version_id),
            modified_at: Some(*modified_at),
        },
        AnchorVersion::Gone => CommentVersionDto {
            state: "gone".into(),
            version_id: None,
            modified_at: None,
        },
        AnchorVersion::Unknown => CommentVersionDto {
            state: "unknown".into(),
            version_id: None,
            modified_at: None,
        },
    }
}

/// Group a file's comments (oldest first) into threads. A thread whose
/// every comment was deleted is left out; a deleted first comment with
/// live replies stays, as a placeholder.
fn build_threads(rows: Vec<StoredComment>) -> Vec<CommentThreadDto> {
    let mut replies: HashMap<Uuid, Vec<StoredComment>> = HashMap::new();
    let mut roots = Vec::new();
    for row in rows {
        match row.thread_id {
            None => roots.push(row),
            Some(t) => replies.entry(t).or_default().push(row),
        }
    }
    roots
        .into_iter()
        .filter_map(|root| {
            let own = replies.remove(&root.id).unwrap_or_default();
            if root.deleted_at.is_some() && own.iter().all(|r| r.deleted_at.is_some()) {
                return None;
            }
            Some(CommentThreadDto {
                id: root.id,
                anchor: anchor_dto(&root.anchor),
                version: version_dto(&root.version),
                resolved: root.resolved_at.is_some(),
                resolved_at: root.resolved_at,
                resolved_by: root.resolved_by,
                replies: own.iter().map(comment_dto).collect(),
                root: comment_dto(&root),
            })
        })
        .collect()
}

/// Everyone the threads name: authors, mentioned people, who resolved.
fn people_in(threads: &[CommentThreadDto]) -> Vec<Uuid> {
    let mut ids = Vec::new();
    for t in threads {
        for c in std::iter::once(&t.root).chain(t.replies.iter()) {
            ids.push(c.author_id);
            ids.extend(c.mentions.iter().copied());
        }
        if let Some(by) = t.resolved_by {
            ids.push(by);
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn mentions_are_names_after_an_at_sign() {
        assert_eq!(
            parse_mentions("@alice please ask @Bob.Smith and @carol-x."),
            vec!["alice", "bob.smith", "carol-x"]
        );
    }

    // An email address is not a mention, and neither is a name too short
    // to be a username; repeats count once.
    #[test]
    fn emails_short_names_and_repeats_are_not_extra_mentions() {
        assert_eq!(
            parse_mentions("mail bob@example.com, @a, @@x, @dave @dave (@erin)"),
            vec!["dave", "erin"]
        );
        assert!(parse_mentions("no mentions here").is_empty());
        let long = format!("@{}", "a".repeat(65));
        assert!(parse_mentions(&long).is_empty());
    }

    #[test]
    fn a_body_must_have_text_and_fit() {
        assert!(validate_body("   \n").is_err());
        assert!(validate_body(&"x".repeat(MAX_BODY_CHARS + 1)).is_err());
        assert!(validate_body("a\0b").is_err());
        assert_eq!(validate_body(" hi ").unwrap(), " hi ");
    }

    #[test]
    fn anchors_are_checked() {
        let ok = validate_anchor(&CommentAnchorDto {
            quote: Some("the text".into()),
            start_line: Some(3),
            end_line: None,
            page: None,
        })
        .unwrap();
        assert_eq!(ok.start_line, Some(3));
        assert_eq!(ok.end_line, Some(3), "end_line defaults to start_line");
        assert!(
            validate_anchor(&CommentAnchorDto {
                quote: Some("  ".into()),
                ..Default::default()
            })
            .unwrap()
            .is_empty()
        );
        for bad in [
            CommentAnchorDto {
                start_line: Some(0),
                ..Default::default()
            },
            CommentAnchorDto {
                start_line: Some(5),
                end_line: Some(4),
                ..Default::default()
            },
            CommentAnchorDto {
                end_line: Some(4),
                ..Default::default()
            },
            CommentAnchorDto {
                page: Some(0),
                ..Default::default()
            },
            CommentAnchorDto {
                quote: Some("q".repeat(MAX_QUOTE_CHARS + 1)),
                ..Default::default()
            },
        ] {
            assert!(validate_anchor(&bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn excerpts_are_one_short_line() {
        assert_eq!(excerpt("a\n\n b"), "a b");
        let long = excerpt(&"word ".repeat(100));
        assert_eq!(long.chars().count(), EXCERPT_CHARS);
        assert!(long.ends_with('…'));
    }

    fn row(id: u128, thread: Option<u128>, author: u128, deleted: bool) -> StoredComment {
        StoredComment {
            id: Uuid::from_u128(id),
            file_id: Uuid::from_u128(1),
            thread_id: thread.map(Uuid::from_u128),
            author_id: Uuid::from_u128(author),
            body: format!("comment {id}"),
            mentioned_user_ids: vec![Uuid::from_u128(77)],
            anchor: CommentAnchor::default(),
            version: AnchorVersion::Current,
            created_at: Utc.timestamp_opt(1_700_000_000 + id as i64, 0).unwrap(),
            edited_at: None,
            resolved_at: None,
            resolved_by: None,
            deleted_at: deleted.then(Utc::now),
            deleted_by: deleted.then(|| Uuid::from_u128(99)),
        }
    }

    // A deleted first comment with a live reply stays as a placeholder
    // (its text and mentions gone, marked moderated when someone else
    // deleted it); a thread with nothing live is left out.
    #[test]
    fn threads_keep_live_replies_and_drop_dead_threads() {
        let threads = build_threads(vec![
            row(10, None, 5, true),
            row(11, Some(10), 6, false),
            row(20, None, 5, true),
            row(21, Some(20), 6, true),
            row(30, None, 5, false),
        ]);
        let ids: Vec<Uuid> = threads.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![Uuid::from_u128(10), Uuid::from_u128(30)]);
        let first = &threads[0];
        assert!(first.root.deleted && first.root.moderated);
        assert!(first.root.body.is_empty() && first.root.mentions.is_empty());
        assert_eq!(first.replies.len(), 1);
        assert_eq!(first.replies[0].body, "comment 11");
        let people = people_in(&threads);
        assert!(people.contains(&Uuid::from_u128(6)));
        assert!(people.contains(&Uuid::from_u128(77)));
    }

    #[test]
    fn display_names_fall_back_to_the_username() {
        let mut p = PersonRef {
            id: Uuid::nil(),
            username: "ann".into(),
            given_name: None,
            family_name: None,
            is_external: false,
        };
        assert_eq!(display_name(&p), "ann");
        p.given_name = Some("Ann".into());
        p.family_name = Some("Lee".into());
        assert_eq!(display_name(&p), "Ann Lee");
    }
}
