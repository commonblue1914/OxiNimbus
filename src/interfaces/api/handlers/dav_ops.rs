//! WebDAV verbs after the URL has been resolved.
//!
//! The files of a drive are reachable over WebDAV at two addresses,
//! `/webdav/` and the Nextcloud-compatible `/remote.php/dav/files/{user}/`.
//! They differ in how a URL names a file and in how a response writes it
//! back, not in what COPY or LOCK mean. Each handler does its own URL work
//! and hands a [`DavTarget`] to the functions here, so a rule of RFC 4918
//! (or a permission check) is written once. What MOVE and COPY do to the
//! files is one layer further down, in [`dav_transfer`](super::dav_transfer).
//!
//! Both addresses share one lock store, keyed by [`lock_key`]: a lock taken
//! at one protects the file at the other.

use std::future::Future;
use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{HeaderMap, HeaderName, Request, StatusCode, header};
use axum::response::Response;
use bytes::Buf;
use uuid::Uuid;

use super::dav_paths::move_copy_overlap_error;
use super::dav_transfer::{self, DavSpot, Transfer};
use super::webdav_handler::{MAX_XML_BODY, enforce_native_lock, resolve_or_legacy};
use crate::application::adapters::webdav_adapter::{LockInfo, WebDavAdapter};
use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::ports::folder_ports::FolderUseCase;
use crate::common::di::AppState;
use crate::domain::services::authorization::{Permission, Resource, Subject};
use crate::infrastructure::services::path_resolver_service::ResolvedResource;
use crate::infrastructure::services::webdav_lock_service::lock_key;
use crate::interfaces::errors::AppError;

const HEADER_LOCK_TOKEN: HeaderName = HeaderName::from_static("lock-token");

/// How much of a MKCOL body is read to tell "none" from "some".
const MAX_MKCOL_BODY: usize = 4096;

/// A place in a drive, as both doors resolve a URL to it. `path` starts
/// with the name of the drive's root folder.
pub(crate) struct DavTarget {
    pub drive_id: Uuid,
    pub path: String,
}

impl DavTarget {
    fn spot(&self) -> DavSpot<'_> {
        DavSpot {
            drive_id: self.drive_id,
            path: &self.path,
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Whether something, file or folder, is already at `target`.
pub(crate) async fn target_exists(state: &Arc<AppState>, target: &DavTarget) -> bool {
    if let Some(resolver) = &state.path_resolver
        && resolver
            .exists_in_drive(&target.path, target.drive_id)
            .await
            .unwrap_or(false)
    {
        return true;
    }
    // The resolver knows the database only; inside an external mount the
    // services have to look.
    resolve_or_legacy(state, &target.path, target.drive_id)
        .await
        .is_some()
}

/// RFC 4918 §9.3.1: a MKCOL creates an empty collection and takes no body.
/// An XML one is an extended MKCOL this server does not implement (400),
/// anything else is a type it does not know (415).
pub(crate) async fn require_empty_mkcol_body(req: Request<Body>) -> Result<(), AppError> {
    let is_xml = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("xml"));
    let body = body::to_bytes(req.into_body(), MAX_MKCOL_BODY)
        .await
        .map_err(|e| AppError::payload_too_large(format!("MKCOL body too large: {e}")))?;
    if body.is_empty() {
        return Ok(());
    }
    Err(if is_xml {
        AppError::bad_request("MKCOL with XML body is not supported")
    } else {
        AppError::unsupported_media_type("MKCOL request body must be empty")
    })
}

/// RFC 4918 §9.3.1: MKCOL on an existing URL, file or folder, is a 405.
pub(crate) fn mkcol_target_exists() -> AppError {
    AppError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "Collection already exists",
        "AlreadyExists",
    )
}

/// The resource whose grants decide about `resource`. Inside an external
/// mount that is the mount's root folder.
fn authz_resource(state: &AppState, resource: &ResolvedResource) -> Result<Resource, AppError> {
    match resource {
        ResolvedResource::Folder(f) => state.mount_router.folder_authz_resource(&f.id),
        ResolvedResource::File(f) => state.mount_router.file_authz_resource(&f.id),
    }
    .ok_or_else(|| AppError::not_found("Resource not found"))
}

