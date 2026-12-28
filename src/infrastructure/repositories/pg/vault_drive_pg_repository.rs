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
    DriveKeyWrap, KeyHistoryBox, KeyPin, KeyRotation, MAX_VAULT_MEMBERS, MemberChange,
    MemberKeyWrap, MoveOutcome, NewVaultDrive, PersonKeys, VaultDrive, VaultDriveRepository,
    VaultItem, VaultItemKind, VaultItemPlace, VaultMember, VaultMembers,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::{drive_owners, pg_error};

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
    String,
    bool,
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
        role,
        rotation_due,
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
        role,
        rotation_due,
        key_history: Vec::new(),
    }
}

/// A person who may hold a vault's key: a live grant of their own on the
/// drive and an active account. `g.resource_id` is the drive.
const LIVE_USER_GRANT: &str = "g.resource_type = 'drive' AND g.subject_type = 'user'
       AND (g.expires_at IS NULL OR g.expires_at > NOW())
       AND EXISTS (SELECT 1 FROM auth.users u WHERE u.id = g.subject_id AND u.active)";

/// Whether somebody who holds the current key of vault `v` should not:
/// the mark on the vault, or a copy held by a person without a live
/// grant (an ended grant, a deactivated account).
fn rotation_due_sql() -> String {
    format!(
        "(v.rotation_due OR EXISTS (
            SELECT 1 FROM storage.vault_drive_key_wraps h
             WHERE h.drive_id = v.drive_id AND h.key_version = v.key_version
               AND NOT EXISTS (
                   SELECT 1 FROM storage.role_grants g
                    WHERE g.resource_id = v.drive_id AND g.subject_id = h.user_id
                      AND {LIVE_USER_GRANT})))"
    )
}

