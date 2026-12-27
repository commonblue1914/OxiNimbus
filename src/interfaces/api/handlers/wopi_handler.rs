//! WOPI protocol handler.
//!
//! What an Office editor (Collabora Online, ONLYOFFICE Docs) calls to read
//! and save a document, and the page that opens one in a browser.
//!
//! * `GET  /wopi/files/{id}`           CheckFileInfo
//! * `POST /wopi/files/{id}`           locks, rename, "Save as"
//! * `GET  /wopi/files/{id}/contents`  GetFile
//! * `POST /wopi/files/{id}/contents`  PutFile
//! * `GET  /wopi/edit/{id}`            the host page
//! * `GET  /api/wopi/editor-url`       opens a session (signed-in callers)
//!
//! The protocol routes carry an `?access_token=` instead of a sign-in;
//! [`WopiSession`] decides who that is. What the person may do is asked
//! of the authorization engine at EVERY request: a grant withdrawn while
//! a document is open ends reading and saving there and then.
//!
//! Design: docs/architecture/office-editors.md. Operators:
//! docs/config/wopi.md.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get, post};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::application::dtos::file_dto::FileDto;
use crate::application::ports::antivirus_ports::{UploadDoor, UploadTarget};
use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::ports::file_ports::FileManagementUseCase;
use crate::application::ports::file_ports::FileRetrievalUseCase;
use crate::application::ports::office_editor_ports::{
    ActionUrlParams, EditorKind, EditorLock, LockOutcome, LockRequest,
};
use crate::application::ports::storage_ports::ContentGuard;
use crate::application::services::office_editor_service::{
    CONVERT, EDIT, EditorPick, NoEditor, VIEW, extension_of, split_name,
};
use crate::application::services::wopi_token_service::WopiGrant;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::{tenant_context, utf7};
use crate::domain::services::authorization::{Permission, Resource, Subject};
use crate::domain::services::name_conflict::ConflictPolicy;
use crate::domain::services::path_service::validate_storage_name;
use crate::infrastructure::services::pg_acl_engine::PgAclEngine;
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;
use crate::interfaces::upload_ingest::{self, UploadOrigin};

use super::wopi_session::wopi_src;
pub use super::wopi_session::{WopiSession, WopiState, WopiTokenQuery, WopiUrls};

const LOCK: HeaderName = HeaderName::from_static("x-wopi-lock");
const ITEM_VERSION: HeaderName = HeaderName::from_static("x-wopi-itemversion");
/// The longest lock value the protocol allows.
const MAX_LOCK_LEN: usize = 1024;

/// CheckFileInfo response (WOPI spec). A field that does not apply is left
/// out: editors do not expect `null`.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CheckFileInfoResponse {
    base_file_name: String,
    owner_id: String,
    size: u64,
    user_id: String,
    version: String,
    supports_locks: bool,
    supports_get_lock: bool,
    supports_extended_lock_length: bool,
    supports_update: bool,
    supports_rename: bool,
    user_can_write: bool,
    user_can_rename: bool,
    user_can_not_write_relative: bool,
    user_friendly_name: String,
    post_message_origin: String,
    last_modified_time: String,
    close_url: String,
    close_post_message: bool,
    host_view_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_edit_url: Option<String>,
}

/// Ids in the form the protocol asks for: letters and digits.
fn wopi_id(id: Uuid) -> String {
    id.simple().to_string()
}

