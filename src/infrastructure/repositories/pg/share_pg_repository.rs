use sqlx::{PgPool, Row, postgres::PgRow};
use std::sync::Arc;
use uuid::Uuid;

use super::transaction_utils::retry_on_deadlock;
use crate::{
    application::ports::share_ports::{LinkChange, ShareStoragePort},
    common::errors::DomainError,
    domain::entities::share::{DropLimits, Share, ShareItemType, SharePermission},
};

/// The columns every read of a link returns, for `FROM storage.shares s
/// LEFT JOIN storage.share_drops d ON d.share_id = s.id`.
///
/// One list, because [`SharePgRepository::row_to_entity`] reads all of
/// them and the four reads used to repeat it. `expires_at` has two homes:
/// a read link's is on its token grant (the grant is what expires), an
/// upload-only link has no grant and keeps it with its limits.
macro_rules! share_columns {
    () => {
        r#"s.id, s.item_id, s.item_name, s.item_type, s.token, s.password_hash,
                COALESCE(
                    (SELECT MIN(EXTRACT(EPOCH FROM ag.expires_at)::BIGINT)
                       FROM storage.role_grants ag
                      WHERE ag.subject_type = 'token' AND ag.subject_id = s.id),
                    EXTRACT(EPOCH FROM d.expires_at)::BIGINT) AS expires_at,
                s.created_at, s.created_by, s.access_count, s.max_downloads, s.download_count,
                s.permission,
                d.share_id IS NOT NULL AS is_drop,
                d.max_file_bytes  AS drop_max_file_bytes,
                d.max_total_bytes AS drop_max_total_bytes,
                d.max_files       AS drop_max_files,
                d.bytes_received  AS drop_bytes_received,
                d.files_received  AS drop_files_received"#
    };
}

/// Leaves out a link whose file or folder sits in a drive the server
/// cannot read. For `FROM storage.shares s`. A link is a way to hand
/// plain bytes to someone with no account, and there are none to hand
/// over: to a visitor such a link does not exist, and its owner's list
/// does not show it. (The owner can still remove it by id.) See
/// `docs/architecture/drive-protection.md`.
macro_rules! share_not_in_protected_drive {
    () => {
        r#"NOT EXISTS (
                SELECT 1 FROM storage.drives vp
                 WHERE vp.protection <> 'plain'
                   AND vp.id = CASE s.item_type
                       WHEN 'file'   THEN (SELECT vf.drive_id FROM storage.files vf WHERE vf.id = s.item_id::uuid)
                       WHEN 'folder' THEN (SELECT vd.drive_id FROM storage.folders vd WHERE vd.id = s.item_id::uuid)
                   END)"#
    };
}

/// PostgreSQL implementation of [`ShareStoragePort`].
///
/// Replaces the legacy file-based `ShareFsRepository` that read/wrote the
/// entire `shares.json` on every operation. Each method now issues a single
/// indexed SQL statement — O(1) lookups, ACID transactions, and no data-race
/// risk.
pub struct SharePgRepository {
    db_pool: Arc<PgPool>,
}

impl SharePgRepository {
    pub fn new(db_pool: Arc<PgPool>) -> Self {
        Self { db_pool }
    }

    /// Creates a stub instance for testing — never hits PG.
    #[cfg(test)]
    pub fn new_stub() -> Self {
        Self {
            db_pool: Arc::new(
                sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
                    .max_connections(1)
                    .connect_lazy("postgres://invalid:5432/none")
                    .unwrap(),
            ),
        }
    }

