//! `/ocm/dav/{share id}`: the door a partner's server reads a shared file or
//! folder through (Open Cloud Mesh, the share's `protocol.webdav.uri`).
//!
//! The third DAV door, after `/webdav` and `/remote.php/dav`. A door owns
//! two things, and this one answers both differently:
//!
//! * **Who is calling.** There is no session and no account password. The
//!   request carries the share's secret as a bearer token, and
//!   [`PartnerShareService::open_door`] decides on *every* request whether
//!   that secret still opens that share: partner approved, stand-in account
//!   switched on, grant still there. Taking a share back, suspending the
//!   partner or switching the person off therefore ends access with the
//!   next request, with nothing to expire. The request then acts as the
//!   partner person's stand-in account, never as the owner.
//! * **What a URL means.** The path lies below the shared item, not below a
//!   drive, so nothing above the share can be named. A single shared file
//!   answers at the share's own address and at `/{its name}`, which is how
//!   OpenCloud asks for one.
//!
//! From there on it is the code `/webdav` runs (`build_streaming_propfind_response`,
//! `file_get_response`, `put_at`, `mkcol_at`, `dav_transfer`), so the grant
//! checks, quotas, locks and the virus scan are the same ones.
//!
//! Deliberately not served: `DELETE`, `COPY`, `PROPPATCH`, `LOCK`, `REPORT`.
//! A partner's editor can add and change, not remove; a `MOVE` never
//! replaces what is already at its destination. Client-set ("dead")
//! properties are not shown either: they were written for the owner's own
//! clients.
//!
//! One property outside `DAV:` is answered, for the share's top item
//! only and only when asked for by name: `oc:permissions`, which says
//! whether the share takes changes right now. The server on the other
//! side keeps no copy of that it could trust (the role can change here at
//! any time, and nothing tells it), so it reads it where it is decided.
//! See `docs/architecture/partner-sharing.md`.

use std::sync::Arc;

use axum::{
    Router,
    body::{self, Body},
    extract::State,
    http::{HeaderMap, Request, StatusCode, header},
    response::Response,
};
use bytes::Buf;
use quick_xml::Writer;
use uuid::Uuid;

use crate::application::adapters::webdav_adapter::{
    PropFindRequest, PropFindType, QualifiedName, WebDavAdapter,
};
use crate::application::dtos::file_dto::FileDto;
use crate::application::dtos::folder_dto::FolderDto;
use crate::application::ports::antivirus_ports::UploadDoor;
use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::ports::file_ports::FileRetrievalUseCase;
use crate::application::ports::folder_ports::FolderUseCase;
use crate::application::services::partner_share_service::{DoorPass, DoorRefusal};
use crate::common::di::AppState;
use crate::domain::services::authorization::{Permission, Resource, Subject};
use crate::infrastructure::services::path_resolver_service::ResolvedResource;
use crate::interfaces::api::handlers::dav_ops::{DavTarget, require_empty_mkcol_body};
use crate::interfaces::api::handlers::dav_paths;
use crate::interfaces::api::handlers::dav_transfer::{self, DavSpot, Transfer};
use crate::interfaces::api::handlers::webdav_handler::{
    MAX_XML_BODY, PutCaller, PutHeaders, build_streaming_propfind_response, encode_uri_path,
    enforce_native_lock, file_get_response, file_head_response, finite_depth, folder_head_response,
    infinite_depth_refused, mkcol_at, put_at, resolve_or_legacy,
};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::rate_limit::too_many_requests;
use crate::interfaces::nextcloud::webdav_handler::nc_to_internal_path;

/// Where the door is mounted, below the deployment's base path.
pub const DOOR_PREFIX: &str = "/ocm/dav/";

const ALLOW: &str = "OPTIONS, PROPFIND, GET, HEAD, PUT, MKCOL, MOVE";

/// What separates this door's failed attempts from a browser's or a sync
/// client's at the same address in [`AuthFailureBackoff`]: a partner's
/// server and its people's clients often leave through one address.
///
/// [`AuthFailureBackoff`]: crate::interfaces::middleware::rate_limit::AuthFailureBackoff
const BACKOFF_CLIENT: &str = "ocm-dav";

/// The name a conflicted copy would carry. None is ever made here
/// ([`PutHeaders::refusing_stale_writes`]); the store call wants a name.
const ACTOR: &str = "partner";

