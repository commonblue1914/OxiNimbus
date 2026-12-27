use crate::application::ports::storage_ports::StorageUsagePort;
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::infrastructure::repositories::pg::UserPgRepository;
use sqlx::PgPool;
use std::sync::Arc;
use tracing::{debug, error, info};
use uuid::Uuid;

/**
 * Service for managing and updating user storage usage statistics.
 *
 * This service is responsible for calculating how much storage each user
 * is using and updating this information in the user records.
 *
 * Storage usage is calculated directly from the `storage.files` table
 * by summing file sizes for each user (using the `user_id` column).
 */
/// Fused quota-gate row: `(user_used, user_quota, owner_id, owner_used,
/// owner_quota, drive_used, drive_quota, drive_id)` followed by
/// [`TenantCapCols`] — see [`StorageUsageService::check_upload_quotas`].
/// `drive_id` is `None` when the drive (or the folder naming it) does not
/// exist; the owner's three are `None` unless the drive is somebody
/// else's personal one ([`drive_owner_sql`]).
type QuotaPairRow = (
    i64,
    i64,
    Option<Uuid>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<Uuid>,
    Option<Uuid>,
    Option<i64>,
    Option<i64>,
);

/// A user-envelope verdict's inputs: `(user_id, used, quota)`.
type EnvelopeCols = (Uuid, i64, i64);
/// A drive-cap verdict's inputs: `(drive_id, used, quota)`.
type DriveCapCols = (Uuid, i64, Option<i64>);

/// What [`StorageUsageService::eval_caps`] holds one write against, in
/// this order.
#[derive(Default, Clone, Copy)]
struct Caps {
    /// The envelope of whoever writes.
    user: Option<EnvelopeCols>,
    /// The envelope of the drive's owner, when the drive is somebody
    /// else's personal one: that is where the bytes are charged
    /// ([`CHARGE_DRIVE_OWNER_SQL`]).
    owner: Option<EnvelopeCols>,
    drive: Option<DriveCapCols>,
}

/// SQL for the fused gates, whose writer is aliased `u` and drive `d`: the
/// envelope of the drive's owner, when the drive is personal and the
/// writer is somebody else. Found the way [`CHARGE_DRIVE_OWNER_SQL`]
/// finds them, so what is asked is what will be charged.
macro_rules! drive_owner_sql {
    (cols) => {
        "o.id, o.storage_used_bytes, o.storage_quota_bytes, "
    };
    (joins) => {
        " LEFT JOIN storage.role_grants og
                 ON d.kind = 'personal'
                AND og.resource_type = 'drive'
                AND og.resource_id   = d.id
                AND og.role          = 'owner'
                AND og.subject_type  = 'user'
          LEFT JOIN auth.users o ON o.id = og.subject_id AND o.id <> u.id"
    };
}

/// The tenant-quota columns every gate query appends:
/// `(tenant_id, tenant_current_bytes, tenant_quota_bytes)`, all NULL for
/// a tenant without a quota (it has no `storage.tenant_usage` row, and
/// `auth.tenants` is joined through that row, so such a tenant costs one
/// index probe). See `docs/architecture/storage-quotas.md` § Tenant quota.
type TenantCapCols = (Option<Uuid>, Option<i64>, Option<i64>);

/// SQL appended to a gate query whose user or drive row is aliased
/// `$owner`: the joins that produce [`TenantCapCols`]. Current content
/// only — `used_bytes - version_bytes` — because history only ever
/// occupies free space: versions are pruned to make room, never counted
/// against a new write.
macro_rules! tenant_cap_sql {
    (cols) => {
        "tu.tenant_id, tu.used_bytes - tu.version_bytes, t.storage_quota_bytes"
    };
    (joins $owner:literal) => {
        concat!(
            " LEFT JOIN storage.tenant_usage tu ON tu.tenant_id = ",
            $owner,
            ".tenant_id LEFT JOIN auth.tenants t ON t.id = tu.tenant_id "
        )
    };
}

/// [`StorageUsageService::add_user_storage_usage_delta_if_personal`]'s one
/// statement: `$1` bytes, `$2` the folder they landed in. The owner is
/// found the way the reconciliation sweep finds them (the drive's `owner`
/// grant), so the two agree. No row when the drive is a shared one.
const CHARGE_DRIVE_OWNER_SQL: &str = "UPDATE auth.users u
        SET storage_used_bytes = GREATEST(0, u.storage_used_bytes + $1)
       FROM storage.folders f
       JOIN storage.drives  d ON d.id = f.drive_id
       JOIN storage.role_grants g
         ON g.resource_type = 'drive'
        AND g.resource_id   = d.id
        AND g.role          = 'owner'
        AND g.subject_type  = 'user'
      WHERE f.id = $2
        AND d.kind = 'personal'
        AND u.id = g.subject_id
        AND NOT u.is_external
     RETURNING CASE WHEN $1 > 0
                     AND u.storage_quota_bytes > 0
                     AND u.storage_used_bytes > u.storage_quota_bytes
                THEN d.id END";

pub struct StorageUsageService {
    pool: Arc<PgPool>,
    user_repository: Arc<UserPgRepository>,
    /// Optional so DI can wire it lazily and older test constructors
    /// keep compiling. When `Some`, every write path that mutates
    /// `drives.used_bytes` or `users.storage_used_bytes` invalidates
    /// the drive lookup caches so `GET /api/drives` reflects the new
    /// usage on the next call (see the invalidation calls in the
    /// delta / sweep methods below).
    drive_repo: Option<Arc<dyn crate::domain::repositories::drive_repository::DriveRepository>>,
}

impl StorageUsageService {
    /// Creates a new storage usage service
    pub fn new(pool: Arc<PgPool>, user_repository: Arc<UserPgRepository>) -> Self {
        Self {
            pool,
            user_repository,
            drive_repo: None,
        }
    }

    /// Wires the drive repository used for cache-invalidation-on-write.
    /// Production DI calls this in `common::di`; tests without a real
    /// drive repo leave it `None` and the invalidation calls no-op.
    pub fn with_drive_repo(
        mut self,
        drive_repo: Arc<dyn crate::domain::repositories::drive_repository::DriveRepository>,
    ) -> Self {
        self.drive_repo = Some(drive_repo);
        self
    }

    /// Drop the per-caller readable-drive listing cache and the
    /// per-user default-drive cache so `GET /api/drives` and the
    /// WebDAV / NextCloud / WOPI drive-lookup paths re-read fresh
    /// values.
    ///
    /// **Called only from the reconciliation sweep**, not from the
    /// hot-path `add_drive_storage_usage_delta*` methods. The design
    /// (Ed's call, 2026-07-17): keep the cache useful under active
    /// upload load — per-mutation invalidation would nuke the cache
    /// on every file upload, defeating the point. `used_bytes` on
    /// `GET /api/drives` therefore lags by up to the cache TTL (30 s),
    /// which matches the sibling caches' accepted UX phantom for
    /// drive-name staleness. Tests / operators that need immediate
    /// freshness call `POST /api/admin/jobs/usage_reconcile/trigger`,
    /// which runs `update_all_drives_storage_usage` → this method.
    ///
    /// Security posture unaffected: `check_drive_quota` reads
    /// directly from SQL, bypassing the cache entirely, so quota
    /// enforcement is honest regardless of listing staleness.
    fn invalidate_drive_lookup_caches(&self) {
        if let Some(repo) = &self.drive_repo {
            repo.invalidate_readable_all();
            repo.invalidate_default_drive_all();
        }
    }

