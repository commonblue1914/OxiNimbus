//! Ports of the AI connector: what an organization allows, what a person
//! has connected, and the document an AI app publishes about itself.
//!
//! What a sign-in code and a refresh token may still do is decided by the
//! pure [`code_step`] and [`refresh_step`], under the row lock the store
//! takes, so that the rules are tested without a database.
//!
//! Design: `docs/architecture/ai-connector.md`.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::application::ports::comment_ports::FileHead;
use crate::common::errors::DomainError;

/// SHA-256 of a key, a token or a code. The secrets themselves are never
/// stored.
pub type SecretHash = [u8; 32];

/// From "Allow" to the app's first token.
pub const CODE_LIFETIME: Duration = Duration::from_secs(60);
/// How long an access token opens the door. ChatGPT and Claude renew it
/// themselves.
pub const ACCESS_LIFETIME: Duration = Duration::from_secs(3600);
/// A connection nobody used for this long ends, so an app a person tried
/// once does not keep its access for good.
pub const IDLE_LIFETIME: Duration = Duration::from_secs(90 * 24 * 3600);
/// A refresh token works once. An app that lost the answer asks again at
/// once; within this window that is a retry, after it a stolen token.
pub const REFRESH_GRACE: Duration = Duration::from_secs(60);
/// How long a token or a connection is remembered after it has run out, so
/// that the audit log says "ran out" and not "never heard of it".
///
/// A used refresh token stays until then too: whoever stole it may have
/// used it long before the app it belongs to comes back with it, and that
/// second use is what gives the thief away.
pub const ENDED_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
/// Most connections one person can have.
pub const MAX_CONNECTIONS: i64 = 50;

// ── What an organization allows ────────────────────────────────────────

/// What happens with files data protection keeps inside the organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProtectedFiles {
    /// AI apps do not get them, as people outside do not.
    Block,
    /// AI apps get them: for organizations that run their own AI.
    Allow,
}

impl AiProtectedFiles {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Allow => "allow",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "block" => Some(Self::Block),
            "allow" => Some(Self::Allow),
            _ => None,
        }
    }
}

/// Where an AI app may call from while the organization has network rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiNetwork {
    /// The rules for the web app and for sync clients apply to it too.
    Follow,
    /// From anywhere. Claude and ChatGPT call from their own data centres,
    /// never from the person's computer.
    Anywhere,
}

