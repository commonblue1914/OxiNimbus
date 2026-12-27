//! Who can still manage a shared drive: the one definition of an **active
//! owner**, for every change that can take one away.
//!
//! An active owner is an owner grant on the drive that has not ended and
//! that an active account can use: the user it names, or any member of the
//! group it names, however deeply nested. A deactivated account, a group
//! with nobody active in it and an id that names nobody still have a row,
//! but leave the drive with no one to manage it.
//!
//! Callers run in their own transaction and ask **after** their write:
//! lock the drives ([`lock`]), change the grant, the group or the account,
//! then [`without_active_owner`], and roll back if a drive is listed. The
//! lock is what keeps two such changes apart; without it, each of two
//! owners leaving at the same moment sees the other one still there.
//!
//! See `docs/architecture/owner-departure.md`.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::domain::entities::subject_group::INTERNAL_GROUP_ID;
use crate::domain::services::authorization::Subject;

/// SQL: an active user other than `$1` (NULL: anyone) is the subject `o`
/// (`subject_type`, `subject_id`) or belongs to it. `$2` is the built-in
/// Internal group, whose members have no rows. The group walk goes DOWN
/// from the one group (`storage.caller_group_ids` walks up from a user,
/// which would mean visiting every user of the tenant).
const REACHES_AN_ACTIVE_USER: &str = "(
       (o.subject_type = 'user' AND o.subject_id IS DISTINCT FROM $1
        AND EXISTS (SELECT 1 FROM auth.users u
                     WHERE u.id = o.subject_id AND u.active))
    OR (o.subject_type = 'group' AND o.subject_id = $2
        AND EXISTS (SELECT 1 FROM auth.users u
                     WHERE u.active AND NOT u.is_external
                       AND u.id IS DISTINCT FROM $1))
    OR (o.subject_type = 'group' AND EXISTS (
            WITH RECURSIVE groups(id) AS (
                SELECT o.subject_id
                UNION
                SELECT m.member_group_id
                  FROM auth.subject_group_members m
                  JOIN groups ON m.group_id = groups.id
                 WHERE m.member_group_id IS NOT NULL
            )
            SELECT 1
              FROM auth.subject_group_members m
              JOIN groups ON m.group_id = groups.id
              JOIN auth.users u ON u.id = m.member_user_id
             WHERE u.active AND u.id IS DISTINCT FROM $1)))";

/// Lock the drives against every other change that asks the same question.
/// Always in id order, so that two of them cannot wait on each other.
pub async fn lock(conn: &mut PgConnection, drives: &[Uuid]) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM storage.drives WHERE id = ANY($1) ORDER BY id FOR NO KEY UPDATE")
        .bind(drives)
        .execute(conn)
        .await
        .map(drop)
}

/// Those of `drives` with no active owner, leaving out `except` (an account
/// about to be deactivated or deleted).
pub async fn without_active_owner(
    conn: &mut PgConnection,
    drives: &[Uuid],
    except: Option<Uuid>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if drives.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(&format!(
        "SELECT d.id
           FROM storage.drives d
          WHERE d.id = ANY($3)
            AND NOT EXISTS (
                SELECT 1
                  FROM storage.role_grants o
                 WHERE o.resource_type = 'drive' AND o.resource_id = d.id
                   AND o.role = 'owner'
                   AND (o.expires_at IS NULL OR o.expires_at > NOW())
                   AND {REACHES_AN_ACTIVE_USER})
          ORDER BY d.id"
    ))
    .bind(except)
    .bind(INTERNAL_GROUP_ID)
    .bind(drives)
    .fetch_all(conn)
    .await
}

/// Whether an active user is `subject` or belongs to it.
pub async fn reaches_an_active_user(
    conn: &mut PgConnection,
    subject: Subject,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (
             SELECT 1 FROM (SELECT $3::text AS subject_type, $4::uuid AS subject_id) o
              WHERE {REACHES_AN_ACTIVE_USER})"
    ))
    .bind(None::<Uuid>)
    .bind(INTERNAL_GROUP_ID)
    .bind(subject.type_str())
    .bind(subject.id())
    .fetch_one(conn)
    .await
}

/// Shared drives `user` owns: directly, or through any group.
pub async fn owned_by_user(conn: &mut PgConnection, user: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT d.id
           FROM storage.role_grants g
           JOIN storage.drives d
             ON d.id = g.resource_id AND d.tenant_id = g.tenant_id
          WHERE g.resource_type = 'drive' AND g.role = 'owner'
            AND d.kind = 'shared'
            AND (   (g.subject_type = 'user' AND g.subject_id = $1)
                 OR (g.subject_type = 'group' AND g.subject_id IN (
                         SELECT storage.caller_group_ids($1)))
                 OR (g.subject_type = 'group' AND g.subject_id = $2))
          ORDER BY d.id",
    )
    .bind(user)
    .bind(INTERNAL_GROUP_ID)
    .fetch_all(conn)
    .await
}

/// Shared drives owned by `group`, or by a group it is nested in: those a
/// change to its members can leave without an owner.
pub async fn owned_through_group(
    conn: &mut PgConnection,
    group: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH RECURSIVE groups(id) AS (
             SELECT $1::uuid
             UNION
             SELECT m.group_id
               FROM auth.subject_group_members m
               JOIN groups ON m.member_group_id = groups.id
         )
         SELECT DISTINCT d.id
           FROM storage.role_grants g
           JOIN groups ON groups.id = g.subject_id
           JOIN storage.drives d
             ON d.id = g.resource_id AND d.tenant_id = g.tenant_id
          WHERE g.subject_type = 'group' AND g.resource_type = 'drive'
            AND g.role = 'owner' AND d.kind = 'shared'
            AND (g.expires_at IS NULL OR g.expires_at > NOW())
          ORDER BY d.id",
    )
    .bind(group)
    .fetch_all(conn)
    .await
}
