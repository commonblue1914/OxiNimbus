//! The addresses another organization's server calls: Open Cloud Mesh
//! discovery, share offers, notifications and invitation redemption.
//!
//! Mounted beside `/api` on the plain router (they are a protocol, not part
//! of the REST contract, so they carry no policy declaration and are not in
//! the OpenAPI document). None of them has a session: what each accepts is
//! decided by [`PartnerService`] and [`PartnerShareService`] from the
//! partner list an administrator keeps.
//!
//! The routes exist whether or not the feature is on. While it is off, or
//! for an organization that has no address for partners yet, every one of
//! them answers 404, the same as a server that has never heard of Open
//! Cloud Mesh.
//!
//! What they answer is deliberately uniform:
//!
//! * `POST /ocm/shares` says 201 to every offer it can read. Whether the
//!   sender is an approved partner, whether the recipient exists and
//!   whether the offer was kept are in the audit log only, so the door
//!   cannot be used to ask who has an account here.
//! * `POST /ocm/invite-accepted` says 400 to every refusal.
//! * `POST /ocm/notifications` is read, logged and changes nothing: taking
//!   a share back is the sender's to enforce at its own door, and this
//!   server checks that door on every use.
//!
//! [`PartnerService`]: crate::application::services::partner_service::PartnerService
//! [`PartnerShareService`]: crate::application::services::partner_share_service::PartnerShareService

use std::sync::Arc;

use axum::{
    Json, Router,
    body::{self, Body},
    extract::State,
    http::{HeaderMap, Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use bytes::Bytes;
use serde_json::json;

use crate::application::services::ocm_wire::{self, WireError};
use crate::application::services::partner_service::InviteRefused;
use crate::application::services::partner_share_service::OfferAnswer;
use crate::common::di::AppState;
use crate::common::tenant_context;
use crate::infrastructure::services::ocm_http::{CONTROL_LIMIT, OcmHttp};
use crate::interfaces::middleware::rate_limit::{extract_client_ip, too_many_requests};

/// Every route of the protocol: the control addresses here and the file
/// door of [`ocm_dav_handler`](super::ocm_dav_handler).
pub fn ocm_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/.well-known/ocm", get(discovery))
        .route("/ocm-provider", get(discovery))
        .route("/ocm-provider/", get(discovery))
        .route("/ocm/shares", post(shares))
        .route("/ocm/notifications", post(notifications))
        .route("/ocm/invite-accepted", post(invite_accepted))
        .merge(super::ocm_dav_handler::ocm_dav_routes())
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn refusal(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "message": message.into() }))).into_response()
}

/// Who is calling a partner door, for the counts kept there: the client
/// address, or `org:<id>` for another organization of this server.
///
/// Such an organization reaches the door from this machine's own address,
/// the same for all of them, so by address they were ONE caller: what one
/// of them sent was counted against every other, and one member could
/// shut an organization's doors to all its neighbours. A call the server
/// makes to itself therefore says which organization makes it, and proves
/// it with a token only this process knows
/// ([`OcmHttp::same_server_caller`]). A request that merely claims to be
/// one is counted by its address like any other; the address alone is
/// never what tells them apart, a reverse proxy on this machine has it
/// too.
pub(super) fn calling_party(
    http: Option<&OcmHttp>,
    headers: &HeaderMap,
    client_ip: impl FnOnce() -> String,
) -> String {
    http.and_then(|http| http.same_server_caller(headers))
        .map_or_else(client_ip, |organization| format!("org:{organization}"))
}

/// [`calling_party`] for a request to this server.
pub(super) fn calling_party_of<B>(state: &AppState, req: &Request<B>) -> String {
    calling_party(
        state.partner_service.as_ref().map(|p| p.http().as_ref()),
        req.headers(),
        || extract_client_ip(req),
    )
}

/// The key of one budget: the organization that is called, and who calls.
fn budget_key(called: &str, party: &str) -> String {
    format!("{called}|{party}")
}

/// One budget per organization and calling party, for all four addresses
/// together. `Some` is the answer to send instead.
fn over_budget<B>(state: &AppState, req: &Request<B>) -> Option<Response> {
    let tenant = tenant_context::current()
        .map(|t| t.to_string())
        .unwrap_or_default();
    let party = calling_party_of(state, req);
    state
        .ocm_rate_limiter
        .check_and_increment(&budget_key(&tenant, &party))
        .is_err()
        .then(|| {
            tracing::info!(
                target: "audit",
                event = "ocm.rate_limited",
                reason = "over_budget",
                tenant_id = %tenant,
                party = %party,
                path = %req.uri().path(),
                "👮🏻‍♂️ partner request refused: too many from this caller",
            );
            too_many_requests(state.ocm_rate_limiter.retry_after())
        })
}

/// The request body, when it is small enough to be a protocol message.
async fn control_body(req: Request<Body>) -> Result<Bytes, Response> {
    body::to_bytes(req.into_body(), CONTROL_LIMIT)
        .await
        .map_err(|_| refusal(StatusCode::PAYLOAD_TOO_LARGE, "The message is too large."))
}

