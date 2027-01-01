//! REST handler for organizational units and delegated administration
//! (`/api/org-units/...`, M4).
//!
//! The nest declares the GATE and SCOPE (`routes.rs`): an internal user
//! with the `admin` area — not the admin ROLE, because a unit
//! administrator is a plain user. Whether the caller may act on THIS
//! unit or person is the GRANT, decided by `OrgUnitService` on every
//! call. Handlers here authenticate and pass `caller_id`; they check
//! nothing themselves. Design: `docs/architecture/delegated-administration.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use uuid::Uuid;

use crate::application::dtos::org_unit_dto::{
    AddOrgUnitAdminDto, CreateOrgUnitDto, CreateOrgUnitUserDto, CreatedOrgUnitUserDto,
    ListOrgUnitUsersQuery, MoveOrgUnitDto, MoveOrgUnitUserDto, OrgAccessDto, OrgUnitAdminDto,
    OrgUnitDto, OrgUnitTreeDto, OrgUnitUserDto, OrgUnitUserPageDto, SetOrgUnitUserActiveDto,
    SetOrgUnitUserQuotaDto, UpdateOrgUnitDto,
};
use crate::application::services::org_unit_service::OrgUnitService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, patch, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Routes nested at `/api/org-units`. The policy is declared on the nest
/// in `routes.rs` (internal user, `admin` area); every route here is
/// administration, so a subtree declaration is true by construction.
pub fn org_unit_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/access", get(get_access))
        .route("/", get(list_units))
        .route("/", post(create_unit))
        .route("/users", get(list_users))
        .route("/users/{id}/unit", put(move_user))
        .route("/users/{id}/active", put(set_user_active))
        .route("/users/{id}/quota", put(set_user_quota))
        .route("/users/{id}/sign-out", post(sign_out_user))
        .route("/users/{id}/confirm", post(confirm_user))
        .route("/{id}", get(get_unit))
        .route("/{id}", patch(update_unit))
        .route("/{id}", delete(delete_unit))
        .route("/{id}/parent", put(move_unit))
        .route("/{id}/admins", get(list_admins))
        .route("/{id}/admins", post(add_admin))
        .route("/{id}/admins/{user_id}", delete(remove_admin))
        .route("/{id}/users", post(create_user))
}

fn service(state: &AppState) -> Result<&OrgUnitService, AppError> {
    state
        .org_unit_service
        .as_deref()
        .ok_or_else(|| AppError::internal_error("Organization service not configured"))
}

