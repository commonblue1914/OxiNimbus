//! Comments and suggested edits on files (M4), and the organization's
//! switch.
//!
//! * `GET|POST /api/files/{id}/comments`                      a file's discussion
//! * `PATCH|DELETE /api/files/{id}/comments/{comment_id}`     edit, delete (or moderate)
//! * `POST /api/files/{id}/comments/{comment_id}/resolve|reopen`
//! * `GET|POST /api/files/{id}/suggestions`                   suggested edits
//! * `GET|PUT /api/files/{id}/suggestions/{suggestion_id}`    one, with its diff; update it
//! * `POST /api/files/{id}/suggestions/{suggestion_id}/accept|reject|withdraw`
//! * `GET /api/comments/status`                               is it on (any member)
//! * `GET|PUT /api/admin/tenant/comments`                     the switch (administrators)
//!
//! Thin: authenticate, then `CommentService` / `SuggestionService`, which
//! ask the engine for `Read`, `Comment`, `Update` or `Manage` on the file,
//! check the switch and audit refusals. Users and external users; never a
//! public-link visitor. See `docs/architecture/comments-and-suggestions.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use uuid::Uuid;

use crate::application::dtos::comment_dto::{
    CommentSettingsDto, CommentWriteResultDto, CommentsStatusDto, CreateCommentDto,
    DecideSuggestionDto, FileCommentsDto, FileSuggestionsDto, SetCommentSettingsDto,
    SuggestionDetailDto, UpdateCommentDto, WriteSuggestionDto,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, patch, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Merged into the `/api/files` nest (files area: reading needs
/// `files:ro`, writing `files:rw`).
pub fn file_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/{id}/comments", get(list_comments))
        .route("/{id}/comments", post(create_comment))
        .route("/{id}/comments/{comment_id}", patch(update_comment))
        .route("/{id}/comments/{comment_id}", delete(delete_comment))
        .route("/{id}/comments/{comment_id}/resolve", post(resolve_thread))
        .route("/{id}/comments/{comment_id}/reopen", post(reopen_thread))
        .route("/{id}/suggestions", get(list_suggestions))
        .route("/{id}/suggestions", post(create_suggestion))
        .route("/{id}/suggestions/{suggestion_id}", get(get_suggestion))
        .route("/{id}/suggestions/{suggestion_id}", put(update_suggestion))
        .route(
            "/{id}/suggestions/{suggestion_id}/accept",
            post(accept_suggestion),
        )
        .route(
            "/{id}/suggestions/{suggestion_id}/reject",
            post(reject_suggestion),
        )
        .route(
            "/{id}/suggestions/{suggestion_id}/withdraw",
            post(withdraw_suggestion),
        )
}

/// Nested at `/api/comments` (files area; read only).
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new().route("/status", get(get_status))
}

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/comments", get(get_comment_settings))
        .route("/tenant/comments", put(set_comment_settings))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

/// A malformed id names nothing: the same 404 as an unknown one.
fn parse_id(id: &str, what: &str) -> Result<Uuid, AppError> {
    Uuid::parse_str(id).map_err(|_| AppError::not_found(format!("{what} not found")))
}