/// When the content last changed, as both editors read it.
fn last_modified(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn text_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// The lock a request names. `Err`: it names one no editor may use.
fn lock_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Response> {
    match headers.get(name) {
        None => Ok(None),
        Some(value) => match value.to_str() {
            Ok(lock) if !lock.is_empty() && lock.len() <= MAX_LOCK_LEN => Ok(Some(lock)),
            _ => Err(StatusCode::BAD_REQUEST.into_response()),
        },
    }
}

/// A file that is gone and a right that is missing look the same to the
/// editor; the engine has audited the second. Anything else is ours, and
/// says so: an editor ends the person's session on a 404.
fn refused(error: DomainError) -> Response {
    match error.kind {
        ErrorKind::NotFound | ErrorKind::AccessDenied => StatusCode::NOT_FOUND.into_response(),
        _ => AppError::from(error).into_response(),
    }
}

/// 409 with the lock that is in the way, empty when there is none.
fn lock_conflict(session: &WopiSession, held: Option<&EditorLock>) -> Response {
    let lock = held.map_or("", |l| l.lock_id.as_str());
    let mut response = (StatusCode::CONFLICT, [(LOCK, lock)]).into_response();
    if held.is_some_and(|l| l.editor != session.editor_id()) {
        // Collabora shows it.
        response.headers_mut().insert(
            HeaderName::from_static("x-wopi-lockfailurereason"),
            HeaderValue::from_static("The document is open in another editor."),
        );
    }
    response
}

/// Refuse a save so that the person learns why. Collabora shows the
/// `Message` of a 428 and keeps the document open, but takes a 401, 403
/// or 404 for the end of the session.
async fn save_refused(session: &WopiSession, error: AppError) -> Response {
    let for_good = error.status_code.is_client_error()
        || error.status_code == StatusCode::INSUFFICIENT_STORAGE;
    if for_good && session.editor_kind().await == EditorKind::Collabora {
        return (
            StatusCode::PRECONDITION_REQUIRED,
            Json(json!({ "Message": error.message })),
        )
            .into_response();
    }
    error.into_response()
}

/// What the person behind `session` may do with its file, asked now.
async fn require(
    state: &WopiState,
    session: &WopiSession,
    permission: Permission,
) -> Result<(), Response> {
    state
        .app_state
        .authorization
        .require(
            Subject::User(session.user),
            permission,
            Resource::File(session.file),
        )
        .await
        .map_err(refused)
}

fn token_for_writing(session: &WopiSession) -> Result<(), Response> {
    if session.claims.can_write {
        return Ok(());
    }
    Err(session.refuse(StatusCode::UNAUTHORIZED, "token_for_reading"))
}

/// The token was made for writing, and the person still may.
async fn require_write(state: &WopiState, session: &WopiSession) -> Result<(), Response> {
    token_for_writing(session)?;
    require(state, session, Permission::Update).await
}

async fn file_of(state: &WopiState, session: &WopiSession) -> Result<FileDto, Response> {
    state
        .app_state
        .applications
        .file_retrieval_service
        .get_file(&session.claims.file_id)
        .await
        .map_err(refused)
}

async fn current_lock(
    state: &WopiState,
    session: &WopiSession,
) -> Result<Option<EditorLock>, Response> {
    state
        .lock_service
        .current(session.file)
        .await
        .map_err(refused)
}

fn folder_of(file: &FileDto) -> Option<Uuid> {
    file.folder_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// GET /wopi/files/{file_id} — CheckFileInfo
async fn check_file_info(session: WopiSession, State(state): State<WopiState>) -> Response {
    let authz = state.app_state.authorization.as_ref();
    let subject = Subject::User(session.user);
    // Independent lookups, overlapped (benches/ROUND12.md §5). PutFile asks
    // for `Update` itself.
    let (read_gate, file, may_update) = tokio::join!(
        require(&state, &session, Permission::Read),
        file_of(&state, &session),
        authz.check(subject, Permission::Update, Resource::File(session.file)),
    );
    if let Err(response) = read_gate {
        return response;
    }
    let file = match file {
        Ok(file) => file,
        Err(response) => return response,
    };
    let may_update = match may_update {
        Ok(may_update) => may_update,
        Err(error) => return refused(error),
    };
    // Someone who lost the right to write since the token was made does not
    // join those who have it. Opened anew, they get a session apart.
    if !may_update && !session.claims.apart {
        return session.refuse(StatusCode::NOT_FOUND, "may_no_longer_write");
    }
    let can_write = session.claims.can_write && may_update;
    let can_save_as = match folder_of(&file) {
        Some(folder) if can_write => authz
            .check(subject, Permission::Create, Resource::Folder(folder))
            .await
            .unwrap_or(false),
        _ => false,
    };

    let public = state.urls.public_for(session.claims.host.as_deref());
    Json(CheckFileInfoResponse {
        // `created_by` is empty once that account is deleted; the field is
        // required, and nothing here is decided by it.
        owner_id: wopi_id(file.created_by.unwrap_or(session.user)),
        size: file.size,
        user_id: wopi_id(session.user),
        version: file.etag,
        supports_locks: true,
        supports_get_lock: true,
        supports_extended_lock_length: true,
        supports_update: can_write,
        supports_rename: can_write,
        user_can_write: can_write,
        user_can_rename: can_write,
        user_can_not_write_relative: !can_save_as,
        user_friendly_name: session.claims.username.clone(),
        post_message_origin: origin_of(&public),
        last_modified_time: last_modified(file.modified_at),
        close_url: public,
        close_post_message: true,
        host_view_url: session.page(&state, &file.id, VIEW),
        host_edit_url: may_update.then(|| session.page(&state, &file.id, EDIT)),
        base_file_name: file.name,
    })
    .into_response()
}

/// GET /wopi/files/{file_id}/contents — GetFile
///
/// Streamed; memory use does not depend on the file's size.
async fn get_file(
    session: WopiSession,
    State(state): State<WopiState>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = require(&state, &session, Permission::Read).await {
        return response;
    }
    let file = match file_of(&state, &session).await {
        Ok(file) => file,
        Err(response) => return response,
    };
    let at_most = text_header(&headers, "x-wopi-maxexpectedsize").and_then(|v| v.parse().ok());
    if at_most.is_some_and(|max: u64| file.size > max) {
        return StatusCode::PRECONDITION_FAILED.into_response();
    }
    match state
        .app_state
        .applications
        .file_retrieval_service
        .get_file_stream(&session.claims.file_id)
        .await
    {
        Ok(stream) => (
            [
                (ITEM_VERSION, file.etag.as_str()),
                (header::CONTENT_TYPE, "application/octet-stream"),
            ],
            Body::from_stream(std::pin::Pin::from(stream)),
        )
            .into_response(),
        Err(error) => refused(error),
    }
}

/// POST /wopi/files/{file_id}/contents — PutFile
///
/// The new content of the document. What it replaces is kept as a version,
/// as for every other write.
///
/// The save must name the lock its editor holds. Without one only an empty
/// file may be filled, which is how a new document starts: anything else
/// would be a write nobody was protected from.
async fn put_file(
    session: WopiSession,
    State(state): State<WopiState>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    match save(&state, &session, &headers, request.into_body()).await {
        Ok(response) | Err(response) => response,
    }
}

async fn save(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    require_write(state, session).await?;

    let lock = lock_header(headers, "x-wopi-lock")?;
    if let Some(id) = lock {
        apply_lock(state, session, renewal(session, id)).await?;
    }
    let file = file_of(state, session).await?;
    let guard = match lock {
        Some(id) => ContentGuard::under_editor_lock(id),
        None if file.size == 0 => ContentGuard::expecting(Some(&file.content_hash)),
        None => {
            let held = current_lock(state, session).await?;
            return Err(lock_conflict(session, held.as_ref()));
        }
    };

    // Collabora says which content it loaded. Another one now (written
    // while the lock had run out) is the person's to decide about: it
    // asks, and saves again without this header to overwrite.
    let loaded = text_header(headers, "x-cool-wopi-timestamp")
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
    if loaded.is_some_and(|at| at.timestamp() != file.modified_at.timestamp()) {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "COOLStatusCode": 1010,
                "LastModifiedTime": last_modified(file.modified_at),
            })),
        )
            .into_response());
    }

    let ingested = match upload_ingest::ingest_body_to_cas(
        body,
        &state.app_state.core.blob_handler,
        &file.name,
        &file.mime_type,
        state.app_state.core.config.storage.max_upload_size,
        None,
    )
    .await
    {
        Ok(ingested) => ingested,
        Err(error) => {
            tracing::warn!(
                target: "oxicloud::wopi",
                file_id = %session.file,
                error = %error.message,
                "An Office editor's save did not arrive whole"
            );
            return Err(save_refused(session, error).await);
        }
    };

    // The virus scan sees an editor's save like any other upload.
    let admitted = match upload_ingest::admit(
        &state.app_state.core.upload_scan,
        ingested,
        UploadOrigin::user(
            UploadDoor::Wopi,
            session.user,
            UploadTarget::File(session.file),
        ),
    )
    .await
    {
        Ok(admitted) => admitted,
        Err(error) => return Err(save_refused(session, error).await),
    };

    match state
        .app_state
        .applications
        .file_upload_service
        .replace_content_with_perms(
            session.user,
            &session.claims.file_id,
            admitted.stored(),
            None,
            guard.signed(session.signed),
        )
        .await
    {
        Ok(saved) => Ok((
            [(ITEM_VERSION, saved.etag.as_str())],
            Json(json!({ "LastModifiedTime": last_modified(saved.modified_at) })),
        )
            .into_response()),
        // Someone took the lock, or filled the empty file, meanwhile.
        Err(error)
            if matches!(
                error.kind,
                ErrorKind::FileLocked | ErrorKind::PreconditionFailed
            ) =>
        {
            let held = current_lock(state, session).await?;
            Err(lock_conflict(session, held.as_ref()))
        }
        Err(error) => {
            tracing::warn!(
                target: "oxicloud::wopi",
                file_id = %session.file,
                %error,
                "An Office editor's save was not stored"
            );
            Err(match error.kind {
                ErrorKind::NotFound | ErrorKind::AccessDenied => refused(error),
                _ => save_refused(session, AppError::from(error)).await,
            })
        }
    }
}

