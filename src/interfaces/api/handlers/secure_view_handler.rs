//! Secure view (M3 phase F): what a secure viewer reaches, and the
//! organization's switch.
//!
//! * `GET /api/secure-view/status`                   is it on (any member)
//! * `GET /api/secure-view/files/{id}`               name, kind, page count
//! * `GET /api/secure-view/files/{id}/pages/{page}`  one page, watermarked PNG
//! * `GET /api/secure-view/folders/{id}`             a folder's entries
//! * `GET|PUT /api/admin/tenant/secure-view`         the switch (administrators)
//!
//! Thin: authenticate, then `SecureViewService`, which asks the engine for
//! `View`, checks the switch and audits. Users and external users; never a
//! public-link visitor (no name to watermark with). The viewer's username
//! and email for the watermark come from the authenticated caller.
//! See `docs/architecture/secure-view.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

use crate::application::dtos::secure_view_dto::{
    SecureViewFileDto, SecureViewFolderDto, SecureViewSettingsDto, SecureViewStatusDto,
    SetSecureViewSettingsDto,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::application::services::secure_view_service::Viewer;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Nested at `/api/secure-view` (files area; read only, so `files:ro`).
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/status", get(get_status))
        .route("/files/{id}", get(describe_file))
        .route("/files/{id}/pages/{page}", get(render_page))
        .route("/folders/{id}", get(list_folder))
}

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/secure-view", get(get_secure_view_settings))
        .route("/tenant/secure-view", put(set_secure_view_settings))
}

fn viewer(user: &AuthUser) -> Viewer<'_> {
    Viewer {
        id: user.id,
        username: &user.username,
        email: &user.email,
    }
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
    path = "/api/secure-view/status",
    responses(
        (status = 200, body = SecureViewStatusDto, description = "Whether the caller's organization has secure view on, so a client knows whether to offer the role when sharing"),
        (status = 401, description = "Authentication required"),
    ),
    tag = "secure-view",
)]
pub async fn get_status(
    State(state): State<Arc<AppState>>,
    _auth_user: AuthUser,
) -> Result<Json<SecureViewStatusDto>, AppError> {
    let enabled = state.applications.secure_view_service.status().await?;
    Ok(Json(SecureViewStatusDto { enabled }))
}

#[utoipa::path(
    get,
    path = "/api/secure-view/files/{id}",
    params(("id" = String, Path, description = "File id")),
    responses(
        (status = 200, body = SecureViewFileDto, description = "The file's name and kind, and how many pages can be drawn. Never its content or a way to it"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "This organization has secure view turned off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or the caller may not view it", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "Every page renderer, or the Office editor that makes a PDF of the file, is busy; try again shortly", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "secure-view",
)]
pub async fn describe_file(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<SecureViewFileDto>, AppError> {
    let dto = state
        .applications
        .secure_view_service
        .describe_with_perms(state.authorization.as_ref(), &viewer(&auth_user), &id)
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    get,
    path = "/api/secure-view/files/{id}/pages/{page}",
    params(
        ("id" = String, Path, description = "File id"),
        ("page" = u32, Path, description = "Page number, from 1 (a picture has one)"),
    ),
    responses(
        (status = 200, content_type = "image/png", body = Vec<u8>, description = "The page drawn as PNG with the viewer's name, email and the time across it. Not cached by the browser"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "This organization has secure view turned off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or the caller may not view it", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "`CannotPreview`: no picture, PDF or Office file this server can draw, too large, unreadable, password-protected, no such page, or too slow to draw", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "Every page renderer, or the Office editor that makes a PDF of the file, is busy; try again shortly", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "secure-view",
)]
pub async fn render_page(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, page)): Path<(String, u32)>,
) -> Result<Response, AppError> {
    let png = state
        .applications
        .secure_view_service
        .render_page_with_perms(state.authorization.as_ref(), &viewer(&auth_user), &id, page)
        .await?;
    let mut response = png.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    // The picture names the viewer: a shared cache must never serve it to
    // someone else, and the browser should not keep it.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

#[utoipa::path(
    get,
    path = "/api/secure-view/folders/{id}",
    params(("id" = String, Path, description = "Folder id")),
    responses(
        (status = 200, body = SecureViewFolderDto, description = "The folder's folders and files, by name; `kind` says which files can be opened"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "This organization has secure view turned off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such folder, or the caller may not view it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "secure-view",
)]
pub async fn list_folder(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<SecureViewFolderDto>, AppError> {
    let dto = state
        .applications
        .secure_view_service
        .list_folder_with_perms(state.authorization.as_ref(), &viewer(&auth_user), &id)
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/secure-view",
    responses(
        (status = 200, body = SecureViewSettingsDto, description = "Whether this organization lets its people share with the secure viewer role (off if never set)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_secure_view_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<SecureViewSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .secure_view_service
        .get_settings_with_perms(auth_user.id, auth, state.authorization.as_ref())
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/secure-view",
    request_body = SetSecureViewSettingsDto,
    responses(
        (status = 200, body = SecureViewSettingsDto, description = "Switched. Off: no new secure-viewer grants and no pages drawn; grants already made are kept"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 422, description = "Body not `{\"enabled\": bool}`"),
    ),
    tag = "admin",
)]
pub async fn set_secure_view_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<SetSecureViewSettingsDto>,
) -> Result<Json<SecureViewSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .secure_view_service
        .set_settings_with_perms(
            auth_user.id,
            auth,
            state.authorization.as_ref(),
            dto.enabled,
        )
        .await?;
    Ok(Json(dto))
}
