//! The request gates for organizations' network rules (M3 phase E).
//!
//! An organization can limit the doors its people use — `sign_in`, `web`,
//! `sync`, `admin`, `guests` — to address ranges it lists. Two gates ask
//! `NetworkRulesService::admit`, because two kinds of door are known at
//! two different moments:
//!
//! 1. **By path, before any credential is read** ([`network_rules_layer`],
//!    installed in `main.rs` inside the tenant binding and the request
//!    span): the sign-in doors, the sync doors (WebDAV, Nextcloud, CalDAV,
//!    CardDAV) and the public-link visitor doors. A refused request never
//!    reaches a password check, so a guarded sign-in from outside learns
//!    nothing about the account.
//! 2. **By caller, once the policy gate knows who is calling**
//!    ([`check_caller`], called from `policy::policy_gate_layer` for REST
//!    operations): a member's call is `web`, plus `admin` when the
//!    operation needs an administrator; an external user's or a visitor's
//!    is `guests`. The same `/api/files/{id}` is a member's web call and a
//!    link visitor's guest call, so this cannot be decided by path.
//!
//! Not gated, on purpose: the web app's static files (no data), WOPI's
//! protocol door (`/wopi/*` is called by the office server, not the
//! person; its token comes from the gated `/api/wopi/editor-url`),
//! `/api/auth/refresh` (it only renews a session, and every call made with
//! the result is gated), the OIDC back-channel logout (called by the
//! identity provider), health and metrics.
//!
//! Gated elsewhere: `/mcp` and `/oauth/token`, which an AI app calls. It
//! may run in its vendor's cloud, whose address says nothing about the
//! person, so whether these rules apply to it is the organization's choice
//! and the connector asks them itself (`AiConnectorService::admit`,
//! `issue_tokens`). `/oauth/authorize` is where the person's own browser
//! starts, so it is a sign-in door like the others.
//!
//! The client's address is `trusted_proxy::client_addr`, never the text
//! form: an address that cannot be read is refused on a guarded door.
//!
//! Design: `docs/architecture/network-rules.md`.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::application::dtos::user_dto::CurrentCaller;
use crate::application::ports::scope_ports::{MinRole, Policy};
use crate::application::services::network_rules_service::GateRefusal;
use crate::common::di::AppState;
use crate::domain::entities::network_rules::{DoorSet, NetworkDoor};
use crate::domain::entities::user::CallerKind;
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::trusted_proxy;

const SIGN_IN: DoorSet = DoorSet::of(NetworkDoor::SignIn);
const SYNC: DoorSet = DoorSet::of(NetworkDoor::Sync);
const GUESTS: DoorSet = DoorSet::of(NetworkDoor::Guests);

/// The doors a request uses that are known from its path alone.
///
/// Paths are as the application sees them: below `OXICLOUD_BASE_PATH`.
/// The method plays no part: a door is a door whatever is asked through
/// it.
pub fn path_doors(path: &str) -> DoorSet {
    let path = path.trim_end_matches('/');
    let under = |prefix: &str| {
        path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };

    // ── Sign-in: every door that hands out a session or an app password.
    if let Some(rest) = path.strip_prefix("/api/auth/") {
        let signs_in = matches!(
            rest,
            "login"
                | "register"
                | "oidc/authorize"
                | "oidc/callback"
                | "oidc/exchange"
                | "magic-link/send"
                | "device/authorize"
                | "device/token"
                | "opaque/params"
        ) || rest.starts_with("opaque/login/")
            // Describing a pending login flow (one segment after it); the
            // grant / deny / options calls are a signed-in member's.
            || rest
                .strip_prefix("pending-flow/")
                .is_some_and(|token| !token.is_empty() && !token.contains('/'));
        return if signs_in { SIGN_IN } else { DoorSet::EMPTY };
    }
    if path == "/api/setup" || under("/magic/v1") || path == "/oauth/authorize" {
        return SIGN_IN;
    }
    if under("/login/v2") || under("/index.php/login/v2") {
        return SIGN_IN;
    }
    // Nextcloud's "exchange my password for an app password".
    if path == "/ocs/v1.php/core/getapppassword" || path == "/ocs/v2.php/core/getapppassword" {
        return SIGN_IN.with(NetworkDoor::Sync);
    }

    // ── Guests: the public-link visitor's doors.
    if under("/api/s") || under("/public.php") {
        return GUESTS;
    }

    // ── Sync: file, calendar and contact clients.
    const SYNC_PREFIXES: &[&str] = &[
        "/webdav",
        "/remote.php",
        "/ocs",
        "/status.php",
        "/index.php",
        "/caldav",
        "/carddav",
        "/.well-known/caldav",
        "/.well-known/carddav",
    ];
    if SYNC_PREFIXES.iter().any(|p| under(p)) {
        return SYNC;
    }

    // Everything else is either decided by caller (REST, below) or not
    // gated at all (module doc).
    DoorSet::EMPTY
}

