//! The AI connector's rules: what an organization allows, who has
//! connected which AI app, and whether one may come in.
//!
//! **Off until an administrator turns it on**, on every server: what an AI
//! app reads leaves the server for a service the person picked. The
//! operator can take the choice away altogether.
//!
//! **A connection is the person, minus everything but reading.** Whether
//! its account is still in order is asked at every call ([`Self::admit`]),
//! so deactivating someone, or signing them out everywhere, reaches their
//! AI apps at once. What a file's permissions, data protection and
//! view-only sharing say is asked by `AiFilesService`.
//!
//! **Who may call what.** Members see, make and end their own connections
//! only. The organization's choice is for administrators
//! (`require_admin_caller`); a change is seen at once here and within
//! [`CACHE_TTL`] by every other process.
//!
//! Design: `docs/architecture/ai-connector.md`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use uuid::Uuid;

use crate::application::dtos::ai_connector_dto::{
    AiConnectionDto, AiConnectorDto, AiConnectorSettingsDto, AiSignInAnswerDto, AiSignInRequestDto,
    CreatedAiKeyDto, NewAiKeyDto, SetAiConnectorSettingsDto,
};
use crate::application::ports::ai_connector_ports::{
    AccountRefusal, AiConnection, AiConnectionKind, AiConnectionStorePort, AiConnectorChoice,
    AiConnectorSettingsPort, AiNetwork, ClientDocument, ClientDocumentPort, CodeClaim,
    GrantRefusal, LiveAccountPort, MAX_CONNECTIONS, NewSignInCode, NewTokens,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::services::ai_oauth_wire::{
    Addresses, Client, SignInRequest, TokenRequest, app_host, may_answer_at, shown_name,
};
use crate::application::services::ai_sign_in_requests::{NoRequest, OpenRequest, SignInRequests};
use crate::application::services::network_rules_service::{GateRefusal, NetworkRulesService};
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::domain::entities::network_rules::{DoorSet, NetworkDoor};
use crate::domain::entities::tenant::TenantId;
use crate::infrastructure::services::ocm_secrets::{hash_secret, new_token};

/// How stale the choice may be in a process that did not set it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);
/// `last_used_at` is written at most this often per connection.
const TOUCH_EVERY: Duration = Duration::from_secs(300);
const MAX_ALLOWED_APPS: usize = 50;
const MAX_KEY_DAYS: u16 = 3650;

/// Recognisable by eye, and by the scanners that look for leaked secrets.
const KEY_PREFIX: &str = "oxiai_";
const ACCESS_PREFIX: &str = "oxiat_";
const REFRESH_PREFIX: &str = "oxirt_";

/// An AI app counts as both the web app (a member reading files over the
/// API) and a sync client (a program doing it for them): a rule that keeps
/// either to the office keeps AI apps there too.
const DOORS: DoorSet = DoorSet::of(NetworkDoor::Web).with(NetworkDoor::Sync);

pub struct AiConnectorService {
    /// The operator's switch.
    available: bool,
    settings: Arc<dyn AiConnectorSettingsPort>,
    store: Arc<dyn AiConnectionStorePort>,
    /// `None`: this server does not read what apps publish about
    /// themselves, so they register instead.
    documents: Option<Arc<dyn ClientDocumentPort>>,
    network: Arc<NetworkRulesService>,
    requests: SignInRequests,
    choices: moka::sync::Cache<TenantId, Arc<AiConnectorChoice>>,
    touched: moka::sync::Cache<Uuid, ()>,
}

/// A connection that may come in, and what its organization allows it.
#[derive(Debug, Clone)]
pub struct Admitted {
    pub connection: AiConnection,
    pub choice: Arc<AiConnectorChoice>,
}

/// Why the door stays shut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoorRefusal {
    /// As if there were no connector here.
    Off,
    Network(GateRefusal),
    /// The app has to have the person sign in.
    SignIn(TokenState),
    /// The person cannot change this by signing in again.
    Forbidden(Forbidden),
    /// The account could not be read. Try again.
    Unavailable,
}

/// What there was instead of a token that works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenState {
    Missing,
    /// Never ours, or long gone.
    Unknown,
    /// It worked once.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forbidden {
    KeysOff,
    AppNotAllowed,
    Guest,
    PasswordChangePending,
}

impl Forbidden {
    /// The `reason` of the audit event. Stable.
    fn reason(self) -> &'static str {
        match self {
            Self::KeysOff => "keys_off",
            Self::AppNotAllowed => "app_not_allowed",
            Self::Guest => "external_user",
            Self::PasswordChangePending => "password_change_pending",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::KeysOff => "This organization does not allow connection keys.",
            Self::AppNotAllowed => "This organization does not allow this app.",
            Self::Guest => "Guests cannot connect AI apps.",
            Self::PasswordChangePending => "Choose a new password in OxiNimbus first.",
        }
    }
}

/// Why a person cannot say yes to an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentRefusal {
    Off,
    /// Unknown, answered or run out: start again from the app.
    Gone,
    OtherBrowser,
    AppNotAllowed,
    /// What the app says about itself cannot be read, or does not list the
    /// address it wants the answer at.
    AppUnreadable,
    TooManyConnections,
}

/// The tokens an app gets.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedTokens {
    pub access: String,
    pub refresh: String,
}

/// Why an app gets none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenRefusal {
    Off,
    Network(GateRefusal),
    /// `invalid_grant`: the person has to sign in again.
    Grant,
    Unavailable,
}

/// A request a person may say yes to.
struct Judged {
    open: OpenRequest,
    app_name: String,
    publisher_host: Option<String>,
}

fn sign_in_rejected(reason: &str, user_id: Option<Uuid>, app_host: Option<&str>) {
    tracing::info!(
        target: "audit",
        event = "ai_connector.sign_in_rejected",
        reason,
        user_id = user_id.map(|id| id.to_string()),
        app_host,
        "👮🏻‍♂️ an AI app's sign-in was refused",
    );
}

