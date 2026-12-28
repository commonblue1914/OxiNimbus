//! PostgreSQL store for the AI connector: what each organization allows
//! (`storage.tenant_ai_connector_settings`) and the connections of its
//! people with their tokens and sign-in codes (`auth.ai_connections`,
//! `auth.ai_connection_tokens`, `auth.ai_sign_in_codes`), all under
//! row-level security.
//!
//! Secrets are looked up by their SHA-256. Redeeming a code and renewing a
//! token lock the row they use up, so of two requests with the same one
//! the second sees what the first did.
//!
//! Lock order: the connection before its tokens, as deleting a connection
//! takes them. A used code is the exception (it is found before its
//! connection), so whatever ends a connection runs again when PostgreSQL
//! breaks a deadlock: "Disconnect" must not fail because the app was just
//! then asking for something.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::application::ports::ai_connector_ports::{
    ACCESS_LIFETIME, AiConnection, AiConnectionKind, AiConnectionStorePort, AiConnectorChoice,
    AiConnectorSettingsPort, AiNetwork, AiProtectedFiles, CODE_LIFETIME, CodeClaim, ENDED_KEPT,
    GrantRefusal, IDLE_LIFETIME, MAX_CONNECTIONS, NewSignInCode, NewTokens, PresentedConnection,
    SecretHash, StoredAiConnectorChoice, StoredCode, StoredRefresh, code_step, refresh_step,
};
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::pg_error;
use crate::infrastructure::repositories::pg::transaction_utils::retry_on_deadlock;