    /// Recalculates and stores one user's usage in a single statement.
    ///
    /// The correlated `SUM(size)` over the user's non-trashed files is
    /// O(number of files) but runs as an index-only scan on the
    /// `idx_files_user_size_active` covering partial index. One round-trip
    /// (was three: user lookup + SUM + UPDATE). NOT called on the request
    /// path — only by the per-upload background update and the sweep.
    pub async fn update_user_storage_usage(&self, user_id: Uuid) -> Result<i64, DomainError> {
        // User envelope = SUM of `drives.used_bytes` across personal
        // drives owned by the user (see `docs/plan/drive.md` §7). Shared
        // drives don't count. Ownership is canonical via `role_grants`.
        let total_usage: Option<i64> = sqlx::query_scalar(
            r#"
            UPDATE auth.users u
               SET storage_used_bytes = COALESCE((
                       SELECT SUM(d.used_bytes)::bigint
                         FROM storage.drives      d
                         JOIN storage.role_grants g
                           ON g.resource_type = 'drive'
                          AND g.resource_id   = d.id
                          AND g.role          = 'owner'
                          AND g.subject_type  = 'user'
                          AND g.subject_id    = u.id
                        WHERE d.kind = 'personal'), 0)
             WHERE u.id = $1
            RETURNING u.storage_used_bytes
            "#,
        )
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("Failed to update usage: {e}"))
        })?;

        let total_usage = total_usage
            .ok_or_else(|| DomainError::not_found("User", format!("User ID: {user_id}")))?;

        debug!(
            "Updated storage usage for user {} to {} bytes",
            user_id, total_usage
        );

        Ok(total_usage)
    }

    /// Same as [`Self::update_user_storage_usage`], keyed by username.
    ///
    /// Lowercases input before bind — same rule as
    /// `UserRepository::get_user_by_username`. Usernames are canonical
    /// (lowercase) in the DB post-migration; callers may pass any case.
    /// See `docs/plan/username-lowercase.md`.
    pub async fn update_user_storage_usage_by_username(
        &self,
        username: &str,
    ) -> Result<i64, DomainError> {
        let username = username.trim().to_ascii_lowercase();
        let total_usage: Option<i64> = sqlx::query_scalar(
            r#"
            UPDATE auth.users u
               SET storage_used_bytes = COALESCE((
                       SELECT SUM(d.used_bytes)::bigint
                         FROM storage.drives      d
                         JOIN storage.role_grants g
                           ON g.resource_type = 'drive'
                          AND g.resource_id   = d.id
                          AND g.role          = 'owner'
                          AND g.subject_type  = 'user'
                          AND g.subject_id    = u.id
                        WHERE d.kind = 'personal'), 0)
             WHERE u.username = $1
            RETURNING u.storage_used_bytes
            "#,
        )
        .bind(&username)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("Failed to update usage: {e}"))
        })?;

        let total_usage =
            total_usage.ok_or_else(|| DomainError::not_found("User", username.to_string()))?;

        debug!(
            "Updated storage usage for username {} to {} bytes",
            username, total_usage
        );

        Ok(total_usage)
    }

    /// Incrementally adjust one user's cached usage by `delta` bytes — O(1),
    /// the per-upload counterpart to the O(N) full recompute above. An upload
    /// adds `+size` (was a full `SUM(size)` over every file the user owns, i.e.
    /// O(N) per upload and O(N²) for a bulk upload). Deletes/trash do not
    /// decrement here (they never did); the periodic reconciliation sweep
    /// ([`StorageUsagePort::update_all_users_storage_usage`]) remains the
    /// correctness backstop for every mutation. Clamped at 0 so a late or
    /// duplicate adjustment can never drive the counter negative.
    pub async fn add_user_storage_usage_delta(
        &self,
        user_id: Uuid,
        delta: i64,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE auth.users
                SET storage_used_bytes = GREATEST(0, storage_used_bytes + $2)
              WHERE id = $1",
        )
        .bind(user_id)
        .bind(delta)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("StorageUsage", format!("usage delta: {e}")))?;
        Ok(())
    }

    /// Conditional user-side delta: charges the user who OWNS the target
    /// folder's drive, and only when that drive is `kind='personal'`. See
    /// `docs/plan/drive.md` §7.
    ///
    /// The new quota model: `auth.users.storage_quota_bytes` is the cap on
    /// the SUM of `used_bytes` across the user's personal drives. Shared
    /// drives never count against any user envelope. Idempotent + clamped
    /// at zero, same as the unconditional
    /// [`Self::add_user_storage_usage_delta`].
    ///
    /// The owner, not whoever wrote: a colleague or an external editor can
    /// put a file into somebody else's personal drive, and so can a
    /// partner's person through a share. This used to charge the writer.
    /// The owner's figure then missed the bytes until the next sweep, the
    /// writer's (when a member) had them too many, and for an external
    /// writer the database refused the row (`users_external_no_storage`)
    /// and every such upload logged a warning.
    ///
    /// Implementation note: the lookup is indexed probes (folder by id,
    /// drive by id, the drive's one owner grant) inside the UPDATE, so
    /// finding the owner adds no round trip.
    ///
    /// The same statement answers whether this growth took the owner over
    /// their envelope. The gates admit a write that fits beside current
    /// content ([`Self::eval_caps`]), so it can: the oldest versions then
    /// give way ([`Self::settle_after_write`]). Whoever wrote: the gates
    /// ask for the owner's envelope too, so what is pruned here makes the
    /// write fit.
    pub async fn add_user_storage_usage_delta_if_personal(
        &self,
        folder_id: Uuid,
        delta: i64,
    ) -> Result<(), DomainError> {
        let over_envelope: Option<Uuid> = sqlx::query_scalar(CHARGE_DRIVE_OWNER_SQL)
            .bind(delta)
            .bind(folder_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| {
                DomainError::internal_error("StorageUsage", format!("usage delta if personal: {e}"))
            })?
            .flatten();
        if let Some(drive_id) = over_envelope {
            self.settle_after_write(drive_id).await;
        }
        Ok(())
    }

    /// Incrementally adjust one drive's cached `storage.drives.used_bytes`
    /// by `delta` bytes — same shape as
    /// [`Self::add_user_storage_usage_delta`]: single statement, no
    /// read-then-write window, `GREATEST(0, …)` clamp so a late or
    /// duplicate adjustment can never drive the counter negative.
    /// Deletes / trash do not decrement here; the periodic reconciliation
    /// sweep ([`Self::update_all_drives_storage_usage`]) remains the
    /// correctness backstop.
    pub async fn add_drive_storage_usage_delta(
        &self,
        drive_id: Uuid,
        delta: i64,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE storage.drives
                SET used_bytes = GREATEST(0, used_bytes + $2)
              WHERE id = $1",
        )
        .bind(drive_id)
        .bind(delta)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("StorageUsage", format!("drive delta: {e}")))?;
        // Deliberate no-invalidate here — see the class doc on
        // `invalidate_drive_lookup_caches`. Delta writes lag the
        // cache by up to the TTL; the sweep is the escape hatch.
        Ok(())
    }

    /// Return the size in bytes of a single non-trashed file. `None`
    /// if the file is trashed or absent. Used by cross-drive MOVE to
    /// know how many bytes will land on the destination drive so the
    /// pre-move `check_drive_quota` call can fire.
    pub async fn file_bytes(&self, file_id: Uuid) -> Result<Option<i64>, DomainError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT size::bigint FROM storage.files WHERE id = $1 AND NOT is_trashed",
        )
        .bind(file_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("StorageUsage", format!("file_bytes: {e}")))?;
        Ok(row.map(|(s,)| s))
    }

    /// Sum the sizes of every non-trashed file whose parent folder is
    /// `folder_id` itself or a descendant of it via the `lpath` ltree.
    /// Used by cross-drive MOVE to know how many bytes would land on
    /// the destination drive — necessary for the pre-move
    /// `check_drive_quota` call.
    ///
    /// Returns 0 for an empty subtree AND for a non-existent
    /// `folder_id` (the JOIN silently drops); callers that need to
    /// distinguish those two cases must probe the folder separately.
    pub async fn folder_subtree_bytes(&self, folder_id: Uuid) -> Result<i64, DomainError> {
        let (bytes,): (Option<i64>,) = sqlx::query_as(
            "SELECT COALESCE(SUM(f.size), 0)::bigint
               FROM storage.files f
               JOIN storage.folders fo ON fo.id = f.folder_id
              WHERE fo.lpath <@ (SELECT lpath FROM storage.folders WHERE id = $1)
                AND NOT f.is_trashed",
        )
        .bind(folder_id)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("folder_subtree_bytes: {e}"))
        })?;
        Ok(bytes.unwrap_or(0))
    }

    /// Size + folder_id of a TRASHED file. `None` when the file does
    /// not exist OR is currently live (not trashed).
    ///
    /// Used by `trash_service::restore_item` to run the quota precheck
    /// on the restore path: we need the file's `size` (the amount
    /// about to re-count against the drive / envelope) AND its
    /// `folder_id` (the folder the restored file will land under, so
    /// the shared `check_drive_quota_by_folder` resolves the right
    /// drive). Trash doesn't move the row; `folder_id` is the
    /// pre-trash location that `restore_from_trash` reinstates
    /// (`folder_id = COALESCE(original_folder_id, folder_id)` —
    /// cascade-trashed files have `original_folder_id` NULL, so the
    /// COALESCE picks up the unchanged `folder_id`).
    pub async fn trashed_file_destination(
        &self,
        file_id: Uuid,
    ) -> Result<Option<(i64, Uuid)>, DomainError> {
        let row: Option<(i64, Uuid)> = sqlx::query_as(
            "SELECT size, folder_id FROM storage.files WHERE id = $1 AND is_trashed",
        )
        .bind(file_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("trashed_file_destination: {e}"))
        })?;
        Ok(row)
    }

    /// Sum of file sizes that `restore_from_trash(folder_id)` would
    /// un-trash. Mirrors the WHERE clause of
    /// `folder_db_repository.rs::restore_from_trash`:
    ///
    ///   * The caller's folder, and every descendant via `lpath <@`.
    ///   * Files currently trashed (`is_trashed = TRUE`).
    ///   * Files that were cascade-trashed with the subtree
    ///     (`original_folder_id IS NULL`) — i.e. went to trash as a
    ///     side effect of their ancestor being trashed, not
    ///     independently. Independently-trashed descendants
    ///     (`original_folder_id IS NOT NULL`) stay in trash on
    ///     restore and must be excluded from the quota math so we
    ///     don't over-charge.
    ///
    /// Returns 0 for an empty subtree AND for a non-existent
    /// `folder_id` (same silent-drop semantic as
    /// [`Self::folder_subtree_bytes`]). The caller is expected to
    /// probe the folder's existence separately.
    pub async fn pending_restore_folder_subtree_bytes(
        &self,
        folder_id: Uuid,
    ) -> Result<i64, DomainError> {
        let (bytes,): (Option<i64>,) = sqlx::query_as(
            "SELECT COALESCE(SUM(f.size), 0)::bigint
               FROM storage.files f
               JOIN storage.folders fo ON fo.id = f.folder_id
              WHERE fo.lpath <@ (SELECT lpath FROM storage.folders WHERE id = $1)
                AND f.is_trashed
                AND f.original_folder_id IS NULL",
        )
        .bind(folder_id)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error(
                "StorageUsage",
                format!("pending_restore_folder_subtree_bytes: {e}"),
            )
        })?;
        Ok(bytes.unwrap_or(0))
    }

    /// Same as [`Self::add_drive_storage_usage_delta`] but resolves
    /// the drive id from a parent folder id in a single statement.
    /// Avoids a separate `SELECT drive_id FROM storage.folders` round
    /// trip at the upload hook site (where the folder id is what's
    /// naturally on the FileDto). The nested SELECT is point-lookup
    /// on the folder PK; clamp + idempotency properties are
    /// unchanged.
    pub async fn add_drive_storage_usage_delta_by_folder(
        &self,
        folder_id: Uuid,
        delta: i64,
    ) -> Result<(), DomainError> {
        // FROM-form UPDATE keeps the same join shape as
        // `check_drive_quota_by_folder` so both methods agree on
        // how a folder maps to its drive. A subquery form would
        // silently `UPDATE … WHERE id = NULL` (matching zero rows)
        // if the lookup misses; the FROM-form simply doesn't match
        // — same outcome, more conventional SQL.
        //
        // The outer SELECT answers, in the same round trip, whether this
        // growth took the drive over its own cap, or its tenant over its
        // storage quota (M2 phase B). It reads the tenant counters as of
        // the statement's start — the triggers adjust them at its end —
        // hence `+ $2`. A tenant without a quota has no `tenant_usage`
        // row: no match, no prune.
        let row: Option<(Uuid, bool, bool)> = sqlx::query_as(
            "WITH upd AS (
                 UPDATE storage.drives d
                    SET used_bytes = GREATEST(0, d.used_bytes + $2)
                   FROM storage.folders f
                  WHERE f.drive_id = d.id
                    AND f.id = $1
                 RETURNING d.id, d.tenant_id,
                           (d.quota_bytes IS NOT NULL AND d.used_bytes > d.quota_bytes) AS over_cap
             )
             SELECT upd.id,
                    $2 > 0 AND upd.over_cap,
                    $2 > 0 AND COALESCE(tu.used_bytes + $2 > t.storage_quota_bytes, FALSE)
               FROM upd
               LEFT JOIN storage.tenant_usage tu ON tu.tenant_id = upd.tenant_id
               LEFT JOIN auth.tenants t ON t.id = upd.tenant_id",
        )
        .bind(folder_id)
        .bind(delta)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("drive delta by folder: {e}"))
        })?;
        let Some((drive_id, over_cap, over_tenant)) = row else {
            return Ok(());
        };
        // The upload is in. The gates admitted it because it fits beside
        // current content ([`Self::eval_caps`]); if it took the drive past
        // its cap, the drive's oldest versions give way first, then the
        // tenant's if it is still over (they only ever occupy free space).
        if over_cap {
            self.settle_after_write(drive_id).await;
        }
        if over_tenant {
            crate::infrastructure::repositories::pg::tenant_quota_pg_repository::prune_tenant_of_drive(
                self.pool.as_ref(),
                drive_id,
            )
            .await;
        }
        // See `add_drive_storage_usage_delta` — deliberate no-invalidate.
        Ok(())
    }

    /// Recompute the running tenant's quota counters
    /// (`storage.tenant_usage`) from its drives and versions. Returns 1
    /// when they had drifted, 0 when they were right or the tenant has no
    /// quota (no counters to keep).
    pub async fn reconcile_tenant_usage(&self) -> Result<u64, DomainError> {
        let corrected: Option<bool> =
            sqlx::query_scalar("SELECT storage.tenant_usage_recompute(auth.current_tenant_id())")
                .fetch_one(self.pool.as_ref())
                .await
                .map_err(|e| {
                    DomainError::internal_error(
                        "StorageUsage",
                        format!("tenant reconciliation: {e}"),
                    )
                })?;
        Ok(u64::from(corrected.unwrap_or(false)))
    }

    /// Pre-upload quota check on a single drive.
    ///
    /// Read-only `SELECT (used_bytes, quota_bytes) FROM storage.drives`;
    /// `QuotaExceeded` when `used_bytes + additional_bytes` would breach
    /// `quota_bytes` even counting current content only, version history
    /// left out ([`Self::eval_caps`]: history gives way after the write).
    /// A `NULL` `quota_bytes` short-circuits to `Ok(())` (unlimited drive
    /// — admin override / future system drives).
    ///
    /// Soft cap by design: the check/write window matches the
    /// user-quota path, bounded by the sweep interval. The clamp on
    /// `add_drive_storage_usage_delta` and the set-based reconciliation
    /// keep the counter honest; small over-quota slippage during the
    /// window is acceptable.
    pub async fn check_drive_quota(
        &self,
        drive_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        let row: Option<(i64, Option<i64>)> =
            sqlx::query_as("SELECT used_bytes, quota_bytes FROM storage.drives WHERE id = $1")
                .bind(drive_id)
                .fetch_optional(self.pool.as_ref())
                .await
                .map_err(|e| {
                    DomainError::internal_error("StorageUsage", format!("drive quota lookup: {e}"))
                })?;

        let Some((used, quota)) = row else {
            // Anti-enum at the upload edge would normally map to 404,
            // but at this layer we surface the typed not-found and let
            // the caller decide how to react. In practice the upload
            // path resolves the drive id from a folder/file lookup
            // first, so this branch fires only on a deleted-drive race.
            return Err(DomainError::not_found("Drive", drive_id.to_string()));
        };
        self.eval_caps(
            Caps {
                drive: Some((drive_id, used, quota)),
                ..Default::default()
            },
            additional_bytes,
        )
        .await
    }

    /// The user-envelope and drive-cap verdicts, counting current content.
    ///
    /// Both counters include version history. When either would refuse
    /// `additional_bytes`, the gate asks whether the write fits beside the
    /// CURRENT content (`storage.file_versions_room`) and refuses only if
    /// it does not. The gate prunes nothing: once the write has landed,
    /// the usage-delta hooks prune the oldest versions
    /// ([`Self::settle_after_write`]), exactly as the tenant gate does.
    /// So a write refused by a later gate, or failing after this one,
    /// costs no history.
    ///
    /// Regression: phase A's rule, "a save is never refused because of
    /// history alone", held only after a save (the settle); every
    /// pre-write gate still counted history, so a write that fit the
    /// space current content leaves free was refused (507) while old
    /// versions filled it. Pinned in
    /// `tests/api/file_versions_quota_gates.hurl`, one write door each.
    ///
    /// The happy path costs nothing: the extra round trip runs only where
    /// the gate would otherwise refuse. Verdict precedence: the writer's
    /// envelope, then the drive owner's, then the drive cap.
    ///
    /// The owner's is asked because the bytes are charged to them, whoever
    /// writes. Only the writer's used to be. An account without a limit of
    /// its own (any external person, a partner's included) or a colleague
    /// with room to spare could then take the owner past their envelope by
    /// any amount, and the pruning after the write deleted every old
    /// version the owner had without making it fit. The refusal names no
    /// figures: the owner's totals are not the writer's to read.
    async fn eval_caps(&self, caps: Caps, additional_bytes: u64) -> Result<(), DomainError> {
        let Caps { user, owner, drive } = caps;
        let verdict = match user {
            Some((_, used, quota)) => Self::eval_user_envelope(used, quota, additional_bytes),
            None => Ok(()),
        }
        .map_err(|e| ("user_quota", e))
        .and_then(|()| {
            match owner {
                Some((_, used, quota)) => Self::eval_user_envelope(used, quota, additional_bytes),
                None => Ok(()),
            }
            .map_err(|_| {
                (
                    "owner_quota",
                    DomainError::quota_exceeded(
                        "The owner of this folder does not have enough storage space left \
                         for this file",
                    ),
                )
            })
        })
        .and_then(|()| {
            match drive {
                Some((_, used, quota)) => Self::eval_drive_cap(used, quota, additional_bytes),
                None => Ok(()),
            }
            .map_err(|e| ("drive_quota", e))
        });
        let Err((reason, refusal)) = verdict else {
            return Ok(());
        };
        let drive_id = drive.map(|(id, _, _)| id);
        let user_id = user.map(|(id, _, _)| id);
        let owner_id = owner.map(|(id, _, _)| id);
        // Said here, for every door: the WebDAV and NextCloud ones have no
        // quota check of their own that could.
        let refuse = |refusal| {
            tracing::info!(
                target: "audit",
                event = "storage.quota_exceeded",
                reason,
                user_id = ?user_id,
                owner_id = ?owner_id,
                drive_id = ?drive_id,
                additional_bytes,
                "👮🏻‍♂️ write refused: it does not fit the storage quota",
            );
            Err(refusal)
        };
        // Beyond any quota a counter can hold: no history could make room.
        let Ok(additional) = i64::try_from(additional_bytes) else {
            return refuse(refusal);
        };
        // (A NULL user or drive has no limit: `true`.)
        let fits: bool = sqlx::query_scalar(
            "SELECT storage.file_versions_room($1, $2, $4)
                AND storage.file_versions_room(NULL, $3, $4)",
        )
        .bind(drive_id)
        .bind(user_id)
        .bind(owner_id)
        .bind(additional)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("StorageUsage", format!("version room: {e}")))?;
        if !fits {
            return refuse(refusal);
        }
        debug!(
            target: "oxicloud::versions",
            drive_id = ?drive_id,
            user_id = ?user_id,
            owner_id = ?owner_id,
            additional_bytes,
            "write admitted: it fits beside current content; history gives way after it",
        );
        Ok(())
    }

    /// After a write took `drive_id` over its cap, or its owner over their
    /// envelope: prune the oldest versions until both fit again
    /// (`storage.file_versions_settle` with no new bytes; the same pruning
    /// a save runs). The counterpart of [`Self::eval_caps`], which admits
    /// such a write without pruning. Best-effort, like the delta that
    /// called it: a failure is logged and left to the hourly
    /// `file_versions_retention` job, which prunes the same way.
    async fn settle_after_write(&self, drive_id: Uuid) {
        crate::infrastructure::repositories::pg::file_version_pg_repository::settle_versions(
            self.pool.as_ref(),
            drive_id,
            0,
        )
        .await;
    }

    /// Drive-cap verdict over already-fetched counters. Shared by
    /// [`Self::check_drive_quota`] and the fused
    /// [`Self::check_upload_quotas`] pair so both produce byte-identical
    /// errors.
    fn eval_drive_cap(
        used: i64,
        quota: Option<i64>,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        let Some(quota) = quota else {
            return Ok(()); // unlimited
        };
        // Saturate on the i64 + u64 sum so a hostile / corrupt counter
        // can't silently overflow into a negative comparison.
        let projected = (used as i128) + (additional_bytes as i128);
        if projected > quota as i128 {
            return Err(DomainError::new(
                crate::common::errors::ErrorKind::QuotaExceeded,
                "Drive",
                format!(
                    "Drive quota exceeded: {} + {} > {} bytes",
                    used, additional_bytes, quota
                ),
            ));
        }
        Ok(())
    }

    /// User-envelope verdict over already-fetched counters. Shared by
    /// `check_storage_quota` and the fused [`Self::check_upload_quotas`]
    /// pair so both produce byte-identical errors.
    fn eval_user_envelope(used: i64, quota: i64, additional_bytes: u64) -> Result<(), DomainError> {
        // Quota of 0 means unlimited
        if quota <= 0 {
            return Ok(());
        }

        let additional = additional_bytes as i64;

        // Case 1: the single file alone exceeds the entire quota
        if additional > quota {
            let quota_fmt = format_bytes(quota);
            let file_fmt = format_bytes(additional);
            return Err(DomainError::quota_exceeded(format!(
                "File size ({}) exceeds your total storage quota ({})",
                file_fmt, quota_fmt
            )));
        }

        // Case 2: the upload would push usage over the quota
        if used + additional > quota {
            let available = (quota - used).max(0);
            let avail_fmt = format_bytes(available);
            let file_fmt = format_bytes(additional);
            return Err(DomainError::quota_exceeded(format!(
                "Not enough storage space. File size: {}, available: {}",
                file_fmt, avail_fmt
            )));
        }

        Ok(())
    }

    /// Tenant-quota verdict over already-fetched [`TenantCapCols`]. Shared
    /// by every gate so all produce the same error and the same audit
    /// line. Checked LAST, after the user envelope and the drive cap: a
    /// refusal names the narrowest limit that applies.
    ///
    /// The message carries no figures — the tenant's totals are the
    /// organisation's, not the uploading user's, to read.
    fn eval_tenant_cap(
        cols: TenantCapCols,
        additional_bytes: u64,
        user_id: Option<Uuid>,
        target_id: Uuid,
    ) -> Result<(), DomainError> {
        let (Some(tenant_id), Some(current), Some(quota)) = cols else {
            return Ok(()); // no quota on this tenant
        };
        let projected = (current.max(0) as i128) + (additional_bytes as i128);
        if projected <= quota as i128 {
            return Ok(());
        }
        tracing::info!(
            target: "audit",
            event = "tenancy.quota_exceeded",
            reason = "tenant_quota",
            tenant_id = %tenant_id,
            user_id = ?user_id,
            target_id = %target_id,
            current_bytes = current,
            additional_bytes,
            quota_bytes = quota,
            "👮🏻‍♂️ write refused: the tenant's storage quota is full",
        );
        Err(DomainError::new(
            crate::common::errors::ErrorKind::QuotaExceeded,
            "Tenant",
            "Your organization's storage quota is full",
        ))
    }

    /// Bytes the current tenant's quota still has room for, `None` without
    /// one. For the figures a client is SHOWN; the gates above read the
    /// same columns for themselves. Unreadable counts as no quota, like
    /// every other quota figure in a listing.
    ///
    /// Version history does not count against it (it gives way to new
    /// content), so neither does it here.
    pub async fn tenant_quota_room(&self) -> Option<i64> {
        if !tenant_context::is_multi_tenant() {
            return None;
        }
        let tenant = tenant_context::current()?;
        let (used, quota): (i64, i64) = sqlx::query_as(
            "SELECT tu.used_bytes - tu.version_bytes, t.storage_quota_bytes
               FROM storage.tenant_usage tu
               JOIN auth.tenants t ON t.id = tu.tenant_id
              WHERE tu.tenant_id = $1 AND t.storage_quota_bytes IS NOT NULL",
        )
        .bind(tenant.0)
        .fetch_optional(self.pool.as_ref())
        .await
        .inspect_err(|e| tracing::warn!("could not read the tenant's quota: {e}"))
        .ok()??;
        Some((quota - used.max(0)).max(0))
    }

    /// Fused pre-upload gate: user envelope + drive cap + tenant quota in
    /// ONE round-trip.
    ///
    /// Upload entry points used to run `check_storage_quota` then
    /// `check_drive_quota` as two serial point reads — and the NC chunked
    /// PUT pays that pair on EVERY chunk. One `LEFT JOIN` row carries both
    /// counter pairs; verdict precedence (user envelope first, then drive
    /// existence, then drive cap) and every error shape are identical to
    /// the two-call sequence (benches/ROUND12.md §6, 1.81x). The tenant
    /// quota (M2 phase B) rides on the same row and is checked last.
    /// Version history gives way at the envelope and the drive cap
    /// ([`Self::eval_caps`]); that round trip runs only where the gate
    /// would otherwise refuse.
    ///
    /// The bytes are charged to the drive, and to its owner when it is a
    /// personal one. So for a write by somebody else into a personal drive
    /// the owner's envelope is asked as well, on the same row
    /// ([`drive_owner_sql`]).
    ///
    /// Row shape shared with [`Self::check_upload_quotas_by_folder`]:
    /// [`QuotaPairRow`].
    pub async fn check_upload_quotas(
        &self,
        user_id: Uuid,
        drive_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        let row: Option<QuotaPairRow> = sqlx::query_as(concat!(
            "SELECT u.storage_used_bytes, u.storage_quota_bytes, ",
            drive_owner_sql!(cols),
            "d.used_bytes, d.quota_bytes, d.id, ",
            tenant_cap_sql!(cols),
            " FROM auth.users u
              LEFT JOIN storage.drives d ON d.id = $2",
            drive_owner_sql!(joins),
            tenant_cap_sql!(joins "u"),
            "WHERE u.id = $1"
        ))
        .bind(user_id)
        .bind(drive_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("upload quota lookup: {e}"))
        })?;

        self.eval_upload_row(row, user_id, "Drive", drive_id, additional_bytes)
            .await
    }

    /// [`Self::check_upload_quotas`] with the drive resolved from a parent
    /// folder id — for the REST upload paths, which hold `folder_id`.
    /// A missing folder (or a folder whose drive vanished mid-race) maps to
    /// `not_found("Folder")`, exactly like `check_drive_quota_by_folder`.
    pub async fn check_upload_quotas_by_folder(
        &self,
        user_id: Uuid,
        folder_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        let row: Option<QuotaPairRow> = sqlx::query_as(concat!(
            "SELECT u.storage_used_bytes, u.storage_quota_bytes, ",
            drive_owner_sql!(cols),
            "d.used_bytes, d.quota_bytes, d.id, ",
            tenant_cap_sql!(cols),
            " FROM auth.users u
              LEFT JOIN storage.folders f ON f.id = $2
              LEFT JOIN storage.drives d ON d.id = f.drive_id",
            drive_owner_sql!(joins),
            tenant_cap_sql!(joins "u"),
            "WHERE u.id = $1"
        ))
        .bind(user_id)
        .bind(folder_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("upload quota lookup: {e}"))
        })?;

        self.eval_upload_row(row, user_id, "Folder", folder_id, additional_bytes)
            .await
    }

    /// The gate for a write whose folder may not be known: with one,
    /// [`Self::check_upload_quotas_by_folder`]; without, the writer's
    /// envelope is all there is to ask.
    pub async fn check_upload_quotas_into(
        &self,
        user_id: Uuid,
        folder_id: Option<Uuid>,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        match folder_id {
            Some(folder) => {
                self.check_upload_quotas_by_folder(user_id, folder, additional_bytes)
                    .await
            }
            None => self.check_storage_quota(user_id, additional_bytes).await,
        }
    }

    /// The verdict over a fused gate's row. `target` is what the caller
    /// named (`kind`: `Drive` or `Folder`), for "not found" and the audit
    /// line.
    async fn eval_upload_row(
        &self,
        row: Option<QuotaPairRow>,
        user_id: Uuid,
        kind: &'static str,
        target: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        let Some((
            uused,
            uquota,
            owner,
            oused,
            oquota,
            dused,
            dquota,
            found_drive,
            tid,
            tcur,
            tquota,
        )) = row
        else {
            return Err(DomainError::not_found("User", user_id.to_string()));
        };
        let Some(found_drive) = found_drive else {
            // No drive, no write: the envelope verdict keeps its
            // precedence, and nothing is pruned for a write that cannot
            // happen.
            Self::eval_user_envelope(uused, uquota, additional_bytes)?;
            return Err(DomainError::not_found(kind, target.to_string()));
        };
        self.eval_caps(
            Caps {
                user: Some((user_id, uused, uquota)),
                owner: owner.map(|id| (id, oused.unwrap_or(0), oquota.unwrap_or(0))),
                drive: Some((found_drive, dused.unwrap_or(0), dquota)),
            },
            additional_bytes,
        )
        .await?;
        Self::eval_tenant_cap((tid, tcur, tquota), additional_bytes, Some(user_id), target)
    }

    /// Same as [`Self::check_drive_quota`] but resolves the drive id
    /// from a parent folder id. Mirrors
    /// [`Self::add_drive_storage_usage_delta_by_folder`] so the upload
    /// handler (which holds `folder_id` from the multipart form) can
    /// gate the write in one round trip. Returns
    /// `DomainError::not_found("Folder", …)` if the folder id doesn't
    /// resolve — the upload pipeline would 404 on that anyway.
    pub async fn check_drive_quota_by_folder(
        &self,
        folder_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        type Row = (
            Uuid,
            i64,
            Option<i64>,
            Option<Uuid>,
            Option<i64>,
            Option<i64>,
        );
        let row: Option<Row> = sqlx::query_as(concat!(
            "SELECT d.id, d.used_bytes, d.quota_bytes, ",
            tenant_cap_sql!(cols),
            " FROM storage.drives d
              JOIN storage.folders f ON f.drive_id = d.id",
            tenant_cap_sql!(joins "d"),
            "WHERE f.id = $1"
        ))
        .bind(folder_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("drive quota by folder: {e}"))
        })?;

        let Some((drive_id, used, quota, tid, tcur, tquota)) = row else {
            return Err(DomainError::not_found("Folder", folder_id.to_string()));
        };
        // `None` quota = unlimited drive; the tenant quota still applies.
        self.eval_caps(
            Caps {
                drive: Some((drive_id, used, quota)),
                ..Default::default()
            },
            additional_bytes,
        )
        .await?;
        Self::eval_tenant_cap((tid, tcur, tquota), additional_bytes, None, folder_id)
    }

    /// Interval helper — same clamping (min 30 s) the retired
    /// `start_reconciliation_job` applied, exposed so DI can pass a
    /// sanitised `Duration` to `JobRegistry::register`.
    pub fn reconciliation_interval(interval_secs: u64) -> std::time::Duration {
        std::time::Duration::from_secs(interval_secs.max(30))
    }
}

