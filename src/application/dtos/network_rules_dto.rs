//! Network rules API shapes (M3 phase E).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::entities::network_rules::{AllowedRange, NetworkDoor};

/// An organization's network rules, as `GET /api/admin/tenant/network`
/// returns them.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct NetworkRulesDto {
    /// Whether the rules are in force. Off when never set.
    pub enabled: bool,
    /// Whether this server enforces network rules at all. `false` when the
    /// operator set `OXICLOUD_NETWORK_RULES_ENFORCE=false` to recover from a
    /// lockout: the rules are kept but nothing is refused.
    pub enforced: bool,
    /// Whether this server can tell clients apart by address. `false` when
    /// its trusted-proxy setting covers every address
    /// (`OXICLOUD_TRUST_PROXY_CIDR=0.0.0.0/0`), in which case rules cannot
    /// be switched on.
    pub client_addresses_verifiable: bool,
    /// The address this request came from, as the server sees it: what an
    /// administrator needs in a range before guarding sign-in, web or admin.
    pub your_address: Option<String>,
    /// Bumped by every change. 0 when never set.
    pub version: i64,
    pub allowed: Vec<AllowedRange>,
    /// The doors the ranges guard: `sign_in`, `web`, `sync`, `admin`,
    /// `guests`. A door not listed is open from anywhere.
    pub restrict: Vec<NetworkDoor>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Body of `PUT /api/admin/tenant/network`: the whole rule set.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetNetworkRulesDto {
    pub enabled: bool,
    pub allowed: Vec<AllowedRange>,
    pub restrict: Vec<NetworkDoor>,
}