fn map_err(entity: &'static str, what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend(entity, format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("{entity} {what}: {e}"))
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

pub struct AiConnectorSettingsPgRepository {
    pool: Arc<PgPool>,
}

impl AiConnectorSettingsPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AiConnectorSettingsPort for AiConnectorSettingsPgRepository {
    async fn get(&self) -> Result<Option<StoredAiConnectorChoice>, DomainError> {
        type Row = (
            bool,
            bool,
            String,
            String,
            Vec<String>,
            Option<Uuid>,
            DateTime<Utc>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT enabled, personal_keys, protected_files, network, allowed_apps,
                    updated_by, updated_at
               FROM storage.tenant_ai_connector_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("AiConnectorSettings", "read", e))?;
        Ok(row.map(
            |(enabled, personal_keys, files, network, allowed_apps, updated_by, updated_at)| {
                StoredAiConnectorChoice {
                    choice: AiConnectorChoice {
                        enabled,
                        personal_keys,
                        // The columns' CHECKs admit nothing else; if they
                        // ever did, the careful value applies.
                        protected_files: AiProtectedFiles::parse(&files)
                            .unwrap_or(AiProtectedFiles::Block),
                        network: AiNetwork::parse(&network).unwrap_or(AiNetwork::Follow),
                        allowed_apps,
                    },
                    updated_by,
                    updated_at,
                }
            },
        ))
    }

    async fn set(&self, choice: &AiConnectorChoice, updated_by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO storage.tenant_ai_connector_settings
                    (enabled, personal_keys, protected_files, network, allowed_apps, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled         = EXCLUDED.enabled,
                    personal_keys   = EXCLUDED.personal_keys,
                    protected_files = EXCLUDED.protected_files,
                    network         = EXCLUDED.network,
                    allowed_apps    = EXCLUDED.allowed_apps,
                    updated_by      = EXCLUDED.updated_by,
                    updated_at      = now()",
        )
        .bind(choice.enabled)
        .bind(choice.personal_keys)
        .bind(choice.protected_files.as_str())
        .bind(choice.network.as_str())
        .bind(&choice.allowed_apps)
        .bind(updated_by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| map_err("AiConnectorSettings", "write", e))
    }
}

/// A connection as [`CONNECTION_COLUMNS`] selects it.
#[derive(sqlx::FromRow)]
struct ConnectionRow {
    id: Uuid,
    user_id: Uuid,
    kind: String,
    name: String,
    app_host: Option<String>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
}

const CONNECTION_COLUMNS: &str = "c.id, c.user_id, c.kind, c.name, c.app_host, \
     c.created_at, c.last_used_at, c.expires_at";

/// Whether connection `c` has run out, or lay unused for the idle lifetime
/// (bound at `$2`). For `find` and the list alike, so that what no longer
/// opens the door is not shown as connected.
const CONNECTION_ENDED: &str = "(COALESCE(c.expires_at <= now(), false) \
     OR COALESCE(c.last_used_at, c.created_at) < now() - make_interval(secs => $2))";

impl From<ConnectionRow> for AiConnection {
    fn from(row: ConnectionRow) -> Self {
        Self {
            id: row.id,
            user_id: row.user_id,
            // The column's CHECK admits nothing else.
            kind: if row.kind == AiConnectionKind::Key.as_str() {
                AiConnectionKind::Key
            } else {
                AiConnectionKind::App
            },
            name: row.name,
            app_host: row.app_host,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            expires_at: row.expires_at,
        }
    }
}

pub struct AiConnectionPgRepository {
    pool: Arc<PgPool>,
}

fn err(what: &'static str) -> impl Fn(sqlx::Error) -> DomainError {
    move |e| map_err("AiConnection", what, e)
}

impl AiConnectionPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    /// Whether the person may have one more. Holds the person's row until
    /// the transaction ends, so that two at once cannot both be the last.
    async fn has_room(conn: &mut PgConnection, user_id: Uuid) -> Result<bool, DomainError> {
        sqlx::query("SELECT 1 FROM auth.users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(user_id)
            .execute(&mut *conn)
            .await
            .map_err(err("lock account"))?;
        let have: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM auth.ai_connections c
              WHERE c.user_id = $1 AND NOT {CONNECTION_ENDED}"
        ))
        .bind(user_id)
        .bind(secs(IDLE_LIFETIME))
        .fetch_one(&mut *conn)
        .await
        .map_err(err("count"))?;
        Ok(have < MAX_CONNECTIONS)
    }

    async fn add_tokens(
        conn: &mut PgConnection,
        connection_id: Uuid,
        tokens: NewTokens,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO auth.ai_connection_tokens (token_hash, connection_id, kind, expires_at)
             VALUES ($1, $3, 'access',  now() + make_interval(secs => $4)),
                    ($2, $3, 'refresh', now() + make_interval(secs => $5))",
        )
        .bind(tokens.access.as_slice())
        .bind(tokens.refresh.as_slice())
        .bind(connection_id)
        .bind(secs(ACCESS_LIFETIME))
        .bind(secs(IDLE_LIFETIME))
        .execute(conn)
        .await
        .map(|_| ())
        .map_err(err("add tokens"))
    }

    async fn end(conn: &mut PgConnection, connection_id: Uuid) -> Result<(), DomainError> {
        sqlx::query("DELETE FROM auth.ai_connections WHERE id = $1")
            .bind(connection_id)
            .execute(conn)
            .await
            .map(|_| ())
            .map_err(err("end"))
    }
}

#[async_trait]
impl AiConnectionStorePort for AiConnectionPgRepository {
    async fn list(&self, user_id: Uuid) -> Result<Vec<AiConnection>, DomainError> {
        let rows: Vec<ConnectionRow> = sqlx::query_as(&format!(
            "SELECT {CONNECTION_COLUMNS} FROM auth.ai_connections c
              WHERE c.user_id = $1 AND NOT {CONNECTION_ENDED}
              ORDER BY c.created_at DESC, c.id"
        ))
        .bind(user_id)
        .bind(secs(IDLE_LIFETIME))
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(err("list"))?;
        Ok(rows.into_iter().map(AiConnection::from).collect())
    }