pub const USAGE_RECONCILE_JOB_NAME: &str = "usage_reconcile";

use crate::infrastructure::scheduler::{JobHandler, JobOutcome, JobRegistry, JobRunArgs, Mutates};
use async_trait::async_trait;

impl StorageUsageService {
    /// Register self with the periodic-job scheduler and return the
    /// same `Arc<Self>` for DI-style chaining. Scheduled tenant with
    /// interval = `max(30s, interval_secs)`. See
    /// `docs/plan/job-registry.md` Part 1.
    pub async fn register(
        self: Arc<Self>,
        registry: &JobRegistry,
        interval_secs: u64,
    ) -> Arc<Self> {
        let interval = Self::reconciliation_interval(interval_secs);
        registry.register(self.clone(), Some(interval), None).await;
        self
    }
}

#[async_trait]
impl JobHandler for StorageUsageService {
    fn name(&self) -> &str {
        USAGE_RECONCILE_JOB_NAME
    }

    fn description(&self) -> &'static str {
        "Recomputes the cached storage counters from the underlying file \
         sizes — drives first, then the per-user envelope derived from \
         them — and corrects any that drifted. This is the corrective \
         counterpart to drives_consistency, which only reports the drift."
    }

    /// Rewrites the counters it finds wrong. Safe to trigger: it recomputes
    /// from the files themselves, so a run is idempotent.
    fn mutates(&self) -> Mutates {
        Mutates::Always
    }

    /// Runs both reconciliation sweeps — drives first, then users —
    /// and reports the total number of rows corrected.
    ///
    /// **Sweep order matters.** The user envelope is computed from
    /// `SUM(drives.used_bytes)` over the caller's personal drives
    /// (`docs/plan/drive.md` §7). Running the user sweep before the
    /// drive sweep would read a stale per-drive counter and freeze
    /// the user counter on the previous tick's numbers — invisible in
    /// steady state, breaks any Hurl that trashes + sweeps within one
    /// call. See memory note `bug_storage_sweep_order_drive_first`.
    ///
    /// Failure of one sub-sweep short-circuits the tick to `Err`;
    /// operators see `outcome=err, cause=handler` in the scheduler
    /// log and the individual sweep's own `error!` line above it.
    ///
    /// `args.force` is ignored — reconciliation is idempotent and has
    /// no acceleration semantics; every run does the same set-based
    /// UPDATE regardless.
    async fn run(&self, _args: &JobRunArgs) -> JobOutcome {
        let drives = match self.update_all_drives_storage_usage().await {
            Ok(n) => n,
            Err(e) => return JobOutcome::err(format!("drive reconciliation failed: {e}")),
        };
        let users = match self.update_all_users_storage_usage().await {
            Ok(n) => n,
            Err(e) => return JobOutcome::err(format!("user reconciliation failed: {e}")),
        };
        // Tenant counters last: they are derived from the drive counters
        // the first sweep just corrected. The scheduler runs this job
        // once per tenant, in its scope; a tenant without a quota has no
        // counters and the call finds nothing to do.
        let tenant = match self.reconcile_tenant_usage().await {
            Ok(n) => n,
            Err(e) => return JobOutcome::err(format!("tenant reconciliation failed: {e}")),
        };
        JobOutcome::ok_with(
            drives + users + tenant,
            serde_json::json!({
                "drives_corrected": drives,
                "users_corrected": users,
                "tenant_corrected": tenant,
            }),
        )
    }
}