/// The doors a call by `kind` uses; `admin_operation` when the operation
/// needs an administrator.
pub fn kind_doors(kind: CallerKind, admin_operation: bool) -> DoorSet {
    match kind {
        CallerKind::Internal(_) => {
            let web = DoorSet::of(NetworkDoor::Web);
            if admin_operation {
                web.with(NetworkDoor::Admin)
            } else {
                web
            }
        }
        CallerKind::External | CallerKind::Visitor => GUESTS,
    }
}

/// The doors a REST call uses, by who is calling. `None`: no credential,
/// which is either a sign-in door (gated by path) or a public operation.
pub fn caller_doors(policy: &Policy, caller: Option<&CurrentCaller>) -> DoorSet {
    match caller {
        Some(caller) => kind_doors(
            caller.kind,
            matches!(policy.role, Some(MinRole::Admin | MinRole::Owner)),
        ),
        None => DoorSet::EMPTY,
    }
}

fn refusal_response(path: &str, refusal: GateRefusal) -> Response {
    let api = path == "/api" || path.starts_with("/api/");
    match refusal {
        GateRefusal::Refused(_) => {
            const MSG: &str =
                "Access from this network address is not allowed by this organization";
            if api {
                AppError::new(StatusCode::FORBIDDEN, MSG, "NetworkNotAllowed").into_response()
            } else {
                (
                    StatusCode::FORBIDDEN,
                    [(header::CACHE_CONTROL, "no-store")],
                    MSG,
                )
                    .into_response()
            }
        }
        GateRefusal::Unavailable => {
            const MSG: &str = "Network rules could not be checked; try again shortly";
            let mut response = if api {
                AppError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    MSG,
                    "NetworkRulesUnavailable",
                )
                .into_response()
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, MSG).into_response()
            };
            let headers = response.headers_mut();
            headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("30"));
            headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response
        }
    }
}

/// Gate 1: the doors known from the path.
pub async fn network_rules_layer(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let doors = path_doors(req.uri().path());
    if !doors.is_empty() {
        let client = trusted_proxy::client_addr_of(&req);
        if let Err(refusal) = state
            .applications
            .network_rules_service
            .admit(doors, client, None)
            .await
        {
            return refusal_response(req.uri().path(), refusal);
        }
    }
    next.run(req).await
}

/// Gate 2: the doors known once the caller is. `client` is
/// [`trusted_proxy::client_addr_of`] the request, read before the call so
/// the request itself is not held across the await. `Err` carries the
/// refusal to answer with.
pub async fn check_caller(
    state: &AppState,
    client: Option<std::net::IpAddr>,
    policy: &Policy,
    caller: Option<&CurrentCaller>,
) -> Result<(), Response> {
    let doors = caller_doors(policy, caller);
    if doors.is_empty() {
        return Ok(());
    }
    state
        .applications
        .network_rules_service
        .admit(doors, client, caller.map(|c| c.id))
        .await
        .map_err(|refusal| refusal_response("/api", refusal))
}

