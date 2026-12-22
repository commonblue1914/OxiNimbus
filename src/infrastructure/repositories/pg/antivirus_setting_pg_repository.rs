//! PostgreSQL side of an organization's virus-scan switch
//! (`storage.tenant_antivirus_settings`, migration
//! `20261221000000_upload_virus_scan.sql`).
//!
//! The table is tenant-scoped: the row read or written is the calling
//! task's tenant's, chosen by row-level security and the `tenant_id`
//! column default. Neither statement names a tenant.

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::tenant_switch_ports::TenantSwitchPort;
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

pub struct AntivirusSettingPgRepository {
    pool: Arc<PgPool>,
}

impl AntivirusSettingPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    fn map_err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend(
                "AntivirusSetting",
                format!("Database unavailable: {e}"),
            );
        }
        DomainError::database_error(format!("antivirus setting {what}: {e}"))
    }
}

#[async_trait]
impl TenantSwitchPort for AntivirusSettingPgRepository {
    async fn get(&self) -> Result<Option<bool>, DomainError> {
        let row: Option<(Option<bool>,)> = sqlx::query_as(
            "SELECT enabled FROM storage.tenant_antivirus_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read", e))?;
        Ok(row.and_then(|(enabled,)| enabled))
    }

    async fn set(&self, enabled: bool, updated_by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO storage.tenant_antivirus_settings (enabled, updated_by)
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
        .map_err(|e| Self::map_err("write", e))?;
        Ok(())
    }
}