    /// Maps a [`sqlx::postgres::PgRow`] to the domain [`Share`] entity.
    /// Expects columns: id, item_id, item_name, item_type, token, password_hash,
    /// expires_at (derived from role_grants subquery), created_at, created_by, access_count.
    fn row_to_entity(row: &PgRow) -> Result<Share, DomainError> {
        let id: Uuid = row
            .try_get("id")
            .map_err(|e| DomainError::internal_error("Share", format!("Failed to read id: {e}")))?;
        let item_id: String = row.try_get("item_id").map_err(|e| {
            DomainError::internal_error("Share", format!("Failed to read item_id: {e}"))
        })?;
        let item_name: Option<String> = row.try_get("item_name").unwrap_or(None);
        let item_type_str: String = row.try_get("item_type").map_err(|e| {
            DomainError::internal_error("Share", format!("Failed to read item_type: {e}"))
        })?;
        let token: String = row.try_get("token").map_err(|e| {
            DomainError::internal_error("Share", format!("Failed to read token: {e}"))
        })?;
        let password_hash: Option<String> = row.try_get("password_hash").unwrap_or(None);
        // expires_at derived from role_grants subquery (unix seconds as i64)
        let expires_at: Option<i64> = row.try_get("expires_at").unwrap_or(None);
        let created_at: i64 = row.try_get("created_at").map_err(|e| {
            DomainError::internal_error("Share", format!("Failed to read created_at: {e}"))
        })?;
        let created_by: Uuid = row.try_get("created_by").map_err(|e| {
            DomainError::internal_error("Share", format!("Failed to read created_by: {e}"))
        })?;
        let access_count: i64 = row.try_get("access_count").unwrap_or(0);
        let max_downloads: Option<i64> = row.try_get("max_downloads").unwrap_or(None);
        let download_count: i64 = row.try_get("download_count").unwrap_or(0);

        let item_type =
            ShareItemType::try_from(item_type_str.as_str()).unwrap_or(ShareItemType::File);

        // A stored value outside the CHECK constraint cannot exist; if one
        // ever did, refuse the row rather than serve it as a readable link.
        let permission = match row.try_get::<String, _>("permission") {
            Ok(p) => SharePermission::parse(&p)
                .map_err(|e| DomainError::internal_error("Share", e.to_string()))?,
            Err(e) => {
                return Err(DomainError::internal_error(
                    "Share",
                    format!("Failed to read permission: {e}"),
                ));
            }
        };
        // Only the joined reads carry the drop columns; the INSERT/UPDATE
        // `RETURNING` paths do not, and their callers re-read when they
        // need the limits.
        let drop = match row.try_get::<bool, _>("is_drop") {
            Ok(true) => Some(DropLimits {
                max_file_bytes: row
                    .try_get::<i64, _>("drop_max_file_bytes")
                    .map(|v| v.max(0) as u64)
                    .map_err(|e| {
                        DomainError::internal_error(
                            "Share",
                            format!("Failed to read drop cap: {e}"),
                        )
                    })?,
                max_total_bytes: row
                    .try_get::<Option<i64>, _>("drop_max_total_bytes")
                    .unwrap_or(None)
                    .map(|v| v.max(0) as u64),
                max_files: row
                    .try_get::<Option<i32>, _>("drop_max_files")
                    .unwrap_or(None)
                    .map(|v| v.max(0) as u32),
                bytes_received: row
                    .try_get::<i64, _>("drop_bytes_received")
                    .unwrap_or(0)
                    .max(0) as u64,
                files_received: row
                    .try_get::<i32, _>("drop_files_received")
                    .unwrap_or(0)
                    .max(0) as u32,
            }),
            _ => None,
        };

        Ok(Share::from_raw(
            id,
            item_id,
            item_name,
            item_type,
            token,
            password_hash,
            // A date before 1970 is long past. A bare cast would wrap it to
            // the far future, and `Share::is_expired` would call it open.
            expires_at.map(|v| v.max(0) as u64),
            created_at as u64,
            created_by,
            access_count as u64,
            max_downloads.map(|v| v as u32),
            download_count as u64,
        )
        .with_permission(permission)
        .with_drop_limits(drop))
    }

