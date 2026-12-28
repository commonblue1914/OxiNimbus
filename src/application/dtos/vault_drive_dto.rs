//! DTOs for vault drives (`/api/vault/drives`, `/folders`, `/files`,
//! `/items`). Every byte string travels as standard base64 with padding
//! and was made in the browser: the server can open none of it. Design:
//! `docs/architecture/vault-drives.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// `POST /api/vault/drives`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateVaultDriveDto {
    /// Chosen by the browser (a random UUID), so the key wrap and the
    /// encrypted name are bound to the vault before it exists. Refused
    /// when taken.
    pub drive_id: Uuid,
    /// Base64, 29 to 4096 bytes: the vault's name, encrypted.
    pub enc_meta: String,
    /// Base64, 1661 bytes (1181 for a key set of the older format 1): the
    /// vault key wrapped to the caller's own
    /// public key.
    pub wrap: String,
    /// Base64, 64 bytes: the caller's signature over the wrap.
    pub signature: String,
}

/// A vault as its member sees it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultDriveDto {
    pub drive_id: Uuid,
    /// The vault's top folder: list it to see what is inside.
    pub root_folder_id: Uuid,
    pub format: i16,
    /// The key version new items are written under.
    pub key_version: i32,
    pub enc_meta: String,
    /// The caller's wrapped copy of the vault key.
    pub wrap: String,
    pub signature: String,
    /// Who made the wrap. The browser checks the signature against this
    /// person's public key.
    pub wrapped_by: Uuid,
    /// Bytes of ciphertext the vault may hold. Absent: no limit of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub quota_bytes: Option<i64>,
    pub used_bytes: i64,
    pub created_at: DateTime<Utc>,
    /// The caller's role in the vault: `owner`, `editor` or `viewer`.
    pub role: String,
    /// Somebody who held this vault's key lost access. An owner's browser
    /// replaces the key; for everybody else this is information.
    pub rotation_due: bool,
    /// Earlier keys, newest first. Each opens with the key one version
    /// above it, so a member who holds the current key reaches all of
    /// them. Empty until a key has been replaced.
    pub key_history: Vec<VaultKeyHistoryDto>,
}

/// An earlier vault key, sealed in the browser under the key that
/// replaced it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultKeyHistoryDto {
    /// The version of the key inside.
    pub key_version: i32,
    /// Base64, 61 bytes.
    pub sealed: String,
}

/// `POST /api/vault/folders`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateVaultFolderDto {
    /// Chosen by the browser (a random UUID). Refused when taken.
    pub id: Uuid,
    pub parent_id: Uuid,
    pub key_version: i32,
    /// Base64, 29 to 4096 bytes: the folder's name, encrypted.
    pub enc_meta: String,
}

/// `PATCH /api/vault/items/{kind}/{id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateVaultItemDto {
    pub key_version: i32,
    /// The item's encrypted details, made anew: they are bound to the
    /// folder the item is in, so a move needs new ones too.
    pub enc_meta: String,
    /// Present: move the item into this folder of the same vault.
    #[serde(default)]
    #[schema(nullable)]
    pub parent_id: Option<Uuid>,
}

/// A folder or file inside a vault.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultItemDto {
    pub id: Uuid,
    /// `file` or `folder`.
    pub kind: String,
    pub parent_id: Uuid,
    /// Absent together with `enc_meta` when the item's details are
    /// missing: the browser shows it as unreadable.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub key_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub enc_meta: Option<String>,
    /// Bytes of ciphertext stored. Files only.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable)]
    pub size: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Query of `POST /api/vault/files`.
#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
pub struct UploadVaultFileQuery {
    /// Chosen by the browser (a random UUID) and written into the file's
    /// header before it is encrypted. Refused when taken.
    pub id: Uuid,
    pub parent_id: Uuid,
    pub key_version: i32,
}

/// The public halves of a person's vault key set
/// (`GET /api/vault/people/{user_id}/keys`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultPersonKeysDto {
    pub user_id: Uuid,
    pub username: String,
    pub format: i16,
    /// Base64: the X25519 and ML-KEM public keys.
    pub kem_public: String,
    /// Base64, 32 bytes: the Ed25519 public key.
    pub sig_public: String,
    /// Base64, 64 bytes: the person's signature tying the two together.
    /// The browser checks it; the server cannot make one.
    pub key_proof: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultMemberDto {
    pub user_id: Uuid,
    pub username: String,
    /// `owner`, `editor` or `viewer`.
    pub role: String,
    /// `false`: listed, but holds no copy of the current key and can open
    /// nothing until an owner hands it over.
    pub has_key: bool,
}

/// `GET /api/vault/drives/{id}/members`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultMembersDto {
    pub members: Vec<VaultMemberDto>,
    pub rotation_due: bool,
}

/// `POST /api/vault/drives/{id}/members`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AddVaultMemberDto {
    pub user_id: Uuid,
    /// `owner`, `editor` or `viewer`.
    pub role: String,
    /// The vault's key version the wrap was made for. Refused when the
    /// key was replaced in the meantime.
    pub key_version: i32,
    /// Base64: the vault key wrapped to this person's public key.
    pub wrap: String,
    /// Base64, 64 bytes: the caller's signature over the wrap.
    pub signature: String,
}

/// `PATCH /api/vault/drives/{id}/members/{user_id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetVaultMemberRoleDto {
    /// `owner`, `editor` or `viewer`.
    pub role: String,
}

/// One member's copy of a new vault key.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VaultMemberWrapDto {
    pub user_id: Uuid,
    pub wrap: String,
    pub signature: String,
}

/// `POST /api/vault/drives/{id}/key`: replace the vault's key.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RotateVaultKeyDto {
    /// The new version: the current one plus one.
    pub key_version: i32,
    /// Base64: the vault's name, sealed again under the new key.
    pub enc_meta: String,
    /// Base64, 61 bytes: the key being replaced, sealed under the new one.
    pub previous_key: String,
    /// The new key for every person who keeps access, the caller
    /// included. A member left out stays listed without a key.
    pub wraps: Vec<VaultMemberWrapDto>,
    /// Present: this person is taken out of the vault in the same step.
    #[serde(default)]
    #[schema(nullable)]
    pub remove: Option<Uuid>,
}

/// What the caller recorded about another person's public key
/// (`GET /api/vault/pins`, `PUT /api/vault/pins/{subject_id}`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct VaultKeyPinDto {
    pub subject_id: Uuid,
    /// Base64, 32 bytes: SHA-256 over the subject's public halves.
    pub key_hash: String,
    /// Base64, 64 bytes: the caller's own signature. The browser checks
    /// it and ignores a pin it did not sign.
    pub signature: String,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PutVaultKeyPinDto {
    pub key_hash: String,
    pub signature: String,
}

/// `PUT /api/vault/drives/{id}/own-key`: the caller's copy of the vault
/// key, wrapped again by the caller.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptVaultKeyDto {
    pub key_version: i32,
    pub wrap: String,
    pub signature: String,
}
