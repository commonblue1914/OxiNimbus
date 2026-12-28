//! REST handler for ReBAC subject groups (`/api/groups/...`).
//!
//! Group management is open to tenant administrators and to unit
//! administrators (M4 delegated administration): the routes declare the
//! gate (internal user) and scope (`admin` area), and `OrgUnitService`
//! decides per group what the caller may do — a unit administrator
//! manages only the groups attached to units within their reach. The
//! read-only `/api/groups/search` endpoint requires only authentication
//! so the share dialog can offer groups as recipients.

use crate::application::ports::scope_ports::{Condition, MinRole, Scope};
use std::sync::Arc;

use axum::{
    extract::{Json, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::application::dtos::org_unit_dto::SetGroupOrgUnitDto;
use crate::application::services::org_unit_service::{ManagedGroup, OrgUnitService};
use crate::common::di::AppState;
use crate::domain::entities::subject_group::{GroupMember, SubjectGroup};
use crate::domain::entities::user::UserRole;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, patch, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::admin::require_authenticated;
use crate::interfaces::middleware::auth::AuthUser;

// ── DTOs ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateGroupRequest {
    /// RFC 5321 local-part shape (starts alnum, then alnum/dot/dash/underscore; 1–64 chars).
    pub name: String,
    pub description: Option<String>,
    /// The organizational unit the group belongs to. Required for a unit
    /// administrator (one of their units); omit for a tenant-wide group
    /// (tenant administrators only).
    #[serde(default)]
    pub org_unit_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateGroupRequest {
    pub name: Option<String>,
    /// Reserved for future use; v1 only persists the name in `rename`.
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListGroupsQuery {
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u32,
    /// Optional case-insensitive substring filter on group name.
    pub q: Option<String>,
    /// Only the groups attached to this organizational unit. It must be
    /// within the caller's reach (404 otherwise).
    pub org_unit_id: Option<Uuid>,
}

fn default_limit() -> u32 {
    50
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct SearchGroupsQuery {
    pub q: String,
    #[serde(default = "default_search_limit")]
    pub limit: u32,
}

fn default_search_limit() -> u32 {
    20
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddSubjectGroupMemberRequest {
    /// Set exactly one of `user_id` or `group_id` — the other field must be
    /// absent or null. Adding a `group_id` triggers a write-time cycle and
    /// depth check; max nesting depth is 8.
    pub user_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GroupDto {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// True for system-managed groups (e.g. `Internal`). Membership and
    /// metadata on virtual groups are immutable.
    pub is_virtual: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// True when the caller may rename, delete, or change the membership
    /// of this group: a tenant administrator, or an administrator of the
    /// group's unit or one above it (`OrgUnitService`). The share-picker
    /// search reports it for tenant administrators only. Frontend reads
    /// this unconditionally, so how it is computed can change without a
    /// frontend change.
    pub can_manage: bool,
    /// Direct-member count (users + nested groups, one level only). The
    /// management UI shows this as a chip on each list row; for transitive
    /// expansion size, see the `/effective-members` endpoint.
    pub member_count: i64,
    /// The organizational unit the group belongs to; `null` for a
    /// tenant-wide group. Always `null` in share-picker search results,
    /// which do not look it up.
    pub org_unit_id: Option<Uuid>,
}

impl GroupDto {
    /// Build the DTO for a given caller. `can_manage` is decided per call:
    /// v1 just delegates to the admin flag; v2 will consult the
    /// authorization engine here. `member_count` comes from the same query
    /// that fetched the group (list/search) or a dedicated `COUNT(*)`
    /// helper (create/get/update).
    pub fn from_group(g: SubjectGroup, can_manage: bool, member_count: i64) -> Self {
        Self {
            id: g.id,
            name: g.name,
            description: g.description,
            is_virtual: g.is_virtual,
            created_at: g.created_at,
            updated_at: g.updated_at,
            can_manage,
            member_count,
            org_unit_id: None,
        }
    }
}

impl From<ManagedGroup> for GroupDto {
    fn from(m: ManagedGroup) -> Self {
        Self {
            org_unit_id: m.org_unit_id,
            ..GroupDto::from_group(m.group, m.can_manage, m.member_count)
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GroupListDto {
    pub items: Vec<GroupDto>,
    pub total: u64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GroupMemberDto {
    User { id: Uuid },
    Group { id: Uuid },
}

impl From<GroupMember> for GroupMemberDto {
    fn from(m: GroupMember) -> Self {
        match m {
            GroupMember::User(id) => GroupMemberDto::User { id },
            GroupMember::Group(id) => GroupMemberDto::Group { id },
        }
    }
}

// ── Routes ───────────────────────────────────────────────────────────────────

/// Group administration: an internal user with the `admin` area. Not the
/// admin ROLE — a unit administrator is a plain user; `OrgUnitService`
/// decides per group (the grant). The `admin` area keeps app passwords
/// out, as before.
const GROUP_ADMIN: [Condition; 2] = [
    Condition::role(MinRole::Internal),
    Condition::scope_by_verb(Scope::Admin),
];

/// Routes mounted under `/api/groups`.
/// Returns the `GatedRouter` — not a bare `Router`, because
/// `GatedRouter::nest` accepts only the former. A subtree that declares
/// nothing has to say so at its nest, so a router that SHOULD declare
/// cannot quietly fail to.
///
/// Declared per VERB: `/groups/search` is recipient lookup for any
/// internal user, the rest is administration.
pub fn subject_group_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/", post(create_group).policy(GROUP_ADMIN))
        .route("/", get(list_groups).policy(GROUP_ADMIN))
        .route(
            "/search",
            // Recipient lookup for the share picker, NOT administration —
            // so it overrides the `admin` area its `/api/groups` prefix
            // declares. The split is by operation, not by collection.
            get(search_groups).policy([Condition::scope_by_verb(Scope::Sharing)]),
        )
        .route("/{id}", get(get_group).policy(GROUP_ADMIN))
        .route("/{id}", patch(update_group).policy(GROUP_ADMIN))
        .route("/{id}", delete(delete_group).policy(GROUP_ADMIN))
        .route("/{id}/org-unit", put(set_group_unit).policy(GROUP_ADMIN))
        .route("/{id}/members", get(list_members).policy(GROUP_ADMIN))
        .route("/{id}/members", post(add_member).policy(GROUP_ADMIN))
        .route(
            "/{id}/members/user/{uid}",
            delete(remove_user_member).policy(GROUP_ADMIN),
        )
        .route(
            "/{id}/members/group/{gid}",
            delete(remove_group_member).policy(GROUP_ADMIN),
        )
        .route(
            "/{id}/effective-members",
            get(list_effective_members).policy(GROUP_ADMIN),
        )
}

fn service(
    state: &AppState,
) -> Result<&Arc<crate::application::services::subject_group_service::SubjectGroupService>, AppError>
{
    state
        .subject_group_service
        .as_ref()
        .ok_or_else(|| AppError::internal_error("Subject-group service not configured"))
}

/// Group administration goes through `OrgUnitService`, which knows who
/// administers what.
fn admin(state: &AppState) -> Result<&OrgUnitService, AppError> {
    state
        .org_unit_service
        .as_deref()
        .ok_or_else(|| AppError::internal_error("Organization service not configured"))
}

// ── Handlers ─────────────────────────────────────────────────────────────────

/// Create a new ReBAC subject group. Tenant or unit administrators (unit administrators: their units' groups only). The name must match the
/// RFC 5321 local-part shape and be globally unique (case-insensitive).
#[utoipa::path(
    post,
    path = "/api/groups",
    request_body = CreateGroupRequest,
    responses(
        (status = 201, description = "Group created", body = GroupDto),
        (status = 400, description = "Invalid name (RFC 5321 violation)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Group with this name already exists", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_create"
)]
pub async fn create_group(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(req): Json<CreateGroupRequest>,
) -> Result<impl IntoResponse, AppError> {
    let group = admin(&state)?
        .create_group(auth_user.id, &req.name, req.description, req.org_unit_id)
        .await?;
    Ok((StatusCode::CREATED, Json(GroupDto::from(group))))
}

/// List subject groups (paginated). Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    get,
    path = "/api/groups",
    params(ListGroupsQuery),
    responses(
        (status = 200, description = "Paginated list of groups", body = GroupListDto),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "`org_unit_id` names no unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_list"
)]
pub async fn list_groups(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Query(q): Query<ListGroupsQuery>,
) -> Result<impl IntoResponse, AppError> {
    // A unit administrator sees only their units' groups; every row
    // listed is one the caller may manage.
    let (items, total) = admin(&state)?
        .list_groups(
            auth_user.id,
            q.limit,
            q.offset,
            q.q.as_deref(),
            q.org_unit_id,
        )
        .await?;
    Ok(Json(GroupListDto {
        items: items.into_iter().map(GroupDto::from).collect(),
        total,
    }))
}

/// Search non-virtual groups by name substring. Authenticated only (no
/// admin role required) — backs the share-dialog recipient autocomplete.
#[utoipa::path(
    get,
    path = "/api/groups/search",
    params(SearchGroupsQuery),
    responses(
        (status = 200, description = "Matching non-virtual groups", body = [GroupDto]),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_search"
)]
pub async fn search_groups(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SearchGroupsQuery>,
) -> Result<impl IntoResponse, AppError> {
    // Any authenticated INTERNAL user can discover groups for the
    // share dialog — membership lists remain admin-only via
    // list_members. External users have no business enumerating
    // groups; defence-in-depth on top of the ReBAC layer (which
    // already prevents them from being added to any group anyway).
    let (caller_id, kind) = require_authenticated(&state, &headers).await?;
    if let Some(auth_svc) = state.auth_service.as_ref()
        && let Err(err) = crate::interfaces::middleware::user::require_internal_user(
            &auth_svc.auth_application_service,
            caller_id,
        )
        .await
    {
        tracing::info!(
            target: "audit",
            event = "groups.search_rejected",
            reason = "external_user",
            caller_id = %caller_id,
            "👮🏻‍♂️ External user blocked from /api/groups/search"
        );
        return Err(err);
    }
    let can_manage = kind.role().at_least(UserRole::Admin);
    let svc = service(&state)?;
    // The share-dialog autocomplete doesn't render a member-count chip, so
    // emit 0 rather than spending a `COUNT(*)` per row. Frontend consumers
    // that need the real count fetch it via `/api/groups/{id}` instead.
    let items = svc
        .search_for_share(&q.q, q.limit)
        .await
        .map_err(AppError::from)?;
    Ok(Json(
        items
            .into_iter()
            .map(|g| GroupDto::from_group(g, can_manage, 0))
            .collect::<Vec<_>>(),
    ))
}

/// Fetch a single group's details. Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    get,
    path = "/api/groups/{id}",
    params(("id" = Uuid, Path, description = "Group ID")),
    responses(
        (status = 200, description = "Group details", body = GroupDto),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_get"
)]
pub async fn get_group(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let group = admin(&state)?.get_group(auth_user.id, id).await?;
    Ok(Json(GroupDto::from(group)))
}

/// Update a group's metadata. Tenant or unit administrators (unit administrators: their units' groups only). v1 only persists name renames.
#[utoipa::path(
    patch,
    path = "/api/groups/{id}",
    params(("id" = Uuid, Path, description = "Group ID")),
    request_body = UpdateGroupRequest,
    responses(
        (status = 200, description = "Updated group", body = GroupDto),
        (status = 400, description = "Invalid name", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or group is virtual", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Name already taken", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_update"
)]
pub async fn update_group(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateGroupRequest>,
) -> Result<impl IntoResponse, AppError> {
    // v1 only supports renaming; description-only updates are silently
    // accepted as a no-op so the API surface is forward-compatible.
    let group = admin(&state)?
        .rename_group(auth_user.id, id, req.name.as_deref())
        .await?;
    Ok(Json(GroupDto::from(group)))
}

/// Delete a group. Cascades to `subject_group_members` (FK) and to
/// `access_grants` rows referencing this group as a subject. Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    delete,
    path = "/api/groups/{id}",
    params(("id" = Uuid, Path, description = "Group ID")),
    responses(
        (status = 204, description = "Group deleted"),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or group is virtual", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The group is the last active owner of a shared drive", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_delete"
)]
pub async fn delete_group(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    admin(&state)?.delete_group(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Attach a group to an organizational unit, or make it tenant-wide
/// (`null`, tenant administrators only). A unit administrator moves only
/// groups they manage, and only into units they manage.
#[utoipa::path(
    put,
    path = "/api/groups/{id}/org-unit",
    params(("id" = Uuid, Path, description = "Group ID")),
    request_body = SetGroupOrgUnitDto,
    responses(
        (status = 200, description = "The group, in its new unit", body = GroupDto),
        (status = 400, description = "A built-in group", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or a unit administrator asked for tenant-wide", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such group or unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_set_org_unit"
)]
pub async fn set_group_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(req): Json<SetGroupOrgUnitDto>,
) -> Result<impl IntoResponse, AppError> {
    let group = admin(&state)?
        .set_group_unit(auth_user.id, id, req.org_unit_id)
        .await?;
    Ok(Json(GroupDto::from(group)))
}

/// List the *direct* members of a group (one level only). Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    get,
    path = "/api/groups/{id}/members",
    params(("id" = Uuid, Path, description = "Group ID")),
    responses(
        (status = 200, description = "Direct members", body = [GroupMemberDto]),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_list_members"
)]
pub async fn list_members(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let members = admin(&state)?.list_group_members(auth_user.id, id).await?;
    Ok(Json(
        members
            .into_iter()
            .map(GroupMemberDto::from)
            .collect::<Vec<_>>(),
    ))
}

/// Add a member to a group. Exactly one of `user_id` / `group_id` must be
/// provided. Adding a group-member runs a write-time cycle check and a
/// nesting-depth check (max 8). Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    post,
    path = "/api/groups/{id}/members",
    params(("id" = Uuid, Path, description = "Group ID")),
    request_body = AddSubjectGroupMemberRequest,
    responses(
        (status = 201, body = Object, description = "Member added"),
        (status = 400, description = "Invalid request, cycle would be created, or depth limit exceeded", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or virtual group", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Member already in group", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_add_member"
)]
pub async fn add_member(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(group_id): Path<Uuid>,
    Json(req): Json<AddSubjectGroupMemberRequest>,
) -> Result<impl IntoResponse, AppError> {
    let member = match (req.user_id, req.group_id) {
        (Some(uid), None) => GroupMember::User(uid),
        (None, Some(gid)) => GroupMember::Group(gid),
        (Some(_), Some(_)) => {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                "Provide exactly one of user_id or group_id, not both",
                "InvalidInput",
            ));
        }
        (None, None) => {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                "Provide user_id or group_id",
                "InvalidInput",
            ));
        }
    };

    admin(&state)?
        .add_group_member(auth_user.id, group_id, member)
        .await?;
    Ok(StatusCode::CREATED)
}

/// Remove a user-member from a group. Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    delete,
    path = "/api/groups/{id}/members/user/{uid}",
    params(
        ("id" = Uuid, Path, description = "Group ID"),
        ("uid" = Uuid, Path, description = "User ID to remove"),
    ),
    responses(
        (status = 204, description = "Member removed"),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or virtual group", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group or member not found", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The last active owner of a shared drive would be removed", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_remove_user_member"
)]
pub async fn remove_user_member(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((group_id, uid)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, AppError> {
    admin(&state)?
        .remove_group_member(auth_user.id, group_id, GroupMember::User(uid))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove a nested group-member from a group. Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    delete,
    path = "/api/groups/{id}/members/group/{gid}",
    params(
        ("id" = Uuid, Path, description = "Parent group ID"),
        ("gid" = Uuid, Path, description = "Child group ID to remove"),
    ),
    responses(
        (status = 204, description = "Member removed"),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing, or virtual group", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group or member not found", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The last active owner of a shared drive would be removed", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_remove_group_member"
)]
pub async fn remove_group_member(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((group_id, gid)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, AppError> {
    admin(&state)?
        .remove_group_member(auth_user.id, group_id, GroupMember::Group(gid))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// List every user transitively reached through this group (members of
/// members of members, etc.). Used by admin / audit tooling. Tenant or unit administrators (unit administrators: their units' groups only).
#[utoipa::path(
    get,
    path = "/api/groups/{id}/effective-members",
    params(("id" = Uuid, Path, description = "Group ID")),
    responses(
        (status = 200, description = "Flat list of transitively-reached user IDs", body = [Uuid]),
        (status = 401, description = "Unauthorized", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The caller administers nothing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Group not found", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "groups",
    operation_id = "subject_group_effective_members"
)]
pub async fn list_effective_members(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, AppError> {
    let users = admin(&state)?
        .list_group_effective_members(auth_user.id, id)
        .await?;
    Ok(Json(users))
}
