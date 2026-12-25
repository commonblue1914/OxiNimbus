//! PostgreSQL stores for comments and suggestions on files (M4):
//! `collab.comments`, `collab.suggestions`, `collab.tenant_comment_settings`,
//! and the organization's people as comments name them (`auth.users`).
//!
//! Every table is under row-level security, so each statement sees only
//! the request's organization; every statement on a comment or suggestion
//! also names the file the service authorized, so an id from another file
//! answers as missing. Design: `docs/architecture/comments-and-suggestions.md`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::comment_ports::{
    AnchorVersion, CommentAnchor, CommentRepository, CommentSettingsStorePort, NewComment,
    NewSuggestion, PeopleDirectoryPort, PersonRef, StoredComment, StoredCommentSettings,
    StoredSuggestion, SuggestionClosing, SuggestionRepository, SuggestionRevision,
    SuggestionStatus,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

fn map_err(what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend("Comments", format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("comments {what}: {e}"))
}

// ── Comments ────────────────────────────────────────────────────────────

pub struct CommentPgRepository {
    pool: Arc<PgPool>,
}

impl CommentPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct CommentRow {
    id: Uuid,
    file_id: Uuid,
    thread_id: Option<Uuid>,
    author_id: Uuid,
    body: String,
    mentioned_user_ids: Vec<Uuid>,
    anchor_quote: Option<String>,
    anchor_start_line: Option<i32>,
    anchor_end_line: Option<i32>,
    anchor_page: Option<i32>,
    created_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by: Option<Uuid>,
    deleted_at: Option<DateTime<Utc>>,
    deleted_by: Option<Uuid>,
    content_hash: Option<String>,
    is_current: bool,
    version_id: Option<Uuid>,
    version_modified_at: Option<DateTime<Utc>>,
}

impl From<CommentRow> for StoredComment {
    fn from(r: CommentRow) -> Self {
        let version = match (r.content_hash, r.is_current, r.version_id) {
            (None, _, _) => AnchorVersion::Unknown,
            (Some(_), true, _) => AnchorVersion::Current,
            (Some(_), false, Some(version_id)) => AnchorVersion::Earlier {
                version_id,
                modified_at: r.version_modified_at.unwrap_or(r.created_at),
            },
            (Some(_), false, None) => AnchorVersion::Gone,
        };
        StoredComment {
            id: r.id,
            file_id: r.file_id,
            thread_id: r.thread_id,
            author_id: r.author_id,
            body: r.body,
            mentioned_user_ids: r.mentioned_user_ids,
            anchor: CommentAnchor {
                quote: r.anchor_quote,
                start_line: r.anchor_start_line,
                end_line: r.anchor_end_line,
                page: r.anchor_page,
            },
            version,
            created_at: r.created_at,
            edited_at: r.edited_at,
            resolved_at: r.resolved_at,
            resolved_by: r.resolved_by,
            deleted_at: r.deleted_at,
            deleted_by: r.deleted_by,
        }
    }
}

/// A comment with its version anchor resolved: the file's current content,
/// a retained version (looked up for a thread's first comment only, the
/// one whose anchor is shown), or neither.
const COMMENT_SELECT: &str = "
    SELECT c.id, c.file_id, c.thread_id, c.author_id, c.body, c.mentioned_user_ids,
           c.anchor_quote, c.anchor_start_line, c.anchor_end_line, c.anchor_page,
           c.created_at, c.edited_at, c.resolved_at, c.resolved_by,
           c.deleted_at, c.deleted_by, c.content_hash,
           (c.content_hash IS NOT NULL AND c.content_hash = f.blob_hash) AS is_current,
           v.id AS version_id, v.content_modified_at AS version_modified_at
      FROM collab.comments c
      JOIN storage.files f ON f.id = c.file_id
      LEFT JOIN LATERAL (
            SELECT fv.id, fv.content_modified_at
              FROM storage.file_versions fv
             WHERE c.thread_id IS NULL
               AND c.content_hash IS NOT NULL
               AND c.content_hash <> f.blob_hash
               AND fv.file_id = c.file_id
               AND fv.blob_hash = c.content_hash
             ORDER BY fv.superseded_at DESC
             LIMIT 1
      ) v ON TRUE
     WHERE c.file_id = $1";

