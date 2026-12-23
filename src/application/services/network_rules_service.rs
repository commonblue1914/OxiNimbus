//! Network rules, per organization (M3 phase E).
//!
//! **What it decides.** Whether a request on one of an organization's
//! guarded doors (sign-in, web, sync, admin, guests) may go on from the
//! client's address. The decision itself is
//! `domain::entities::network_rules`; this service loads the rules in
//! force, audits every refusal (`network.denied`) and serves the
//! administrators' API.
//!
//! **Fail closed.** With rules on, an address that cannot be read, a
//! server whose proxy setting lets any client name its own address, and
//! rules that cannot be read all refuse. Off (the default, and no stored
//! rules) refuses nothing and costs one cache lookup per request.
//!
//! **Who may call what.** The rules: any administrator of the
//! organization (`AdminCallerPort::require_admin_caller`, as the other
//! tenant settings). [`NetworkRulesService::admit`] has no caller of its
//! own: the request gates ask it.
//!
//! **Recovering from a lockout.** A change that would refuse the
//! administrator making it is itself refused. If an organization still
//! locks itself out (the administrator's address changed), the operator
//! starts the server with `OXICLOUD_NETWORK_RULES_ENFORCE=false`: the
//! rules are kept, nothing is refused, and an administrator can fix them.
//!
//! A change is seen at once by the instance that made it and within
//! [`CACHE_TTL`] by every other one.
//!
//! Design: `docs/architecture/network-rules.md`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use crate::application::dtos::network_rules_dto::{NetworkRulesDto, SetNetworkRulesDto};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::network_rules_ports::NetworkRulesStorePort;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::network_rules::{
    CompiledNetworkRules, DoorSet, NetworkDoor, NetworkRefusal, NetworkRulesDocument,
    change_refusal,
};
use crate::domain::entities::tenant::TenantId;

pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// The doors an administrator's own call to the rules API uses.
const ADMIN_API_DOORS: DoorSet = DoorSet::of(NetworkDoor::Web).with(NetworkDoor::Admin);

#[derive(Clone)]
enum InForce {
    Off,
    On(Arc<CompiledNetworkRules>),
}

/// Why a request was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRefusal {
    /// The organization's rules refuse it (403).
    Refused(NetworkRefusal),
    /// The rules could not be read; refused rather than guessed (503).
    Unavailable,
}

pub struct NetworkRulesService {
    store: Arc<dyn NetworkRulesStorePort>,
    enforce: bool,
    proxy_trusts_everyone: bool,
    in_force: moka::sync::Cache<TenantId, InForce>,
}

impl NetworkRulesService {
    /// `enforce`: `OXICLOUD_NETWORK_RULES_ENFORCE`. `proxy_trusts_everyone`:
    /// whether the server's trusted-proxy setting covers every address.
    pub fn new(
        store: Arc<dyn NetworkRulesStorePort>,
        enforce: bool,
        proxy_trusts_everyone: bool,
    ) -> Self {
        Self {
            store,
            enforce,
            proxy_trusts_everyone,
            in_force: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
        }
    }

    fn current_tenant() -> Result<TenantId, DomainError> {
        tenant_context::current()
            .ok_or_else(|| DomainError::internal_error("NetworkRules", "no tenant in scope"))
    }

    async fn load(&self, tenant: TenantId) -> Result<InForce, DomainError> {
        if let Some(hit) = self.in_force.get(&tenant) {
            return Ok(hit);
        }
        let loaded = match self.store.get_rules().await? {
            Some(stored) if stored.enabled => {
                let compiled = CompiledNetworkRules::compile(&stored.document).map_err(|e| {
                    DomainError::internal_error(
                        "NetworkRules",
                        format!("stored network rules do not validate: {}", e.message),
                    )
                })?;
                InForce::On(Arc::new(compiled))
            }
            _ => InForce::Off,
        };
        self.in_force.insert(tenant, loaded.clone());
        Ok(loaded)
    }