    /// Which tenant a link token belongs to, read across tenants.
    ///
    /// For ONE purpose: labelling the audit line when a token did not
    /// resolve for the request's tenant, so an operator can tell a
    /// mistyped token from tenant A's link being tried on tenant B's
    /// hostname. The caller runs it in `tenant_context::platform_scope`
    /// and never lets the answer change the response. Outside a platform
    /// scope it sees only the current tenant, like every other query.
    pub async fn tenant_of_token(&self, token: &str) -> Result<Option<Uuid>, DomainError> {
        sqlx::query_scalar("SELECT tenant_id FROM storage.shares WHERE token = $1")
            .bind(token)
            .fetch_optional(&*self.db_pool)
            .await
            .map_err(|e| {
                DomainError::internal_error("Share", format!("Failed to look up token: {e}"))
            })
    }

    /// One attempt at [`ShareStoragePort::change_link`], in a transaction of
    /// its own. Answers the link as `share_columns!` reads it, or `None` if
    /// there is no such link.
    async fn write_change(
        &self,
        id: Uuid,
        change: &LinkChange,
    ) -> Result<Option<PgRow>, sqlx::Error> {
        let big = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        let mut tx = self.db_pool.begin().await?;
        let item_id: Option<String> = sqlx::query_scalar(
            r#"
            UPDATE storage.shares SET
                password_hash = CASE WHEN $2 THEN $3 ELSE password_hash END,
                max_downloads = CASE WHEN $4 THEN $5 ELSE max_downloads END
            WHERE id = $1
            RETURNING item_id
            "#,
        )
        .bind(id)
        .bind(change.password_hash.is_some())
        .bind(change.password_hash.as_ref().and_then(Option::as_deref))
        .bind(change.max_downloads.is_some())
        .bind(change.max_downloads.flatten().map(i64::from))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(item_id) = item_id else {
            return Ok(None);
        };

        // An upload-only link: its end date and limits are in its own row.
        sqlx::query(
            r#"
            UPDATE storage.share_drops SET
                expires_at      = COALESCE($2, expires_at),
                max_file_bytes  = COALESCE($3, max_file_bytes),
                max_total_bytes = CASE WHEN $4 THEN $5 ELSE max_total_bytes END,
                max_files       = CASE WHEN $6 THEN $7 ELSE max_files END
            WHERE share_id = $1
            "#,
        )
        .bind(id)
        .bind(change.expires_at)
        .bind(change.max_file_bytes.map(big))
        .bind(change.max_total_bytes.is_some())
        .bind(change.max_total_bytes.flatten().map(big))
        .bind(change.max_files.is_some())
        .bind(
            change
                .max_files
                .flatten()
                .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
        )
        .execute(&mut *tx)
        .await?;

        // A read link: its end date is on the token's grant on its item.
        // One made before the grant doors refused link tokens may hold more
        // grants. Whether the link may have this date was decided for its
        // own item, so the others are brought forward to an earlier date
        // with it (ending a link ends all of it) and never pushed back. The
        // id is parsed here: the column holds it as the client wrote it.
        if let Some(expires_at) = change.expires_at {
            let item = Uuid::parse_str(&item_id).map_err(|e| sqlx::Error::Decode(e.into()))?;
            sqlx::query(
                r#"
                UPDATE storage.role_grants SET expires_at = $2
                 WHERE subject_type = 'token' AND subject_id = $1
                   AND (resource_id = $3 OR expires_at IS NULL OR expires_at > $2)
                "#,
            )
            .bind(id)
            .bind(expires_at)
            .bind(item)
            .execute(&mut *tx)
            .await?;
        }

        let row = sqlx::query(concat!(
            "SELECT ",
            share_columns!(),
            " FROM storage.shares s
              LEFT JOIN storage.share_drops d ON d.share_id = s.id
             WHERE s.id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(row))
    }

    /// Create an upload-only link: the share row and its limits, in one
    /// transaction, so a drop never exists without a size cap.
    pub async fn save_drop_share(
        &self,
        share: &Share,
        limits: &DropLimits,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Share, DomainError> {
        let db = |what: &'static str| {
            move |e: sqlx::Error| {
                tracing::error!("Database error saving drop ({what}): {}", e);
                DomainError::internal_error("Share", format!("Failed to save drop: {e}"))
            }
        };
        let mut tx = self.db_pool.begin().await.map_err(db("begin"))?;
        sqlx::query(
            r#"
            INSERT INTO storage.shares
                (id, item_id, item_name, item_type, token, password_hash,
                 created_at, created_by, access_count, max_downloads, download_count, permission)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, NULL, 0, $9)
            "#,
        )
        .bind(share.id())
        .bind(share.item_id())
        .bind(share.item_name())
        .bind(share.item_type().to_string())
        .bind(share.token())
        .bind(share.password_hash())
        .bind(share.created_at() as i64)
        .bind(share.created_by())
        .bind(share.permission().as_str())
        .execute(&mut *tx)
        .await
        .map_err(db("share"))?;
        sqlx::query(
            r#"
            INSERT INTO storage.share_drops
                (share_id, expires_at, max_file_bytes, max_total_bytes, max_files)
            VALUES ($1, $2, $3, $4, $5)
            "#,
        )
        .bind(share.id())
        .bind(expires_at)
        .bind(i64::try_from(limits.max_file_bytes).unwrap_or(i64::MAX))
        .bind(
            limits
                .max_total_bytes
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
        )
        .bind(
            limits
                .max_files
                .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
        )
        .execute(&mut *tx)
        .await
        .map_err(db("limits"))?;
        tx.commit().await.map_err(db("commit"))?;
        self.find_share_by_id_for_user(share.id(), share.created_by())
            .await
    }
}