impl AiNetwork {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Anywhere => "anywhere",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "follow" => Some(Self::Follow),
            "anywhere" => Some(Self::Anywhere),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConnectorChoice {
    pub enabled: bool,
    pub personal_keys: bool,
    pub protected_files: AiProtectedFiles,
    pub network: AiNetwork,
    /// Hosts of the apps people may connect; `localhost` stands for apps on
    /// their own computer. Empty = any.
    pub allowed_apps: Vec<String>,
}

impl Default for AiConnectorChoice {
    /// What holds for an organization that never chose: off, in both
    /// server modes, and careful once switched on.
    fn default() -> Self {
        Self {
            enabled: false,
            personal_keys: true,
            protected_files: AiProtectedFiles::Block,
            network: AiNetwork::Follow,
            allowed_apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAiConnectorChoice {
    pub choice: AiConnectorChoice,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// The CURRENT tenant's choice (`tenant_context`), under row-level
/// security.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait AiConnectorSettingsPort: Send + Sync + 'static {
    /// `None` when the organization never stored one.
    async fn get(&self) -> Result<Option<StoredAiConnectorChoice>, DomainError>;

    async fn set(&self, choice: &AiConnectorChoice, updated_by: Uuid) -> Result<(), DomainError>;
}

// ── What a person has connected ────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiConnectionKind {
    /// Signed in through the consent page.
    App,
    /// A key the person copied into an app.
    Key,
}

impl AiConnectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Key => "key",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConnection {
    pub id: Uuid,
    pub user_id: Uuid,
    pub kind: AiConnectionKind,
    /// The app's own claim, or the person's name for the key.
    pub name: String,
    /// Where the app takes its answers. `None` for a key.
    pub app_host: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// What the door finds under a presented key or access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedConnection {
    pub connection: AiConnection,
    /// The token or the connection has run out, or nobody used the
    /// connection for [`IDLE_LIFETIME`].
    pub expired: bool,
}

#[derive(Debug, Clone)]
pub struct NewSignInCode {
    pub code: SecretHash,
    pub user_id: Uuid,
    pub client_id: String,
    pub client_name: String,
    pub app_host: String,
    pub redirect_uri: String,
    pub code_challenge: String,
}

/// What an app presents for its first tokens.
#[derive(Debug, Clone)]
pub struct CodeClaim {
    pub code: SecretHash,
    pub client_id: String,
    /// OAuth 2.0 apps repeat it; OAuth 2.1 dropped it, as PKCE already
    /// ties the code to the app that asked for it.
    pub redirect_uri: Option<String>,
    /// `base64url(SHA-256(code_verifier))`.
    pub code_challenge: String,
}

/// The hashes of the tokens to hand out if the claim holds.
#[derive(Debug, Clone, Copy)]
pub struct NewTokens {
    pub access: SecretHash,
    pub refresh: SecretHash,
}

/// Why a code or a refresh token was refused. The app is told
/// `invalid_grant` for each; the audit log gets the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefusal {
    Unknown,
    Expired,
    /// Used before. What the first use started has been ended.
    Reused,
    /// Another client, address or verifier than the code was made for.
    Mismatch,
    /// The person has [`MAX_CONNECTIONS`] already.
    TooMany,
}

impl GrantRefusal {
    /// The `reason` of the audit event. Stable.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "grant_unknown",
            Self::Expired => "grant_expired",
            Self::Reused => "grant_reused",
            Self::Mismatch => "grant_mismatch",
            Self::TooMany => "too_many_connections",
        }
    }
}

/// A stored code as the redeeming transaction reads it.
#[derive(Debug, Clone)]
pub struct StoredCode {
    pub client_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    /// By the database's clock.
    pub expired: bool,
    pub used: bool,
}

/// Whether `claim` may redeem `code`.
///
/// A second use is judged first: whoever presents a used code, also after
/// it ran out or with the wrong details, shows that the code leaked.
pub fn code_step(code: &StoredCode, claim: &CodeClaim) -> Result<(), GrantRefusal> {
    if code.used {
        return Err(GrantRefusal::Reused);
    }
    if code.expired {
        return Err(GrantRefusal::Expired);
    }
    if code.client_id != claim.client_id
        || claim
            .redirect_uri
            .as_ref()
            .is_some_and(|uri| *uri != code.redirect_uri)
        || code.code_challenge != claim.code_challenge
    {
        return Err(GrantRefusal::Mismatch);
    }
    Ok(())
}

/// A stored refresh token as the renewing transaction reads it.
#[derive(Debug, Clone)]
pub struct StoredRefresh {
    pub client_id: String,
    /// By the database's clock.
    pub expired: bool,
    /// How long ago it was used, if it was.
    pub used_for: Option<Duration>,
}

/// Whether a refresh token may be renewed for `client_id` (`None` when the
/// app did not say who it is; it need not, holding the token).
pub fn refresh_step(token: &StoredRefresh, client_id: Option<&str>) -> Result<(), GrantRefusal> {
    if client_id.is_some_and(|id| id != token.client_id) {
        return Err(GrantRefusal::Mismatch);
    }
    if token.used_for.is_some_and(|ago| ago > REFRESH_GRACE) {
        return Err(GrantRefusal::Reused);
    }
    if token.expired {
        return Err(GrantRefusal::Expired);
    }
    Ok(())
}

