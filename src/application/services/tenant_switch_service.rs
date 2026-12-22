//! A tenant's switch of an optional add-on: OCR (whether its files may be
//! sent to the server's Apache Tika) or virus scanning (whether its
//! uploads must pass the server's scanner).
//!
//! **Two keys.** The operator decides whether the server has the add-on
//! at all (`OXICLOUD_CONTENT_EXTRACTOR=tika`, `OXICLOUD_ANTIVIRUS_SCANNER`,
//! reported here as `available`); each tenant's administrators decide
//! whether that tenant uses it. Neither alone does anything:
//! [`TenantSwitchService::effective`] is true only when both say yes.
//!
//! **Who may call this.** Reading and setting a switch is any
//! administrator of the tenant (`AdminCallerPort::require_admin_caller`,
//! the gate of the tenant's other admin endpoints; the `/api/admin` nest
//! declares the role and scope). [`TenantSwitchService::effective`] has no
//! caller: the content-index worker and the upload gate read it, per
//! tenant, before acting.
//!
//! A change is seen at once by the instance that made it and within
//! [`CACHE_TTL`] by every other one.
//!
//! Design: `docs/architecture/content-extraction.md` (OCR),
//! `docs/architecture/virus-scanning.md` (scanning).

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::tenant_switch_ports::{TenantSwitchPort, switch_default_for_mode};
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantId;

/// How stale a cached switch may be in a process that did not set it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// Which add-on a switch belongs to. Names the audit event of a change,
/// which is a stable contract per add-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantSwitchKind {
    /// OCR through Apache Tika (M3 phase B).
    Ocr,
    /// Virus scanning of uploads (M3 phase C).
    Antivirus,
}

impl TenantSwitchKind {
    /// The audit `event` of a change. Stable: log aggregators key off it.
    pub fn audit_event(self) -> &'static str {
        match self {
            Self::Ocr => "tenancy.ocr_setting_set",
            Self::Antivirus => "tenancy.antivirus_setting_set",
        }
    }

    fn entity(self) -> &'static str {
        match self {
            Self::Ocr => "OcrSetting",
            Self::Antivirus => "AntivirusSetting",
        }
    }
}

/// What an administrator sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TenantSwitchView {
    /// The tenant's own switch (or the mode's default).
    pub enabled: bool,
    /// Whether the server has the add-on at all.
    pub available: bool,
}

pub struct TenantSwitchService {
    kind: TenantSwitchKind,
    settings: Arc<dyn TenantSwitchPort>,
    available: bool,
    cache: moka::sync::Cache<TenantId, bool>,
}

impl TenantSwitchService {
    /// `available`: whether this server runs the add-on
    /// (`ContentSearchConfig::tika_configured`, `AntivirusConfig::configured`).
    pub fn new(
        kind: TenantSwitchKind,
        settings: Arc<dyn TenantSwitchPort>,
        available: bool,
    ) -> Self {
        Self {
            kind,
            settings,
            available,
            cache: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
        }
    }

    /// Whether the server has the add-on at all.
    pub fn available(&self) -> bool {
        self.available
    }

    /// The tenant's switch, stored or the mode's default.
    async fn switch(&self, tenant: TenantId) -> Result<bool, DomainError> {
        if let Some(hit) = self.cache.get(&tenant) {
            return Ok(hit);
        }
        let enabled = self
            .settings
            .get()
            .await?
            .unwrap_or_else(|| switch_default_for_mode(tenant_context::is_multi_tenant()));
        self.cache.insert(tenant, enabled);
        Ok(enabled)
    }

    /// Whether the add-on acts for the current tenant now: the server has
    /// it AND the tenant has it on. With no tenant in scope, never.
    pub async fn effective(&self) -> Result<bool, DomainError> {
        if !self.available {
            return Ok(false);
        }
        match tenant_context::current() {
            Some(tenant) => self.switch(tenant).await,
            None => Ok(false),
        }
    }

    /// The caller's tenant's switch, for its administrators.
    pub async fn get_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
    ) -> Result<TenantSwitchView, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error(
                self.kind.entity(),
                "no tenant in scope to read a setting for",
            )
        })?;
        Ok(TenantSwitchView {
            enabled: self.switch(tenant).await?,
            available: self.available,
        })
    }

    /// Set the caller's tenant's switch.
    pub async fn set_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        enabled: bool,
    ) -> Result<TenantSwitchView, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error(
                self.kind.entity(),
                "no tenant in scope to set a setting for",
            )
        })?;
        self.settings.set(enabled, caller_id).await?;
        self.cache.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = self.kind.audit_event(),
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled,
            available = self.available,
            "tenant add-on switch set",
        );
        Ok(TenantSwitchView {
            enabled,
            available: self.available,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::tenant_switch_ports::MockTenantSwitchPort;

    fn stored(value: Option<bool>, reads: usize, available: bool) -> TenantSwitchService {
        let mut port = MockTenantSwitchPort::new();
        port.expect_get().times(reads).returning(move || Ok(value));
        TenantSwitchService::new(TenantSwitchKind::Ocr, Arc::new(port), available)
    }

    /// Both keys are needed: a tenant that turned an add-on on gets
    /// nothing from a server without it (the store is not even read), and
    /// a server with it does nothing for a tenant that has it off.
    #[tokio::test]
    async fn both_the_server_and_the_tenant_must_say_yes() {
        let t = TenantId(Uuid::from_u128(1));

        let not_on_server = stored(Some(true), 0, false);
        assert!(
            !tenant_context::scope(t, not_on_server.effective())
                .await
                .unwrap()
        );

        let tenant_off = stored(Some(false), 1, true);
        assert!(
            !tenant_context::scope(t, tenant_off.effective())
                .await
                .unwrap()
        );

        let both = stored(Some(true), 1, true);
        assert!(tenant_context::scope(t, both.effective()).await.unwrap());
    }

    /// The cache is per tenant: one tenant's answer is never another's
    /// (the mock allows exactly one read per tenant).
    #[tokio::test]
    async fn the_cache_is_keyed_by_tenant() {
        let svc = stored(Some(true), 2, true);
        for n in [1u128, 2, 1, 2] {
            let t = TenantId(Uuid::from_u128(n));
            tenant_context::scope(t, svc.effective()).await.unwrap();
        }
    }

    /// Each add-on keeps its own audit event: the OCR one predates the
    /// shared switch and log aggregators already key off it.
    #[test]
    fn each_add_on_keeps_its_own_audit_event() {
        assert_eq!(
            TenantSwitchKind::Ocr.audit_event(),
            "tenancy.ocr_setting_set"
        );
        assert_eq!(
            TenantSwitchKind::Antivirus.audit_event(),
            "tenancy.antivirus_setting_set"
        );
    }
}
