//! Vault drives: what the server stores for a drive whose content is
//! encrypted in the browser, and the store behind it.
//!
//! Every byte string here (`enc_meta`, `wrap`, `signature`, a file's
//! blob) is made in the browser and opaque to the server. The server
//! checks sizes and the few header fields that are public by design, so
//! that a client fault is refused instead of stored, and nothing more.
//! Layouts: `docs/architecture/vault-drives.md`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;

/// The only layout this server stores. A browser that knows a newer one
/// must not write it here until the server does too.
pub const VAULT_DRIVE_FORMAT: i16 = 1;

/// Size of a wrapped vault key: a version byte, an X25519 public key, an
/// ML-KEM ciphertext and the AES-GCM box of the vault key. The version
/// byte is the receiver's key-set format, which decides the ML-KEM size
/// (1568 bytes for ML-KEM-1024, 1088 for ML-KEM-768).
pub const fn key_wrap_len(version: u8) -> Option<usize> {
    let ciphertext = match version {
        1 => 1088,
        2 => 1568,
        _ => return None,
    };
    Some(1 + 32 + ciphertext + 12 + 32 + 16)
}
pub const SIGNATURE_LEN: usize = 64;

/// Version byte, nonce and tag around at least one byte.
pub const ENC_META_MIN: usize = 1 + 12 + 16;
/// A name of 255 characters, a type, a size and a date fit several times.
pub const ENC_META_MAX: usize = 4096;

/// First bytes of every encrypted file.
pub const FILE_MAGIC: &[u8; 4] = b"OXNV";
/// Magic, format, key version, drive id, file id, chunk size, nonce
/// prefix and the wrapped content key.
pub const FILE_HEADER_LEN: usize = 4 + 1 + 4 + 16 + 16 + 4 + 7 + 60;
/// Header fields the server compares with the request: everything up to
/// and including the file id.
pub const FILE_HEADER_CHECKED_LEN: usize = 4 + 1 + 4 + 16 + 16;
/// The shortest encrypted file: a header and the tag of one empty chunk.
pub const FILE_MIN_LEN: u64 = (FILE_HEADER_LEN + 16) as u64;

/// Why the public part of an encrypted file's header does not fit the
/// request it came with. Stable keys: they are audit `reason` values.
pub fn check_file_header(
    header: &[u8],
    drive_id: Uuid,
    file_id: Uuid,
    key_version: i32,
) -> Result<(), &'static str> {
    if header.len() < FILE_HEADER_CHECKED_LEN {
        return Err("file_too_short");
    }
    if &header[0..4] != FILE_MAGIC {
        return Err("file_not_encrypted");
    }
    if i16::from(header[4]) != VAULT_DRIVE_FORMAT {
        return Err("file_format_unsupported");
    }
    let version = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
    if i64::from(version) != i64::from(key_version) {
        return Err("file_key_version_mismatch");
    }
    if header[9..25] != drive_id.as_bytes()[..] {
        return Err("file_drive_mismatch");
    }
    if header[25..41] != file_id.as_bytes()[..] {
        return Err("file_id_mismatch");
    }
    Ok(())
}

pub fn check_enc_meta(enc_meta: &[u8]) -> Result<(), &'static str> {
    if enc_meta.len() < ENC_META_MIN || enc_meta.len() > ENC_META_MAX {
        return Err("enc_meta_size");
    }
    if i16::from(enc_meta[0]) != VAULT_DRIVE_FORMAT {
        return Err("enc_meta_format");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultItemKind {
    File,
    Folder,
}

impl VaultItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            VaultItemKind::File => "file",
            VaultItemKind::Folder => "folder",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "file" => Some(VaultItemKind::File),
            "folder" => Some(VaultItemKind::Folder),
            _ => None,
        }
    }
}

/// A vault key wrapped to one person.
#[derive(Debug, Clone)]
pub struct DriveKeyWrap {
    pub key_version: i32,
    pub wrap: Vec<u8>,
    pub signature: Vec<u8>,
    pub wrapped_by: Uuid,
}

impl DriveKeyWrap {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Some(&version) = self.wrap.first() else {
            return Err("wrap_size");
        };
        let Some(expected) = key_wrap_len(version) else {
            return Err("wrap_format");
        };
        if self.wrap.len() != expected {
            return Err("wrap_size");
        }
        if self.signature.len() != SIGNATURE_LEN {
            return Err("signature_size");
        }
        Ok(())
    }
}

