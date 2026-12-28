//! The addresses through which an AI app has a person sign in: who signs
//! people in here (RFC 9728, RFC 8414), registration (RFC 7591), the
//! browser's way in, tokens, and giving them back (RFC 7009).
//!
//! What is said on the wire is `ai_oauth_wire`; what is allowed is
//! `AiConnectorService`. The browser goes on in the web app: sign in at
//! `/login`, then the question "may this app read your files?" at
//! `/connect-app` ([`CONSENT_PAGE`]).
//!
//! None of these addresses looks at a session. `/oauth/authorize` only
//! keeps the request and leaves a cookie, so that the person who says yes
//! is at the browser the request came with.

use std::sync::Arc;

use axum::Json;
use axum::body::{self, Body};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use chrono::Utc;
use serde_json::json;

use super::{
    LiveAccounts, addresses, network_refusal, not_here, open_to_pages, over_budget,
    preflight_answer, refusal, unavailable,
};
use crate::application::ports::ai_connector_ports::ACCESS_LIFETIME;
use crate::application::services::ai_connector_service::TokenRefusal;
use crate::application::services::ai_oauth_wire::{
    OAuthError, Registration, SCOPE, SignInProblem, SignInRefusal, SignInRequest, TokenRequest,
    revocation_token,
};
use crate::common::di::AppState;
use crate::interfaces::api::cookie_auth::{AI_FLOW_PATH, append_flow_cookie};
use crate::interfaces::middleware::rate_limit::budget_key;
use crate::interfaces::middleware::trusted_proxy;

/// The page of the web app that asks the person, or tells them why it
/// cannot (`?problem=`).
const CONSENT_PAGE: &str = "/connect-app";
const BODY_LIMIT: usize = 16 * 1024;

/// Whether apps can sign people in here; if not, what to answer.
async fn sign_in_offered(state: &AppState) -> Result<(), Response> {
    match state.applications.ai_connector_service.is_on().await {
        Ok(true) if addresses(state).can_sign_in() => Ok(()),
        Ok(_) => Err(not_here()),
        Err(e) => {
            tracing::error!("AI connector settings not read: {e}");
            Err(unavailable())
        }
    }
}

/// A document apps look for. Short-lived: the connector can be switched
/// off.
fn document(value: serde_json::Value) -> Response {
    (
        [(header::CACHE_CONTROL, "public, max-age=300")],
        Json(value),
    )
        .into_response()
}

fn oauth_error(state: &AppState, error: OAuthError) -> Response {
    state
        .applications
        .ai_connector_service
        .note_bad_request(error.code);
    refusal(StatusCode::BAD_REQUEST, error.code, error.description)
}

pub async fn preflight(State(state): State<Arc<AppState>>) -> Response {
    match sign_in_offered(&state).await {
        Ok(()) => preflight_answer(),
        Err(refused) => open_to_pages(refused),
    }
}

pub async fn protected_resource(State(state): State<Arc<AppState>>) -> Response {
    open_to_pages(match sign_in_offered(&state).await {
        Ok(()) => document(addresses(&state).protected_resource_document()),
        Err(refused) => refused,
    })
}

pub async fn authorization_server(State(state): State<Arc<AppState>>) -> Response {
    open_to_pages(match sign_in_offered(&state).await {
        Ok(()) => {
            let published = state
                .applications
                .ai_connector_service
                .reads_published_clients();
            document(addresses(&state).authorization_server_document(published))
        }
        Err(refused) => refused,
    })
}

/// What the three addresses an app itself calls have in common: whether
/// there is anything here, a budget, and a small body.
async fn app_call(state: &AppState, req: Request<Body>) -> Result<Bytes, Response> {
    sign_in_offered(state).await?;
    if let Some(wait) = over_budget(
        state,
        &state.ai_sign_in_rate_limiter,
        trusted_proxy::client_addr_of(&req),
    ) {
        return Err(wait);
    }
    body::to_bytes(req.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| {
            refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_request",
                "The message is too large.",
            )
        })
}

pub async fn register(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let answer = match app_call(&state, req).await {
        Ok(body) => match Registration::from_request(&body) {
            Ok(registration) => (
                StatusCode::CREATED,
                [(header::CACHE_CONTROL, "no-store")],
                Json(registration.answer(Utc::now().timestamp())),
            )
                .into_response(),
            Err(error) => oauth_error(&state, error),
        },
        Err(refused) => refused,
    };
    open_to_pages(answer)
}