/// Vaults a person holds a wrap for, with that wrap and their role. `$1`
/// is the person. A grant through a group gives no row here: a key is
/// wrapped to a person, so a vault's members are people.
fn drives_sql() -> String {
    format!(
        r#"
    SELECT v.drive_id, d.root_folder_id, v.format, v.key_version, v.enc_meta,
           d.quota_bytes, d.used_bytes, v.created_at,
           w.key_version, w.wrap, w.signature, w.wrapped_by,
           COALESCE((SELECT g.role::text FROM storage.role_grants g
                      WHERE g.resource_id = v.drive_id AND g.subject_id = w.user_id
                        AND {LIVE_USER_GRANT}), ''),
           {due}
      FROM storage.vault_drive_key_wraps w
      JOIN storage.vault_drives v
        ON v.drive_id = w.drive_id AND v.key_version = w.key_version
      JOIN storage.drives d ON d.id = v.drive_id
     WHERE w.user_id = $1
       AND d.protection = 'client_encrypted'
       AND d.root_folder_id IS NOT NULL
"#,
        due = rotation_due_sql()
    )
}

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
            role: "owner".to_owned(),
            rotation_due: false,
            key_history: Vec::new(),
        }))
    }

    async fn list_for_user(&self, user_id: Uuid) -> Result<Vec<VaultDrive>, DomainError> {
        let rows: Vec<DriveRow> = sqlx::query_as(&format!(
            "{} ORDER BY v.created_at, v.drive_id",
            drives_sql()
        ))
        .bind(user_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("list", e))?;
        let mut drives: Vec<VaultDrive> = rows.into_iter().map(drive_from_row).collect();
        if drives.iter().all(|d| d.key_version == 1) {
            return Ok(drives);
        }
        // One query for the earlier keys of every vault that has any.
        let ids: Vec<Uuid> = drives.iter().map(|d| d.drive_id).collect();
        let history: Vec<(Uuid, i32, Vec<u8>)> = sqlx::query_as(
            "SELECT drive_id, key_version, box FROM storage.vault_drive_key_history
              WHERE drive_id = ANY($1) ORDER BY drive_id, key_version DESC",
        )
        .bind(&ids)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("key history", e))?;
        for (drive_id, key_version, sealed) in history {
            if let Some(drive) = drives.iter_mut().find(|d| d.drive_id == drive_id) {
                drive.key_history.push(KeyHistoryBox {
                    key_version,
                    sealed,
                });
            }
        }
        Ok(drives)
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

    // ── sharing ─────────────────────────────────────────────────────────

    async fn drive_of_root(&self, root_folder_id: Uuid) -> Result<Option<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT d.id FROM storage.drives d
               JOIN storage.vault_drives v ON v.drive_id = d.id
              WHERE d.root_folder_id = $1",
        )
        .bind(root_folder_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("drive of root", e))
    }

    async fn root_of_drive(&self, drive_id: Uuid) -> Result<Option<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT d.root_folder_id FROM storage.drives d
               JOIN storage.vault_drives v ON v.drive_id = d.id
              WHERE d.id = $1 AND d.root_folder_id IS NOT NULL",
        )
        .bind(drive_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("root of drive", e))
    }

    async fn person_keys(&self, user_id: Uuid) -> Result<Option<PersonKeys>, DomainError> {
        let row: Option<(String, i16, Vec<u8>, Vec<u8>, Vec<u8>)> = sqlx::query_as(
            "SELECT u.username, k.format, k.kem_public, k.sig_public, k.key_proof
               FROM auth.vault_keys k
               JOIN auth.users u ON u.id = k.user_id
              WHERE k.user_id = $1 AND NOT u.is_external",
        )
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("person keys", e))?;
        Ok(row.map(
            |(username, format, kem_public, sig_public, key_proof)| PersonKeys {
                user_id,
                username,
                format,
                kem_public,
                sig_public,
                key_proof,
            },
        ))
    }

    async fn holds_current_key(&self, drive_id: Uuid, user_id: Uuid) -> Result<bool, DomainError> {
        sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM storage.vault_drive_key_wraps w
                   JOIN storage.vault_drives v
                     ON v.drive_id = w.drive_id AND v.key_version = w.key_version
                  WHERE w.drive_id = $1 AND w.user_id = $2)",
        )
        .bind(drive_id)
        .bind(user_id)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| map_err("holds key", e))
    }

    async fn members(&self, drive_id: Uuid) -> Result<VaultMembers, DomainError> {
        let rotation_due: Option<bool> = sqlx::query_scalar(&format!(
            "SELECT {} FROM storage.vault_drives v WHERE v.drive_id = $1",
            rotation_due_sql()
        ))
        .bind(drive_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("rotation due", e))?;
        let Some(rotation_due) = rotation_due else {
            return Err(DomainError::not_found("Vault", drive_id.to_string()));
        };
        let rows: Vec<(Uuid, String, String, bool)> = sqlx::query_as(&format!(
            "SELECT m.id, m.username, g.role::text,
                    EXISTS (SELECT 1 FROM storage.vault_drive_key_wraps w
                              JOIN storage.vault_drives v
                                ON v.drive_id = w.drive_id AND v.key_version = w.key_version
                             WHERE w.drive_id = g.resource_id AND w.user_id = m.id)
               FROM storage.role_grants g
               JOIN auth.users m ON m.id = g.subject_id
              WHERE g.resource_id = $1 AND {LIVE_USER_GRANT}
              ORDER BY m.username, m.id"
        ))
        .bind(drive_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("members", e))?;
        Ok(VaultMembers {
            members: rows
                .into_iter()
                .map(|(user_id, username, role, has_key)| VaultMember {
                    user_id,
                    username,
                    role,
                    has_key,
                })
                .collect(),
            rotation_due,
        })
    }

    async fn add_member(
        &self,
        drive_id: Uuid,
        role: &'static str,
        wrap: MemberKeyWrap,
        key_version: i32,
        by: Uuid,
    ) -> Result<MemberChange, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("add.begin", e))?;
        drive_owners::lock(&mut tx, &[drive_id])
            .await
            .map_err(|e| map_err("add.lock", e))?;
        let current: Option<i32> =
            sqlx::query_scalar("SELECT key_version FROM storage.vault_drives WHERE drive_id = $1")
                .bind(drive_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| map_err("add.version", e))?;
        if current != Some(key_version) {
            return Ok(MemberChange::KeyVersionMismatch);
        }
        if !wrap_fits_key_set(&mut tx, &wrap).await? {
            return Ok(MemberChange::WrapNotForKeySet);
        }
        let (members, already): (i64, bool) = sqlx::query_as(&format!(
            "SELECT COUNT(*), COALESCE(BOOL_OR(g.subject_id = $2), false)
               FROM storage.role_grants g
              WHERE g.resource_id = $1 AND {LIVE_USER_GRANT}"
        ))
        .bind(drive_id)
        .bind(wrap.user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_err("add.count", e))?;
        if !already && members as usize >= MAX_VAULT_MEMBERS {
            return Ok(MemberChange::TooManyMembers);
        }
        write_grant(&mut tx, drive_id, wrap.user_id, role, by).await?;
        sqlx::query(
            "INSERT INTO storage.vault_drive_key_wraps
                 (drive_id, user_id, key_version, wrap, signature, wrapped_by)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (drive_id, user_id, key_version)
             DO UPDATE SET wrap = EXCLUDED.wrap, signature = EXCLUDED.signature,
                           wrapped_by = EXCLUDED.wrapped_by, created_at = now()",
        )
        .bind(drive_id)
        .bind(wrap.user_id)
        .bind(key_version)
        .bind(&wrap.wrap)
        .bind(&wrap.signature)
        .bind(by)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("add.wrap", e))?;
        if has_no_active_owner(&mut tx, drive_id).await? {
            return Ok(MemberChange::LastOwner);
        }
        tx.commit().await.map_err(|e| map_err("add.commit", e))?;
        Ok(MemberChange::Done)
    }

    async fn set_member_role(
        &self,
        drive_id: Uuid,
        user_id: Uuid,
        role: &'static str,
        by: Uuid,
    ) -> Result<MemberChange, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("role.begin", e))?;
        drive_owners::lock(&mut tx, &[drive_id])
            .await
            .map_err(|e| map_err("role.lock", e))?;
        let changed = sqlx::query(
            "UPDATE storage.role_grants
                SET role = $3::storage.grant_role, granted_by = $4, expires_at = NULL
              WHERE resource_type = 'drive' AND resource_id = $1
                AND subject_type = 'user' AND subject_id = $2",
        )
        .bind(drive_id)
        .bind(user_id)
        .bind(role)
        .bind(by)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("role.update", e))?;
        if changed.rows_affected() == 0 {
            return Ok(MemberChange::NotAMember);
        }
        if has_no_active_owner(&mut tx, drive_id).await? {
            return Ok(MemberChange::LastOwner);
        }
        tx.commit().await.map_err(|e| map_err("role.commit", e))?;
        Ok(MemberChange::Done)
    }

    async fn remove_member(
        &self,
        drive_id: Uuid,
        user_id: Uuid,
    ) -> Result<MemberChange, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("remove.begin", e))?;
        drive_owners::lock(&mut tx, &[drive_id])
            .await
            .map_err(|e| map_err("remove.lock", e))?;
        if !take_out(&mut tx, drive_id, user_id).await? {
            return Ok(MemberChange::NotAMember);
        }
        if has_no_active_owner(&mut tx, drive_id).await? {
            return Ok(MemberChange::LastOwner);
        }
        tx.commit().await.map_err(|e| map_err("remove.commit", e))?;
        Ok(MemberChange::Done)
    }

    async fn rotate_key(&self, rotation: KeyRotation) -> Result<MemberChange, DomainError> {
        let drive_id = rotation.drive_id;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| map_err("rotate.begin", e))?;
        drive_owners::lock(&mut tx, &[drive_id])
            .await
            .map_err(|e| map_err("rotate.lock", e))?;
        let current: Option<i32> = sqlx::query_scalar(
            "SELECT key_version FROM storage.vault_drives WHERE drive_id = $1 FOR UPDATE",
        )
        .bind(drive_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| map_err("rotate.version", e))?;
        let Some(current) = current else {
            return Err(DomainError::not_found("Vault", drive_id.to_string()));
        };
        if current.checked_add(1) != Some(rotation.key_version) {
            return Ok(MemberChange::KeyVersionMismatch);
        }
        if let Some(leaver) = rotation.remove {
            if !take_out(&mut tx, drive_id, leaver).await? {
                return Ok(MemberChange::NotAMember);
            }
            if has_no_active_owner(&mut tx, drive_id).await? {
                return Ok(MemberChange::LastOwner);
            }
        }

        // The key goes to people the vault's members list holds, and to
        // nobody else: a wrap for a stranger would be a copy of the key
        // outside the membership. Not every member must get one: a person
        // listed without a key (their grant came from elsewhere) stays so
        // until an owner hands them the key on purpose.
        let staying: Vec<Uuid> = sqlx::query_scalar(&format!(
            "SELECT g.subject_id FROM storage.role_grants g
              WHERE g.resource_id = $1 AND {LIVE_USER_GRANT}"
        ))
        .bind(drive_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| map_err("rotate.members", e))?;
        let mut seen = std::collections::HashSet::new();
        for wrap in &rotation.wraps {
            if !staying.contains(&wrap.user_id) || !seen.insert(wrap.user_id) {
                return Ok(MemberChange::WrapsDoNotMatchMembers);
            }
            if !wrap_fits_key_set(&mut tx, wrap).await? {
                return Ok(MemberChange::WrapNotForKeySet);
            }
        }
        if !seen.contains(&rotation.by) {
            return Ok(MemberChange::WrapsDoNotMatchMembers);
        }

        // Every copy of the old key goes: who holds the newest key reaches
        // the older ones through the history below.
        sqlx::query("DELETE FROM storage.vault_drive_key_wraps WHERE drive_id = $1")
            .bind(drive_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("rotate.clear", e))?;
        for wrap in &rotation.wraps {
            sqlx::query(
                "INSERT INTO storage.vault_drive_key_wraps
                     (drive_id, user_id, key_version, wrap, signature, wrapped_by)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(drive_id)
            .bind(wrap.user_id)
            .bind(rotation.key_version)
            .bind(&wrap.wrap)
            .bind(&wrap.signature)
            .bind(rotation.by)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("rotate.wrap", e))?;
        }
        sqlx::query(
            "INSERT INTO storage.vault_drive_key_history (drive_id, key_version, box)
             VALUES ($1, $2, $3)",
        )
        .bind(drive_id)
        .bind(current)
        .bind(&rotation.previous_key)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("rotate.history", e))?;
        // Last: the deletes above set the mark through their trigger.
        sqlx::query(
            "UPDATE storage.vault_drives
                SET key_version = $2, enc_meta = $3, rotation_due = false
              WHERE drive_id = $1",
        )
        .bind(drive_id)
        .bind(rotation.key_version)
        .bind(&rotation.enc_meta)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("rotate.vault", e))?;
        tx.commit().await.map_err(|e| map_err("rotate.commit", e))?;
        Ok(MemberChange::Done)
    }

    async fn replace_own_wrap(
        &self,
        drive_id: Uuid,
        wrap: MemberKeyWrap,
        key_version: i32,
    ) -> Result<bool, DomainError> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|e| map_err("own wrap", e))?;
        if !wrap_fits_key_set(&mut conn, &wrap).await? {
            return Ok(false);
        }
        // An UPDATE, never an insert: this hands nobody a key they did
        // not hold, and fires no delete trigger.
        let changed = sqlx::query(
            "UPDATE storage.vault_drive_key_wraps w
                SET wrap = $4, signature = $5, wrapped_by = $2, created_at = now()
               FROM storage.vault_drives v
              WHERE w.drive_id = $1 AND w.user_id = $2 AND w.key_version = $3
                AND v.drive_id = w.drive_id AND v.key_version = w.key_version",
        )
        .bind(drive_id)
        .bind(wrap.user_id)
        .bind(key_version)
        .bind(&wrap.wrap)
        .bind(&wrap.signature)
        .execute(&mut *conn)
        .await
        .map_err(|e| map_err("own wrap", e))?;
        Ok(changed.rows_affected() > 0)
    }

    async fn pins(&self, user_id: Uuid) -> Result<Vec<KeyPin>, DomainError> {
        let rows: Vec<(Uuid, Vec<u8>, Vec<u8>)> = sqlx::query_as(
            "SELECT subject_id, key_hash, signature FROM auth.vault_key_pins
              WHERE user_id = $1 ORDER BY subject_id",
        )
        .bind(user_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("pins", e))?;
        Ok(rows
            .into_iter()
            .map(|(subject_id, key_hash, signature)| KeyPin {
                subject_id,
                key_hash,
                signature,
            })
            .collect())
    }

    async fn put_pin(&self, user_id: Uuid, pin: KeyPin) -> Result<bool, DomainError> {
        let written = sqlx::query(
            "INSERT INTO auth.vault_key_pins (user_id, subject_id, key_hash, signature)
             SELECT $1, u.id, $3, $4 FROM auth.users u WHERE u.id = $2
             ON CONFLICT (user_id, subject_id)
             DO UPDATE SET key_hash = EXCLUDED.key_hash, signature = EXCLUDED.signature,
                           created_at = now()",
        )
        .bind(user_id)
        .bind(pin.subject_id)
        .bind(&pin.key_hash)
        .bind(&pin.signature)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("pin", e))?;
        Ok(written.rows_affected() > 0)
    }
}