/// COPY (RFC 4918 §9.8) of a file or a folder, within a drive or between
/// two.
pub(crate) async fn copy_resource(
    state: &Arc<AppState>,
    user_id: Uuid,
    headers: &HeaderMap,
    source: &DavTarget,
    destination: &DavTarget,
) -> Result<Response<Body>, AppError> {
    // COPY to self → 403, into own subtree / onto own ancestor → 409 (#906).
    if source.drive_id == destination.drive_id
        && let Some(err) = move_copy_overlap_error(&source.path, &destination.path)
    {
        return Err(err);
    }

    // Only the destination is written, so only its lock matters (§9.8.4).
    if let Some(resp) = enforce_native_lock(
        &state.webdav_lock_store,
        destination.drive_id,
        header_str(headers, "If"),
        &destination.path,
        None,
    ) {
        return Ok(resp);
    }

    let copied = dav_transfer::transfer(
        state,
        user_id,
        Transfer::Copy {
            // §9.8.3: `Depth: 0` copies a folder without its members.
            with_members: header_str(headers, "Depth").is_none_or(|depth| depth.trim() != "0"),
        },
        source.spot(),
        destination.spot(),
        dav_transfer::overwrite_allowed(headers),
    )
    .await?;

    Ok(Response::builder()
        .status(copied.status())
        .body(Body::empty())
        .unwrap())
}

/// LOCK (RFC 4918 §9.10): take a lock, or refresh one when the request
/// carries its token in `If`.
///
/// `target.path` is empty only for the pseudo-root of `/webdav/`, which is
/// no folder and needs no permission; its `drive_id` is then the caller.
/// `href` writes the target the way the client addressed it, given whether
/// it is a collection.
pub(crate) async fn lock_resource(
    state: &Arc<AppState>,
    user_id: Uuid,
    req: Request<Body>,
    target: &DavTarget,
    href: impl Fn(bool) -> String,
) -> Result<Response<Body>, AppError> {
    // `enforce_native_lock` looks up this key for every verb that writes.
    // Any other key here would silently defeat the lock.
    let lock_key = lock_key(target.drive_id, &target.path);
    let is_collection = authorize_lock(state, user_id, target).await?;

    let headers = req.headers();
    let depth = header_str(headers, "Depth")
        .unwrap_or("infinity")
        .to_string();
    let timeout = header_str(headers, "Timeout").map(str::to_string);
    let if_header = header_str(headers, "If").map(str::to_string);
    let body = body::to_bytes(req.into_body(), MAX_XML_BODY)
        .await
        .map_err(|e| AppError::bad_request(format!("Failed to read request body: {e}")))?;

    let store = &state.webdav_lock_store;
    let entry = if let Some(if_header) = if_header {
        let token = if_header
            .trim()
            .trim_start_matches("(<")
            .trim_end_matches(">)")
            .to_string();
        // Only its owner, and only through a URL the lock covers (§9.10.2);
        // every other case is the same 412 as a token that does not exist.
        store
            .refresh(&token, &lock_key, user_id, timeout.as_deref())
            .map_err(|denied| {
                tracing::info!(
                    target: "audit",
                    event = "webdav.lock_refresh_denied",
                    reason = denied.as_str(),
                    caller_id = %user_id,
                    drive_id = %target.drive_id,
                    "👮🏻‍♂️ LOCK refresh refused",
                );
                AppError::precondition_failed(format!("Lock token not found or expired: {token}"))
            })?
    } else if !body.is_empty() {
        let (scope, type_, owner) = WebDavAdapter::parse_lockinfo(body.reader())
            .map_err(|e| AppError::bad_request(format!("Failed to parse LOCK request: {e}")))?;
        let info = LockInfo {
            token: format!("opaquelocktoken:{}", Uuid::new_v4()),
            owner: owner.or(Some(user_id.to_string())),
            depth,
            timeout,
            scope,
            type_,
        };
        // `user_id` is stamped on the entry so `unlock_resource` can
        // enforce §9.11's owner-only rule.
        store
            .acquire(&lock_key, info, Some(user_id))
            .map_err(|existing| {
                tracing::info!(
                    target: "audit",
                    event = "webdav.lock_denied",
                    reason = "already_locked",
                    caller_id = %user_id,
                    drive_id = %target.drive_id,
                    "👮🏻‍♂️ LOCK refused: the resource is already locked",
                );
                AppError::locked(format!(
                    "Resource already locked by token {}",
                    existing.info.token
                ))
            })?
    } else {
        return Err(AppError::bad_request("Invalid LOCK request"));
    };

    let mut response_body = Vec::new();
    WebDavAdapter::generate_lock_response(&mut response_body, &entry.info, &href(is_collection))
        .map_err(|e| AppError::internal_error(format!("Failed to generate LOCK response: {e}")))?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header(HEADER_LOCK_TOKEN, format!("<{}>", entry.info.token))
        .body(Body::from(response_body))
        .unwrap())
}