fn rejected(reason: &str, connection: Option<&AiConnection>) {
    tracing::info!(
        target: "audit",
        event = "ai_connector.rejected",
        reason,
        user_id = connection.map(|c| c.user_id.to_string()),
        connection_id = connection.map(|c| c.id.to_string()),
        app_host = connection.and_then(|c| c.app_host.as_deref()),
        "👮🏻‍♂️ an AI app's call was refused",
    );
}

fn connected(connection: &AiConnection) {
    tracing::info!(
        target: "audit",
        event = "ai_connector.connected",
        user_id = %connection.user_id,
        connection_id = %connection.id,
        kind = connection.kind.as_str(),
        app_host = connection.app_host.as_deref(),
        "an AI app or key was connected to a person's files",
    );
}

fn disconnected(reason: &str, user_id: Uuid, connection_id: Option<Uuid>, count: u64) {
    tracing::info!(
        target: "audit",
        event = "ai_connector.disconnected",
        reason,
        user_id = %user_id,
        connection_id = connection_id.map(|id| id.to_string()),
        count,
        "AI connections ended",
    );
}

impl AiConnectorService {
    pub fn new(
        available: bool,
        settings: Arc<dyn AiConnectorSettingsPort>,
        store: Arc<dyn AiConnectionStorePort>,
        documents: Option<Arc<dyn ClientDocumentPort>>,
        network: Arc<NetworkRulesService>,
    ) -> Self {
        Self {
            available,
            settings,
            store,
            documents,
            network,
            requests: SignInRequests::default(),
            choices: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
            touched: moka::sync::Cache::builder()
                .max_capacity(50_000)
                .time_to_live(TOUCH_EVERY)
                .build(),
        }
    }

    /// Whether this server reads what apps publish about themselves.
    pub fn reads_published_clients(&self) -> bool {
        self.documents.is_some()
    }

    /// The current organization's choice. The operator's switch off, or no
    /// tenant in scope (a wiring bug): off.
    async fn choice(&self) -> Result<Arc<AiConnectorChoice>, DomainError> {
        let Some(tenant) = tenant_context::current().filter(|_| self.available) else {
            return Ok(Arc::default());
        };
        if let Some(hit) = self.choices.get(&tenant) {
            return Ok(hit);
        }
        let choice = Arc::new(
            self.settings
                .get()
                .await?
                .map(|stored| stored.choice)
                .unwrap_or_default(),
        );
        self.choices.insert(tenant, choice.clone());
        Ok(choice)
    }

    /// Whether there is a connector at the current address at all.
    pub async fn is_on(&self) -> Result<bool, DomainError> {
        Ok(self.choice().await?.enabled)
    }

    // ── The door ───────────────────────────────────────────────────────

    async fn admit_network(
        &self,
        choice: &AiConnectorChoice,
        client: Option<IpAddr>,
    ) -> Result<(), GateRefusal> {
        match choice.network {
            // Refusals are audited by the network rules.
            AiNetwork::Follow => self.network.admit(DOORS, client, None).await,
            AiNetwork::Anywhere => Ok(()),
        }
    }

    /// Whether a call with this key or access token may come in.
    ///
    /// `client` is the caller's address, `None` when it cannot be read.
    pub async fn admit(
        &self,
        token: Option<&str>,
        client: Option<IpAddr>,
        accounts: &dyn LiveAccountPort,
    ) -> Result<Result<Admitted, DoorRefusal>, DomainError> {
        let choice = self.choice().await?;
        if !choice.enabled {
            return Ok(Err(DoorRefusal::Off));
        }
        if let Err(refusal) = self.admit_network(&choice, client).await {
            return Ok(Err(DoorRefusal::Network(refusal)));
        }
        // Not logged: this is how every app starts.
        let Some(token) = token else {
            return Ok(Err(DoorRefusal::SignIn(TokenState::Missing)));
        };
        let Some(found) = self.store.find(hash_secret(token)).await? else {
            rejected("token_unknown", None);
            return Ok(Err(DoorRefusal::SignIn(TokenState::Unknown)));
        };
        let connection = found.connection;
        if found.expired {
            // An app's access token runs out every hour; only a key that
            // is still used after its end says something.
            if connection.kind == AiConnectionKind::Key {
                rejected("token_expired", Some(&connection));
            }
            return Ok(Err(DoorRefusal::SignIn(TokenState::Ended)));
        }
        let forbidden = |why: Forbidden| {
            rejected(why.reason(), Some(&connection));
            Ok(Err(DoorRefusal::Forbidden(why)))
        };
        if connection.kind == AiConnectionKind::Key && !choice.personal_keys {
            return forbidden(Forbidden::KeysOff);
        }
        if !allows_app(&choice, connection.app_host.as_deref()) {
            return forbidden(Forbidden::AppNotAllowed);
        }
        match accounts
            .check(connection.user_id, connection.created_at)
            .await
        {
            Ok(()) => {}
            Err(AccountRefusal::NotLive) => {
                rejected("account_not_live", Some(&connection));
                return Ok(Err(DoorRefusal::SignIn(TokenState::Ended)));
            }
            Err(AccountRefusal::External) => return forbidden(Forbidden::Guest),
            Err(AccountRefusal::PasswordChangePending) => {
                return forbidden(Forbidden::PasswordChangePending);
            }
            Err(AccountRefusal::Unknown) => return Ok(Err(DoorRefusal::Unavailable)),
        }
        if self.touched.get(&connection.id).is_none() {
            self.touched.insert(connection.id, ());
            // For the person's list only; a call does not fail for it.
            if let Err(e) = self.store.touch(connection.id).await {
                tracing::warn!("last use of AI connection not recorded: {e}");
            }
        }
        Ok(Ok(Admitted { connection, choice }))
    }