/// The properties a partner's server is told about. A request for all
/// properties is answered with these, and a request by name is cut down to
/// the `DAV:` ones, so nothing a client of the owner stored on the item
/// travels.
const SHOWN_PROPERTIES: [&str; 7] = [
    "resourcetype",
    "displayname",
    "getcontentlength",
    "getcontenttype",
    "getlastmodified",
    "getetag",
    "creationdate",
];

/// `oc:permissions`, ownCloud's letters for what the reader may do with an
/// item. OpenCloud answers it on its own door, and both sides' clients
/// ask for it.
const PERMISSIONS_NAMESPACE: &str = "http://owncloud.org/ns";
const PERMISSIONS: &str = "permissions";

pub fn ocm_dav_routes() -> Router<Arc<AppState>> {
    // Three routes, like `/webdav`: axum does not match a trailing slash
    // or an empty tail on its own.
    Router::new()
        .route("/ocm/dav/{share}", axum::routing::any(door))
        .route("/ocm/dav/{share}/", axum::routing::any(door))
        .route("/ocm/dav/{share}/{*path}", axum::routing::any(door))
}

/// The share a request names and the still-encoded path below it. `None`
/// for the share when the address has no share id in it.
fn split_address(raw_path: &str) -> (Option<Uuid>, &str) {
    let Some(rest) = raw_path.strip_prefix(DOOR_PREFIX) else {
        return (None, "");
    };
    let (share, below) = rest.split_once('/').unwrap_or((rest, ""));
    (Uuid::parse_str(share).ok(), below)
}

/// The path below the share, decoded: no empty, `.` or `..` segments, and
/// no segment that decodes to a separator.
fn path_below(encoded: &str) -> Result<String, AppError> {
    let decoded = dav_paths::decode_and_validate_path(encoded.trim_end_matches('/'))
        .map_err(|_| AppError::bad_request("Invalid or unsafe path in URL"))?;
    let path = dav_paths::without_empty_segments(&decoded);
    if path
        .split('/')
        .any(|segment| segment == "." || segment == "..")
    {
        return Err(AppError::bad_request(
            "Path must not contain '.' or '..' segments",
        ));
    }
    Ok(path)
}

/// The secret of `Authorization: Bearer <secret>`.
///
/// Its own reader, on purpose. The ones the session gates use
/// (`middleware/auth.rs`, `middleware/admin.rs`, `rt_ws.rs`) take only the
/// spelling `Bearer ` and go on to other credentials when it is missing;
/// one shared function would have to widen what they accept as a session.
/// Here the scheme is read in any case, as RFC 9110 has it, because
/// another vendor's server writes the header, and it is the only
/// credential there is.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// One answer for "no such share" and "not its secret".
fn unauthorized() -> Response<Body> {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, "Bearer realm=\"OxiNimbus\"")
        .body(Body::empty())
        .unwrap_or_default()
}

fn gone() -> AppError {
    AppError::not_found("Resource not found")
}

/// The href of `below` under the share, as the partner's server addressed
/// it: `{base}/ocm/dav/{share}[/{below}]`.
fn href(share: Uuid, below: &str) -> String {
    let mut href = format!(
        "{}{DOOR_PREFIX}{share}",
        crate::common::config::server_base_path()
    );
    if !below.is_empty() {
        href.push('/');
        href.push_str(&encode_uri_path(below));
    }
    href
}

/// The shared item, and where a path below it lies in a drive.
enum Root {
    Folder(FolderDto),
    /// One file. `path` is its own place in `drive_id`.
    File {
        file: Box<FileDto>,
        drive_id: Uuid,
        path: String,
    },
}

