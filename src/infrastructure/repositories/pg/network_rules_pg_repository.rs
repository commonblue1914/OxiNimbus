//! PostgreSQL store for network rules (M3 phase E):
//! `auth.tenant_network_rules`, under row-level security.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use sqlx::types::Json;
use uuid::Uuid;

use crate::application::ports::network_rules_ports::{NetworkRulesStorePort, StoredNetworkRules};
use crate::common::errors::DomainError;
use crate::domain::entities::network_rules::NetworkRulesDocument;
use crate::infrastructure::repositories::pg::pg_error;

pub struct NetworkRulesPgRepository {
    pool: Arc<PgPool>,
}

impl NetworkRulesPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    fn map_err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend(
                "NetworkRules",
                format!("Database unavailable: {e}"),
            );
        }
        DomainError::database_error(format!("network rules {what}: {e}"))
    }
}

#[async_trait]
impl NetworkRulesStorePort for NetworkRulesPgRepository {
    async fn get_rules(&self) -> Result<Option<StoredNetworkRules>, DomainError> {
        let row: Option<(bool, Json<serde_json::Value>, i64, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, rules, version, updated_at
               FROM auth.tenant_network_rules
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read", e))?;
        let Some((enabled, Json(raw), version, updated_at)) = row else {
            return Ok(None);
        };
        let document: NetworkRulesDocument = serde_json::from_value(raw).map_err(|e| {
            DomainError::internal_error(
                "NetworkRules",
                format!("stored network rules unreadable: {e}"),
            )
        })?;
        Ok(Some(StoredNetworkRules {
            enabled,
            document,
            version,
            updated_at,
        }))
    }

    async fn set_rules(
        &self,
        enabled: bool,
        document: &NetworkRulesDocument,
        updated_by: Uuid,
    ) -> Result<i64, DomainError> {
        let raw = serde_json::to_value(document).map_err(|e| {
            DomainError::internal_error("NetworkRules", format!("encode rules: {e}"))
        })?;
        sqlx::query_scalar(
            "INSERT INTO auth.tenant_network_rules (enabled, rules, updated_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled    = EXCLUDED.enabled,
                    rules      = EXCLUDED.rules,
                    version    = auth.tenant_network_rules.version + 1,
                    updated_by = EXCLUDED.updated_by,
                    updated_at = now()
             RETURNING version",
        )
        .bind(enabled)
        .bind(Json(raw))
        .bind(updated_by)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("write", e))
    }
}

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! Outside any tenant scope the statements run as the default tenant
    //! (`auth.current_tenant_id`). Only this test writes the table, and it
    //! leaves the default tenant with its rules off.
    use super::*;
    use crate::domain::entities::network_rules::{AllowedRange, NetworkDoor};
    use crate::integration_test_support::test_db_url;
    use sqlx::postgres::PgPoolOptions;

    // A change must bump the version and a read must give back exactly
    // what was written: the audit line names the version, and `enabled`
    // is stored apart from the document so switching off keeps the ranges.
    #[tokio::test]
    async fn rules_round_trip_and_every_change_bumps_the_version() {
        let pool = Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        );
        let repo = NetworkRulesPgRepository::new(pool);
        let document = NetworkRulesDocument {
            allowed: vec![AllowedRange {
                cidr: "203.0.113.0/24".into(),
                label: Some("it-office".into()),
            }],
            restrict: vec![NetworkDoor::Sync],
        };
        let v1 = repo.set_rules(false, &document, Uuid::nil()).await.unwrap();
        let v2 = repo.set_rules(false, &document, Uuid::nil()).await.unwrap();
        assert_eq!(v2, v1 + 1);
        let stored = repo.get_rules().await.unwrap().unwrap();
        assert!(!stored.enabled);
        assert_eq!(stored.document, document);
        assert_eq!(stored.version, v2);
        repo.set_rules(false, &NetworkRulesDocument::default(), Uuid::nil())
            .await
            .unwrap();
    }
}
