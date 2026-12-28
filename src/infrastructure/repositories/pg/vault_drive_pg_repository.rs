//! PostgreSQL store for vault drives (`storage.vault_drives`,
//! `storage.vault_drive_key_wraps`, `storage.vault_folders`,
//! `storage.vault_files`), under row-level security.
//!
//! A vault's folders and files are ordinary `storage.folders` /
//! `storage.files` rows whose `name` is the row's own id. This is the
//! only code that writes such rows: each one goes in with its encrypted
//! details in the same transaction, so a file never exists without them.
//! See `application/ports/vault_drive_ports.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::vault_drive_ports::{
    DriveKeyWrap, MoveOutcome, NewVaultDrive, VaultDrive, VaultDriveRepository, VaultItem,
    VaultItemKind, VaultItemPlace,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

/// What a vault file's row says about its type. The real one is inside
/// `enc_meta`.
const OPAQUE_MIME: &str = "application/octet-stream";
/// `ResourceCategory::Unknown`'s sort integer: the column default.
const OPAQUE_CATEGORY_ORDER: i16 = 9999;

fn map_err(what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend("VaultDrive", format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("VaultDrive {what}: {e}"))
}

fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
}

pub struct VaultDrivePgRepository {
    pool: Arc<PgPool>,
}

impl VaultDrivePgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

type DriveRow = (
    Uuid,
    Uuid,
    i16,
    i32,
    Vec<u8>,
    Option<i64>,
    i64,
    DateTime<Utc>,
    i32,
    Vec<u8>,
    Vec<u8>,
    Uuid,
);

fn drive_from_row(row: DriveRow) -> VaultDrive {
    let (
        drive_id,
        root_folder_id,
        format,
        key_version,
        enc_meta,
        quota_bytes,
        used_bytes,
        created_at,
        wrap_version,
        wrap,
        signature,
        wrapped_by,
    ) = row;
    VaultDrive {
        drive_id,
        root_folder_id,
        format,
        key_version,
        enc_meta,
        quota_bytes,
        used_bytes,
        created_at,
        wrap: DriveKeyWrap {
            key_version: wrap_version,
            wrap,
            signature,
            wrapped_by,
        },
    }
}

/// Vaults a person holds a wrap for, with that wrap. `$1` is the person;
/// the caller appends a filter on `v.drive_id` when it wants one.
const DRIVES_SQL: &str = r#"
    SELECT v.drive_id, d.root_folder_id, v.format, v.key_version, v.enc_meta,
           d.quota_bytes, d.used_bytes, v.created_at,
           w.key_version, w.wrap, w.signature, w.wrapped_by
      FROM storage.vault_drive_key_wraps w
      JOIN storage.vault_drives v
        ON v.drive_id = w.drive_id AND v.key_version = w.key_version
      JOIN storage.drives d ON d.id = v.drive_id
     WHERE w.user_id = $1
       AND d.protection = 'client_encrypted'
       AND d.root_folder_id IS NOT NULL
"#;

type ItemRow = (
    Uuid,
    Uuid,
    Option<i32>,
    Option<Vec<u8>>,
    Option<i64>,
    DateTime<Utc>,
    DateTime<Utc>,
);

fn item_from_row(kind: VaultItemKind, row: ItemRow) -> VaultItem {
    let (id, parent_id, key_version, enc_meta, size, created_at, updated_at) = row;
    VaultItem {
        id,
        kind,
        parent_id,
        key_version,
        enc_meta,
        size,
        created_at,
        updated_at,
    }
}