/**
 * Implementation of the StorageUsagePort trait to expose storage usage services
 * to the application layer.
 */
impl StorageUsagePort for StorageUsageService {
    async fn update_user_storage_usage(&self, user_id: Uuid) -> Result<i64, DomainError> {
        StorageUsageService::update_user_storage_usage(self, user_id).await
    }

    async fn update_user_storage_usage_by_username(
        &self,
        username: &str,
    ) -> Result<i64, DomainError> {
        StorageUsageService::update_user_storage_usage_by_username(self, username).await
    }

    /// Reconcile every internal user's cached usage in ONE set-based UPDATE.
    ///
    /// Replaces the previous shape (paginated user list + one spawned task
    /// per user, each issuing SUM + UPDATE — up to 2N queries and N
    /// concurrent tasks fighting for pool connections). A single GROUP BY
    /// over the covering index feeds all users at once, and the
    /// `IS DISTINCT FROM` guard skips rewriting rows whose value didn't
    /// change (no dead-tuple churn for idle users). This also removes the
    /// old `LIMIT 1000` page cap, which silently left users beyond the
    /// first thousand unreconciled.
    ///
    /// External users are excluded — they carry no storage by construction
    /// (DB CHECK `users_external_no_storage`).
    async fn update_all_users_storage_usage(&self) -> Result<u64, DomainError> {
        debug!("Starting storage-usage reconciliation sweep");

        // User envelope = SUM of `drives.used_bytes` across the user's
        // personal drives. Shared drives don't count against any user
        // (`docs/plan/drive.md` §7). The drive-side sweep runs FIRST
        // (`start_reconciliation_job`) so `drives.used_bytes` is
        // already honest by the time we read it here.
        //
        // Ownership lookup uses `role_grants` (canonical per §1) so
        // both the user's default personal AND any secondary
        // personals owned via Owner grants are summed. Secondaries
        // aren't user-creatable today, but a backfill or admin path
        // can produce them — covering that surface from day one.
        let result = sqlx::query(
            r#"
            UPDATE auth.users u
               SET storage_used_bytes = COALESCE(t.total, 0)
              FROM auth.users u2
              LEFT JOIN (
                    SELECT g.subject_id      AS user_id,
                           SUM(d.used_bytes)::bigint AS total
                      FROM storage.drives      d
                      JOIN storage.role_grants g
                        ON g.resource_type = 'drive'
                       AND g.resource_id   = d.id
                       AND g.role          = 'owner'
                       AND g.subject_type  = 'user'
                     WHERE d.kind = 'personal'
                     GROUP BY g.subject_id
                   ) t ON t.user_id = u2.id
             WHERE u.id = u2.id
               AND NOT u2.is_external
               AND u.storage_used_bytes IS DISTINCT FROM COALESCE(t.total, 0)
            "#,
        )
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| {
            error!("Storage-usage reconciliation sweep failed: {}", e);
            DomainError::internal_error("StorageUsage", format!("reconciliation sweep: {e}"))
        })?;