async fn check_quota(
    state: &WopiState,
    session: &WopiSession,
    folder: Option<Uuid>,
    bytes: u64,
) -> Result<(), AppError> {
    match &state.app_state.storage_usage_service {
        Some(usage) => Ok(usage
            .check_upload_quotas_into(session.user, folder, bytes)
            .await?),
        None => Ok(()),
    }
}

/// Go on holding `lock_id`.
///
/// A token without an editor is from before OxiNimbus knew several, and so
/// may its session be: the lock was in the memory of the server that ran
/// then, and is in no row. It is taken anew, or the work in a document that
/// was open during that upgrade could not be saved any more.
fn renewal<'a>(session: &WopiSession, lock_id: &'a str) -> LockRequest<'a> {
    match session.claims.editor {
        Some(_) => LockRequest::Renew(lock_id),
        None => LockRequest::Acquire(lock_id),
    }
}

/// Ask for a change of the file's lock. `Err` is the answer to give.
async fn apply_lock(
    state: &WopiState,
    session: &WopiSession,
    request: LockRequest<'_>,
) -> Result<(), Response> {
    match state
        .lock_service
        .apply(session.file, session.editor_id(), session.user, request)
        .await
    {
        Ok(LockOutcome::Granted) => Ok(()),
        Ok(LockOutcome::Conflict(held)) => Err(lock_conflict(session, held.as_ref())),
        Err(error) => Err(refused(error)),
    }
}

/// POST /wopi/files/{file_id} — the operation is in `X-WOPI-Override`.
async fn file_operations(
    session: WopiSession,
    State(state): State<WopiState>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let done = match text_header(&headers, "x-wopi-override").unwrap_or("") {
        "LOCK" => lock(&state, &session, &headers).await,
        "REFRESH_LOCK" => refresh_lock(&state, &session, &headers).await,
        "UNLOCK" => unlock(&state, &session, &headers).await,
        "GET_LOCK" => get_lock(&state, &session).await,
        "RENAME_FILE" => rename(&state, &session, &headers).await,
        "PUT_RELATIVE" => save_as(&state, &session, &headers, request.into_body()).await,
        // DELETE, PUT_USER_INFO and whatever comes: CheckFileInfo does not
        // offer them.
        _ => Ok(StatusCode::NOT_IMPLEMENTED.into_response()),
    };
    match done {
        Ok(response) | Err(response) => response,
    }
}

/// An operation on a lock has to say which.
fn named_lock(headers: &HeaderMap) -> Result<&str, Response> {
    lock_header(headers, "x-wopi-lock")?.ok_or_else(|| StatusCode::BAD_REQUEST.into_response())
}

/// The version goes with every lock answer, so an editor notices content
/// that changed before it held the lock.
async fn lock_granted(state: &WopiState, session: &WopiSession) -> Result<Response, Response> {
    let file = file_of(state, session).await?;
    Ok([(ITEM_VERSION, file.etag.as_str())].into_response())
}

async fn lock(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    require_write(state, session).await?;
    let new = named_lock(headers)?;
    let request = match lock_header(headers, "x-wopi-oldlock")? {
        Some(old) => LockRequest::Exchange { old, new },
        None => LockRequest::Acquire(new),
    };
    apply_lock(state, session, request).await?;
    lock_granted(state, session).await
}

async fn refresh_lock(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    require_write(state, session).await?;
    apply_lock(state, session, renewal(session, named_lock(headers)?)).await?;
    lock_granted(state, session).await
}

/// Also for someone who lost the right to write since they opened the
/// document: their editor closing it is what frees it for the others.
async fn unlock(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    token_for_writing(session)?;
    let released = apply_lock(state, session, LockRequest::Release(named_lock(headers)?)).await;
    if let Err(conflict) = released {
        // The answer names the lock that is held, and whoever knows it can
        // save. So it is only for someone who may.
        require(state, session, Permission::Update).await?;
        return Err(conflict);
    }
    Ok(StatusCode::OK.into_response())
}

async fn get_lock(state: &WopiState, session: &WopiSession) -> Result<Response, Response> {
    require_write(state, session).await?;
    let held = current_lock(state, session).await?;
    let lock = held.as_ref().map_or("", |l| l.lock_id.as_str());
    Ok([(LOCK, lock)].into_response())
}

/// RENAME_FILE: `X-WOPI-RequestedName` is the new name without its
/// extension, which stays.
async fn rename(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    require_write(state, session).await?;
    if let Some(held) = current_lock(state, session).await?
        && lock_header(headers, "x-wopi-lock")? != Some(held.lock_id.as_str())
    {
        return Err(lock_conflict(session, Some(&held)));
    }
    let not_that_name = |why: &'static str| {
        (
            StatusCode::BAD_REQUEST,
            [(
                HeaderName::from_static("x-wopi-invalidfilenameerror"),
                HeaderValue::from_static(why),
            )],
        )
            .into_response()
    };
    let wanted = text_header(headers, "x-wopi-requestedname").and_then(utf7::decode);
    let Some(wanted) = wanted.filter(|w| validate_storage_name(w).is_ok()) else {
        return Err(not_that_name("This file name cannot be used."));
    };
    let file = file_of(state, session).await?;
    let name = match split_name(&file.name) {
        (_, Some(ext)) => format!("{wanted}.{ext}"),
        (_, None) => wanted,
    };
    match state
        .app_state
        .applications
        .file_management_service
        .rename_file_with_perms(&session.claims.file_id, session.user, &name)
        .await
    {
        Ok(renamed) => Ok(Json(json!({ "Name": split_name(&renamed.name).0 })).into_response()),
        Err(error) if error.kind == ErrorKind::AlreadyExists => Err(not_that_name(
            "There is already a file with this name in the folder.",
        )),
        Err(error) if error.kind == ErrorKind::InvalidInput => {
            Err(not_that_name("This file name cannot be used."))
        }
        Err(error) => Err(refused(error)),
    }
}

