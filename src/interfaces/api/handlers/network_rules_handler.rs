//! A tenant's network rules (M3 phase E), for its administrators. Merged
//! into the `/api/admin` nest (Admin role, admin scope):
//!
//! * `GET /api/admin/tenant/network`  the rules, and the caller's own address.
//! * `PUT /api/admin/tenant/network`  replace them.
//!
//! Thin: authenticate, read the caller's address, call
//! `NetworkRulesService`, which owns every check and every audit line.
//! Admitted on every tenant's hostnames (`middleware::tenant`:
//! `/api/admin/tenant/*`); row-level security keeps other tenants' rules
//! out of reach. See `docs/architecture/network-rules.md`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;

use crate::application::dtos::network_rules_dto::{NetworkRulesDto, SetNetworkRulesDto};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;
use crate::interfaces::middleware::trusted_proxy::client_addr;

/// Merged into the `/api/admin` nest (Admin role, admin scope).
pub fn admin_routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/tenant/network", get(get_network_rules))
        .route("/tenant/network", put(set_network_rules))
}

fn auth_service(state: &AppState) -> Result<&AuthApplicationService, AppError> {
    state
        .auth_service
        .as_ref()
        .map(|a| a.auth_application_service.as_ref())
        .ok_or_else(|| AppError::internal_error("Auth service not configured"))
}

#[utoipa::path(
    get,
    path = "/api/admin/tenant/network",
    responses(
        (status = 200, body = NetworkRulesDto, description = "This organization's network rules (off, with no ranges, if never set), whether this server enforces them and can tell clients apart by address, and the address this request came from"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required, or this address is refused by the rules"),
    ),
    tag = "admin",
)]
pub async fn get_network_rules(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    auth_user: AuthUser,
) -> Result<Json<NetworkRulesDto>, AppError> {
    let auth = auth_service(&state)?;
    let view = state
        .applications
        .network_rules_service
        .get_rules_with_perms(
            auth_user.id,
            auth,
            state.authorization.as_ref(),
            client_addr(&headers, Some(peer)),
        )
        .await?;
    Ok(Json(view))
}

#[utoipa::path(
    put,
    path = "/api/admin/tenant/network",
    request_body = SetNetworkRulesDto,
    responses(
        (status = 200, body = NetworkRulesDto, description = "Rules replaced; their version goes up. On: a request on a door listed in `restrict` from an address outside every allowed range is refused with 403 `NetworkNotAllowed`"),
        (status = 400, description = "Invalid rules (a range that is not CIDR or has bits set past its prefix, a door listed twice, too many ranges), or rules switched on with no range or no door", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Administrator required, or this address is refused by the rules"),
        (status = 409, description = "The rules would refuse the caller's own address on sign-in, web or admin, or this server trusts every address as a proxy and cannot tell clients apart", body = crate::interfaces::errors::ApiErrorBody),
        (status = 422, description = "Body not a rule set (unknown field, unknown door, missing field, wrong type)"),
    ),
    tag = "admin",
)]
pub async fn set_network_rules(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    auth_user: AuthUser,
    Json(dto): Json<SetNetworkRulesDto>,
) -> Result<Json<NetworkRulesDto>, AppError> {
    let auth = auth_service(&state)?;
    let view = state
        .applications
        .network_rules_service
        .set_rules_with_perms(
            auth_user.id,
            auth,
            state.authorization.as_ref(),
            client_addr(&headers, Some(peer)),
            dto,
        )
        .await?;
    Ok(Json(view))
}
