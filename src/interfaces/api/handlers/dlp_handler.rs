//! A tenant's data protection (DLP rules and sensitivity labels).
//!
//! For its administrators, merged into the `/api/admin` nest (Admin role,
//! admin scope):
//!
//! * `GET /api/admin/tenant/dlp`           the policy, its version and the re-check progress.
//! * `PUT /api/admin/tenant/dlp`           replace the policy (labels, rules, unreadable files).
//! * `GET /api/admin/tenant/dlp/findings`  files with a label, by rule or by hand.
//!
//! For anyone with the file, merged into `/api/files`:
//!
//! * `GET /api/files/{id}/label`  the file's label and whether it may leave.
//! * `PUT /api/files/{id}/label`  set or remove it (or, as administrator, review it).
//!
//! Thin: authenticate, parse, call `DlpService`, which owns every check
//! and every audit line. Admitted on every tenant's hostnames
//! (`middleware::tenant`: `/api/admin/tenant/*`, `/api/files/*`); row-level
//! security keeps other tenants' policies and files out of reach. See
//! `docs/architecture/data-loss-prevention.md`.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, Query, State},
};
use uuid::Uuid;

use crate::application::dtos::dlp_dto::{
    DlpFindingsPageDto, DlpFindingsQuery, DlpPolicyDto, FileLabelDto, SetDlpPolicyDto,
    SetFileLabelDto,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/dlp", get(get_dlp_policy))
        .route("/tenant/dlp", put(set_dlp_policy))
        .route("/tenant/dlp/findings", get(list_dlp_findings))
}

/// Merged into the `/api/files` router. Not visitor-reachable: a link
/// visitor sees the file, never its classification.
pub fn file_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/{id}/label", get(get_file_label))
        .route("/{id}/label", put(set_file_label))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

/// A malformed id names nothing: the same 404 as an unknown one.
fn parse_file_id(id: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(id).map_err(|_| AppError::not_found("File not found"))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/dlp",
    responses(
        (status = 200, body = DlpPolicyDto, description = "This organization's data-protection policy (off, with no labels or rules, if never set), whether this server can check content, and whether every file has been checked against the current version"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_dlp_policy(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<DlpPolicyDto>, AppError> {
    let view = state
        .applications
        .dlp_service
        .get_policy_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
        )
        .await?;
    Ok(Json(view))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/dlp",
    request_body = SetDlpPolicyDto,
    responses(
        (status = 200, body = DlpPolicyDto, description = "Policy replaced; its version goes up and every file is checked again. On: files that match a blocking rule or carry a blocking label cannot be shared by public link or with outside users, nor downloaded by them; files not yet checked against this version are held back the same way until they are"),
        (status = 400, description = "Invalid policy (duplicate key, a rule naming an unknown label, a pattern that does not compile, a limit exceeded)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 409, description = "This server cannot check content (content search is off), or the policy removes a label that is still on files", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Body not a policy (unknown field, missing field, wrong type)"),
    ),
    tag = "admin",
)]
pub async fn set_dlp_policy(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<SetDlpPolicyDto>,
) -> Result<Json<DlpPolicyDto>, AppError> {
    let view = state
        .applications
        .dlp_service
        .set_policy_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            dto,
        )
        .await?;
    Ok(Json(view))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/dlp/findings",
    params(DlpFindingsQuery),
    responses(
        (status = 200, body = DlpFindingsPageDto, description = "Live files with a label (set by hand, or found by a rule of the current policy version), by file id. Match counts only: the matched text is never stored"),
        (status = 400, description = "Malformed query (limit out of range)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn list_dlp_findings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Query(query): Query<DlpFindingsQuery>,
) -> Result<Json<DlpFindingsPageDto>, AppError> {
    let page = state
        .applications
        .dlp_service
        .findings_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            query.label,
            query.after,
            query.limit,
        )
        .await?;
    Ok(Json(page))
}

#[utoipa::path(
    get,
    path = "/api/files/{id}/label",
    params(("id" = String, Path, description = "File ID")),
    responses(
        (status = 200, body = FileLabelDto, description = "The file's label (by hand and by rule), whether it has been checked against the current policy, and whether it may be shared outside the organization (with the reason when not)"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "File not found or not readable", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "files",
)]
pub async fn get_file_label(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<FileLabelDto>, AppError> {
    let file_id = parse_file_id(&id)?;
    let view = state
        .applications
        .dlp_service
        .get_file_label_with_perms(auth_user.id, state.authorization.as_ref(), file_id)
        .await?;
    Ok(Json(view))
}

#[utoipa::path(
    put,
    path = "/api/files/{id}/label",
    params(("id" = String, Path, description = "File ID")),
    request_body = SetFileLabelDto,
    responses(
        (status = 200, body = FileLabelDto, description = "Label set. Raising it needs edit rights on the file; lowering or removing it needs manage rights; a review (an administrator's decision about this exact content, which then overrides the rules) needs the administrator role"),
        (status = 400, description = "Unknown label", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not allowed to change this file's label", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "File not found or not readable", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Data protection is off in this organization", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Body not a label change (unknown field, wrong type)"),
    ),
    tag = "files",
)]
pub async fn set_file_label(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
    Json(dto): Json<SetFileLabelDto>,
) -> Result<Json<FileLabelDto>, AppError> {
    let file_id = parse_file_id(&id)?;
    let view = state
        .applications
        .dlp_service
        .set_file_label_with_perms(
            auth_user.id,
            auth_service(&state)?,
            state.authorization.as_ref(),
            file_id,
            dto,
        )
        .await?;
    Ok(Json(view))
}