/// PUT_RELATIVE: the body becomes a new file beside this one ("Save as",
/// or an old format converted to one that can be edited).
///
/// It never replaces a file. A suggested name is adjusted until it is
/// free, and an exact one that is taken is refused; an editor that asks to
/// overwrite gets 501, which the protocol has for hosts that don't.
async fn save_as(
    state: &WopiState,
    session: &WopiSession,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    // What CheckFileInfo said with `UserCanNotWriteRelative`.
    if !session.claims.can_write {
        return Err(StatusCode::NOT_IMPLEMENTED.into_response());
    }
    require(state, session, Permission::Read).await?;
    let file = file_of(state, session).await?;
    let Some(folder) = folder_of(&file) else {
        return Err(StatusCode::NOT_IMPLEMENTED.into_response());
    };
    state
        .app_state
        .authorization
        .require(
            Subject::User(session.user),
            Permission::Create,
            Resource::Folder(folder),
        )
        .await
        .map_err(refused)?;

    let suggested = text_header(headers, "x-wopi-suggestedtarget");
    let exact = text_header(headers, "x-wopi-relativetarget");
    let (name, on_conflict) = match (suggested, exact) {
        (Some(suggested), None) => (
            suggested_name(&file.name, utf7::decode(suggested).as_deref()),
            ConflictPolicy::Rename,
        ),
        (None, Some(exact)) => {
            let exact = utf7::decode(exact).filter(|n| validate_storage_name(n).is_ok());
            let Some(exact) = exact else {
                return Err(StatusCode::BAD_REQUEST.into_response());
            };
            (exact, ConflictPolicy::Fail)
        }
        // They exclude each other, and one is needed.
        _ => return Err(StatusCode::NOT_IMPLEMENTED.into_response()),
    };

    let blob_handler = &state.app_state.core.blob_handler;
    let ingested = match upload_ingest::ingest_body_to_cas(
        body,
        blob_handler,
        &name,
        "application/octet-stream",
        state.app_state.core.config.storage.max_upload_size,
        None,
    )
    .await
    {
        Ok(ingested) => ingested,
        Err(error) => return Err(save_refused(session, error).await),
    };
    if let Err(error) = check_quota(state, session, Some(folder), ingested.size).await {
        upload_ingest::discard_ingested(blob_handler, &ingested).await;
        return Err(save_refused(session, error).await);
    }
    let admitted = match upload_ingest::admit(
        &state.app_state.core.upload_scan,
        ingested,
        UploadOrigin::user(
            UploadDoor::Wopi,
            session.user,
            UploadTarget::Folder(Some(folder)),
        ),
    )
    .await
    {
        Ok(admitted) => admitted,
        Err(error) => return Err(save_refused(session, error).await),
    };
    let saved = state
        .app_state
        .applications
        .file_upload_service
        .save_new_file_resolving(
            name.clone(),
            Some(folder.to_string()),
            admitted.content_type.clone(),
            admitted.stored(),
            session.user,
            None,
            on_conflict,
        )
        .await;
    let saved = match saved {
        Ok((saved, _)) => saved,
        Err(error) if error.kind == ErrorKind::AlreadyExists => {
            let overwrite = text_header(headers, "x-wopi-overwriterelativetarget")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
            return Err(if overwrite {
                StatusCode::NOT_IMPLEMENTED
            } else {
                StatusCode::CONFLICT
            }
            .into_response());
        }
        Err(error) => return Err(save_refused(session, AppError::from(error)).await),
    };

    let (token, _) = state
        .token_service
        .derive(&session.claims, &saved.id, true, false)
        .map_err(refused)?;
    let src = session.wopi_src(state, &saved.id);
    Ok(Json(json!({
        "Name": saved.name,
        "Url": format!("{src}?access_token={}", urlencoding::encode(&token)),
        "HostEditUrl": session.page(state, &saved.id, EDIT),
        "HostViewUrl": session.page(state, &saved.id, VIEW),
    }))
    .into_response())
}

/// The name for a file saved beside `original`. A suggestion that starts
/// with a dot is only an extension. It must not be refused, so one that
/// cannot be used as it is, is changed until it can.
fn suggested_name(original: &str, suggestion: Option<&str>) -> String {
    let wanted = match suggestion {
        Some(ext) if ext.starts_with('.') => format!("{}{ext}", split_name(original).0),
        Some(name) => name.to_owned(),
        None => original.to_owned(),
    };
    let usable = wanted.trim().replace(['/', '\\', '\0'], "_");
    if validate_storage_name(&usable).is_ok() {
        usable
    } else {
        original.to_owned()
    }
}

/// Parameters for the editor URL API endpoint.
#[derive(Deserialize)]
pub struct EditorUrlParams {
    pub file_id: String,
    #[serde(default = "default_action")]
    pub action: String,
    /// The editor the person picked. `None`: the organization's default.
    pub editor: Option<String>,
    /// The language of the person's web app.
    pub lang: Option<String>,
}

fn default_action() -> String {
    EDIT.to_string()
}

/// Response from the editor URL API endpoint.
#[derive(Serialize, utoipa::ToSchema)]
pub struct EditorUrlResponse {
    /// The editor's own address for this document. The host page posts
    /// the token there. A client does not need it: the host page passes the
    /// editor's messages on, so they come from this server's own origin.
    pub editor_url: String,
    /// A WOPI access token scoped to this file and this caller's ACTUAL
    /// rights: whether it can write comes from the caller's Update
    /// permission, not from the requested action.
    pub access_token: String,
    /// When `access_token` expires, in milliseconds since 1970.
    pub access_token_ttl: i64,
    /// The editor that opens it: the one asked for, the organization's
    /// default, or the one the document is already being edited in.
    pub editor: String,
    /// What it opens for: `edit`, `view` or `convert`. `view` also when
    /// editing was asked for and the caller, or the editor, can't.
    pub action: String,
    /// Whether the caller may have a copy of the file in a format that can
    /// be edited (`action=convert`): they may change the file, and add one
    /// to its folder.
    pub can_convert: bool,
}

