//! A tenant's virus scanning, for its administrators.
//!
//! * `GET    /api/admin/tenant/antivirus`                 the switch, and whether the server has a scanner.
//! * `PUT    /api/admin/tenant/antivirus`                 turn it on or off.
//! * `GET    /api/admin/tenant/quarantine`                uploads the scanner refused.
//! * `POST   /api/admin/tenant/quarantine/{id}/release`   deliver one, and allow its bytes from now on.
//! * `DELETE /api/admin/tenant/quarantine/{id}`           give one's content back to the store.
//! * `GET    /api/admin/tenant/antivirus/partly-scanned`  live files only partly scanned (too large).
//!
//! Thin: authenticate, parse, call `UploadScanService` (and its switch),
//! which own the admin check and the audit lines. The `/api/admin` nest
//! declares the role and scope (`routes.rs`). Admitted on every tenant's
//! hostnames (`middleware::tenant`, `/api/admin/tenant/*`): the switch and
//! the quarantine are the tenant's own, and row-level security keeps every
//! other tenant's out of reach. See `docs/architecture/virus-scanning.md`.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use uuid::Uuid;

use crate::application::dtos::antivirus_dto::{
    AntivirusSettingDto, PartlyScannedFileDto, PartlyScannedQuery, QuarantineItemDto,
    QuarantineListQuery, SetAntivirusSettingDto,
};
use crate::application::ports::antivirus_ports::QuarantineState;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

const DEFAULT_LIMIT: i64 = 50;

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/antivirus", get(get_antivirus_setting))
        .route("/tenant/antivirus", put(set_antivirus_setting))
        .route(
            "/tenant/antivirus/partly-scanned",
            get(list_partly_scanned_files),
        )
        .route("/tenant/quarantine", get(list_quarantine))
        .route(
            "/tenant/quarantine/{id}/release",
            post(release_quarantined_upload),
        )
        .route("/tenant/quarantine/{id}", delete(delete_quarantined_upload))
}

fn auth_service(
    state: &AppState,
) -> Result<&crate::application::services::auth_application_service::AuthApplicationService, AppError>
{
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

/// A malformed id names nothing: the same 404 as an unknown one.
fn parse_id(id: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(id).map_err(|_| AppError::not_found("Quarantined upload not found"))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/antivirus",
    responses(
        (status = 200, body = AntivirusSettingDto, description = "This organization's virus-scanning switch (the default for the server's mode if never set), and whether the server has a scanner"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_antivirus_setting(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<AntivirusSettingDto>, AppError> {
    let view = state
        .core
        .upload_scan
        .switch()
        .get_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
        )
        .await?;
    Ok(Json(view.into()))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/antivirus",
    request_body = SetAntivirusSettingDto,
    responses(
        (status = 200, body = AntivirusSettingDto, description = "Switch set. On: every upload is scanned before it is stored, and refused while the scanner cannot answer. Off: uploads are stored unscanned; the quarantine stays as it is"),
        (status = 400, description = "Malformed body", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn set_antivirus_setting(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<SetAntivirusSettingDto>,
) -> Result<Json<AntivirusSettingDto>, AppError> {
    let view = state
        .core
        .upload_scan
        .switch()
        .set_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            dto.enabled,
        )
        .await?;
    Ok(Json(view.into()))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/quarantine",
    params(QuarantineListQuery),
    responses(
        (status = 200, body = Vec<QuarantineItemDto>, description = "This organization's quarantined uploads, newest first"),
        (status = 400, description = "Unknown state or malformed query", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn list_quarantine(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Query(query): Query<QuarantineListQuery>,
) -> Result<Json<Vec<QuarantineItemDto>>, AppError> {
    let filter = match query.state.as_deref() {
        None => None,
        Some(raw) => Some(QuarantineState::parse(raw).ok_or_else(|| {
            AppError::bad_request("state must be held, releasing, released or deleted")
        })?),
    };
    let items = state
        .core
        .upload_scan
        .list_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            filter,
            query.limit.unwrap_or(DEFAULT_LIMIT),
            query.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(items.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/api/admin/tenant/quarantine/{id}/release",
    params(("id" = String, Path, description = "Quarantined upload id")),
    responses(
        (status = 200, body = QuarantineItemDto, description = "Released: delivered where it was going, as the user it was going as (a new file is renamed on a name clash; an existing file gets it as a new version). The same bytes now pass the scan in this organization"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 404, description = "No such held upload", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "It could not be delivered (the folder or file is gone, the user lost access or has no room); it stays held", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "admin",
)]
pub async fn release_quarantined_upload(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<QuarantineItemDto>, AppError> {
    let id = parse_id(&id)?;
    let item = state
        .core
        .upload_scan
        .release_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            state.applications.file_upload_service.as_ref(),
            id,
        )
        .await?;
    Ok(Json(item.into()))
}

#[utoipa::path(
    delete,
    path = "/api/admin/tenant/quarantine/{id}",
    params(("id" = String, Path, description = "Quarantined upload id")),
    responses(
        (status = 204, description = "Deleted: its content is given back to the store"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 404, description = "No such held upload", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "admin",
)]
pub async fn delete_quarantined_upload(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let id = parse_id(&id)?;
    state
        .core
        .upload_scan
        .delete_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            id,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/antivirus/partly-scanned",
    params(PartlyScannedQuery),
    responses(
        (status = 200, body = Vec<PartlyScannedFileDto>, description = "Live files whose content was stored after only its first part passed the scan (larger than OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE), newest scan first"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn list_partly_scanned_files(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Query(query): Query<PartlyScannedQuery>,
) -> Result<Json<Vec<PartlyScannedFileDto>>, AppError> {
    let files = state
        .core
        .upload_scan
        .list_partly_scanned_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            query.limit.unwrap_or(DEFAULT_LIMIT),
            query.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(files.into_iter().map(Into::into).collect()))
}