impl ShareStoragePort for SharePgRepository {
    async fn save_share(&self, share: &Share) -> Result<Share, DomainError> {
        let row = sqlx::query(
            r#"
            INSERT INTO storage.shares
                (id, item_id, item_name, item_type, token, password_hash,
                 created_at, created_by, access_count, max_downloads, download_count, permission)
            VALUES
                ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            ON CONFLICT (id) DO UPDATE SET
                item_name     = EXCLUDED.item_name,
                password_hash = EXCLUDED.password_hash,
                access_count  = EXCLUDED.access_count,
                max_downloads = EXCLUDED.max_downloads
            RETURNING
                id, item_id, item_name, item_type, token, password_hash,
                (SELECT MIN(EXTRACT(EPOCH FROM ag.expires_at)::BIGINT)
                 FROM storage.role_grants ag
                 WHERE ag.subject_type = 'token' AND ag.subject_id = id) AS expires_at,
                created_at, created_by, access_count, max_downloads, download_count, permission
            "#,
        )
        .bind(share.id())
        .bind(share.item_id())
        .bind(share.item_name())
        .bind(share.item_type().to_string())
        .bind(share.token())
        .bind(share.password_hash())
        .bind(share.created_at() as i64)
        .bind(share.created_by())
        .bind(share.access_count() as i64)
        .bind(share.max_downloads().map(i64::from))
        .bind(share.download_count() as i64)
        .bind(share.permission().as_str())
        .fetch_one(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error saving share: {}", e);
            DomainError::internal_error("Share", format!("Failed to save share: {e}"))
        })?;