/// A vault as its member sees it: the drive, the encrypted name and the
/// member's own wrapped copy of the key.
#[derive(Debug, Clone)]
pub struct VaultDrive {
    pub drive_id: Uuid,
    pub root_folder_id: Uuid,
    pub format: i16,
    pub key_version: i32,
    pub enc_meta: Vec<u8>,
    pub quota_bytes: Option<i64>,
    pub used_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub wrap: DriveKeyWrap,
    /// The caller's role on the vault's drive: `owner`, `editor`, `viewer`.
    pub role: String,
    /// See [`VaultMembers::rotation_due`]. Only an owner can act on it.
    pub rotation_due: bool,
    /// Earlier keys, newest first, each sealed under its successor.
    pub key_history: Vec<KeyHistoryBox>,
}

pub struct NewVaultDrive {
    /// Chosen by the browser, so the key wrap and the encrypted name can
    /// be bound to the drive before it exists.
    pub drive_id: Uuid,
    pub owner_id: Uuid,
    pub quota_bytes: Option<i64>,
    pub enc_meta: Vec<u8>,
    pub wrap: DriveKeyWrap,
}

/// A folder or file inside a vault. `name` and friends are in `enc_meta`.
#[derive(Debug, Clone)]
pub struct VaultItem {
    pub id: Uuid,
    pub kind: VaultItemKind,
    pub parent_id: Uuid,
    /// `None` when the row exists without its encrypted details, which a
    /// fault can leave behind and the browser shows as unreadable.
    pub key_version: Option<i32>,
    pub enc_meta: Option<Vec<u8>>,
    /// Size of the stored ciphertext. Files only.
    pub size: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Where a vault item sits, for the checks before a change.
#[derive(Debug, Clone, Copy)]
pub struct VaultItemPlace {
    pub drive_id: Uuid,
    /// `None` for a vault's top folder.
    pub parent_id: Option<Uuid>,
}

/// Version byte, nonce and the AES-256-GCM box of a 32-byte key: an
/// earlier vault key sealed under the key that replaced it.
pub const KEY_HISTORY_BOX_LEN: usize = 1 + 12 + 32 + 16;
/// SHA-256 over a person's public halves.
pub const KEY_HASH_LEN: usize = 32;
/// A rotation rewraps the key to every member in one request. A vault is
/// for a team, not an organization: past this an owner splits it.
pub const MAX_VAULT_MEMBERS: usize = 200;

/// An earlier vault key, sealed under the key of `key_version + 1`.
#[derive(Debug, Clone)]
pub struct KeyHistoryBox {
    pub key_version: i32,
    pub sealed: Vec<u8>,
}

/// The roles a vault member can hold. The others have no meaning where
/// the server can show no preview and take no comment.
pub fn vault_role(role: &str) -> Option<&'static str> {
    match role {
        "viewer" => Some("viewer"),
        "editor" => Some("editor"),
        "owner" => Some("owner"),
        _ => None,
    }
}

/// The public halves of a person's vault key set, for whoever wraps a
/// vault key to them or checks a signature of theirs.
#[derive(Debug, Clone)]
pub struct PersonKeys {
    pub user_id: Uuid,
    pub username: String,
    pub format: i16,
    pub kem_public: Vec<u8>,
    pub sig_public: Vec<u8>,
    pub key_proof: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct VaultMember {
    pub user_id: Uuid,
    pub username: String,
    /// `owner`, `editor` or `viewer`; another role's name when a grant
    /// was written around the vault doors.
    pub role: String,
    /// Holds a copy of the vault's current key. `false`: sees the vault
    /// in no list and can open nothing until an owner hands them the key.
    pub has_key: bool,
}

#[derive(Debug, Clone)]
pub struct VaultMembers {
    pub members: Vec<VaultMember>,
    /// Somebody who held the key no longer should: the mark on the vault,
    /// or a copy of the current key held by a person without a grant.
    pub rotation_due: bool,
}

/// A vault key wrapped to one member, in a request that hands out a key.
#[derive(Debug, Clone)]
pub struct MemberKeyWrap {
    pub user_id: Uuid,
    pub wrap: Vec<u8>,
    pub signature: Vec<u8>,
}

/// A vault's next key, as an owner's browser made it.
#[derive(Debug, Clone)]
pub struct KeyRotation {
    pub drive_id: Uuid,
    /// The new version: the current one plus one.
    pub key_version: i32,
    /// The vault's name, sealed again under the new key.
    pub enc_meta: Vec<u8>,
    /// The key being replaced, sealed under the new one.
    pub previous_key: Vec<u8>,
    /// The new key for every person who stays, the caller included.
    pub wraps: Vec<MemberKeyWrap>,
    /// Taken out in the same transaction, so there is no moment at which
    /// they are out and the old key is still the current one.
    pub remove: Option<Uuid>,
    pub by: Uuid,
}

/// Why a membership change did not happen. Stable keys: audit `reason`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChange {
    Done,
    /// The vault's key was replaced since the browser read it.
    KeyVersionMismatch,
    /// The wraps are not for exactly the people who stay.
    WrapsDoNotMatchMembers,
    /// A wrap is not for the key set its receiver has.
    WrapNotForKeySet,
    /// The vault would have no active owner.
    LastOwner,
    NotAMember,
    TooManyMembers,
}