#[async_trait]
impl VaultDriveRepository for VaultDrivePgRepository {
    async fn is_internal_user(&self, user_id: Uuid) -> Result<Option<bool>, DomainError> {
        let row: Option<(bool, bool)> =
            sqlx::query_as("SELECT is_external, active FROM auth.users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(self.pool.as_ref())
                .await
                .map_err(|e| map_err("user", e))?;
        Ok(row.map(|(is_external, active)| active && !is_external))
    }

    async fn key_set_format(&self, user_id: Uuid) -> Result<Option<i16>, DomainError> {
        sqlx::query_scalar("SELECT format FROM auth.vault_keys WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("key set", e))
    }

    async fn create_drive(&self, new: NewVaultDrive) -> Result<Option<VaultDrive>, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("create.begin", e))?;

        // Same four writes as a shared drive (`create_shared_drive_atomic`),
        // with the id given, the protection set and a top folder named by
        // the drive's id: the vault's real name is in `enc_meta`.
        let inserted = sqlx::query(
            r#"
            INSERT INTO storage.drives
                (id, kind, default_for_user, quota_bytes, policies, protection)
            VALUES ($1, 'shared', NULL, $2, '{}'::jsonb, 'client_encrypted')
            "#,
        )
        .bind(new.drive_id)
        .bind(new.quota_bytes)
        .execute(&mut *tx)
        .await;
        match inserted {
            Ok(_) => {}
            Err(e) if is_unique_violation(&e) => return Ok(None),
            Err(e) => return Err(map_err("create.drive", e)),
        }

        let root_folder_id: Uuid = sqlx::query_scalar(
            r#"
            INSERT INTO storage.folders
                (name, parent_id, drive_id, created_by, updated_by)
            VALUES ($1, NULL, $2, $3, $3)
            RETURNING id
            "#,
        )
        .bind(new.drive_id.to_string())
        .bind(new.drive_id)
        .bind(new.owner_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_err("create.folder", e))?;

        sqlx::query("UPDATE storage.drives SET root_folder_id = $1 WHERE id = $2")
            .bind(root_folder_id)
            .bind(new.drive_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("create.wire", e))?;

        sqlx::query(
            r#"
            INSERT INTO storage.role_grants
                (subject_type, subject_id, resource_type, resource_id,
                 role, granted_by)
            VALUES ('user', $1, 'drive', $2, 'owner', $1)
            "#,
        )
        .bind(new.owner_id)
        .bind(new.drive_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("create.grant", e))?;

        let created_at: DateTime<Utc> = sqlx::query_scalar(
            r#"
            INSERT INTO storage.vault_drives
                (drive_id, format, key_version, enc_meta, created_by)
            VALUES ($1, 1, $2, $3, $4)
            RETURNING created_at
            "#,
        )
        .bind(new.drive_id)
        .bind(new.wrap.key_version)
        .bind(&new.enc_meta)
        .bind(new.owner_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_err("create.vault", e))?;

        sqlx::query(
            r#"
            INSERT INTO storage.vault_drive_key_wraps
                (drive_id, user_id, key_version, wrap, signature, wrapped_by)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(new.drive_id)
        .bind(new.owner_id)
        .bind(new.wrap.key_version)
        .bind(&new.wrap.wrap)
        .bind(&new.wrap.signature)
        .bind(new.wrap.wrapped_by)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("create.wrap", e))?;

        tx.commit().await.map_err(|e| map_err("create.commit", e))?;

        Ok(Some(VaultDrive {
            drive_id: new.drive_id,
            root_folder_id,
            format: 1,
            key_version: new.wrap.key_version,
            enc_meta: new.enc_meta,
            quota_bytes: new.quota_bytes,
            used_bytes: 0,
            created_at,
            wrap: new.wrap,
        }))
    }

    async fn list_for_user(&self, user_id: Uuid) -> Result<Vec<VaultDrive>, DomainError> {
        let rows: Vec<DriveRow> =
            sqlx::query_as(&format!("{DRIVES_SQL} ORDER BY v.created_at, v.drive_id"))
                .bind(user_id)
                .fetch_all(self.pool.as_ref())
                .await
                .map_err(|e| map_err("list", e))?;
        Ok(rows.into_iter().map(drive_from_row).collect())
    }

    async fn key_version(&self, drive_id: Uuid) -> Result<Option<i32>, DomainError> {
        sqlx::query_scalar("SELECT key_version FROM storage.vault_drives WHERE drive_id = $1")
            .bind(drive_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("key version", e))
    }

    async fn place_of(
        &self,
        kind: VaultItemKind,
        id: Uuid,
    ) -> Result<Option<VaultItemPlace>, DomainError> {
        let sql = match kind {
            VaultItemKind::File => "SELECT drive_id, folder_id FROM storage.files WHERE id = $1",
            VaultItemKind::Folder => {
                "SELECT drive_id, parent_id FROM storage.folders WHERE id = $1"
            }
        };
        let row: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(sql)
            .bind(id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("place", e))?;
        Ok(row.map(|(drive_id, parent_id)| VaultItemPlace {
            drive_id,
            parent_id,
        }))
    }

    async fn list_children(&self, folder_id: Uuid) -> Result<Vec<VaultItem>, DomainError> {
        let folders: Vec<ItemRow> = sqlx::query_as(
            r#"
            SELECT f.id, f.parent_id, vf.key_version, vf.enc_meta, NULL::bigint,
                   f.created_at, f.updated_at
              FROM storage.folders f
              LEFT JOIN storage.vault_folders vf ON vf.folder_id = f.id
             WHERE f.parent_id = $1 AND NOT f.is_trashed
             ORDER BY f.created_at, f.id
            "#,
        )
        .bind(folder_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("children.folders", e))?;
        let files: Vec<ItemRow> = sqlx::query_as(
            r#"
            SELECT f.id, f.folder_id, vf.key_version, vf.enc_meta, f.size,
                   f.created_at, f.updated_at
              FROM storage.files f
              LEFT JOIN storage.vault_files vf ON vf.file_id = f.id
             WHERE f.folder_id = $1 AND NOT f.is_trashed
             ORDER BY f.created_at, f.id
            "#,
        )
        .bind(folder_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("children.files", e))?;
        Ok(folders
            .into_iter()
            .map(|r| item_from_row(VaultItemKind::Folder, r))
            .chain(
                files
                    .into_iter()
                    .map(|r| item_from_row(VaultItemKind::File, r)),
            )
            .collect())
    }