#[async_trait]
impl CommentRepository for CommentPgRepository {
    async fn list_for_file(&self, file_id: Uuid) -> Result<Vec<StoredComment>, DomainError> {
        let sql = format!("{COMMENT_SELECT} ORDER BY c.created_at, c.id");
        let rows: Vec<CommentRow> = sqlx::query_as(&sql)
            .bind(file_id)
            .fetch_all(self.pool.as_ref())
            .await
            .map_err(|e| map_err("list", e))?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
    ) -> Result<Option<StoredComment>, DomainError> {
        let sql = format!("{COMMENT_SELECT} AND c.id = $2");
        let row: Option<CommentRow> = sqlx::query_as(&sql)
            .bind(file_id)
            .bind(comment_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("read", e))?;
        Ok(row.map(Into::into))
    }

    async fn count_for_file(&self, file_id: Uuid) -> Result<i64, DomainError> {
        sqlx::query_scalar("SELECT count(*) FROM collab.comments WHERE file_id = $1")
            .bind(file_id)
            .fetch_one(self.pool.as_ref())
            .await
            .map_err(|e| map_err("count", e))
    }

    async fn insert(&self, c: &NewComment) -> Result<Uuid, DomainError> {
        sqlx::query_scalar(
            "INSERT INTO collab.comments
                    (file_id, thread_id, author_id, body, mentioned_user_ids, content_hash,
                     anchor_quote, anchor_start_line, anchor_end_line, anchor_page)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             RETURNING id",
        )
        .bind(c.file_id)
        .bind(c.thread_id)
        .bind(c.author_id)
        .bind(&c.body)
        .bind(&c.mentioned_user_ids)
        .bind(&c.content_hash)
        .bind(&c.anchor.quote)
        .bind(c.anchor.start_line)
        .bind(c.anchor.end_line)
        .bind(c.anchor.page)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| map_err("insert", e))
    }

    async fn update_body(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
        body: &str,
        mentioned_user_ids: &[Uuid],
    ) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE collab.comments
                SET body = $3, mentioned_user_ids = $4, edited_at = now()
              WHERE file_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(file_id)
        .bind(comment_id)
        .bind(body)
        .bind(mentioned_user_ids)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("update", e))?;
        Ok(done.rows_affected() == 1)
    }

    async fn set_resolved(
        &self,
        file_id: Uuid,
        thread_id: Uuid,
        by: Option<Uuid>,
    ) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE collab.comments
                SET resolved_at = CASE WHEN $3::uuid IS NULL THEN NULL ELSE now() END,
                    resolved_by = $3
              WHERE file_id = $1 AND id = $2 AND thread_id IS NULL
                AND (resolved_at IS NULL) = ($3::uuid IS NOT NULL)",
        )
        .bind(file_id)
        .bind(thread_id)
        .bind(by)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("resolve", e))?;
        Ok(done.rows_affected() == 1)
    }

    async fn soft_delete(
        &self,
        file_id: Uuid,
        comment_id: Uuid,
        by: Uuid,
    ) -> Result<bool, DomainError> {
        // The quote goes with the text: it is the writer's words too.
        let done = sqlx::query(
            "UPDATE collab.comments
                SET body = '', mentioned_user_ids = '{}', anchor_quote = NULL,
                    deleted_at = now(), deleted_by = $3
              WHERE file_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(file_id)
        .bind(comment_id)
        .bind(by)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("delete", e))?;
        Ok(done.rows_affected() == 1)
    }

    async fn thread_participants(
        &self,
        file_id: Uuid,
        thread_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT author_id FROM (
                 SELECT author_id, min(created_at) AS first
                   FROM collab.comments
                  WHERE file_id = $1 AND (id = $2 OR thread_id = $2) AND deleted_at IS NULL
                  GROUP BY author_id
             ) p
             ORDER BY first
             LIMIT $3",
        )
        .bind(file_id)
        .bind(thread_id)
        .bind(limit)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("participants", e))
    }
}