/// Resolve the WOPI mint target: gate on real permissions and derive
/// the `can_write` flag from the caller's ACTUAL Update rights.
///
/// Prior behaviour used a naive `requested_action != "view"` heuristic
/// so a Viewer clicking "Edit in Collabora" received a write-capable
/// token, promoting themselves to Editor for the token's TTL. The
/// memory note `wopi-authz-bypass` fix #12 calls this out explicitly.
///
/// Returns the file and whether this caller may write it at all.
///
/// Contract:
///
/// 1. **Read** is the bar to open the file in any mode. If the caller
///    has no Read grant, return 404 (anti-enum — same shape as "no such
///    file").
/// 2. **Update** determines the answer — INDEPENDENT of what the client's
///    action said. A Viewer who requested `action=edit` gets a token with
///    `can_write=false` and Collabora opens in view mode; the token stays
///    authorised for view-only ops and put_file will 404 at redemption
///    regardless.
/// 3. The callers respect `action=view` as a downgrade: an Editor can
///    explicitly request view mode (co-browsing a doc without accidentally
///    editing) and get `can_write=false`.
///
/// The `PgAclEngine::require`/`check` calls emit structured audit
/// lines on denial (`authz.denied` event), so a Viewer's "edit"
/// attempt shows up in the audit stream as a rejected Update check.
async fn authorize_wopi_access<S: FileRetrievalUseCase>(
    authz: &PgAclEngine,
    file_retrieval: &S,
    file_id: &str,
    caller_id: uuid::Uuid,
    // Does the CREDENTIAL carry `files:rw`? Separate from `has_update`,
    // which is the grant: "may this user edit this file" and "may this
    // credential write files at all" are different questions, and the
    // editor must be read-only if either says no.
    //
    // A `bool` rather than a `ScopeSet`, because only ONE of the two
    // callers has a caller to read scopes from — see their call sites.
    scope_allows_write: bool,
) -> Result<(crate::application::dtos::file_dto::FileDto, bool), StatusCode> {
    let file_uuid = uuid::Uuid::parse_str(file_id).map_err(|_| StatusCode::NOT_FOUND)?;

    // The Read gate (step 1), the metadata fetch and the Update probe
    // (step 2) are independent — overlapped with `tokio::join!`
    // (benches/ROUND12.md §5); results evaluated in the original order.
    //
    // Step 2 rationale — can_write reflects real Update, not the client's
    // action-string. `check` returns bool without throwing; failure
    // just means the caller lacks Update, so we degrade the token to
    // read-only. Deliberately no `require` there — a Viewer opening
    // the file is legitimate; only the write claim is suppressed.
    let (read_gate, file, has_update) = tokio::join!(
        authz.require(
            Subject::User(caller_id),
            Permission::Read,
            Resource::File(file_uuid),
        ),
        file_retrieval.get_file(file_id),
        authz.check(
            Subject::User(caller_id),
            Permission::Update,
            Resource::File(file_uuid),
        )
    );
    read_gate.map_err(|_| StatusCode::NOT_FOUND)?;
    let file = file.map_err(|_| StatusCode::NOT_FOUND)?;
    let has_update = has_update.unwrap_or(false);

    // The SCOPE axis lands here, at the MINT, and that is the only place
    // it can: the WOPI protocol surface is called by the editor
    // (Collabora/OnlyOffice) presenting a WOPI token, so there is no
    // caller credential to inspect by then. Freezing the decision into
    // the token's `can_write` bit means a narrow credential opens a
    // READ-ONLY editor rather than one that accepts keystrokes the
    // server will refuse on `PutFile` — the same reasoning as the collab
    // `0x01` frame rule, where the ack tells the client `can_write:
    // false` so the editor renders read-only instead of appearing to
    // work.
    Ok((file, has_update && scope_allows_write))
}

/// Which editor opens a file, and for what. `requested` is a wish: whoever
/// may not write gets the document to read.
async fn pick_editor(
    state: &WopiState,
    file_name: &str,
    requested: &str,
    can_write: bool,
    editor: Option<&str>,
    held_by: Option<&str>,
) -> Result<EditorPick, AppError> {
    let actions: &[&'static str] = match requested {
        CONVERT if can_write => &[CONVERT],
        _ if can_write => &[EDIT, VIEW],
        _ => &[VIEW, EDIT],
    };
    let ext = extension_of(file_name);
    state
        .editors
        .pick(&ext, actions, editor, held_by)
        .await?
        .map_err(|none| no_editor(none, &ext))
}

/// Whether a converted copy can be stored beside `file`. The editor only
/// finds out after it made one, and has nothing better to say then than
/// that it did not work.
async fn may_add_beside(state: &WopiState, caller: Uuid, file: &FileDto) -> bool {
    let Some(folder) = folder_of(file) else {
        return false;
    };
    state
        .app_state
        .authorization
        .check(
            Subject::User(caller),
            Permission::Create,
            Resource::Folder(folder),
        )
        .await
        .unwrap_or(false)
}

fn no_editor(why: NoEditor, ext: &str) -> AppError {
    let (status, kind, message) = match why {
        NoEditor::Off => (
            StatusCode::FORBIDDEN,
            "OfficeEditingOff",
            "Office editing is turned off for your organization.".to_owned(),
        ),
        NoEditor::ForThisType => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "NoOfficeEditor",
            format!("No editor available for .{ext} files"),
        ),
        NoEditor::HeldByDisallowed => (
            StatusCode::CONFLICT,
            "OpenInAnotherEditor",
            "This document is being edited in an editor your organization no longer uses. \
             Try again when it is closed there."
                .to_owned(),
        ),
        NoEditor::Unreachable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "OfficeEditorUnreachable",
            "The Office editor does not answer at the moment. Please try again.".to_owned(),
        ),
    };
    AppError::new(status, message, kind)
}