    /// Whether a request on `doors` from `client` may go on, for the
    /// current tenant. Every refusal is audited here, so both gates that
    /// ask (the path gate and the caller gate) log the same way.
    ///
    /// `client` is `None` when the address could not be read. `caller_id`
    /// is for the audit line only.
    pub async fn admit(
        &self,
        doors: DoorSet,
        client: Option<IpAddr>,
        caller_id: Option<Uuid>,
    ) -> Result<(), GateRefusal> {
        if !self.enforce || doors.is_empty() {
            return Ok(());
        }
        let Some(tenant) = tenant_context::current() else {
            // Every request runs in a tenant (the default one on a
            // single-tenant server). None here is a wiring bug: refuse.
            tracing::error!(
                target: "audit",
                event = "network.denied",
                reason = "no_tenant_in_scope",
                "👮🏻‍♂️ network rules asked with no tenant in scope — refused",
            );
            return Err(GateRefusal::Unavailable);
        };
        let rules = match self.load(tenant).await {
            Ok(InForce::Off) => return Ok(()),
            Ok(InForce::On(rules)) => rules,
            Err(e) => {
                tracing::warn!(
                    target: "audit",
                    event = "network.denied",
                    reason = "rules_unavailable",
                    tenant_id = %tenant,
                    error = %e,
                    "👮🏻‍♂️ network rules could not be read — refused (503)",
                );
                return Err(GateRefusal::Unavailable);
            }
        };
        rules
            .admit(doors, client, self.proxy_trusts_everyone)
            .map_err(|refusal| {
                let doors: Vec<&str> = doors
                    .iter()
                    .filter(|d| rules.restricted().contains(*d))
                    .map(NetworkDoor::as_str)
                    .collect();
                tracing::info!(
                    target: "audit",
                    event = "network.denied",
                    reason = refusal.reason(),
                    tenant_id = %tenant,
                    doors = %doors.join(","),
                    caller_id = caller_id.map(|c| c.to_string()),
                    "👮🏻‍♂️ request refused by the organization's network rules",
                );
                GateRefusal::Refused(refusal)
            })
    }

    // ── Administrators ────────────────────────────────────────────────

    async fn view(&self, caller_addr: Option<IpAddr>) -> Result<NetworkRulesDto, DomainError> {
        let stored = self.store.get_rules().await?;
        let (enabled, version, document, updated_at) = match stored {
            Some(s) => (s.enabled, s.version, s.document, Some(s.updated_at)),
            None => (false, 0, NetworkRulesDocument::default(), None),
        };
        Ok(NetworkRulesDto {
            enabled,
            enforced: self.enforce,
            client_addresses_verifiable: !self.proxy_trusts_everyone,
            your_address: caller_addr.map(|ip| ip.to_string()),
            version,
            allowed: document.allowed,
            restrict: document.restrict,
            updated_at,
        })
    }