/// Whether the wrap's first byte is the format of its receiver's key set.
/// One made for another format could never be opened.
async fn wrap_fits_key_set(
    conn: &mut sqlx::PgConnection,
    wrap: &MemberKeyWrap,
) -> Result<bool, DomainError> {
    let format: Option<i16> = sqlx::query_scalar(
        "SELECT k.format FROM auth.vault_keys k
           JOIN auth.users u ON u.id = k.user_id
          WHERE k.user_id = $1 AND u.active AND NOT u.is_external",
    )
    .bind(wrap.user_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| map_err("receiver key set", e))?;
    Ok(format.is_some() && wrap.wrap.first().map(|&v| i16::from(v)) == format)
}

async fn write_grant(
    conn: &mut sqlx::PgConnection,
    drive_id: Uuid,
    user_id: Uuid,
    role: &str,
    by: Uuid,
) -> Result<(), DomainError> {
    sqlx::query(
        "INSERT INTO storage.role_grants
             (subject_type, subject_id, resource_type, resource_id, role, granted_by)
         VALUES ('user', $1, 'drive', $2, $3::storage.grant_role, $4)
         ON CONFLICT (subject_type, subject_id, resource_type, resource_id)
         DO UPDATE SET role = EXCLUDED.role, granted_by = EXCLUDED.granted_by,
                       expires_at = NULL",
    )
    .bind(user_id)
    .bind(drive_id)
    .bind(role)
    .bind(by)
    .execute(&mut *conn)
    .await
    .map_err(|e| map_err("grant", e))?;
    Ok(())
}

/// Removes a person's grant on the drive and every copy of its key they
/// hold. `false` when they had no grant.
async fn take_out(
    conn: &mut sqlx::PgConnection,
    drive_id: Uuid,
    user_id: Uuid,
) -> Result<bool, DomainError> {
    let gone = sqlx::query(
        "DELETE FROM storage.role_grants
          WHERE resource_type = 'drive' AND resource_id = $1
            AND subject_type = 'user' AND subject_id = $2",
    )
    .bind(drive_id)
    .bind(user_id)
    .execute(&mut *conn)
    .await
    .map_err(|e| map_err("take out grant", e))?;
    sqlx::query("DELETE FROM storage.vault_drive_key_wraps WHERE drive_id = $1 AND user_id = $2")
        .bind(drive_id)
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .map_err(|e| map_err("take out key", e))?;
    Ok(gone.rows_affected() > 0)
}

async fn has_no_active_owner(
    conn: &mut sqlx::PgConnection,
    drive_id: Uuid,
) -> Result<bool, DomainError> {
    drive_owners::without_active_owner(conn, &[drive_id], None)
        .await
        .map(|orphaned| !orphaned.is_empty())
        .map_err(|e| map_err("owners", e))
}