/// GET /api/wopi/editor-url — opens a document in an Office editor: which
/// one, its address, and a token for this person and this file.
#[utoipa::path(
    get,
    path = "/api/wopi/editor-url",
    params(
        ("file_id" = String, Query, description = "The file to open (UUID)"),
        ("action" = Option<String>, Query, description = "`edit` (default), `view`, or `convert` (an old format, into a new file that can be edited). It is a REQUEST, not a grant: the minted token's write capability comes from the caller's real Update permission."),
        ("editor" = Option<String>, Query, description = "The editor to use, an `id` from `GET /api/office-editing`. Default: the organization's. While someone edits the document in another one, that one."),
        ("lang" = Option<String>, Query, description = "Language for the editor, BCP 47 (`de`, `pt-BR`)"),
    ),
    responses(
        (status = 200, description = "The editor's address and a freshly minted WOPI token", body = EditorUrlResponse),
        (status = 401, description = "Not signed in, or a share visitor — `AuthUser` requires role >= User and `CallerKind::Visitor` reports `Anonymous`, so a ring cannot open an editor. A visitor downloads the file instead.", body = crate::interfaces::errors::ApiErrorBody),
        (status = 403, description = "The organization has Office editing off (`OfficeEditingOff`), or `convert` was asked for and the caller may not store a copy (`NoCopyAllowed`)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such file, or no Read permission on it"),
        (status = 409, description = "It is being edited in an editor the organization no longer allows (`OpenInAnotherEditor`)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "No editor opens this file type that way (`NoOfficeEditor`)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The editor does not answer (`OfficeEditorUnreachable`)", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "wopi"
)]
pub async fn get_editor_url(
    auth_user: AuthUser,
    Query(params): Query<EditorUrlParams>,
    State(state): State<WopiState>,
) -> Result<Json<EditorUrlResponse>, Response> {
    let (file, may_write) = authorize_wopi_access(
        state.app_state.authorization.as_ref(),
        state.app_state.applications.file_retrieval_service.as_ref(),
        &params.file_id,
        auth_user.id,
        // The credential's own set. This is the door where the scope
        // axis can still be asked — `auth_user` exists here because the
        // browser calls this one.
        auth_user.scopes.allows(
            crate::application::ports::scope_ports::Scope::Files,
            crate::application::ports::scope_ports::Access::ReadWrite,
        ),
    )
    .await
    .map_err(IntoResponse::into_response)?;
    let can_write = may_write && params.action != VIEW;
    let apart = !may_write;
    let can_convert = may_write && may_add_beside(&state, auth_user.id, &file).await;
    if params.action == CONVERT && !can_convert {
        tracing::info!(
            target: "audit",
            event = "wopi.request_refused",
            reason = "no_copy_allowed",
            caller_id = %auth_user.id,
            file_id = %file.id,
            "👮🏻‍♂️ Office editor request refused: no_copy_allowed",
        );
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "You can't save a copy of this file in its folder.",
            "NoCopyAllowed",
        )
        .into_response());
    }

    // Two editors would each save their own copy of an open document, so
    // whoever wants to edit one joins the editor it is open in. Converting
    // makes a new file and disturbs nobody.
    let held = match Uuid::parse_str(&file.id) {
        Ok(id) if can_write && params.action != CONVERT => {
            state.lock_service.current(id).await.map_err(refused)?
        }
        _ => None,
    };
    let pick = pick_editor(
        &state,
        &file.name,
        &params.action,
        can_write,
        params.editor.as_deref(),
        held.as_ref().map(|l| l.editor.as_str()),
    )
    .await
    .map_err(IntoResponse::into_response)?;

    let profile = pick.editor.profile();
    let host = tenant_context::request_authority();
    let editor_url = pick.editor.action_url(
        pick.capabilities.kind,
        &pick.action,
        ActionUrlParams {
            wopi_src: &wopi_src(&state.urls, profile, host.as_deref(), &file.id, apart),
            language: params.lang.as_deref().filter(|l| is_language_tag(l)),
        },
    );
    let (access_token, access_token_ttl) = state
        .token_service
        .mint(WopiGrant {
            file_id: &file.id,
            user_id: &auth_user.id.to_string(),
            username: &auth_user.username,
            editor: &profile.id,
            can_write: can_write && pick.action_name != VIEW,
            apart,
        })
        .map_err(refused)?;
    Ok(Json(EditorUrlResponse {
        editor_url,
        access_token,
        access_token_ttl,
        editor: profile.id.clone(),
        action: pick.action_name.to_owned(),
        can_convert,
    }))
}