// ── Suggestions ─────────────────────────────────────────────────────────

pub struct SuggestionPgRepository {
    pool: Arc<PgPool>,
}

impl SuggestionPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct SuggestionRow {
    id: Uuid,
    file_id: Uuid,
    author_id: Uuid,
    summary: String,
    mentioned_user_ids: Vec<Uuid>,
    base_hash: String,
    proposed_text: String,
    proposed_size: i32,
    proposed_hash: String,
    status: String,
    applying_since: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
    decided_by: Option<Uuid>,
    decision_note: Option<String>,
    result_hash: Option<String>,
    merged: bool,
}

impl TryFrom<SuggestionRow> for StoredSuggestion {
    type Error = DomainError;

    fn try_from(r: SuggestionRow) -> Result<Self, DomainError> {
        let status = SuggestionStatus::parse(&r.status).ok_or_else(|| {
            DomainError::database_error(format!(
                "suggestion {} has an unknown status {:?}",
                r.id, r.status
            ))
        })?;
        Ok(StoredSuggestion {
            id: r.id,
            file_id: r.file_id,
            author_id: r.author_id,
            summary: r.summary,
            mentioned_user_ids: r.mentioned_user_ids,
            base_hash: r.base_hash,
            proposed_text: r.proposed_text,
            proposed_len: i64::from(r.proposed_size),
            proposed_hash: r.proposed_hash,
            status,
            created_at: r.created_at,
            updated_at: r.updated_at,
            decided_at: r.decided_at,
            decided_by: r.decided_by,
            decision_note: r.decision_note,
            result_hash: r.result_hash,
            merged: r.merged,
            applying_since: r.applying_since,
        })
    }
}

/// Every column but the text, which `{text}` stands for.
fn suggestion_columns(text: &str) -> String {
    format!(
        "id, file_id, author_id, summary, mentioned_user_ids, base_hash,
         {text} AS proposed_text, proposed_size, proposed_hash, status, applying_since,
         created_at, updated_at, decided_at, decided_by, decision_note, result_hash, merged"
    )
}

fn rows_to_suggestions(rows: Vec<SuggestionRow>) -> Result<Vec<StoredSuggestion>, DomainError> {
    rows.into_iter().map(TryInto::try_into).collect()
}

fn text_len(text: &str) -> Result<i32, DomainError> {
    i32::try_from(text.len())
        .map_err(|_| DomainError::database_error("suggested text too long to store"))
}

#[async_trait]
impl SuggestionRepository for SuggestionPgRepository {
    async fn list_for_file(
        &self,
        file_id: Uuid,
        limit: i64,
    ) -> Result<Vec<StoredSuggestion>, DomainError> {
        let sql = format!(
            "SELECT {} FROM collab.suggestions
              WHERE file_id = $1
              ORDER BY (status = 'open') DESC, created_at DESC, id
              LIMIT $2",
            suggestion_columns("''")
        );
        let rows: Vec<SuggestionRow> = sqlx::query_as(&sql)
            .bind(file_id)
            .bind(limit)
            .fetch_all(self.pool.as_ref())
            .await
            .map_err(|e| map_err("list suggestions", e))?;
        rows_to_suggestions(rows)
    }

    async fn get(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
    ) -> Result<Option<StoredSuggestion>, DomainError> {
        let sql = format!(
            "SELECT {} FROM collab.suggestions WHERE file_id = $1 AND id = $2",
            suggestion_columns("proposed_text")
        );
        let row: Option<SuggestionRow> = sqlx::query_as(&sql)
            .bind(file_id)
            .bind(suggestion_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("read suggestion", e))?;
        row.map(TryInto::try_into).transpose()
    }