        let corrected = result.rows_affected();
        info!(
            "Storage-usage reconciliation corrected {} user(s)",
            corrected
        );
        Ok(corrected)
    }

    async fn check_storage_quota(
        &self,
        user_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        // Narrow read — the full user row carries the up-to-512 KiB avatar
        // `image` column, paid on every upload quota check otherwise. The
        // tenant quota rides on the same row (M2 phase B): every door that
        // gates on the user envelope alone (WebDAV PUT, MOVE/COPY into a
        // personal drive) gets it without another round trip.
        type Row = (i64, i64, Option<Uuid>, Option<i64>, Option<i64>);
        let row: Option<Row> = sqlx::query_as(concat!(
            "SELECT u.storage_used_bytes, u.storage_quota_bytes, ",
            tenant_cap_sql!(cols),
            " FROM auth.users u",
            tenant_cap_sql!(joins "u"),
            "WHERE u.id = $1"
        ))
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| {
            DomainError::internal_error("StorageUsage", format!("user quota lookup: {e}"))
        })?;
        let Some((used, quota, tid, tcur, tquota)) = row else {
            return Err(DomainError::not_found("User", user_id.to_string()));
        };
        self.eval_caps(
            Caps {
                user: Some((user_id, used, quota)),
                ..Default::default()
            },
            additional_bytes,
        )
        .await?;
        Self::eval_tenant_cap(
            (tid, tcur, tquota),
            additional_bytes,
            Some(user_id),
            user_id,
        )
    }

    async fn get_user_storage_info(&self, user_id: Uuid) -> Result<(i64, i64), DomainError> {
        // Narrow 2-column read (avatar-free) — runs on every folder PROPFIND
        // that reports quota. See benches/QUOTA-PATH.md.
        Ok(self.user_repository.get_storage_usage(user_id).await?)
    }

    async fn add_drive_storage_usage_delta(
        &self,
        drive_id: Uuid,
        delta: i64,
    ) -> Result<(), DomainError> {
        StorageUsageService::add_drive_storage_usage_delta(self, drive_id, delta).await
    }

    /// Reconcile every drive's cached `used_bytes` in ONE set-based UPDATE.
    ///
    /// Same shape as the per-user sweep above: `LEFT JOIN` over the
    /// `storage.files` aggregate keyed on `drive_id`, `IS DISTINCT
    /// FROM` guard to skip no-op rewrites so idle drives don't churn
    /// dead tuples. Runs from the same reconciliation ticker as the
    /// user sweep; failure is logged but doesn't stop the next tick.
    ///
    /// What a drive stores is `storage.drive_stored_bytes`: its files plus
    /// their versions (`docs/architecture/file-versions.md`). The same view
    /// feeds `drives_consistency`, so the two cannot disagree.
    ///
    /// Trashed files ARE included in the sum — matching the hot-path
    /// delta which never decrements on `move_to_trash`. Trash weight
    /// stays billed to the drive/user until permanent deletion (that's
    /// when the delta subtracts). Excluding trash here would make
    /// `used_bytes` oscillate between sweep runs and delta writes.
    async fn update_all_drives_storage_usage(&self) -> Result<u64, DomainError> {
        debug!("Starting drive storage-usage reconciliation sweep");
        let result = sqlx::query(
            r#"
            UPDATE storage.drives d
               SET used_bytes = COALESCE(t.total, 0)
              FROM storage.drives d2
              LEFT JOIN storage.drive_stored_bytes t ON t.drive_id = d2.id
             WHERE d.id = d2.id
               AND d.used_bytes IS DISTINCT FROM COALESCE(t.total, 0)
            "#,
        )
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| {
            error!("Drive storage-usage reconciliation sweep failed: {}", e);
            DomainError::internal_error("StorageUsage", format!("drive reconciliation sweep: {e}"))
        })?;

        let corrected = result.rows_affected();
        info!(
            "Drive storage-usage reconciliation corrected {} drive(s)",
            corrected
        );
        // Unconditional invalidation — do NOT gate on
        // `rows_affected() > 0`. When a fire-and-forget delta has
        // already made SQL correct BEFORE the sweep runs, the sweep
        // touches zero rows but the cache may still hold the
        // pre-delta value from an earlier `GET /api/drives`. Gating
        // means the cache stays stale in exactly the case
        // `trigger-sweep` is called to fix. The invalidation cost is
        // small (moka `invalidate_all` on both caches); the
        // correctness guarantee matters. Regression avoidance:
        // drive_quota.hurl Step 6 exercises this race — 2nd upload's
        // delta lands during the 200 ms delay, sweep sees SQL is
        // already right → zero rows → without unconditional
        // invalidation, cache stays at the previous step's value.
        self.invalidate_drive_lookup_caches();
        Ok(corrected)
    }

    async fn check_drive_quota(
        &self,
        drive_id: Uuid,
        additional_bytes: u64,
    ) -> Result<(), DomainError> {
        StorageUsageService::check_drive_quota(self, drive_id, additional_bytes).await
    }
}

