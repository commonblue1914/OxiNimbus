//! `/mcp`: one address, one message per POST.
//!
//! In this order: is there a connector here, may a page of this origin
//! call, does the key or token open the door
//! (`AiConnectorService::admit`), has this connection called too often,
//! and only then what is asked. A cookie is never looked at, so a person's
//! session in the web app opens nothing here, and a page they visit cannot
//! use it.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::{self, Body};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use url::{Host, Url};

use super::protocol::{self, Call, Message, Reply};
use super::tools::{self, Outcome};
use super::{
    LiveAccounts, addresses, network_refusal, not_here, open_to_pages, preflight_answer, refusal,
    unavailable,
};
use crate::application::services::ai_connector_service::{DoorRefusal, TokenState};
use crate::application::services::ai_files_service::{AiDoor, AiReader};
use crate::application::services::ai_oauth_wire::Addresses;
use crate::common::di::AppState;
use crate::interfaces::middleware::rate_limit::{budget_key, too_many_requests};
use crate::interfaces::middleware::trusted_proxy;

/// A question. The files themselves only ever go the other way.
const BODY_LIMIT: usize = 64 * 1024;
/// Under which name failed calls are counted ([`knocks_too_often`]).
const BACKOFF_CLIENT: &str = "mcp";
/// Reading a large document may take a while; ChatGPT waits a minute.
const TOOL_TIMEOUT: Duration = Duration::from_secs(55);

/// Whether a page of this origin may call.
///
/// The specification asks for the check against DNS rebinding: a page of
/// somebody's site whose name is suddenly made to point at this server.
/// Such a page came over plain HTTP under a host name, or hides that it
/// did (`null`). A page over HTTPS cannot be rebound (the certificate
/// would not fit), nor can one at a bare address, on the same computer, or
/// inside a program.
///
/// It is a second lock: without the connector's own token, which a browser
/// never sends by itself, a call gets nowhere anyway.
fn may_call_from(origin: &str, here: &Addresses) -> bool {
    let Ok(origin) = Url::parse(origin) else {
        return false;
    };
    if origin.scheme() != "http" {
        return true;
    }
    match origin.host() {
        Some(Host::Domain(name)) => {
            name == "localhost"
                || name.ends_with(".localhost")
                || Url::parse(here.issuer()).is_ok_and(|own| own.origin() == origin.origin())
        }
        Some(_) => true,
        None => false,
    }
}

/// The key or token of a call. In the header or not at all: an address
/// ends up in logs.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .trim()
        .split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

fn say(reply: Reply) -> Response {
    (
        reply.status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(reply.body),
    )
        .into_response()
}

/// Every method of `/mcp`.
pub async fn door(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    match state.applications.ai_connector_service.is_on().await {
        Ok(true) => {}
        Ok(false) => return open_to_pages(not_here()),
        Err(e) => {
            tracing::error!("AI connector settings not read: {e}");
            return open_to_pages(unavailable());
        }
    }
    match *req.method() {
        Method::POST => open_to_pages(answer(&state, req).await),
        Method::OPTIONS => preflight_answer(),
        // No stream to listen to and no session to end; and somebody who
        // opens the address in a browser should learn what it is.
        _ => {
            let mut response = refusal(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "This is the address for AI apps. Add it to your AI app as an MCP server.",
            );
            response.headers_mut().insert(
                header::ALLOW,
                header::HeaderValue::from_static("POST, OPTIONS"),
            );
            open_to_pages(response)
        }
    }
}