/// Who may lock `target`, and whether it is a collection.
///
/// * An existing file or folder needs `Update` on it.
/// * A name nobody uses yet may be locked too (§7.3; Office does so before
///   it saves). It reserves the URL for a PUT that would need `Create` on
///   the parent, so that is what it takes; a viewer cannot reserve names in
///   somebody else's folder.
///
/// Denials are the anti-enum `NotFound`, like the rest of the surface.
async fn authorize_lock(
    state: &Arc<AppState>,
    user_id: Uuid,
    target: &DavTarget,
) -> Result<bool, AppError> {
    if target.path.is_empty() {
        return Ok(true);
    }
    let require = |permission, resource| {
        state
            .authorization
            .require(Subject::User(user_id), permission, resource)
    };
    if let Some(resource) = resolve_or_legacy(state, &target.path, target.drive_id).await {
        require(Permission::Update, authz_resource(state, &resource)?).await?;
        return Ok(matches!(resource, ResolvedResource::Folder(_)));
    }
    // Without a parent segment this is the drive root, which the caller
    // can see or would not have got this far.
    if let Some((parent_path, _)) = target.path.rsplit_once('/') {
        let parent = state
            .applications
            .folder_service
            .get_folder_by_path(parent_path, target.drive_id)
            .await
            .map_err(|_| AppError::conflict("Parent folder not found for lock-null"))?;
        let parent = ResolvedResource::Folder(parent);
        require(Permission::Create, authz_resource(state, &parent)?).await?;
    }
    Ok(false)
}

/// UNLOCK (RFC 4918 §9.11): only who took a lock may release it. To anyone
/// else it does not exist (404), so nobody learns of it by asking.
///
/// `target` is only resolved for a lock without a known owner.
pub(crate) async fn unlock_resource(
    state: &Arc<AppState>,
    user_id: Uuid,
    headers: &HeaderMap,
    target: impl Future<Output = Result<DavTarget, AppError>>,
) -> Result<Response<Body>, AppError> {
    let token = header_str(headers, "Lock-Token")
        .ok_or_else(|| AppError::bad_request("Lock-Token header required"))?
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    let gone = || format!("Lock token not found or already expired: {token}");

    // A token the store does not know falls through to the 409 below.
    if let Some(entry) = state.webdav_lock_store.get_by_token(token) {
        match entry.caller_user_id {
            Some(owner_id) if owner_id == user_id => {}
            Some(owner_id) => {
                tracing::info!(
                    target: "audit",
                    event = "webdav.unlock_denied",
                    reason = "not_lock_owner",
                    caller_id = %user_id,
                    lock_owner_id = %owner_id,
                    token = %token,
                    "👮🏻‍♂️ UNLOCK refused: caller does not own the lock",
                );
                return Err(AppError::not_found(gone()));
            }
            // Only tests seed such a lock. A reader still may not release
            // it; a target that no longer exists is fine.
            None => {
                let target = target.await?;
                if !target.path.is_empty()
                    && let Some(resource) =
                        resolve_or_legacy(state, &target.path, target.drive_id).await
                {
                    state
                        .authorization
                        .require(
                            Subject::User(user_id),
                            Permission::Update,
                            authz_resource(state, &resource)?,
                        )
                        .await?;
                }
            }
        }
    }

    // §9.11.1: a lock that does not exist is a 409.
    if !state.webdav_lock_store.release(token) {
        return Err(AppError::conflict(gone()));
    }
    Ok(Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(Body::empty())
        .unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn mkcol_body(content_type: Option<&str>, body: &'static str) -> Option<StatusCode> {
        let mut req = Request::builder().method("MKCOL");
        if let Some(ct) = content_type {
            req = req.header(header::CONTENT_TYPE, ct);
        }
        require_empty_mkcol_body(req.body(Body::from(body)).expect("request"))
            .await
            .err()
            .map(|e| e.status_code)
    }

    /// The Nextcloud address ignored the body and created the folder
    /// (litmus `mkcol_with_body`).
    #[tokio::test]
    async fn a_mkcol_body_is_refused() {
        assert_eq!(mkcol_body(None, "").await, None);
        assert_eq!(mkcol_body(Some("application/xml"), "").await, None);
        assert_eq!(
            mkcol_body(Some("xzy-foo/bar-512"), "afafafaf").await,
            Some(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        );
        assert_eq!(
            mkcol_body(Some("application/xml"), "<mkcol/>").await,
            Some(StatusCode::BAD_REQUEST)
        );
    }
}