fn is_language_tag(raw: &str) -> bool {
    (2..=35).contains(&raw.len()) && raw.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// What the host page is asked for, beside its token.
#[derive(Deserialize)]
struct HostPageQuery {
    access_token: String,
    action: Option<String>,
    lang: Option<String>,
}

/// GET /wopi/edit/{file_id} — the page an editor runs in.
///
/// Returns a minimal HTML page that POSTs the access token to the editor
/// iframe, and passes the editor's messages (closed, renamed, loaded) on to
/// the web app that frames this page: an editor talks to the page around
/// it, which is this one.
async fn host_page(
    Path(file_id): Path<String>,
    Query(query): Query<HostPageQuery>,
    State(state): State<WopiState>,
) -> Result<Response, Response> {
    let mut session = WopiSession::of_browser(&state, &file_id, &query.access_token).await?;

    // Asked again although the token is good: the rights may have changed.
    // The scope axis was applied when the token was made, and reaches us
    // as `can_write: false`; there is no caller here to ask it of.
    let requested = match query.action.as_deref() {
        _ if !session.claims.can_write => VIEW,
        Some(CONVERT) => CONVERT,
        Some(VIEW) => VIEW,
        _ => EDIT,
    };
    let (file, may_write) = authorize_wopi_access(
        state.app_state.authorization.as_ref(),
        state.app_state.applications.file_retrieval_service.as_ref(),
        &file_id,
        session.user,
        true,
    )
    .await
    .map_err(IntoResponse::into_response)?;
    session.claims.apart |= !may_write;
    let can_write = may_write && requested != VIEW;
    let pick = pick_editor(
        &state,
        &file.name,
        requested,
        can_write,
        Some(session.editor_id()),
        None,
    )
    .await
    .map_err(IntoResponse::into_response)?;
    let editor_url = pick.editor.action_url(
        pick.capabilities.kind,
        &pick.action,
        ActionUrlParams {
            wopi_src: &session.wopi_src(&state, &file.id),
            language: query.lang.as_deref().filter(|l| is_language_tag(l)),
        },
    );

    // From the rights as they are now, never more than the token had, and
    // not for longer: this page is no way to renew one.
    let (token, ttl) = state
        .token_service
        .derive(
            &session.claims,
            &file.id,
            can_write && pick.action_name != VIEW,
            session.claims.apart,
        )
        .map_err(refused)?;

    // Escape HTML entities in anything interpolated into the markup
    // below. `editor_url` comes from the admin-configured discovery
    // document, so it is not attacker-controlled in a normal
    // deployment — but it lands in an HTML attribute, and a stray `"`
    // in a hand-edited discovery XML would otherwise break out of it.
    let safe_name = crate::common::text::escape_markup(&file.name);
    let safe_editor_url = crate::common::text::escape_markup(&editor_url);
    let safe_token = crate::common::text::escape_markup(&token);

    // Per-response nonce for the one inline <script> (the message relay
    // and the auto-submit) and the one inline <style>. A nonce rather than 'unsafe-inline'
    // so the page's CSP can stay closed: nothing but these two blocks
    // can execute or style here.
    //
    // `Uuid::new_v4` is 122 bits of randomness, regenerated per
    // response — well past what a nonce needs, and already a dependency
    // (no base64/rand plumbing for one string).
    let nonce = uuid::Uuid::new_v4().simple().to_string();

    // THE POINT OF THIS PAGE. The editor handshake is a cross-origin
    // form POST carrying a WOPI access token, and the origin it goes to
    // is operator config (`OXICLOUD_WOPI_DISCOVERY_URL`), unknowable
    // when the SPA is built. The SPA's own policy is a build-time
    // <meta>, so it could only permit that POST by allowing a whole
    // SCHEME (`form-action https:`) — which excludes a cleartext editor
    // entirely and, for everyone else, lets ANY https origin receive a
    // token-bearing form.
    //
    // Rendering the handshake here instead moves the decision to where
    // the value is known: this response names the ONE origin, computed
    // from the same discovery document the POST targets. Cleartext,
    // loopback, internal DNS and TLS hosts all work, and no policy
    // anywhere has to say `https:`.
    //
    // `frame-ancestors 'self'` + the explicit `X-Frame-Options:
    // SAMEORIGIN` below: the SPA frames this page. The global layer
    // defaults XFO to DENY and only skips responses that set their own
    // (see `middleware::security_headers`), so this header is what
    // makes the page embeddable at all.
    let editor_origin = origin_of(&editor_url);
    let editor_origin_js = json!(editor_origin);
    let csp = format!(
        "default-src 'none'; \
         script-src 'nonce-{nonce}'; \
         style-src 'nonce-{nonce}'; \
         form-action {editor_origin}; \
         frame-src {editor_origin}; \
         frame-ancestors 'self'; \
         base-uri 'none'"
    );

    let html = format!(
        r#"<!DOCTYPE html>
<html>
<head>
    <meta charset="utf-8">
    <title>{safe_name} - OxiNimbus Editor</title>
    <style nonce="{nonce}">
        body {{ margin: 0; overflow: hidden; }}
        iframe {{ width: 100%; height: 100vh; border: none; }}
    </style>
</head>
<body>
    <form id="wopi_form" action="{safe_editor_url}" method="post" target="wopi_frame">
        <input name="access_token" value="{safe_token}" type="hidden"/>
        <input name="access_token_ttl" value="{ttl}" type="hidden"/>
    </form>
    <iframe name="wopi_frame" title="{safe_name}" allowfullscreen
        allow="fullscreen *; clipboard-read *; clipboard-write *"
        sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-top-navigation allow-popups-to-escape-sandbox allow-downloads allow-modals">
    </iframe>
    <script nonce="{nonce}">
        const editor = document.querySelector('iframe').contentWindow;
        const theirs = {editor_origin_js}, ours = location.origin;
        if (parent !== window) addEventListener('message', (event) => {{
            if (event.source === editor && event.origin === theirs)
                parent.postMessage(event.data, ours);
            else if (event.source === parent && event.origin === ours)
                editor.postMessage(event.data, theirs);
        }});
        document.getElementById('wopi_form').submit();
    </script>
</body>
</html>"#
    );

    let mut res = Html(html).into_response();
    let headers = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&csp) {
        headers.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    headers.insert(
        axum::http::HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("SAMEORIGIN"),
    );
    // The page embeds a freshly-minted access token. Never cache it.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

/// `scheme://host[:port]` of `url`, or `'none'` when it will not parse.
///
/// `'none'` is the fail-CLOSED answer, and fail-closed is right here: a
/// host page that cannot name its editor origin must not post the token
/// anywhere. The editor then fails to load, visibly, instead of the
/// handshake going somewhere unverified.
fn origin_of(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => match (u.host_str(), u.port()) {
            // `Url::port()` is None when the port is the scheme default,
            // which is exactly what a CSP source should omit too.
            (Some(h), Some(p)) => format!("{}://{}:{}", u.scheme(), h, p),
            (Some(h), None) => format!("{}://{}", u.scheme(), h),
            (None, _) => "'none'".to_string(),
        },
        Err(_) => "'none'".to_string(),
    }
}

/// GET /wopi/supported-extensions — what the organization's editors open.
///
/// Public endpoint (no auth) so the frontend can dynamically show/hide
/// the "Edit in Office" context menu option. `GET /api/office-editing`
/// says more, to signed-in callers.
async fn get_supported_extensions(State(state): State<WopiState>) -> Response {
    match state.editors.member_editors().await {
        Ok(offer) => {
            let extensions: std::collections::BTreeSet<&String> = offer
                .editors
                .iter()
                .flat_map(|e| e.extensions.keys())
                .collect();
            Json(extensions).into_response()
        }
        Err(e) => AppError::from(e).into_response(),
    }
}

/// Build all WOPI routes.
///
/// Returns a tuple: (wopi_protocol_router, wopi_api_router)
/// - wopi_protocol_router: mounted at `/wopi` (no auth middleware)
/// - wopi_api_router: mounted at `/api/wopi` (behind auth middleware)
///
/// Only the SECOND is a `GatedRouter`, and the asymmetry is the point.
///
/// `/api/wopi/editor-url` is called by our own frontend, arrives with a
/// `CurrentCaller`, and is in `openapi.json` — so a policy can be
/// projected onto it and the engine enforces one. It needs no declaration:
/// the default policy already demands a user, which is exactly what
/// `AuthUser` asks for (`CallerKind::Visitor` reports `Anonymous`, so a
/// share visitor is refused and downloads the file instead).
///
/// `/wopi/*` must NOT be gated. It is authenticated by `?access_token=`,
/// validated inside each handler; there is no `CurrentCaller` for the
/// axes to read, so the default policy would 401 every Office client.
/// Two of its routes are not even server-to-server — the browser loads
/// `/wopi/edit/{id}` as an iframe and fetches `/supported-extensions` —
/// which is why binding the whole subtree to an internal interface would
/// break the editor. Only `/wopi/files/*` is a candidate for that.
pub fn wopi_routes(
    wopi_state: WopiState,
) -> (
    Router<Arc<crate::common::di::AppState>>,
    crate::interfaces::api::policy_router::GatedRouter<Arc<crate::common::di::AppState>>,
) {
    let protocol_router = Router::new()
        // CheckFileInfo
        .route("/files/{file_id}", get(check_file_info))
        // Lock/Unlock/RefreshLock/GetLock
        .route("/files/{file_id}", post(file_operations))
        // GetFile
        .route("/files/{file_id}/contents", get(get_file))
        // PutFile
        .route("/files/{file_id}/contents", post(put_file))
        // Host page for new-tab editing
        .route("/edit/{file_id}", get(host_page))
        // Supported extensions (public, no auth)
        .route("/supported-extensions", get(get_supported_extensions))
        // Collector for any unknown `/wopi/*` path — keeps the
        // access-log target as `http::wopi` instead of letting
        // M365/Collabora probes leak into `http::web` via the
        // ServeDir fallback. Same rationale as the NC `/ocs/*`
        // catch-all in interfaces/nextcloud/routes.rs.
        .route("/{*rest}", any(wopi_not_found))
        .with_state(wopi_state.clone());

    let api_router = crate::interfaces::api::policy_router::GatedRouter::new()
        .route(
            "/editor-url",
            // `files:ro` — the verb's own answer, safe because the
            // TOKEN is narrowed rather than the mint refused.
            //
            // Was `files:rw`: a GET that mints a token usable for `POST
            // /wopi/files/{id}/contents` would hand a read-only
            // credential write capability. `authorize_wopi_access` now
            // intersects `can_write` with the caller's `files:rw`, so the
            // token it walks away with cannot write — and a read-only
            // credential keeps the legitimate ability to open a document
            // read-only, as it can on the collab socket.
            //
            // Keep this in step with `policy_declarations.rs`: the route
            // declaration is what the GATE enforces, that one is what the
            // SPEC publishes, and `just gen-openapi` fails if they differ.
            crate::interfaces::api::policy_router::get(get_editor_url).policy([
                crate::application::ports::scope_ports::Condition::scope(
                    crate::application::ports::scope_ports::Scope::Files,
                    crate::application::ports::scope_ports::Access::ReadOnly,
                ),
            ]),
        )
        .with_state(wopi_state);

    (protocol_router, api_router)
}

/// Catch-all 404 for unknown paths nested under `/wopi`. Exists
/// purely to anchor the access-log target to `http::wopi` instead
/// of letting the request fall through Axum's matcher to
/// ServeDir and being mis-attributed to `http::web`.
async fn wopi_not_found() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::empty())
        .unwrap()
}

