//! Wire shapes for organizational units and delegated administration (M4).
//! Design: `docs/architecture/delegated-administration.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::application::dtos::share_dto::present_option;
use crate::application::ports::org_unit_ports::{StoredOrgUnit, UnitAdminRow, UnitUserRow};
use crate::application::services::org_unit_rules::EffectiveLimits;

/// What the caller may administer. Cheap; the web app reads it once to
/// decide whether to offer "Manage organization".
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgAccessDto {
    /// A tenant administrator (or the owner): manages every unit.
    pub is_tenant_admin: bool,
    /// May open the organization page at all: a tenant administrator, or
    /// the administrator of at least one unit.
    pub can_manage: bool,
    /// Units the caller is assigned to administer. A tenant administrator
    /// needs no assignment, so for them this is usually empty and never
    /// the measure of what they manage (`is_tenant_admin` is).
    pub administers: Vec<Uuid>,
}

/// One unit as the caller sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgUnitDto {
    pub id: Uuid,
    /// The parent unit, or `null` for a top-level unit — and for a unit
    /// whose parent the caller cannot see (the top of their reach).
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub description: Option<String>,
    /// Storage given to a new person here when the creator names none, as
    /// set on this unit (`null`: inherited).
    pub default_quota_bytes: Option<i64>,
    /// The most a unit administrator may give anyone here, as set on this
    /// unit (`null`: inherited).
    pub max_quota_bytes: Option<i64>,
    /// The default in force after inheritance (`null`: the server's).
    pub effective_default_quota_bytes: Option<i64>,
    /// The cap in force after inheritance — the smallest on the path to
    /// the top (`null`: no cap).
    pub effective_max_quota_bytes: Option<i64>,
    pub user_count: i64,
    pub group_count: i64,
    pub admin_count: i64,
    pub child_count: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The caller is one of this unit's own administrators.
    pub administered_by_you: bool,
    /// The caller manages this unit from above (a tenant administrator, or
    /// an administrator of an ancestor): may set its cap, appoint its
    /// administrators, move it and delete it. A unit's own administrators
    /// may rename it and set its default, but not these.
    pub managed_from_above: bool,
}

impl OrgUnitDto {
    pub fn build(
        unit: StoredOrgUnit,
        visible_parent: Option<Uuid>,
        limits: EffectiveLimits,
        administered_by_you: bool,
        managed_from_above: bool,
    ) -> Self {
        Self {
            id: unit.id,
            parent_id: visible_parent,
            name: unit.name,
            description: unit.description,
            default_quota_bytes: unit.default_quota_bytes,
            max_quota_bytes: unit.max_quota_bytes,
            effective_default_quota_bytes: limits.default_quota_bytes,
            effective_max_quota_bytes: limits.max_quota_bytes,
            user_count: unit.user_count,
            group_count: unit.group_count,
            admin_count: unit.admin_count,
            child_count: unit.child_count,
            created_at: unit.created_at,
            updated_at: unit.updated_at,
            administered_by_you,
            managed_from_above,
        }
    }
}

/// The units the caller may administer.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgUnitTreeDto {
    pub is_tenant_admin: bool,
    /// Sorted by name; build the tree from `parent_id`.
    pub units: Vec<OrgUnitDto>,
    /// People in no unit — only tenant administrators see this (and them).
    pub unassigned_user_count: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateOrgUnitDto {
    /// Parent unit; omit or `null` for a top-level unit (tenant
    /// administrators only).
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// Change a unit. Every field is optional; for the nullable ones,
/// `null` clears the value and an absent key leaves it alone.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateOrgUnitDto {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<String>)]
    pub description: Option<Option<String>>,
    /// Bytes; `null` inherits from the parent again.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<i64>)]
    pub default_quota_bytes: Option<Option<i64>>,
    /// Bytes; `null` removes this unit's own cap. Set from above only.
    #[serde(default, deserialize_with = "present_option")]
    #[schema(value_type = Option<i64>)]
    pub max_quota_bytes: Option<Option<i64>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveOrgUnitDto {
    /// The new parent; `null` makes the unit top-level (tenant
    /// administrators only).
    pub parent_id: Option<Uuid>,
}

/// An administrator of a unit.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgUnitAdminDto {
    pub user_id: Uuid,
    pub username: Option<String>,
    pub email: String,
    pub display_name: Option<String>,
    pub granted_at: DateTime<Utc>,
    pub granted_by: Option<Uuid>,
}

