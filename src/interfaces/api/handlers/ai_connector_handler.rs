//! The AI connector, seen from the web app.
//!
//! * `GET /api/ai-connector`                          whether there is one, and its address
//! * `GET /api/ai-connector/connections`              the caller's connected apps and keys
//! * `DELETE /api/ai-connector/connections/{id}`      disconnect one
//! * `POST /api/ai-connector/keys`                    make a connection key
//! * `GET /api/ai-connector/requests/{flow}`          an app that asks to be connected
//! * `POST /api/ai-connector/requests/{flow}/approve` … yes
//! * `POST /api/ai-connector/requests/{flow}/deny`    … no
//! * `GET|PUT /api/admin/tenant/ai-connector`         the organization's choice
//!
//! What AI apps call themselves is not here but in `interfaces::mcp`. See
//! `docs/architecture/ai-connector.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use uuid::Uuid;

use crate::application::dtos::ai_connector_dto::{
    AiConnectionDto, AiConnectorDto, AiConnectorSettingsDto, AiSignInAnswerDto, AiSignInRequestDto,
    CreatedAiKeyDto, NewAiKeyDto, SetAiConnectorSettingsDto,
};
use crate::application::ports::scope_ports::{Condition, MinRole, Scope};
use crate::application::services::ai_connector_service::ConsentRefusal;
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::interfaces::api::cookie_auth::flow_browser_secret;
use crate::interfaces::api::policy_router::{GatedRouter, Policied, delete, get, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::mcp::addresses;
use crate::interfaces::middleware::auth::AuthUser;

/// Members only: what a guest or a link visitor was shown is not theirs to
/// hand on to an app. In the security area, like app passwords: each of
/// these is about what can open the caller's files without them.
const MEMBERS: [Condition; 2] = [
    Condition::role(MinRole::Internal),
    Condition::scope_by_verb(Scope::Security),
];

/// Nested at `/api/ai-connector`.
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/", get(get_ai_connector))
        .route("/connections", get(list_ai_connections))
        .route("/connections/{id}", delete(delete_ai_connection))
        .route("/keys", post(create_ai_key))
        .route("/requests/{flow}", get(get_ai_request))
        .route("/requests/{flow}/approve", post(approve_ai_request))
        .route("/requests/{flow}/deny", post(deny_ai_request))
        .policy(MEMBERS)
}

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/ai-connector", get(get_ai_connector_settings))
        .route("/tenant/ai-connector", put(set_ai_connector_settings))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

/// The web app shows its own text for each `error_type`.
fn consent_refused(refusal: ConsentRefusal) -> AppError {
    let (status, message, error_type) = match refusal {
        ConsentRefusal::Off => (
            StatusCode::NOT_FOUND,
            "AI apps are switched off here.",
            "AiConnectorOff",
        ),
        ConsentRefusal::Gone => (
            StatusCode::NOT_FOUND,
            "This request was answered already or has expired. Start again from the app.",
            "AiRequestGone",
        ),
        ConsentRefusal::OtherBrowser => (
            StatusCode::CONFLICT,
            "This request was started in another browser.",
            "AiRequestOtherBrowser",
        ),
        ConsentRefusal::AppNotAllowed => (
            StatusCode::FORBIDDEN,
            "Your organization does not allow this app.",
            "AiAppNotAllowed",
        ),
        ConsentRefusal::AppUnreadable => (
            StatusCode::BAD_GATEWAY,
            "What this app says about itself could not be read.",
            "AiAppUnreadable",
        ),
        ConsentRefusal::TooManyConnections => (
            StatusCode::CONFLICT,
            "You have as many AI connections as there can be. Disconnect one first.",
            "AiTooManyConnections",
        ),
    };
    AppError::new(status, message, error_type)
}