    /// Say that a connection called too often.
    pub fn note_rate_limited(&self, connection: &AiConnection) {
        rejected("rate_limited", Some(connection));
    }

    /// Say that a call was turned away before its token was looked at.
    pub fn note_refused_call(&self, reason: &'static str) {
        rejected(reason, None);
    }

    // ── An app signs a person in ───────────────────────────────────────

    /// Keep a request from `network` until the person answers it. Returns
    /// its name in the web app's address and the secret for the browser's
    /// cookie; `None` when too many wait.
    pub fn open_request(&self, request: SignInRequest, network: &str) -> Option<(String, String)> {
        let app_host = request.app_host.clone();
        let opened = self.requests.open(request, network);
        if opened.is_none() {
            sign_in_rejected("too_many_requests", None, Some(&app_host));
        }
        opened
    }

    /// Say that a request, of a browser or of an app, was refused as it
    /// stood.
    pub fn note_bad_request(&self, reason: &'static str) {
        sign_in_rejected(reason, None, None);
    }

    /// How long a request has left, for the sign-in page.
    pub fn request_expires_in(&self, flow: &str) -> Option<Duration> {
        self.requests.expires_in(flow)
    }

    /// A request as far as a person may say yes to it.
    async fn judged(
        &self,
        caller_id: Uuid,
        flow: &str,
        browser: Option<&str>,
    ) -> Result<Result<Judged, ConsentRefusal>, DomainError> {
        let choice = self.choice().await?;
        if !choice.enabled {
            return Ok(Err(ConsentRefusal::Off));
        }
        let open = match self.requests.get(flow, browser) {
            Ok(open) => open,
            Err(NoRequest::Gone) => return Ok(Err(ConsentRefusal::Gone)),
            Err(NoRequest::OtherBrowser) => {
                sign_in_rejected("other_browser", Some(caller_id), None);
                return Ok(Err(ConsentRefusal::OtherBrowser));
            }
        };
        let request = &open.request;
        let host = Some(request.app_host.as_str());
        if !allows_app(&choice, host) {
            sign_in_rejected("app_not_allowed", Some(caller_id), host);
            return Ok(Err(ConsentRefusal::AppNotAllowed));
        }
        let (claimed, publisher_host) = match &request.client {
            Client::Registered(registration) => (registration.name.clone(), None),
            // Only now that somebody signed in: a stranger must not be able
            // to have the server call addresses of their choice.
            Client::Published => match self.document(flow, &open).await {
                Ok(document) => (document.name, app_host(&request.client_id)),
                Err(reason) => {
                    sign_in_rejected(reason, Some(caller_id), host);
                    return Ok(Err(ConsentRefusal::AppUnreadable));
                }
            },
        };
        let app_name = shown_name(claimed.as_deref(), &request.app_host);
        Ok(Ok(Judged {
            open,
            app_name,
            publisher_host,
        }))
    }