impl Root {
    /// Read the shared item as the stand-in account. A share whose item is
    /// in the trash or gone answers 404, like any path that leads nowhere.
    async fn resolve(state: &Arc<AppState>, pass: &DoorPass) -> Result<Self, AppError> {
        let caller = Subject::User(pass.user_id);
        match pass.resource {
            Resource::Folder(id) => state
                .applications
                .folder_service
                .get_folder_with_perms(&id.to_string(), caller)
                .await
                .map(Root::Folder)
                .map_err(|_| gone()),
            Resource::File(id) => {
                let file = state
                    .applications
                    .file_retrieval_service
                    .get_file_with_perms(&id.to_string(), caller)
                    .await
                    .map_err(|_| gone())?;
                let parent_id = file.folder_id.as_deref().ok_or_else(gone)?;
                // For the path only. The grant is on the file; the folder
                // it lies in is never listed or named to the partner.
                let parent = state
                    .applications
                    .folder_service
                    .get_folder(parent_id)
                    .await
                    .map_err(|_| gone())?;
                let path = nc_to_internal_path(&parent, &file.name)?;
                Ok(Root::File {
                    file: Box::new(file),
                    drive_id: parent.drive_id,
                    path,
                })
            }
            _ => Err(gone()),
        }
    }

    /// The place `below` names. `None` when a single shared file is asked
    /// for anything but itself.
    fn target(&self, below: &str) -> Result<Option<DavTarget>, AppError> {
        match self {
            Root::Folder(folder) => Ok(Some(DavTarget {
                drive_id: folder.drive_id,
                path: nc_to_internal_path(folder, below)?,
            })),
            Root::File {
                file,
                drive_id,
                path,
            } => Ok((below.is_empty() || below == file.name).then(|| DavTarget {
                drive_id: *drive_id,
                path: path.clone(),
            })),
        }
    }

    fn is_file(&self) -> bool {
        matches!(self, Root::File { .. })
    }
}

/// What a path below the share resolved to, already checked for `Read` as
/// the stand-in account.
async fn readable(
    state: &Arc<AppState>,
    pass: &DoorPass,
    root: &Root,
    below: &str,
) -> Result<ResolvedResource, AppError> {
    let target = root.target(below)?.ok_or_else(gone)?;
    let resolved = resolve_or_legacy(state, &target.path, target.drive_id)
        .await
        .ok_or_else(gone)?;
    let resource = match &resolved {
        ResolvedResource::Folder(folder) => state.mount_router.folder_authz_resource(&folder.id),
        ResolvedResource::File(file) => state.mount_router.file_authz_resource(&file.id),
    }
    .ok_or_else(gone)?;
    state
        .authorization
        .require(Subject::User(pass.user_id), Permission::Read, resource)
        .await?;
    Ok(resolved)
}