/// Gate for the live-updates socket (`GET /api/rt/ws`), which
/// authenticates itself outside the policy gate. The caller's kind is
/// read live; when it cannot be (a revoked or unreadable account, refused
/// later by the session itself), the call is checked as a member's.
pub async fn check_socket_upgrade(
    state: &AppState,
    client: Option<std::net::IpAddr>,
    caller_id: uuid::Uuid,
    presented: crate::domain::entities::presented_token::PresentedToken,
) -> Result<(), Response> {
    let kind = match state.auth_service.as_ref() {
        Some(auth) => match super::user::resolve_live_role(
            auth.auth_application_service.as_ref(),
            caller_id,
            "user",
            presented,
        )
        .await
        {
            super::user::LiveRole::Active(kind) => kind,
            _ => CallerKind::Internal(crate::domain::entities::user::UserRole::User),
        },
        None => CallerKind::Internal(crate::domain::entities::user::UserRole::User),
    };
    state
        .applications
        .network_rules_service
        .admit(kind_doors(kind, false), client, Some(caller_id))
        .await
        .map_err(|refusal| refusal_response("/api", refusal))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doors(path: &str) -> DoorSet {
        path_doors(path)
    }

    #[test]
    fn sign_in_doors_are_the_ones_that_hand_out_credentials() {
        for path in [
            "/api/auth/login",
            "/api/auth/register",
            "/api/auth/oidc/authorize",
            "/api/auth/oidc/callback",
            "/api/auth/oidc/exchange",
            "/api/auth/magic-link/send",
            "/api/auth/device/authorize",
            "/api/auth/device/token",
            "/api/auth/opaque/login/ke1",
            "/api/auth/opaque/params",
            "/api/auth/pending-flow/abc",
            "/api/setup",
            "/magic/v1/tok",
            "/login/v2",
            "/login/v2/poll",
            "/index.php/login/v2/flow/tok",
            "/oauth/authorize",
        ] {
            assert_eq!(doors(path), SIGN_IN, "{path}");
        }
        assert_eq!(
            doors("/ocs/v2.php/core/getapppassword"),
            SIGN_IN.with(NetworkDoor::Sync)
        );
    }

    #[test]
    fn a_signed_in_members_auth_calls_are_not_sign_in() {
        // `me`, `logout`, sessions and approving a pending flow are web
        // calls, decided by caller; refresh is not gated (module doc).
        for path in [
            "/api/auth/me",
            "/api/auth/logout",
            "/api/auth/sessions",
            "/api/auth/refresh",
            "/api/auth/pending-flow/abc/grant",
            "/api/auth/oidc/backchannel-logout",
        ] {
            assert_eq!(doors(path), DoorSet::EMPTY, "{path}");
        }
    }

    #[test]
    fn sync_doors_are_the_protocol_surfaces() {
        for path in [
            "/webdav",
            "/webdav/a/b.txt",
            "/remote.php/dav/files/u/x",
            "/remote.php/webdav",
            "/ocs/v2.php/cloud/user",
            "/status.php",
            "/index.php/204",
            "/caldav/u/cal",
            "/carddav",
            "/.well-known/caldav",
        ] {
            assert_eq!(doors(path), SYNC, "{path}");
        }
    }

    #[test]
    fn link_visitor_doors_are_guests() {
        assert_eq!(doors("/api/s/tok"), GUESTS);
        assert_eq!(doors("/api/s/tok/unlock"), GUESTS);
        assert_eq!(doors("/public.php/webdav"), GUESTS);
    }

    #[test]
    fn members_use_web_and_admin_guests_use_guests() {
        use crate::domain::entities::user::UserRole;
        let web = DoorSet::of(NetworkDoor::Web);
        assert_eq!(kind_doors(CallerKind::Internal(UserRole::User), false), web);
        assert_eq!(
            kind_doors(CallerKind::Internal(UserRole::Admin), true),
            web.with(NetworkDoor::Admin)
        );
        assert_eq!(kind_doors(CallerKind::External, false), GUESTS);
        assert_eq!(kind_doors(CallerKind::External, true), GUESTS);
        assert_eq!(kind_doors(CallerKind::Visitor, false), GUESTS);
    }

    #[test]
    fn other_paths_are_decided_by_caller_or_not_gated() {
        for path in [
            "/api/files/123",
            "/api/admin/tenant/network",
            "/api/rt/ws",
            "/wopi/files/x",
            "/files/a",
            "/assets/app.js",
            "/",
            "/webdavx",
            "/api/sx",
        ] {
            assert_eq!(doors(path), DoorSet::EMPTY, "{path}");
        }
    }

    /// M4: what a partner organization's server calls is not a person's
    /// door. Its address is the partner's data centre, not anybody's
    /// office, so "sync only from our network" must not cut partners off;
    /// who may call is the partner list an administrator keeps. Named
    /// here so that adding `/ocm` to a prefix list is a decision.
    #[test]
    fn partner_server_doors_are_not_gated_by_address() {
        for path in [
            "/.well-known/ocm",
            "/ocm-provider",
            "/ocm/shares",
            "/ocm/notifications",
            "/ocm/invite-accepted",
            "/ocm/dav/0190b6a4-0000-7000-8000-000000000001/a.txt",
        ] {
            assert_eq!(doors(path), DoorSet::EMPTY, "{path}");
        }
    }
}
