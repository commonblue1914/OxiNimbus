//! PostgreSQL store for organizational units and delegated administration
//! (M4): `auth.org_units`, `auth.org_unit_users`, `auth.org_unit_groups`
//! and `auth.org_unit_admins`.
//!
//! Every table is under row-level security, so each statement sees only
//! the request's tenant. The tree is held as parent pointers and walked
//! with recursive queries bounded by depth: a walk up is a handful of rows
//! ([`MAX_UNIT_DEPTH`]), a walk down covers only the subtree asked for.
//! Structural changes (create, move, delete) take a per-tenant advisory
//! lock for their transaction, so two concurrent moves cannot each pass
//! the cycle check and build a loop together. Design:
//! `docs/architecture/delegated-administration.md`.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::application::ports::org_unit_ports::{
    MAX_UNIT_DEPTH, MoveRefusal, OrgUnitRepository, StoredOrgUnit, UnitAdminRow, UnitPatch,
    UnitUserRow, UserPlacement, UserScope,
};
use crate::common::errors::{DomainError, ErrorKind};
use crate::infrastructure::repositories::pg::{like_escape, pg_error};

fn map_err(what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend("OrgUnit", format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("org units {what}: {e}"))
}

fn sql_state(e: &sqlx::Error) -> Option<String> {
    match e {
        sqlx::Error::Database(db) => db.code().map(|c| c.to_string()),
        _ => None,
    }
}

/// Bound on every recursive walk, well above [`MAX_UNIT_DEPTH`]: a tree
/// that somehow got deeper (a hand edit) still terminates.
const WALK_LIMIT: i32 = 64;

const UNIT_COLUMNS: &str = "
    u.id, u.parent_id, u.name, u.description,
    u.default_quota_bytes, u.max_quota_bytes, u.created_at, u.updated_at,
    (SELECT count(*) FROM auth.org_unit_users x WHERE x.org_unit_id = u.id)  AS user_count,
    (SELECT count(*) FROM auth.org_unit_groups x WHERE x.org_unit_id = u.id) AS group_count,
    (SELECT count(*) FROM auth.org_unit_admins x WHERE x.org_unit_id = u.id) AS admin_count,
    (SELECT count(*) FROM auth.org_units x WHERE x.parent_id = u.id)         AS child_count";

#[derive(sqlx::FromRow)]
struct UnitRow {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    description: Option<String>,
    default_quota_bytes: Option<i64>,
    max_quota_bytes: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    user_count: i64,
    group_count: i64,
    admin_count: i64,
    child_count: i64,
}

impl From<UnitRow> for StoredOrgUnit {
    fn from(r: UnitRow) -> Self {
        StoredOrgUnit {
            id: r.id,
            parent_id: r.parent_id,
            name: r.name,
            description: r.description,
            default_quota_bytes: r.default_quota_bytes,
            max_quota_bytes: r.max_quota_bytes,
            created_at: r.created_at,
            updated_at: r.updated_at,
            user_count: r.user_count,
            group_count: r.group_count,
            admin_count: r.admin_count,
            child_count: r.child_count,
        }
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    username: Option<String>,
    email: String,
    given_name: Option<String>,
    family_name: Option<String>,
    role: String,
    active: bool,
    is_external: bool,
    sso_pending: bool,
    storage_quota_bytes: i64,
    storage_used_bytes: i64,
    created_at: DateTime<Utc>,
    last_login_at: Option<DateTime<Utc>>,
    org_unit_id: Option<Uuid>,
    administers: Vec<Uuid>,
    awaiting_confirmation: bool,
}

impl From<UserRow> for UnitUserRow {
    fn from(r: UserRow) -> Self {
        UnitUserRow {
            id: r.id,
            username: r.username,
            email: r.email,
            given_name: r.given_name,
            family_name: r.family_name,
            role: r.role,
            active: r.active,
            is_external: r.is_external,
            sso_pending: r.sso_pending,
            storage_quota_bytes: r.storage_quota_bytes,
            storage_used_bytes: r.storage_used_bytes,
            created_at: r.created_at,
            last_login_at: r.last_login_at,
            org_unit_id: r.org_unit_id,
            administers: r.administers,
            awaiting_confirmation: r.awaiting_confirmation,
        }
    }
}

const USER_COLUMNS: &str = "
    u.id, u.username, u.email, u.given_name, u.family_name,
    u.role::text AS role, u.active, u.is_external, u.sso_pending,
    u.storage_quota_bytes, u.storage_used_bytes, u.created_at, u.last_login_at,
    ou.org_unit_id,
    ARRAY(SELECT a.org_unit_id FROM auth.org_unit_admins a
           WHERE a.user_id = u.id ORDER BY a.org_unit_id) AS administers,
    EXISTS(SELECT 1 FROM auth.org_unit_unconfirmed_users w
            WHERE w.user_id = u.id) AS awaiting_confirmation";

pub struct OrgUnitPgRepository {
    pool: Arc<PgPool>,
}

impl OrgUnitPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    /// Serialise structural changes within the tenant for the rest of the
    /// transaction. The key names the tenant, so tenants never wait on
    /// each other.
    async fn lock_tree(tx: &mut Transaction<'_, Postgres>) -> Result<(), DomainError> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(
                 hashtextextended('oxicloud.org_units:' || COALESCE(auth.current_tenant_id()::text, ''), 0))",
        )
        .execute(&mut **tx)
        .await
        .map_err(|e| map_err("lock", e))?;
        Ok(())
    }

    /// `id`'s path to the top (self first), inside a transaction.
    async fn path_in(
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<Vec<Uuid>, DomainError> {
        let row: Option<(Vec<Uuid>,)> = sqlx::query_as(
            "WITH RECURSIVE walk(id, parent_id, depth) AS (
                 SELECT id, parent_id, 0 FROM auth.org_units WHERE id = $1
                 UNION ALL
                 SELECT p.id, p.parent_id, w.depth + 1
                   FROM walk w JOIN auth.org_units p ON p.id = w.parent_id
                  WHERE w.depth < $2
             )
             SELECT array_agg(id ORDER BY depth) FROM walk HAVING count(*) > 0",
        )
        .bind(id)
        .bind(WALK_LIMIT)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| map_err("path", e))?;
        Ok(row.map(|(p,)| p).unwrap_or_default())
    }
}

