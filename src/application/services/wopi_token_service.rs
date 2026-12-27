//! WOPI access token service.
//!
//! Generates and validates WOPI-scoped JWT tokens that are separate from
//! the regular authentication tokens. Uses the same `jsonwebtoken` crate
//! but with a distinct `scope: "wopi"` claim to prevent token confusion.

use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};

use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;

/// JWT claims for WOPI access tokens.
///
/// A token names everything an editor may use it for: the person, one
/// file, one editor, one organization. What the person may do with the
/// file is looked up again at every request; `can_write` only narrows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WopiTokenClaims {
    /// User ID
    pub sub: String,
    /// File ID this token grants access to
    pub file_id: String,
    /// Whether the user can write (edit) the file
    pub can_write: bool,
    /// Token scope — always "wopi" to distinguish from auth tokens
    pub scope: String,
    /// Display name for the editor UI
    pub username: String,
    /// Expiration timestamp (seconds since Unix epoch)
    pub exp: i64,
    /// Issued at timestamp
    pub iat: i64,
    /// The organization, by the rule of every signed credential
    /// (`tenant_context::claim_for_minting`): absent = the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tid: Option<String>,
    /// The editor profile it was made for. Absent in tokens from before
    /// there were several: the server's first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// The `host[:port]` the person uses, on a server where each
    /// organization has its own: requests of the editor may arrive under
    /// another name, and links back must lead to this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The person may not change the file, and sees it in a session of its
    /// own, away from those who do: see `wopi_session::wopi_src`. Not the
    /// same as `can_write: false`, which someone who only opened it to
    /// read has too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apart: bool,
}

/// What a new token is for.
#[derive(Debug, Clone, Copy)]
pub struct WopiGrant<'a> {
    pub file_id: &'a str,
    pub user_id: &'a str,
    pub username: &'a str,
    pub editor: &'a str,
    pub can_write: bool,
    /// See [`WopiTokenClaims::apart`].
    pub apart: bool,
}

/// Service for generating and validating WOPI access tokens.
pub struct WopiTokenService {
    /// Pre-built signing key — `EncodingKey::from_secret` copies the secret into
    /// a fresh `Vec` on each call, so build it once (mirrors `JwtTokenService`).
    encoding_key: EncodingKey,
    /// Pre-built verification key — same copy-per-call cost as `encoding_key`.
    decoding_key: DecodingKey,
    /// Pre-built HS256 validation config — `Validation::new` allocates a
    /// `required_spec_claims` HashSet + an `algorithms` Vec; Office/Collabora
    /// hosts poll `validate_token` continuously (benches/ROUND19.md §M2).
    validation: Validation,
    token_ttl_secs: i64,
}

impl WopiTokenService {
    pub fn new(secret: String, token_ttl_secs: i64) -> Self {
        Self {
            encoding_key: EncodingKey::from_secret(secret.as_bytes()),
            decoding_key: DecodingKey::from_secret(secret.as_bytes()),
            validation: Validation::new(Algorithm::HS256),
            token_ttl_secs,
        }
    }

    /// A new token for one person, file and editor, in the current
    /// organization.
    ///
    /// Returns `(token_string, expiration_unix_ms)`.
    pub fn mint(&self, grant: WopiGrant<'_>) -> Result<(String, i64), DomainError> {
        let now = Utc::now().timestamp();
        self.sign(&WopiTokenClaims {
            sub: grant.user_id.to_string(),
            file_id: grant.file_id.to_string(),
            can_write: grant.can_write,
            scope: "wopi".to_string(),
            username: grant.username.to_string(),
            exp: now + self.token_ttl_secs,
            iat: now,
            tid: tenant_context::claim_for_minting().map_err(|_| {
                DomainError::internal_error("WopiTokenService", "no tenant in scope to mint for")
            })?,
            editor: Some(grant.editor.to_string()),
            host: tenant_context::request_authority().map(|h| h.to_string()),
            apart: grant.apart,
        })
    }

    /// A token for `file_id` out of one that was just presented, for the
    /// same person and editor. It ends when that one does: passing a
    /// token on must not make it live longer.
    pub fn derive(
        &self,
        presented: &WopiTokenClaims,
        file_id: &str,
        can_write: bool,
        apart: bool,
    ) -> Result<(String, i64), DomainError> {
        self.sign(&WopiTokenClaims {
            file_id: file_id.to_string(),
            can_write: can_write && presented.can_write,
            apart: apart || presented.apart,
            ..presented.clone()
        })
    }

    fn sign(&self, claims: &WopiTokenClaims) -> Result<(String, i64), DomainError> {
        let token = encode(&Header::default(), claims, &self.encoding_key).map_err(|e| {
            DomainError::new(
                ErrorKind::InternalError,
                "WopiTokenService",
                format!("Failed to generate WOPI token: {}", e),
            )
        })?;
        Ok((token, claims.exp * 1000))
    }

