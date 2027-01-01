use std::sync::Arc;
use uuid::Uuid;

use crate::application::dtos::settings_dto::{
    OidcSettingsDto, OidcTestResultDto, SaveOidcSettingsDto, TestOidcConnectionDto,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::common::config::OidcConfig;
use crate::common::errors::{DomainError, ErrorKind};
use crate::domain::repositories::settings_repository::SettingsRepository;
use crate::infrastructure::repositories::pg::SettingsPgRepository;
use crate::infrastructure::services::oidc_service::OidcService;

/// Env var → admin-panel field it pins.
const OIDC_ENV_FIELDS: [(&str, &str); 12] = [
    ("OXICLOUD_OIDC_ENABLED", "enabled"),
    ("OXICLOUD_OIDC_ISSUER_URL", "issuer_url"),
    ("OXICLOUD_OIDC_CLIENT_ID", "client_id"),
    ("OXICLOUD_OIDC_CLIENT_SECRET", "client_secret"),
    ("OXICLOUD_OIDC_SCOPES", "scopes"),
    ("OXICLOUD_OIDC_AUTO_PROVISION", "auto_provision"),
    (
        "OXICLOUD_OIDC_AUTO_LINK_EMAIL_MATCH",
        "auto_link_email_match",
    ),
    ("OXICLOUD_OIDC_ADMIN_GROUPS", "admin_groups"),
    ("OXICLOUD_OIDC_REQUIRED_GROUPS", "required_groups"),
    ("OXICLOUD_OIDC_GROUPS_CLAIM", "groups_claim"),
    (
        "OXICLOUD_OIDC_DISABLE_PASSWORD_LOGIN",
        "disable_password_login",
    ),
    ("OXICLOUD_OIDC_PROVIDER_NAME", "provider_name"),
];

/// Admin settings service — manages platform configuration in the database.
///
/// Configuration priority: **env vars > DB settings > defaults**.
/// Supports hot-reloading OIDC configuration without server restart.
pub struct AdminSettingsService {
    settings_repo: Arc<SettingsPgRepository>,
    env_oidc_config: OidcConfig,
    auth_app_service: Arc<AuthApplicationService>,
    server_base_url: String,
}

impl AdminSettingsService {
    pub fn new(
        settings_repo: Arc<SettingsPgRepository>,
        env_oidc_config: OidcConfig,
        auth_app_service: Arc<AuthApplicationService>,
        server_base_url: String,
    ) -> Self {
        Self {
            settings_repo,
            env_oidc_config,
            auth_app_service,
            server_base_url,
        }
    }

    /// Auto-generated OIDC callback URL
    fn callback_url(&self) -> String {
        let base = self.server_base_url.trim_end_matches('/');
        format!("{}/api/auth/oidc/callback", base)
    }

    /// Detect which OIDC fields are overridden by environment variables
    fn get_env_overrides(&self) -> Vec<String> {
        OIDC_ENV_FIELDS
            .iter()
            .filter(|(env_key, _)| std::env::var(env_key).is_ok())
            .map(|(_, field_name)| field_name.to_string())
            .collect()
    }

    /// Apply environment variable overrides on top of a config
    fn apply_env_overrides(&self, config: &mut OidcConfig) {
        let e = &self.env_oidc_config;
        if std::env::var("OXICLOUD_OIDC_ENABLED").is_ok() {
            config.enabled = e.enabled;
        }
        if std::env::var("OXICLOUD_OIDC_ISSUER_URL").is_ok() {
            config.issuer_url = e.issuer_url.clone();
        }
        if std::env::var("OXICLOUD_OIDC_CLIENT_ID").is_ok() {
            config.client_id = e.client_id.clone();
        }
        if std::env::var("OXICLOUD_OIDC_CLIENT_SECRET").is_ok() {
            config.client_secret = e.client_secret.clone();
        }
        if std::env::var("OXICLOUD_OIDC_SCOPES").is_ok() {
            config.scopes = e.scopes.clone();
        }
        if std::env::var("OXICLOUD_OIDC_REDIRECT_URI").is_ok() {
            config.redirect_uri = e.redirect_uri.clone();
        }
        if std::env::var("OXICLOUD_OIDC_FRONTEND_URL").is_ok() {
            config.frontend_url = e.frontend_url.clone();
        }
        if std::env::var("OXICLOUD_OIDC_AUTO_PROVISION").is_ok() {
            config.auto_provision = e.auto_provision;
        }
        if std::env::var("OXICLOUD_OIDC_AUTO_LINK_EMAIL_MATCH").is_ok() {
            config.auto_link_email_match = e.auto_link_email_match;
        }
        if std::env::var("OXICLOUD_OIDC_ADMIN_GROUPS").is_ok() {
            config.admin_groups = e.admin_groups.clone();
        }
        if std::env::var("OXICLOUD_OIDC_REQUIRED_GROUPS").is_ok() {
            config.required_groups = e.required_groups.clone();
        }
        if std::env::var("OXICLOUD_OIDC_GROUPS_CLAIM").is_ok() {
            config.groups_claim = e.groups_claim.clone();
        }
        if std::env::var("OXICLOUD_OIDC_DISABLE_PASSWORD_LOGIN").is_ok() {
            config.disable_password_login = e.disable_password_login;
        }
        if std::env::var("OXICLOUD_OIDC_PROVIDER_NAME").is_ok() {
            config.provider_name = e.provider_name.clone();
        }
    }

    /// Load the effective OIDC config: DB settings + env var overrides + defaults.
    pub async fn load_effective_oidc_config(&self) -> Result<OidcConfig, DomainError> {
        let db = self.settings_repo.get_by_category("oidc").await?;
        let d = OidcConfig::default();

        let mut config = OidcConfig {
            enabled: db
                .get("oidc.enabled")
                .and_then(|v| v.parse().ok())
                .unwrap_or(d.enabled),
            issuer_url: db.get("oidc.issuer_url").cloned().unwrap_or(d.issuer_url),
            client_id: db.get("oidc.client_id").cloned().unwrap_or(d.client_id),
            client_secret: db
                .get("oidc.client_secret")
                .cloned()
                .unwrap_or(d.client_secret),
            redirect_uri: self.callback_url(),
            scopes: db.get("oidc.scopes").cloned().unwrap_or(d.scopes),
            frontend_url: self.server_base_url.clone(),
            auto_provision: db
                .get("oidc.auto_provision")
                .and_then(|v| v.parse().ok())
                .unwrap_or(d.auto_provision),
            admin_groups: db
                .get("oidc.admin_groups")
                .cloned()
                .unwrap_or(d.admin_groups),
            required_groups: db
                .get("oidc.required_groups")
                .cloned()
                .unwrap_or(d.required_groups),
            // A blank claim name would read no groups at all, which with a
            // required group set refuses every sign-in; fall back to the
            // default instead, as the env parser does.
            groups_claim: db
                .get("oidc.groups_claim")
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or(d.groups_claim),
            disable_password_login: db
                .get("oidc.disable_password_login")
                .and_then(|v| v.parse().ok())
                .unwrap_or(d.disable_password_login),
            provider_name: db
                .get("oidc.provider_name")
                .cloned()
                .unwrap_or(d.provider_name),
            auto_link_email_match: db
                .get("oidc.auto_link_email_match")
                .and_then(|v| v.parse().ok())
                .unwrap_or(d.auto_link_email_match),
        };

        // Env vars override DB
        self.apply_env_overrides(&mut config);
        Ok(config)
    }

    /// Get OIDC settings for display in admin UI (secrets masked).
    pub async fn get_oidc_settings(&self) -> Result<OidcSettingsDto, DomainError> {
        let db = self.settings_repo.get_by_category("oidc").await?;

        let has_secret = db
            .get("oidc.client_secret")
            .map(|s| !s.is_empty())
            .unwrap_or(false)
            || std::env::var("OXICLOUD_OIDC_CLIENT_SECRET")
                .map(|s| !s.is_empty())
                .unwrap_or(false);

        // Load effective config with env var overrides applied
        let effective = self.load_effective_oidc_config().await?;

        // #117: redirect_uri may be a comma-separated list of origins. Show each
        // callback as its own entry so the admin registers them all in the IdP;
        // callback_url stays the primary for the single-origin UI. A parse error
        // can't reach here (startup refuses it), but fall back to the raw value.
        let callback_urls: Vec<String> = match effective.redirects() {
            Ok(list) => list.into_iter().map(|r| r.uri).collect(),
            Err(_) => vec![effective.redirect_uri.clone()],
        };
        let callback_url = callback_urls
            .first()
            .cloned()
            .unwrap_or_else(|| effective.redirect_uri.clone());

        Ok(OidcSettingsDto {
            enabled: effective.enabled,
            issuer_url: effective.issuer_url,
            client_id: effective.client_id,
            client_secret_set: has_secret,
            scopes: effective.scopes,
            auto_provision: effective.auto_provision,
            admin_groups: effective.admin_groups,
            required_groups: effective.required_groups,
            groups_claim: effective.groups_claim,
            disable_password_login: effective.disable_password_login,
            provider_name: effective.provider_name,
            callback_url,
            callback_urls,
            env_overrides: self.get_env_overrides(),
        })
    }

    /// First env var that pins a field `dto` tries to change. The env value
    /// always wins, so saving it would succeed and change nothing (#251).
    fn env_locked_conflict(&self, dto: &SaveOidcSettingsDto) -> Option<&'static str> {
        let e = &self.env_oidc_config;
        let locked = self.get_env_overrides();
        let text =
            |v: &Option<String>, env: &str| v.as_deref().is_some_and(|v| v.trim() != env.trim());
        let differs = |field: &str| match field {
            "enabled" => dto.enabled != e.enabled,
            "issuer_url" => dto.issuer_url.trim() != e.issuer_url.trim(),
            "client_id" => dto.client_id.trim() != e.client_id.trim(),
            "client_secret" => dto
                .client_secret
                .as_deref()
                .is_some_and(|s| !s.is_empty() && s != e.client_secret),
            "scopes" => text(&dto.scopes, &e.scopes),
            "auto_provision" => dto.auto_provision.is_some_and(|v| v != e.auto_provision),
            "admin_groups" => text(&dto.admin_groups, &e.admin_groups),
            "required_groups" => text(&dto.required_groups, &e.required_groups),
            "groups_claim" => text(&dto.groups_claim, &e.groups_claim),
            "disable_password_login" => dto
                .disable_password_login
                .is_some_and(|v| v != e.disable_password_login),
            "provider_name" => text(&dto.provider_name, &e.provider_name),
            // Not in the save DTO, so a save cannot change it.
            _ => false,
        };
        OIDC_ENV_FIELDS
            .iter()
            .find(|(_, field)| locked.iter().any(|l| l == field) && differs(field))
            .map(|(var, _)| *var)
    }

    /// Save OIDC settings to DB and hot-reload the OIDC service.
    pub async fn save_oidc_settings(
        &self,
        dto: SaveOidcSettingsDto,
        updated_by: Uuid,
    ) -> Result<(), DomainError> {
        if let Some(var) = self.env_locked_conflict(&dto) {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "OidcSettings",
                format!(
                    "{var} is set in the server environment and overrides this setting; change it there"
                ),
            ));
        }
        let cat = "oidc";
        let by = Some(updated_by);

        self.settings_repo
            .set("oidc.enabled", &dto.enabled.to_string(), cat, false, by)
            .await?;
        self.settings_repo
            .set("oidc.issuer_url", &dto.issuer_url, cat, false, by)
            .await?;
        self.settings_repo
            .set("oidc.client_id", &dto.client_id, cat, false, by)
            .await?;

        if let Some(ref secret) = dto.client_secret
            && !secret.is_empty()
        {
            self.settings_repo
                .set("oidc.client_secret", secret, cat, true, by)
                .await?;
        }
        if let Some(ref v) = dto.scopes {
            self.settings_repo
                .set("oidc.scopes", v, cat, false, by)
                .await?;
        }
        if let Some(v) = dto.auto_provision {
            self.settings_repo
                .set("oidc.auto_provision", &v.to_string(), cat, false, by)
                .await?;
        }
        if let Some(ref v) = dto.admin_groups {
            self.settings_repo
                .set("oidc.admin_groups", v, cat, false, by)
                .await?;
        }
        if let Some(ref v) = dto.required_groups {
            self.settings_repo
                .set("oidc.required_groups", v, cat, false, by)
                .await?;
        }
        if let Some(ref v) = dto.groups_claim {
            self.settings_repo
                .set("oidc.groups_claim", v.trim(), cat, false, by)
                .await?;
        }
        if let Some(v) = dto.disable_password_login {
            self.settings_repo
                .set(
                    "oidc.disable_password_login",
                    &v.to_string(),
                    cat,
                    false,
                    by,
                )
                .await?;
        }
        if let Some(ref v) = dto.provider_name {
            self.settings_repo
                .set("oidc.provider_name", v, cat, false, by)
                .await?;
        }

        // Hot-reload OIDC service
        let eff = self.load_effective_oidc_config().await?;
        if eff.enabled
            && !eff.issuer_url.is_empty()
            && !eff.client_id.is_empty()
            && !eff.client_secret.is_empty()
        {
            let svc = Arc::new(OidcService::new(eff.clone()));
            self.auth_app_service.reload_oidc(svc, eff);
            tracing::info!("OIDC service hot-reloaded with new configuration");
        } else if !eff.enabled {
            self.auth_app_service.disable_oidc();
            tracing::info!("OIDC service disabled via admin panel");
        }

        Ok(())
    }

    /// Test OIDC connection by fetching the discovery document.
    pub async fn test_oidc_connection(
        &self,
        dto: TestOidcConnectionDto,
    ) -> Result<OidcTestResultDto, DomainError> {
        let issuer = dto.issuer_url.trim_end_matches('/');
        let discovery_url = format!("{}/.well-known/openid-configuration", issuer);

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| {
                DomainError::new(
                    ErrorKind::InternalError,
                    "OIDC",
                    format!("HTTP client error: {}", e),
                )
            })?;

        let resp = match client.get(&discovery_url).send().await {
            Ok(r) => r,
            Err(e) => {
                // Same cause chain and warning as runtime discovery.
                // The DTO message is what the admin UI shows; the warning
                // is what shows up in the container log. The request URL
                // is stripped inside the formatter. See AtalayaLabs/OxiCloud#699.
                let message = OidcService::format_discovery_connection_error(e);
                return Ok(OidcTestResultDto {
                    success: false,
                    message,
                    issuer: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                    userinfo_endpoint: None,
                    provider_name_suggestion: None,
                });
            }
        };

        if !resp.status().is_success() {
            return Ok(OidcTestResultDto {
                success: false,
                message: format!(
                    "OIDC discovery returned HTTP {} — the Issuer URL may be incorrect.",
                    resp.status()
                ),
                issuer: None,
                authorization_endpoint: None,
                token_endpoint: None,
                userinfo_endpoint: None,
                provider_name_suggestion: None,
            });
        }

        #[derive(serde::Deserialize)]
        struct Discovery {
            issuer: Option<String>,
            authorization_endpoint: Option<String>,
            token_endpoint: Option<String>,
            userinfo_endpoint: Option<String>,
        }

        let disc: Discovery = match resp.json().await {
            Ok(d) => d,
            Err(e) => {
                return Ok(OidcTestResultDto {
                    success: false,
                    message: format!("Invalid discovery document: {}", e),
                    issuer: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                    userinfo_endpoint: None,
                    provider_name_suggestion: None,
                });
            }
        };

        // Suggest provider name from hostname
        let suggestion = issuer
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .and_then(|host| {
                let parts: Vec<&str> = host.split('.').collect();
                let name = if parts.len() >= 2 { parts[0] } else { host };
                let mut c = name.chars();
                c.next().map(|f| f.to_uppercase().to_string() + c.as_str())
            });

        Ok(OidcTestResultDto {
            success: true,
            message: "OIDC provider is reachable and returned a valid discovery document.".into(),
            issuer: disc.issuer,
            authorization_endpoint: disc.authorization_endpoint,
            token_endpoint: disc.token_endpoint,
            userinfo_endpoint: disc.userinfo_endpoint,
            provider_name_suggestion: suggestion,
        })
    }

    // ========================================================================
    // System Initialization
    // ========================================================================

    /// Check if the system has been initialized (first admin created).
    /// Returns `true` if the `system_initialized` flag is set to `"true"` in the DB.
    pub async fn is_system_initialized(&self) -> bool {
        match self.settings_repo.get("system_initialized").await {
            Ok(Some(val)) => val == "true",
            _ => false, // fail-closed: if DB error or key absent, system is NOT initialized
        }
    }

    /// Mark the system as initialized after the first admin is created.
    pub async fn mark_system_initialized(&self, admin_user_id: Uuid) -> Result<(), DomainError> {
        self.settings_repo
            .set(
                "system_initialized",
                "true",
                "system",
                false,
                Some(admin_user_id),
            )
            .await
    }

    /// Atomically try to claim system initialization.
    ///
    /// Returns `Ok(true)` if this call was the one that marked the system as
    /// initialized (the caller "won" the race), or `Ok(false)` if another
    /// request already did it.  This eliminates the race-condition window
    /// between `is_system_initialized()` and `mark_system_initialized()`.
    pub async fn try_claim_initialization(&self, admin_user_id: Uuid) -> Result<bool, DomainError> {
        self.settings_repo
            .try_claim_initialization(admin_user_id)
            .await
    }

    /// Release a previously-held initialization claim.
    ///
    /// Called by the setup handler when admin creation fails downstream
    /// of `try_claim_initialization` (e.g. password validation refused
    /// the request). Without this rollback the placeholder claim
    /// persists in `auth.admin_settings` with `updated_by =
    /// Uuid::nil()` and no user row backing it — every subsequent
    /// setup attempt then bounces with "System is already initialized"
    /// and the operator has to drop the DB to recover.
    /// See AtalayaLabs/OxiCloud#677.
    pub async fn release_initialization_claim(&self) -> Result<(), DomainError> {
        self.settings_repo.delete("system_initialized").await
    }

    // ========================================================================
    // Registration Control
    // ========================================================================

    /// Check if public self-registration is enabled.
    /// `OXICLOUD_DISABLE_REGISTRATION=true` closes it for good; otherwise the
    /// administrator's choice decides; see [`resolve_registration_enabled`]
    /// for what applies when neither was made.
    ///
    /// Default is OFF: on a fresh install, with neither the env var nor
    /// a dashboard choice set, a stranger must not be able to mint a
    /// full internal account. OpenCloud, the parity benchmark, has no
    /// open sign-up; the initial admin is created through `/api/setup`,
    /// not registration, so a disabled default never blocks first-run.
    /// An operator who wants public sign-up sets
    /// `OXICLOUD_DISABLE_REGISTRATION=false` or flips the dashboard
    /// toggle. A DB read error also fails closed here (deny-by-default).
    pub async fn get_registration_enabled(&self) -> bool {
        let env_val = std::env::var("OXICLOUD_DISABLE_REGISTRATION").ok();
        // A DB read error falls through to the disabled default — same
        // deny-by-default direction as a missing setting.
        let db_val = self
            .settings_repo
            .get("registration_enabled")
            .await
            .ok()
            .flatten();
        resolve_registration_enabled(env_val.as_deref(), db_val.as_deref())
    }

    /// Enable or disable public self-registration.
    pub async fn set_registration_enabled(
        &self,
        enabled: bool,
        updated_by: Uuid,
    ) -> Result<(), DomainError> {
        self.settings_repo
            .set(
                "registration_enabled",
                if enabled { "true" } else { "false" },
                "general",
                false,
                Some(updated_by),
            )
            .await
    }
}

