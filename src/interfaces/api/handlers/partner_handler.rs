//! REST handlers for sharing with partner organizations (M4).
//!
//! Three groups, each declared in `routes.rs` (gate and scope) and decided
//! by a service (everything else):
//!
//! * `/api/admin/tenant/partners` — the partner list. Tenant
//!   administrators; merged into `admin_routes()`, so it inherits the admin
//!   role and area.
//! * `/api/partners` — what a member does: see the approved partners,
//!   invite a person there, accept an invitation, keep contacts. Internal
//!   users, `sharing` area.
//! * `/api/partner-shares` — files and folders people at partners shared
//!   with the caller. They stay on the partner's server; browsing and
//!   transfers are passed through. Internal users; `sharing` area for the
//!   list, `files` for content.
//!
//! *Sending* a share has no route here: it is a grant to a contact, made
//! through `POST /api/grants` like any other (`grant_handler`).
//!
//! With the feature switched off every route answers 404.
//! Design: `docs/architecture/partner-sharing.md`.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use futures::StreamExt;
use uuid::Uuid;

use crate::application::dtos::partner_dto::{
    AcceptPartnerInviteDto, AddPartnerDto, CreatePartnerInviteDto, CreatePartnerShareFolderDto,
    NewPartnerInviteDto, PartnerChoiceDto, PartnerContactDto, PartnerDto, PartnerInviteListDto,
    PartnerListDto, PartnerShareDto, PartnerShareListingDto, PartnerSharePathQuery,
    SetPartnerAddressDto, SuspendPartnerDto, UpdatePartnerDto,
};
use crate::application::services::partner_service::{self, PartnerService};
use crate::application::services::partner_share_service::PartnerShareService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// Merged into `/api/admin`: the subtree's admin role and area apply.
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/partners", get(list_partners))
        .route("/tenant/partners", post(add_partner))
        .route("/tenant/partners/address", put(set_partner_address))
        .route("/tenant/partners/{id}", put(update_partner))
        .route("/tenant/partners/{id}", delete(remove_partner))
        .route("/tenant/partners/{id}/suspended", put(suspend_partner))
        .route("/tenant/partners/{id}/check", post(check_partner))
}

/// Nested at `/api/partners`; `routes.rs` declares internal users and the
/// `sharing` area on the nest. Every route is a member's own invitations
/// and contacts, so the subtree declaration is true by construction.
pub fn member_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/", get(list_partner_choices))
        .route("/contacts", get(list_contacts))
        .route("/contacts/{id}", delete(remove_contact))
        .route("/invites", get(list_invites))
        .route("/invites", post(create_invite))
        .route("/invites/accept", post(accept_invite))
        .route("/invites/{id}", delete(delete_invite))
}

fn partners(state: &AppState) -> Result<&PartnerService, AppError> {
    state
        .partner_service
        .as_deref()
        .ok_or_else(|| AppError::not_found("Sharing with partner organizations is not enabled"))
}

fn shares(state: &AppState) -> Result<&Arc<PartnerShareService>, AppError> {
    state
        .partner_share_service
        .as_ref()
        .ok_or_else(|| AppError::not_found("Sharing with partner organizations is not enabled"))
}

/// The entry an OpenCloud administrator adds to `ocmproviders.json`, for
/// the organization known as `host` at `origin`.
fn opencloud_entry(host: &str, origin: &str) -> String {
    let entry = serde_json::json!({
        "name": "OxiNimbus",
        "full_name": "OxiNimbus",
        "organization": "",
        "domain": host,
        "homepage": origin,
        "services": [
            {
                "endpoint": {
                    "type": { "name": "OCM", "description": "Open Cloud Mesh" },
                    "name": "OxiNimbus - OCM API",
                    "path": format!("{origin}/ocm"),
                    "is_monitored": true,
                },
                "api_version": "0.0.1",
                "host": host,
            },
            {
                "endpoint": {
                    "type": { "name": "Webdav", "description": "WebDAV" },
                    "name": "OxiNimbus - WebDAV API",
                    "path": format!("{origin}/ocm/dav/"),
                    "is_monitored": true,
                },
                "api_version": "0.0.1",
                "host": host,
            },
        ],
    });
    serde_json::to_string_pretty(&entry).unwrap_or_default()
}