async fn discovery(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let Some(partners) = state.partner_service.as_ref() else {
        return not_found();
    };
    if let Some(wait) = over_budget(&state, &req) {
        return wait;
    }
    match partners.identity().await {
        Ok(Some(identity)) => (
            // A peer keeps this for as long as it likes; shared caches in
            // between should not.
            [(header::CACHE_CONTROL, "no-store")],
            Json(ocm_wire::own_discovery(&identity.origin)),
        )
            .into_response(),
        // No address for partners yet: nothing to discover.
        Ok(None) => not_found(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn shares(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let Some(shares) = state.partner_share_service.clone() else {
        return not_found();
    };
    if let Some(wait) = over_budget(&state, &req) {
        return wait;
    }
    let body = match control_body(req).await {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    match shares.receive(&body).await {
        // No name: saying one would confirm that the recipient exists.
        OfferAnswer::Taken => (
            StatusCode::CREATED,
            Json(json!({ "recipientDisplayName": "" })),
        )
            .into_response(),
        OfferAnswer::Malformed(error @ WireError::Unsupported(_)) => refusal(
            StatusCode::NOT_IMPLEMENTED,
            format!("This server does not take this kind of share: {error}."),
        ),
        OfferAnswer::Malformed(error) => refusal(
            StatusCode::BAD_REQUEST,
            format!("The share could not be read: {error}."),
        ),
    }
}

async fn notifications(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    if state.partner_share_service.is_none() {
        return not_found();
    }
    if let Some(wait) = over_budget(&state, &req) {
        return wait;
    }
    let body = match control_body(req).await {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    match ocm_wire::parse_notification(&body) {
        Ok(notification) => {
            // Nothing a notification says is acted on, and its sender is
            // not authenticated, so it is an operational note, not an
            // audit event anyone could fill the audit log with.
            tracing::debug!(
                target: "oxicloud::ocm",
                kind = ?notification.kind,
                sender_host = ?notification.sender_domain,
                "partner notification read and not acted on",
            );
            (StatusCode::CREATED, Json(json!({}))).into_response()
        }
        Err(error) => refusal(
            StatusCode::BAD_REQUEST,
            format!("The notification could not be read: {error}."),
        ),
    }
}

async fn invite_accepted(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
    let Some(partners) = state.partner_service.clone() else {
        return not_found();
    };
    if let Some(wait) = over_budget(&state, &req) {
        return wait;
    }
    let body = match control_body(req).await {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    match partners.invite_accepted(&body).await {
        // Exactly 200 and exactly these three fields: OpenCloud accepts
        // nothing else as "accepted".
        Ok(person) => (StatusCode::OK, Json(person)).into_response(),
        Err(InviteRefused) => refusal(
            StatusCode::BAD_REQUEST,
            "The invitation could not be accepted.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::services::ocm_http::OwnServer;
    use crate::interfaces::middleware::rate_limit::WindowLimiter;
    use axum::http::HeaderValue;
    use uuid::Uuid;

    const A: Uuid = Uuid::from_u128(0xa);
    const B: Uuid = Uuid::from_u128(0xb);

    fn this_server() -> OcmHttp {
        OcmHttp::new(
            OwnServer::new("https://a.example", "", "127.0.0.1:8086".parse().unwrap()).unwrap(),
            vec![],
            None,
        )
        .unwrap()
    }

    // Every organization of one server reached another's door as
    // 127.0.0.1, so the budget "per organization and client address" was
    // one budget for all of them: a single member of A, accepting junk
    // invitation codes in a loop, used up what T allows and T's door was
    // shut to B, whose share offers were then taken back and whose real
    // invitation codes were "no longer valid". The budget has to be A's
    // own.
    #[test]
    fn one_organizations_calls_do_not_spend_anothers_budget() {
        let http = this_server();
        let budget = WindowLimiter::new(3, 60, 100);
        // All of them arrive from the same address.
        let call = |headers: &HeaderMap| {
            let party = calling_party(Some(&http), headers, || "127.0.0.1".to_string());
            budget.check_and_increment(&budget_key("T", &party))
        };
        let from_a = http.same_server_headers(A);
        let from_b = http.same_server_headers(B);

        for _ in 0..3 {
            assert!(call(&from_a).is_ok());
        }
        assert!(call(&from_a).is_err(), "A is over its budget towards T");
        assert!(call(&from_b).is_ok(), "B's is untouched");

        // Saying "I am B" is not being B. Without the token the request
        // is one of the address's, whatever organization it names, and
        // cannot spend B's budget.
        let mut claims_b = HeaderMap::new();
        claims_b.insert(
            "x-oxicloud-ocm-from",
            HeaderValue::from_str(&B.to_string()).unwrap(),
        );
        claims_b.insert("x-oxicloud-ocm-loop", HeaderValue::from_static("guess"));
        for _ in 0..3 {
            assert!(call(&claims_b).is_ok());
        }
        assert!(call(&claims_b).is_err());
        assert!(call(&HeaderMap::new()).is_err(), "the same address");
        assert!(call(&from_b).is_ok(), "and still not B's");

        // The budget is towards ONE organization: A, shut at T, is not
        // shut at U.
        let party = calling_party(Some(&http), &from_a, || "127.0.0.1".to_string());
        assert!(budget.check_and_increment(&budget_key("U", &party)).is_ok());
    }

    // With partner sharing off there is no client and so no such caller:
    // everything is counted by address.
    #[test]
    fn without_the_feature_every_caller_is_an_address() {
        let http = this_server();
        let from_a = http.same_server_headers(A);
        assert_eq!(
            calling_party(None, &from_a, || "203.0.113.9".to_string()),
            "203.0.113.9"
        );
        assert_eq!(
            calling_party(Some(&http), &from_a, || "203.0.113.9".to_string()),
            format!("org:{A}")
        );
        // Another process's token (the server was restarted, or it is
        // another server altogether) names nobody here.
        assert_eq!(
            calling_party(Some(&this_server()), &from_a, || "203.0.113.9".to_string()),
            "203.0.113.9"
        );
    }
}