async fn answer(state: &AppState, req: Request<Body>) -> Response {
    let here = addresses(state);
    let connector = &state.applications.ai_connector_service;
    if let Some(origin) = req.headers().get(header::ORIGIN)
        && !origin.to_str().is_ok_and(|o| may_call_from(o, &here))
    {
        connector.note_refused_call("origin_not_allowed");
        return refusal(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Pages of this site cannot use the AI connector. Serve them over HTTPS.",
        );
    }

    let Some(auth) = state.auth_service.as_ref() else {
        return unavailable();
    };
    let client = trusted_proxy::client_addr_of(&req);
    let accounts = LiveAccounts(auth.auth_application_service.as_ref());
    let token = bearer(req.headers());
    let admitted = match connector.admit(token, client, &accounts).await {
        Ok(Ok(admitted)) => admitted,
        Ok(Err(refused)) => {
            if refused == DoorRefusal::SignIn(TokenState::Unknown)
                && let Some(wait) = knocks_too_often(state, client, token).await
            {
                return too_many_requests(wait);
            }
            return shut(&refused, &here);
        }
        Err(e) => {
            tracing::error!("AI connection not checked: {e}");
            return unavailable();
        }
    };
    state
        .core
        .auth_failure_backoff
        .note_success(&budget_key(client), Some(BACKOFF_CLIENT))
        .await;
    let connection = &admitted.connection;
    tracing::Span::current().record("user_id", tracing::field::display(connection.user_id));
    if state
        .ai_call_rate_limiter
        .check_and_increment(&connection.id.to_string())
        .is_err()
    {
        connector.note_rate_limited(connection);
        return too_many_requests(state.ai_call_rate_limiter.retry_after());
    }

    let (parts, body) = req.into_parts();
    let Ok(body) = body::to_bytes(body, BODY_LIMIT).await else {
        return refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "The message is too large.",
        );
    };
    let request = match protocol::read(&parts.headers, &body) {
        Ok(Message::Request(request)) => request,
        Ok(Message::Notification) => return StatusCode::ACCEPTED.into_response(),
        Err(reply) => return say(reply),
    };
    say(match &request.call {
        Call::Discover => request.discovered(tools::INSTRUCTIONS),
        Call::Initialize(version) => request.initialized(version, tools::INSTRUCTIONS),
        Call::Ping => request.pong(),
        Call::ListTools => request.tools(&tools::TOOLS),
        Call::Tool { name, arguments } => {
            let reader = AiReader {
                user_id: connection.user_id,
                door: AiDoor::App {
                    connection_id: connection.id,
                },
                protected_files: admitted.choice.protected_files,
            };
            let run = tools::run(state, &reader, &here, name, arguments);
            match tokio::time::timeout(TOOL_TIMEOUT, run).await {
                Ok(Outcome::Found(answer)) => request.found(&answer),
                Ok(Outcome::Failed(why)) => request.failed(&why),
                Ok(Outcome::UnknownTool) => request.unknown_tool(),
                Err(_) => {
                    tracing::warn!(tool = %name, "AI connector tool timed out");
                    request.failed("This took too long. Try again, or try a smaller file.")
                }
            }
        }
    })
}

/// Whether a caller whose token is unknown has been at it for a while, and
/// how long it is to wait then.
///
/// Asked only after the token was looked up, so that whoever has a good
/// one is never made to wait (`ocm_dav_handler.rs` has the reasons). An
/// app that was disconnected and keeps calling stops at a 429; at a 401 it
/// would try to sign in again and again.
///
/// Counted twice. Per token, because Claude and ChatGPT call from a few
/// addresses for everybody: there a colleague's working connection exempts
/// the network, and the dead token would never be told to stop. Per
/// network, for a caller that tries another token each time.
async fn knocks_too_often(
    state: &AppState,
    client: Option<IpAddr>,
    token: Option<&str>,
) -> Option<u64> {
    let backoff = &state.core.auth_failure_backoff;
    let network = budget_key(client);
    if let Some(token) = token
        && let Some(wait) = backoff
            .check(&network, Some(&token_backoff_client(token)))
            .await
    {
        return Some(wait);
    }
    backoff.check(&network, Some(BACKOFF_CLIENT)).await
}

/// The name one token is counted under: no success is ever noted for it,
/// so nobody else's working connection exempts it.
fn token_backoff_client(token: &str) -> String {
    let hash = blake3::hash(token.as_bytes());
    format!("{BACKOFF_CLIENT}:{}", &hash.to_hex()[..16])
}