    /// What the app publishes: read until it was read once, not more than a
    /// few times per request, and only good if it lists the address the
    /// app wants the answer at.
    async fn document(
        &self,
        flow: &str,
        open: &OpenRequest,
    ) -> Result<ClientDocument, &'static str> {
        let document = match (&open.document, &self.documents) {
            (Some(known), _) => return Ok(known.clone()),
            (None, Some(documents)) => {
                if !self.requests.may_read_document(flow) {
                    return Err("document_read_too_often");
                }
                documents
                    .fetch(&open.request.client_id)
                    .await
                    .map_err(|e| e.reason)?
            }
            (None, None) => return Err("published_clients_off"),
        };
        if !may_answer_at(&document.redirect_uris, &open.request.redirect_uri) {
            return Err("address_not_listed");
        }
        self.requests.set_document(flow, document.clone());
        Ok(document)
    }

    /// Which app asks, for the consent page.
    pub async fn request_details(
        &self,
        caller_id: Uuid,
        flow: &str,
        browser: Option<&str>,
    ) -> Result<Result<AiSignInRequestDto, ConsentRefusal>, DomainError> {
        Ok(self
            .judged(caller_id, flow, browser)
            .await?
            .map(|judged| AiSignInRequestDto {
                app_name: judged.app_name,
                app_host: judged.open.request.app_host,
                publisher_host: judged.publisher_host,
                expires_in_secs: judged.open.expires_in.as_secs(),
            }))
    }

    /// The person said yes: a code for the app, to be exchanged within a
    /// minute for its first tokens.
    pub async fn approve_request(
        &self,
        caller_id: Uuid,
        flow: &str,
        browser: Option<&str>,
        here: &Addresses,
    ) -> Result<Result<AiSignInAnswerDto, ConsentRefusal>, DomainError> {
        let judged = match self.judged(caller_id, flow, browser).await? {
            Ok(judged) => judged,
            Err(refusal) => return Ok(Err(refusal)),
        };
        // The exchange counts again, under a lock. Asked here so that the
        // person hears it, and not only the app.
        if self.store.list(caller_id).await?.len() as i64 >= MAX_CONNECTIONS {
            sign_in_rejected(
                GrantRefusal::TooMany.as_str(),
                Some(caller_id),
                Some(&judged.open.request.app_host),
            );
            return Ok(Err(ConsentRefusal::TooManyConnections));
        }
        if !self.requests.close(flow) {
            return Ok(Err(ConsentRefusal::Gone));
        }
        let request = judged.open.request;
        let code = new_token();
        self.store
            .store_code(&NewSignInCode {
                code: hash_secret(&code),
                user_id: caller_id,
                client_id: request.client_id.clone(),
                client_name: judged.app_name,
                app_host: request.app_host.clone(),
                redirect_uri: request.redirect_uri.clone(),
                code_challenge: request.code_challenge.clone(),
            })
            .await?;
        Ok(Ok(AiSignInAnswerDto {
            redirect_to: request.answer(&[("code", &code)], here),
        }))
    }

    /// The person said no.
    pub async fn deny_request(
        &self,
        caller_id: Uuid,
        flow: &str,
        browser: Option<&str>,
        here: &Addresses,
    ) -> Result<Result<AiSignInAnswerDto, ConsentRefusal>, DomainError> {
        let judged = match self.judged(caller_id, flow, browser).await? {
            Ok(judged) => judged,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if !self.requests.close(flow) {
            return Ok(Err(ConsentRefusal::Gone));
        }
        let request = judged.open.request;
        sign_in_rejected("refused_by_user", Some(caller_id), Some(&request.app_host));
        Ok(Ok(AiSignInAnswerDto {
            redirect_to: request.answer(&[("error", "access_denied")], here),
        }))
    }

    /// An app exchanges a code, or renews its tokens.
    pub async fn issue_tokens(
        &self,
        request: TokenRequest,
        client: Option<IpAddr>,
        accounts: &dyn LiveAccountPort,
    ) -> Result<Result<IssuedTokens, TokenRefusal>, DomainError> {
        let choice = self.choice().await?;
        if !choice.enabled {
            return Ok(Err(TokenRefusal::Off));
        }
        if let Err(refusal) = self.admit_network(&choice, client).await {
            return Ok(Err(TokenRefusal::Network(refusal)));
        }
        let holder = match &request {
            TokenRequest::Code { code, .. } => self.store.holder_of_code(hash_secret(code)).await?,
            TokenRequest::Refresh { refresh_token, .. } => {
                self.store
                    .holder_of_refresh(hash_secret(refresh_token))
                    .await?
            }
        };
        let Some((user_id, since)) = holder else {
            sign_in_rejected(GrantRefusal::Unknown.as_str(), None, None);
            return Ok(Err(TokenRefusal::Grant));
        };
        // Before the code or token is used up, so that a hiccup does not
        // cost the person their connection.
        if let Err(refusal) = accounts.check(user_id, since).await {
            let reason = match refusal {
                AccountRefusal::Unknown => return Ok(Err(TokenRefusal::Unavailable)),
                AccountRefusal::NotLive => "account_not_live",
                AccountRefusal::External => Forbidden::Guest.reason(),
                AccountRefusal::PasswordChangePending => Forbidden::PasswordChangePending.reason(),
            };
            sign_in_rejected(reason, Some(user_id), None);
            return Ok(Err(TokenRefusal::Grant));
        }
        let issued = IssuedTokens {
            access: format!("{ACCESS_PREFIX}{}", new_token()),
            refresh: format!("{REFRESH_PREFIX}{}", new_token()),
        };
        let hashes = NewTokens {
            access: hash_secret(&issued.access),
            refresh: hash_secret(&issued.refresh),
        };
        let outcome = match request {
            TokenRequest::Code {
                code,
                client_id,
                redirect_uri,
                code_challenge,
            } => {
                let claim = CodeClaim {
                    code: hash_secret(&code),
                    client_id,
                    redirect_uri,
                    code_challenge,
                };
                self.store
                    .redeem_code(&claim, hashes)
                    .await?
                    .inspect(connected)
            }
            TokenRequest::Refresh {
                refresh_token,
                client_id,
            } => {
                self.store
                    .renew(hash_secret(&refresh_token), client_id, hashes)
                    .await?
            }
        };
        Ok(match outcome {
            Ok(_) => Ok(issued),
            Err(refusal) => {
                sign_in_rejected(refusal.as_str(), Some(user_id), None);
                Err(TokenRefusal::Grant)
            }
        })
    }

    /// An app gives up its access (RFC 7009). Whether the token was one is
    /// not told.
    pub async fn revoke_token(&self, token: &str) -> Result<(), DomainError> {
        if let Some(ended) = self.store.revoke(hash_secret(token)).await? {
            disconnected("given_up_by_app", ended.user_id, Some(ended.id), 1);
        }
        Ok(())
    }

    // ── A member's own connections ─────────────────────────────────────

    pub async fn overview(&self, here: &Addresses) -> Result<AiConnectorDto, DomainError> {
        let choice = self.choice().await?;
        Ok(AiConnectorDto {
            enabled: choice.enabled,
            url: here.endpoint(),
            sign_in: here.can_sign_in(),
            personal_keys: choice.enabled && choice.personal_keys,
            allowed_apps: choice.allowed_apps.clone(),
        })
    }

    pub async fn connections(&self, caller_id: Uuid) -> Result<Vec<AiConnectionDto>, DomainError> {
        let connections = self.store.list(caller_id).await?;
        Ok(connections.into_iter().map(Into::into).collect())
    }

    pub async fn create_key(
        &self,
        caller_id: Uuid,
        wanted: NewAiKeyDto,
    ) -> Result<CreatedAiKeyDto, DomainError> {
        let choice = self.choice().await?;
        if !choice.enabled || !choice.personal_keys {
            sign_in_rejected(Forbidden::KeysOff.reason(), Some(caller_id), None);
            return Err(DomainError::access_denied(
                "AiConnection",
                Forbidden::KeysOff.message(),
            ));
        }
        let name = shown_name(Some(&wanted.name), "");
        if name.is_empty() {
            return Err(DomainError::validation_error("Give the key a name."));
        }
        let expires_at = match wanted.expires_in_days {
            None => None,
            Some(days) if (1..=MAX_KEY_DAYS).contains(&days) => {
                Some(Utc::now() + chrono::Duration::days(days.into()))
            }
            Some(_) => {
                return Err(DomainError::validation_error(format!(
                    "A key can last from 1 to {MAX_KEY_DAYS} days."
                )));
            }
        };
        let key = format!("{KEY_PREFIX}{}", new_token());
        let connection = self
            .store
            .create_key(caller_id, &name, hash_secret(&key), expires_at)
            .await?
            .ok_or_else(|| {
                DomainError::validation_error(format!(
                    "You have {MAX_CONNECTIONS} AI connections, the most there can be. \
                     Disconnect one first."
                ))
            })?;
        connected(&connection);
        Ok(CreatedAiKeyDto {
            key,
            connection: connection.into(),
        })
    }

    pub async fn disconnect(
        &self,
        caller_id: Uuid,
        connection_id: Uuid,
    ) -> Result<(), DomainError> {
        if !self.store.delete(caller_id, connection_id).await? {
            return Err(DomainError::not_found(
                "AiConnection",
                connection_id.to_string(),
            ));
        }
        disconnected("by_user", caller_id, Some(connection_id), 1);
        Ok(())
    }

    /// End everything a person has connected: their password changed, or
    /// they were signed out everywhere.
    pub async fn disconnect_all(
        &self,
        user_id: Uuid,
        reason: &'static str,
    ) -> Result<u64, DomainError> {
        let count = self.store.delete_all_of(user_id).await?;
        if count > 0 {
            disconnected(reason, user_id, None, count);
        }
        Ok(count)
    }

    /// Remove what ran out or lies unused. For the cleanup job.
    pub async fn purge(&self) -> Result<u64, DomainError> {
        self.store.purge().await
    }

    // ── The organization's choice ──────────────────────────────────────

    async fn settings_dto(&self, here: &Addresses) -> Result<AiConnectorSettingsDto, DomainError> {
        let (choice, updated_by, updated_at) = match self.settings.get().await? {
            Some(stored) => (stored.choice, stored.updated_by, Some(stored.updated_at)),
            None => (AiConnectorChoice::default(), None, None),
        };
        Ok(AiConnectorSettingsDto {
            available: self.available,
            enabled: choice.enabled,
            personal_keys: choice.personal_keys,
            protected_files: choice.protected_files,
            network: choice.network,
            allowed_apps: choice.allowed_apps,
            url: here.endpoint(),
            sign_in: here.can_sign_in(),
            updated_by,
            updated_at,
        })
    }

    /// The caller's organization's choice, for its administrators.
    pub async fn get_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        here: &Addresses,
    ) -> Result<AiConnectorSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.settings_dto(here).await
    }

    /// Replace the caller's organization's choice. Nothing is
    /// disconnected: what is no longer allowed stops working, and works
    /// again if the choice is taken back.
    pub async fn set_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        wanted: SetAiConnectorSettingsDto,
        here: &Addresses,
    ) -> Result<AiConnectorSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error(
                "AiConnectorSettings",
                "no tenant in scope to set the AI connector for",
            )
        })?;
        let choice = AiConnectorChoice {
            enabled: wanted.enabled,
            personal_keys: wanted.personal_keys,
            protected_files: wanted.protected_files,
            network: wanted.network,
            allowed_apps: app_hosts(wanted.allowed_apps)?,
        };
        self.settings.set(&choice, caller_id).await?;
        self.choices.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = "tenancy.ai_connector_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled = choice.enabled,
            personal_keys = choice.personal_keys,
            protected_files = choice.protected_files.as_str(),
            network = choice.network.as_str(),
            allowed_apps = ?choice.allowed_apps,
            "AI connector settings changed",
        );
        self.settings_dto(here).await
    }
}