/// The CURRENT tenant's connections (`tenant_context`), under row-level
/// security.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait AiConnectionStorePort: Send + Sync + 'static {
    /// Newest first. Without those that have run out.
    async fn list(&self, user_id: Uuid) -> Result<Vec<AiConnection>, DomainError>;

    /// `Ok(None)` when the person has [`MAX_CONNECTIONS`] already.
    async fn create_key(
        &self,
        user_id: Uuid,
        name: &str,
        key: SecretHash,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<Option<AiConnection>, DomainError>;

    /// The connection a key or an access token opens. Never answers for a
    /// refresh token.
    async fn find(&self, token: SecretHash) -> Result<Option<PresentedConnection>, DomainError>;

    async fn touch(&self, connection_id: Uuid) -> Result<(), DomainError>;

    /// `false` when the person has no such connection.
    async fn delete(&self, user_id: Uuid, connection_id: Uuid) -> Result<bool, DomainError>;

    /// Returns how many.
    async fn delete_all_of(&self, user_id: Uuid) -> Result<u64, DomainError>;

    async fn store_code(&self, code: &NewSignInCode) -> Result<(), DomainError>;

    /// Whose account a code or a refresh token is for, and since when,
    /// without using it up.
    async fn holder_of_code(
        &self,
        code: SecretHash,
    ) -> Result<Option<(Uuid, DateTime<Utc>)>, DomainError>;
    async fn holder_of_refresh(
        &self,
        token: SecretHash,
    ) -> Result<Option<(Uuid, DateTime<Utc>)>, DomainError>;

    /// Use a code up: make the connection and its first tokens.
    async fn redeem_code(
        &self,
        claim: &CodeClaim,
        tokens: NewTokens,
    ) -> Result<Result<AiConnection, GrantRefusal>, DomainError>;

    /// Use a refresh token up: the next pair of tokens.
    async fn renew(
        &self,
        refresh: SecretHash,
        client_id: Option<String>,
        tokens: NewTokens,
    ) -> Result<Result<AiConnection, GrantRefusal>, DomainError>;

    /// An app gives up its access (RFC 7009). By either of its tokens.
    async fn revoke(&self, token: SecretHash) -> Result<Option<AiConnection>, DomainError>;

    /// Remove what ran out, or lay unused past [`IDLE_LIFETIME`], more than
    /// [`ENDED_KEPT`] ago.
    async fn purge(&self) -> Result<u64, DomainError>;
}

// ── The account behind a connection ────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRefusal {
    /// Deactivated, deleted, moved, or signed out everywhere since.
    NotLive,
    /// Guests do not connect AI apps.
    External,
    /// An administrator reset the password; the person must choose a new
    /// one first.
    PasswordChangePending,
    /// It could not be read. Not a refusal of the person.
    Unknown,
}

/// Whether an account may still use a connection it made at `since`. Asked
/// at every call: a connection outlives sign-ins, not the account.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait LiveAccountPort: Send + Sync {
    async fn check(&self, user_id: Uuid, since: DateTime<Utc>) -> Result<(), AccountRefusal>;
}

// ── What an app publishes about itself ─────────────────────────────────

/// The parts of a client ID metadata document that are used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientDocument {
    pub name: Option<String>,
    pub redirect_uris: Vec<String>,
}

/// A client ID metadata document could not be read. Shown to nobody but
/// the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientDocumentError {
    /// Stable, for the audit log.
    pub reason: &'static str,
}

/// Reads the document behind an app's `https://` client id. The address
/// comes from whoever starts a sign-in, so an implementation must only
/// reach public hosts.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait ClientDocumentPort: Send + Sync + 'static {
    async fn fetch(&self, client_id: &str) -> Result<ClientDocument, ClientDocumentError>;
}

// ── A file's text ──────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiFileText {
    Text {
        text: String,
        /// The text was cut off: the file has more than is kept of it.
        cut_off: bool,
    },
    /// Read, and there is no text in it (a scan without OCR, say).
    Empty,
    /// Not a kind of file text can be read from.
    Unsupported,
    TooLarge,
    /// The document has to be read first, and every reader is taken. Not
    /// for long.
    Busy,
}