// Make StorageUsageService cloneable to support spawning concurrent tasks
impl Clone for StorageUsageService {
    fn clone(&self) -> Self {
        Self {
            pool: Arc::clone(&self.pool),
            user_repository: Arc::clone(&self.user_repository),
            drive_repo: self.drive_repo.clone(),
        }
    }
}

/// Format bytes into human-readable units for error messages.
fn format_bytes(bytes: i64) -> String {
    const KB: i64 = 1024;
    const MB: i64 = KB * 1024;
    const GB: i64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(feature = "integration_tests")]
// See the other `integration_tests` modules: with the feature on, the lib
// is also built as a plain dependency of `tests/`, where these helpers
// look unused.
#[allow(dead_code, unused_imports)]
mod version_room_integration_tests {
    //! The SQL behind the drive and user gates' verdict
    //! (`storage.file_versions_room`, see [`StorageUsageService::eval_caps`])
    //! and the pruning after a write (`storage.file_versions_settle` with
    //! no new bytes, [`StorageUsageService::settle_after_write`]), against
    //! a real database.
    //!
    //! Regression: phase A promised that a save is never refused because
    //! of version history alone, but kept that promise only after a save
    //! (the settle). The drive and user gates still compared counters
    //! that include history, so a write that fit beside the current
    //! content was refused (507) while old versions filled the quota.
    //! These pin the SQL half of the fix: the verdict counts current
    //! content and deletes nothing; once the write has landed, the OLDEST
    //! versions give way, just enough, never a file. The wire half, one
    //! write door each, is `tests/api/file_versions_quota_gates.hurl`.
    //!
    //! Everything runs in ONE transaction, for a tenant created inside it,
    //! and is rolled back: no fixture outlives the test. The one test that
    //! calls the service itself commits its rows and removes them again.
    use super::*;
    use crate::integration_test_support::test_db_url;
    use sqlx::{Connection, PgConnection, Postgres, Transaction};

    type Tx<'a> = Transaction<'a, Postgres>;

    async fn tenant(tx: &mut Tx<'_>) {
        let tenant = Uuid::new_v4();
        sqlx::query("INSERT INTO auth.tenants (id, slug, display_name) VALUES ($1, $2, $2)")
            .bind(tenant)
            .bind(format!("vr-{}", &tenant.to_string()[..8]))
            .execute(&mut **tx)
            .await
            .unwrap();
        // Every row below defaults to this tenant, as in a request.
        sqlx::query("SELECT set_config('oxicloud.tenant_id', $1, true)")
            .bind(tenant.to_string())
            .execute(&mut **tx)
            .await
            .unwrap();
    }

