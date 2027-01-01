//! Ports for organizational units and delegated administration (M4).
//!
//! A tenant's users can be arranged in a tree of organizational units. A
//! unit administrator manages the users, groups and sub-units of their
//! unit and of every unit below it. The store answers questions about the
//! tree; `OrgUnitService` decides what a caller may do with the answers.
//! Design: `docs/architecture/delegated-administration.md`.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;

/// Deepest a unit may sit (a top-level unit is depth 1). Deep enough for
/// any real organisation chart; small enough that every walk up the tree
/// is a handful of rows.
pub const MAX_UNIT_DEPTH: usize = 12;

/// One unit as stored, with its direct counts.
#[derive(Debug, Clone)]
pub struct StoredOrgUnit {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub description: Option<String>,
    pub default_quota_bytes: Option<i64>,
    pub max_quota_bytes: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// People placed directly in this unit (not below it).
    pub user_count: i64,
    /// Groups attached directly to this unit.
    pub group_count: i64,
    /// Administrators assigned directly to this unit.
    pub admin_count: i64,
    /// Units directly below this one.
    pub child_count: i64,
}

/// A change to a unit's own fields. `None` leaves a field as it is; for
/// the nullable ones `Some(None)` clears it.
#[derive(Debug, Clone, Default)]
pub struct UnitPatch {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub default_quota_bytes: Option<Option<i64>>,
    pub max_quota_bytes: Option<Option<i64>>,
}

impl UnitPatch {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.default_quota_bytes.is_none()
            && self.max_quota_bytes.is_none()
    }
}

/// An administrator of one unit.
#[derive(Debug, Clone)]
pub struct UnitAdminRow {
    pub user_id: Uuid,
    pub username: Option<String>,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub granted_at: DateTime<Utc>,
    pub granted_by: Option<Uuid>,
}

/// A person as administration lists them. Lean on purpose: no avatar, no
/// preferences, no addresses — only what managing an account needs.
#[derive(Debug, Clone)]
pub struct UnitUserRow {
    pub id: Uuid,
    pub username: Option<String>,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    /// Stored role spelling (`owner` / `admin` / `user`).
    pub role: String,
    pub active: bool,
    pub is_external: bool,
    pub sso_pending: bool,
    pub storage_quota_bytes: i64,
    pub storage_used_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub last_login_at: Option<DateTime<Utc>>,
    pub org_unit_id: Option<Uuid>,
    /// Units this person administers.
    pub administers: Vec<Uuid>,
    /// Created by a unit administrator and not confirmed yet.
    pub awaiting_confirmation: bool,
}

/// Which people a listing covers.
#[derive(Debug, Clone)]
pub enum UserScope {
    /// People placed in any of these units.
    Units(Vec<Uuid>),
    /// People in no unit (tenant administrators only).
    Unassigned,
    /// Everyone in the tenant (tenant administrators only).
    All,
}

/// Facts about one person that the authority rules need: their unit and
/// the units they administer, each with its path to the top.
#[derive(Debug, Clone)]
pub struct UserPlacement {
    pub role: String,
    pub is_external: bool,
    pub active: bool,
    /// Their unit's path, the unit itself first, then its parent, … up to
    /// a top-level unit. `None` when they are in no unit.
    pub unit_path: Option<Vec<Uuid>>,
    /// For each unit they administer, its path (self first).
    pub admin_paths: Vec<Vec<Uuid>>,
    /// Created by a unit administrator and not yet confirmed by an
    /// administrator of the organization.
    pub awaiting_confirmation: bool,
}

