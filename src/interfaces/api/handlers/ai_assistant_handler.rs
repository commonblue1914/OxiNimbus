//! The built-in AI assistant, seen from the web app.
//!
//! * `GET /api/ai-assistant`                       whether there is one, and where questions go
//! * `POST /api/ai-assistant/ask`                  ask; the answer comes as server-sent events
//! * `GET|PUT /api/admin/tenant/ai-assistant`      the organization's model
//! * `POST /api/admin/tenant/ai-assistant/test`    whether that model answers
//!
//! Nothing here decides what the assistant may read: every file is asked
//! for as the person who asks, in `AiFilesService`. See
//! `docs/architecture/ai-assistant.md`.

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

use crate::application::dtos::ai_assistant_dto::{
    AiAssistantDto, AiAssistantEventDto, AiAssistantSettingsDto, AiAssistantTestDto,
    AskAiAssistantDto, SetAiAssistantSettingsDto,
};
use crate::application::ports::scope_ports::{Access, Condition, MinRole, Scope};
use crate::application::services::ai_assistant_service::{self, AskRefusal};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::common::tenant_context;
use crate::interfaces::api::policy_router::{GatedRouter, Policied, get, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::mcp::addresses;
use crate::interfaces::middleware::auth::AuthUser;

/// Members only, as the connector: what a guest or a link visitor was
/// shown is not theirs to hand to a model. In the files area, read only:
/// the assistant reads the caller's files and changes nothing, so a
/// credential that may read files may ask, whatever the verb.
const MEMBERS: [Condition; 2] = [
    Condition::role(MinRole::Internal),
    Condition::scope(Scope::Files, Access::ReadOnly),
];

/// Nested at `/api/ai-assistant`.
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/", get(get_ai_assistant))
        .route("/ask", post(ask_ai_assistant))
        .policy(MEMBERS)
}

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/ai-assistant", get(get_ai_assistant_settings))
        .route("/tenant/ai-assistant", put(set_ai_assistant_settings))
        .route("/tenant/ai-assistant/test", post(test_ai_assistant))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

/// The web app shows its own text for each `error_type`.
fn ask_refused(refusal: AskRefusal) -> AppError {
    match refusal {
        AskRefusal::Off => AppError::new(
            StatusCode::NOT_FOUND,
            "There is no AI assistant here.",
            "AiAssistantOff",
        ),
        AskRefusal::Busy => AppError::new(
            StatusCode::CONFLICT,
            "Your last question is still being answered.",
            "AiAssistantBusy",
        ),
        AskRefusal::BadConversation(why) => {
            AppError::new(StatusCode::BAD_REQUEST, why, "AiAssistantBadConversation")
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/ai-assistant",
    responses(
        (status = 200, body = AiAssistantDto, description = "Whether the caller's organization has an assistant, and the host its questions and file text go to"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not for guests"),
    ),
    tag = "ai-assistant",
)]
pub async fn get_ai_assistant(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
) -> Result<Json<AiAssistantDto>, AppError> {
    Ok(Json(
        state.applications.ai_assistant_service.overview().await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/ai-assistant/ask",
    request_body = AskAiAssistantDto,
    responses(
        (status = 200, content_type = "text/event-stream", body = String, description = "Server-sent events, each one an `AiAssistantEventDto` as JSON: what the assistant is doing (`searching`, `listing`, `reading`), then one `answer` or `error`, after which the stream ends. The conversation is not stored: send it again, with the answer added, to go on"),
        (status = 400, description = "Not a conversation that ends with a question, or too long", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not for guests"),
        (status = 404, description = "No assistant here", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The caller's last question is still being answered", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Not this shape"),
        (status = 429, description = "Too many questions in a minute", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "ai-assistant",
)]
pub async fn ask_ai_assistant(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(asked): Json<AskAiAssistantDto>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, AppError> {
    // Counted per person and organization, before anything is looked up.
    let who = format!(
        "{}:{}",
        tenant_context::current()
            .map(|t| t.as_uuid().to_string())
            .unwrap_or_default(),
        user.id
    );
    if state.ai_ask_rate_limiter.check_and_increment(&who).is_err() {
        ai_assistant_service::note_rate_limited(user.id);
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many questions at once. Try again in a minute.",
            "RateLimited",
        ));
    }

    let asking = state
        .applications
        .ai_assistant_service
        .take_up(user.id, asked.messages)
        .await?
        .map_err(ask_refused)?;

    // The answer is worked out in its own task, in the caller's
    // organization. When the browser goes away the receiver is dropped,
    // and the task stops at its next step.
    let (events, received) = mpsc::channel::<AiAssistantEventDto>(16);
    let here = addresses(&state);
    let caller_id = user.id;
    let task_state = state.clone();
    tenant_context::spawn(async move {
        task_state
            .applications
            .ai_assistant_service
            .answer_with_perms(
                task_state.authorization.as_ref(),
                caller_id,
                &here,
                asking,
                events,
            )
            .await;
    });

    let stream = ReceiverStream::new(received).map(|event| {
        Ok(Event::default()
            .json_data(&event)
            .unwrap_or_else(|_| Event::default().data(r#"{"type":"error","reason":"failed"}"#)))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/ai-assistant",
    responses(
        (status = 200, body = AiAssistantSettingsDto, description = "The organization's model for the built-in assistant. A stored key is never returned, only whether there is one"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_ai_assistant_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<AiAssistantSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .ai_assistant_service
        .get_settings_with_perms(user.id, auth, state.authorization.as_ref())
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/ai-assistant",
    request_body = SetAiAssistantSettingsDto,
    responses(
        (status = 200, body = AiAssistantSettingsDto, description = "Stored. `api_key`: leave out or null to keep the stored key, an empty string to remove it. A stored key is dropped when the address moves to another host and no new key comes with it"),
        (status = 400, description = "An address this server may not call, or switched on without an address and a model", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 422, description = "Not this shape"),
    ),
    tag = "admin",
)]
pub async fn set_ai_assistant_settings(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(wanted): Json<SetAiAssistantSettingsDto>,
) -> Result<Json<AiAssistantSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .ai_assistant_service
        .set_settings_with_perms(user.id, auth, state.authorization.as_ref(), wanted)
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    post,
    path = "/api/admin/tenant/ai-assistant/test",
    responses(
        (status = 200, body = AiAssistantTestDto, description = "Whether the stored model answered one fixed sentence. Nothing of the organization is sent"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn test_ai_assistant(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<AiAssistantTestDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .ai_assistant_service
        .test_with_perms(user.id, auth, state.authorization.as_ref())
        .await?;
    Ok(Json(dto))
}