impl MemberChange {
    pub fn reason(self) -> &'static str {
        match self {
            MemberChange::Done => "done",
            MemberChange::KeyVersionMismatch => "key_version_mismatch",
            MemberChange::WrapsDoNotMatchMembers => "wraps_do_not_match_members",
            MemberChange::WrapNotForKeySet => "wrap_not_for_key_set",
            MemberChange::LastOwner => "last_owner",
            MemberChange::NotAMember => "not_a_member",
            MemberChange::TooManyMembers => "too_many_members",
        }
    }
}

/// What one person recorded about another's public key.
#[derive(Debug, Clone)]
pub struct KeyPin {
    pub subject_id: Uuid,
    pub key_hash: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    Done,
    /// The item or the destination is gone.
    NotFound,
    /// The destination is in another drive.
    OtherDrive,
    /// A folder cannot move into itself or below itself.
    IntoItself,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait VaultDriveRepository: Send + Sync {
    /// `Some(true)` for an active member of the organization, `Some(false)`
    /// for a guest from outside, `None` when there is no such person.
    async fn is_internal_user(&self, user_id: Uuid) -> Result<Option<bool>, DomainError>;

    /// The format of the person's vault key set, which decides the size
    /// of a key wrapped to them. `None`: they have no key set.
    async fn key_set_format(&self, user_id: Uuid) -> Result<Option<i16>, DomainError>;

    /// Drive, top folder, owner grant, vault row and the owner's key wrap
    /// in one transaction. `None` when the id is taken.
    async fn create_drive(&self, new: NewVaultDrive) -> Result<Option<VaultDrive>, DomainError>;

    /// The vaults the person holds a key wrap for, at each vault's
    /// current key version.
    async fn list_for_user(&self, user_id: Uuid) -> Result<Vec<VaultDrive>, DomainError>;

    async fn key_version(&self, drive_id: Uuid) -> Result<Option<i32>, DomainError>;

    async fn place_of(
        &self,
        kind: VaultItemKind,
        id: Uuid,
    ) -> Result<Option<VaultItemPlace>, DomainError>;

    async fn list_children(&self, folder_id: Uuid) -> Result<Vec<VaultItem>, DomainError>;

    /// `None` when the id is taken or the parent is gone.
    async fn create_folder(
        &self,
        id: Uuid,
        parent_id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
        caller_id: Uuid,
    ) -> Result<Option<VaultItem>, DomainError>;

    /// `None` when the id is taken or the parent is gone. The caller holds
    /// one reference on `blob_hash`; on `Some` the file row owns it.
    #[allow(clippy::too_many_arguments)]
    async fn create_file(
        &self,
        id: Uuid,
        parent_id: Uuid,
        blob_hash: &str,
        size: i64,
        key_version: i32,
        enc_meta: &[u8],
        caller_id: Uuid,
    ) -> Result<Option<VaultItem>, DomainError>;

    /// Hash and size of a file's ciphertext.
    async fn file_blob(&self, file_id: Uuid) -> Result<Option<(String, i64)>, DomainError>;

    /// Replaces the encrypted details and, with `new_parent`, moves the
    /// item inside its drive, in one transaction.
    async fn update_item(
        &self,
        kind: VaultItemKind,
        id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
        new_parent: Option<Uuid>,
        caller_id: Uuid,
    ) -> Result<MoveOutcome, DomainError>;

    /// Deletes a file, or a folder with everything in it. Returns the
    /// bytes of ciphertext no longer counted, or `None` when it was gone.
    async fn delete_item(&self, kind: VaultItemKind, id: Uuid) -> Result<Option<i64>, DomainError>;

    // ── sharing ─────────────────────────────────────────────────────────

    /// The vault whose top folder this is. `None`: not a vault's top folder.
    async fn drive_of_root(&self, root_folder_id: Uuid) -> Result<Option<Uuid>, DomainError>;

    async fn root_of_drive(&self, drive_id: Uuid) -> Result<Option<Uuid>, DomainError>;

    /// `None` unless the person belongs to the organization and has a
    /// vault key set. A deactivated account still answers: what it signed
    /// before must stay checkable. Whether it may RECEIVE a key is asked
    /// where one is handed out.
    async fn person_keys(&self, user_id: Uuid) -> Result<Option<PersonKeys>, DomainError>;

    /// Whether the person holds a copy of the vault's current key.
    async fn holds_current_key(&self, drive_id: Uuid, user_id: Uuid) -> Result<bool, DomainError>;

    async fn members(&self, drive_id: Uuid) -> Result<VaultMembers, DomainError>;

    /// Grant and key copy in one transaction, under the drive's lock. A
    /// person who is a member already gets the new role and the new copy.
    async fn add_member(
        &self,
        drive_id: Uuid,
        role: &'static str,
        wrap: MemberKeyWrap,
        key_version: i32,
        by: Uuid,
    ) -> Result<MemberChange, DomainError>;

    /// A new role for a person who holds the key already.
    async fn set_member_role(
        &self,
        drive_id: Uuid,
        user_id: Uuid,
        role: &'static str,
        by: Uuid,
    ) -> Result<MemberChange, DomainError>;

    /// Takes a person's grant and key copies away WITHOUT a new key. The
    /// vault is marked: an owner's browser replaces the key next. For a
    /// person leaving by themselves, who cannot make a key for the rest.
    async fn remove_member(
        &self,
        drive_id: Uuid,
        user_id: Uuid,
    ) -> Result<MemberChange, DomainError>;

    /// The new key replaces the old one for everybody at once, or not at
    /// all: version, name, history, every member's copy and, when asked,
    /// one person's removal, in one transaction under the drive's lock.
    async fn rotate_key(&self, rotation: KeyRotation) -> Result<MemberChange, DomainError>;

    /// Replaces the person's copy of the current key with one they made
    /// and signed themselves. `false` when they hold no copy at that
    /// version, or it is not for their key set.
    async fn replace_own_wrap(
        &self,
        drive_id: Uuid,
        wrap: MemberKeyWrap,
        key_version: i32,
    ) -> Result<bool, DomainError>;

    async fn pins(&self, user_id: Uuid) -> Result<Vec<KeyPin>, DomainError>;

    /// `false` when the subject is not a person of this organization.
    async fn put_pin(&self, user_id: Uuid, pin: KeyPin) -> Result<bool, DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(drive: Uuid, file: Uuid, version: u32) -> Vec<u8> {
        let mut h = Vec::with_capacity(FILE_HEADER_LEN);
        h.extend_from_slice(FILE_MAGIC);
        h.push(1);
        h.extend_from_slice(&version.to_be_bytes());
        h.extend_from_slice(drive.as_bytes());
        h.extend_from_slice(file.as_bytes());
        h.resize(FILE_HEADER_LEN, 0);
        h
    }

    #[test]
    fn header_fits_its_request_or_is_refused_with_a_reason() {
        let (drive, file) = (Uuid::new_v4(), Uuid::new_v4());
        let good = header(drive, file, 1);
        assert_eq!(good.len(), 112);
        assert_eq!(check_file_header(&good, drive, file, 1), Ok(()));

        // Plain bytes sent to a vault door: the fault this check exists for.
        assert_eq!(
            check_file_header(
                b"%PDF-1.7 plain text that is long enough....",
                drive,
                file,
                1
            ),
            Err("file_not_encrypted")
        );
        assert_eq!(
            check_file_header(&good[..20], drive, file, 1),
            Err("file_too_short")
        );
        let mut other_format = good.clone();
        other_format[4] = 2;
        assert_eq!(
            check_file_header(&other_format, drive, file, 1),
            Err("file_format_unsupported")
        );
        assert_eq!(
            check_file_header(&good, drive, file, 2),
            Err("file_key_version_mismatch")
        );
        assert_eq!(
            check_file_header(&good, Uuid::new_v4(), file, 1),
            Err("file_drive_mismatch")
        );
        assert_eq!(
            check_file_header(&good, drive, Uuid::new_v4(), 1),
            Err("file_id_mismatch")
        );
    }

    #[test]
    fn enc_meta_and_wrap_sizes() {
        assert_eq!(check_enc_meta(&[1u8; 29]), Ok(()));
        assert_eq!(check_enc_meta(&[1u8; 28]), Err("enc_meta_size"));
        assert_eq!(check_enc_meta(&[1u8; 4097]), Err("enc_meta_size"));
        assert_eq!(check_enc_meta(&[2u8; 64]), Err("enc_meta_format"));

        let mut wrap = DriveKeyWrap {
            key_version: 1,
            wrap: vec![2u8; 1661],
            signature: vec![0u8; 64],
            wrapped_by: Uuid::new_v4(),
        };
        assert_eq!(key_wrap_len(1), Some(1181));
        assert_eq!(key_wrap_len(2), Some(1661));
        assert_eq!(wrap.validate(), Ok(()));
        // A wrap for an ML-KEM-768 key set has its own size.
        wrap.wrap = vec![1u8; 1181];
        assert_eq!(wrap.validate(), Ok(()));
        wrap.wrap[0] = 2;
        assert_eq!(wrap.validate(), Err("wrap_size"));
        wrap.wrap[0] = 9;
        assert_eq!(wrap.validate(), Err("wrap_format"));
        wrap.wrap = Vec::new();
        assert_eq!(wrap.validate(), Err("wrap_size"));
    }
}