/// The door stays shut.
fn shut(refused: &DoorRefusal, here: &Addresses) -> Response {
    match refused {
        DoorRefusal::Off => not_here(),
        DoorRefusal::Network(gate) => network_refusal(gate),
        DoorRefusal::SignIn(token) => {
            let presented = *token != TokenState::Missing;
            let mut response = refusal(
                StatusCode::UNAUTHORIZED,
                if presented {
                    "invalid_token"
                } else {
                    "sign_in_required"
                },
                "Sign in to OxiNimbus from your AI app, or use a connection key.",
            );
            if let Ok(challenge) = here.challenge(presented).parse() {
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, challenge);
            }
            response
        }
        DoorRefusal::Forbidden(why) => {
            refusal(StatusCode::FORBIDDEN, "access_denied", why.message())
        }
        DoorRefusal::Unavailable => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::services::ai_connector_service::Forbidden;
    use crate::application::services::network_rules_service::GateRefusal;

    #[test]
    fn only_a_page_that_can_be_rebound_is_turned_away() {
        let here = Addresses::new("http://cloud.lan:8086/base");
        for origin in [
            "https://claude.ai",
            "https://anything.example",
            "http://localhost:3000",
            "http://tauri.localhost",
            "http://127.0.0.1:8080",
            "http://[::1]:6274",
            "http://192.168.1.5:8080",
            "http://cloud.lan:8086",
            "vscode-webview://abc",
            "tauri://localhost",
        ] {
            assert!(may_call_from(origin, &here), "{origin}");
        }
        for origin in [
            "http://evil.example",
            "http://cloud.lan",
            "http://cloud.lan.evil.example:8086",
            "http://localhost.evil.example",
            "null",
            "",
        ] {
            assert!(!may_call_from(origin, &here), "{origin}");
        }
    }

    #[test]
    fn a_token_comes_in_the_header_only() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer(&headers).map(str::to_string)
        };
        assert_eq!(with("Bearer oxiai_x").as_deref(), Some("oxiai_x"));
        assert_eq!(with("bearer  oxiai_x ").as_deref(), Some("oxiai_x"));
        for other in ["Bearer", "Bearer ", "Basic eA==", "oxiai_x"] {
            assert_eq!(with(other), None, "{other}");
        }
        let mut cookie = HeaderMap::new();
        cookie.insert(header::COOKIE, "oxicloud_access=x".parse().unwrap());
        assert_eq!(bearer(&cookie), None);
    }

    // Claude and ChatGPT call from a few addresses for everybody, so the
    // network's count is switched off by any colleague's working
    // connection. A dead token is counted under a name of its own, which
    // never holds the token itself.
    #[test]
    fn a_dead_token_is_counted_by_itself() {
        let one = token_backoff_client("oxiai_one");
        assert_eq!(one, token_backoff_client("oxiai_one"));
        assert_ne!(one, token_backoff_client("oxiai_two"));
        assert_ne!(one, BACKOFF_CLIENT);
        assert!(one.starts_with("mcp:") && !one.contains("oxiai"));
    }

    #[test]
    fn only_a_refusal_that_signing_in_can_cure_asks_for_it() {
        let here = Addresses::new("https://cloud.example");
        let of = |refused: DoorRefusal| {
            let response = shut(&refused, &here);
            let challenge = response
                .headers()
                .get(header::WWW_AUTHENTICATE)
                .map(|v| v.to_str().unwrap().to_string());
            (response.status().as_u16(), challenge)
        };
        let (status, challenge) = of(DoorRefusal::SignIn(TokenState::Missing));
        assert_eq!(status, 401);
        assert!(challenge.unwrap().contains(
            "resource_metadata=\"https://cloud.example/.well-known/oauth-protected-resource/mcp\""
        ));
        for bad in [TokenState::Unknown, TokenState::Ended] {
            let (_, challenge) = of(DoorRefusal::SignIn(bad));
            assert!(challenge.unwrap().contains("error=\"invalid_token\""));
        }
        assert_eq!(of(DoorRefusal::Off), (404, None));
        assert_eq!(of(DoorRefusal::Forbidden(Forbidden::KeysOff)), (403, None));
        assert_eq!(
            of(DoorRefusal::Network(GateRefusal::Unavailable)),
            (503, None)
        );
        assert_eq!(of(DoorRefusal::Unavailable), (503, None));
    }
}