    async fn count_open(&self, file_id: Uuid, author_id: Uuid) -> Result<(i64, i64), DomainError> {
        sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE author_id = $2)
               FROM collab.suggestions
              WHERE file_id = $1 AND status = 'open'",
        )
        .bind(file_id)
        .bind(author_id)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| map_err("count suggestions", e))
    }

    async fn insert(&self, s: &NewSuggestion) -> Result<Uuid, DomainError> {
        sqlx::query_scalar(
            "INSERT INTO collab.suggestions
                    (file_id, author_id, summary, mentioned_user_ids, base_hash,
                     proposed_text, proposed_size, proposed_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             RETURNING id",
        )
        .bind(s.file_id)
        .bind(s.author_id)
        .bind(&s.summary)
        .bind(&s.mentioned_user_ids)
        .bind(&s.base_hash)
        .bind(&s.proposed_text)
        .bind(text_len(&s.proposed_text)?)
        .bind(&s.proposed_hash)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| map_err("insert suggestion", e))
    }

    async fn revise(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        author_id: Uuid,
        r: &SuggestionRevision,
        lease_secs: i64,
    ) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE collab.suggestions
                SET summary = $4, mentioned_user_ids = $5, base_hash = $6,
                    proposed_text = $7, proposed_size = $8, proposed_hash = $9,
                    updated_at = now()
              WHERE file_id = $1 AND id = $2 AND author_id = $3 AND status = 'open'
                AND (applying_since IS NULL
                     OR applying_since < now() - make_interval(secs => $10))",
        )
        .bind(file_id)
        .bind(suggestion_id)
        .bind(author_id)
        .bind(&r.summary)
        .bind(&r.mentioned_user_ids)
        .bind(&r.base_hash)
        .bind(&r.proposed_text)
        .bind(text_len(&r.proposed_text)?)
        .bind(&r.proposed_hash)
        .bind(lease_secs as f64)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("revise suggestion", e))?;
        Ok(done.rows_affected() == 1)
    }

    async fn claim_apply(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        lease_secs: i64,
    ) -> Result<Option<StoredSuggestion>, DomainError> {
        let sql = format!(
            "UPDATE collab.suggestions
                SET applying_since = now()
              WHERE file_id = $1 AND id = $2 AND status = 'open'
                AND (applying_since IS NULL
                     OR applying_since < now() - make_interval(secs => $3))
              RETURNING {}",
            suggestion_columns("proposed_text")
        );
        let row: Option<SuggestionRow> = sqlx::query_as(&sql)
            .bind(file_id)
            .bind(suggestion_id)
            .bind(lease_secs as f64)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("claim suggestion", e))?;
        row.map(TryInto::try_into).transpose()
    }

    async fn release_apply(&self, file_id: Uuid, suggestion_id: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE collab.suggestions SET applying_since = NULL
              WHERE file_id = $1 AND id = $2 AND status = 'open'",
        )
        .bind(file_id)
        .bind(suggestion_id)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| map_err("release suggestion", e))
    }

    async fn finish_accept(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        decided_by: Uuid,
        note: Option<&str>,
        result_hash: &str,
        merged: bool,
    ) -> Result<bool, DomainError> {
        let done = sqlx::query(
            "UPDATE collab.suggestions
                SET status = 'accepted', decided_at = now(), decided_by = $3,
                    decision_note = $4, result_hash = $5, merged = $6,
                    applying_since = NULL, updated_at = now()
              WHERE file_id = $1 AND id = $2 AND status = 'open'
                AND applying_since IS NOT NULL",
        )
        .bind(file_id)
        .bind(suggestion_id)
        .bind(decided_by)
        .bind(note)
        .bind(result_hash)
        .bind(merged)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("accept suggestion", e))?;
        Ok(done.rows_affected() == 1)
    }

    async fn close(
        &self,
        file_id: Uuid,
        suggestion_id: Uuid,
        closing: SuggestionClosing,
        by: Uuid,
        note: Option<&str>,
        lease_secs: i64,
    ) -> Result<bool, DomainError> {
        let status = match closing {
            SuggestionClosing::Rejected => SuggestionStatus::Rejected,
            SuggestionClosing::Withdrawn => SuggestionStatus::Withdrawn,
        };
        let done = sqlx::query(
            "UPDATE collab.suggestions
                SET status = $3, decided_at = now(), decided_by = $4, decision_note = $5,
                    applying_since = NULL, updated_at = now()
              WHERE file_id = $1 AND id = $2 AND status = 'open'
                AND (applying_since IS NULL
                     OR applying_since < now() - make_interval(secs => $6))",
        )
        .bind(file_id)
        .bind(suggestion_id)
        .bind(status.as_str())
        .bind(by)
        .bind(note)
        .bind(lease_secs as f64)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("close suggestion", e))?;
        Ok(done.rows_affected() == 1)
    }
}