#[cfg(test)]
mod origin_of_tests {
    use super::origin_of;

    // `origin_of` is the single source for the editor origin the host
    // page's CSP names. Get it wrong and the failure is not loud — the
    // browser silently refuses the POST, and the editor shows an empty
    // frame. Hence a pin per input shape.
    //
    // Note the source: the chosen action's `urlsrc` from the fetched
    // discovery document, NOT `OXICLOUD_WOPI_DISCOVERY_URL`. Those two
    // can legitimately differ — the Hurl mock has discovery on
    // 127.0.0.1:9100 handing back a `urlsrc` on mock-editor.invalid —
    // and only `urlsrc` is where the POST actually goes.

    #[test]
    fn keeps_a_non_default_port() {
        // The dev/Docker shape: cleartext loopback on an explicit port,
        // which is precisely the case the old `form-action https:`
        // policy excluded.
        assert_eq!(
            origin_of("http://127.0.0.1:8099/hosting/wopi/word/edit?WOPISrc=x"),
            "http://127.0.0.1:8099"
        );
    }

    #[test]
    fn omits_a_default_port() {
        // A CSP source should not spell out :443.
        assert_eq!(
            origin_of("https://collabora.example.com/cool/word/edit?"),
            "https://collabora.example.com"
        );
        assert_eq!(
            origin_of("https://collabora.example.com:443/cool/word/edit?"),
            "https://collabora.example.com"
        );
    }

    #[test]
    fn drops_path_query_and_fragment() {
        // Only scheme://host[:port] is a valid CSP source expression; a
        // path would make the whole directive invalid, not just loose.
        assert_eq!(
            origin_of("https://host.test/a/b?x=1#f"),
            "https://host.test"
        );
    }

    #[test]
    fn an_unusable_url_fails_closed() {
        // `'none'` blocks the POST. The alternative — omitting the
        // directive, or emitting a truncated origin — would let the
        // token form go somewhere unverified.
        for bad in [
            "",
            "   ",
            "not-a-url",
            "/cool/word/edit",       // relative — no origin
            "mock-editor.invalid/x", // scheme-less
        ] {
            assert_eq!(origin_of(bad), "'none'", "{bad:?} must fail closed");
        }
    }

    #[test]
    fn the_hurl_mocks_urlsrc_resolves() {
        // The exact value `tests/common/wopi_mock_discovery.js` serves,
        // so the Hurl pin on the host page's CSP and this unit test
        // cannot disagree about what the header should say.
        assert_eq!(
            origin_of("http://mock-editor.invalid/edit?"),
            "http://mock-editor.invalid"
        );
    }
}
