//! PostgreSQL side of an organization's quarantine
//! (`storage.quarantined_uploads`) and its record of partly scanned
//! content (`storage.partly_scanned_content`), migration
//! `20261221000000_upload_virus_scan.sql`.
//!
//! Both tables are tenant-scoped: every statement reads and writes the
//! calling task's tenant's rows, chosen by row-level security and the
//! `tenant_id` column defaults. No statement names a tenant.
//!
//! A row in `held` or `releasing` holds one content reference (see the
//! migration); the state changes here are conditional, so two
//! administrators acting on one item at once cannot both take its
//! reference.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use crate::application::ports::antivirus_ports::{
    Held, NewQuarantineItem, PartlyScannedFile, QuarantineItem, QuarantinePort, QuarantineState,
    UploadTarget,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

/// A release cut off by a crash stays `releasing`; after this long an
/// administrator may release it again.
const STALE_RELEASE_MINUTES: i32 = 10;

const COLUMNS: &str = "id, blob_hash, size, file_name, content_type, door, uploader_id, \
     deliver_as, target_kind, target_id, threat, scanner, partial, attempts, quarantined_at, \
     last_seen_at, state, decided_by, decided_at, released_file_id";

pub struct QuarantinePgRepository {
    pool: Arc<PgPool>,
}

impl QuarantinePgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    fn map_err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend(
                "Quarantine",
                format!("Database unavailable: {e}"),
            );
        }
        DomainError::database_error(format!("quarantine {what}: {e}"))
    }

    fn item(row: &PgRow) -> Result<QuarantineItem, sqlx::Error> {
        let state: String = row.try_get("state")?;
        let target_kind: String = row.try_get("target_kind")?;
        let size: i64 = row.try_get("size")?;
        Ok(QuarantineItem {
            id: row.try_get("id")?,
            blob_hash: row.try_get("blob_hash")?,
            size: size.max(0) as u64,
            file_name: row.try_get("file_name")?,
            content_type: row.try_get("content_type")?,
            door: row.try_get("door")?,
            uploader_id: row.try_get("uploader_id")?,
            deliver_as: row.try_get("deliver_as")?,
            target: UploadTarget::from_parts(&target_kind, row.try_get("target_id")?),
            threat: row.try_get("threat")?,
            scanner: row.try_get("scanner")?,
            partial: row.try_get("partial")?,
            attempts: row.try_get("attempts")?,
            quarantined_at: row.try_get::<DateTime<Utc>, _>("quarantined_at")?,
            last_seen_at: row.try_get::<DateTime<Utc>, _>("last_seen_at")?,
            state: QuarantineState::parse(&state).unwrap_or(QuarantineState::Held),
            decided_by: row.try_get("decided_by")?,
            decided_at: row.try_get("decided_at")?,
            released_file_id: row.try_get("released_file_id")?,
        })
    }
}

