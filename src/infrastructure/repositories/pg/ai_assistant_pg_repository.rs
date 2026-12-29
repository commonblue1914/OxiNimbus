//! The built-in assistant's settings in PostgreSQL: one row per
//! organization, under row-level security.
//!
//! Design: `docs/architecture/ai-assistant.md`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::ai_assistant_ports::{
    AiAssistantChoice, AiAssistantSettingsPort, AiProtectedFiles, ApiStyle, KeyChange,
    StoredAiAssistantChoice,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

fn map_err(what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend(
            "AiAssistantSettings",
            format!("Database unavailable: {e}"),
        );
    }
    DomainError::database_error(format!("AiAssistantSettings {what}: {e}"))
}

pub struct AiAssistantSettingsPgRepository {
    pool: Arc<PgPool>,
}

impl AiAssistantSettingsPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AiAssistantSettingsPort for AiAssistantSettingsPgRepository {
    async fn get(&self) -> Result<Option<StoredAiAssistantChoice>, DomainError> {
        type Row = (
            bool,
            String,
            String,
            String,
            Option<Vec<u8>>,
            String,
            Option<Uuid>,
            DateTime<Utc>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT enabled, api_style, base_url, model, api_key_sealed, protected_files,
                    updated_by, updated_at
               FROM storage.tenant_ai_assistant_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("read", e))?;
        Ok(row.map(
            |(enabled, style, base_url, model, api_key_sealed, files, updated_by, updated_at)| {
                // The columns' CHECKs admit nothing else. If they ever
                // did: an exchange nobody knows is no assistant, and the
                // careful value for files.
                let api_style = ApiStyle::parse(&style);
                StoredAiAssistantChoice {
                    choice: AiAssistantChoice {
                        enabled: enabled && api_style.is_some(),
                        api_style: api_style.unwrap_or(ApiStyle::Openai),
                        base_url,
                        model,
                        protected_files: AiProtectedFiles::parse(&files)
                            .unwrap_or(AiProtectedFiles::Block),
                    },
                    api_key_sealed,
                    updated_by,
                    updated_at,
                }
            },
        ))
    }

    async fn set(
        &self,
        choice: &AiAssistantChoice,
        key: KeyChange,
        updated_by: Uuid,
    ) -> Result<(), DomainError> {
        // `$6`: whether the key column is written at all; `$7`: with what.
        let (write_key, sealed) = match key {
            KeyChange::Keep => (false, None),
            KeyChange::Clear => (true, None),
            KeyChange::Set(sealed) => (true, Some(sealed)),
        };
        sqlx::query(
            "INSERT INTO storage.tenant_ai_assistant_settings
                    (enabled, api_style, base_url, model, protected_files, api_key_sealed,
                     updated_by)
             VALUES ($1, $2, $3, $4, $5, $7, $8)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled         = EXCLUDED.enabled,
                    api_style       = EXCLUDED.api_style,
                    base_url        = EXCLUDED.base_url,
                    model           = EXCLUDED.model,
                    protected_files = EXCLUDED.protected_files,
                    api_key_sealed  = CASE WHEN $6 THEN EXCLUDED.api_key_sealed
                                           ELSE storage.tenant_ai_assistant_settings.api_key_sealed
                                      END,
                    updated_by      = EXCLUDED.updated_by,
                    updated_at      = now()",
        )
        .bind(choice.enabled)
        .bind(choice.api_style.as_str())
        .bind(&choice.base_url)
        .bind(&choice.model)
        .bind(choice.protected_files.as_str())
        .bind(write_key)
        .bind(sealed)
        .bind(updated_by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| map_err("write", e))
    }
}
