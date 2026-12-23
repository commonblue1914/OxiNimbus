//! PostgreSQL store for the secure-view switch (M3 phase F):
//! `storage.tenant_secure_view_settings`, under row-level security.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::secure_view_ports::{
    SecureViewSettingsStorePort, StoredSecureViewSettings,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

pub struct SecureViewSettingsPgRepository {
    pool: Arc<PgPool>,
}

impl SecureViewSettingsPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    fn map_err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend(
                "SecureView",
                format!("Database unavailable: {e}"),
            );
        }
        DomainError::database_error(format!("secure view settings {what}: {e}"))
    }
}

#[async_trait]
impl SecureViewSettingsStorePort for SecureViewSettingsPgRepository {
    async fn get(&self) -> Result<Option<StoredSecureViewSettings>, DomainError> {
        let row: Option<(bool, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, updated_by, updated_at
               FROM storage.tenant_secure_view_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read", e))?;
        Ok(row.map(
            |(enabled, updated_by, updated_at)| StoredSecureViewSettings {
                enabled,
                updated_by,
                updated_at,
            },
        ))
    }

    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO storage.tenant_secure_view_settings (enabled, updated_by)
             VALUES ($1, $2)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled    = EXCLUDED.enabled,
                    updated_by = EXCLUDED.updated_by,
                    updated_at = now()",
        )
        .bind(enabled)
        .bind(updated_by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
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
    //! leaves the default tenant with secure view off.
    use super::*;
    use crate::integration_test_support::test_db_url;
    use sqlx::postgres::PgPoolOptions;

    // Off by default means "no row reads as off", and a write must be read
    // back as written: the grant gate trusts exactly this read.
    #[tokio::test]
    async fn the_switch_round_trips() {
        let pool = Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        );
        let repo = SecureViewSettingsPgRepository::new(pool);
        let who = Uuid::from_u128(0x005e_c00e);
        repo.set(true, who).await.unwrap();
        let stored = repo.get().await.unwrap().unwrap();
        assert!(stored.enabled);
        assert_eq!(stored.updated_by, Some(who));
        repo.set(false, who).await.unwrap();
        assert!(!repo.get().await.unwrap().unwrap().enabled);
    }
}
