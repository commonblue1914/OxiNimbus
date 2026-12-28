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
