//! PostgreSQL store for vault keys (`auth.vault_keys`,
//! `auth.vault_key_wraps`), under row-level security.
//!
//! Every byte string is opaque here: made and wrapped in the browser,
//! stored as given. See `application/ports/vault_key_ports.rs`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::vault_key_ports::{
    ReplaceWrap, StoredVaultKeyWrap, StoredVaultKeys, VaultKeyRepository, VaultKeySet,
    VaultKeyWrap, WrapKdf, WrapMethod,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;

fn map_err(what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend("VaultKeys", format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("VaultKeys {what}: {e}"))
}

/// A stored row the CHECK constraints should have made impossible. An
/// error, never a guess: a wrap read with the wrong stretching would only
/// fail to open, but a method read wrongly could replace the wrong wrap.
fn corrupt(what: &str) -> DomainError {
    DomainError::internal_error(
        "VaultKeys",
        format!("stored vault key row is invalid: {what}"),
    )
}

fn kdf_columns(kdf: WrapKdf) -> (&'static str, Option<i32>, Option<i32>, Option<i32>) {
    match kdf {
        WrapKdf::Argon2id {
            memory_kib,
            iterations,
            parallelism,
        } => (
            "argon2id",
            Some(memory_kib as i32),
            Some(iterations as i32),
            Some(parallelism as i32),
        ),
        WrapKdf::HkdfSha256 => ("hkdf-sha256", None, None, None),
    }
}

pub struct VaultKeyPgRepository {
    pool: Arc<PgPool>,
}

impl VaultKeyPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

type WrapRow = (
    String,
    String,
    Option<i32>,
    Option<i32>,
    Option<i32>,
    Vec<u8>,
    Vec<u8>,
    DateTime<Utc>,
);

fn wrap_from_row(row: WrapRow) -> Result<StoredVaultKeyWrap, DomainError> {
    let (method, kdf, memory, iterations, parallelism, salt, wrapped_master, created_at) = row;
    let method = WrapMethod::parse(&method).ok_or_else(|| corrupt("method"))?;
    let kdf = match (kdf.as_str(), memory, iterations, parallelism) {
        ("argon2id", Some(m), Some(t), Some(p)) if m > 0 && t > 0 && p > 0 => WrapKdf::Argon2id {
            memory_kib: m as u32,
            iterations: t as u32,
            parallelism: p as u32,
        },
        ("hkdf-sha256", None, None, None) => WrapKdf::HkdfSha256,
        _ => return Err(corrupt("kdf")),
    };
    Ok(StoredVaultKeyWrap {
        wrap: VaultKeyWrap {
            method,
            kdf,
            salt,
            wrapped_master,
        },
        created_at,
    })
}

