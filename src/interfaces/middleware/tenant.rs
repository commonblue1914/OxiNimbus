//! Multi-tenant request binding: hostname → tenant, and the surface gate.
//!
//! Installed by `main.rs` as the outermost application layer, and only in
//! multi-tenant mode (`OXICLOUD_MULTI_TENANT=true`). Single-tenant servers
//! never run it: there the ambient tenant is the default tenant, see
//! `common::tenant_context`.
//!
//! For each request it:
//!
//! 1. resolves the tenant from the request's hostname (the `Host` header,
//!    or the HTTP/2 `:authority`). `X-Forwarded-Host` is NOT read: the
//!    reverse proxy must pass the original `Host` through. An unknown
//!    hostname is refused with 421 Misdirected Request, a suspended tenant
//!    with 403, before any handler, session or credential is looked at.
//!    One door is different: an Office editor may call `/wopi/files/*` at
//!    an address that is no tenant's ([`OfficeCallbacks`]);
//! 2. refuses every surface that is not on the multi-tenant allowlist
//!    ([`multi_tenant_route_allowed`]) — deny by default, so a route added
//!    later is unreachable in multi-tenant mode until someone has checked it
//!    is tenant-safe and listed it;
//! 3. refuses a WebDAV COPY or MOVE whose `Destination` names another host
//!    ([`destination_is_elsewhere`]);
//! 4. runs the rest of the request, INCLUDING the polling of its response
//!    body, inside `tenant_context::scope`, so every database connection it
//!    checks out carries the tenant (see `infrastructure::db`).
//!
//! See `docs/architecture/multi-tenancy.md`.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http_body::{Body as HttpBody, Frame, SizeHint};

use crate::application::ports::tenant_ports::{TenantDirectoryPort, normalize_hostname};
use crate::application::services::wopi_token_service::WopiTokenService;
use crate::common::config::WopiConfig;
use crate::common::tenant_context;
use crate::domain::entities::tenant::{TenantId, TenantState};

/// State for [`tenant_layer`].
#[derive(Clone)]
pub struct TenantLayerState {
    pub directory: Arc<dyn TenantDirectoryPort>,
    /// `None` when editors are told each tenant's own hostname.
    pub office_callbacks: Option<Arc<OfficeCallbacks>>,
}

/// The addresses Office editors reach this server at, where that is one
/// address for every tenant (`OXICLOUD_WOPI_BASE_URL`, or an editor's
/// `CALLBACK_URL`): a container or cluster name, or a host an editor's own
/// allowlist can name without knowing the tenants.
///
/// The hostname says nothing about the tenant there, so the access token
/// does: this server signed it for one tenant, and nothing else in the
/// request is believed. The door is `/wopi/files/*` alone.
pub struct OfficeCallbacks {
    hostnames: Vec<String>,
    tokens: Arc<WopiTokenService>,
}

impl OfficeCallbacks {
    pub fn new(wopi: &WopiConfig, tokens: Arc<WopiTokenService>) -> Option<Self> {
        let named = wopi.editors.iter().filter_map(|e| e.callback_url.as_ref());
        let hostnames: Vec<String> = wopi
            .base_url
            .iter()
            .chain(named)
            .filter_map(|url| url::Url::parse(url).ok())
            .filter_map(|url| normalize_hostname(url.host_str()?))
            .collect();
        (!hostnames.is_empty()).then_some(Self { hostnames, tokens })
    }

    fn is_called(&self, req: &Request, hostname: &str) -> bool {
        req.uri().path().starts_with("/wopi/files/") && self.hostnames.iter().any(|h| h == hostname)
    }

    /// The tenant the request's token was made for, and the hostname its
    /// person uses.
    fn tenant_of(&self, req: &Request) -> Option<(TenantId, Option<String>)> {
        let query = req.uri().query()?;
        let (_, token) =
            url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "access_token")?;
        let claims = self.tokens.validate_token(&token).ok()?;
        let tenant = tenant_context::tenant_of_claim(claims.tid.as_deref());
        Some((tenant, claims.host))
    }
}

/// The hostname the tenant is looked up by, and the same host with the
/// port the client used (`a.example.test:8443`) for URLs handed back to it.
fn request_host(req: &Request) -> Option<(String, String)> {
    let raw = req
        .uri()
        .authority()
        .map(|a| a.as_str().to_string())
        .or_else(|| {
            req.headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })?;
    // An authority may carry userinfo; a Host header never should.
    let raw = raw.rsplit('@').next().unwrap_or(&raw).trim().to_string();
    let hostname = normalize_hostname(&raw)?;
    // Rebuilt from the normalised name, never echoed: the value ends up in
    // URLs sent to clients.
    let port = raw
        .rsplit_once(':')
        .map(|(_, port)| port)
        .filter(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()));
    let authority = match port {
        Some(port) => format!("{hostname}:{port}"),
        None => hostname.clone(),
    };
    Some((hostname, authority))
}

