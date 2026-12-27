//! Office editing: what the caller's organization opens documents with,
//! and its administrators' choice of editors.
//!
//! * `GET /api/office-editing`                    the editors (any member)
//! * `GET|PUT /api/admin/tenant/office-editing`   the choice (administrators)
//!
//! Present whether or not the operator set up an editor, so a client can
//! ask. Opening a document is `GET /api/wopi/editor-url`
//! (`wopi_handler`). See `docs/architecture/office-editors.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;

use crate::application::dtos::office_editor_dto::{
    OfficeEditorsDto, OfficeSettingsDto, SetOfficeSettingsDto,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Nested at `/api/office-editing` (files area; read only, so `files:ro`).
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new().route("/", get(get_office_editors))
}

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/office-editing", get(get_office_settings))
        .route("/tenant/office-editing", put(set_office_settings))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

#[utoipa::path(
    get,
    path = "/api/office-editing",
    responses(
        (status = 200, body = OfficeEditorsDto, description = "The Office editors the caller's organization uses and what each opens, its default first; none while Office editing is off"),
        (status = 401, description = "Authentication required"),
    ),
    tag = "wopi",
)]
pub async fn get_office_editors(
    State(state): State<Arc<AppState>>,
    // A share visitor cannot open an editor, so is not told of any.
    _user: AuthUser,
) -> Result<Json<OfficeEditorsDto>, AppError> {
    let offer = state
        .applications
        .office_editor_service
        .member_editors()
        .await?;
    Ok(Json(offer))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/office-editing",
    responses(
        (status = 200, body = OfficeSettingsDto, description = "The server's editors and which of them this organization uses"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_office_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<OfficeSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .office_editor_service
        .get_settings_with_perms(auth_user.id, auth, state.authorization.as_ref())
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/office-editing",
    request_body = SetOfficeSettingsDto,
    responses(
        (status = 200, body = OfficeSettingsDto, description = "Stored. A document that is open in an editor taken away here can still be saved and closed there"),
        (status = 400, description = "An editor this server does not have, no editor at all, or a default that is not allowed", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 422, description = "Not this shape"),
    ),
    tag = "admin",
)]
pub async fn set_office_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(wanted): Json<SetOfficeSettingsDto>,
) -> Result<Json<OfficeSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .office_editor_service
        .set_settings_with_perms(auth_user.id, auth, state.authorization.as_ref(), wanted)
        .await?;
    Ok(Json(dto))
}