// ── The organization's switch ───────────────────────────────────────────

pub struct CommentSettingsPgRepository {
    pool: Arc<PgPool>,
}

impl CommentSettingsPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl CommentSettingsStorePort for CommentSettingsPgRepository {
    async fn get(&self) -> Result<Option<StoredCommentSettings>, DomainError> {
        let row: Option<(bool, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, updated_by, updated_at
               FROM collab.tenant_comment_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("read settings", e))?;
        Ok(
            row.map(|(enabled, updated_by, updated_at)| StoredCommentSettings {
                enabled,
                updated_by,
                updated_at,
            }),
        )
    }

    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO collab.tenant_comment_settings (enabled, updated_by)
             VALUES ($1, $2)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled    = EXCLUDED.enabled,
                    updated_by = EXCLUDED.updated_by,
                    updated_at = now()",
        )
        .bind(enabled)
        .bind(updated_by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| map_err("write settings", e))
    }
}

// ── People ──────────────────────────────────────────────────────────────

pub struct PeopleDirectoryPgRepository {
    pool: Arc<PgPool>,
}

impl PeopleDirectoryPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

type PersonRow = (Uuid, String, Option<String>, Option<String>, bool);

fn person(row: PersonRow) -> PersonRef {
    let (id, username, given_name, family_name, is_external) = row;
    PersonRef {
        id,
        username,
        given_name,
        family_name,
        is_external,
    }
}