    async fn create_key(
        &self,
        user_id: Uuid,
        name: &str,
        key: SecretHash,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<Option<AiConnection>, DomainError> {
        let mut tx = self.pool.begin().await.map_err(err("begin"))?;
        if !Self::has_room(&mut tx, user_id).await? {
            return Ok(None);
        }
        let row: ConnectionRow = sqlx::query_as(&format!(
            "INSERT INTO auth.ai_connections AS c (user_id, kind, name, expires_at)
             VALUES ($1, 'key', $2, $3)
             RETURNING {CONNECTION_COLUMNS}"
        ))
        .bind(user_id)
        .bind(name)
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(err("create key"))?;
        sqlx::query(
            "INSERT INTO auth.ai_connection_tokens (token_hash, connection_id, kind)
             VALUES ($1, $2, 'key')",
        )
        .bind(key.as_slice())
        .bind(row.id)
        .execute(&mut *tx)
        .await
        .map_err(err("store key"))?;
        tx.commit().await.map_err(err("commit"))?;
        Ok(Some(row.into()))
    }

    async fn find(&self, token: SecretHash) -> Result<Option<PresentedConnection>, DomainError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            connection: ConnectionRow,
            expired: bool,
        }
        let row: Option<Row> = sqlx::query_as(&format!(
            "SELECT {CONNECTION_COLUMNS},
                    (COALESCE(t.expires_at <= now(), false) OR {CONNECTION_ENDED}) AS expired
               FROM auth.ai_connection_tokens t
               JOIN auth.ai_connections c ON c.id = t.connection_id
              WHERE t.token_hash = $1 AND t.kind IN ('key', 'access')"
        ))
        .bind(token.as_slice())
        .bind(secs(IDLE_LIFETIME))
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(err("find"))?;
        Ok(row.map(|r| PresentedConnection {
            connection: r.connection.into(),
            expired: r.expired,
        }))
    }

    async fn touch(&self, connection_id: Uuid) -> Result<(), DomainError> {
        sqlx::query("UPDATE auth.ai_connections SET last_used_at = now() WHERE id = $1")
            .bind(connection_id)
            .execute(self.pool.as_ref())
            .await
            .map(|_| ())
            .map_err(err("touch"))
    }

    async fn delete(&self, user_id: Uuid, connection_id: Uuid) -> Result<bool, DomainError> {
        let done = retry_on_deadlock("ai_connections.delete", || {
            sqlx::query("DELETE FROM auth.ai_connections WHERE id = $1 AND user_id = $2")
                .bind(connection_id)
                .bind(user_id)
                .execute(self.pool.as_ref())
        })
        .await
        .map_err(err("delete"))?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete_all_of(&self, user_id: Uuid) -> Result<u64, DomainError> {
        retry_on_deadlock("ai_connections.delete_all_of", || async {
            let mut tx = self.pool.begin().await?;
            // A code that was not redeemed yet would become a connection a
            // moment later.
            sqlx::query("DELETE FROM auth.ai_sign_in_codes WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            let done = sqlx::query("DELETE FROM auth.ai_connections WHERE user_id = $1")
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(done.rows_affected())
        })
        .await
        .map_err(err("delete all"))
    }

    async fn store_code(&self, code: &NewSignInCode) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO auth.ai_sign_in_codes
                    (code_hash, user_id, client_id, client_name, app_host, redirect_uri,
                     code_challenge, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8))",
        )
        .bind(code.code.as_slice())
        .bind(code.user_id)
        .bind(&code.client_id)
        .bind(&code.client_name)
        .bind(&code.app_host)
        .bind(&code.redirect_uri)
        .bind(&code.code_challenge)
        .bind(secs(CODE_LIFETIME))
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(err("store code"))
    }

    async fn holder_of_code(
        &self,
        code: SecretHash,
    ) -> Result<Option<(Uuid, DateTime<Utc>)>, DomainError> {
        sqlx::query_as("SELECT user_id, created_at FROM auth.ai_sign_in_codes WHERE code_hash = $1")
            .bind(code.as_slice())
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(err("read code"))
    }

    async fn holder_of_refresh(
        &self,
        token: SecretHash,
    ) -> Result<Option<(Uuid, DateTime<Utc>)>, DomainError> {
        sqlx::query_as(
            "SELECT c.user_id, c.created_at
               FROM auth.ai_connection_tokens t
               JOIN auth.ai_connections c ON c.id = t.connection_id
              WHERE t.token_hash = $1 AND t.kind = 'refresh'",
        )
        .bind(token.as_slice())
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(err("read refresh"))
    }

    async fn redeem_code(
        &self,
        claim: &CodeClaim,
        tokens: NewTokens,
    ) -> Result<Result<AiConnection, GrantRefusal>, DomainError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            user_id: Uuid,
            client_id: String,
            client_name: String,
            app_host: String,
            redirect_uri: String,
            code_challenge: String,
            expired: bool,
            used: bool,
            connection_id: Option<Uuid>,
        }
        let mut tx = self.pool.begin().await.map_err(err("begin"))?;
        let row: Option<Row> = sqlx::query_as(
            "SELECT user_id, client_id, client_name, app_host, redirect_uri, code_challenge,
                    expires_at <= clock_timestamp() AS expired,
                    used_at IS NOT NULL AS used, connection_id
               FROM auth.ai_sign_in_codes
              WHERE code_hash = $1
                FOR UPDATE",
        )
        .bind(claim.code.as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(err("lock code"))?;
        let Some(row) = row else {
            return Ok(Err(GrantRefusal::Unknown));
        };
        let stored = StoredCode {
            client_id: row.client_id,
            redirect_uri: row.redirect_uri,
            code_challenge: row.code_challenge,
            expired: row.expired,
            used: row.used,
        };
        if let Err(refusal) = code_step(&stored, claim) {
            if refusal == GrantRefusal::Reused
                && let Some(connection_id) = row.connection_id
            {
                Self::end(&mut tx, connection_id).await?;
                tx.commit().await.map_err(err("commit"))?;
            }
            return Ok(Err(refusal));
        }
        if !Self::has_room(&mut tx, row.user_id).await? {
            return Ok(Err(GrantRefusal::TooMany));
        }
        let connection: ConnectionRow = sqlx::query_as(&format!(
            "INSERT INTO auth.ai_connections AS c (user_id, kind, name, client_id, app_host)
             VALUES ($1, 'app', $2, $3, $4)
             RETURNING {CONNECTION_COLUMNS}"
        ))
        .bind(row.user_id)
        .bind(&row.client_name)
        .bind(&stored.client_id)
        .bind(&row.app_host)
        .fetch_one(&mut *tx)
        .await
        .map_err(err("create"))?;
        Self::add_tokens(&mut tx, connection.id, tokens).await?;
        sqlx::query(
            "UPDATE auth.ai_sign_in_codes SET used_at = now(), connection_id = $2
              WHERE code_hash = $1",
        )
        .bind(claim.code.as_slice())
        .bind(connection.id)
        .execute(&mut *tx)
        .await
        .map_err(err("use code"))?;
        tx.commit().await.map_err(err("commit"))?;
        Ok(Ok(connection.into()))
    }

    async fn renew(
        &self,
        refresh: SecretHash,
        client_id: Option<String>,
        tokens: NewTokens,
    ) -> Result<Result<AiConnection, GrantRefusal>, DomainError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            connection: ConnectionRow,
            client_id: Option<String>,
            token_expired: bool,
            used_secs: Option<f64>,
        }
        let mut tx = self.pool.begin().await.map_err(err("begin"))?;
        // The connection first (see "Lock order" above).
        sqlx::query(
            "SELECT 1 FROM auth.ai_connections
              WHERE id = (SELECT connection_id FROM auth.ai_connection_tokens
                           WHERE token_hash = $1 AND kind = 'refresh')
                FOR NO KEY UPDATE",
        )
        .bind(refresh.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(err("lock connection"))?;
        let row: Option<Row> = sqlx::query_as(&format!(
            "SELECT {CONNECTION_COLUMNS}, c.client_id,
                    COALESCE(t.expires_at <= clock_timestamp(), false) AS token_expired,
                    EXTRACT(EPOCH FROM clock_timestamp() - t.used_at)::float8 AS used_secs
               FROM auth.ai_connection_tokens t
               JOIN auth.ai_connections c ON c.id = t.connection_id
              WHERE t.token_hash = $1 AND t.kind = 'refresh'
                FOR UPDATE OF t"
        ))
        .bind(refresh.as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(err("lock refresh"))?;
        let Some(row) = row else {
            return Ok(Err(GrantRefusal::Unknown));
        };
        let connection_id = row.connection.id;
        let stored = StoredRefresh {
            client_id: row.client_id.unwrap_or_default(),
            expired: row.token_expired,
            used_for: row
                .used_secs
                .map(|s| Duration::try_from_secs_f64(s).unwrap_or_default()),
        };
        if let Err(refusal) = refresh_step(&stored, client_id.as_deref()) {
            if refusal == GrantRefusal::Reused {
                Self::end(&mut tx, connection_id).await?;
                tx.commit().await.map_err(err("commit"))?;
            }
            return Ok(Err(refusal));
        }
        // COALESCE: a retry must not move the start of the window.
        sqlx::query(
            "UPDATE auth.ai_connection_tokens
                SET used_at = COALESCE(used_at, clock_timestamp())
              WHERE token_hash = $1",
        )
        .bind(refresh.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(err("use refresh"))?;
        Self::add_tokens(&mut tx, connection_id, tokens).await?;
        // Renewing is use, also for an app that only keeps its access warm.
        sqlx::query("UPDATE auth.ai_connections SET last_used_at = now() WHERE id = $1")
            .bind(connection_id)
            .execute(&mut *tx)
            .await
            .map_err(err("touch"))?;
        tx.commit().await.map_err(err("commit"))?;
        Ok(Ok(row.connection.into()))
    }

    async fn revoke(&self, token: SecretHash) -> Result<Option<AiConnection>, DomainError> {
        let sql = format!(
            "DELETE FROM auth.ai_connections c
              USING auth.ai_connection_tokens t
              WHERE t.token_hash = $1 AND t.kind IN ('access', 'refresh')
                AND c.id = t.connection_id
          RETURNING {CONNECTION_COLUMNS}"
        );
        let row: Option<ConnectionRow> = retry_on_deadlock("ai_connections.revoke", || {
            sqlx::query_as(&sql)
                .bind(token.as_slice())
                .fetch_optional(self.pool.as_ref())
        })
        .await
        .map_err(err("revoke"))?;
        Ok(row.map(AiConnection::from))
    }

    async fn purge(&self) -> Result<u64, DomainError> {
        // Each statement by itself, and again when it lost against a
        // disconnect that was removing the same rows from the other end.
        let codes = retry_on_deadlock("ai_connections.purge_codes", || {
            sqlx::query("DELETE FROM auth.ai_sign_in_codes WHERE expires_at < now()")
                .execute(self.pool.as_ref())
        })
        .await
        .map_err(err("purge codes"))?;
        let connections = retry_on_deadlock("ai_connections.purge_connections", || {
            sqlx::query(
                "DELETE FROM auth.ai_connections
                  WHERE expires_at < now() - make_interval(secs => $1)
                     OR COALESCE(last_used_at, created_at)
                        < now() - make_interval(secs => $1) - make_interval(secs => $2)",
            )
            .bind(secs(ENDED_KEPT))
            .bind(secs(IDLE_LIFETIME))
            .execute(self.pool.as_ref())
        })
        .await
        .map_err(err("purge connections"))?;
        let tokens = retry_on_deadlock("ai_connections.purge_tokens", || {
            sqlx::query(
                "DELETE FROM auth.ai_connection_tokens
                  WHERE expires_at < now() - make_interval(secs => $1)",
            )
            .bind(secs(ENDED_KEPT))
            .execute(self.pool.as_ref())
        })
        .await
        .map_err(err("purge tokens"))?;
        Ok(codes.rows_affected() + connections.rows_affected() + tokens.rows_affected())
    }
}

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! What a code and a refresh token promise, against the database's
    //! clock and row locks. The rules themselves are unit-tested on
    //! `code_step` and `refresh_step`. Tenant isolation of the tables is
    //! pinned by the multi-tenant gate (`tests/multitenant/`), which
    //! connects as the role the policies bind.
    use sqlx::postgres::PgPoolOptions;

    use super::*;
    use crate::integration_test_support::{ensure_clean_test_db, seeded_drive, test_db_url};

    struct World {
        pool: Arc<PgPool>,
        store: AiConnectionPgRepository,
        user: Uuid,
    }

    fn secret() -> SecretHash {
        let mut h = [0; 32];
        h[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        h[16..].copy_from_slice(Uuid::new_v4().as_bytes());
        h
    }

    fn tokens() -> NewTokens {
        NewTokens {
            access: secret(),
            refresh: secret(),
        }
    }

    impl World {
        async fn new() -> Self {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(&test_db_url())
                .await
                .expect("connect to test DB — run tests/common/spawn-db.sh first");
            ensure_clean_test_db(&pool).await;
            let user: Uuid = sqlx::query_scalar(
                "INSERT INTO auth.users (username, email, role)
                 VALUES ($1, $1 || '@example.invalid', 'user') RETURNING id",
            )
            .bind(format!("rust-test-ai-{}", Uuid::new_v4().simple()))
            .fetch_one(&pool)
            .await
            .expect("seed user");
            let pool = Arc::new(pool);
            Self {
                store: AiConnectionPgRepository::new(pool.clone()),
                pool,
                user,
            }
        }

        fn code(&self) -> NewSignInCode {
            NewSignInCode {
                code: secret(),
                user_id: self.user,
                client_id: "client".into(),
                client_name: "An app".into(),
                app_host: "app.example".into(),
                redirect_uri: "https://app.example/cb".into(),
                code_challenge: "challenge".into(),
            }
        }

        async fn connected(&self) -> (AiConnection, NewTokens, CodeClaim) {
            let code = self.code();
            self.store.store_code(&code).await.unwrap();
            let claim = claim_of(&code);
            let first = tokens();
            let connection = self
                .store
                .redeem_code(&claim, first)
                .await
                .unwrap()
                .expect("redeemed");
            (connection, first, claim)
        }

        async fn opens(&self, token: SecretHash) -> Option<bool> {
            self.store.find(token).await.unwrap().map(|p| !p.expired)
        }

        async fn done(self) {
            sqlx::query("DELETE FROM auth.users WHERE id = $1")
                .bind(self.user)
                .execute(self.pool.as_ref())
                .await
                .expect("cleanup");
        }
    }

    fn claim_of(code: &NewSignInCode) -> CodeClaim {
        CodeClaim {
            code: code.code,
            client_id: code.client_id.clone(),
            redirect_uri: Some(code.redirect_uri.clone()),
            code_challenge: code.code_challenge.clone(),
        }
    }

    #[tokio::test]
    async fn a_code_used_twice_ends_the_connection_it_started() {
        let w = World::new().await;
        let (_, first, claim) = w.connected().await;
        assert_eq!(w.opens(first.access).await, Some(true));
        // A refresh token does not open the door.
        assert_eq!(w.opens(first.refresh).await, None);

        let again = w.store.redeem_code(&claim, tokens()).await.unwrap();
        assert_eq!(again, Err(GrantRefusal::Reused));
        assert_eq!(w.opens(first.access).await, None);
        w.done().await;
    }

    #[tokio::test]
    async fn two_redeemers_at_once_do_not_both_get_tokens() {
        let w = World::new().await;
        let code = w.code();
        w.store.store_code(&code).await.unwrap();
        let claim = claim_of(&code);
        let (a, b) = tokio::join!(
            w.store.redeem_code(&claim, tokens()),
            w.store.redeem_code(&claim, tokens())
        );
        let won = [a.unwrap(), b.unwrap()]
            .iter()
            .filter(|r| r.is_ok())
            .count();
        assert_eq!(won, 1);
        // ...and the second try ended it, as any second use does.
        assert!(w.store.list(w.user).await.unwrap().is_empty());
        w.done().await;
    }

    #[tokio::test]
    async fn a_refresh_token_is_renewed_once_and_betrays_a_thief() {
        let w = World::new().await;
        let (connection, first, _) = w.connected().await;

        let second = tokens();
        let renewed = w.store.renew(first.refresh, None, second).await.unwrap();
        assert_eq!(renewed.unwrap().id, connection.id);
        assert_eq!(w.opens(second.access).await, Some(true));

        // The app lost that answer and asks again at once.
        let retry = w.store.renew(first.refresh, None, tokens()).await.unwrap();
        assert!(retry.is_ok());

        // Much later, somebody presents the first one once more.
        sqlx::query(
            "UPDATE auth.ai_connection_tokens SET used_at = now() - interval '2 minutes'
              WHERE token_hash = $1",
        )
        .bind(first.refresh.as_slice())
        .execute(w.pool.as_ref())
        .await
        .unwrap();
        // Not knowing the client is not enough to end it for the app.
        let wrong = Some("someone else".to_string());
        assert_eq!(
            w.store.renew(first.refresh, wrong, tokens()).await.unwrap(),
            Err(GrantRefusal::Mismatch)
        );
        assert_eq!(w.opens(second.access).await, Some(true));
        assert_eq!(
            w.store.renew(first.refresh, None, tokens()).await.unwrap(),
            Err(GrantRefusal::Reused)
        );
        assert_eq!(w.opens(second.access).await, None);
        w.done().await;
    }

    #[tokio::test]
    async fn nobody_has_more_connections_than_allowed() {
        let w = World::new().await;
        sqlx::query(
            "INSERT INTO auth.ai_connections (user_id, kind, name)
             SELECT $1, 'key', 'k' || n FROM generate_series(1, $2) AS n",
        )
        .bind(w.user)
        .bind(MAX_CONNECTIONS - 1)
        .execute(w.pool.as_ref())
        .await
        .unwrap();
        let last = w.store.create_key(w.user, "last", secret(), None).await;
        assert!(last.unwrap().is_some());
        let more = w.store.create_key(w.user, "more", secret(), None).await;
        assert!(more.unwrap().is_none());

        let code = w.code();
        w.store.store_code(&code).await.unwrap();
        assert_eq!(
            w.store
                .redeem_code(&claim_of(&code), tokens())
                .await
                .unwrap(),
            Err(GrantRefusal::TooMany)
        );
        w.done().await;
    }

    impl World {
        async fn set(&self, sql: &str, id: Uuid) {
            sqlx::query(sql)
                .bind(id)
                .execute(self.pool.as_ref())
                .await
                .unwrap();
        }

        async fn listed(&self) -> Vec<Uuid> {
            let left = self.store.list(self.user).await.unwrap();
            left.iter().map(|c| c.id).collect()
        }
    }

    #[tokio::test]
    async fn what_ran_out_or_lies_unused_opens_nothing_and_goes_a_week_later() {
        let w = World::new().await;
        let (ended, idle) = (secret(), secret());
        let soon = Utc::now() + chrono::Duration::hours(1);
        let key = |name, key, ends| w.store.create_key(w.user, name, key, ends);
        let ended_id = key("ends", ended, Some(soon)).await.unwrap().unwrap().id;
        // A key without an end date: only disuse ends it.
        let idle_id = key("idle", idle, None).await.unwrap().unwrap().id;
        let (kept, _, _) = w.connected().await;
        assert_eq!(w.opens(ended).await, Some(true));
        assert_eq!(w.opens(idle).await, Some(true));

        w.set(
            "UPDATE auth.ai_connections SET expires_at = now() - interval '1 second'
              WHERE id = $1",
            ended_id,
        )
        .await;
        w.set(
            "UPDATE auth.ai_connections SET created_at = now() - interval '91 days'
              WHERE id = $1",
            idle_id,
        )
        .await;
        // An idle key kept opening the door until the clean-up came by.
        // Now neither does, and for a week the audit log can say why.
        for _ in 0..2 {
            assert_eq!(w.opens(ended).await, Some(false));
            assert_eq!(w.opens(idle).await, Some(false));
            assert_eq!(w.listed().await, [kept.id]);
            w.store.purge().await.unwrap();
        }

        w.set(
            "UPDATE auth.ai_connections SET expires_at = now() - interval '8 days'
              WHERE id = $1",
            ended_id,
        )
        .await;
        w.set(
            "UPDATE auth.ai_connections SET created_at = now() - interval '98 days'
              WHERE id = $1",
            idle_id,
        )
        .await;
        w.store.purge().await.unwrap();
        assert_eq!(w.opens(ended).await, None);
        assert_eq!(w.opens(idle).await, None);
        assert_eq!(w.listed().await, [kept.id]);
        w.done().await;
    }

    #[tokio::test]
    async fn a_thief_is_betrayed_also_by_an_app_that_comes_back_late() {
        // Used tokens were forgotten after a week: an app back from a
        // longer break was merely "unknown", and whoever had used its
        // token in the meantime kept the connection.
        let w = World::new().await;
        let (_, first, _) = w.connected().await;
        let thief = tokens();
        w.store
            .renew(first.refresh, None, thief)
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "UPDATE auth.ai_connection_tokens SET used_at = now() - interval '40 days'
              WHERE token_hash = $1",
        )
        .bind(first.refresh.as_slice())
        .execute(w.pool.as_ref())
        .await
        .unwrap();

        w.store.purge().await.unwrap();
        assert_eq!(
            w.store.renew(first.refresh, None, tokens()).await.unwrap(),
            Err(GrantRefusal::Reused)
        );
        assert_eq!(w.opens(thief.access).await, None);
        w.done().await;
    }

    #[tokio::test]
    async fn disconnecting_while_the_app_renews_does_not_deadlock() {
        // Renewing locked the token and then the connection, disconnecting
        // the other way round: PostgreSQL ended one of them.
        let w = World::new().await;
        for _ in 0..25 {
            let (connection, first, _) = w.connected().await;
            let (renewed, deleted) = tokio::join!(
                w.store.renew(first.refresh, None, tokens()),
                w.store.delete(w.user, connection.id)
            );
            renewed.expect("no database error for the app").ok();
            assert!(deleted.expect("no database error for the person"));
            assert_eq!(w.listed().await, Vec::<Uuid>::new());
        }
        w.done().await;
    }

    #[tokio::test]
    async fn ending_all_also_ends_a_sign_in_under_way() {
        let w = World::new().await;
        w.connected().await;
        let code = w.code();
        w.store.store_code(&code).await.unwrap();
        assert_eq!(w.store.delete_all_of(w.user).await.unwrap(), 1);
        assert_eq!(
            w.store
                .redeem_code(&claim_of(&code), tokens())
                .await
                .unwrap(),
            Err(GrantRefusal::Unknown)
        );
        w.done().await;
    }

    #[tokio::test]
    async fn an_app_can_give_up_its_access_with_either_token() {
        let w = World::new().await;
        for pick in [|t: NewTokens| t.access, |t: NewTokens| t.refresh] {
            let (connection, first, _) = w.connected().await;
            let ended = w.store.revoke(pick(first)).await.unwrap();
            assert_eq!(ended.map(|c| c.id), Some(connection.id));
            assert_eq!(w.opens(first.access).await, None);
        }
        // A connection key is the person's to end, not the app's.
        let key = secret();
        w.store.create_key(w.user, "k", key, None).await.unwrap();
        assert_eq!(w.store.revoke(key).await.unwrap(), None);
        w.done().await;
    }
}