/// `app_host` is `None` for a key, which works in any app.
fn allows_app(choice: &AiConnectorChoice, app_host: Option<&str>) -> bool {
    choice.allowed_apps.is_empty()
        || app_host.is_none_or(|host| choice.allowed_apps.iter().any(|a| a == host))
}

/// Host names as an administrator types them, in the form [`app_host`]
/// gives an app's address.
fn app_hosts(typed: Vec<String>) -> Result<Vec<String>, DomainError> {
    if typed.len() > MAX_ALLOWED_APPS {
        return Err(DomainError::validation_error(format!(
            "At most {MAX_ALLOWED_APPS} apps."
        )));
    }
    let mut hosts = Vec::with_capacity(typed.len());
    for entry in typed {
        let entry = entry.trim();
        let is_host = !entry.is_empty() && !entry.contains(['/', '\\', '@', '?', '#', '*', ' ']);
        let host = is_host
            .then(|| url::Url::parse(&format!("https://{entry}/")).ok())
            .flatten()
            .filter(|url| url.port().is_none())
            .and_then(|url| app_host(url.as_str()))
            .ok_or_else(|| {
                DomainError::validation_error(format!(
                    "'{entry}' is not a host name such as claude.ai, or localhost."
                ))
            })?;
        hosts.push(host);
    }
    hosts.sort();
    hosts.dedup();
    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::ai_connector_ports::{
        ClientDocumentError, MockAiConnectionStorePort, MockAiConnectorSettingsPort,
        MockClientDocumentPort, MockLiveAccountPort, PresentedConnection, StoredAiConnectorChoice,
    };
    use crate::application::ports::network_rules_ports::{
        MockNetworkRulesStorePort, StoredNetworkRules,
    };
    use crate::application::services::ai_oauth_wire::Registration;
    use crate::domain::entities::network_rules::{AllowedRange, NetworkRulesDocument};
    use crate::domain::entities::tenant::DEFAULT_TENANT_ID;

    const ME: Uuid = Uuid::from_u128(1);
    const HERE: &str = "https://cloud.example";
    const CLAUDE: &str = "https://claude.ai/oauth/client.json";

    fn on() -> AiConnectorChoice {
        AiConnectorChoice {
            enabled: true,
            ..AiConnectorChoice::default()
        }
    }

    fn only(host: &str) -> AiConnectorChoice {
        AiConnectorChoice {
            allowed_apps: vec![host.into()],
            ..on()
        }
    }

    fn connection(kind: AiConnectionKind) -> AiConnection {
        AiConnection {
            id: Uuid::from_u128(7),
            user_id: ME,
            kind,
            name: "Claude".into(),
            app_host: (kind == AiConnectionKind::App).then(|| "claude.ai".into()),
            created_at: Utc::now(),
            last_used_at: None,
            expires_at: None,
        }
    }

    /// Rules that let sync clients in from `203.0.113.0/24` only.
    fn network(rules: bool) -> Arc<NetworkRulesService> {
        let mut store = MockNetworkRulesStorePort::new();
        store.expect_get_rules().returning(move || {
            Ok(rules.then(|| StoredNetworkRules {
                enabled: true,
                document: NetworkRulesDocument {
                    allowed: vec![AllowedRange {
                        cidr: "203.0.113.0/24".into(),
                        label: None,
                    }],
                    restrict: vec![NetworkDoor::Sync],
                },
                version: 1,
                updated_at: Utc::now(),
            }))
        });
        Arc::new(NetworkRulesService::new(Arc::new(store), true, false))
    }

    /// A service for an organization with this choice.
    struct Setup {
        available: bool,
        choice: AiConnectorChoice,
        store: MockAiConnectionStorePort,
        documents: Option<MockClientDocumentPort>,
        rules: bool,
    }

    impl Setup {
        fn new(choice: AiConnectorChoice) -> Self {
            Self {
                available: true,
                choice,
                store: MockAiConnectionStorePort::new(),
                documents: None,
                rules: false,
            }
        }

        fn build(self) -> AiConnectorService {
            let mut settings = MockAiConnectorSettingsPort::new();
            let choice = self.choice;
            settings.expect_get().returning(move || {
                Ok(Some(StoredAiConnectorChoice {
                    choice: choice.clone(),
                    updated_by: None,
                    updated_at: Utc::now(),
                }))
            });
            AiConnectorService::new(
                self.available,
                Arc::new(settings),
                Arc::new(self.store),
                self.documents.map(|d| Arc::new(d) as _),
                network(self.rules),
            )
        }
    }

    fn account(answer: Result<(), AccountRefusal>) -> MockLiveAccountPort {
        let mut accounts = MockLiveAccountPort::new();
        accounts.expect_check().returning(move |_, _| answer);
        accounts
    }

    async fn here<T>(work: impl Future<Output = T>) -> T {
        tenant_context::scope(DEFAULT_TENANT_ID, work).await
    }

    // ── The door ───────────────────────────────────────────────────────

    /// What a call with a good token of this kind is told.
    async fn call(
        choice: AiConnectorChoice,
        kind: AiConnectionKind,
        expired: bool,
        live: Result<(), AccountRefusal>,
    ) -> Result<(), DoorRefusal> {
        let mut setup = Setup::new(choice);
        setup.store.expect_find().returning(move |_| {
            Ok(Some(PresentedConnection {
                connection: connection(kind),
                expired,
            }))
        });
        setup.store.expect_touch().returning(|_| Ok(()));
        let service = setup.build();
        here(service.admit(Some("token"), None, &account(live)))
            .await
            .unwrap()
            .map(|_| ())
    }

    #[tokio::test]
    async fn a_call_comes_in_only_when_everything_is_in_order() {
        use AiConnectionKind::{App, Key};
        let forbidden = |why| Err(DoorRefusal::Forbidden(why));
        let sign_in = Err(DoorRefusal::SignIn(TokenState::Ended));
        let no_keys = AiConnectorChoice {
            personal_keys: false,
            ..on()
        };

        assert_eq!(call(on(), App, false, Ok(())).await, Ok(()));
        assert_eq!(call(on(), Key, false, Ok(())).await, Ok(()));
        assert_eq!(call(on(), App, true, Ok(())).await, sign_in);

        // The organization's choice reaches connections made before it.
        assert_eq!(
            call(no_keys.clone(), Key, false, Ok(())).await,
            forbidden(Forbidden::KeysOff)
        );
        assert_eq!(call(no_keys, App, false, Ok(())).await, Ok(()));
        assert_eq!(
            call(only("chatgpt.com"), App, false, Ok(())).await,
            forbidden(Forbidden::AppNotAllowed)
        );
        assert_eq!(call(only("claude.ai"), App, false, Ok(())).await, Ok(()));

        // So does what becomes of the account.
        for (refusal, expected) in [
            (AccountRefusal::NotLive, sign_in),
            (AccountRefusal::External, forbidden(Forbidden::Guest)),
            (
                AccountRefusal::PasswordChangePending,
                forbidden(Forbidden::PasswordChangePending),
            ),
            (AccountRefusal::Unknown, Err(DoorRefusal::Unavailable)),
        ] {
            assert_eq!(call(on(), App, false, Err(refusal)).await, expected);
        }
    }

    #[tokio::test]
    async fn off_is_off_whoever_switched_it() {
        // No expectation on the store: with a token or without, it is not
        // even asked.
        let mut by_operator = Setup::new(on());
        by_operator.available = false;
        for setup in [by_operator, Setup::new(AiConnectorChoice::default())] {
            let service = setup.build();
            here(async {
                assert!(!service.is_on().await.unwrap());
                let refusal = service
                    .admit(Some("token"), None, &account(Ok(())))
                    .await
                    .unwrap()
                    .unwrap_err();
                assert_eq!(refusal, DoorRefusal::Off);
                let request = TokenRequest::Refresh {
                    refresh_token: "r".into(),
                    client_id: None,
                };
                let account = account(Ok(()));
                let answer = service.issue_tokens(request, None, &account).await;
                assert!(answer.unwrap() == Err(TokenRefusal::Off));
            })
            .await;
        }
    }

    #[tokio::test]
    async fn network_rules_apply_unless_the_organization_exempts_ai_apps() {
        let office = Some("203.0.113.9".parse().unwrap());
        let cloud = Some("192.0.2.1".parse().unwrap());
        let anywhere = AiConnectorChoice {
            network: AiNetwork::Anywhere,
            ..on()
        };
        for (choice, client, comes_in) in [
            (on(), office, true),
            (on(), cloud, false),
            (on(), None, false),
            (anywhere, cloud, true),
        ] {
            let mut setup = Setup::new(choice);
            setup.rules = true;
            let service = setup.build();
            // Without a token: the network is asked first, so that a
            // refused caller learns nothing about tokens.
            let refusal = here(service.admit(None, client, &account(Ok(()))))
                .await
                .unwrap()
                .unwrap_err();
            let asked_to_sign_in = refusal == DoorRefusal::SignIn(TokenState::Missing);
            assert_eq!(asked_to_sign_in, comes_in, "{client:?}: {refusal:?}");
        }
    }

    // ── Consent ────────────────────────────────────────────────────────

    fn asks(client: Client, client_id: &str, redirect_uri: &str) -> SignInRequest {
        SignInRequest {
            client_id: client_id.into(),
            client,
            redirect_uri: redirect_uri.into(),
            app_host: app_host(redirect_uri).unwrap(),
            code_challenge: "c".repeat(43),
            state: Some("s".into()),
        }
    }

    fn registered() -> SignInRequest {
        let redirect_uri = "http://127.0.0.1:4711/cb";
        let registration = Registration {
            name: Some("Jan".into()),
            redirect_uris: vec![redirect_uri.into()],
        };
        asks(Client::Registered(registration), "reg", redirect_uri)
    }

    fn published(redirect_uri: &str) -> SignInRequest {
        asks(Client::Published, CLAUDE, redirect_uri)
    }

    /// Claude's document, which may be read once.
    fn document() -> MockClientDocumentPort {
        let mut documents = MockClientDocumentPort::new();
        documents.expect_fetch().times(1).returning(|client_id| {
            assert_eq!(client_id, CLAUDE);
            Ok(ClientDocument {
                name: Some("Claude".into()),
                redirect_uris: vec!["https://claude.ai/cb".into()],
            })
        });
        documents
    }

    #[tokio::test]
    async fn a_yes_makes_one_code_for_the_person_who_said_it() {
        let mut setup = Setup::new(on());
        setup.documents = Some(document());
        setup.store.expect_list().returning(|_| Ok(vec![]));
        setup
            .store
            .expect_store_code()
            .withf(|code| {
                code.user_id == ME
                    && code.client_id == CLAUDE
                    && code.client_name == "Claude"
                    && code.app_host == "claude.ai"
                    && code.redirect_uri == "https://claude.ai/cb"
            })
            .times(1)
            .returning(|_| Ok(()));
        let service = setup.build();
        let addresses = Addresses::new(HERE);
        here(async {
            let request = published("https://claude.ai/cb");
            let (flow, secret) = service.open_request(request, "n").unwrap();
            let browser = Some(secret.as_str());

            let asked = service.request_details(ME, &flow, browser).await.unwrap();
            let asked = asked.unwrap();
            assert_eq!(asked.app_name, "Claude");
            assert_eq!(asked.app_host, "claude.ai");
            assert_eq!(asked.publisher_host.as_deref(), Some("claude.ai"));

            // The address alone is not enough: whoever started this
            // request could have sent it to the person.
            for other in [None, Some("guess")] {
                let refusal = service.approve_request(ME, &flow, other, &addresses);
                assert_eq!(
                    refusal.await.unwrap().unwrap_err(),
                    ConsentRefusal::OtherBrowser
                );
            }

            let yes = service.approve_request(ME, &flow, browser, &addresses);
            let redirect_to = yes.await.unwrap().unwrap().redirect_to;
            assert!(redirect_to.starts_with("https://claude.ai/cb?"));
            assert!(redirect_to.contains("code=") && redirect_to.contains("state=s"));

            // Answered: a second yes finds nothing.
            let again = service.approve_request(ME, &flow, browser, &addresses);
            assert_eq!(again.await.unwrap().unwrap_err(), ConsentRefusal::Gone);
        })
        .await;
    }

    #[tokio::test]
    async fn a_no_reaches_the_app_and_makes_nothing() {
        // No expectation on the store: a no writes nothing.
        let service = Setup::new(on()).build();
        let addresses = Addresses::new(HERE);
        here(async {
            let (flow, secret) = service.open_request(registered(), "n").unwrap();
            let no = service.deny_request(ME, &flow, Some(&secret), &addresses);
            let redirect_to = no.await.unwrap().unwrap().redirect_to;
            assert!(redirect_to.starts_with("http://127.0.0.1:4711/cb?"));
            assert!(redirect_to.contains("error=access_denied"));
            let yes = service.approve_request(ME, &flow, Some(&secret), &addresses);
            assert_eq!(yes.await.unwrap().unwrap_err(), ConsentRefusal::Gone);
        })
        .await;
    }

    #[tokio::test]
    async fn an_app_that_is_not_what_it_says_gets_no_yes() {
        let unreadable = || {
            let mut documents = MockClientDocumentPort::new();
            documents
                .expect_fetch()
                .returning(|_| Err(ClientDocumentError { reason: "status" }));
            Some(documents)
        };
        let good = "https://claude.ai/cb";
        for (choice, documents, request, expected) in [
            // Claude's document does not list this address: somebody
            // borrowed its name to have the code sent to them.
            (
                on(),
                Some(document()),
                published("https://evil.example/cb"),
                ConsentRefusal::AppUnreadable,
            ),
            (
                on(),
                unreadable(),
                published(good),
                ConsentRefusal::AppUnreadable,
            ),
            // This server does not read such documents.
            (on(), None, published(good), ConsentRefusal::AppUnreadable),
            // Refused before anything is fetched.
            (
                only("chatgpt.com"),
                Some(MockClientDocumentPort::new()),
                published(good),
                ConsentRefusal::AppNotAllowed,
            ),
            (
                AiConnectorChoice::default(),
                None,
                registered(),
                ConsentRefusal::Off,
            ),
        ] {
            let mut setup = Setup::new(choice);
            setup.documents = documents;
            let service = setup.build();
            here(async {
                let (flow, secret) = service.open_request(request, "n").unwrap();
                let refusal = service
                    .approve_request(ME, &flow, Some(&secret), &Addresses::new(HERE))
                    .await
                    .unwrap()
                    .unwrap_err();
                assert_eq!(refusal, expected);
            })
            .await;
        }
    }

    // A person who keeps reloading the page must not make this server ask
    // the app's address again and again: after three tries for one
    // request the answer is no without asking.
    #[tokio::test]
    async fn an_apps_document_is_asked_for_three_times_at_most() {
        let mut documents = MockClientDocumentPort::new();
        documents
            .expect_fetch()
            .times(3)
            .returning(|_| Err(ClientDocumentError { reason: "status" }));
        let mut setup = Setup::new(on());
        setup.documents = Some(documents);
        let service = setup.build();
        here(async {
            let request = published("https://claude.ai/cb");
            let (flow, secret) = service.open_request(request, "n").unwrap();
            for _ in 0..5 {
                let asked = service.request_details(ME, &flow, Some(&secret)).await;
                assert_eq!(asked.unwrap().unwrap_err(), ConsentRefusal::AppUnreadable);
            }
        })
        .await;
    }

    // ── Tokens ─────────────────────────────────────────────────────────

    // The account is asked before the token is used up: a database hiccup
    // in between must not cost the person their connection.
    #[tokio::test]
    async fn an_account_that_cannot_be_read_uses_no_token_up() {
        for (refusal, expected) in [
            (AccountRefusal::Unknown, TokenRefusal::Unavailable),
            (AccountRefusal::NotLive, TokenRefusal::Grant),
            (AccountRefusal::External, TokenRefusal::Grant),
            (AccountRefusal::PasswordChangePending, TokenRefusal::Grant),
        ] {
            let mut setup = Setup::new(on());
            setup
                .store
                .expect_holder_of_refresh()
                .returning(|_| Ok(Some((ME, Utc::now()))));
            setup.store.expect_renew().never();
            let service = setup.build();
            let request = TokenRequest::Refresh {
                refresh_token: "r".into(),
                client_id: None,
            };
            let answer = here(service.issue_tokens(request, None, &account(Err(refusal)))).await;
            assert!(answer.unwrap() == Err(expected), "{refusal:?}");
        }
    }

    // ── Keys ───────────────────────────────────────────────────────────

    fn wanted(name: &str, days: Option<u16>) -> NewAiKeyDto {
        NewAiKeyDto {
            name: name.into(),
            expires_in_days: days,
        }
    }

    #[tokio::test]
    async fn a_key_is_shown_once_and_stored_as_a_hash() {
        let kept: Arc<std::sync::Mutex<Vec<[u8; 32]>>> = Arc::default();
        let mut setup = Setup::new(on());
        let seen = kept.clone();
        setup
            .store
            .expect_create_key()
            .returning(move |_, _, key, _| {
                seen.lock().unwrap().push(key);
                Ok(Some(connection(AiConnectionKind::Key)))
            });
        let service = setup.build();
        let made = here(service.create_key(ME, wanted("  Laptop ", Some(30)))).await;
        let key = made.unwrap().key;
        assert!(key.starts_with(KEY_PREFIX) && key.len() > KEY_PREFIX.len() + 40);
        assert_eq!(*kept.lock().unwrap(), [hash_secret(&key)]);
    }

    #[tokio::test]
    async fn a_key_needs_a_name_a_sane_lifetime_and_the_organizations_yes() {
        use crate::common::errors::ErrorKind::{AccessDenied, InvalidInput};
        let no_keys = AiConnectorChoice {
            personal_keys: false,
            ..on()
        };
        for (choice, name, days, kind) in [
            (on(), " \u{200b}", None, InvalidInput),
            (on(), "a", Some(0), InvalidInput),
            (on(), "a", Some(MAX_KEY_DAYS + 1), InvalidInput),
            (no_keys, "a", None, AccessDenied),
            (AiConnectorChoice::default(), "a", None, AccessDenied),
        ] {
            let service = Setup::new(choice).build();
            let refused = here(service.create_key(ME, wanted(name, days))).await;
            assert_eq!(refused.unwrap_err().kind, kind, "{name:?} {days:?}");
        }
    }

    // ── The allowed apps ───────────────────────────────────────────────

    #[test]
    fn allowed_apps_are_host_names_however_they_are_typed() {
        let typed = |hosts: &[&str]| app_hosts(hosts.iter().map(|h| h.to_string()).collect());
        assert_eq!(
            typed(&[" Claude.AI", "chatgpt.com", "claude.ai", "localhost"]).unwrap(),
            ["chatgpt.com", "claude.ai", "localhost"]
        );
        for wrong in [
            "",
            "https://claude.ai",
            "claude.ai/x",
            "claude.ai:8443",
            "me@claude.ai",
            "*.claude.ai",
            "two hosts",
        ] {
            assert!(typed(&[wrong]).is_err(), "{wrong:?}");
        }
        assert!(app_hosts(vec!["a.example".into(); MAX_ALLOWED_APPS + 1]).is_err());
    }
}