/// Whether a COPY or MOVE names a `Destination` on another host.
///
/// The WebDAV handlers read the destination's PATH and ignore its host. On
/// one server for one organisation that forgives a proxy that rewrites
/// hostnames. Here every hostname is a tenant: a request to tenant A that
/// asks for a move to `https://b.example/webdav/x` would be carried out
/// inside A and reported as a success. It is refused with the 502 that
/// RFC 4918 §9.8.5 and §9.9.4 give a destination on another server.
fn destination_is_elsewhere(req: &Request, hostname: &str) -> bool {
    if !matches!(req.method().as_str(), "COPY" | "MOVE") {
        return false;
    }
    let Some(destination) = req
        .headers()
        .get("destination")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let destination = destination.trim();
    let rest = match destination.split_once("://") {
        // `/webdav/a://b` is a path: a scheme has no slash before it.
        Some((scheme, rest)) if !scheme.contains('/') => rest,
        _ => match destination.strip_prefix("//") {
            Some(rest) => rest,
            None => return false,
        },
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    normalize_hostname(authority).as_deref() != Some(hostname)
}

fn plain(status: StatusCode, msg: &'static str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], msg).into_response()
}

pub async fn tenant_layer(
    State(state): State<TenantLayerState>,
    req: Request,
    next: Next,
) -> Response {
    let Some((hostname, authority)) = request_host(&req) else {
        tracing::info!(
            target: "audit",
            event = "tenancy.request_rejected",
            reason = "no_hostname",
            "👮🏻‍♂️ request without a usable Host refused",
        );
        return plain(StatusCode::MISDIRECTED_REQUEST, "Unknown host");
    };
    let mut authority = authority;
    let looked_up = match &state.office_callbacks {
        Some(office) if office.is_called(&req, &hostname) => {
            let Some((id, host)) = office.tenant_of(&req) else {
                tracing::info!(
                    target: "audit",
                    event = "wopi.request_refused",
                    reason = "bad_token",
                    hostname = %hostname,
                    "👮🏻‍♂️ Office editor request without a valid access token refused",
                );
                return plain(StatusCode::UNAUTHORIZED, "");
            };
            if let Some(host) = host {
                authority = host;
            }
            let found = state.directory.get(id).await;
            found.map(|record| record.map(|r| r.tenant))
        }
        _ => state.directory.resolve_hostname(&hostname).await,
    };
    let tenant = match looked_up {
        Ok(Some(t)) => t,
        Ok(None) => {
            tracing::info!(
                target: "audit",
                event = "tenancy.request_rejected",
                reason = "unknown_hostname",
                hostname = %hostname,
                "👮🏻‍♂️ request for a hostname no tenant registered refused",
            );
            return plain(StatusCode::MISDIRECTED_REQUEST, "Unknown host");
        }
        Err(e) => {
            // Unknown, not absent: neither admit nor call it misdirected.
            tracing::warn!(
                target: "audit",
                event = "tenancy.resolution_failed",
                reason = if e.is_transient() { "transient_backend" } else { "lookup_failed" },
                hostname = %hostname,
                error = %e,
                "👮🏻‍♂️ tenant could not be resolved — answered 503",
            );
            return plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "Service temporarily unavailable",
            );
        }
    };
    if tenant.state != TenantState::Active {
        tracing::info!(
            target: "audit",
            event = "tenancy.request_rejected",
            reason = "tenant_suspended",
            tenant_id = %tenant.id,
            hostname = %hostname,
            "👮🏻‍♂️ request for a suspended tenant refused",
        );
        return plain(StatusCode::FORBIDDEN, "This organisation is suspended");
    }
    if !multi_tenant_route_allowed(req.method(), req.uri().path(), tenant.id) {
        tracing::info!(
            target: "audit",
            event = "tenancy.surface_blocked",
            reason = "not_on_multi_tenant_allowlist",
            tenant_id = %tenant.id,
            method = %req.method(),
            path = %req.uri().path(),
            "👮🏻‍♂️ surface disabled in multi-tenant mode",
        );
        return plain(StatusCode::NOT_FOUND, "Not available on this server");
    }
    if destination_is_elsewhere(&req, &hostname) {
        tracing::info!(
            target: "audit",
            event = "tenancy.request_rejected",
            reason = "destination_on_other_host",
            tenant_id = %tenant.id,
            hostname = %hostname,
            method = %req.method(),
            "👮🏻‍♂️ COPY/MOVE to another host refused",
        );
        return plain(
            StatusCode::BAD_GATEWAY,
            "The destination is on another server",
        );
    }
    let id = tenant.id;
    let response = tenant_context::request_scope(id, &authority, next.run(req)).await;
    response.map(|body| {
        Body::new(TenantScopedBody {
            tenant: id,
            inner: body,
        })
    })
}

/// Polls the wrapped body inside the tenant's scope. A handler's async
/// scope ends when it returns the response; a streamed body (a download
/// reading chunk manifests, a ZIP) is polled afterwards by hyper, and
/// without this its database reads would run with no tenant and see
/// nothing.
struct TenantScopedBody {
    tenant: TenantId,
    inner: Body,
}