#[async_trait]
impl QuarantinePort for QuarantinePgRepository {
    async fn hold(&self, item: NewQuarantineItem) -> Result<Held, DomainError> {
        let ctx = &item.context;
        // One statement: bump a matching held row, or insert a new one.
        // Two identical uploads racing may both insert; each row then
        // holds its own reference, which is still correct.
        let row = sqlx::query(
            "WITH bumped AS (
                 UPDATE storage.quarantined_uploads
                    SET attempts = attempts + 1, last_seen_at = now()
                  WHERE id = (
                        SELECT id FROM storage.quarantined_uploads
                         WHERE tenant_id = auth.current_tenant_id()
                           AND blob_hash = $1
                           AND state = 'held'
                           AND uploader_id IS NOT DISTINCT FROM $5
                           AND target_kind = $7
                           AND target_id IS NOT DISTINCT FROM $8
                           AND file_name = $3
                         LIMIT 1)
              RETURNING id, attempts
             ), inserted AS (
                 INSERT INTO storage.quarantined_uploads
                        (blob_hash, size, file_name, content_type, door, uploader_id,
                         deliver_as, target_kind, target_id, threat, scanner, partial)
                 SELECT $1, $2, $3, $4, $6, $5, $9, $7, $8, $10, $11, $12
                  WHERE NOT EXISTS (SELECT 1 FROM bumped)
              RETURNING id, attempts
             )
             SELECT id, attempts, false AS new FROM bumped
             UNION ALL
             SELECT id, attempts, true AS new FROM inserted",
        )
        .bind(&item.blob_hash)
        .bind(item.size as i64)
        .bind(&ctx.file_name)
        .bind(&ctx.content_type)
        .bind(ctx.uploader)
        .bind(ctx.door.as_str())
        .bind(ctx.target.kind())
        .bind(ctx.target.id())
        .bind(ctx.deliver_as)
        .bind(&item.threat)
        .bind(item.scanner)
        .bind(item.partial)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("hold", e))?;
        let id: Uuid = row.get("id");
        let attempts: i32 = row.get("attempts");
        Ok(if row.get::<bool, _>("new") {
            Held::New { id }
        } else {
            Held::Repeat { id, attempts }
        })
    }

    async fn is_released(&self, blob_hash: &str) -> Result<bool, DomainError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM storage.quarantined_uploads
                             WHERE tenant_id = auth.current_tenant_id()
                               AND blob_hash = $1 AND state = 'released')",
        )
        .bind(blob_hash)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("allow-list read", e))
    }

    async fn record_partial(
        &self,
        blob_hash: &str,
        scanned_bytes: u64,
        size: u64,
        scanner: &'static str,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO storage.partly_scanned_content (blob_hash, size, scanned_bytes, scanner)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (tenant_id, blob_hash) DO UPDATE SET
                    size          = EXCLUDED.size,
                    scanned_bytes = EXCLUDED.scanned_bytes,
                    scanner       = EXCLUDED.scanner,
                    scanned_at    = now()",
        )
        .bind(blob_hash)
        .bind(size as i64)
        .bind(scanned_bytes as i64)
        .bind(scanner)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("partial-scan record", e))?;
        Ok(())
    }

    async fn list(
        &self,
        state: Option<QuarantineState>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<QuarantineItem>, DomainError> {
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM storage.quarantined_uploads
              WHERE tenant_id = auth.current_tenant_id()
                AND ($1::text IS NULL OR state = $1)
              ORDER BY quarantined_at DESC, id DESC
              LIMIT $2 OFFSET $3"
        ))
        .bind(state.map(QuarantineState::as_str))
        .bind(limit)
        .bind(offset)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("list", e))?;
        rows.iter()
            .map(Self::item)
            .collect::<Result<_, _>>()
            .map_err(|e| Self::map_err("list row", e))
    }

    async fn claim_release(
        &self,
        id: Uuid,
        by: Uuid,
    ) -> Result<Option<QuarantineItem>, DomainError> {
        let row = sqlx::query(&format!(
            "UPDATE storage.quarantined_uploads
                SET state = 'releasing', decided_by = $2, decided_at = now()
              WHERE id = $1
                AND tenant_id = auth.current_tenant_id()
                AND (state = 'held'
                     OR (state = 'releasing'
                         AND decided_at < now() - make_interval(mins => $3)))
          RETURNING {COLUMNS}"
        ))
        .bind(id)
        .bind(by)
        .bind(STALE_RELEASE_MINUTES)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("claim", e))?;
        row.as_ref()
            .map(Self::item)
            .transpose()
            .map_err(|e| Self::map_err("claim row", e))
    }

    async fn unclaim(&self, id: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE storage.quarantined_uploads
                SET state = 'held', decided_by = NULL, decided_at = NULL
              WHERE id = $1 AND tenant_id = auth.current_tenant_id()
                AND state = 'releasing'",
        )
        .bind(id)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("unclaim", e))?;
        Ok(())
    }

    async fn mark_released(
        &self,
        id: Uuid,
        by: Uuid,
        file_id: Option<Uuid>,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE storage.quarantined_uploads
                SET state = 'released', decided_by = $2, decided_at = now(),
                    released_file_id = $3
              WHERE id = $1 AND tenant_id = auth.current_tenant_id()
                AND state = 'releasing'",
        )
        .bind(id)
        .bind(by)
        .bind(file_id)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("release", e))?;
        Ok(())
    }

    async fn mark_deleted(
        &self,
        id: Uuid,
        by: Uuid,
    ) -> Result<Option<QuarantineItem>, DomainError> {
        let row = sqlx::query(&format!(
            "UPDATE storage.quarantined_uploads
                SET state = 'deleted', decided_by = $2, decided_at = now()
              WHERE id = $1 AND tenant_id = auth.current_tenant_id()
                AND state = 'held'
          RETURNING {COLUMNS}"
        ))
        .bind(id)
        .bind(by)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("delete", e))?;
        row.as_ref()
            .map(Self::item)
            .transpose()
            .map_err(|e| Self::map_err("delete row", e))
    }

    async fn list_partly_scanned(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<PartlyScannedFile>, DomainError> {
        let rows = sqlx::query(
            "SELECT f.id, f.name, f.size, p.scanned_bytes, p.scanner, p.scanned_at
               FROM storage.partly_scanned_content p
               JOIN storage.files f
                 ON f.blob_hash = p.blob_hash AND f.tenant_id = p.tenant_id
              WHERE p.tenant_id = auth.current_tenant_id()
                AND NOT f.is_trashed
              ORDER BY p.scanned_at DESC, f.id
              LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("partly scanned list", e))?;
        rows.iter()
            .map(|r| {
                Ok(PartlyScannedFile {
                    file_id: r.try_get("id")?,
                    name: r.try_get("name")?,
                    size: r.try_get::<i64, _>("size")?.max(0) as u64,
                    scanned_bytes: r.try_get::<i64, _>("scanned_bytes")?.max(0) as u64,
                    scanner: r.try_get("scanner")?,
                    scanned_at: r.try_get("scanned_at")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(|e| Self::map_err("partly scanned row", e))
    }
}