#[async_trait]
impl OrgUnitRepository for OrgUnitPgRepository {
    async fn list_units(&self) -> Result<Vec<StoredOrgUnit>, DomainError> {
        let rows: Vec<UnitRow> = sqlx::query_as(&format!(
            "SELECT {UNIT_COLUMNS} FROM auth.org_units u ORDER BY lower(u.name), u.id"
        ))
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("list", e))?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn list_subtrees(&self, roots: &[Uuid]) -> Result<Vec<StoredOrgUnit>, DomainError> {
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<UnitRow> = sqlx::query_as(&format!(
            "WITH RECURSIVE sub(id, depth) AS (
                 SELECT id, 0 FROM auth.org_units WHERE id = ANY($1)
                 UNION ALL
                 SELECT c.id, s.depth + 1
                   FROM sub s JOIN auth.org_units c ON c.parent_id = s.id
                  WHERE s.depth < $2
             )
             SELECT {UNIT_COLUMNS} FROM auth.org_units u
              WHERE u.id IN (SELECT id FROM sub)
              ORDER BY lower(u.name), u.id"
        ))
        .bind(roots)
        .bind(WALK_LIMIT)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("list subtrees", e))?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get_unit(&self, id: Uuid) -> Result<Option<StoredOrgUnit>, DomainError> {
        let row: Option<UnitRow> = sqlx::query_as(&format!(
            "SELECT {UNIT_COLUMNS} FROM auth.org_units u WHERE u.id = $1"
        ))
        .bind(id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("get", e))?;
        Ok(row.map(Into::into))
    }

    async fn paths(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, Vec<Uuid>)> = sqlx::query_as(
            "WITH RECURSIVE walk(start_id, id, parent_id, depth) AS (
                 SELECT id, id, parent_id, 0 FROM auth.org_units WHERE id = ANY($1)
                 UNION ALL
                 SELECT w.start_id, p.id, p.parent_id, w.depth + 1
                   FROM walk w JOIN auth.org_units p ON p.id = w.parent_id
                  WHERE w.depth < $2
             )
             SELECT start_id, array_agg(id ORDER BY depth) FROM walk GROUP BY start_id",
        )
        .bind(ids)
        .bind(WALK_LIMIT)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("paths", e))?;
        Ok(rows.into_iter().collect())
    }

    async fn path_units(&self, id: Uuid) -> Result<Vec<StoredOrgUnit>, DomainError> {
        let rows: Vec<UnitRow> = sqlx::query_as(&format!(
            "WITH RECURSIVE walk(id, parent_id, depth) AS (
                 SELECT id, parent_id, 0 FROM auth.org_units WHERE id = $1
                 UNION ALL
                 SELECT p.id, p.parent_id, w.depth + 1
                   FROM walk w JOIN auth.org_units p ON p.id = w.parent_id
                  WHERE w.depth < $2
             )
             SELECT {UNIT_COLUMNS} FROM walk JOIN auth.org_units u ON u.id = walk.id
              ORDER BY walk.depth"
        ))
        .bind(id)
        .bind(WALK_LIMIT)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("path units", e))?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn create_unit(
        &self,
        parent_id: Option<Uuid>,
        name: &str,
        description: Option<String>,
        created_by: Uuid,
    ) -> Result<StoredOrgUnit, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        Self::lock_tree(&mut tx).await?;
        if let Some(parent) = parent_id {
            let path = Self::path_in(&mut tx, parent).await?;
            if path.is_empty() {
                return Err(DomainError::not_found("OrgUnit", parent.to_string()));
            }
            if path.len() + 1 > MAX_UNIT_DEPTH {
                return Err(DomainError::new(
                    ErrorKind::InvalidInput,
                    "OrgUnit",
                    format!("Units can be nested at most {MAX_UNIT_DEPTH} levels deep."),
                ));
            }
        }
        let inserted: Result<(Uuid,), sqlx::Error> = sqlx::query_as(
            "INSERT INTO auth.org_units (parent_id, name, description, created_by)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(parent_id)
        .bind(name)
        .bind(description)
        .bind(created_by)
        .fetch_one(&mut *tx)
        .await;
        let (id,) = match inserted {
            Ok(row) => row,
            Err(e) if sql_state(&e).as_deref() == Some("23505") => {
                return Err(DomainError::new(
                    ErrorKind::AlreadyExists,
                    "OrgUnit",
                    format!("A unit named \"{name}\" already exists here."),
                ));
            }
            Err(e) => return Err(map_err("insert", e)),
        };
        let row: UnitRow = sqlx::query_as(&format!(
            "SELECT {UNIT_COLUMNS} FROM auth.org_units u WHERE u.id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_err("reread", e))?;
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(row.into())
    }

    async fn update_unit(&self, id: Uuid, patch: &UnitPatch) -> Result<(), DomainError> {
        if patch.is_empty() {
            return Ok(());
        }
        // One statement; each field is written only when the patch names
        // it (the `$n_set` flags), so a NULL from the patch clears and an
        // absent field keeps.
        let result = sqlx::query(
            "UPDATE auth.org_units SET
                 name = COALESCE($2, name),
                 description = CASE WHEN $3 THEN $4 ELSE description END,
                 default_quota_bytes = CASE WHEN $5 THEN $6 ELSE default_quota_bytes END,
                 max_quota_bytes = CASE WHEN $7 THEN $8 ELSE max_quota_bytes END,
                 updated_at = now()
              WHERE id = $1",
        )
        .bind(id)
        .bind(patch.name.as_deref())
        .bind(patch.description.is_some())
        .bind(patch.description.clone().flatten())
        .bind(patch.default_quota_bytes.is_some())
        .bind(patch.default_quota_bytes.flatten())
        .bind(patch.max_quota_bytes.is_some())
        .bind(patch.max_quota_bytes.flatten())
        .execute(self.pool.as_ref())
        .await;
        match result {
            Ok(r) if r.rows_affected() == 0 => {
                Err(DomainError::not_found("OrgUnit", id.to_string()))
            }
            Ok(_) => Ok(()),
            Err(e) if sql_state(&e).as_deref() == Some("23505") => Err(DomainError::new(
                ErrorKind::AlreadyExists,
                "OrgUnit",
                "A unit with this name already exists here.",
            )),
            Err(e) => Err(map_err("update", e)),
        }
    }

    async fn move_unit(
        &self,
        id: Uuid,
        new_parent: Option<Uuid>,
    ) -> Result<Result<Option<Uuid>, MoveRefusal>, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        Self::lock_tree(&mut tx).await?;

        let old_parent: Option<(Option<Uuid>,)> =
            sqlx::query_as("SELECT parent_id FROM auth.org_units WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| map_err("read parent", e))?;
        let Some((old_parent,)) = old_parent else {
            return Err(DomainError::not_found("OrgUnit", id.to_string()));
        };

        let parent_depth = match new_parent {
            None => 0,
            Some(p) => {
                let path = Self::path_in(&mut tx, p).await?;
                if path.is_empty() {
                    return Err(DomainError::not_found("OrgUnit", p.to_string()));
                }
                // The unit itself on the new parent's path: the move would
                // hang the unit below itself.
                if path.contains(&id) {
                    return Ok(Err(MoveRefusal::Cycle));
                }
                path.len()
            }
        };

        // Height of the moving subtree (0 for a leaf).
        let (height,): (i32,) = sqlx::query_as(
            "WITH RECURSIVE sub(id, depth) AS (
                 SELECT id, 0 FROM auth.org_units WHERE id = $1
                 UNION ALL
                 SELECT c.id, s.depth + 1
                   FROM sub s JOIN auth.org_units c ON c.parent_id = s.id
                  WHERE s.depth < $2
             )
             SELECT COALESCE(max(depth), 0) FROM sub",
        )
        .bind(id)
        .bind(WALK_LIMIT)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| map_err("height", e))?;
        if parent_depth + 1 + height as usize > MAX_UNIT_DEPTH {
            return Ok(Err(MoveRefusal::TooDeep));
        }

        let updated = sqlx::query(
            "UPDATE auth.org_units SET parent_id = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(new_parent)
        .execute(&mut *tx)
        .await;
        match updated {
            Ok(_) => {}
            Err(e) if sql_state(&e).as_deref() == Some("23505") => {
                return Ok(Err(MoveRefusal::NameTaken));
            }
            Err(e) => return Err(map_err("move", e)),
        }
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(Ok(old_parent))
    }

    async fn delete_unit(&self, id: Uuid) -> Result<Vec<Uuid>, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        Self::lock_tree(&mut tx).await?;
        let counts: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT
                 (SELECT count(*) FROM auth.org_unit_users WHERE org_unit_id = u.id),
                 (SELECT count(*) FROM auth.org_unit_groups WHERE org_unit_id = u.id),
                 (SELECT count(*) FROM auth.org_units WHERE parent_id = u.id)
               FROM auth.org_units u WHERE u.id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| map_err("count", e))?;
        let Some((users, groups, children)) = counts else {
            return Err(DomainError::not_found("OrgUnit", id.to_string()));
        };
        if users + groups + children > 0 {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "OrgUnit",
                format!(
                    "Only an empty unit can be deleted. This one still holds \
                     {users} people, {groups} groups and {children} units: \
                     move them out first."
                ),
            ));
        }
        let admins: Vec<(Uuid,)> = sqlx::query_as(
            "DELETE FROM auth.org_unit_admins WHERE org_unit_id = $1 RETURNING user_id",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| map_err("delete admins", e))?;
        sqlx::query("DELETE FROM auth.org_units WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("delete", e))?;
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(admins.into_iter().map(|(u,)| u).collect())
    }

    async fn admin_assignments(&self, user_id: Uuid) -> Result<Vec<Uuid>, DomainError> {
        let rows: Vec<(Uuid,)> =
            sqlx::query_as("SELECT org_unit_id FROM auth.org_unit_admins WHERE user_id = $1")
                .bind(user_id)
                .fetch_all(self.pool.as_ref())
                .await
                .map_err(|e| map_err("assignments", e))?;
        Ok(rows.into_iter().map(|(u,)| u).collect())
    }

    async fn list_admins(&self, unit_id: Uuid) -> Result<Vec<UnitAdminRow>, DomainError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            user_id: Uuid,
            username: Option<String>,
            email: String,
            given_name: Option<String>,
            family_name: Option<String>,
            granted_at: DateTime<Utc>,
            granted_by: Option<Uuid>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT a.user_id, u.username, u.email, u.given_name, u.family_name,
                    a.granted_at, a.granted_by
               FROM auth.org_unit_admins a JOIN auth.users u ON u.id = a.user_id
              WHERE a.org_unit_id = $1
              ORDER BY lower(COALESCE(u.username, u.email)), a.user_id",
        )
        .bind(unit_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("list admins", e))?;
        Ok(rows
            .into_iter()
            .map(|r| UnitAdminRow {
                user_id: r.user_id,
                username: r.username,
                email: r.email,
                given_name: r.given_name,
                family_name: r.family_name,
                granted_at: r.granted_at,
                granted_by: r.granted_by,
            })
            .collect())
    }

    async fn add_admin(
        &self,
        unit_id: Uuid,
        user_id: Uuid,
        granted_by: Uuid,
    ) -> Result<bool, DomainError> {
        let r = sqlx::query(
            "INSERT INTO auth.org_unit_admins (org_unit_id, user_id, granted_by)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(unit_id)
        .bind(user_id)
        .bind(granted_by)
        .execute(self.pool.as_ref())
        .await;
        match r {
            Ok(r) => Ok(r.rows_affected() == 1),
            // The unit or the user vanished (or belongs to another tenant,
            // which the composite keys turn into the same error).
            Err(e) if sql_state(&e).as_deref() == Some("23503") => {
                Err(DomainError::not_found("OrgUnit", unit_id.to_string()))
            }
            Err(e) => Err(map_err("add admin", e)),
        }
    }

    async fn remove_admin(&self, unit_id: Uuid, user_id: Uuid) -> Result<bool, DomainError> {
        let r =
            sqlx::query("DELETE FROM auth.org_unit_admins WHERE org_unit_id = $1 AND user_id = $2")
                .bind(unit_id)
                .bind(user_id)
                .execute(self.pool.as_ref())
                .await
                .map_err(|e| map_err("remove admin", e))?;
        Ok(r.rows_affected() == 1)
    }

    async fn placement(&self, user_id: Uuid) -> Result<Option<UserPlacement>, DomainError> {
        let row: Option<(String, bool, bool, Option<Uuid>, Vec<Uuid>, bool)> = sqlx::query_as(
            "SELECT u.role::text, u.is_external, u.active, ou.org_unit_id,
                    ARRAY(SELECT a.org_unit_id FROM auth.org_unit_admins a WHERE a.user_id = u.id),
                    EXISTS(SELECT 1 FROM auth.org_unit_unconfirmed_users w WHERE w.user_id = u.id)
               FROM auth.users u
               LEFT JOIN auth.org_unit_users ou ON ou.user_id = u.id
              WHERE u.id = $1",
        )
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("placement", e))?;
        let Some((role, is_external, active, unit, admin_units, awaiting_confirmation)) = row
        else {
            return Ok(None);
        };
        let mut wanted: Vec<Uuid> = admin_units.clone();
        if let Some(u) = unit {
            wanted.push(u);
        }
        let paths = self.paths(&wanted).await?;
        Ok(Some(UserPlacement {
            role,
            is_external,
            active,
            unit_path: unit.and_then(|u| paths.get(&u).cloned()),
            admin_paths: admin_units
                .iter()
                .filter_map(|u| paths.get(u).cloned())
                .collect(),
            awaiting_confirmation,
        }))
    }

    async fn set_user_unit(
        &self,
        user_id: Uuid,
        unit: Option<Uuid>,
        by: Uuid,
    ) -> Result<Option<Uuid>, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        let previous: Option<(Uuid,)> = sqlx::query_as(
            "SELECT org_unit_id FROM auth.org_unit_users WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| map_err("read placement", e))?;
        let written = match unit {
            None => sqlx::query("DELETE FROM auth.org_unit_users WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map(|_| ()),
            Some(unit) => sqlx::query(
                "INSERT INTO auth.org_unit_users (user_id, org_unit_id, assigned_by)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (user_id) DO UPDATE
                    SET org_unit_id = EXCLUDED.org_unit_id,
                        assigned_at = now(),
                        assigned_by = EXCLUDED.assigned_by",
            )
            .bind(user_id)
            .bind(unit)
            .bind(by)
            .execute(&mut *tx)
            .await
            .map(|_| ()),
        };
        match written {
            Ok(()) => {}
            Err(e) if sql_state(&e).as_deref() == Some("23503") => {
                return Err(DomainError::not_found("OrgUnit", format!("{unit:?}")));
            }
            Err(e) => return Err(map_err("place user", e)),
        }
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(previous.map(|(u,)| u))
    }

    async fn mark_awaiting_confirmation(&self, user_id: Uuid, by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO auth.org_unit_unconfirmed_users (user_id, created_by)
             VALUES ($1, $2)
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(by)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| map_err("mark awaiting confirmation", e))?;
        Ok(())
    }

    async fn confirm_user(&self, user_id: Uuid) -> Result<bool, DomainError> {
        let r = sqlx::query("DELETE FROM auth.org_unit_unconfirmed_users WHERE user_id = $1")
            .bind(user_id)
            .execute(self.pool.as_ref())
            .await
            .map_err(|e| map_err("confirm user", e))?;
        Ok(r.rows_affected() == 1)
    }

    async fn list_users(
        &self,
        scope: &UserScope,
        query: Option<String>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<UnitUserRow>, i64), DomainError> {
        let (mode, units): (&str, Vec<Uuid>) = match scope {
            UserScope::Units(u) => ("units", u.clone()),
            UserScope::Unassigned => ("unassigned", Vec::new()),
            UserScope::All => ("all", Vec::new()),
        };
        if mode == "units" && units.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let pattern = query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(like_escape);
        #[derive(sqlx::FromRow)]
        struct Paged {
            #[sqlx(flatten)]
            user: UserRow,
            total: i64,
        }
        let rows: Vec<Paged> = sqlx::query_as(&format!(
            "SELECT {USER_COLUMNS}, COUNT(*) OVER() AS total
               FROM auth.users u
               LEFT JOIN auth.org_unit_users ou ON ou.user_id = u.id
              WHERE ($1 = 'all'
                     OR ($1 = 'unassigned' AND ou.org_unit_id IS NULL)
                     OR ($1 = 'units' AND ou.org_unit_id = ANY($2)))
                AND ($3::text IS NULL
                     OR u.username ILIKE $3 OR u.email ILIKE $3
                     OR u.given_name ILIKE $3 OR u.family_name ILIKE $3)
              ORDER BY lower(COALESCE(u.username, u.email)), u.id
              LIMIT $4 OFFSET $5"
        ))
        .bind(mode)
        .bind(&units)
        .bind(pattern)
        .bind(limit)
        .bind(offset)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("list users", e))?;
        let total = rows.first().map(|r| r.total).unwrap_or(0);
        Ok((rows.into_iter().map(|r| r.user.into()).collect(), total))
    }

    async fn get_user_row(&self, user_id: Uuid) -> Result<Option<UnitUserRow>, DomainError> {
        let row: Option<UserRow> = sqlx::query_as(&format!(
            "SELECT {USER_COLUMNS}
               FROM auth.users u
               LEFT JOIN auth.org_unit_users ou ON ou.user_id = u.id
              WHERE u.id = $1"
        ))
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("get user", e))?;
        Ok(row.map(Into::into))
    }

    async fn unit_of_group(&self, group_id: Uuid) -> Result<Option<Uuid>, DomainError> {
        let row: Option<(Uuid,)> =
            sqlx::query_as("SELECT org_unit_id FROM auth.org_unit_groups WHERE group_id = $1")
                .bind(group_id)
                .fetch_optional(self.pool.as_ref())
                .await
                .map_err(|e| map_err("group unit", e))?;
        Ok(row.map(|(u,)| u))
    }

    async fn units_of_groups(
        &self,
        group_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Uuid>, DomainError> {
        if group_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT group_id, org_unit_id FROM auth.org_unit_groups WHERE group_id = ANY($1)",
        )
        .bind(group_ids)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("group units", e))?;
        Ok(rows.into_iter().collect())
    }

    async fn set_group_unit(
        &self,
        group_id: Uuid,
        unit: Option<Uuid>,
        by: Uuid,
    ) -> Result<Option<Uuid>, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        let previous: Option<(Uuid,)> = sqlx::query_as(
            "SELECT org_unit_id FROM auth.org_unit_groups WHERE group_id = $1 FOR UPDATE",
        )
        .bind(group_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| map_err("read group unit", e))?;
        let written = match unit {
            None => sqlx::query("DELETE FROM auth.org_unit_groups WHERE group_id = $1")
                .bind(group_id)
                .execute(&mut *tx)
                .await
                .map(|_| ()),
            Some(unit) => sqlx::query(
                "INSERT INTO auth.org_unit_groups (group_id, org_unit_id, assigned_by)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (group_id) DO UPDATE
                    SET org_unit_id = EXCLUDED.org_unit_id,
                        assigned_at = now(),
                        assigned_by = EXCLUDED.assigned_by",
            )
            .bind(group_id)
            .bind(unit)
            .bind(by)
            .execute(&mut *tx)
            .await
            .map(|_| ()),
        };
        match written {
            Ok(()) => {}
            Err(e) if sql_state(&e).as_deref() == Some("23503") => {
                return Err(DomainError::not_found("OrgUnit", format!("{unit:?}")));
            }
            Err(e) => return Err(map_err("place group", e)),
        }
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(previous.map(|(u,)| u))
    }

    async fn groups_in_units(&self, units: &[Uuid]) -> Result<Vec<Uuid>, DomainError> {
        if units.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid,)> =
            sqlx::query_as("SELECT group_id FROM auth.org_unit_groups WHERE org_unit_id = ANY($1)")
                .bind(units)
                .fetch_all(self.pool.as_ref())
                .await
                .map_err(|e| map_err("groups in units", e))?;
        Ok(rows.into_iter().map(|(g,)| g).collect())
    }
}