/// Resolve the self-registration flag from its two sources.
///
/// 1. `OXICLOUD_DISABLE_REGISTRATION=true` closes it, whatever is stored.
/// 2. Otherwise the stored `admin_settings.registration_enabled` decides.
/// 3. With nothing stored, `OXICLOUD_DISABLE_REGISTRATION=false` opens it
///    and an unset variable leaves it closed.
///
/// So either side can close sign-up, and an administrator who closes it is
/// never overruled by a variable that only said "not disabled". Extracted as a pure function so the
/// precedence and the default can be pinned without a database or a
/// process-global env var — see `registration_is_disabled_by_default`.
fn resolve_registration_enabled(env_val: Option<&str>, db_val: Option<&str>) -> bool {
    let disabled_by_env =
        env_val.map(|v| matches!(v.to_lowercase().as_str(), "true" | "1" | "yes"));
    match (disabled_by_env, db_val) {
        (Some(true), _) => false,
        (_, Some(stored)) => stored == "true",
        (Some(false), None) => true,
        (None, None) => false, // default: disabled (deny-by-default)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    // Regression pin (security check of v0.1.0, hole 3): the released
    // 0.1.0 defaulted self-registration ON, so a fresh install with
    // neither `OXICLOUD_DISABLE_REGISTRATION` nor a stored setting let a
    // stranger mint a full internal account with an unverified email.
    // The lowest layer that would have caught a revert to default-on is
    // this precedence function; a Hurl/E2E test needs a whole server and
    // would not name the invariant as sharply.
    #[test]
    fn registration_is_disabled_by_default() {
        assert!(!resolve_registration_enabled(None, None));
    }

    #[test]
    fn stored_setting_decides_when_no_env_override() {
        assert!(resolve_registration_enabled(None, Some("true")));
        assert!(!resolve_registration_enabled(None, Some("false")));
    }

    #[test]
    fn disabling_by_env_wins_over_stored_setting() {
        // DISABLE=true disables even when the DB says enabled.
        assert!(!resolve_registration_enabled(Some("true"), Some("true")));
        // DISABLE=false (what the test harness sets) enables with no
        // stored value.
        assert!(resolve_registration_enabled(Some("false"), None));
        // A non-boolean value is treated as "not disabling" → enabled.
        assert!(resolve_registration_enabled(Some("off"), None));
    }

    // REGRESSION: with `OXICLOUD_DISABLE_REGISTRATION=false`, which is how
    // sign-up is opened now that it is closed by default, an administrator
    // who switched it off was told it was off while strangers could still
    // sign up. `auth_upgrade_to_internal.hurl` caught it end to end.
    #[test]
    fn an_administrator_can_close_what_the_env_only_left_open() {
        assert!(!resolve_registration_enabled(Some("false"), Some("false")));
        assert!(resolve_registration_enabled(Some("false"), Some("true")));
    }

    #[derive(Clone)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log buffer").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuf {
        type Writer = SharedBuf;

        fn make_writer(&'a self) -> Self::Writer {
            SharedBuf(Arc::clone(&self.0))
        }
    }

    /// `test_oidc_connection` only needs the service to exist; the send
    /// path never touches the database. A lazy pool stays unconnected.
    fn service() -> AdminSettingsService {
        let pool = Arc::new(
            sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://oxicloud@127.0.0.1:1/oxicloud")
                .expect("lazy pool"),
        );
        let auth = Arc::new(AuthApplicationService::new(
            Arc::new(crate::infrastructure::repositories::UserPgRepository::new(
                pool.clone(),
            )),
            Arc::new(crate::infrastructure::repositories::SessionPgRepository::new(pool.clone())),
            Arc::new(
                crate::infrastructure::services::password_hasher::Argon2PasswordHasher::new(
                    8, 1, 1,
                ),
            ),
            Arc::new(
                crate::infrastructure::services::jwt_service::JwtTokenService::new(
                    "test-secret-do-not-use-in-prod-minimum-32-chars".to_string(),
                    3600,
                    86400,
                ),
            ),
            std::path::PathBuf::from("/tmp"),
        ));
        AdminSettingsService::new(
            Arc::new(SettingsPgRepository::new(pool)),
            OidcConfig::default(),
            auth,
            "http://127.0.0.1".to_string(),
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn test_oidc_connection_send_error_reports_cause_without_credentials() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let issuer_url = format!(
            "http://sentinel-user:sentinel-pass@127.0.0.1:{port}?client_secret=sentinel-query"
        );
        let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(
                "oxicloud::infrastructure::services::oidc_service=warn",
            ))
            .with_ansi(false)
            .with_writer(SharedBuf(buf.clone()))
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let result = service()
            .test_oidc_connection(TestOidcConnectionDto { issuer_url })
            .await
            .expect("connection failure is a result, not an error");
        drop(_guard);
        let logs = String::from_utf8(buf.lock().expect("log buffer").clone()).expect("utf8 logs");

        assert!(!result.success);
        assert!(result.issuer.is_none());
        assert!(result.authorization_endpoint.is_none());
        assert!(result.message.contains(" -> "), "{}", result.message);
        assert!(
            result.message.contains("container CA store"),
            "{}",
            result.message
        );
        assert!(
            !result.message.contains("sentinel-user"),
            "{}",
            result.message
        );
        assert!(
            !result.message.contains("sentinel-pass"),
            "{}",
            result.message
        );
        assert!(
            !result.message.contains("sentinel-query"),
            "{}",
            result.message
        );
        assert!(logs.contains("OIDC discovery connection failed"), "{logs}");
        assert!(!logs.contains("sentinel-user"), "{logs}");
        assert!(!logs.contains("sentinel-pass"), "{logs}");
        assert!(!logs.contains("sentinel-query"), "{logs}");
        assert!(!logs.contains("TestOidcConnectionDto"), "{logs}");
    }
}