        Self::row_to_entity(&row)
    }

    async fn increment_access_count(&self, token: &str) -> Result<u64, DomainError> {
        // One atomic statement — the relative bump can't lose concurrent
        // increments and never rewrites unrelated columns (the legacy
        // read-modify-write wrote back item_name/password_hash wholesale,
        // silently clobbering concurrent owner edits). The expiry guard
        // mirrors find_share_by_token's MIN(expires_at) subquery: NULL =
        // never expires.
        let result = sqlx::query(
            r#"
            UPDATE storage.shares s
               SET access_count = s.access_count + 1
             WHERE s.token = $1
               AND COALESCE(
                     (SELECT MIN(ag.expires_at)
                        FROM storage.role_grants ag
                       WHERE ag.subject_type = 'token' AND ag.subject_id = s.id) > NOW(),
                     (SELECT d.expires_at > NOW()
                        FROM storage.share_drops d
                       WHERE d.share_id = s.id),
                     TRUE)
            "#,
        )
        .bind(token)
        .execute(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error incrementing share access count: {}", e);
            DomainError::internal_error("Share", format!("Failed to register access: {e}"))
        })?;
        Ok(result.rows_affected())
    }

    async fn consume_download(&self, share_id: Uuid) -> Result<bool, DomainError> {
        // Check and increment in one statement: two round-trips would let
        // concurrent visitors both read count = max - 1 and both proceed.
        let result = sqlx::query(
            r#"
            UPDATE storage.shares
               SET download_count = download_count + 1
             WHERE id = $1
               AND (max_downloads IS NULL OR download_count < max_downloads)
            "#,
        )
        .bind(share_id)
        .execute(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error consuming share download: {}", e);
            DomainError::internal_error("Share", format!("Failed to register download: {e}"))
        })?;
        Ok(result.rows_affected() > 0)
    }

    async fn find_share_by_token(&self, token: &str) -> Result<Share, DomainError> {
        let row = sqlx::query(concat!(
            r#"
            SELECT "#,
            share_columns!(),
            r#"
            FROM storage.shares s
            LEFT JOIN storage.share_drops d ON d.share_id = s.id
            WHERE s.token = $1
              AND "#,
            share_not_in_protected_drive!(),
            r#"
            "#
        ))
        .bind(token)
        .fetch_optional(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error finding share by token: {}", e);
            DomainError::internal_error("Share", format!("Failed to find share by token: {e}"))
        })?;

        match row {
            Some(r) => Self::row_to_entity(&r),
            None => Err(DomainError::not_found(
                "Share",
                format!("Share with token {token} not found"),
            )),
        }
    }

    async fn find_share_by_id_for_user(
        &self,
        id: Uuid,
        user_id: Uuid,
    ) -> Result<Share, DomainError> {
        let row = sqlx::query(concat!(
            r#"
            SELECT "#,
            share_columns!(),
            r#"
            FROM storage.shares s
            LEFT JOIN storage.share_drops d ON d.share_id = s.id
            WHERE s.id = $1 AND s.created_by = $2
            "#
        ))
        .bind(id)
        .bind(user_id)
        .fetch_optional(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error finding share by id for user: {}", e);
            DomainError::internal_error("Share", format!("Failed to find share: {e}"))
        })?;

        match row {
            Some(r) => Self::row_to_entity(&r),
            // SECURITY: return NotFound (not Forbidden) to prevent share-ID enumeration
            None => Err(DomainError::not_found(
                "Share",
                format!("Share with ID {id} not found"),
            )),
        }
    }

    async fn delete_share_for_user(&self, id: Uuid, user_id: Uuid) -> Result<(), DomainError> {
        let result = sqlx::query("DELETE FROM storage.shares WHERE id = $1 AND created_by = $2")
            .bind(id)
            .bind(user_id)
            .execute(&*self.db_pool)
            .await
            .map_err(|e| {
                tracing::error!("Database error deleting share for user: {}", e);
                DomainError::internal_error("Share", format!("Failed to delete share: {e}"))
            })?;

        if result.rows_affected() == 0 {
            // SECURITY: could be non-existent or owned by another user — same 404
            return Err(DomainError::not_found(
                "Share",
                format!("Share with ID {id} not found"),
            ));
        }

        Ok(())
    }

    async fn find_shares_by_item_for_user(
        &self,
        item_id: &str,
        item_type: &ShareItemType,
        user_id: Uuid,
    ) -> Result<Vec<Share>, DomainError> {
        let rows = sqlx::query(concat!(
            r#"
            SELECT "#,
            share_columns!(),
            r#"
            FROM storage.shares s
            LEFT JOIN storage.share_drops d ON d.share_id = s.id
            WHERE s.item_id = $1 AND s.item_type = $2 AND s.created_by = $3
            ORDER BY s.created_at DESC
            "#
        ))
        .bind(item_id)
        .bind(item_type.to_string())
        .bind(user_id)
        .fetch_all(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error finding shares by item for user: {}", e);
            DomainError::internal_error("Share", format!("Failed to find shares by item: {e}"))
        })?;

        rows.iter().map(Self::row_to_entity).collect()
    }

    async fn change_link(&self, id: Uuid, change: LinkChange) -> Result<Share, DomainError> {
        // This locks the link and then its grant; what removes a grant (an
        // item's delete, the clean-up of ended ones) locks them the other
        // way round, because a trigger takes the link after it.
        let row = retry_on_deadlock("shares.change_link", || self.write_change(id, &change))
            .await
            .map_err(|e| {
                tracing::error!("Database error changing share: {}", e);
                DomainError::internal_error("Share", format!("Failed to change share: {e}"))
            })?
            .ok_or_else(|| {
                DomainError::not_found("Share", format!("Share with ID {id} not found for update"))
            })?;
        Self::row_to_entity(&row)
    }

    async fn find_shares_by_user(
        &self,
        user_id: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<Share>, usize), DomainError> {
        // Single query with window function — count + rows in one roundtrip
        let rows = sqlx::query(concat!(
            r#"
            SELECT "#,
            share_columns!(),
            r#",
                COUNT(*) OVER() AS total_count
            FROM storage.shares s
            LEFT JOIN storage.share_drops d ON d.share_id = s.id
            WHERE s.created_by = $1
              AND "#,
            share_not_in_protected_drive!(),
            r#"
            ORDER BY s.created_at DESC
            LIMIT $2 OFFSET $3
            "#
        ))
        .bind(user_id)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&*self.db_pool)
        .await
        .map_err(|e| {
            tracing::error!("Database error finding shares by user: {}", e);
            DomainError::internal_error("Share", format!("Failed to find shares by user: {e}"))
        })?;

        let total: usize = rows
            .first()
            .and_then(|r| r.try_get::<i64, _>("total_count").ok())
            .unwrap_or(0) as usize;

        let shares: Result<Vec<Share>, DomainError> =
            rows.iter().map(Self::row_to_entity).collect();

        Ok((shares?, total))
    }
}