fn display_name(given: &Option<String>, family: &Option<String>) -> Option<String> {
    let joined = [given.as_deref(), family.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!joined.is_empty()).then_some(joined)
}

impl From<UnitAdminRow> for OrgUnitAdminDto {
    fn from(r: UnitAdminRow) -> Self {
        Self {
            display_name: display_name(&r.given_name, &r.family_name),
            user_id: r.user_id,
            username: r.username,
            email: r.email,
            granted_at: r.granted_at,
            granted_by: r.granted_by,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddOrgUnitAdminDto {
    pub user_id: Uuid,
}

/// A person as the organization page lists them.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgUnitUserDto {
    pub id: Uuid,
    pub username: Option<String>,
    pub email: String,
    pub display_name: Option<String>,
    /// `owner`, `admin` or `user`.
    pub role: String,
    pub active: bool,
    pub is_external: bool,
    /// Invited for single sign-on and not signed in yet.
    pub sso_pending: bool,
    /// Bytes; 0 = unlimited.
    pub storage_quota_bytes: i64,
    pub storage_used_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub last_login_at: Option<DateTime<Utc>>,
    /// The unit they are in, `null` for none.
    pub org_unit_id: Option<Uuid>,
    /// Units they administer.
    pub administers: Vec<Uuid>,
    /// Created by a unit administrator and not yet confirmed by an
    /// organization administrator. Until then no unit administrator can
    /// add them to a group, hand them someone's files or make them an
    /// administrator.
    pub awaiting_confirmation: bool,
    /// May the caller turn this account off and on, set its storage, move
    /// it between units and sign it out?
    pub can_manage: bool,
}

impl OrgUnitUserDto {
    pub fn build(r: UnitUserRow, can_manage: bool) -> Self {
        Self {
            display_name: display_name(&r.given_name, &r.family_name),
            id: r.id,
            username: r.username,
            email: r.email,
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
            can_manage,
        }
    }
}

/// What happened to the invitation email of a new account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountInvitationDto {
    /// Sent to the person's address.
    Sent,
    /// The mail server refused it. They can ask for a sign-in link on the
    /// sign-in page.
    Failed,
    /// This server sends no sign-in emails, so the person cannot sign in
    /// until an organization administrator sets a password.
    Unavailable,
    /// None is needed: the account has a password, or uses single sign-on.
    NotNeeded,
}

/// A new account, and whether its invitation went out.
#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedOrgUnitUserDto {
    #[serde(flatten)]
    pub user: OrgUnitUserDto,
    pub invitation: AccountInvitationDto,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OrgUnitUserPageDto {
    pub users: Vec<OrgUnitUserDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListOrgUnitUsersQuery {
    /// Only people in this unit. Omit for every unit the caller manages.
    pub unit_id: Option<Uuid>,
    /// With `unit_id`: include the units below it too.
    #[serde(default)]
    pub include_below: bool,
    /// People in no unit (tenant administrators only).
    #[serde(default)]
    pub unassigned: bool,
    /// Name or address contains this.
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Create a person in a unit.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateOrgUnitUserDto {
    pub username: String,
    /// Optional; a placeholder is generated when omitted, as for admin
    /// creation.
    #[serde(default)]
    pub email: Option<String>,
    /// A first password, used ONLY when a tenant administrator creates the
    /// account. A unit (delegated) administrator may not set it — the
    /// service refuses a non-empty value from them, and the person is
    /// emailed a sign-in link instead. Leave empty with `sso_pending` to
    /// invite for single sign-on instead.
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub sso_pending: bool,
    /// Bytes; 0 = unlimited. Omit for the unit's default.
    #[serde(default)]
    pub quota_bytes: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MoveOrgUnitUserDto {
    /// The unit to put them in; `null` takes them out of every unit
    /// (tenant administrators only).
    pub org_unit_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetOrgUnitUserActiveDto {
    pub active: bool,
    /// Who looks after the person's files while the account is off. A
    /// unit administrator must name someone in their units other than
    /// themselves; a tenant administrator may omit it (they take custody,
    /// as in the admin panel). Not allowed when turning an account on.
    #[serde(default)]
    pub successor_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetOrgUnitUserQuotaDto {
    /// Bytes; 0 = unlimited (refused for a unit administrator while a cap
    /// is in force).
    pub quota_bytes: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetGroupOrgUnitDto {
    /// The unit the group belongs to; `null` makes it tenant-wide (tenant
    /// administrators only).
    pub org_unit_id: Option<Uuid>,
}