    /// Validate a WOPI access token and extract its claims.
    pub fn validate_token(&self, token: &str) -> Result<WopiTokenClaims, DomainError> {
        let token_data = decode::<WopiTokenClaims>(token, &self.decoding_key, &self.validation)
            .map_err(|e| match e.kind() {
                jsonwebtoken::errors::ErrorKind::ExpiredSignature => DomainError::new(
                    ErrorKind::AccessDenied,
                    "WopiTokenService",
                    "WOPI token expired",
                ),
                _ => DomainError::new(
                    ErrorKind::AccessDenied,
                    "WopiTokenService",
                    format!("Invalid WOPI token: {}", e),
                ),
            })?;

        let claims = token_data.claims;

        if claims.scope != "wopi" {
            return Err(DomainError::new(
                ErrorKind::AccessDenied,
                "WopiTokenService",
                "Token is not a WOPI token",
            ));
        }

        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> WopiTokenService {
        WopiTokenService::new("test_secret_at_least_32_bytes_long!!".to_string(), 3600)
    }

    fn grant(can_write: bool) -> WopiGrant<'static> {
        WopiGrant {
            file_id: "file-123",
            user_id: "user-456",
            username: "test_user",
            editor: "collabora",
            can_write,
            apart: false,
        }
    }

    #[test]
    fn test_generate_and_validate() {
        let svc = service();
        let (token, ttl_ms) = svc.mint(grant(true)).expect("Should generate token");

        let claims = svc.validate_token(&token).expect("Should validate");
        assert_eq!(claims.file_id, "file-123");
        assert_eq!(claims.sub, "user-456");
        assert!(claims.can_write);
        assert_eq!(claims.scope, "wopi");
        assert_eq!(claims.username, "test_user");
        assert_eq!(claims.editor.as_deref(), Some("collabora"));

        // access_token_ttl must be absolute UNIX time in milliseconds.
        assert_eq!(ttl_ms, claims.exp * 1000);
        assert!(ttl_ms > claims.iat * 1000);
    }

    #[test]
    fn test_reject_invalid_token() {
        let svc = service();
        let result = svc.validate_token("garbage");
        assert!(result.is_err());
    }

    #[test]
    fn test_reject_wrong_secret() {
        let svc1 = service();
        let svc2 = WopiTokenService::new("different_secret_also_32_bytes!!".to_string(), 3600);

        let (token, _) = svc1.mint(grant(false)).expect("Should generate");
        let result = svc2.validate_token(&token);
        assert!(result.is_err());
    }

    #[test]
    fn test_read_only_token() {
        let svc = service();
        let (token, _) = svc.mint(grant(false)).expect("Should generate");
        let claims = svc.validate_token(&token).expect("Should validate");
        assert!(!claims.can_write);
    }

    /// The page that hosts the editor used to mint a fresh day out of any
    /// valid token, so an address copied once worked for ever.
    #[test]
    fn a_derived_token_never_outlives_or_outranks_the_presented_one() {
        let svc = service();
        let mut presented = svc
            .validate_token(&svc.mint(grant(false)).expect("mint").0)
            .expect("valid");
        presented.exp -= 1800;
        presented.iat -= 1800;
        let (token, ttl_ms) = svc
            .derive(&presented, "file-789", true, false)
            .expect("Should derive");
        let claims = svc.validate_token(&token).expect("Should validate");
        assert_eq!(ttl_ms, presented.exp * 1000);
        assert_eq!((claims.exp, claims.iat), (presented.exp, presented.iat));
        assert_eq!(claims.file_id, "file-789");
        assert_eq!(claims.sub, presented.sub);
        assert_eq!(claims.editor, presented.editor);
        assert!(!claims.can_write, "a read-only token stays read-only");
    }

    /// A reader's session is kept apart from the editors' (see
    /// `wopi_session::wopi_src`), also after the page that hosts it made a
    /// new token out of the presented one.
    #[test]
    fn a_session_apart_stays_apart() {
        let svc = service();
        let reader = WopiGrant {
            apart: true,
            ..grant(false)
        };
        let presented = svc
            .validate_token(&svc.mint(reader).expect("mint").0)
            .expect("valid");
        let (token, _) = svc
            .derive(&presented, "file-123", true, false)
            .expect("derive");
        let claims = svc.validate_token(&token).expect("valid");
        assert!(claims.apart);
        assert!(!claims.can_write);
    }

    /// Tokens in open documents when the server is upgraded carry none of
    /// the newer claims and must keep working.
    #[test]
    fn a_token_from_before_there_were_editors_is_read() {
        let old = r#"{"sub":"u","file_id":"f","can_write":true,"scope":"wopi",
                      "username":"n","exp":9999999999,"iat":1}"#;
        let claims: WopiTokenClaims = serde_json::from_str(old).expect("readable");
        assert_eq!((claims.tid, claims.editor, claims.host), (None, None, None));
        assert!(!claims.apart);
    }
}