#[cfg(feature = "integration_tests")]
// With the feature on, CI's `cargo test --tests` builds the lib as a plain
// dependency of the `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! What a change to a link writes, against a real database. Each test
    //! owns its link (a fresh row on an item that need not exist) and reads
    //! back only that one: these modules share one Postgres.
    use super::*;
    use crate::integration_test_support::test_db_url;
    use chrono::{DateTime, Utc};
    use sqlx::postgres::PgPoolOptions;

    async fn pool() -> Arc<PgPool> {
        Arc::new(
            PgPoolOptions::new()
                .max_connections(4)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        )
    }

    async fn link(repo: &SharePgRepository, item: String) -> Share {
        let link = Share::new(
            item,
            Some("report.txt".to_string()),
            ShareItemType::File,
            Uuid::new_v4(),
            None,
        )
        .unwrap();
        repo.save_share(&link).await.expect("seed link")
    }

    /// An upload-only link with a password, 10 bytes a file and 50 in all.
    async fn drop_link(repo: &SharePgRepository) -> Share {
        let link = Share::new(
            Uuid::new_v4().to_string(),
            Some("Inbox".to_string()),
            ShareItemType::Folder,
            Uuid::new_v4(),
            Some("hash".to_string()),
        )
        .unwrap()
        .with_permission(SharePermission::UploadOnly);
        let limits = DropLimits {
            max_file_bytes: 10,
            max_total_bytes: Some(50),
            max_files: None,
            bytes_received: 0,
            files_received: 0,
        };
        repo.save_drop_share(&link, &limits, None)
            .await
            .expect("seed drop")
    }

    async fn seed_grant(pool: &PgPool, link: &Share, item: Uuid, ends: Option<DateTime<Utc>>) {
        sqlx::query(
            "INSERT INTO storage.role_grants
               (subject_type, subject_id, resource_type, resource_id, role, granted_by, expires_at)
             VALUES ('token', $1, 'file', $2, 'viewer', $3, $4)",
        )
        .bind(link.id())
        .bind(item)
        .bind(link.created_by())
        .bind(ends)
        .execute(pool)
        .await
        .expect("seed grant");
    }

    /// `d` days from a fixed moment far ahead, so no test link has ended.
    fn day(d: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(4_000_000_000 + d * 86_400, 0)
    }

    /// Found in review, 2026-12: a change wrote the whole row back as it had
    /// read it, so a second change that did not mention the password took
    /// off the one stored in between, on a drive that demands one.
    #[tokio::test]
    async fn a_change_writes_only_what_it_sets() {
        let pool = pool().await;
        let repo = SharePgRepository::new(pool.clone());
        let id = link(&repo, Uuid::new_v4().to_string()).await.id();

        let set = repo
            .change_link(
                id,
                LinkChange {
                    password_hash: Some(Some("hash".to_string())),
                    max_downloads: Some(Some(3)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            (set.password_hash(), set.max_downloads()),
            (Some("hash"), Some(3))
        );

        let untouched = repo.change_link(id, LinkChange::default()).await.unwrap();
        assert_eq!(untouched.password_hash(), Some("hash"));
        assert_eq!(untouched.max_downloads(), Some(3));
        assert_eq!(untouched.item_name(), Some("report.txt"));

        let uncapped = repo
            .change_link(
                id,
                LinkChange {
                    max_downloads: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(uncapped.password_hash(), Some("hash"));
        assert_eq!(uncapped.max_downloads(), None);

        let open = repo
            .change_link(
                id,
                LinkChange {
                    password_hash: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(open.password_hash(), None);

        repo.delete_share_for_user(id, open.created_by())
            .await
            .expect("cleanup");
    }

    /// Found in review, 2026-12: a change was two writes, so an error in the
    /// second left the first in place: a link without its password, or with
    /// its download limit gone, and none of the end date it was allowed for.
    /// The limit of 0 stands in for any such error: the service refuses it,
    /// and here the table does.
    #[tokio::test]
    async fn a_change_that_fails_leaves_the_link_as_it_was() {
        let repo = SharePgRepository::new(pool().await);
        let id = drop_link(&repo).await.id();
        let refused = repo
            .change_link(
                id,
                LinkChange {
                    password_hash: Some(None),
                    max_total_bytes: Some(Some(0)),
                    ..Default::default()
                },
            )
            .await;
        assert!(refused.is_err());
        let after = repo.change_link(id, LinkChange::default()).await.unwrap();
        assert_eq!(after.password_hash(), Some("hash"));
        assert_eq!(after.drop_limits().unwrap().max_total_bytes, Some(50));

        repo.delete_share_for_user(id, after.created_by())
            .await
            .expect("cleanup");
    }

    /// The end date and limits of an upload-only link are beside the link,
    /// and only what the change sets is written.
    #[tokio::test]
    async fn a_change_reaches_the_limits_of_an_upload_only_link() {
        let repo = SharePgRepository::new(pool().await);
        let id = drop_link(&repo).await.id();
        let changed = repo
            .change_link(
                id,
                LinkChange {
                    expires_at: day(1),
                    max_files: Some(Some(7)),
                    max_total_bytes: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let limits = changed.drop_limits().unwrap();
        assert_eq!(
            (
                limits.max_file_bytes,
                limits.max_total_bytes,
                limits.max_files
            ),
            (10, None, Some(7))
        );
        assert_eq!(changed.expires_at(), day(1).map(|d| d.timestamp() as u64));
        assert_eq!(changed.password_hash(), Some("hash"));

        repo.delete_share_for_user(id, changed.created_by())
            .await
            .expect("cleanup");
    }

    /// Found in review, 2026-12: a change takes the link and then its grant,
    /// and whatever removes a grant takes them the other way round. When
    /// they met, PostgreSQL ended the change and the caller got an error.
    #[tokio::test]
    async fn a_change_that_meets_the_grants_removal_is_tried_again() {
        let pool = pool().await;
        let repo = Arc::new(SharePgRepository::new(pool.clone()));
        let item = Uuid::new_v4();
        let link = link(&repo, item.to_string()).await;
        seed_grant(&pool, &link, item, day(0)).await;

        let mut other = pool.begin().await.unwrap();
        sqlx::query("UPDATE storage.role_grants SET granted_at = granted_at WHERE subject_id = $1")
            .bind(link.id())
            .execute(&mut *other)
            .await
            .expect("take the grant");
        let change = LinkChange {
            expires_at: day(3),
            ..Default::default()
        };
        let (writer, id) = (repo.clone(), link.id());
        let changing = tokio::spawn(async move { writer.change_link(id, change).await });
        // Long enough for the change to hold the link and wait for the
        // grant. On a slower machine nothing meets and the test proves
        // nothing, but it does not fail.
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let _ = sqlx::query("UPDATE storage.shares SET item_name = item_name WHERE id = $1")
            .bind(link.id())
            .execute(&mut *other)
            .await;
        drop(other);

        let changed = changing.await.unwrap().expect("the change is stored");
        assert_eq!(changed.expires_at(), day(3).map(|d| d.timestamp() as u64));

        repo.delete_share_for_user(link.id(), link.created_by())
            .await
            .expect("cleanup");
    }

    /// Found in review, 2026-12: the end date of a link went to every grant
    /// its token holds, while only the link's own item had been checked. A
    /// second grant dates from before the grant doors refused tokens. Such
    /// a link still closes at the earliest of its dates, and the answer
    /// says so rather than repeat the date that was asked for.
    #[tokio::test]
    async fn a_later_end_date_goes_to_the_links_own_item_only() {
        let pool = pool().await;
        let repo = SharePgRepository::new(pool.clone());
        let (own, other, endless) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        // As a client may write it: the column keeps the id as it came.
        let link = link(&repo, own.to_string().to_uppercase()).await;
        for (item, ends) in [(own, day(0)), (other, day(0)), (endless, None)] {
            seed_grant(&pool, &link, item, ends).await;
        }
        let ends = async |item: Uuid| -> Option<DateTime<Utc>> {
            sqlx::query_scalar(
                "SELECT expires_at FROM storage.role_grants
                  WHERE subject_type = 'token' AND subject_id = $1 AND resource_id = $2",
            )
            .bind(link.id())
            .bind(item)
            .fetch_one(&*pool)
            .await
            .expect("grant row")
        };
        let set = async |d: i64| {
            let change = LinkChange {
                expires_at: day(d),
                ..Default::default()
            };
            repo.change_link(link.id(), change)
                .await
                .unwrap()
                .expires_at()
        };
        let secs = |d: i64| day(d).map(|ends| ends.timestamp() as u64);

        // Later: the other grant stays where it was, and the one without an
        // end date gets this one, which is earlier than never.
        assert_eq!(set(5).await, secs(0));
        assert_eq!(
            (ends(own).await, ends(other).await, ends(endless).await),
            (day(5), day(0), day(5))
        );
        // Earlier than all of them: ending a link ends all of it.
        assert_eq!(set(-5).await, secs(-5));
        assert_eq!(
            (ends(own).await, ends(other).await, ends(endless).await),
            (day(-5), day(-5), day(-5))
        );

        repo.delete_share_for_user(link.id(), link.created_by())
            .await
            .expect("cleanup");
    }
}