// ── Administrators ───────────────────────────────────────────────────────

async fn partner_list(service: &PartnerService) -> Result<PartnerListDto, AppError> {
    let own = service.identity().await?.map(|identity| {
        let host = identity.host.as_str().to_string();
        let entry = opencloud_entry(&host, &identity.origin);
        (host, entry)
    });
    Ok(PartnerListDto::new(
        own,
        service.address_choices().await?,
        service.list_partners().await?,
    ))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/partners",
    responses(
        (status = 200, body = PartnerListDto, description = "The organization's address for partners and its partner list"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn list_partners(
    State(state): State<Arc<AppState>>,
    _auth_user: AuthUser,
) -> Result<Json<PartnerListDto>, AppError> {
    Ok(Json(partner_list(partners(&state)?).await?))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/partners/address",
    request_body = SetPartnerAddressDto,
    responses(
        (status = 200, body = PartnerListDto, description = "The address was saved. Partners must use it from now on"),
        (status = 400, description = "Not one of the organization's hostnames", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 405, description = "The address comes from the server's base URL here and cannot be chosen", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn set_partner_address(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<SetPartnerAddressDto>,
) -> Result<Json<PartnerListDto>, AppError> {
    let service = partners(&state)?;
    service.set_identity(auth_user.id, &dto.hostname).await?;
    Ok(Json(partner_list(service).await?))
}

#[utoipa::path(
    post,
    path = "/api/admin/tenant/partners",
    request_body = AddPartnerDto,
    responses(
        (status = 201, body = PartnerDto, description = "The partner's server answered and the organization is approved"),
        (status = 400, description = "Not an address, the organization's own address, an end date in the past, a server that could not be reached, or one that does not support sharing between organizations in the form this server uses or offers no invitations", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Already on the list", body = crate::interfaces::errors::ApiErrorBody),
        (status = 507, description = "The list is full", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn add_partner(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<AddPartnerDto>,
) -> Result<(StatusCode, Json<PartnerDto>), AppError> {
    let partner = partners(&state)?
        .add_partner(
            auth_user.id,
            &dto.host,
            dto.display_name.as_deref(),
            dto.expires_at,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(partner.into())))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/partners/{id}",
    params(("id" = Uuid, Path, description = "Partner id")),
    request_body = UpdatePartnerDto,
    responses(
        (status = 200, body = PartnerDto, description = "Name and end date replaced. An end date in the past is taken: the approval has then ended, and nothing is shared in either direction until it is moved or removed"),
        (status = 400, description = "The name is empty", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such partner", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn update_partner(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<UpdatePartnerDto>,
) -> Result<Json<PartnerDto>, AppError> {
    let partner = partners(&state)?
        .update_partner(auth_user.id, id, &dto.display_name, dto.expires_at)
        .await?;
    Ok(Json(partner.into()))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/partners/{id}/suspended",
    params(("id" = Uuid, Path, description = "Partner id")),
    request_body = SuspendPartnerDto,
    responses(
        (status = 200, body = PartnerDto, description = "Suspended: nothing is shared in either direction until resumed; shares and contacts are kept"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such partner", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn suspend_partner(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<SuspendPartnerDto>,
) -> Result<Json<PartnerDto>, AppError> {
    let partner = partners(&state)?
        .set_suspended(auth_user.id, id, dto.suspended)
        .await?;
    Ok(Json(partner.into()))
}

#[utoipa::path(
    post,
    path = "/api/admin/tenant/partners/{id}/check",
    params(("id" = Uuid, Path, description = "Partner id")),
    responses(
        (status = 200, body = PartnerDto, description = "The partner's server was asked to describe itself; `last_error` says how that went (`unreachable`, `not_ocm`, `old_protocol`, `no_invites`)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such partner on the list; a removed one is not on it, and its server is not called", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn check_partner(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<PartnerDto>, AppError> {
    let partner = partners(&state)?.check_partner(auth_user.id, id).await?;
    Ok(Json(partner.into()))
}

#[utoipa::path(
    delete,
    path = "/api/admin/tenant/partners/{id}",
    params(("id" = Uuid, Path, description = "Partner id")),
    responses(
        (status = 204, description = "Removed, with every share to and from its people. Cannot be undone"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Tenant administrators only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such partner", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn remove_partner(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    partners(&state)?.remove_partner(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── Members: partners, invitations, contacts ─────────────────────────────

#[utoipa::path(
    get,
    path = "/api/partners",
    responses(
        (status = 200, body = Vec<PartnerChoiceDto>, description = "The partners whose people can be invited now"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn list_partner_choices(
    State(state): State<Arc<AppState>>,
    _auth_user: AuthUser,
) -> Result<Json<Vec<PartnerChoiceDto>>, AppError> {
    let rows = partners(&state)?.partners_for_members().await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/api/partners/contacts",
    responses(
        (status = 200, body = Vec<PartnerContactDto>, description = "The people at partners the caller can share with"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn list_contacts(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<Vec<PartnerContactDto>>, AppError> {
    let rows = partners(&state)?.list_contacts(auth_user.id).await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    delete,
    path = "/api/partners/contacts/{id}",
    params(("id" = Uuid, Path, description = "Contact id")),
    responses(
        (status = 204, description = "No longer a contact. What was already shared with the person stays shared until taken back"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not one of the caller's contacts", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn remove_contact(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    partners(&state)?.remove_contact(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/partners/invites",
    responses(
        (status = 200, body = PartnerInviteListDto, description = "The caller's invitations nobody has accepted yet"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn list_invites(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<PartnerInviteListDto>, AppError> {
    let rows = partners(&state)?.list_invites(auth_user.id).await?;
    Ok(Json(PartnerInviteListDto::new(rows)))
}

#[utoipa::path(
    post,
    path = "/api/partners/invites",
    request_body = CreatePartnerInviteDto,
    responses(
        (status = 201, body = NewPartnerInviteDto, description = "An invitation for one person at the partner, good for 24 hours. The code is shown this once. A note longer than 200 characters is cut"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "No such partner, or one that may not be used now (suspended, or its approval has ended)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The organization has no address for partners yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 507, description = "Too many open invitations", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn create_invite(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<CreatePartnerInviteDto>,
) -> Result<(StatusCode, Json<NewPartnerInviteDto>), AppError> {
    let invite = partners(&state)?
        .create_invite(
            auth_user.id,
            dto.partner_id,
            dto.note.as_deref().unwrap_or(""),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(invite.into())))
}

#[utoipa::path(
    delete,
    path = "/api/partners/invites/{id}",
    params(("id" = Uuid, Path, description = "Invitation id")),
    responses(
        (status = 204, description = "Withdrawn: the code no longer works"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not one of the caller's open invitations", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn delete_invite(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    partners(&state)?.delete_invite(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/partners/invites/accept",
    request_body = AcceptPartnerInviteDto,
    responses(
        (status = 200, body = PartnerContactDto, description = "The person who sent the invitation is now a contact, and the caller is one of theirs"),
        (status = 400, description = "Not an invitation, or one that is not valid any more", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing; or the invitation is not from a partner on this organization's list; or the partner's server refused, usually because its administrator has not approved this organization; or an administrator here switched off the person who sent the invitation", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The organization has no address for partners yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 429, description = "Too many invitations accepted by this member within a minute", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The partner's server could not be reached, or gave an answer this server cannot use", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn accept_invite(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Json(dto): Json<AcceptPartnerInviteDto>,
) -> Result<Json<PartnerContactDto>, AppError> {
    let partners = partners(&state)?;
    // Before anything is sent. Each attempt, a real code or junk, is one
    // call to the partner's server, and the partner counts those against
    // this whole organization: without a limit of their own, one member
    // repeating this request used up what every colleague's shares and
    // invitations to that partner are sent on.
    if state
        .partner_accept_rate_limiter
        .check_and_increment(&auth_user.id.to_string())
        .is_err()
    {
        partner_service::accept_rate_limited(auth_user.id);
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many invitations at once. Try again in a minute.",
            "RateLimited",
        ));
    }
    let link = dto.token.as_deref().zip(dto.provider_domain.as_deref());
    let contact = partners
        .accept_invite(auth_user.id, dto.invite_code.as_deref(), link)
        .await?;
    Ok(Json(contact.into()))
}

// ── Members: shares received from partners ───────────────────────────────

/// Nested at `/api/partner-shares`; `routes.rs` declares internal users on
/// the nest and the area per route here: listing, accepting and removing
/// are sharing, what is inside a share is files.
pub fn share_routes() -> GatedRouter<Arc<AppState>> {
    use crate::application::ports::scope_ports::{Condition, Scope};
    let sharing = [Condition::scope_by_verb(Scope::Sharing)];
    let files = [Condition::scope_by_verb(Scope::Files)];
    GatedRouter::new()
        .route("/", get(list_shares).policy(sharing))
        .route("/{id}/accept", post(accept_share).policy(sharing))
        .route("/{id}", delete(remove_share).policy(sharing))
        .route("/{id}/items", get(browse_share).policy(files))
        .route("/{id}/content", get(download_from_share).policy(files))
        .route("/{id}/content", put(upload_to_share).policy(files))
        .route("/{id}/folders", post(create_folder_in_share).policy(files))
}

/// A `path` query as names. Empty for the share's top; the service checks
/// that every name is one.
fn names(path: &str) -> Vec<&str> {
    path.split('/').filter(|name| !name.is_empty()).collect()
}

#[utoipa::path(
    get,
    path = "/api/partner-shares",
    responses(
        (status = 200, body = Vec<PartnerShareDto>, description = "What people at partners shared with the caller, newest first"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Partner sharing is switched off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn list_shares(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
) -> Result<Json<Vec<PartnerShareDto>>, AppError> {
    let rows = shares(&state)?.list_received(auth_user.id).await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    post,
    path = "/api/partner-shares/{id}/accept",
    params(("id" = Uuid, Path, description = "Share id")),
    responses(
        (status = 200, body = PartnerShareDto, description = "Accepted: it can be opened now"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn accept_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<PartnerShareDto>, AppError> {
    let row = shares(&state)?.accept(auth_user.id, id).await?;
    Ok(Json(row.into()))
}

#[utoipa::path(
    delete,
    path = "/api/partner-shares/{id}",
    params(("id" = Uuid, Path, description = "Share id")),
    responses(
        (status = 204, description = "Declined or removed from the caller's list. The item itself is untouched on the partner's server"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn remove_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    shares(&state)?.remove(auth_user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/partner-shares/{id}/items",
    params(("id" = Uuid, Path, description = "Share id"), PartnerSharePathQuery),
    responses(
        (status = 200, body = PartnerShareListingDto, description = "The item at `path` and, for a folder, what is directly inside it, read from the partner's server now"),
        (status = 400, description = "Not a path inside the share", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing; or the partner is not approved now; or its server no longer gives access to the share", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received, or nothing at that path", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The share is not accepted yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The partner's server could not be reached, or gave an answer this server cannot use", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn browse_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<PartnerSharePathQuery>,
) -> Result<Json<PartnerShareListingDto>, AppError> {
    let segments = names(&query.path);
    let (row, listing) = shares(&state)?.browse(auth_user.id, id, &segments).await?;
    Ok(Json(PartnerShareListingDto {
        share: row.into(),
        path: segments.join("/"),
        item: listing.item.into(),
        children: listing.children.into_iter().map(Into::into).collect(),
    }))
}

#[utoipa::path(
    get,
    path = "/api/partner-shares/{id}/content",
    params(
        ("id" = Uuid, Path, description = "Share id"),
        PartnerSharePathQuery,
        ("Range" = Option<String>, Header, description = "One byte range, passed on to the partner's server"),
    ),
    responses(
        (status = 200, description = "The file, always as a download: content from another organization is never shown from this address", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 206, description = "The requested range", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 400, description = "Not a path inside the share; or a folder, or a range outside the file, when the partner's server says so (OpenCloud sends an empty file for a folder)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing; or the partner is not approved now; or its server no longer gives access to the share", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received, or nothing at that path", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The share is not accepted yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The partner's server could not be reached, or gave an answer this server cannot use", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn download_from_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<PartnerSharePathQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let segments = names(&query.path);
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (download, name) = shares(&state)?
        .download(auth_user.id, id, &segments, range)
        .await?;

    // The partner's server chose none of these headers. The type is fixed
    // and the disposition is `attachment`, so nothing it sends can render
    // as a page of this origin.
    let status = if download.status == 206 {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            super::file_handler::build_content_disposition(
                &name,
                "application/octet-stream",
                false,
            ),
        )
        .header("X-Content-Type-Options", "nosniff")
        .header(header::CACHE_CONTROL, "private, no-store");
    if let Some(length) = download.content_length {
        builder = builder.header(header::CONTENT_LENGTH, length);
    }
    if let Some(range) = download
        .content_range
        .as_deref()
        .filter(|_| download.status == 206)
    {
        builder = builder.header(header::CONTENT_RANGE, range);
    }
    builder
        .body(Body::from_stream(download.into_stream()))
        .map_err(|e| AppError::internal_error(format!("response: {e}")))
}

/// An upload handed on to the partner's server as it arrives.
///
/// `reqwest` wants a body that is `Sync`, which an axum request body is
/// not, so a task reads the one and this hands its chunks to the other.
/// The channel is short: a slow partner slows the browser down instead of
/// filling memory.
struct Relay {
    chunks: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
}

impl http_body::Body for Relay {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        self.chunks
            .poll_recv(cx)
            .map(|chunk| chunk.map(|chunk| chunk.map(http_body::Frame::data)))
    }
}

/// `body` as something to send on, cut off with an error once it carries
/// more than the `length` its sender announced.
fn relay(body: Body, length: u64) -> reqwest::Body {
    let (tx, chunks) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        let mut passed = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(bytes) => {
                    passed += bytes.len() as u64;
                    if passed > length {
                        Err(std::io::Error::other("more content than announced"))
                    } else {
                        Ok(bytes)
                    }
                }
                Err(error) => Err(std::io::Error::other(error)),
            };
            let last = chunk.is_err();
            if tx.send(chunk).await.is_err() || last {
                break;
            }
        }
    });
    reqwest::Body::wrap(Relay { chunks })
}

#[utoipa::path(
    put,
    path = "/api/partner-shares/{id}/content",
    params(
        ("id" = Uuid, Path, description = "Share id"),
        PartnerSharePathQuery,
        ("Content-Length" = u64, Header, description = "Size of the file. Required"),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The file. It is passed straight to the partner's server and not kept or scanned here"),
    responses(
        (status = 204, description = "Stored on the partner's server at `path`, replacing a file of that name"),
        (status = 400, description = "Not a path inside the share, or no name to write to", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing; or the partner is not approved now; or its server refused the change, usually because the share is view-only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received, or no such folder", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The file is in use at the partner", body = crate::interfaces::errors::ApiErrorBody),
        (status = 411, description = "No Content-Length", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The share is not accepted yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 413, description = "Larger than this server passes on in one upload", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The partner's server could not be reached, or gave an answer this server cannot use", body = crate::interfaces::errors::ApiErrorBody),
        (status = 507, description = "The partner's server has no room for it, or does not take files this large", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn upload_to_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<PartnerSharePathQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, AppError> {
    let service = shares(&state)?;
    let length: u64 = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| {
            AppError::new(
                StatusCode::LENGTH_REQUIRED,
                "Content-Length is required",
                "LengthRequired",
            )
        })?;
    if length > state.core.config.storage.direct_put_limit() as u64 {
        return Err(AppError::payload_too_large(
            "The file is larger than this server passes on in one upload",
        ));
    }
    let segments = names(&query.path);
    service
        .upload(auth_user.id, id, &segments, relay(body, length), length)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/partner-shares/{id}/folders",
    params(("id" = Uuid, Path, description = "Share id")),
    request_body = CreatePartnerShareFolderDto,
    responses(
        (status = 201, description = "Created on the partner's server"),
        (status = 400, description = "Not a path inside the share, or no name to create", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Guests cannot use partner sharing; or the partner is not approved now; or its server refused the change, usually because the share is view-only", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Not a share the caller received, or no such parent folder", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "Something of that name is already there, or the place is in use at the partner", body = crate::interfaces::errors::ApiErrorBody),
        (status = 412, description = "The share is not accepted yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 503, description = "The partner's server could not be reached, or gave an answer this server cannot use", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "partners",
)]
pub async fn create_folder_in_share(
    State(state): State<Arc<AppState>>,
    auth_user: AuthUser,
    Path(id): Path<Uuid>,
    Json(dto): Json<CreatePartnerShareFolderDto>,
) -> Result<StatusCode, AppError> {
    let segments = names(&dto.path);
    shares(&state)?
        .create_folder(auth_user.id, id, &segments)
        .await?;
    Ok(StatusCode::CREATED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[test]
    fn a_path_query_is_a_list_of_names() {
        assert!(names("").is_empty());
        assert!(names("/").is_empty());
        assert_eq!(names("a/b c/d.txt"), ["a", "b c", "d.txt"]);
        assert_eq!(names("/a//b/"), ["a", "b"]);
        // Not this function's call to refuse: the service checks every
        // name, and `..` is not one.
        assert_eq!(names("../x"), ["..", "x"]);
    }

    /// What an OpenCloud administrator pastes must name this organization
    /// under the address its people are known by, with the two services
    /// OpenCloud looks for.
    #[test]
    fn the_opencloud_entry_names_both_services() {
        let entry: serde_json::Value = serde_json::from_str(&opencloud_entry(
            "files.acme.example",
            "https://files.acme.example",
        ))
        .unwrap();
        assert_eq!(entry["domain"], "files.acme.example");
        let kinds: Vec<_> = entry["services"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["endpoint"]["type"]["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["OCM", "Webdav"]);
        assert_eq!(
            entry["services"][0]["endpoint"]["path"],
            "https://files.acme.example/ocm"
        );
        assert_eq!(
            entry["services"][1]["endpoint"]["path"],
            "https://files.acme.example/ocm/dav/"
        );
    }

    async fn collect(body: reqwest::Body) -> Result<Vec<u8>, String> {
        body.collect()
            .await
            .map(|all| all.to_bytes().to_vec())
            .map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn an_upload_is_passed_on_whole() {
        let sent = relay(Body::from(vec![7u8; 100_000]), 100_000);
        assert_eq!(collect(sent).await.unwrap().len(), 100_000);
    }

    /// A body longer than its announced length must not reach the partner
    /// as a complete file: the transfer ends in an error instead.
    #[tokio::test]
    async fn an_upload_longer_than_announced_is_cut_off() {
        let sent = relay(Body::from(vec![7u8; 100]), 10);
        assert!(collect(sent).await.is_err());
    }
}
