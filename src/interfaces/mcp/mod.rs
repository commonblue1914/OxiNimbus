//! The AI connector's addresses: `/mcp`, which AI apps call, and the OAuth
//! addresses through which they have a person sign in.
//!
//! Mounted beside `/api` on the plain router: these are protocols, not
//! part of the REST contract, so they carry no policy declaration and are
//! not in the OpenAPI document. `/mcp` accepts nothing but the connector's
//! own keys and access tokens ([`door`]); no other door accepts those. The
//! member's and administrator's side of it is REST
//! (`handlers/ai_connector_handler.rs`).
//!
//! The routes exist whether or not the feature is on. While it is off,
//! here or for the organization the hostname names, they answer 404, but
//! for `/oauth/authorize`: a person's browser arrives there, and is sent
//! on to a page that says so.
//!
//! Design: `docs/architecture/ai-connector.md`.

mod door;
mod oauth;
mod protocol;
mod tools;

use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::Router;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::application::ports::ai_connector_ports::{AccountRefusal, LiveAccountPort};
use crate::application::services::ai_oauth_wire::Addresses;
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::application::services::network_rules_service::GateRefusal;
use crate::common::di::AppState;
use crate::common::tenant_context;
use crate::domain::entities::presented_token::PresentedToken;
use crate::domain::entities::user::CallerKind;
use crate::interfaces::middleware::rate_limit::{WindowLimiter, budget_key, too_many_requests};
use crate::interfaces::middleware::user::{LiveRole, resolve_live_role};

pub fn mcp_routes() -> Router<Arc<AppState>> {
    Router::new()
        // With a slash too: people paste the address with one, and some
        // apps put it there themselves.
        .route("/mcp", any(door::door))
        .route("/mcp/", any(door::door))
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource).options(oauth::preflight),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource).options(oauth::preflight),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server).options(oauth::preflight),
        )
        .route("/oauth/authorize", get(oauth::authorize))
        .route(
            "/oauth/register",
            post(oauth::register).options(oauth::preflight),
        )
        .route("/oauth/token", post(oauth::token).options(oauth::preflight))
        .route(
            "/oauth/revoke",
            post(oauth::revoke).options(oauth::preflight),
        )
}

/// The connector's addresses, as the current request reached this server.
pub fn addresses(state: &AppState) -> Addresses {
    Addresses::new(&tenant_context::base_url_here(
        &state.core.config.base_url(),
    ))
}

/// The live account behind a connection.
struct LiveAccounts<'a>(&'a AuthApplicationService);

#[async_trait]
impl LiveAccountPort for LiveAccounts<'_> {
    async fn check(&self, user_id: Uuid, since: DateTime<Utc>) -> Result<(), AccountRefusal> {
        // As a token issued when the connection was made: whatever ends
        // sessions of that age ends the connection.
        let presented = PresentedToken::from_claims(since.timestamp(), None);
        match resolve_live_role(self.0, user_id, "", presented).await {
            LiveRole::Active(CallerKind::Internal(_)) => {}
            LiveRole::Active(_) => return Err(AccountRefusal::External),
            LiveRole::Revoked => return Err(AccountRefusal::NotLive),
            LiveRole::Indeterminate { .. } => return Err(AccountRefusal::Unknown),
        }
        match self.0.get_user_flags(user_id).await {
            Ok(flags) if flags.force_password_change => Err(AccountRefusal::PasswordChangePending),
            Ok(_) => Ok(()),
            Err(_) => Err(AccountRefusal::Unknown),
        }
    }
}

// ── Answers both halves give ───────────────────────────────────────────

/// The body of a refusal: `error` for programs, `error_description` (the
/// name OAuth gives it) for people.
fn refusal(status: StatusCode, error: &str, description: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error, "error_description": description })),
    )
        .into_response()
}

fn not_here() -> Response {
    refusal(
        StatusCode::NOT_FOUND,
        "not_found",
        "There is no AI connector at this address.",
    )
}

fn unavailable() -> Response {
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "temporarily_unavailable",
        "The server cannot answer this right now. Try again in a moment.",
    )
}

fn network_refusal(refusal_: &GateRefusal) -> Response {
    match refusal_ {
        // Not `invalid_grant` or 401: the app would throw its tokens away,
        // and they are good from an allowed network.
        GateRefusal::Refused(_) => refusal(
            StatusCode::FORBIDDEN,
            "access_denied",
            "This organization does not allow AI apps from this network.",
        ),
        GateRefusal::Unavailable => unavailable(),
    }
}

/// Whether this address has asked for too much; `Some` is the answer then.
///
/// For what is asked without a credential: one budget per organization
/// and client address.
fn over_budget(
    state: &AppState,
    limiter: &WindowLimiter,
    client: Option<IpAddr>,
) -> Option<Response> {
    let tenant = tenant_context::current()
        .map(|t| t.to_string())
        .unwrap_or_default();
    limiter
        .check_and_increment(&format!("{tenant}|{}", budget_key(client)))
        .is_err()
        .then(|| {
            state
                .applications
                .ai_connector_service
                .note_bad_request("rate_limited");
            too_many_requests(limiter.retry_after())
        })
}

/// Let a page of another site read the answer.
///
/// Some AI apps are web pages (llama.cpp's own, the MCP Inspector).
/// Without credentials: these addresses never look at a cookie, so a page
/// can do nothing here that it could not do from its own server.
fn open_to_pages(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("WWW-Authenticate, Retry-After, Mcp-Session-Id"),
    );
    response
}

/// The answer to a browser asking whether such a page may call at all.
fn preflight_answer() -> Response {
    const ALLOWED: [(HeaderName, &str); 3] = [
        (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS"),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "Authorization, Content-Type, Accept, MCP-Protocol-Version, Mcp-Method, Mcp-Name, \
             Mcp-Session-Id, Last-Event-ID",
        ),
        (header::ACCESS_CONTROL_MAX_AGE, "86400"),
    ];
    open_to_pages((StatusCode::NO_CONTENT, ALLOWED).into_response())
}