pub async fn token(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let client = trusted_proxy::client_addr_of(&req);
    let answer = match app_call(&state, req).await {
        Ok(body) => match TokenRequest::parse(&body, &addresses(&state)) {
            Ok(request) => issue(&state, request, client).await,
            Err(error) => oauth_error(&state, error),
        },
        Err(refused) => refused,
    };
    open_to_pages(answer)
}

async fn issue(
    state: &AppState,
    request: TokenRequest,
    client: Option<std::net::IpAddr>,
) -> Response {
    let Some(auth) = state.auth_service.as_ref() else {
        return unavailable();
    };
    let accounts = LiveAccounts(auth.auth_application_service.as_ref());
    let issued = state
        .applications
        .ai_connector_service
        .issue_tokens(request, client, &accounts)
        .await;
    match issued {
        Ok(Ok(tokens)) => (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::PRAGMA, "no-cache"),
            ],
            Json(json!({
                "access_token": tokens.access,
                "token_type": "Bearer",
                "expires_in": ACCESS_LIFETIME.as_secs(),
                "refresh_token": tokens.refresh,
                "scope": SCOPE,
            })),
        )
            .into_response(),
        Ok(Err(TokenRefusal::Off)) => not_here(),
        Ok(Err(TokenRefusal::Network(gate))) => network_refusal(&gate),
        Ok(Err(TokenRefusal::Grant)) => refusal(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "This code or token is not valid any more. The person has to sign in again.",
        ),
        Ok(Err(TokenRefusal::Unavailable)) => unavailable(),
        Err(e) => {
            tracing::error!("AI connection tokens not issued: {e}");
            unavailable()
        }
    }
}

/// 200 whether or not it was a token: RFC 7009 § 2.2, and nobody learns
/// from it which ones exist.
pub async fn revoke(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let answer = match app_call(&state, req).await {
        Ok(body) => match revocation_token(&body) {
            Ok(token) => {
                match state
                    .applications
                    .ai_connector_service
                    .revoke_token(&token)
                    .await
                {
                    Ok(()) => StatusCode::OK.into_response(),
                    Err(e) => {
                        tracing::error!("AI connection not revoked: {e}");
                        unavailable()
                    }
                }
            }
            Err(error) => oauth_error(&state, error),
        },
        Err(refused) => refused,
    };
    open_to_pages(answer)
}

/// Send the browser on. Never cached: the address may name a request.
fn go_to(address: &str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    match address.parse() {
        Ok(location) => {
            headers.insert(header::LOCATION, location);
            (StatusCode::SEE_OTHER, headers).into_response()
        }
        // `Url` writes nothing a header cannot hold, and the rest is ours.
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

/// `GET /oauth/authorize`: the browser, sent by an app.
pub async fn authorize(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let here = addresses(&state);
    let problem = |problem: SignInProblem| {
        go_to(&here.page(&format!("{CONSENT_PAGE}?problem={}", problem.as_str())))
    };
    if let Err(refused) = sign_in_offered(&state).await {
        return if refused.status() == StatusCode::NOT_FOUND {
            problem(SignInProblem::Off)
        } else {
            refused
        };
    }
    let client = trusted_proxy::client_addr_of(&req);
    if over_budget(&state, &state.ai_browser_rate_limiter, client).is_some() {
        return problem(SignInProblem::Busy);
    }
    let connector = &state.applications.ai_connector_service;
    let request = match SignInRequest::parse(req.uri().query().unwrap_or_default(), &here) {
        Ok(request) => request,
        Err(SignInRefusal::Show(why)) => {
            connector.note_bad_request(why.as_str());
            return problem(why);
        }
        Err(SignInRefusal::Answer { redirect_to, error }) => {
            connector.note_bad_request(error);
            return go_to(&redirect_to);
        }
    };
    let Some((flow, browser)) = connector.open_request(request, &budget_key(client)) else {
        return problem(SignInProblem::Busy);
    };
    // The sign-in page takes somebody who is signed in straight on.
    let mut response = go_to(&here.page(&format!("/login?flow={flow}")));
    append_flow_cookie(response.headers_mut(), AI_FLOW_PATH, &flow, &browser);
    response
}