/// A file's text for AI apps. No permission check: `AiFilesService` asks
/// first.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait AiFileTextPort: Send + Sync + 'static {
    /// The live (not trashed) file, or `NotFound`.
    async fn head(&self, file_id: Uuid) -> Result<FileHead, DomainError>;

    /// The text of exactly the content `head` names, whatever the file
    /// holds by now.
    ///
    /// `judged_only`: data protection let this content out by what it read
    /// of it, so nothing beyond that may be handed out. `person` is who it
    /// is for: one person has one document read at a time.
    async fn text(
        &self,
        head: &FileHead,
        person: Uuid,
        judged_only: bool,
    ) -> Result<AiFileText, DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> StoredCode {
        StoredCode {
            client_id: "app".into(),
            redirect_uri: "https://app.example/cb".into(),
            code_challenge: "abc".into(),
            expired: false,
            used: false,
        }
    }

    fn claim() -> CodeClaim {
        CodeClaim {
            code: [0; 32],
            client_id: "app".into(),
            redirect_uri: Some("https://app.example/cb".into()),
            code_challenge: "abc".into(),
        }
    }

    #[test]
    fn a_code_works_for_exactly_what_it_was_made_for() {
        assert_eq!(code_step(&code(), &claim()), Ok(()));
        let silent = CodeClaim {
            redirect_uri: None,
            ..claim()
        };
        assert_eq!(code_step(&code(), &silent), Ok(()));
        let others = [
            CodeClaim {
                client_id: "other".into(),
                ..claim()
            },
            CodeClaim {
                redirect_uri: Some("https://app.example/cb/".into()),
                ..claim()
            },
            CodeClaim {
                code_challenge: "abd".into(),
                ..claim()
            },
        ];
        for other in others {
            assert_eq!(code_step(&code(), &other), Err(GrantRefusal::Mismatch));
        }
    }

    #[test]
    fn a_used_code_counts_as_reused_whatever_else_is_wrong() {
        let used = StoredCode {
            used: true,
            expired: true,
            ..code()
        };
        let wrong = CodeClaim {
            client_id: "other".into(),
            ..claim()
        };
        assert_eq!(code_step(&used, &wrong), Err(GrantRefusal::Reused));
        let expired = StoredCode {
            expired: true,
            ..code()
        };
        assert_eq!(code_step(&expired, &claim()), Err(GrantRefusal::Expired));
    }

    #[test]
    fn a_refresh_token_works_once_with_a_moment_for_retries() {
        let fresh = StoredRefresh {
            client_id: "app".into(),
            expired: false,
            used_for: None,
        };
        assert_eq!(refresh_step(&fresh, Some("app")), Ok(()));
        assert_eq!(refresh_step(&fresh, None), Ok(()));
        assert_eq!(
            refresh_step(&fresh, Some("other")),
            Err(GrantRefusal::Mismatch)
        );

        let used = |ago| StoredRefresh {
            used_for: Some(ago),
            ..fresh.clone()
        };
        assert_eq!(refresh_step(&used(REFRESH_GRACE), None), Ok(()));
        let late = REFRESH_GRACE + Duration::from_secs(1);
        assert_eq!(refresh_step(&used(late), None), Err(GrantRefusal::Reused));
        // A stranger who guesses wrong about the client must not be able to
        // end the connection.
        assert_eq!(
            refresh_step(&used(late), Some("other")),
            Err(GrantRefusal::Mismatch)
        );

        let expired = StoredRefresh {
            expired: true,
            ..fresh
        };
        assert_eq!(refresh_step(&expired, None), Err(GrantRefusal::Expired));
    }

    #[test]
    fn an_organization_that_never_chose_has_it_off_and_careful() {
        let choice = AiConnectorChoice::default();
        assert!(!choice.enabled);
        assert_eq!(choice.protected_files, AiProtectedFiles::Block);
        assert_eq!(choice.network, AiNetwork::Follow);
    }
}