impl HttpBody for TenantScopedBody {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let tenant = self.tenant;
        tenant_context::sync_scope(tenant, || Pin::new(&mut self.inner).poll_frame(cx))
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// The multi-tenant allowlist. Deny by default.
///
/// Every surface listed here has been checked to keep its data inside the
/// request's tenant: it reads and writes only through row-level-security
/// tables and the tenant-routed blob backend, and holds no process-wide
/// cache keyed without the tenant. A surface NOT listed — CalDAV, CardDAV,
/// the message bus, dedup probes, batch/ZIP, instance
/// settings — has at least one process-wide index, cache or credential
/// type that is not tenant-aware yet, so it stays off until it is fixed
/// and added here with a test.
///
/// The default tenant additionally keeps instance administration and the
/// tenant management endpoints: it is the platform operator's tenant.
pub fn multi_tenant_route_allowed(method: &Method, path: &str, tenant: TenantId) -> bool {
    let path = path.trim_end_matches('/');
    let api = path == "/api" || path.starts_with("/api/");
    let under = |prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    if !api {
        // File sync clients (M2 phase E): WebDAV, and the Nextcloud API's
        // files, trash, versions, chunked uploads, account and pairing
        // doors. Their credentials are app passwords, which row-level
        // security confines to the tenant that minted them. Listed leaf by
        // leaf: a bare `/remote.php` would also open what is added under
        // it later.
        const SYNC_DOORS: &[&str] = &[
            "/webdav",
            "/status.php",
            "/remote.php/webdav",
            "/remote.php/dav/files",
            "/remote.php/dav/uploads",
            "/remote.php/dav/trashbin",
            "/remote.php/dav/versions",
            "/remote.php/dav/avatars",
            "/ocs/v1.php/cloud",
            "/ocs/v2.php/cloud",
            "/ocs/v1.php/core/apppassword",
            "/ocs/v2.php/core/apppassword",
            "/ocs/v2.php/apps/notifications",
            "/ocs/v2.php/apps/recommendations",
            "/ocs/v2.php/apps/files_sharing",
            // Unified search: the same tenant-scoped search as `/api/search`.
            "/ocs/v2.php/search",
            "/index.php/204",
            "/index.php/login/v2",
            "/index.php/core/preview",
            "/index.php/avatar",
            "/login/v2",
        ];
        // `/remote.php/dav` itself is a static discovery answer.
        if path == "/remote.php/dav" || SYNC_DOORS.iter().any(|p| under(p)) {
            return true;
        }
        // Open Cloud Mesh (M4): what a partner organization's server
        // calls, on the hostname of the organization it addresses. Every
        // table behind these is tenant-scoped under row-level security
        // (`ocm.*`), a share's secret opens only a share of the
        // organization the hostname names, and the caller is checked
        // against that organization's own partner list. Listed leaf by
        // leaf and verb by verb, so a route added under `/ocm` later is
        // not open here by accident. See
        // `docs/architecture/partner-sharing.md`.
        if matches!(path, "/.well-known/ocm" | "/ocm-provider") {
            return method == Method::GET || method == Method::HEAD;
        }
        if matches!(
            path,
            "/ocm/shares" | "/ocm/notifications" | "/ocm/invite-accepted"
        ) {
            return method == Method::POST;
        }
        if under("/ocm/dav") {
            return true;
        }
        // Office editing (M4): the protocol door editors call and the page
        // they run in. An access token names its tenant and is refused in
        // any other (`wopi_session.rs`); locks and each tenant's choice of
        // editors are tenant-scoped under row-level security, and whether
        // a tenant uses an editor at all is its own switch (off until its
        // administrator turns it on).
        if path.starts_with("/wopi/files/") {
            return matches!(*method, Method::GET | Method::HEAD | Method::POST);
        }
        if path.starts_with("/wopi/edit/") || path == "/wopi/supported-extensions" {
            return method == Method::GET || method == Method::HEAD;
        }
        // The AI connector (M4): the door AI apps call and the OAuth
        // addresses through which a person lets one in. Connections,
        // codes, tokens and the choice whether to have any of it (off
        // until the tenant's administrator turns it on) are tenant-scoped
        // under row-level security; a sign-in that waits in memory is
        // kept with its tenant (`ai_sign_in_requests.rs`); what is read is
        // read as the person. Verb by verb, as above; `/mcp` itself
        // answers every verb but POST with 405, which its clients expect.
        // See `docs/architecture/ai-connector.md`.
        if path == "/mcp" {
            return true;
        }
        if matches!(
            path,
            "/.well-known/oauth-protected-resource"
                | "/.well-known/oauth-protected-resource/mcp"
                | "/.well-known/oauth-authorization-server"
        ) {
            return matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
        }
        if path == "/oauth/authorize" {
            return method == Method::GET || method == Method::HEAD;
        }
        if matches!(path, "/oauth/register" | "/oauth/token" | "/oauth/revoke") {
            return method == Method::POST || method == Method::OPTIONS;
        }
        // Otherwise only the SPA shell and its static assets: GET/HEAD,
        // and none of the protocol doors that share the origin.
        const PROTOCOL_DOORS: &[&str] = &[
            "/caldav",
            "/carddav",
            "/remote.php",
            "/ocs",
            "/index.php",
            "/public.php",
            "/ocm",
            "/ocm-provider",
            "/wopi",
            "/mcp",
            "/oauth",
            "/.well-known",
            "/magic",
        ];
        return !PROTOCOL_DOORS.iter().any(|p| under(p))
            && (method == Method::GET || method == Method::HEAD);
    }

    // Platform operator surfaces: default tenant only. First-run setup
    // creates the platform owner and records "initialized" in the
    // instance-wide settings, so it belongs here too; a new tenant gets
    // its owner from `POST /api/platform/tenants` instead.
    if under("/api/setup") {
        return tenant.is_default();
    }
    if under("/api/admin") || under("/api/platform") {
        if tenant.is_default() {
            return true;
        }
        // A tenant's own administrators manage their own accounts and
        // sessions, and read their tenant's storage against its quota
        // (M2 phase B). Everything else under /api/admin is instance-wide.
        return under("/api/admin/users")
            || under("/api/admin/sessions")
            || under("/api/admin/tenant");
    }

    // Public links (M2 phase C). `/api/s/{token}` is the visitor's door:
    // exactly the token landing, the password check and the drop upload.
    // The token resolves under the request tenant's row-level security,
    // and the credentials it hands out name that tenant
    // (`share_ring`, `share_unlock_cookie`). Listed verb by verb so a
    // route added under `/api/s` later is not open here by accident.
    if let Some(rest) = path.strip_prefix("/api/s/") {
        return match rest.split('/').collect::<Vec<_>>().as_slice() {
            [token] if !token.is_empty() => method == Method::GET || method == Method::HEAD,
            [token, "verify" | "upload"] if !token.is_empty() => method == Method::POST,
            _ => false,
        };
    }

    const ALLOWED: &[&str] = &[
        // Session lifecycle. Every token minted here carries the tenant.
        "/api/auth/login",
        "/api/auth/refresh",
        "/api/auth/logout",
        "/api/auth/me",
        "/api/auth/change-password",
        "/api/auth/sessions",
        "/api/auth/dpop",
        "/api/auth/opaque",
        // App passwords for sync clients, and the browser half of the
        // Nextcloud pairing (M2 phase E).
        "/api/auth/app-passwords",
        "/api/auth/pending-flow",
        // Anonymous bootstrap data for the SPA.
        "/api/config",
        "/api/status",
        "/api/i18n",
        // Files: upload, list, download, organise.
        "/api/files",
        "/api/folders",
        "/api/uploads",
        "/api/drives",
        "/api/trash",
        "/api/recent",
        "/api/favorites",
        // Sharing with another account of the same tenant.
        "/api/grants",
        "/api/users",
        // Public links and drops the tenant's users manage (M2 phase C).
        // `storage.shares` and the drop tables are tenant-scoped; whether a
        // tenant allows links at all is its own policy, enforced in
        // `ShareService` (off until the tenant's administrator enables it).
        "/api/shares",
        // Organizational units, delegated administration and group
        // management (M4). Every table is tenant-scoped under row-level
        // security (`auth.org_unit*`, `auth.subject_groups`,
        // `auth.subject_group_members`), with composite foreign keys so a
        // unit, its people and its groups share one tenant; the caller's
        // authority is read per request under the same policy
        // (`OrgUnitService::authority`), and the caches it touches are
        // keyed by user id. The account actions reuse the paths
        // `/api/admin/users` already serves here.
        "/api/org-units",
        "/api/groups",
        // The bell (M4: mentions, replies and suggestion decisions land
        // here). `notif.notifications` is tenant-scoped under row-level
        // security, and every statement also names the caller
        // (`notification_pg_repository.rs`).
        "/api/notifications",
        // Sharing with partner organizations (M4): a member's contacts
        // and invitations, and the shares partners' people sent them.
        // `ocm.*` is tenant-scoped under row-level security with
        // composite foreign keys; the partner list itself is the
        // organization's own, under `/api/admin/tenant`.
        "/api/partners",
        "/api/partner-shares",
        // The AI connector (M4): the caller's own connections and keys,
        // and consenting to an app. See `/mcp` above.
        "/api/ai-connector",
        // The built-in assistant: whether the tenant has one, and a
        // question to it. The model, its key and the switch are the
        // tenant's own row (`storage.tenant_ai_assistant_settings`, under
        // row-level security; the key sealed to the tenant); a question
        // runs in the asker's tenant from start to end; its limits are
        // keyed by tenant and person; and an address on the server's own
        // network is usable only by the tenant the operator listed it
        // for. See `docs/architecture/ai-assistant.md`.
        "/api/ai-assistant",
    ];
    if ALLOWED.iter().any(|p| under(p)) {
        // Content-hash lookups are an existence oracle; kept off.
        return !(under("/api/files/by-hash"));
    }
    // Recipient lookup for the share dialog: the tenant's user directory,
    // read only.
    if (method == Method::GET || method == Method::HEAD)
        && under("/api/address-books/system/contacts")
    {
        return true;
    }
    // Secure view (M3 phase F): read only. What it reads is tenant-scoped
    // under row-level security, and whether the tenant allows it at all is
    // its own switch (off until its administrator turns it on).
    if (method == Method::GET || method == Method::HEAD) && under("/api/secure-view") {
        return true;
    }
    // Office editing (M4): the tenant's editors, and opening a document in
    // one. See `/wopi/files` above.
    if (method == Method::GET || method == Method::HEAD)
        && matches!(path, "/api/office-editing" | "/api/wopi/editor-url")
    {
        return true;
    }
    // Whether the tenant has comments on (M4). The comments themselves live
    // under `/api/files/{id}/…`, tenant-scoped under row-level security.
    if (method == Method::GET || method == Method::HEAD) && path == "/api/comments/status" {
        return true;
    }
    // Search (M3 phase A): names through row-level security, content through
    // the index, whose every query is scoped to the request's tenant
    // (`tantivy_content_index.rs`). Read only; the operator's cache flush
    // lives under `/api/admin`, the platform tenant's.
    if (method == Method::GET || method == Method::HEAD)
        && (path == "/api/search" || path == "/api/search/suggest")
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::entities::tenant::DEFAULT_TENANT_ID;
    use uuid::Uuid;

    fn other() -> TenantId {
        TenantId(Uuid::from_u128(42))
    }

    #[test]
    fn file_and_sharing_surfaces_are_open_to_every_tenant() {
        for p in [
            "/api/files/upload",
            "/api/folders",
            "/api/files/abc/download",
            "/api/grants",
            "/api/auth/login",
            "/api/users/123",
        ] {
            assert!(multi_tenant_route_allowed(&Method::POST, p, other()), "{p}");
        }
        // Search is read only (M3 phase A).
        for p in ["/api/search", "/api/search/suggest", "/api/search/"] {
            assert!(multi_tenant_route_allowed(&Method::GET, p, other()), "{p}");
        }
        assert!(multi_tenant_route_allowed(
            &Method::GET,
            "/api/address-books/system/contacts",
            other()
        ));
    }

    /// M4: comments live under `/api/files/{id}/…` (open with the files
    /// surface), the bell carries their mentions, and the switch's status
    /// is a member's GET. Only that GET under `/api/comments`: the switch
    /// itself is set under `/api/admin/tenant`.
    #[test]
    fn comments_and_the_bell_are_open_to_every_tenant() {
        for (m, p) in [
            (Method::GET, "/api/files/abc/comments"),
            (Method::POST, "/api/files/abc/comments"),
            (Method::POST, "/api/files/abc/suggestions/def/accept"),
            (Method::GET, "/api/comments/status"),
            (Method::GET, "/api/notifications"),
            (Method::POST, "/api/notifications/read-all"),
            (Method::DELETE, "/api/notifications/abc"),
            (Method::PUT, "/api/admin/tenant/comments"),
        ] {
            assert!(multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
        }
        for (m, p) in [
            (Method::POST, "/api/comments/status"),
            (Method::GET, "/api/comments/added-later"),
        ] {
            assert!(!multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
        }
    }

    /// M4: organizational units, delegated administration and group
    /// management work on every tenant's hostname. Their tables are
    /// tenant-scoped under row-level security with composite foreign
    /// keys, pinned in `tests/multitenant/82_org_units.hurl`. Group
    /// management was refused in this mode before (only the share
    /// picker's search was open).
    #[test]
    fn organization_and_group_management_are_open_to_every_tenant() {
        for (m, p) in [
            (Method::GET, "/api/org-units"),
            (Method::GET, "/api/org-units/access"),
            (Method::POST, "/api/org-units"),
            (Method::PATCH, "/api/org-units/abc"),
            (Method::PUT, "/api/org-units/abc/parent"),
            (Method::POST, "/api/org-units/abc/admins"),
            (Method::DELETE, "/api/org-units/abc/admins/def"),
            (Method::GET, "/api/org-units/users"),
            (Method::PUT, "/api/org-units/users/abc/active"),
            (Method::GET, "/api/groups"),
            (Method::GET, "/api/groups/search"),
            (Method::POST, "/api/groups"),
            (Method::PUT, "/api/groups/abc/org-unit"),
            (Method::POST, "/api/groups/abc/members"),
            (Method::DELETE, "/api/groups/abc/members/user/def"),
        ] {
            assert!(multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
            assert!(
                multi_tenant_route_allowed(&m, p, DEFAULT_TENANT_ID),
                "{m} {p}"
            );
        }
        // A prefix is whole path segments.
        for p in ["/api/org-unitsx", "/api/groupsx/search"] {
            assert!(!multi_tenant_route_allowed(&Method::GET, p, other()), "{p}");
        }
    }

    /// Each of these holds a process-wide index, cache or credential that
    /// is not tenant-aware; reaching one from another tenant's hostname is
    /// the cross-tenant exposure the gate exists to prevent.
    #[test]
    fn disabled_surfaces_are_refused_for_every_tenant() {
        for (m, p) in [
            (Method::from_bytes(b"PROPFIND").unwrap(), "/caldav/u/"),
            (Method::from_bytes(b"PROPFIND").unwrap(), "/carddav/u/"),
            (
                Method::from_bytes(b"PROPFIND").unwrap(),
                "/remote.php/dav/calendars/u/",
            ),
            (
                Method::from_bytes(b"PROPFIND").unwrap(),
                "/remote.php/dav/principals/users/u/",
            ),
            (Method::GET, "/remote.php"),
            (Method::GET, "/remote.php/something-added-later"),
            (Method::GET, "/ocs/v2.php/apps/added_later"),
            (Method::GET, "/index.php"),
            (Method::GET, "/index.php/apps/files"),
            (Method::GET, "/public.php/webdav"),
            // A prefix is whole path segments.
            (Method::PUT, "/webdavious/x"),
            (Method::GET, "/remote.php/dav/filesystem/u"),
            // Office editing: the listed leaves with their verbs.
            (Method::GET, "/wopi"),
            (Method::GET, "/wopi/files"),
            (Method::DELETE, "/wopi/files/1"),
            (Method::PUT, "/wopi/files/1/contents"),
            (Method::POST, "/wopi/edit/1"),
            (Method::GET, "/wopi/added-later"),
            (Method::GET, "/api/wopi"),
            (Method::POST, "/api/wopi/editor-url"),
            (Method::GET, "/api/wopi/added-later"),
            (Method::PUT, "/api/office-editing"),
            // Search is GET only, and nothing else lives under it here.
            (Method::POST, "/api/search"),
            (Method::DELETE, "/api/search/cache"),
            (Method::GET, "/api/search/added-later"),
            (Method::GET, "/api/dedup/check/abc"),
            (Method::GET, "/api/files/by-hash/abc"),
            (Method::GET, "/api/batch/download"),
            // Under the public-link door only the three operations are
            // open; nothing else, and never with another verb.
            (Method::GET, "/api/s"),
            (Method::POST, "/api/s/token"),
            (Method::DELETE, "/api/s/token"),
            (Method::GET, "/api/s/token/verify"),
            (Method::GET, "/api/s/token/upload"),
            (Method::PUT, "/api/s/token/upload"),
            (Method::GET, "/api/s/token/zip"),
            (Method::POST, "/api/s/token/upload/extra"),
            (Method::POST, "/s/token"),
            (Method::GET, "/api/rt/ws"),
            (Method::POST, "/api/rt/ticket"),
            (Method::POST, "/api/auth/register"),
            (Method::POST, "/api/auth/magic-link"),
            (Method::POST, "/api/auth/device/authorize"),
            (Method::POST, "/api/address-books/system/contacts"),
            (Method::GET, "/api/address-books"),
            (Method::GET, "/api/calendars"),
            (Method::GET, "/api/something-added-later"),
            (Method::GET, "/.well-known/caldav"),
            (Method::POST, "/"),
            // Open Cloud Mesh: only the listed leaves with their verb.
            (Method::GET, "/ocm"),
            (Method::GET, "/ocm/shares"),
            (Method::POST, "/ocm/shares/extra"),
            (Method::POST, "/ocm/added-later"),
            (Method::POST, "/.well-known/ocm"),
            (Method::POST, "/ocm-provider"),
            (Method::GET, "/ocm-provider/added-later"),
            (Method::GET, "/ocm/davious"),
            // The AI connector: only the listed leaves with their verbs.
            (Method::POST, "/mcp/added-later"),
            (Method::GET, "/mcp/added-later"),
            (Method::GET, "/oauth"),
            (Method::GET, "/oauth/token"),
            (Method::POST, "/oauth/authorize"),
            (Method::POST, "/oauth/added-later"),
            (Method::POST, "/.well-known/oauth-authorization-server"),
            (Method::GET, "/.well-known/oauth-authorization-server/added"),
            (Method::GET, "/.well-known/openid-configuration"),
        ] {
            assert!(!multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
            assert!(
                !multi_tenant_route_allowed(&m, p, DEFAULT_TENANT_ID),
                "{m} {p}"
            );
        }
    }

    /// M4: a partner organization's server reaches every tenant on that
    /// tenant's own hostname: discovery, the three control calls and the
    /// file door. Members reach their contacts and received shares.
    #[test]
    fn partner_doors_are_open_to_every_tenant() {
        let verb = |v: &str| Method::from_bytes(v.as_bytes()).unwrap();
        for (m, p) in [
            ("GET", "/.well-known/ocm"),
            ("GET", "/ocm-provider"),
            ("GET", "/ocm-provider/"),
            ("POST", "/ocm/shares"),
            ("POST", "/ocm/notifications"),
            ("POST", "/ocm/invite-accepted"),
            ("PROPFIND", "/ocm/dav/0190b6a4-0000-7000-8000-000000000001"),
            ("PUT", "/ocm/dav/0190b6a4-0000-7000-8000-000000000001/a.txt"),
            ("GET", "/api/partners"),
            ("POST", "/api/partners/invites"),
            ("GET", "/api/partner-shares"),
            ("PUT", "/api/partner-shares/abc/content"),
            ("POST", "/api/admin/tenant/partners"),
        ] {
            assert!(multi_tenant_route_allowed(&verb(m), p, other()), "{m} {p}");
        }
    }

    /// M4: an AI app reaches every tenant on that tenant's own hostname,
    /// and a member manages their own connections there. The two halves
    /// belong together: a consent page whose calls are refused leaves the
    /// app waiting for ever.
    #[test]
    fn the_ai_connector_is_open_to_every_tenant() {
        for (m, p) in [
            (Method::POST, "/mcp"),
            (Method::GET, "/mcp"),
            (Method::OPTIONS, "/mcp"),
            (Method::GET, "/.well-known/oauth-protected-resource"),
            (Method::GET, "/.well-known/oauth-protected-resource/mcp"),
            (Method::OPTIONS, "/.well-known/oauth-protected-resource/mcp"),
            (Method::GET, "/.well-known/oauth-authorization-server"),
            (Method::GET, "/oauth/authorize"),
            (Method::POST, "/oauth/register"),
            (Method::POST, "/oauth/token"),
            (Method::OPTIONS, "/oauth/token"),
            (Method::POST, "/oauth/revoke"),
            (Method::GET, "/connect-app"),
            (Method::GET, "/api/ai-connector"),
            (Method::GET, "/api/ai-connector/connections"),
            (Method::DELETE, "/api/ai-connector/connections/1"),
            (Method::POST, "/api/ai-connector/keys"),
            (Method::GET, "/api/ai-connector/requests/abc"),
            (Method::POST, "/api/ai-connector/requests/abc/approve"),
            (Method::POST, "/api/ai-connector/requests/abc/deny"),
            (Method::PUT, "/api/admin/tenant/ai-connector"),
            (Method::GET, "/api/ai-assistant"),
            (Method::POST, "/api/ai-assistant/ask"),
            (Method::PUT, "/api/admin/tenant/ai-assistant"),
            (Method::POST, "/api/admin/tenant/ai-assistant/test"),
        ] {
            assert!(multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
        }
    }

    /// M4: Office editing works for every tenant. Refused until the locks
    /// moved from this process's memory into a tenant-scoped table and the
    /// access tokens named their tenant, pinned in
    /// `tests/multitenant/85_office_editing.hurl`.
    #[test]
    fn office_editing_is_open_to_every_tenant() {
        for (m, p) in [
            (Method::GET, "/wopi/files/1"),
            (Method::POST, "/wopi/files/1"),
            (Method::GET, "/wopi/files/1/contents"),
            (Method::POST, "/wopi/files/1/contents"),
            (Method::GET, "/wopi/edit/1"),
            (Method::GET, "/wopi/supported-extensions"),
            (Method::GET, "/api/wopi/editor-url"),
            (Method::GET, "/api/office-editing"),
            (Method::GET, "/office/1"),
            (Method::PUT, "/api/admin/tenant/office-editing"),
        ] {
            assert!(multi_tenant_route_allowed(&m, p, other()), "{m} {p}");
        }
    }

    /// An editor called back at one address for all tenants: the token
    /// says whose request it is. The path is part of the door, or a token
    /// would open the rest of the server on a hostname nobody registered.
    #[test]
    fn a_shared_office_callback_takes_the_tenant_from_the_token() {
        let secret = "test_secret_at_least_32_bytes_long!!";
        let tokens = Arc::new(WopiTokenService::new(secret.into(), 3600));
        let mut config = WopiConfig::default();
        assert!(OfficeCallbacks::new(&config, tokens.clone()).is_none());
        config.base_url = Some("http://OxiCloud:8086".into());
        let office = OfficeCallbacks::new(&config, tokens.clone()).unwrap();

        let request = |uri: String| Request::builder().uri(uri).body(Body::empty()).unwrap();
        let of = |claims: serde_json::Value, key: &str| {
            let token = jsonwebtoken::encode(
                &jsonwebtoken::Header::default(),
                &claims,
                &jsonwebtoken::EncodingKey::from_secret(key.as_bytes()),
            )
            .unwrap();
            request(format!("/wopi/files/f?access_token={token}"))
        };
        let claims = |tid: Option<String>| {
            serde_json::json!({
                "sub": "u", "file_id": "f", "can_write": true, "scope": "wopi",
                "username": "n", "exp": 4_102_444_800_i64, "iat": 1, "tid": tid,
                "editor": "collabora", "host": "b.example.test:8443",
            })
        };

        let theirs = claims(Some(other().to_string()));
        assert_eq!(
            office.tenant_of(&of(theirs.clone(), secret)),
            Some((other(), Some("b.example.test:8443".into())))
        );
        // No organization named is the default one, as for every token.
        assert_eq!(
            office.tenant_of(&of(claims(None), secret)).map(|t| t.0),
            Some(DEFAULT_TENANT_ID)
        );
        assert_eq!(office.tenant_of(&of(theirs, "somebody else's key")), None);
        assert_eq!(office.tenant_of(&request("/wopi/files/f".into())), None);

        assert!(office.is_called(&request("/wopi/files/f".into()), "oxicloud"));
        for (path, host) in [
            ("/wopi/files/f", "b.example.test"),
            ("/wopi/edit/f", "oxicloud"),
            ("/api/files", "oxicloud"),
        ] {
            assert!(
                !office.is_called(&request(path.into()), host),
                "{host}{path}"
            );
        }
    }

    /// M2 phase E: file sync clients work on every tenant's hostname. M1
    /// refused all of these (they were in the list above); what replaced
    /// the refusal is that app passwords, pairings, locks and chunk
    /// sessions each carry their tenant, pinned in
    /// `tests/multitenant/70_*.hurl`.
    #[test]
    fn file_sync_doors_are_open_to_every_tenant() {
        let verb = |v: &str| Method::from_bytes(v.as_bytes()).unwrap();
        for (m, p) in [
            ("PROPFIND", "/webdav"),
            ("PUT", "/webdav/a/b.txt"),
            ("LOCK", "/webdav/a/b.txt"),
            ("PROPFIND", "/remote.php/dav"),
            ("PROPFIND", "/remote.php/dav/files/u/"),
            ("MOVE", "/remote.php/dav/uploads/u/1/.file"),
            ("DELETE", "/remote.php/dav/trashbin/u/trash"),
            ("COPY", "/remote.php/dav/versions/u/versions/1/2"),
            ("GET", "/remote.php/dav/avatars/u/128.png"),
            ("GET", "/remote.php/webdav/a"),
            ("GET", "/status.php"),
            ("GET", "/ocs/v1.php/cloud/capabilities"),
            ("GET", "/ocs/v2.php/cloud/user"),
            ("DELETE", "/ocs/v2.php/core/apppassword"),
            ("GET", "/ocs/v2.php/apps/files_sharing/api/v1/sharees"),
            ("GET", "/index.php/204"),
            ("POST", "/index.php/login/v2"),
            ("POST", "/index.php/login/v2/poll"),
            ("POST", "/login/v2/poll"),
            ("GET", "/login/v2/flow/token"),
            ("GET", "/index.php/core/preview"),
            ("POST", "/api/auth/app-passwords"),
            ("POST", "/api/auth/pending-flow/token/grant"),
        ] {
            for t in [other(), DEFAULT_TENANT_ID] {
                assert!(multi_tenant_route_allowed(&verb(m), p, t), "{m} {p}");
            }
        }
    }

    /// The WebDAV handlers ignore the destination's host, so a move from
    /// tenant A to tenant B's hostname was carried out inside A and
    /// reported as done. Nothing crossed over, but the client believed it
    /// had.
    #[test]
    fn a_destination_on_another_host_is_not_this_server() {
        let elsewhere = |method: &str, destination: Option<&str>| {
            let mut req = Request::builder().method(method).uri("/webdav/x");
            if let Some(d) = destination {
                req = req.header("Destination", d);
            }
            destination_is_elsewhere(&req.body(Body::empty()).unwrap(), "a.example.test")
        };
        for d in [
            "/webdav/y",
            "webdav/y",
            "/webdav/a://b/c",
            "http://a.example.test/webdav/y",
            "https://A.Example.TEST:8443/webdav/y",
            "//a.example.test/webdav/y",
            "http://user@a.example.test/webdav/y",
        ] {
            assert!(!elsewhere("MOVE", Some(d)), "{d}");
        }
        for d in [
            "http://b.example.test/webdav/y",
            "https://b.example.test:8443/webdav/y",
            "//b.example.test/webdav/y",
            "http://a.example.test@b.example.test/webdav/y",
            "http://a.example.test.evil.test/webdav/y",
            "http:///webdav/y",
        ] {
            assert!(elsewhere("MOVE", Some(d)), "{d}");
            assert!(elsewhere("COPY", Some(d)), "{d}");
            // The header means nothing on any other method.
            assert!(!elsewhere("PUT", Some(d)), "{d}");
        }
        assert!(!elsewhere("MOVE", None));
    }

    /// M2 phase C: public links and drops are served for every tenant.
    /// M1 refused the whole surface (`GET /api/s/token` was in the list
    /// above); what replaced that refusal is the tenant binding of the
    /// token and of the visitor credentials, pinned in
    /// `tests/multitenant/50_links_and_drops.hurl`.
    #[test]
    fn the_public_link_door_is_open_to_every_tenant() {
        for t in [other(), DEFAULT_TENANT_ID] {
            assert!(multi_tenant_route_allowed(&Method::GET, "/api/s/token", t));
            assert!(multi_tenant_route_allowed(
                &Method::POST,
                "/api/s/token/verify",
                t
            ));
            assert!(multi_tenant_route_allowed(
                &Method::POST,
                "/api/s/token/upload",
                t
            ));
            assert!(multi_tenant_route_allowed(&Method::POST, "/api/shares", t));
            assert!(multi_tenant_route_allowed(
                &Method::DELETE,
                "/api/shares/1",
                t
            ));
            // The SPA's landing page for a link.
            assert!(multi_tenant_route_allowed(&Method::GET, "/s/token", t));
            // A tenant's administrators see and clear their own
            // tenant's unfinished resumable uploads.
            assert!(multi_tenant_route_allowed(
                &Method::GET,
                "/api/admin/tenant/uploads",
                t
            ));
            assert!(multi_tenant_route_allowed(
                &Method::DELETE,
                "/api/admin/tenant/uploads/1",
                t
            ));
            // A tenant's administrators set their own link policy.
            assert!(multi_tenant_route_allowed(
                &Method::PUT,
                "/api/admin/tenant/link-policy",
                t
            ));
        }
    }

    #[test]
    fn instance_administration_is_the_default_tenants() {
        assert!(multi_tenant_route_allowed(
            &Method::GET,
            "/api/admin/settings/oidc",
            DEFAULT_TENANT_ID
        ));
        assert!(multi_tenant_route_allowed(
            &Method::POST,
            "/api/platform/tenants",
            DEFAULT_TENANT_ID
        ));
        assert!(!multi_tenant_route_allowed(
            &Method::GET,
            "/api/admin/settings/oidc",
            other()
        ));
        assert!(!multi_tenant_route_allowed(
            &Method::POST,
            "/api/platform/tenants",
            other()
        ));
        assert!(multi_tenant_route_allowed(
            &Method::POST,
            "/api/setup",
            DEFAULT_TENANT_ID
        ));
        assert!(!multi_tenant_route_allowed(
            &Method::POST,
            "/api/setup",
            other()
        ));
        assert!(!multi_tenant_route_allowed(
            &Method::GET,
            "/api/admin/jobs",
            other()
        ));
        assert!(multi_tenant_route_allowed(
            &Method::POST,
            "/api/admin/users",
            other()
        ));
        assert!(multi_tenant_route_allowed(
            &Method::DELETE,
            "/api/admin/sessions/1",
            other()
        ));
        // M2 phase B: a tenant admin reads their own tenant's storage,
        // and hands a departing user's files over (under /users).
        assert!(multi_tenant_route_allowed(
            &Method::GET,
            "/api/admin/tenant/storage",
            other()
        ));
        assert!(multi_tenant_route_allowed(
            &Method::POST,
            "/api/admin/users/1/handover",
            other()
        ));
        // The prefix is a path segment, not a string prefix.
        assert!(!multi_tenant_route_allowed(
            &Method::GET,
            "/api/admin/tenants",
            other()
        ));
    }

    #[test]
    fn the_spa_shell_is_served_read_only() {
        assert!(multi_tenant_route_allowed(&Method::GET, "/", other()));
        assert!(multi_tenant_route_allowed(
            &Method::GET,
            "/files/a/b",
            other()
        ));
        assert!(multi_tenant_route_allowed(
            &Method::GET,
            "/_app/immutable/x.js",
            other()
        ));
        assert!(!multi_tenant_route_allowed(
            &Method::PUT,
            "/files/a",
            other()
        ));
    }

    #[test]
    fn hostname_comes_from_host_header() {
        let req = Request::builder()
            .uri("/api/files")
            .header(header::HOST, "A.Example.TEST:8086")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            request_host(&req),
            Some((
                "a.example.test".to_string(),
                "a.example.test:8086".to_string()
            ))
        );
    }

    /// The authority goes into URLs sent back to clients, so it is the
    /// registered hostname plus a numeric port and nothing the client
    /// smuggled in beside it.
    #[test]
    fn the_authority_is_rebuilt_and_not_echoed() {
        for (host, want) in [
            ("a.example.test", "a.example.test"),
            ("A.Example.TEST.", "a.example.test"),
            ("user@a.example.test:8443", "a.example.test:8443"),
            ("[::1]:8086", "[::1]:8086"),
            ("[::1]", "[::1]"),
        ] {
            let req = Request::builder()
                .uri("/")
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(request_host(&req).unwrap().1, want, "{host}");
        }
    }
}