#[async_trait]
impl PeopleDirectoryPort for PeopleDirectoryPgRepository {
    async fn find_active_by_usernames(
        &self,
        usernames: &[String],
    ) -> Result<Vec<PersonRef>, DomainError> {
        let rows: Vec<PersonRow> = sqlx::query_as(
            "SELECT id, username, given_name, family_name, is_external
               FROM auth.users
              WHERE username = ANY($1) AND active",
        )
        .bind(usernames)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("find people", e))?;
        Ok(rows.into_iter().map(person).collect())
    }

    async fn get_people(&self, ids: &[Uuid]) -> Result<Vec<PersonRef>, DomainError> {
        let rows: Vec<PersonRow> = sqlx::query_as(
            "SELECT id, username, given_name, family_name, is_external
               FROM auth.users
              WHERE id = ANY($1)",
        )
        .bind(ids)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("read people", e))?;
        Ok(rows.into_iter().map(person).collect())
    }
}

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! The guarantees the services lean on and the API suite cannot race:
    //! the accept lease, the composite keys that keep a comment inside its
    //! own file, and the cascade when a file goes. Outside any tenant
    //! scope the statements run as the default tenant. Each test seeds its
    //! own user and files, clearing any left by an earlier failed run.
    use super::*;
    use crate::integration_test_support::test_db_url;
    use sqlx::postgres::PgPoolOptions;

    async fn pool() -> Arc<PgPool> {
        Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        )
    }

    /// A user, their drive and `n` text files, all fresh for `tag`.
    async fn seed(pool: &PgPool, tag: &str, n: usize) -> (Uuid, Vec<Uuid>) {
        let user: Uuid = sqlx::query_scalar(
            "INSERT INTO auth.users (id, username, email, password_hash, role,
                                     storage_quota_bytes, storage_used_bytes)
             VALUES ($1, $2, $3, 'x', 'user', 0, 0)
             ON CONFLICT (tenant_id, username) DO UPDATE SET email = EXCLUDED.email
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(format!("cm-it-{tag}"))
        .bind(format!("cm-it-{tag}@test.local"))
        .fetch_one(pool)
        .await
        .expect("seed user");
        let drive: Uuid = match sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM storage.drives WHERE default_for_user = $1",
        )
        .bind(user)
        .fetch_optional(pool)
        .await
        .expect("look up the drive")
        {
            Some(existing) => existing,
            None => {
                let fresh = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO storage.drives (id, kind, default_for_user)
                     VALUES ($1, 'personal', $2)",
                )
                .bind(fresh)
                .bind(user)
                .execute(pool)
                .await
                .expect("seed drive");
                fresh
            }
        };
        // Clear before seeding: a failed run leaves its files (and, by
        // cascade, nothing else once they go).
        sqlx::query("DELETE FROM storage.files WHERE drive_id = $1")
            .bind(drive)
            .execute(pool)
            .await
            .expect("clear old files");
        let mut files = Vec::new();
        for i in 0..n {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO storage.files
                     (id, name, drive_id, blob_hash, mime_type, size,
                      category_order, created_by, updated_by)
                 VALUES ($1, $2, $3, $4, 'text/plain', 5, 9999, $5, $5)",
            )
            .bind(id)
            .bind(format!("cm-it-{tag}-{i}.txt"))
            .bind(drive)
            .bind("a".repeat(64))
            .bind(user)
            .execute(pool)
            .await
            .expect("seed file");
            files.push(id);
        }
        (user, files)
    }

    fn suggestion(file_id: Uuid, author_id: Uuid) -> NewSuggestion {
        NewSuggestion {
            file_id,
            author_id,
            summary: String::new(),
            mentioned_user_ids: Vec::new(),
            base_hash: "a".repeat(64),
            proposed_text: "hello\n".into(),
            proposed_hash: "b".repeat(64),
        }
    }

    fn comment(file_id: Uuid, author_id: Uuid, thread_id: Option<Uuid>) -> NewComment {
        NewComment {
            file_id,
            thread_id,
            author_id,
            body: "a comment".into(),
            mentioned_user_ids: Vec::new(),
            content_hash: Some("a".repeat(64)),
            anchor: CommentAnchor::default(),
        }
    }

    // Two reviewers pressing Accept at once must not both write the file:
    // the second claim fails while the first holds the lease, and neither
    // a reject nor the author's update can slip in under it.
    #[tokio::test]
    async fn one_accept_holds_the_lease() {
        let pool = pool().await;
        let (user, files) = seed(&pool, "lease", 1).await;
        let repo = SuggestionPgRepository::new(pool.clone());
        let id = repo.insert(&suggestion(files[0], user)).await.unwrap();

        assert!(repo.claim_apply(files[0], id, 120).await.unwrap().is_some());
        assert!(repo.claim_apply(files[0], id, 120).await.unwrap().is_none());
        let closed = repo
            .close(files[0], id, SuggestionClosing::Rejected, user, None, 120)
            .await
            .unwrap();
        assert!(
            !closed,
            "a reject must wait for the accept holding the lease"
        );
        let revised = repo
            .revise(
                files[0],
                id,
                user,
                &SuggestionRevision {
                    summary: String::new(),
                    mentioned_user_ids: Vec::new(),
                    base_hash: "a".repeat(64),
                    proposed_text: "changed\n".into(),
                    proposed_hash: "c".repeat(64),
                },
                120,
            )
            .await
            .unwrap();
        assert!(
            !revised,
            "an update must wait for the accept holding the lease"
        );

        // A failed accept gives the lease back; the next one may take it.
        repo.release_apply(files[0], id).await.unwrap();
        assert!(repo.claim_apply(files[0], id, 120).await.unwrap().is_some());
        assert!(
            repo.finish_accept(files[0], id, user, Some("ok"), &"b".repeat(64), false)
                .await
                .unwrap()
        );
        // Settled once.
        assert!(
            !repo
                .finish_accept(files[0], id, user, None, &"b".repeat(64), false)
                .await
                .unwrap()
        );
        let stored = repo.get(files[0], id).await.unwrap().unwrap();
        assert_eq!(stored.status, SuggestionStatus::Accepted);
        assert!(stored.applying_since.is_none());
        assert_eq!(stored.decision_note.as_deref(), Some("ok"));
    }

    // A reviewer whose request died mid-accept must not lock the
    // suggestion forever: once the lease is older than allowed, another
    // accept (or a reject) may take over.
    #[tokio::test]
    async fn an_expired_lease_can_be_taken_over() {
        let pool = pool().await;
        let (user, files) = seed(&pool, "expired", 1).await;
        let repo = SuggestionPgRepository::new(pool.clone());
        let id = repo.insert(&suggestion(files[0], user)).await.unwrap();
        assert!(repo.claim_apply(files[0], id, 120).await.unwrap().is_some());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let closed = repo
            .close(files[0], id, SuggestionClosing::Withdrawn, user, None, 0)
            .await
            .unwrap();
        assert!(closed);
        let stored = repo.get(files[0], id).await.unwrap().unwrap();
        assert_eq!(stored.status, SuggestionStatus::Withdrawn);
    }

    // A comment belongs to one file: it is not found through another, and
    // the database refuses a reply that names another file's thread (the
    // composite key), whatever a caller passes in.
    #[tokio::test]
    async fn a_comment_stays_inside_its_file() {
        let pool = pool().await;
        let (user, files) = seed(&pool, "inside", 2).await;
        let repo = CommentPgRepository::new(pool.clone());
        let root = repo.insert(&comment(files[0], user, None)).await.unwrap();
        assert!(repo.get(files[0], root).await.unwrap().is_some());
        assert!(repo.get(files[1], root).await.unwrap().is_none());
        assert!(
            !repo.soft_delete(files[1], root, user).await.unwrap(),
            "a delete through another file must change nothing"
        );
        let stray = repo.insert(&comment(files[1], user, Some(root))).await;
        assert!(
            stray.is_err(),
            "a reply into another file's thread must be refused"
        );
    }

    // Deleting a thread's first comment keeps its replies (their context
    // stays), and deleting the file takes the whole discussion with it.
    #[tokio::test]
    async fn deletes_keep_threads_and_files_take_them_along() {
        let pool = pool().await;
        let (user, files) = seed(&pool, "cascade", 1).await;
        let repo = CommentPgRepository::new(pool.clone());
        let suggestions = SuggestionPgRepository::new(pool.clone());
        let root = repo.insert(&comment(files[0], user, None)).await.unwrap();
        let reply = repo
            .insert(&comment(files[0], user, Some(root)))
            .await
            .unwrap();
        suggestions
            .insert(&suggestion(files[0], user))
            .await
            .unwrap();
        assert!(repo.soft_delete(files[0], root, user).await.unwrap());
        let listed = repo.list_for_file(files[0]).await.unwrap();
        assert_eq!(listed.len(), 2);
        let stored_root = listed.iter().find(|c| c.id == root).unwrap();
        assert!(stored_root.deleted_at.is_some());
        assert_eq!(stored_root.body, "", "a deleted comment keeps no text");
        assert!(
            listed
                .iter()
                .any(|c| c.id == reply && c.deleted_at.is_none())
        );

        sqlx::query("DELETE FROM storage.files WHERE id = $1")
            .bind(files[0])
            .execute(pool.as_ref())
            .await
            .unwrap();
        assert!(repo.list_for_file(files[0]).await.unwrap().is_empty());
        assert!(
            suggestions
                .list_for_file(files[0], 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