    async fn create_folder(
        &self,
        id: Uuid,
        parent_id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
        caller_id: Uuid,
    ) -> Result<Option<VaultItem>, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("folder.begin", e))?;
        let inserted: Result<Option<(DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO storage.folders
                (id, name, parent_id, drive_id, created_by, updated_by)
            SELECT $1, $1::text, p.id, p.drive_id, $3, $3
              FROM storage.folders p
             WHERE p.id = $2 AND NOT p.is_trashed
            RETURNING created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(parent_id)
        .bind(caller_id)
        .fetch_optional(&mut *tx)
        .await;
        let (created_at, updated_at) = match inserted {
            Ok(Some(row)) => row,
            Ok(None) => return Ok(None),
            Err(e) if is_unique_violation(&e) => return Ok(None),
            Err(e) => return Err(map_err("folder.insert", e)),
        };
        sqlx::query(
            "INSERT INTO storage.vault_folders (folder_id, key_version, enc_meta)
             VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(key_version)
        .bind(enc_meta)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("folder.meta", e))?;
        tx.commit().await.map_err(|e| map_err("folder.commit", e))?;
        Ok(Some(VaultItem {
            id,
            kind: VaultItemKind::Folder,
            parent_id,
            key_version: Some(key_version),
            enc_meta: Some(enc_meta.to_vec()),
            size: None,
            created_at,
            updated_at,
        }))
    }

    async fn create_file(
        &self,
        id: Uuid,
        parent_id: Uuid,
        blob_hash: &str,
        size: i64,
        key_version: i32,
        enc_meta: &[u8],
        caller_id: Uuid,
    ) -> Result<Option<VaultItem>, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("file.begin", e))?;
        // Unlike the ordinary insert (`INSERT_FILE_CTE_SQL`) this writes
        // no `file_content_touches` row: the recent-changes feed lists
        // names, and a vault has none to show.
        let inserted: Result<Option<(DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> = sqlx::query_as(
            r#"
            INSERT INTO storage.files
                (id, name, folder_id, drive_id, blob_hash, size,
                 mime_type, category_order, created_by, updated_by,
                 content_modified_by)
            SELECT $1, $1::text, p.id, p.drive_id, $3, $4,
                   $5, $6, $7, $7, $7
              FROM storage.folders p
             WHERE p.id = $2 AND NOT p.is_trashed
            RETURNING created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(parent_id)
        .bind(blob_hash)
        .bind(size)
        .bind(OPAQUE_MIME)
        .bind(OPAQUE_CATEGORY_ORDER)
        .bind(caller_id)
        .fetch_optional(&mut *tx)
        .await;
        let (created_at, updated_at) = match inserted {
            Ok(Some(row)) => row,
            Ok(None) => return Ok(None),
            Err(e) if is_unique_violation(&e) => return Ok(None),
            Err(e) => return Err(map_err("file.insert", e)),
        };
        sqlx::query(
            "INSERT INTO storage.vault_files (file_id, key_version, enc_meta)
             VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(key_version)
        .bind(enc_meta)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("file.meta", e))?;
        tx.commit().await.map_err(|e| map_err("file.commit", e))?;
        Ok(Some(VaultItem {
            id,
            kind: VaultItemKind::File,
            parent_id,
            key_version: Some(key_version),
            enc_meta: Some(enc_meta.to_vec()),
            size: Some(size),
            created_at,
            updated_at,
        }))
    }

    async fn file_blob(&self, file_id: Uuid) -> Result<Option<(String, i64)>, DomainError> {
        sqlx::query_as("SELECT blob_hash, size FROM storage.files WHERE id = $1 AND NOT is_trashed")
            .bind(file_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("blob", e))
    }

    async fn update_item(
        &self,
        kind: VaultItemKind,
        id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
        new_parent: Option<Uuid>,
        caller_id: Uuid,
    ) -> Result<MoveOutcome, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("update.begin", e))?;

        if let Some(dest) = new_parent {
            // One statement decides and moves: the destination must be a
            // live folder of the same drive and, for a folder, not the
            // folder itself or anything below it.
            let (moved, same_drive, outside): (bool, bool, bool) = match kind {
                VaultItemKind::File => sqlx::query_as(
                    r#"
                    WITH dest AS (
                        SELECT id, drive_id FROM storage.folders
                         WHERE id = $2 AND NOT is_trashed
                    ), src AS (
                        SELECT id, drive_id FROM storage.files
                         WHERE id = $1 AND NOT is_trashed
                    ), upd AS (
                        UPDATE storage.files f
                           SET folder_id = dest.id, updated_by = $3, updated_at = NOW()
                          FROM dest, src
                         WHERE f.id = src.id AND dest.drive_id = src.drive_id
                        RETURNING f.id
                    )
                    SELECT EXISTS(SELECT 1 FROM upd),
                           COALESCE((SELECT dest.drive_id = src.drive_id FROM dest, src), TRUE),
                           TRUE
                    "#,
                ),
                VaultItemKind::Folder => sqlx::query_as(
                    r#"
                    WITH dest AS (
                        SELECT id, drive_id, lpath FROM storage.folders
                         WHERE id = $2 AND NOT is_trashed
                    ), src AS (
                        SELECT id, drive_id, lpath FROM storage.folders
                         WHERE id = $1 AND NOT is_trashed AND parent_id IS NOT NULL
                    ), upd AS (
                        UPDATE storage.folders f
                           SET parent_id = dest.id, updated_by = $3, updated_at = NOW()
                          FROM dest, src
                         WHERE f.id = src.id
                           AND dest.drive_id = src.drive_id
                           AND NOT (dest.lpath <@ src.lpath)
                        RETURNING f.id
                    )
                    SELECT EXISTS(SELECT 1 FROM upd),
                           COALESCE((SELECT dest.drive_id = src.drive_id FROM dest, src), TRUE),
                           COALESCE((SELECT NOT (dest.lpath <@ src.lpath) FROM dest, src), TRUE)
                    "#,
                ),
            }
            .bind(id)
            .bind(dest)
            .bind(caller_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| map_err("update.move", e))?;
            if !moved {
                return Ok(if !same_drive {
                    MoveOutcome::OtherDrive
                } else if !outside {
                    MoveOutcome::IntoItself
                } else {
                    MoveOutcome::NotFound
                });
            }
        }

        let sql = match kind {
            VaultItemKind::File => {
                "INSERT INTO storage.vault_files (file_id, key_version, enc_meta)
                 SELECT id, $2, $3 FROM storage.files WHERE id = $1 AND NOT is_trashed
                 ON CONFLICT (file_id) DO UPDATE
                    SET key_version = EXCLUDED.key_version, enc_meta = EXCLUDED.enc_meta"
            }
            VaultItemKind::Folder => {
                "INSERT INTO storage.vault_folders (folder_id, key_version, enc_meta)
                 SELECT id, $2, $3 FROM storage.folders
                  WHERE id = $1 AND NOT is_trashed AND parent_id IS NOT NULL
                 ON CONFLICT (folder_id) DO UPDATE
                    SET key_version = EXCLUDED.key_version, enc_meta = EXCLUDED.enc_meta"
            }
        };
        let written = sqlx::query(sql)
            .bind(id)
            .bind(key_version)
            .bind(enc_meta)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("update.meta", e))?
            .rows_affected();
        if written == 0 {
            return Ok(MoveOutcome::NotFound);
        }
        tx.commit().await.map_err(|e| map_err("update.commit", e))?;
        Ok(MoveOutcome::Done)
    }

    async fn delete_item(&self, kind: VaultItemKind, id: Uuid) -> Result<Option<i64>, DomainError> {
        // The files' rows go by `ON DELETE CASCADE` below a folder, and
        // each one gives its blob reference back through
        // `trg_files_decrement_blob_ref`; the encrypted details go with
        // their rows the same way.
        let freed: Option<(i64,)> = match kind {
            VaultItemKind::File => {
                sqlx::query_as("DELETE FROM storage.files WHERE id = $1 RETURNING size")
                    .bind(id)
                    .fetch_optional(self.pool.as_ref())
                    .await
                    .map_err(|e| map_err("delete.file", e))?
            }
            VaultItemKind::Folder => sqlx::query_as(
                r#"
                WITH target AS (
                    SELECT id, lpath FROM storage.folders
                     WHERE id = $1 AND parent_id IS NOT NULL
                ), bytes AS (
                    SELECT COALESCE(SUM(fi.size), 0)::bigint AS total
                      FROM storage.files fi
                      JOIN storage.folders fo ON fo.id = fi.folder_id
                      JOIN target t ON fo.lpath <@ t.lpath
                ), del AS (
                    DELETE FROM storage.folders f USING target t
                     WHERE f.id = t.id
                    RETURNING f.id
                )
                SELECT bytes.total FROM bytes, del
                "#,
            )
            .bind(id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("delete.folder", e))?,
        };
        Ok(freed.map(|(n,)| n))
    }
}