// ── Comments ────────────────────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/files/{id}/comments",
    params(("id" = String, Path, description = "File id")),
    responses(
        (status = 200, body = FileCommentsDto, description = "The file's threads (open and resolved, oldest first), the people they name, and what the caller may do"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may only view the file (secure view), or this organization has comments turned off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or the caller may not read it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn list_comments(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<FileCommentsDto>, AppError> {
    let dto = state
        .applications
        .comment_service
        .list_with_perms(state.authorization.as_ref(), auth_user.id, &id)
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/comments",
    params(("id" = String, Path, description = "File id")),
    request_body = CreateCommentDto,
    responses(
        (status = 201, body = CommentWriteResultDto, description = "Written. People it mentions who can read the file are told; `unreachable_mentions` lists the names that reached nobody"),
        (status = 400, description = "Empty or too long, a bad anchor, an anchor on a reply, or more than 20 mentions", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not comment on this file, or this organization has comments turned off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or thread, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The thread's first comment was deleted, or the file has as many comments as it can keep", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn create_comment(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
    Json(dto): Json<CreateCommentDto>,
) -> Result<(StatusCode, Json<CommentWriteResultDto>), AppError> {
    let written = state
        .applications
        .comment_service
        .create_with_perms(state.authorization.as_ref(), auth_user.id, &id, dto)
        .await?;
    Ok((StatusCode::CREATED, Json(written)))
}

#[utoipa::path(
    patch,
    path = "/api/files/{id}/comments/{comment_id}",
    params(
        ("id" = String, Path, description = "File id"),
        ("comment_id" = String, Path, description = "Comment id"),
    ),
    request_body = UpdateCommentDto,
    responses(
        (status = 200, body = CommentWriteResultDto, description = "Changed. People newly mentioned are told"),
        (status = 400, description = "Empty or too long, or more than 20 mentions", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not the comment's author, the caller may not comment, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or comment (or it was deleted), or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn update_comment(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, comment_id)): Path<(String, String)>,
    Json(dto): Json<UpdateCommentDto>,
) -> Result<Json<CommentWriteResultDto>, AppError> {
    let comment_id = parse_id(&comment_id, "Comment")?;
    let written = state
        .applications
        .comment_service
        .update_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            comment_id,
            dto,
        )
        .await?;
    Ok(Json(written))
}

#[utoipa::path(
    delete,
    path = "/api/files/{id}/comments/{comment_id}",
    params(
        ("id" = String, Path, description = "File id"),
        ("comment_id" = String, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Deleted (or already was): its text is gone, its place in the thread stays"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Neither its author (with the right to comment) nor someone who manages the file, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or comment, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn delete_comment(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let comment_id = parse_id(&comment_id, "Comment")?;
    state
        .applications
        .comment_service
        .delete_with_perms(state.authorization.as_ref(), auth_user.id, &id, comment_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_resolved(
    state: &AppState,
    auth_user: &AuthUser,
    id: &str,
    comment_id: &str,
    resolved: bool,
) -> Result<StatusCode, AppError> {
    let comment_id = parse_id(comment_id, "Comment thread")?;
    state
        .applications
        .comment_service
        .set_resolved_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            id,
            comment_id,
            resolved,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/comments/{comment_id}/resolve",
    params(
        ("id" = String, Path, description = "File id"),
        ("comment_id" = String, Path, description = "Any comment of the thread"),
    ),
    responses(
        (status = 204, description = "The thread is resolved (or already was)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not comment on this file, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or thread, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn resolve_thread(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    set_resolved(&state, &auth_user, &id, &comment_id, true).await
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/comments/{comment_id}/reopen",
    params(
        ("id" = String, Path, description = "File id"),
        ("comment_id" = String, Path, description = "Any comment of the thread"),
    ),
    responses(
        (status = 204, description = "The thread is open again (or already was)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not comment on this file, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or thread, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn reopen_thread(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    set_resolved(&state, &auth_user, &id, &comment_id, false).await
}

// ── Suggestions ─────────────────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/files/{id}/suggestions",
    params(("id" = String, Path, description = "File id")),
    responses(
        (status = 200, body = FileSuggestionsDto, description = "The file's suggested edits without their text (open ones first, then the latest settled ones, at most 200), and what the caller may do"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may only view the file (secure view), or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or the caller may not read it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn list_suggestions(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<FileSuggestionsDto>, AppError> {
    let dto = state
        .applications
        .suggestion_service
        .list_with_perms(state.authorization.as_ref(), auth_user.id, &id)
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/suggestions",
    params(("id" = String, Path, description = "File id")),
    request_body = WriteSuggestionDto,
    responses(
        (status = 201, body = SuggestionDetailDto, description = "Proposed. Whoever created or last changed the file, if they may update it, and anyone mentioned are told"),
        (status = 400, description = "Too long, not text, changes nothing, or more than 20 mentions", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not comment on this file, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or the caller may not read it", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Too many open suggestions on this file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "`base_content_hash` is neither the file's content nor a version it keeps", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Not a JSON body of this shape", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn create_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<String>,
    Json(dto): Json<WriteSuggestionDto>,
) -> Result<(StatusCode, Json<SuggestionDetailDto>), AppError> {
    let detail = state
        .applications
        .suggestion_service
        .create_with_perms(state.authorization.as_ref(), auth_user.id, &id, dto)
        .await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

#[utoipa::path(
    get,
    path = "/api/files/{id}/suggestions/{suggestion_id}",
    params(
        ("id" = String, Path, description = "File id"),
        ("suggestion_id" = String, Path, description = "Suggestion id"),
    ),
    responses(
        (status = 200, body = SuggestionDetailDto, description = "The suggestion, its text, how it stands against the file now (`merge`), the diff, and for one that is behind a text to update it from"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may only view the file (secure view), or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or suggestion, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn get_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, suggestion_id)): Path<(String, String)>,
) -> Result<Json<SuggestionDetailDto>, AppError> {
    let suggestion_id = parse_id(&suggestion_id, "Suggestion")?;
    let detail = state
        .applications
        .suggestion_service
        .get_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            suggestion_id,
        )
        .await?;
    Ok(Json(detail))
}

#[utoipa::path(
    put,
    path = "/api/files/{id}/suggestions/{suggestion_id}",
    params(
        ("id" = String, Path, description = "File id"),
        ("suggestion_id" = String, Path, description = "Suggestion id"),
    ),
    request_body = WriteSuggestionDto,
    responses(
        (status = 200, body = SuggestionDetailDto, description = "Updated (typically brought up to date with the file)"),
        (status = 400, description = "Too long, not text, changes nothing, or more than 20 mentions", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not its author, the caller may not comment, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or suggestion, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Already settled, or a reviewer is applying it right now", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "`base_content_hash` is neither the file's content nor a version it keeps", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Not a JSON body of this shape", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn update_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, suggestion_id)): Path<(String, String)>,
    Json(dto): Json<WriteSuggestionDto>,
) -> Result<Json<SuggestionDetailDto>, AppError> {
    let suggestion_id = parse_id(&suggestion_id, "Suggestion")?;
    let detail = state
        .applications
        .suggestion_service
        .revise_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            suggestion_id,
            dto,
        )
        .await?;
    Ok(Json(detail))
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/suggestions/{suggestion_id}/accept",
    params(
        ("id" = String, Path, description = "File id"),
        ("suggestion_id" = String, Path, description = "Suggestion id"),
    ),
    request_body = DecideSuggestionDto,
    responses(
        (status = 200, body = SuggestionDetailDto, description = "Applied: the file now holds the suggested text, merged with any change made since (`merged`); its previous content is kept as a version. The author is told"),
        (status = 400, description = "Note too long", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not update the file, comments are off, or the content was refused by the virus scanner (`ContentQuarantined`)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or suggestion, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "`SuggestionConflict`: the file changed since and the changes touch the same lines, or the starting content is no longer kept (its author can update it); `Conflict`: already settled, or another reviewer is applying it", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The file was saved while this was being applied; try again", body = crate::interfaces::errors::ApiErrorBody),
        (status = 423, description = "`FileLocked`: the file is open in an Office editor, and overwriting it would lose what is being typed there", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The content could not be scanned for viruses; try again shortly", body = crate::interfaces::errors::ApiErrorBody),
        (status = 507, description = "Over the storage quota", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn accept_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, suggestion_id)): Path<(String, String)>,
    Json(dto): Json<DecideSuggestionDto>,
) -> Result<Json<SuggestionDetailDto>, AppError> {
    let suggestion_id = parse_id(&suggestion_id, "Suggestion")?;
    let detail = state
        .applications
        .suggestion_service
        .accept_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            suggestion_id,
            dto,
        )
        .await?;
    Ok(Json(detail))
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/suggestions/{suggestion_id}/reject",
    params(
        ("id" = String, Path, description = "File id"),
        ("suggestion_id" = String, Path, description = "Suggestion id"),
    ),
    request_body = DecideSuggestionDto,
    responses(
        (status = 200, body = SuggestionDetailDto, description = "Rejected; the file is unchanged. The author is told"),
        (status = 400, description = "Note too long", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The caller may not update the file, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or suggestion, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Already settled, or another reviewer is applying it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn reject_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, suggestion_id)): Path<(String, String)>,
    Json(dto): Json<DecideSuggestionDto>,
) -> Result<Json<SuggestionDetailDto>, AppError> {
    let suggestion_id = parse_id(&suggestion_id, "Suggestion")?;
    let detail = state
        .applications
        .suggestion_service
        .reject_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            suggestion_id,
            dto,
        )
        .await?;
    Ok(Json(detail))
}

#[utoipa::path(
    post,
    path = "/api/files/{id}/suggestions/{suggestion_id}/withdraw",
    params(
        ("id" = String, Path, description = "File id"),
        ("suggestion_id" = String, Path, description = "Suggestion id"),
    ),
    responses(
        (status = 200, body = SuggestionDetailDto, description = "Withdrawn by its author; the file is unchanged"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not its author, or comments are off", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file or suggestion, or the caller may not read the file", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Already settled, or a reviewer is applying it", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "comments",
)]
pub async fn withdraw_suggestion(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path((id, suggestion_id)): Path<(String, String)>,
) -> Result<Json<SuggestionDetailDto>, AppError> {
    let suggestion_id = parse_id(&suggestion_id, "Suggestion")?;
    let detail = state
        .applications
        .suggestion_service
        .withdraw_with_perms(
            state.authorization.as_ref(),
            auth_user.id,
            &id,
            suggestion_id,
        )
        .await?;
    Ok(Json(detail))
}

// ── The organization's switch ───────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/comments/status",
    responses(
        (status = 200, body = CommentsStatusDto, description = "Whether the caller's organization has comments and suggested edits on, so a client knows whether to show them"),
        (status = 401, description = "Authentication required"),
    ),
    tag = "comments",
)]
pub async fn get_status(
    State(state): State<Arc<AppState>>,
    _auth_user: AuthUser,
) -> Result<Json<CommentsStatusDto>, AppError> {
    let enabled = state.applications.comment_service.status().await?;
    Ok(Json(CommentsStatusDto { enabled }))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/comments",
    responses(
        (status = 200, body = CommentSettingsDto, description = "Whether this organization lets its people comment on files and suggest edits (the server default, on, if never set)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
    ),
    tag = "admin",
)]
pub async fn get_comment_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<CommentSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .comment_service
        .get_settings_with_perms(auth_user.id, auth, state.authorization.as_ref())
        .await?;
    Ok(Json(dto))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/comments",
    request_body = SetCommentSettingsDto,
    responses(
        (status = 200, body = CommentSettingsDto, description = "Switched. Off: comments and suggestions are hidden and no new ones are taken; nothing is deleted"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required"),
        (status = 422, description = "Body not `{\"enabled\": bool}`"),
    ),
    tag = "admin",
)]
pub async fn set_comment_settings(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<SetCommentSettingsDto>,
) -> Result<Json<CommentSettingsDto>, AppError> {
    let auth = auth_service(&state)?;
    let dto = state
        .applications
        .comment_service
        .set_settings_with_perms(
            auth_user.id,
            auth,
            state.authorization.as_ref(),
            dto.enabled,
        )
        .await?;
    Ok(Json(dto))
}