#[utoipa::path(
    get,
    path = "/api/ai-connector",
    responses(
        (status = 200, body = AiConnectorDto, description = "Whether the caller can connect AI apps, and the address to give them"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not for guests"),
    ),
    tag = "ai-connector",
)]
pub async fn get_ai_connector(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
) -> Result<Json<AiConnectorDto>, AppError> {
    let dto = state
        .applications
        .ai_connector_service
        .overview(&addresses(&state))
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    get,
    path = "/api/ai-connector/connections",
    responses(
        (status = 200, body = Vec<AiConnectionDto>, description = "The AI apps and keys that can read the caller's files, newest first. Also while the connector is off, so that they can be removed"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not for guests"),
    ),
    tag = "ai-connector",
)]
pub async fn list_ai_connections(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<Vec<AiConnectionDto>>, AppError> {
    let list = state
        .applications
        .ai_connector_service
        .connections(user.id)
        .await?;
    Ok(Json(list))
}

#[utoipa::path(
    delete,
    path = "/api/ai-connector/connections/{id}",
    params(("id" = Uuid, Path, description = "The connection's id")),
    responses(
        (status = 204, description = "Disconnected: its key or tokens stop working at once"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not for guests"),
        (status = 404, description = "The caller has no such connection", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "ai-connector",
)]
pub async fn delete_ai_connection(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    state
        .applications
        .ai_connector_service
        .disconnect(user.id, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/ai-connector/keys",
    request_body = NewAiKeyDto,
    responses(
        (status = 201, body = CreatedAiKeyDto, description = "The key. It is not shown again"),
        (status = 400, description = "No name, a lifetime that is not allowed, or too many connections", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The connector or its keys are switched off, or not for guests", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Not this shape"),
    ),
    tag = "ai-connector",
)]
pub async fn create_ai_key(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(wanted): Json<NewAiKeyDto>,
) -> Result<(StatusCode, Json<CreatedAiKeyDto>), AppError> {
    let created = state
        .applications
        .ai_connector_service
        .create_key(user.id, wanted)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    get,
    path = "/api/ai-connector/requests/{flow}",
    params(("flow" = String, Path, description = "The request, from the sign-in page's address")),
    responses(
        (status = 200, body = AiSignInRequestDto, description = "Which app asks, and where the answer goes"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "`AiAppNotAllowed`, or not for guests", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "`AiRequestGone` or `AiConnectorOff`", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "`AiRequestOtherBrowser`: it did not start in this browser", body = crate::interfaces::errors::ApiErrorBody),
        (status = 502, description = "`AiAppUnreadable`: what the app publishes about itself cannot be read or does not fit the request", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "ai-connector",
)]
pub async fn get_ai_request(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(flow): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AiSignInRequestDto>, AppError> {
    state
        .applications
        .ai_connector_service
        .request_details(user.id, &flow, flow_browser_secret(&headers, &flow))
        .await?
        .map(Json)
        .map_err(consent_refused)
}

#[utoipa::path(
    post,
    path = "/api/ai-connector/requests/{flow}/approve",
    params(("flow" = String, Path, description = "The request")),
    responses(
        (status = 200, body = AiSignInAnswerDto, description = "Send the browser to this address: it takes the app its code"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "`AiAppNotAllowed`, or not for guests", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "`AiRequestGone` or `AiConnectorOff`", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "`AiRequestOtherBrowser` or `AiTooManyConnections`", body = crate::interfaces::errors::ApiErrorBody),
        (status = 502, description = "`AiAppUnreadable`", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "ai-connector",
)]
pub async fn approve_ai_request(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(flow): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AiSignInAnswerDto>, AppError> {
    let browser = flow_browser_secret(&headers, &flow);
    state
        .applications
        .ai_connector_service
        .approve_request(user.id, &flow, browser, &addresses(&state))
        .await?
        .map(Json)
        .map_err(consent_refused)
}

#[utoipa::path(
    post,
    path = "/api/ai-connector/requests/{flow}/deny",
    params(("flow" = String, Path, description = "The request")),
    responses(
        (status = 200, body = AiSignInAnswerDto, description = "Send the browser to this address: it tells the app"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "`AiAppNotAllowed`, or not for guests", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "`AiRequestGone` or `AiConnectorOff`", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "`AiRequestOtherBrowser`", body = crate::interfaces::errors::ApiErrorBody),
        (status = 502, description = "`AiAppUnreadable`", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "ai-connector",
)]
pub async fn deny_ai_request(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(flow): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AiSignInAnswerDto>, AppError> {
    let browser = flow_browser_secret(&headers, &flow);
    state
        .applications
        .ai_connector_service
        .deny_request(user.id, &flow, browser, &addresses(&state))
        .await?
        .map(Json)
        .map_err(consent_refused)
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/ai-connector",
    responses(
        (status = 200, body = AiConnectorSettingsDto, description = "What this organization allows AI apps"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_ai_connector_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<AiConnectorSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .ai_connector_service
        .get_settings_with_perms(
            user.id,
            auth,
            state.authorization.as_ref(),
            &addresses(&state),
        )
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/ai-connector",
    request_body = SetAiConnectorSettingsDto,
    responses(
        (status = 200, body = AiConnectorSettingsDto, description = "Stored. Nothing is disconnected: what is no longer allowed stops working, and works again if the choice is taken back"),
        (status = 400, description = "An app that is not a host name, or too many", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 422, description = "Not this shape"),
    ),
    tag = "admin",
)]
pub async fn set_ai_connector_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(wanted): Json<SetAiConnectorSettingsDto>,
) -> Result<Json<AiConnectorSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .ai_connector_service
        .set_settings_with_perms(
            user.id,
            auth,
            state.authorization.as_ref(),
            wanted,
            &addresses(&state),
        )
        .await?;
    Ok(Json(dto))
}