    /// The caller's organization's rules.
    pub async fn get_rules_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        caller_addr: Option<IpAddr>,
    ) -> Result<NetworkRulesDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        Self::current_tenant()?;
        self.view(caller_addr).await
    }

    /// Replace the caller's organization's rules.
    ///
    /// Refused: rules that do not validate (400); rules that are on with
    /// no range or no door (400); rules that would refuse the caller's own
    /// address on sign-in, web or admin (409); rules that are on while this
    /// server cannot tell clients apart by address (409).
    pub async fn set_rules_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        caller_addr: Option<IpAddr>,
        dto: SetNetworkRulesDto,
    ) -> Result<NetworkRulesDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = Self::current_tenant()?;
        let document = NetworkRulesDocument {
            allowed: dto.allowed,
            restrict: dto.restrict,
        };
        let refuse = |reason: &'static str, message: String, kind: ErrorKind| {
            tracing::info!(
                target: "audit",
                event = "tenancy.network_rules_rejected",
                reason,
                caller_id = %caller_id,
                tenant_id = %tenant,
                "👮🏻‍♂️ network rules change refused: {message}",
            );
            Err(DomainError::new(kind, "NetworkRules", message))
        };
        let compiled = match CompiledNetworkRules::compile(&document) {
            Ok(c) => c,
            Err(e) => return refuse(e.reason, e.message, ErrorKind::InvalidInput),
        };
        if let Some(e) = change_refusal(
            dto.enabled,
            &compiled,
            ADMIN_API_DOORS,
            caller_addr,
            self.proxy_trusts_everyone,
        ) {
            let kind = match e.reason {
                "would_lock_out_caller" | "proxy_trusts_everyone" => ErrorKind::Conflict,
                _ => ErrorKind::InvalidInput,
            };
            return refuse(e.reason, e.message, kind);
        }

        let version = self
            .store
            .set_rules(dto.enabled, &document, caller_id)
            .await?;
        self.in_force.invalidate(&tenant);
        let restrict: Vec<&str> = document.restrict.iter().map(|d| d.as_str()).collect();
        tracing::info!(
            target: "audit",
            event = "tenancy.network_rules_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled = dto.enabled,
            version,
            ranges = document.allowed.len(),
            restrict = %restrict.join(","),
            "network rules set",
        );
        self.view(caller_addr).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::network_rules_ports::{
        MockNetworkRulesStorePort, StoredNetworkRules,
    };
    use crate::domain::entities::network_rules::AllowedRange;
    use crate::domain::entities::tenant::DEFAULT_TENANT_ID;

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    fn stored(enabled: bool, ranges: &[&str], restrict: &[NetworkDoor]) -> StoredNetworkRules {
        StoredNetworkRules {
            enabled,
            document: NetworkRulesDocument {
                allowed: ranges
                    .iter()
                    .map(|c| AllowedRange {
                        cidr: (*c).into(),
                        label: None,
                    })
                    .collect(),
                restrict: restrict.to_vec(),
            },
            version: 3,
            updated_at: chrono::Utc::now(),
        }
    }

    fn service_with(
        rules: Option<StoredNetworkRules>,
        enforce: bool,
        trust_all: bool,
    ) -> NetworkRulesService {
        let mut store = MockNetworkRulesStorePort::new();
        store
            .expect_get_rules()
            .returning(move || Ok(rules.clone()));
        NetworkRulesService::new(Arc::new(store), enforce, trust_all)
    }

    const SYNC: DoorSet = DoorSet::of(NetworkDoor::Sync);
    const WEB: DoorSet = DoorSet::of(NetworkDoor::Web);

    #[tokio::test]
    async fn no_rules_refuse_nothing() {
        let svc = service_with(None, true, true);
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(svc.admit(SYNC, None, None).await, Ok(()));
        })
        .await;
    }

    #[tokio::test]
    async fn rules_switched_off_refuse_nothing() {
        let svc = service_with(
            Some(stored(false, &["203.0.113.0/24"], &[NetworkDoor::Sync])),
            true,
            false,
        );
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(svc.admit(SYNC, ip("192.0.2.1"), None).await, Ok(()));
        })
        .await;
    }

    #[tokio::test]
    async fn rules_in_force_refuse_outside_addresses_on_guarded_doors_only() {
        let svc = service_with(
            Some(stored(true, &["203.0.113.0/24"], &[NetworkDoor::Sync])),
            true,
            false,
        );
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(svc.admit(SYNC, ip("203.0.113.9"), None).await, Ok(()));
            assert_eq!(
                svc.admit(SYNC, ip("192.0.2.1"), None).await,
                Err(GateRefusal::Refused(NetworkRefusal::AddressNotAllowed))
            );
            assert_eq!(
                svc.admit(SYNC, None, None).await,
                Err(GateRefusal::Refused(NetworkRefusal::AddressUnknown))
            );
            assert_eq!(svc.admit(WEB, ip("192.0.2.1"), None).await, Ok(()));
        })
        .await;
    }

    #[tokio::test]
    async fn the_server_off_switch_refuses_nothing_and_reads_nothing() {
        let mut store = MockNetworkRulesStorePort::new();
        store.expect_get_rules().never();
        let svc = NetworkRulesService::new(Arc::new(store), false, false);
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(svc.admit(SYNC, ip("192.0.2.1"), None).await, Ok(()));
        })
        .await;
    }

    #[tokio::test]
    async fn rules_that_cannot_be_read_refuse() {
        let mut store = MockNetworkRulesStorePort::new();
        store
            .expect_get_rules()
            .returning(|| Err(DomainError::transient_backend("NetworkRules", "down")));
        let svc = NetworkRulesService::new(Arc::new(store), true, false);
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(
                svc.admit(SYNC, ip("203.0.113.9"), None).await,
                Err(GateRefusal::Unavailable)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn stored_rules_that_no_longer_validate_refuse() {
        let svc = service_with(
            Some(stored(true, &["10.0.0.5/8"], &[NetworkDoor::Sync])),
            true,
            false,
        );
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(
                svc.admit(SYNC, ip("10.0.0.5"), None).await,
                Err(GateRefusal::Unavailable)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_proxy_setting_that_trusts_everyone_refuses_on_guarded_doors() {
        let svc = service_with(
            Some(stored(true, &["0.0.0.0/0"], &[NetworkDoor::Sync])),
            true,
            true,
        );
        tenant_context::scope(DEFAULT_TENANT_ID, async {
            assert_eq!(
                svc.admit(SYNC, ip("203.0.113.9"), None).await,
                Err(GateRefusal::Refused(NetworkRefusal::ProxyTrustsEveryone))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_rules_are_read_once_per_tenant_and_kept() {
        let mut store = MockNetworkRulesStorePort::new();
        store.expect_get_rules().times(2).returning(|| Ok(None));
        let svc = NetworkRulesService::new(Arc::new(store), true, false);
        let other = TenantId(Uuid::from_u128(0x5eed));
        for tenant in [DEFAULT_TENANT_ID, other, DEFAULT_TENANT_ID, other] {
            tenant_context::scope(tenant, async {
                assert_eq!(svc.admit(SYNC, ip("192.0.2.1"), None).await, Ok(()));
            })
            .await;
        }
    }
}
