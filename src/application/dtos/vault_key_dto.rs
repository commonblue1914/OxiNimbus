//! DTOs for vault keys (`/api/vault`). Every byte string travels as
//! standard base64 with padding. Nothing here is a secret the server can
//! use: private halves and the master key arrive already wrapped in the
//! browser. Design: `docs/architecture/vault-keys.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `GET /api/vault/status`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct VaultStatusDto {
    /// Whether the operator has vault keys on. `false`: every other
    /// `/api/vault` route answers 404.
    pub enabled: bool,
    /// Whether the caller has set up their key set.
    pub has_keys: bool,
}

/// How the browser turned a secret into the key that wraps the master
/// key.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VaultKdfDto {
    /// `argon2id` for a passphrase, `hkdf-sha256` for a recovery phrase.
    pub name: String,
    /// Argon2id memory in KiB, at least 65536. Absent for `hkdf-sha256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub memory_kib: Option<u32>,
    /// Argon2id passes, at least 3. Absent for `hkdf-sha256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub iterations: Option<u32>,
    /// Argon2id lanes. Absent for `hkdf-sha256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub parallelism: Option<u32>,
}

/// One wrapped copy of the master key, as sent by the browser.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VaultKeyWrapInputDto {
    pub kdf: VaultKdfDto,
    /// Base64, 16 to 64 bytes.
    pub salt: String,
    /// Base64, 60 bytes: nonce, the encrypted master key, tag.
    pub wrapped_master: String,
}

/// One wrapped copy of the master key, as stored.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct VaultKeyWrapDto {
    /// `passphrase` or `recovery`.
    pub method: String,
    pub kdf: VaultKdfDto,
    pub salt: String,
    pub wrapped_master: String,
    pub created_at: DateTime<Utc>,
}

/// `GET /api/vault/keys`: the caller's own key set. Never anybody else's
/// wraps.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct VaultKeysDto {
    /// Layout and algorithm set. `2`: X25519 with ML-KEM-1024, Ed25519,
    /// AES-256-GCM. `1`, the first layout, differs in ML-KEM-768.
    pub format: i16,
    /// Base64: X25519 public key (32 bytes), then the ML-KEM one (1568
    /// bytes in format 2, 1184 in format 1).
    pub kem_public: String,
    /// Base64, 32 bytes: Ed25519 public key.
    pub sig_public: String,
    /// Base64, 64 bytes: the signing key's signature over the format,
    /// the owner's id and both public halves.
    pub key_proof: String,
    /// Base64: the private halves, wrapped by the master key.
    pub wrapped_private: String,
    pub wraps: Vec<VaultKeyWrapDto>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The two wraps a new key set starts with. Both are required: nobody
/// gets a vault key without a recovery phrase.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NewVaultKeyWrapsDto {
    pub passphrase: VaultKeyWrapInputDto,
    pub recovery: VaultKeyWrapInputDto,
}

/// Body of `POST /api/vault/keys`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateVaultKeysDto {
    pub format: i16,
    pub kem_public: String,
    pub sig_public: String,
    pub key_proof: String,
    pub wrapped_private: String,
    /// Base64, 32 bytes, derived from the master key. The server keeps
    /// only its SHA-256 and asks for the value again before a wrap is
    /// replaced.
    pub verifier: String,
    pub wraps: NewVaultKeyWrapsDto,
}

/// Body of `PUT /api/vault/keys/wraps/{method}`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReplaceVaultKeyWrapDto {
    /// The value given as `verifier` when the key set was made. Only a
    /// browser that has the master key open can derive it.
    pub verifier: String,
    /// How the browser unlocked for this change: `passphrase` or
    /// `recovery`. Recorded in the audit log; a recovery is worth an
    /// administrator's notice.
    pub unlocked_with: String,
    pub wrap: VaultKeyWrapInputDto,
}