/// Why a structural change was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveRefusal {
    /// The new parent is the unit itself or below it.
    Cycle,
    /// The unit's subtree would end up deeper than [`MAX_UNIT_DEPTH`].
    TooDeep,
    /// A sibling already has this name.
    NameTaken,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait OrgUnitRepository: Send + Sync {
    /// Every unit of the tenant, with direct counts.
    async fn list_units(&self) -> Result<Vec<StoredOrgUnit>, DomainError>;

    /// The units of these subtrees (each root and everything below it),
    /// with direct counts.
    async fn list_subtrees(&self, roots: &[Uuid]) -> Result<Vec<StoredOrgUnit>, DomainError>;

    async fn get_unit(&self, id: Uuid) -> Result<Option<StoredOrgUnit>, DomainError>;

    /// For each unit given, its path to the top, the unit itself first.
    /// Units that do not exist are absent from the map.
    async fn paths(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError>;

    /// The unit rows along `id`'s path (self first), for inherited limits.
    async fn path_units(&self, id: Uuid) -> Result<Vec<StoredOrgUnit>, DomainError>;

    /// Create a unit. `Err(AlreadyExists)` when a sibling has the name,
    /// `Err(InvalidInput)` when the parent is too deep.
    async fn create_unit(
        &self,
        parent_id: Option<Uuid>,
        name: &str,
        description: Option<String>,
        created_by: Uuid,
    ) -> Result<StoredOrgUnit, DomainError>;

    /// Change a unit's own fields. `Err(AlreadyExists)` on a sibling name.
    async fn update_unit(&self, id: Uuid, patch: &UnitPatch) -> Result<(), DomainError>;

    /// Re-parent a unit (`None`: make it top-level). The cycle and depth
    /// checks run in the same transaction as the write, under a per-tenant
    /// lock, so two concurrent moves cannot build a loop between them.
    /// Returns the old parent.
    async fn move_unit(
        &self,
        id: Uuid,
        new_parent: Option<Uuid>,
    ) -> Result<Result<Option<Uuid>, MoveRefusal>, DomainError>;

    /// Delete an empty unit. `Err(Conflict)` while it holds people, groups
    /// or sub-units. Its administrator assignments go with it; their
    /// user ids are returned.
    async fn delete_unit(&self, id: Uuid) -> Result<Vec<Uuid>, DomainError>;

    /// Units this user administers directly.
    async fn admin_assignments(&self, user_id: Uuid) -> Result<Vec<Uuid>, DomainError>;

    async fn list_admins(&self, unit_id: Uuid) -> Result<Vec<UnitAdminRow>, DomainError>;

    /// `true` when the assignment is new.
    async fn add_admin(
        &self,
        unit_id: Uuid,
        user_id: Uuid,
        granted_by: Uuid,
    ) -> Result<bool, DomainError>;

    /// `true` when an assignment was removed.
    async fn remove_admin(&self, unit_id: Uuid, user_id: Uuid) -> Result<bool, DomainError>;

    /// A person's role, unit and administered units, each with its path.
    /// `None` when the person is not in this tenant.
    async fn placement(&self, user_id: Uuid) -> Result<Option<UserPlacement>, DomainError>;

    /// Put a person in a unit (`None`: take them out of every unit).
    /// Returns the unit they were in.
    async fn set_user_unit(
        &self,
        user_id: Uuid,
        unit: Option<Uuid>,
        by: Uuid,
    ) -> Result<Option<Uuid>, DomainError>;

    /// Record that an account waits for an organization administrator's
    /// confirmation. `by` is the unit administrator who created it.
    async fn mark_awaiting_confirmation(&self, user_id: Uuid, by: Uuid) -> Result<(), DomainError>;

    /// Confirm an account. `false` when it was not waiting.
    async fn confirm_user(&self, user_id: Uuid) -> Result<bool, DomainError>;

    /// One page of people, newest first, and the total.
    async fn list_users(
        &self,
        scope: &UserScope,
        query: Option<String>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<UnitUserRow>, i64), DomainError>;

    async fn get_user_row(&self, user_id: Uuid) -> Result<Option<UnitUserRow>, DomainError>;

    /// The unit a group belongs to, if any.
    async fn unit_of_group(&self, group_id: Uuid) -> Result<Option<Uuid>, DomainError>;

    /// The units of several groups at once (groups with none are absent).
    async fn units_of_groups(&self, group_ids: &[Uuid])
    -> Result<HashMap<Uuid, Uuid>, DomainError>;

    /// Attach a group to a unit (`None`: make it tenant-wide). Returns the
    /// unit it was attached to.
    async fn set_group_unit(
        &self,
        group_id: Uuid,
        unit: Option<Uuid>,
        by: Uuid,
    ) -> Result<Option<Uuid>, DomainError>;

    /// Groups attached to any of these units.
    async fn groups_in_units(&self, units: &[Uuid]) -> Result<Vec<Uuid>, DomainError>;
}