async fn door(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
) -> Result<Response<Body>, AppError> {
    // Off, or an organization without partner sharing: there is no door.
    let Some(shares) = state.partner_share_service.clone() else {
        return Err(gone());
    };
    // Who the failures below are counted for: the client address, or the
    // calling organization when it is another one on this server (they
    // all share this machine's address).
    let party = super::ocm_handler::calling_party_of(&state, &req);
    let (share, below) = split_address(req.uri().path());

    let opened = match (share, bearer(req.headers())) {
        (Some(share), Some(secret)) => shares.open_door(share, secret).await,
        (share, _) => {
            tracing::info!(
                target: "audit",
                event = "ocm.dav_rejected",
                reason = if share.is_some() { "no_secret" } else { "bad_address" },
                share_id = ?share,
                "👮🏻‍♂️ partner request for a shared item refused",
            );
            Err(DoorRefusal::Unknown)
        }
    };
    let pass = match opened {
        Ok(pass) => {
            state
                .core
                .auth_failure_backoff
                .note_success(&party, Some(BACKOFF_CLIENT))
                .await;
            pass
        }
        // The counter is asked AFTER the secret was looked up, and that
        // order is deliberate: do not move it in front of `open_door`.
        // All it does is turn the 401 of a caller that keeps failing into
        // a 429 with `Retry-After`, which is what makes a looping client
        // stop. Every refusal is still looked up and audited, the price
        // of never slowing a valid secret down: asked first, a caller
        // over the limit would be refused before its valid secret was
        // read, could never reach `note_success`, and every refused
        // attempt restarts the counter's window, so it would stay locked
        // out for as long as anything behind the same address or
        // organization kept failing.
        Err(DoorRefusal::Unknown) => {
            return Ok(
                match state
                    .core
                    .auth_failure_backoff
                    .check(&party, Some(BACKOFF_CLIENT))
                    .await
                {
                    Some(wait) => too_many_requests(wait),
                    None => unauthorized(),
                },
            );
        }
        Err(DoorRefusal::Forbidden) => {
            return Err(AppError::forbidden("This share cannot be used"));
        }
        Err(DoorRefusal::Unavailable) => {
            return Err(AppError::service_unavailable("Try again later"));
        }
    };

    let method = req.method().as_str().to_owned();
    let below = path_below(below).inspect_err(|_| {
        tracing::info!(
            target: "audit",
            event = "ocm.dav_rejected",
            reason = "bad_path",
            share_id = %pass.share_id,
            subject_id = %pass.user_id,
            method = %method,
            "👮🏻‍♂️ partner request with a path that leaves the share, or is none",
        );
    })?;
    if matches!(method.as_str(), "PUT" | "MKCOL" | "MOVE") && !pass.can_write {
        tracing::info!(
            target: "audit",
            event = "ocm.dav_rejected",
            reason = "read_only",
            share_id = %pass.share_id,
            subject_id = %pass.user_id,
            method = %method,
            "👮🏻‍♂️ partner tried to change a read-only share",
        );
        return Err(AppError::forbidden("This share is read-only"));
    }

    let root = Root::resolve(&state, &pass).await?;
    match method.as_str() {
        "OPTIONS" => Ok(options()),
        "PROPFIND" => propfind(&state, req, &pass, &root, &below).await,
        "GET" => match readable(&state, &pass, &root, &below).await? {
            ResolvedResource::File(file) => {
                file_get_response(&state, &file, pass.user_id, req.headers()).await
            }
            ResolvedResource::Folder(_) => Err(AppError::bad_request("Cannot GET a directory")),
        },
        "HEAD" => Ok(match readable(&state, &pass, &root, &below).await? {
            ResolvedResource::File(file) => file_head_response(&file),
            ResolvedResource::Folder(folder) => folder_head_response(Some(&folder.etag)),
        }),
        "PUT" => put(&state, req, &pass, &root, &below).await,
        "MKCOL" => mkcol(&state, req, &pass, &root, &below).await,
        "MOVE" => move_within(&state, req, &pass, &root, &below).await,
        // Not a mistake on the other side: OpenCloud offers its user
        // "delete" on a share they may edit and passes it on.
        _ => {
            tracing::info!(
                target: "audit",
                event = "ocm.dav_rejected",
                reason = "method_not_allowed",
                share_id = %pass.share_id,
                subject_id = %pass.user_id,
                method = %method,
                "👮🏻‍♂️ partner request for something no share allows",
            );
            Ok(Response::builder()
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .header(header::ALLOW, ALLOW)
                .body(Body::empty())
                .unwrap_or_default())
        }
    }
}

fn options() -> Response<Body> {
    Response::builder()
        .status(StatusCode::OK)
        .header("DAV", "1")
        .header(header::ALLOW, ALLOW)
        .header(header::CONTENT_LENGTH, 0)
        .body(Body::empty())
        .unwrap_or_default()
}

/// Whether a PROPFIND asks for `oc:permissions` by name. A request for
/// all properties does not: it is answered with [`SHOWN_PROPERTIES`].
fn asks_permissions(request: &PropFindRequest) -> bool {
    matches!(
        &request.prop_find_type,
        PropFindType::Prop(props) if props
            .iter()
            .any(|p| p.namespace == PERMISSIONS_NAMESPACE && p.name == PERMISSIONS)
    )
}

/// What the share allows on its top item, in ownCloud's letters: `S`
/// (shared with the reader), and for an editor `W` (a file can be
/// written) or `CK` (files and folders can be made in a folder). Never
/// `D` or `NV`: nothing is removed through this door, and the shared item
/// itself is neither renamed nor moved. A viewer's answer is not empty,
/// so that a reader can tell "view only" from "not said".
fn top_item_permissions(can_write: bool, is_folder: bool) -> &'static str {
    match (can_write, is_folder) {
        (false, _) => "S",
        (true, false) => "SW",
        (true, true) => "SCK",
    }
}

/// The properties of this door's own for the entry of the share's top
/// item: `oc:permissions` when the request asked for it, from the role
/// the grant has on this very request ([`DoorPass::can_write`]).
///
/// This is how another OxiNimbus follows a role change. The offer said
/// "view only" or "can edit" once, and no message tells the recipient's
/// server when that changes; it used to go by the offer for ever.
fn top_item_props(
    asked: bool,
    pass: &DoorPass,
    is_folder: bool,
) -> Vec<(QualifiedName, Option<String>)> {
    if !asked {
        return Vec::new();
    }
    vec![(
        QualifiedName::new(PERMISSIONS_NAMESPACE, PERMISSIONS),
        Some(top_item_permissions(pass.can_write, is_folder).to_string()),
    )]
}