#[async_trait]
impl VaultKeyRepository for VaultKeyPgRepository {
    async fn get(&self, user_id: Uuid) -> Result<Option<StoredVaultKeys>, DomainError> {
        type SetRow = (
            i16,
            Vec<u8>,
            Vec<u8>,
            Vec<u8>,
            Vec<u8>,
            DateTime<Utc>,
            DateTime<Utc>,
        );
        let set: Option<SetRow> = sqlx::query_as(
            "SELECT format, kem_public, sig_public, key_proof, wrapped_private,
                    created_at, updated_at
               FROM auth.vault_keys
              WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("read", e))?;
        let Some((format, kem_public, sig_public, key_proof, wrapped_private, created, updated)) =
            set
        else {
            return Ok(None);
        };
        let rows: Vec<WrapRow> = sqlx::query_as(
            "SELECT method, kdf, kdf_memory_kib, kdf_iterations, kdf_parallelism,
                    salt, wrapped_master, created_at
               FROM auth.vault_key_wraps
              WHERE user_id = $1
              ORDER BY method",
        )
        .bind(user_id)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| map_err("read wraps", e))?;
        let wraps = rows
            .into_iter()
            .map(wrap_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(StoredVaultKeys {
            set: VaultKeySet {
                format,
                kem_public,
                sig_public,
                key_proof,
                wrapped_private,
            },
            wraps,
            created_at: created,
            updated_at: updated,
        }))
    }

    async fn exists(&self, user_id: Uuid) -> Result<bool, DomainError> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM auth.vault_keys WHERE user_id = $1)")
            .bind(user_id)
            .fetch_one(self.pool.as_ref())
            .await
            .map_err(|e| map_err("exists", e))
    }

    async fn create(
        &self,
        user_id: Uuid,
        set: &VaultKeySet,
        verifier_hash: &[u8; 32],
        wraps: &[VaultKeyWrap],
    ) -> Result<bool, DomainError> {
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        // DO NOTHING, never DO UPDATE: whatever was wrapped to an
        // existing set would be lost with it.
        let inserted = sqlx::query(
            "INSERT INTO auth.vault_keys
                    (user_id, format, kem_public, sig_public, key_proof,
                     wrapped_private, verifier_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(set.format)
        .bind(&set.kem_public)
        .bind(&set.sig_public)
        .bind(&set.key_proof)
        .bind(&set.wrapped_private)
        .bind(verifier_hash.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("create", e))?
        .rows_affected();
        if inserted == 0 {
            return Ok(false);
        }
        for wrap in wraps {
            let (kdf, memory, iterations, parallelism) = kdf_columns(wrap.kdf);
            sqlx::query(
                "INSERT INTO auth.vault_key_wraps
                        (user_id, method, kdf, kdf_memory_kib, kdf_iterations,
                         kdf_parallelism, salt, wrapped_master)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(user_id)
            .bind(wrap.method.as_str())
            .bind(kdf)
            .bind(memory)
            .bind(iterations)
            .bind(parallelism)
            .bind(&wrap.salt)
            .bind(&wrap.wrapped_master)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("create wrap", e))?;
        }
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(true)
    }

    async fn replace_wrap(
        &self,
        user_id: Uuid,
        verifier_hash: &[u8; 32],
        wrap: &VaultKeyWrap,
    ) -> Result<ReplaceWrap, DomainError> {
        let (kdf, memory, iterations, parallelism) = kdf_columns(wrap.kdf);
        let mut tx = self.pool.begin().await.map_err(|e| map_err("begin", e))?;
        // The row lock makes the verifier check and the write one step
        // against a concurrent replace.
        let stored: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT verifier_hash FROM auth.vault_keys WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| map_err("lock", e))?;
        let Some(stored) = stored else {
            return Ok(ReplaceWrap::NoKeys);
        };
        use subtle::ConstantTimeEq;
        if stored.len() != verifier_hash.len()
            || !bool::from(stored.as_slice().ct_eq(verifier_hash.as_slice()))
        {
            return Ok(ReplaceWrap::VerifierMismatch);
        }
        sqlx::query(
            "INSERT INTO auth.vault_key_wraps
                    (user_id, method, kdf, kdf_memory_kib, kdf_iterations,
                     kdf_parallelism, salt, wrapped_master)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (user_id, method) DO UPDATE SET
                    kdf             = EXCLUDED.kdf,
                    kdf_memory_kib  = EXCLUDED.kdf_memory_kib,
                    kdf_iterations  = EXCLUDED.kdf_iterations,
                    kdf_parallelism = EXCLUDED.kdf_parallelism,
                    salt            = EXCLUDED.salt,
                    wrapped_master  = EXCLUDED.wrapped_master,
                    created_at      = now()",
        )
        .bind(user_id)
        .bind(wrap.method.as_str())
        .bind(kdf)
        .bind(memory)
        .bind(iterations)
        .bind(parallelism)
        .bind(&wrap.salt)
        .bind(&wrap.wrapped_master)
        .execute(&mut *tx)
        .await
        .map_err(|e| map_err("replace wrap", e))?;
        sqlx::query("UPDATE auth.vault_keys SET updated_at = now() WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| map_err("touch", e))?;
        tx.commit().await.map_err(|e| map_err("commit", e))?;
        Ok(ReplaceWrap::Replaced)
    }
}