#[utoipa::path(
    get,
    path = "/api/org-units/access",
    responses(
        (status = 200, body = OrgAccessDto, description = "What the caller may administer. Never refuses an internal user: the web app reads it to decide whether to offer the organization page"),
        (status = 401, description = "Authentication required"),
    ),
    tag = "org-units",
)]
pub async fn get_access(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<OrgAccessDto>, AppError> {
    Ok(Json(service(&state)?.access(auth_user.id).await?))
}

#[utoipa::path(
    get,
    path = "/api/org-units",
    responses(
        (status = 200, body = OrgUnitTreeDto, description = "Every unit the caller administers (a tenant administrator: all of them), with inherited storage limits"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn list_units(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<OrgUnitTreeDto>, AppError> {
    Ok(Json(service(&state)?.tree(auth_user.id).await?))
}

#[utoipa::path(
    post,
    path = "/api/org-units",
    request_body = CreateOrgUnitDto,
    responses(
        (status = 201, body = OrgUnitDto, description = "Created"),
        (status = 400, description = "Bad name or description, or the tree would be too deep", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or a unit administrator asked for a top-level unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such parent unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "A sibling already has this name", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn create_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<CreateOrgUnitDto>,
) -> Result<(StatusCode, Json<OrgUnitDto>), AppError> {
    let unit = service(&state)?.create_unit(auth_user.id, dto).await?;
    Ok((StatusCode::CREATED, Json(unit)))
}

#[utoipa::path(
    get,
    path = "/api/org-units/{id}",
    params(("id" = Uuid, Path, description = "Unit id")),
    responses(
        (status = 200, body = OrgUnitDto, description = "The unit"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn get_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<OrgUnitDto>, AppError> {
    Ok(Json(service(&state)?.get_unit(auth_user.id, id).await?))
}

#[utoipa::path(
    patch,
    path = "/api/org-units/{id}",
    params(("id" = Uuid, Path, description = "Unit id")),
    request_body = UpdateOrgUnitDto,
    responses(
        (status = 200, body = OrgUnitDto, description = "Changed"),
        (status = 400, description = "Bad name, description or limit; a default above the cap; or (unit administrators) a cap above the one in force above the unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or is one of the unit's own administrators changing its cap", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "A sibling already has this name", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn update_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<UpdateOrgUnitDto>,
) -> Result<Json<OrgUnitDto>, AppError> {
    Ok(Json(
        service(&state)?.update_unit(auth_user.id, id, dto).await?,
    ))
}

#[utoipa::path(
    delete,
    path = "/api/org-units/{id}",
    params(("id" = Uuid, Path, description = "Unit id")),
    responses(
        (status = 204, description = "Deleted, with its administrator assignments"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or only this unit (deleting is decided one level up)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The unit still holds people, groups or sub-units", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn delete_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    service(&state)?.delete_unit(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/api/org-units/{id}/parent",
    params(("id" = Uuid, Path, description = "Unit id")),
    request_body = MoveOrgUnitDto,
    responses(
        (status = 200, body = OrgUnitDto, description = "Moved"),
        (status = 400, description = "The new parent is the unit itself or below it, or the tree would be too deep", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit or only this one, or a unit administrator asked for top-level", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit or parent within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The new parent already has a unit with this name", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn move_unit(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<MoveOrgUnitDto>,
) -> Result<Json<OrgUnitDto>, AppError> {
    Ok(Json(
        service(&state)?
            .move_unit(auth_user.id, id, dto.parent_id)
            .await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/org-units/{id}/admins",
    params(("id" = Uuid, Path, description = "Unit id")),
    responses(
        (status = 200, body = [OrgUnitAdminDto], description = "The unit's own administrators"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn list_admins(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<OrgUnitAdminDto>>, AppError> {
    Ok(Json(service(&state)?.list_admins(auth_user.id, id).await?))
}

#[utoipa::path(
    post,
    path = "/api/org-units/{id}/admins",
    params(("id" = Uuid, Path, description = "Unit id")),
    request_body = AddOrgUnitAdminDto,
    responses(
        (status = 201, body = [OrgUnitAdminDto], description = "Appointed (or already was); the unit's administrators now"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit or only this one, or may not manage that person (themselves, an administrator, a guest, or an administrator of a unit not below theirs)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit or person within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn add_admin(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<AddOrgUnitAdminDto>,
) -> Result<(StatusCode, Json<Vec<OrgUnitAdminDto>>), AppError> {
    let admins = service(&state)?
        .add_admin(auth_user.id, id, dto.user_id)
        .await?;
    Ok((StatusCode::CREATED, Json(admins)))
}

#[utoipa::path(
    delete,
    path = "/api/org-units/{id}/admins/{user_id}",
    params(
        ("id" = Uuid, Path, description = "Unit id"),
        ("user_id" = Uuid, Path, description = "The administrator to remove"),
    ),
    responses(
        (status = 204, description = "Removed; takes effect on their next request"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or only this one", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within reach, or the person doesn't administer it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn remove_admin(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, user_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    service(&state)?
        .remove_admin(auth_user.id, id, user_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/org-units/users",
    params(ListOrgUnitUsersQuery),
    responses(
        (status = 200, body = OrgUnitUserPageDto, description = "One page of people, newest first, each with whether the caller may manage them"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or a unit administrator asked for people in no unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn list_users(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Query(q): Query<ListOrgUnitUsersQuery>,
) -> Result<Json<OrgUnitUserPageDto>, AppError> {
    Ok(Json(service(&state)?.list_users(auth_user.id, q).await?))
}

#[utoipa::path(
    post,
    path = "/api/org-units/{id}/users",
    params(("id" = Uuid, Path, description = "Unit to create the person in")),
    request_body = CreateOrgUnitUserDto,
    responses(
        (status = 201, body = CreatedOrgUnitUserDto, description = "Created and placed in the unit. An account a unit administrator creates has no password: its person is emailed a sign-in link (see `invitation`), and it waits for an organization administrator's confirmation"),
        (status = 400, description = "Bad username, address or password, or (unit administrators) storage above the unit's cap", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, or is a unit administrator who sent a password", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The username or address is taken", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn create_user(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<CreateOrgUnitUserDto>,
) -> Result<(StatusCode, Json<CreatedOrgUnitUserDto>), AppError> {
    let user = service(&state)?.create_user(auth_user.id, id, dto).await?;
    Ok((StatusCode::CREATED, Json(user)))
}

#[utoipa::path(
    put,
    path = "/api/org-units/users/{id}/unit",
    params(("id" = Uuid, Path, description = "Person")),
    request_body = MoveOrgUnitUserDto,
    responses(
        (status = 200, body = OrgUnitUserDto, description = "Moved"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit, may not manage this person, or (unit administrators) asked for no unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such person or unit within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn move_user(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<MoveOrgUnitUserDto>,
) -> Result<Json<OrgUnitUserDto>, AppError> {
    Ok(Json(
        service(&state)?
            .move_user(auth_user.id, id, dto.org_unit_id)
            .await?,
    ))
}

#[utoipa::path(
    put,
    path = "/api/org-units/users/{id}/active",
    params(("id" = Uuid, Path, description = "Person")),
    request_body = SetOrgUnitUserActiveDto,
    responses(
        (status = 200, body = OrgUnitUserDto, description = "Turned off (the successor looks after their files) or back on"),
        (status = 400, description = "A unit administrator turning someone off named no successor or themselves; or a successor when turning on", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit or may not manage this person", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such person or successor within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The successor can't take over (for example, not enough storage)", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn set_user_active(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<SetOrgUnitUserActiveDto>,
) -> Result<Json<OrgUnitUserDto>, AppError> {
    Ok(Json(
        service(&state)?
            .set_user_active(auth_user.id, id, dto.active, dto.successor_id)
            .await?,
    ))
}

#[utoipa::path(
    put,
    path = "/api/org-units/users/{id}/quota",
    params(("id" = Uuid, Path, description = "Person")),
    request_body = SetOrgUnitUserQuotaDto,
    responses(
        (status = 200, body = OrgUnitUserDto, description = "Changed"),
        (status = 400, description = "Negative, or (unit administrators) above the cap in force for the person's unit", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit or may not manage this person", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such person within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn set_user_quota(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<SetOrgUnitUserQuotaDto>,
) -> Result<Json<OrgUnitUserDto>, AppError> {
    Ok(Json(
        service(&state)?
            .set_user_quota(auth_user.id, id, dto.quota_bytes)
            .await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/org-units/users/{id}/sign-out",
    params(("id" = Uuid, Path, description = "Person")),
    responses(
        (status = 204, description = "Signed out of every browser and device"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller administers no unit or may not manage this person", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such person within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn sign_out_user(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    service(&state)?.sign_out_user(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/org-units/users/{id}/confirm",
    params(("id" = Uuid, Path, description = "Person")),
    responses(
        (status = 200, body = OrgUnitUserDto, description = "Confirmed (also when it already was)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller is not an organization administrator", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such person within the caller's reach", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "org-units",
)]
pub async fn confirm_user(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<OrgUnitUserDto>, AppError> {
    Ok(Json(service(&state)?.confirm_user(auth_user.id, id).await?))
}