/// Cut a PROPFIND down to [`SHOWN_PROPERTIES`].
fn shown_only(request: PropFindRequest) -> PropFindRequest {
    let shown = |name: &QualifiedName| {
        name.namespace == "DAV:" && SHOWN_PROPERTIES.contains(&name.name.as_str())
    };
    let props = match request.prop_find_type {
        PropFindType::Prop(props) => props.into_iter().filter(shown).collect(),
        PropFindType::AllProp | PropFindType::PropName => SHOWN_PROPERTIES
            .iter()
            .map(|name| QualifiedName::new("DAV:", *name))
            .collect(),
    };
    PropFindRequest {
        prop_find_type: PropFindType::Prop(props),
    }
}

async fn propfind(
    state: &Arc<AppState>,
    req: Request<Body>,
    pass: &DoorPass,
    root: &Root,
    below: &str,
) -> Result<Response<Body>, AppError> {
    let Some(depth) = finite_depth(req.headers()) else {
        return Ok(infinite_depth_refused());
    };

    let bytes = body::to_bytes(req.into_body(), MAX_XML_BODY)
        .await
        .map_err(|e| AppError::bad_request(format!("Failed to read request body: {e}")))?;
    let asked = if bytes.is_empty() {
        PropFindRequest {
            prop_find_type: PropFindType::AllProp,
        }
    } else {
        WebDavAdapter::parse_propfind(bytes.reader())
            .map_err(|e| AppError::bad_request(format!("Failed to parse PROPFIND request: {e}")))?
    };
    let wants_permissions = asks_permissions(&asked);
    let request = shown_only(asked);

    match readable(state, pass, root, below).await? {
        ResolvedResource::Folder(folder) => {
            let folder_id = folder.id.clone();
            let mut base_href = href(pass.share_id, below);
            base_href.push('/');
            build_streaming_propfind_response(
                folder,
                Some(folder_id),
                depth,
                &base_href,
                request,
                state.applications.folder_service.clone(),
                state.applications.file_retrieval_service.clone(),
                pass.user_id,
                state.webdav_dead_props.clone(),
                // The owner's quota is not the partner's business.
                None,
                // The shared folder itself, not a folder inside it.
                if below.is_empty() {
                    top_item_props(wants_permissions, pass, true)
                } else {
                    Vec::new()
                },
            )
            .await
        }
        ResolvedResource::File(file) => {
            // A shared file is the top item at both of its addresses; a
            // file inside a shared folder is not.
            let own = if root.is_file() {
                top_item_props(wants_permissions, pass, false)
            } else {
                Vec::new()
            };
            let request = request.also_naming(own.iter().map(|(name, _)| name));
            let xml = |e| AppError::internal_error(format!("XML write error: {e}"));
            let mut buf = Vec::with_capacity(1024);
            {
                let mut writer = Writer::new(&mut buf);
                WebDavAdapter::write_multistatus_start(&mut writer).map_err(xml)?;
                WebDavAdapter::write_file_entry_with_dead_props(
                    &mut writer,
                    &file,
                    &request,
                    &href(pass.share_id, below),
                    &own,
                )
                .map_err(xml)?;
                WebDavAdapter::write_multistatus_end(&mut writer).map_err(xml)?;
            }
            Ok(Response::builder()
                .status(StatusCode::MULTI_STATUS)
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(Body::from(buf))
                .unwrap_or_default())
        }
    }
}

async fn put(
    state: &Arc<AppState>,
    req: Request<Body>,
    pass: &DoorPass,
    root: &Root,
    below: &str,
) -> Result<Response<Body>, AppError> {
    // A shared folder's own address is a collection; a shared file's is
    // the file.
    if below.is_empty() && !root.is_file() {
        return Err(AppError::bad_request("Cannot PUT to a directory"));
    }
    let headers = PutHeaders::read(req.headers())?.refusing_stale_writes();
    let target = root.target(below)?.ok_or_else(gone)?;
    put_at(
        state,
        headers,
        req.into_body(),
        PutCaller {
            id: pass.user_id,
            actor: ACTOR,
            door: UploadDoor::Partner,
        },
        target.drive_id,
        &target.path,
    )
    .await
}

