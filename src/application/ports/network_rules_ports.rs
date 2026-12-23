//! Network rules storage (M3 phase E).
//!
//! Every method works on the CURRENT tenant (`tenant_context`), through
//! row-level security: there is no tenant argument to get wrong.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;
use crate::domain::entities::network_rules::NetworkRulesDocument;

/// An organization's stored rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNetworkRules {
    pub enabled: bool,
    pub document: NetworkRulesDocument,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait NetworkRulesStorePort: Send + Sync {
    /// The current tenant's rules, `None` when it never stored any.
    ///
    /// A stored document this code cannot read is an error, not "no
    /// rules": the gate refuses on it.
    async fn get_rules(&self) -> Result<Option<StoredNetworkRules>, DomainError>;

    /// Replace the current tenant's rules; returns the new version.
    async fn set_rules(
        &self,
        enabled: bool,
        document: &NetworkRulesDocument,
        updated_by: Uuid,
    ) -> Result<i64, DomainError>;
}