    async fn user(tx: &mut Tx<'_>, name: &str, quota: i64) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO auth.users (username, email, password_hash, role,
                                     storage_quota_bytes, storage_used_bytes, active, is_external)
             VALUES ($1, $1 || '@example.test', NULL, 'user'::auth.userrole,
                     $2, 0, TRUE, FALSE)
             RETURNING id",
        )
        .bind(name)
        .bind(quota)
        .fetch_one(&mut **tx)
        .await
        .unwrap()
    }

    /// A drive owned by `owner` (one owner grant), with its root folder
    /// and one 100-byte file charged to it, and to the owner's envelope
    /// when the drive is personal. Returns `(drive, file, blob hash)`.
    async fn drive(
        tx: &mut Tx<'_>,
        kind: &str,
        owner: Uuid,
        quota: Option<i64>,
    ) -> (Uuid, Uuid, String) {
        let drive: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.drives (kind, quota_bytes, used_bytes) VALUES ($1, $2, 100)
             RETURNING id",
        )
        .bind(kind)
        .bind(quota)
        .fetch_one(&mut **tx)
        .await
        .unwrap();
        let root: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.folders (name, drive_id, created_by) VALUES ('vr', $1, $2)
             RETURNING id",
        )
        .bind(drive)
        .bind(owner)
        .fetch_one(&mut **tx)
        .await
        .unwrap();
        sqlx::query("UPDATE storage.drives SET root_folder_id = $2 WHERE id = $1")
            .bind(drive)
            .bind(root)
            .execute(&mut **tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO storage.role_grants
                 (subject_type, subject_id, resource_type, resource_id, role, granted_by)
             VALUES ('user', $1, 'drive', $2, 'owner', $1)",
        )
        .bind(owner)
        .bind(drive)
        .execute(&mut **tx)
        .await
        .unwrap();
        // One blob per drive, with references to spare for its versions.
        let hash = blake3::hash(drive.as_bytes()).to_hex().to_string();
        sqlx::query("INSERT INTO storage.blobs (hash, size, ref_count) VALUES ($1, 100, 10)")
            .bind(&hash)
            .execute(&mut **tx)
            .await
            .unwrap();
        let file: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.files (name, folder_id, blob_hash, size, drive_id)
             VALUES ('f.txt', $1, $2, 100, $3) RETURNING id",
        )
        .bind(root)
        .bind(&hash)
        .bind(drive)
        .fetch_one(&mut **tx)
        .await
        .unwrap();
        if kind == "personal" {
            charge_user(tx, owner, 100).await;
        }
        (drive, file, hash)
    }

    /// A version of `file`, superseded `hours_ago`, charged the way a save
    /// charges it: through the settle.
    async fn version(
        tx: &mut Tx<'_>,
        drive: Uuid,
        file: Uuid,
        hash: &str,
        size: i64,
        hours_ago: i32,
    ) {
        sqlx::query(
            "INSERT INTO storage.file_versions
                 (file_id, blob_hash, size, mime_type, content_modified_at, superseded_at)
             VALUES ($1, $2, $3, 'text/plain', now(), now() - make_interval(hours => $4))",
        )
        .bind(file)
        .bind(hash)
        .bind(size)
        .bind(hours_ago)
        .execute(&mut **tx)
        .await
        .unwrap();
        assert_eq!(settle(tx, drive, size).await, 0, "no cap is exceeded yet");
    }

    /// A write of `bytes` landing in `drive`, as the usage deltas apply
    /// it: the drive's counter, and its owner's when it is theirs.
    async fn land(tx: &mut Tx<'_>, drive: Uuid, owner: Option<Uuid>, bytes: i64) {
        sqlx::query("UPDATE storage.drives SET used_bytes = used_bytes + $2 WHERE id = $1")
            .bind(drive)
            .bind(bytes)
            .execute(&mut **tx)
            .await
            .unwrap();
        if let Some(owner) = owner {
            charge_user(tx, owner, bytes).await;
        }
    }

    async fn charge_user(tx: &mut Tx<'_>, user: Uuid, bytes: i64) {
        sqlx::query(
            "UPDATE auth.users SET storage_used_bytes = storage_used_bytes + $2 WHERE id = $1",
        )
        .bind(user)
        .bind(bytes)
        .execute(&mut **tx)
        .await
        .unwrap();
    }

    async fn settle(tx: &mut Tx<'_>, drive: Uuid, delta: i64) -> i64 {
        sqlx::query_scalar("SELECT storage.file_versions_settle($1, $2)")
            .bind(drive)
            .bind(delta)
            .fetch_one(&mut **tx)
            .await
            .unwrap()
    }

    async fn room(tx: &mut Tx<'_>, drive: Option<Uuid>, user: Option<Uuid>, bytes: i64) -> bool {
        sqlx::query_scalar("SELECT storage.file_versions_room($1, $2, $3)")
            .bind(drive)
            .bind(user)
            .bind(bytes)
            .fetch_one(&mut **tx)
            .await
            .unwrap()
    }

    async fn drive_used(tx: &mut Tx<'_>, drive: Uuid) -> i64 {
        sqlx::query_scalar("SELECT used_bytes FROM storage.drives WHERE id = $1")
            .bind(drive)
            .fetch_one(&mut **tx)
            .await
            .unwrap()
    }

    async fn user_used(tx: &mut Tx<'_>, user: Uuid) -> i64 {
        sqlx::query_scalar("SELECT storage_used_bytes FROM auth.users WHERE id = $1")
            .bind(user)
            .fetch_one(&mut **tx)
            .await
            .unwrap()
    }

    /// Sizes of the versions left in `drive`, oldest first.
    async fn history(tx: &mut Tx<'_>, drive: Uuid) -> Vec<i64> {
        sqlx::query_scalar(
            "SELECT v.size FROM storage.file_versions v
               JOIN storage.files f ON f.id = v.file_id
              WHERE f.drive_id = $1
              ORDER BY v.superseded_at",
        )
        .bind(drive)
        .fetch_all(&mut **tx)
        .await
        .unwrap()
    }

    async fn files_bytes(tx: &mut Tx<'_>, drive: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(size), 0)::bigint FROM storage.files WHERE drive_id = $1",
        )
        .bind(drive)
        .fetch_one(&mut **tx)
        .await
        .unwrap()
    }

    /// The drive cap (shared drives: a personal drive has no cap of its
    /// own, its owner's envelope is the cap).
    #[tokio::test]
    async fn the_drive_cap_counts_current_content_and_history_gives_way_after_the_write() {
        let mut conn = PgConnection::connect(&test_db_url())
            .await
            .expect("connect to integration-test PostgreSQL");
        let mut tx = conn.begin().await.unwrap();
        tenant(&mut tx).await;
        let owner = user(&mut tx, "vr-drive-owner", 0).await;
        let (drive, file, hash) = drive(&mut tx, "shared", owner, Some(300)).await;
        for (size, hours_ago) in [(50, 3), (60, 2), (70, 1)] {
            version(&mut tx, drive, file, &hash, size, hours_ago).await;
        }
        assert_eq!(drive_used(&mut tx, drive).await, 280);

        // 280 + 100 > 300, but 100 bytes of current content + 100 fit:
        // admitted, and the verdict deletes nothing.
        assert!(room(&mut tx, Some(drive), Some(owner), 100).await);
        assert_eq!(history(&mut tx, drive).await, vec![50, 60, 70]);
        // 100 + 201 > 300 even with no history at all: refused.
        assert!(!room(&mut tx, Some(drive), None, 201).await);
        assert_eq!(history(&mut tx, drive).await, vec![50, 60, 70]);

        // The write lands (380, 80 over): the two OLDEST versions give way
        // (50 + 60 ≥ 80), the newest stays, the file is untouched.
        land(&mut tx, drive, None, 100).await;
        assert_eq!(settle(&mut tx, drive, 0).await, 110);
        assert_eq!(history(&mut tx, drive).await, vec![70]);
        assert_eq!(drive_used(&mut tx, drive).await, 270);
        assert_eq!(files_bytes(&mut tx, drive).await, 100);
        // A shared drive is in no one's envelope.
        assert_eq!(user_used(&mut tx, owner).await, 0);
        // Within the cap again: nothing more goes.
        assert_eq!(settle(&mut tx, drive, 0).await, 0);

        // An unlimited drive always has room.
        sqlx::query("UPDATE storage.drives SET quota_bytes = NULL WHERE id = $1")
            .bind(drive)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(room(&mut tx, Some(drive), None, 1 << 40).await);

        tx.rollback().await.unwrap();
    }

    /// The user envelope spans every personal drive the user owns; their
    /// shared drives are not in it.
    #[tokio::test]
    async fn the_envelope_counts_current_content_across_the_users_personal_drives() {
        let mut conn = PgConnection::connect(&test_db_url())
            .await
            .expect("connect to integration-test PostgreSQL");
        let mut tx = conn.begin().await.unwrap();
        tenant(&mut tx).await;
        let u = user(&mut tx, "vr-envelope", 400).await;
        // Their own drive, and one handed over to them (owner departure).
        let (home, home_file, home_hash) = drive(&mut tx, "personal", u, None).await;
        let (extra, extra_file, extra_hash) = drive(&mut tx, "personal", u, None).await;
        // A shared drive they own, holding the oldest version of all.
        let (shared, shared_file, shared_hash) = drive(&mut tx, "shared", u, None).await;
        version(&mut tx, shared, shared_file, &shared_hash, 10, 4).await;
        version(&mut tx, home, home_file, &home_hash, 40, 3).await;
        version(&mut tx, extra, extra_file, &extra_hash, 50, 2).await;
        version(&mut tx, home, home_file, &home_hash, 60, 1).await;
        // Files 200 + personal history 150.
        assert_eq!(user_used(&mut tx, u).await, 350);

        // Current content 200: 200 bytes more fit, 201 do not. The shared
        // drive's 10 bytes of history are not the envelope's to give: were
        // they counted, 201 would fit.
        assert!(room(&mut tx, Some(home), Some(u), 200).await);
        assert!(!room(&mut tx, Some(home), Some(u), 201).await);
        // The user-only gate (no drive named) reads the same.
        assert!(room(&mut tx, None, Some(u), 200).await);
        assert!(!room(&mut tx, None, Some(u), 201).await);
        assert_eq!(user_used(&mut tx, u).await, 350);

        // A 100-byte write lands in home (450, 50 over): oldest first
        // across BOTH personal drives (40 in home, then 50 in extra); the
        // shared drive's older version is outside the envelope and stays.
        land(&mut tx, home, Some(u), 100).await;
        assert_eq!(settle(&mut tx, home, 0).await, 90);
        assert_eq!(history(&mut tx, home).await, vec![60]);
        assert_eq!(history(&mut tx, extra).await, Vec::<i64>::new());
        assert_eq!(history(&mut tx, shared).await, vec![10]);
        assert_eq!(drive_used(&mut tx, home).await, 260);
        assert_eq!(drive_used(&mut tx, extra).await, 100);
        assert_eq!(user_used(&mut tx, u).await, 360);
        assert_eq!(
            files_bytes(&mut tx, home).await + files_bytes(&mut tx, extra).await,
            200
        );

        // Unlimited (quota 0): always room.
        sqlx::query("UPDATE auth.users SET storage_quota_bytes = 0 WHERE id = $1")
            .bind(u)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(room(&mut tx, None, Some(u), 1 << 40).await);

        tx.rollback().await.unwrap();
    }

    /// The drives those test accounts own.
    const THEIR_DRIVES: &str = "SELECT g.resource_id FROM storage.role_grants g
                                  JOIN auth.users u ON u.id = g.subject_id
                                 WHERE g.resource_type = 'drive' AND u.username = ANY($1)";

    /// For a test of the service itself, which reads over its own
    /// connections and so needs committed rows: a transaction in the
    /// default tenant that has removed whatever these accounts left
    /// behind. Seed in it, commit, and call it again to clean up (a run
    /// that failed is cleaned up by the next one).
    async fn without<'a>(pool: &'a PgPool, names: &[&str]) -> Tx<'a> {
        let names: Vec<String> = names.iter().map(|n| (*n).to_string()).collect();
        let mut tx = pool.begin().await.unwrap();
        let blobs: Vec<String> = sqlx::query_scalar(&format!(
            "DELETE FROM storage.files WHERE drive_id IN ({THEIR_DRIVES}) RETURNING blob_hash"
        ))
        .bind(&names)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        sqlx::query("DELETE FROM storage.blobs WHERE hash = ANY($1)")
            .bind(&blobs)
            .execute(&mut *tx)
            .await
            .unwrap();
        for sql in [
            format!("UPDATE storage.drives SET root_folder_id = NULL WHERE id IN ({THEIR_DRIVES})"),
            format!("DELETE FROM storage.folders WHERE drive_id IN ({THEIR_DRIVES})"),
            format!("DELETE FROM storage.drives WHERE id IN ({THEIR_DRIVES})"),
            "DELETE FROM storage.role_grants WHERE subject_id IN (
                 SELECT id FROM auth.users WHERE username = ANY($1))"
                .to_string(),
            "DELETE FROM auth.users WHERE username = ANY($1)".to_string(),
        ] {
            sqlx::query(&sql)
                .bind(&names)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        tx
    }

    /// A write into somebody else's personal drive is charged to that
    /// drive's owner, and the gate asked only whether it fitted the
    /// writer's own limit. A writer without one (every external person, a
    /// partner's included) took the owner past theirs by any amount: the
    /// owner's own upload of that file would have been refused, and here
    /// it was taken, and the pruning after it deleted every old version
    /// the owner had without the file ever fitting. The gate now asks for
    /// the owner's envelope too. History still gives way, as it does for
    /// the owner's own writes, but only for a write that then fits.
    #[tokio::test]
    async fn a_write_into_somebody_elses_drive_must_fit_its_owners_envelope() {
        let pool = Arc::new(PgPool::connect(&test_db_url()).await.expect("connect"));
        const NAMES: [&str; 2] = ["vr-gate-owner", "vr-gate-writer"];
        let mut tx = without(&pool, &NAMES).await;
        let owner = user(&mut tx, NAMES[0], 1000).await;
        // No limit of their own, like a partner's person.
        let writer = user(&mut tx, NAMES[1], 0).await;
        let (home, file, hash) = drive(&mut tx, "personal", owner, None).await;
        let (shared, _, _) = drive(&mut tx, "shared", owner, None).await;
        // 100 bytes of files and 300 of history: 400 of the owner's 1000.
        for (size, hours_ago) in [(100, 3), (200, 2)] {
            version(&mut tx, home, file, &hash, size, hours_ago).await;
        }
        let folder: Uuid =
            sqlx::query_scalar("SELECT root_folder_id FROM storage.drives WHERE id = $1")
                .bind(home)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        tx.commit().await.unwrap();

        let usage =
            StorageUsageService::new(pool.clone(), Arc::new(UserPgRepository::new(pool.clone())));
        // Every gate that knows the drive: by its id (WebDAV, Nextcloud,
        // the partner door) and by the folder (the REST doors).
        let gates = |who: Uuid, bytes: u64| {
            let usage = &usage;
            async move {
                [
                    usage.check_upload_quotas(who, home, bytes).await,
                    usage
                        .check_upload_quotas_by_folder(who, folder, bytes)
                        .await,
                    usage
                        .check_upload_quotas_into(who, Some(folder), bytes)
                        .await,
                ]
            }
        };
        let mut verdicts = Vec::new();
        for (who, bytes) in [
            (writer, 600),
            (writer, 900),
            (writer, 901),
            (owner, 900),
            (owner, 901),
        ] {
            verdicts.push((bytes, gates(who, bytes).await));
        }
        let into_shared = usage.check_upload_quotas(writer, shared, 1 << 40).await;
        let kept: i64 =
            sqlx::query_scalar("SELECT count(*) FROM storage.file_versions WHERE file_id = $1")
                .bind(file)
                .fetch_one(pool.as_ref())
                .await
                .unwrap();
        without(&pool, &NAMES).await.commit().await.unwrap();

        for (bytes, answers) in &verdicts {
            for answer in answers {
                // 100 bytes of current content: 900 fit beside it, 901 do
                // not, whoever asks.
                assert_eq!(answer.is_ok(), *bytes <= 900, "{bytes}: {answer:?}");
            }
        }
        for refusal in &verdicts[2].1 {
            let refusal = refusal.as_ref().unwrap_err();
            assert_eq!(
                refusal.kind,
                crate::common::errors::ErrorKind::QuotaExceeded
            );
            assert!(
                !refusal.message.contains(|c: char| c.is_ascii_digit()),
                "the owner's figures are not the writer's to read: {}",
                refusal.message
            );
        }
        assert!(
            into_shared.is_ok(),
            "a shared drive is in no one's envelope: {into_shared:?}"
        );
        assert_eq!(kept, 2, "and a gate deletes nothing");
    }

    /// An upload by anyone but the owner moved the wrong figure: the
    /// writer was charged, so a colleague carried the bytes they put into
    /// somebody else's drive, and for a partner's person (an external
    /// account) the database refused the row and the owner's used space
    /// missed the file until the next sweep. Seen with a real OpenCloud
    /// writing through a share; older than partner sharing. The bytes are
    /// charged where the sweep will look for them: to the drive's owner,
    /// whoever wrote, and to nobody for a shared drive.
    #[tokio::test]
    async fn an_upload_is_charged_to_the_drives_owner_not_to_the_uploader() {
        let mut conn = PgConnection::connect(&test_db_url())
            .await
            .expect("connect to integration-test PostgreSQL");
        let mut tx = conn.begin().await.unwrap();
        tenant(&mut tx).await;
        let owner = user(&mut tx, "vr-charged-owner", 1000).await;
        // A colleague with an editor grant on the owner's folder, and a
        // drive of their own. The statement is not told who wrote; what
        // is asserted is that it does not find them.
        let uploader = user(&mut tx, "vr-uploader", 1000).await;
        let (home, _, _) = drive(&mut tx, "personal", owner, None).await;
        let (own, _, _) = drive(&mut tx, "personal", uploader, None).await;
        let (shared, _, _) = drive(&mut tx, "shared", owner, None).await;

        async fn root_of(tx: &mut Tx<'_>, drive: Uuid) -> Uuid {
            sqlx::query_scalar("SELECT root_folder_id FROM storage.drives WHERE id = $1")
                .bind(drive)
                .fetch_one(&mut **tx)
                .await
                .unwrap()
        }
        async fn charge(tx: &mut Tx<'_>, folder: Uuid, bytes: i64) -> Option<Option<Uuid>> {
            sqlx::query_scalar(CHARGE_DRIVE_OWNER_SQL)
                .bind(bytes)
                .bind(folder)
                .fetch_optional(&mut **tx)
                .await
                .unwrap()
        }
        let (home_root, shared_root) =
            (root_of(&mut tx, home).await, root_of(&mut tx, shared).await);
        sqlx::query(
            "INSERT INTO storage.role_grants
                 (subject_type, subject_id, resource_type, resource_id, role, granted_by)
             VALUES ('user', $1, 'folder', $2, 'editor', $3)",
        )
        .bind(uploader)
        .bind(home_root)
        .bind(owner)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(user_used(&mut tx, owner).await, 100);
        assert_eq!(user_used(&mut tx, uploader).await, 100);

        // 49 bytes land in the owner's drive.
        assert_eq!(charge(&mut tx, home_root, 49).await, Some(None));
        land(&mut tx, home, None, 49).await;
        assert_eq!(user_used(&mut tx, owner).await, 149, "the owner's figure");
        assert_eq!(user_used(&mut tx, uploader).await, 100, "nobody else's");
        // The sweep writes the sum of a user's personal drives: it finds
        // nothing to correct here.
        assert_eq!(drive_used(&mut tx, home).await, 149);
        assert_eq!(drive_used(&mut tx, own).await, 100);

        // A shared drive is in no one's envelope, the owner's included.
        assert_eq!(charge(&mut tx, shared_root, 49).await, None);
        assert_eq!(user_used(&mut tx, owner).await, 149);

        // Over the OWNER's envelope the answer names the drive, so that
        // its old versions give way; a file that shrank never does, and
        // the figure stops at zero.
        assert_eq!(charge(&mut tx, home_root, 900).await, Some(Some(home)));
        assert_eq!(charge(&mut tx, home_root, -5000).await, Some(None));
        assert_eq!(user_used(&mut tx, owner).await, 0);
        assert_eq!(user_used(&mut tx, uploader).await, 100);

        tx.rollback().await.unwrap();
    }
}