async fn mkcol(
    state: &Arc<AppState>,
    req: Request<Body>,
    pass: &DoorPass,
    root: &Root,
    below: &str,
) -> Result<Response<Body>, AppError> {
    let Root::Folder(_) = root else {
        return Err(AppError::conflict("A shared file has no folders below it"));
    };
    require_empty_mkcol_body(req).await?;
    let target = root.target(below)?.ok_or_else(gone)?;
    let (asked, stored) = mkcol_at(state, pass.user_id, &target).await?;

    let mut response = Response::builder().status(StatusCode::CREATED);
    if asked != stored {
        // The name was normalised (NFC): say where the folder is.
        let parent = below.rsplit_once('/').map_or("", |(parent, _)| parent);
        let canonical = if parent.is_empty() {
            stored
        } else {
            format!("{parent}/{stored}")
        };
        response = response.header(
            "Content-Location",
            format!("{}/", href(pass.share_id, &canonical)),
        );
    }
    Ok(response.body(Body::empty()).unwrap_or_default())
}

/// The path below `share` that a `Destination` header names, when it
/// names one at this door.
fn destination_below(destination: &str, share: Uuid) -> Result<String, AppError> {
    let bad = || AppError::bad_request("Destination must lie in the same share");
    // An absolute URL or an absolute path: what follows the door's prefix
    // and this share's id. The host is not compared; a destination outside
    // this door has no such prefix, and one in another share is refused.
    let path = match destination.find("://") {
        Some(scheme_end) => {
            let after = &destination[scheme_end + 3..];
            after.find('/').map_or("", |slash| &after[slash..])
        }
        None => destination,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let door = format!("{}{DOOR_PREFIX}", crate::common::config::server_base_path());
    let rest = path.strip_prefix(&door).ok_or_else(bad)?;
    let (named, below) = rest.split_once('/').unwrap_or((rest, ""));
    if Uuid::parse_str(named).ok() != Some(share) {
        return Err(bad());
    }
    path_below(below)
}

async fn move_within(
    state: &Arc<AppState>,
    req: Request<Body>,
    pass: &DoorPass,
    root: &Root,
    below: &str,
) -> Result<Response<Body>, AppError> {
    // The holder of a valid secret asking for more than the share gives:
    // each of these says so in the audit log before it answers.
    let refused = |reason: &'static str| {
        tracing::info!(
            target: "audit",
            event = "ocm.dav_rejected",
            reason,
            share_id = %pass.share_id,
            subject_id = %pass.user_id,
            method = "MOVE",
            "👮🏻‍♂️ partner tried to move something it may not move",
        );
    };
    let Root::Folder(_) = root else {
        refused("file_move");
        return Err(AppError::forbidden("A shared file cannot be moved"));
    };
    let destination = req
        .headers()
        .get("Destination")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AppError::bad_request("Destination header required"))?;
    // Another share, another door, a path that climbs: all of them a
    // destination that is not in this share.
    let to = destination_below(destination, pass.share_id).inspect_err(|_| {
        refused("outside_share");
    })?;
    // The shared folder itself stays where its owner put it.
    if below.is_empty() || to.is_empty() {
        refused("root_move");
        return Err(AppError::forbidden("The shared folder cannot be moved"));
    }
    let source = root.target(below)?.ok_or_else(gone)?;
    let target = root.target(&to)?.ok_or_else(gone)?;
    if let Some(overlap) = dav_paths::move_copy_overlap_error(&source.path, &target.path) {
        return Err(overlap);
    }

    let if_header = req.headers().get("If").and_then(|v| v.to_str().ok());
    for spot in [&source, &target] {
        if let Some(locked) = enforce_native_lock(
            &state.webdav_lock_store,
            spot.drive_id,
            if_header,
            &spot.path,
            None,
        ) {
            return Ok(locked);
        }
    }

    // `overwrite: false` whatever the request says: replacing what is at
    // the destination would send it to the trash, and a partner's editor
    // does not remove things. An occupied destination is a 412.
    let moved = dav_transfer::transfer(
        state,
        pass.user_id,
        Transfer::Move,
        DavSpot {
            drive_id: source.drive_id,
            path: &source.path,
        },
        DavSpot {
            drive_id: target.drive_id,
            path: &target.path,
        },
        false,
    )
    .await?;
    Ok(Response::builder()
        .status(moved.status())
        .body(Body::empty())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARE: &str = "0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11";

    #[test]
    fn an_address_is_a_share_and_what_lies_below_it() {
        let share = Uuid::parse_str(SHARE).unwrap();
        assert_eq!(
            split_address(&format!("/ocm/dav/{SHARE}")),
            (Some(share), "")
        );
        assert_eq!(
            split_address(&format!("/ocm/dav/{SHARE}/")),
            (Some(share), "")
        );
        assert_eq!(
            split_address(&format!("/ocm/dav/{SHARE}/a/b%20c.txt")),
            (Some(share), "a/b%20c.txt")
        );
        // No share id: nothing to look up, and nothing said about why.
        assert_eq!(split_address("/ocm/dav/not-an-id/a").0, None);
        assert_eq!(split_address("/webdav/x").0, None);
    }

    /// The door's confinement to the share starts here: a path that climbs,
    /// or hides a separator in an encoded segment, never reaches the
    /// resolver.
    #[test]
    fn a_path_below_a_share_cannot_climb_out_of_it() {
        assert_eq!(path_below("a/b%20c.txt/").unwrap(), "a/b c.txt");
        assert_eq!(path_below("a//b").unwrap(), "a/b");
        assert_eq!(path_below("").unwrap(), "");
        for bad in [
            "../x",
            "a/../../x",
            "a/./b",
            "a%2F..%2Fb",
            "a%5Cb",
            "%2e%2e/x",
        ] {
            assert!(path_below(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_bearer_secret_is_a_credential() {
        let headers = |value: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::AUTHORIZATION, value.parse().unwrap());
            h
        };
        assert_eq!(bearer(&headers("Bearer s3cret")), Some("s3cret"));
        assert_eq!(bearer(&headers("bearer  s3cret ")), Some("s3cret"));
        assert_eq!(bearer(&headers("Basic dXNlcjpwYXNz")), None);
        assert_eq!(bearer(&headers("Bearer ")), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }

    #[test]
    fn hrefs_stay_below_the_share_s_own_address() {
        let share = Uuid::parse_str(SHARE).unwrap();
        assert_eq!(href(share, ""), format!("/ocm/dav/{SHARE}"));
        assert_eq!(
            href(share, "Plans 2027/b c.txt"),
            format!("/ocm/dav/{SHARE}/Plans%202027/b%20c.txt")
        );
    }

    /// A MOVE may only name a destination in the share it came through.
    /// Another share's id, another door or a path that climbs is refused
    /// before anything is resolved.
    #[test]
    fn a_move_cannot_leave_its_share() {
        let share = Uuid::parse_str(SHARE).unwrap();
        let other = "7c1f1f0a-58a0-4c0b-8a3e-1f2d3c4b5a69";
        assert_eq!(
            destination_below(
                &format!("https://files.example/ocm/dav/{SHARE}/a/new.txt"),
                share
            )
            .unwrap(),
            "a/new.txt"
        );
        assert_eq!(
            destination_below(&format!("/ocm/dav/{SHARE}/new%20name.txt"), share).unwrap(),
            "new name.txt"
        );
        for bad in [
            format!("https://files.example/ocm/dav/{other}/a.txt"),
            "https://files.example/webdav/a.txt".to_string(),
            format!("https://files.example/ocm/dav/{SHARE}/../{other}/a.txt"),
            format!("/ocm/dav/{SHARE}/a%2F..%2Fb"),
            "a.txt".to_string(),
        ] {
            assert!(destination_below(&bad, share).is_err(), "{bad}");
        }
    }

    /// A partner's server is told the standard file properties and nothing
    /// else, whatever it asks for. (`oc:permissions` is cut here like any
    /// other name: the door adds its own answer for the share's top item,
    /// and for no other entry; see the next test.)
    #[test]
    fn a_listing_shows_only_the_standard_properties() {
        let names = |request: PropFindRequest| match shown_only(request).prop_find_type {
            PropFindType::Prop(props) => props
                .into_iter()
                .map(|p| format!("{}{}", p.namespace, p.name))
                .collect::<Vec<_>>(),
            other => panic!("not cut down: {other:?}"),
        };
        let all = names(PropFindRequest {
            prop_find_type: PropFindType::AllProp,
        });
        assert_eq!(all.len(), SHOWN_PROPERTIES.len());
        assert!(all.contains(&"DAV:getetag".to_string()));

        let asked = names(PropFindRequest {
            prop_find_type: PropFindType::Prop(vec![
                QualifiedName::new("DAV:", "getetag"),
                QualifiedName::new("DAV:", "quota-used-bytes"),
                QualifiedName::new("http://owncloud.org/ns", "permissions"),
                QualifiedName::new("urn:x-owner", "note"),
            ]),
        });
        assert_eq!(asked, vec!["DAV:getetag".to_string()]);
    }

    /// What a share allows is decided here on every request, and the
    /// server on the other side has no copy of it worth trusting: the
    /// offer said "view only" or "can edit" once, and a role change is
    /// told to nobody. Another OxiNimbus therefore asks, with the listing
    /// it makes anyway, and used to get no answer (this door cut
    /// `oc:permissions` out of every request), so it went by the first
    /// offer for ever. The entry of the share's top item, as this door
    /// writes it, read back by this server's own client: an editor's
    /// share says so, a viewer's says so too (not "nothing"), and an
    /// entry that is not asked says nothing at all.
    #[test]
    fn the_top_item_says_what_the_share_allows() {
        use crate::application::services::ocm_dav_xml::{PROPFIND_BODY, parse_multistatus};

        let share = Uuid::parse_str(SHARE).unwrap();
        let pass = |can_write| DoorPass {
            share_id: share,
            user_id: Uuid::nil(),
            resource: Resource::File(Uuid::nil()),
            can_write,
        };
        // What this server's own client sends, as the door reads it.
        let asked = WebDavAdapter::parse_propfind(PROPFIND_BODY.as_bytes())
            .expect("the client's own request");
        assert!(asks_permissions(&asked));
        assert!(!asks_permissions(&PropFindRequest {
            prop_find_type: PropFindType::AllProp,
        }));
        let request = shown_only(asked);
        let path = href(share, "");

        let read_back = |own: Vec<(QualifiedName, Option<String>)>, is_folder: bool| {
            let request = request.also_naming(own.iter().map(|(name, _)| name));
            let mut buf = Vec::new();
            {
                let mut writer = Writer::new(&mut buf);
                WebDavAdapter::write_multistatus_start(&mut writer).unwrap();
                if is_folder {
                    WebDavAdapter::write_folder_entry_with_dead_props(
                        &mut writer,
                        &FolderDto::default(),
                        &request,
                        &format!("{path}/"),
                        &own,
                        None,
                    )
                    .unwrap();
                } else {
                    WebDavAdapter::write_file_entry_with_dead_props(
                        &mut writer,
                        &FileDto::default(),
                        &request,
                        &path,
                        &own,
                    )
                    .unwrap();
                }
                WebDavAdapter::write_multistatus_end(&mut writer).unwrap();
            }
            let listing = parse_multistatus(&buf, &path, 10)
                .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&buf)));
            assert_eq!(listing.item.is_folder, is_folder);
            listing.item.can_write
        };
        for is_folder in [false, true] {
            assert_eq!(
                read_back(top_item_props(true, &pass(true), is_folder), is_folder),
                Some(true),
                "an editor's share, folder: {is_folder}"
            );
            assert_eq!(
                read_back(top_item_props(true, &pass(false), is_folder), is_folder),
                Some(false),
                "a viewer's share, folder: {is_folder}"
            );
            // Not asked for, or not the top item: the reader is told
            // nothing and leaves what it shows as it is.
            assert_eq!(
                read_back(top_item_props(false, &pass(true), is_folder), is_folder),
                None
            );
            assert_eq!(read_back(Vec::new(), is_folder), None);
        }
        // An editor never reads as someone who may remove, rename or
        // move the shared item: the door serves none of that.
        for letters in [
            top_item_permissions(true, true),
            top_item_permissions(true, false),
            top_item_permissions(false, true),
        ] {
            assert!(!letters.contains(['D', 'N', 'V', 'R']), "{letters}");
        }
    }
}
