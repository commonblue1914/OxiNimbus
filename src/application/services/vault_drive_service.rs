//! Vault drives: the only code that may act inside a drive whose content
//! is encrypted in the browser.
//!
//! Every other service reaches files through `authz.require`, which
//! refuses anything in such a drive (`docs/architecture/drive-protection.md`).
//! This one asks `PgAclEngine::require_in_vault` instead: the same grant
//! decision, and the drive MUST be client-encrypted. So the two sets of
//! doors never overlap: no ordinary door opens in a vault, and no vault
//! door opens outside one.
//!
//! The server is a locker here. It stores ciphertext and opaque boxes,
//! returns them to people who hold a grant, counts bytes against quotas
//! and refuses what does not fit the published layout. It cannot read a
//! name, a type or a byte of content, and so it runs no thumbnail,
//! search, text extraction, virus scan or data-protection rule on them.
//!
//! What it enforces:
//!
//! * the operator's switch (`OXICLOUD_ENABLE_VAULTS`);
//! * a vault is created by an active member of the organization who has a
//!   vault key set, never by a guest from outside;
//! * every read and change needs the caller's grant on the item;
//! * ids chosen by the browser are refused when taken, never reused;
//! * a move stays inside the vault, and a folder never moves below itself;
//! * quotas, exactly as for an ordinary upload;
//! * a vault's members are people of the organization with a key set,
//!   added and taken out by an owner who holds the key, and only here:
//!   the ordinary drive-member doors refuse a vault
//!   (`DriveManagementService`), because a grant without a copy of the
//!   key opens nothing and a removal without a new key removes nobody;
//! * a new key replaces the old one for every member in one transaction,
//!   and goes to nobody outside the members list.
//!
//! What it cannot enforce, and the browser does: that a wrapped key is
//! the vault's key, and that a public key belongs to the person the
//! server says it does (`docs/architecture/vault-sharing.md`).
//!
//! `docs/architecture/vault-drives.md`.

use std::sync::Arc;

use uuid::Uuid;

use crate::application::ports::vault_drive_ports::{
    DriveKeyWrap, KEY_HASH_LEN, KEY_HISTORY_BOX_LEN, KeyPin, KeyRotation, MAX_VAULT_MEMBERS,
    MemberChange, MemberKeyWrap, MoveOutcome, NewVaultDrive, PersonKeys, SIGNATURE_LEN, VaultDrive,
    VaultDriveRepository, VaultItem, VaultItemKind, VaultMembers, check_enc_meta,
    check_file_header, key_wrap_len, vault_role,
};
use crate::application::services::storage_usage_service::StorageUsageService;
use crate::common::errors::DomainError;
use crate::domain::services::authorization::{Permission, Resource, Subject};
use crate::infrastructure::repositories::pg::DrivePgRepository;
use crate::infrastructure::services::pg_acl_engine::PgAclEngine;

/// A place an upload was admitted to, handed back to
/// [`VaultDriveService::commit_file`] once the bytes are stored.
#[derive(Debug, Clone, Copy)]
pub struct UploadTicket {
    pub drive_id: Uuid,
    pub parent_id: Uuid,
    pub file_id: Uuid,
    pub key_version: i32,
}

pub struct VaultDriveService {
    repo: Arc<dyn VaultDriveRepository>,
    authz: Arc<PgAclEngine>,
    drive_repo: Arc<DrivePgRepository>,
    storage_usage: Option<Arc<StorageUsageService>>,
    /// The operator's switch (`OXICLOUD_ENABLE_VAULTS`).
    enabled: bool,
    /// Quota of a new vault, as for a new shared drive. 0 is none.
    default_quota_bytes: i64,
}

fn resource(kind: VaultItemKind, id: Uuid) -> Resource {
    match kind {
        VaultItemKind::File => Resource::File(id),
        VaultItemKind::Folder => Resource::Folder(id),
    }
}

impl VaultDriveService {
    pub fn new(
        repo: Arc<dyn VaultDriveRepository>,
        authz: Arc<PgAclEngine>,
        drive_repo: Arc<DrivePgRepository>,
        storage_usage: Option<Arc<StorageUsageService>>,
        enabled: bool,
        default_quota_bytes: i64,
    ) -> Self {
        Self {
            repo,
            authz,
            drive_repo,
            storage_usage,
            enabled,
            default_quota_bytes,
        }
    }

    fn reject(caller_id: Uuid, action: &'static str, reason: &'static str) {
        tracing::info!(
            target: "audit",
            event = "vault.drive_rejected",
            reason,
            action,
            caller_id = %caller_id,
            "👮🏻‍♂️ vault request refused"
        );
    }

    /// Off answers as if the routes did not exist, like every other
    /// operator switch.
    fn require_enabled(&self, caller_id: Uuid, action: &'static str) -> Result<(), DomainError> {
        if self.enabled {
            return Ok(());
        }
        Self::reject(caller_id, action, "disabled");
        Err(DomainError::not_found("Vault", "disabled"))
    }

    fn refuse<T>(
        caller_id: Uuid,
        action: &'static str,
        reason: &'static str,
    ) -> Result<T, DomainError> {
        Self::reject(caller_id, action, reason);
        Err(DomainError::validation_error(format!(
            "Vault request refused: {reason}"
        )))
    }

    /// The vault's current key version, which every new or changed item
    /// must be written under.
    async fn require_key_version(
        &self,
        caller_id: Uuid,
        action: &'static str,
        drive_id: Uuid,
        key_version: i32,
    ) -> Result<(), DomainError> {
        let current = self
            .repo
            .key_version(drive_id)
            .await?
            .ok_or_else(|| DomainError::not_found("Vault", drive_id.to_string()))?;
        if current != key_version {
            return Self::refuse(caller_id, action, "key_version_mismatch");
        }
        Ok(())
    }

    /// Creates a vault owned by the caller.
    ///
    /// A top-level create: there is no parent to ask a grant on, so who
    /// may call is decided here. This is the only door to it.
    pub async fn create_drive(
        &self,
        caller_id: Uuid,
        drive_id: Uuid,
        enc_meta: Vec<u8>,
        wrap: DriveKeyWrap,
    ) -> Result<VaultDrive, DomainError> {
        const ACTION: &str = "create_drive";
        self.require_enabled(caller_id, ACTION)?;
        if self.repo.is_internal_user(caller_id).await? != Some(true) {
            Self::reject(caller_id, ACTION, "not_an_internal_user");
            return Err(DomainError::access_denied(
                "Vault",
                "Only members of the organization can create a vault.",
            ));
        }
        let Some(key_set_format) = self.repo.key_set_format(caller_id).await? else {
            return Self::refuse(caller_id, ACTION, "no_key_set");
        };
        if drive_id.is_nil() {
            return Self::refuse(caller_id, ACTION, "drive_id");
        }
        if let Err(reason) = check_enc_meta(&enc_meta) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        if let Err(reason) = wrap.validate() {
            return Self::refuse(caller_id, ACTION, reason);
        }
        // The wrap's first byte says which key set it was made for. One
        // made for another format could never be opened by its owner.
        if wrap.wrap.first().map(|&v| i16::from(v)) != Some(key_set_format) {
            return Self::refuse(caller_id, ACTION, "wrap_not_for_key_set");
        }
        // A first key is version 1, wrapped by the person it is for.
        if wrap.key_version != 1 || wrap.wrapped_by != caller_id {
            return Self::refuse(caller_id, ACTION, "wrap_not_own_first_key");
        }

        let quota_bytes = Some(self.default_quota_bytes).filter(|&q| q > 0);
        let created = self
            .repo
            .create_drive(NewVaultDrive {
                drive_id,
                owner_id: caller_id,
                quota_bytes,
                enc_meta,
                wrap,
            })
            .await?;
        let Some(drive) = created else {
            Self::reject(caller_id, ACTION, "id_taken");
            return Err(DomainError::already_exists("Vault", drive_id.to_string()));
        };
        // The owner grant changes what the caller's drive list holds.
        self.drive_repo
            .invalidate_readable_for_user(caller_id)
            .await;
        tracing::info!(
            target: "audit",
            event = "vault.drive_created",
            drive_id = %drive.drive_id,
            caller_id = %caller_id,
            "🔐 vault created"
        );
        Ok(drive)
    }

    /// The caller's vaults, each with the caller's wrapped copy of its key.
    pub async fn list_drives(&self, caller_id: Uuid) -> Result<Vec<VaultDrive>, DomainError> {
        self.require_enabled(caller_id, "list_drives")?;
        let mut out = Vec::new();
        // A wrap is not a grant: a person whose grant was taken away keeps
        // a row here until it is cleaned up, and must not see the vault.
        // One check per vault; a person has a handful.
        for drive in self.repo.list_for_user(caller_id).await? {
            if self
                .authz
                .require_in_vault(
                    Subject::User(caller_id),
                    Permission::Read,
                    Resource::Folder(drive.root_folder_id),
                )
                .await
                .is_ok()
            {
                out.push(drive);
            }
        }
        Ok(out)
    }

    pub async fn list_children(
        &self,
        caller_id: Uuid,
        folder_id: Uuid,
    ) -> Result<Vec<VaultItem>, DomainError> {
        self.require_enabled(caller_id, "list_children")?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Read,
                Resource::Folder(folder_id),
            )
            .await?;
        self.repo.list_children(folder_id).await
    }

    pub async fn create_folder(
        &self,
        caller_id: Uuid,
        id: Uuid,
        parent_id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
    ) -> Result<VaultItem, DomainError> {
        const ACTION: &str = "create_folder";
        self.require_enabled(caller_id, ACTION)?;
        let drive_id = self
            .authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Create,
                Resource::Folder(parent_id),
            )
            .await?;
        if id.is_nil() {
            return Self::refuse(caller_id, ACTION, "item_id");
        }
        if let Err(reason) = check_enc_meta(enc_meta) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        self.require_key_version(caller_id, ACTION, drive_id, key_version)
            .await?;
        match self
            .repo
            .create_folder(id, parent_id, key_version, enc_meta, caller_id)
            .await?
        {
            Some(item) => Ok(item),
            None => {
                Self::reject(caller_id, ACTION, "id_taken");
                Err(DomainError::already_exists("VaultFolder", id.to_string()))
            }
        }
    }

    /// Before the bytes of an upload are read: may the caller put a file
    /// here, and does what they sent beside it hold together.
    pub async fn admit_upload(
        &self,
        caller_id: Uuid,
        file_id: Uuid,
        parent_id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
    ) -> Result<UploadTicket, DomainError> {
        const ACTION: &str = "upload";
        self.require_enabled(caller_id, ACTION)?;
        let drive_id = self
            .authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Create,
                Resource::Folder(parent_id),
            )
            .await?;
        if file_id.is_nil() {
            return Self::refuse(caller_id, ACTION, "item_id");
        }
        if let Err(reason) = check_enc_meta(enc_meta) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        self.require_key_version(caller_id, ACTION, drive_id, key_version)
            .await?;
        Ok(UploadTicket {
            drive_id,
            parent_id,
            file_id,
            key_version,
        })
    }

    /// The public start of an encrypted file must name the vault, the file
    /// and the key version it was admitted for. This is what stops a
    /// faulty client from storing readable bytes in a vault.
    pub fn check_upload_header(
        &self,
        caller_id: Uuid,
        ticket: &UploadTicket,
        header: &[u8],
    ) -> Result<(), DomainError> {
        if let Err(reason) =
            check_file_header(header, ticket.drive_id, ticket.file_id, ticket.key_version)
        {
            return Self::refuse(caller_id, "upload", reason);
        }
        Ok(())
    }

    /// Same quota gate as an ordinary upload.
    pub async fn check_quota(
        &self,
        caller_id: Uuid,
        ticket: &UploadTicket,
        size: u64,
    ) -> Result<(), DomainError> {
        if let Some(usage) = &self.storage_usage {
            usage
                .check_upload_quotas_by_folder(caller_id, ticket.parent_id, size)
                .await?;
        }
        Ok(())
    }

    /// Makes the stored ciphertext a file. The caller holds one reference
    /// on `blob_hash`: on `Ok` the file owns it, on `Err` the caller still
    /// does and must give it back.
    pub async fn commit_file(
        &self,
        caller_id: Uuid,
        ticket: &UploadTicket,
        blob_hash: &str,
        size: u64,
        enc_meta: &[u8],
    ) -> Result<VaultItem, DomainError> {
        const ACTION: &str = "upload";
        // Asked again: the upload took time, and the grant or the folder
        // may be gone since it was admitted.
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Create,
                Resource::Folder(ticket.parent_id),
            )
            .await?;
        let created = self
            .repo
            .create_file(
                ticket.file_id,
                ticket.parent_id,
                blob_hash,
                size as i64,
                ticket.key_version,
                enc_meta,
                caller_id,
            )
            .await?;
        let Some(item) = created else {
            Self::reject(caller_id, ACTION, "id_taken");
            return Err(DomainError::already_exists(
                "VaultFile",
                ticket.file_id.to_string(),
            ));
        };
        if let Some(usage) = &self.storage_usage {
            let delta = size as i64;
            // Counters lag by design and a sweep reconciles them; a failed
            // update must not fail an upload that is already stored.
            if let Err(e) = usage
                .add_user_storage_usage_delta_if_personal(ticket.parent_id, delta)
                .await
            {
                tracing::warn!("vault upload: owner usage delta failed: {e}");
            }
            if let Err(e) = usage
                .add_drive_storage_usage_delta_by_folder(ticket.parent_id, delta)
                .await
            {
                tracing::warn!("vault upload: drive usage delta failed: {e}");
            }
        }
        Ok(item)
    }

    /// Hash and size of a file's ciphertext, for a caller who may read it.
    pub async fn file_blob(
        &self,
        caller_id: Uuid,
        file_id: Uuid,
    ) -> Result<(String, u64), DomainError> {
        self.require_enabled(caller_id, "download")?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Read,
                Resource::File(file_id),
            )
            .await?;
        let (hash, size) = self
            .repo
            .file_blob(file_id)
            .await?
            .ok_or_else(|| DomainError::not_found("File", file_id.to_string()))?;
        Ok((hash, size.max(0) as u64))
    }

    /// Renames an item (new encrypted details) and, with `new_parent`,
    /// moves it inside its vault.
    pub async fn update_item(
        &self,
        caller_id: Uuid,
        kind: VaultItemKind,
        id: Uuid,
        key_version: i32,
        enc_meta: &[u8],
        new_parent: Option<Uuid>,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "update_item";
        self.require_enabled(caller_id, ACTION)?;
        let subject = Subject::User(caller_id);
        let drive_id = self
            .authz
            .require_in_vault(subject, Permission::Update, resource(kind, id))
            .await?;
        if let Some(dest) = new_parent {
            let dest_drive = self
                .authz
                .require_in_vault(subject, Permission::Create, Resource::Folder(dest))
                .await?;
            if dest_drive != drive_id {
                return Self::refuse(caller_id, ACTION, "other_drive");
            }
        }
        if let Err(reason) = check_enc_meta(enc_meta) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        self.require_key_version(caller_id, ACTION, drive_id, key_version)
            .await?;
        match self
            .repo
            .update_item(kind, id, key_version, enc_meta, new_parent, caller_id)
            .await?
        {
            MoveOutcome::Done => Ok(()),
            // Also a vault's top folder, which has no details to change.
            MoveOutcome::NotFound => Err(DomainError::not_found("VaultItem", id.to_string())),
            MoveOutcome::OtherDrive => Self::refuse(caller_id, ACTION, "other_drive"),
            MoveOutcome::IntoItself => Self::refuse(caller_id, ACTION, "into_itself"),
        }
    }

    /// Deletes a file, or a folder with everything in it, for good. A
    /// vault has no trash: the trash lists names, and a vault has none
    /// the server could show.
    pub async fn delete_item(
        &self,
        caller_id: Uuid,
        kind: VaultItemKind,
        id: Uuid,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "delete_item";
        self.require_enabled(caller_id, ACTION)?;
        let drive_id = self
            .authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Delete,
                resource(kind, id),
            )
            .await?;
        let Some(freed) = self.repo.delete_item(kind, id).await? else {
            // Gone meanwhile, or a vault's top folder.
            return Err(DomainError::not_found("VaultItem", id.to_string()));
        };
        self.authz
            .invalidate_owner_cache_for_resource(resource(kind, id))
            .await;
        if let Some(usage) = &self.storage_usage
            && freed > 0
            && let Err(e) = usage.add_drive_storage_usage_delta(drive_id, -freed).await
        {
            tracing::warn!("vault delete: drive usage delta failed: {e}");
        }
        tracing::info!(
            target: "audit",
            event = "vault.item_deleted",
            kind = kind.as_str(),
            item_id = %id,
            drive_id = %drive_id,
            caller_id = %caller_id,
            bytes = freed,
            "🔐 vault item deleted for good"
        );
        Ok(())
    }

    // ── sharing ─────────────────────────────────────────────────────────

    /// The vault's top folder, for the grant check: a vault is asked
    /// about through a folder like everything in it, so a plain drive's
    /// id is "no such vault" here whatever the caller holds on it.
    async fn vault_root(&self, drive_id: Uuid) -> Result<Uuid, DomainError> {
        self.repo
            .root_of_drive(drive_id)
            .await?
            .ok_or_else(|| DomainError::not_found("Vault", drive_id.to_string()))
    }

    /// An owner who holds the key. The grant alone is not enough: an
    /// owner grant can reach a person from outside these doors (a
    /// successor named when an account closes), and somebody without the
    /// key can hand out or replace only a key of their own making, which
    /// would cut every member off from what is stored.
    async fn require_key_holding_owner(
        &self,
        caller_id: Uuid,
        action: &'static str,
        drive_id: Uuid,
    ) -> Result<(), DomainError> {
        let root = self.vault_root(drive_id).await?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Manage,
                Resource::Folder(root),
            )
            .await?;
        if !self.repo.holds_current_key(drive_id, caller_id).await? {
            return Self::refuse(caller_id, action, "caller_has_no_key");
        }
        Ok(())
    }

    fn check_member_wrap(wrap: &MemberKeyWrap) -> Result<(), &'static str> {
        let Some(&version) = wrap.wrap.first() else {
            return Err("wrap_size");
        };
        let Some(expected) = key_wrap_len(version) else {
            return Err("wrap_format");
        };
        if wrap.wrap.len() != expected {
            return Err("wrap_size");
        }
        if wrap.signature.len() != SIGNATURE_LEN {
            return Err("signature_size");
        }
        Ok(())
    }

    /// Membership changed: what the caches hold about this drive is old.
    async fn forget_cached_roles(&self, drive_id: Uuid, user_id: Option<Uuid>) {
        self.authz
            .invalidate_drive_role_cache_for_drive(drive_id)
            .await;
        match user_id {
            Some(user_id) => self.drive_repo.invalidate_readable_for_user(user_id).await,
            None => self.drive_repo.invalidate_readable_all(),
        }
    }

    fn settle(
        caller_id: Uuid,
        action: &'static str,
        outcome: MemberChange,
    ) -> Result<(), DomainError> {
        match outcome {
            MemberChange::Done => Ok(()),
            MemberChange::NotAMember => {
                Self::reject(caller_id, action, outcome.reason());
                Err(DomainError::not_found("VaultMember", "not a member"))
            }
            other => Self::refuse(caller_id, action, other.reason()),
        }
    }

    /// The public halves of another person's key set, to wrap a vault key
    /// to them or to check a signature of theirs. Public by nature, but
    /// only among the organization's own people: a guest holds no vault
    /// and has nobody's key to check.
    pub async fn person_keys(
        &self,
        caller_id: Uuid,
        user_id: Uuid,
    ) -> Result<PersonKeys, DomainError> {
        const ACTION: &str = "person_keys";
        self.require_enabled(caller_id, ACTION)?;
        if self.repo.is_internal_user(caller_id).await? != Some(true) {
            Self::reject(caller_id, ACTION, "not_an_internal_user");
            return Err(DomainError::not_found("VaultKeys", user_id.to_string()));
        }
        self.repo
            .person_keys(user_id)
            .await?
            .ok_or_else(|| DomainError::not_found("VaultKeys", user_id.to_string()))
    }

    /// Who is in the vault. Every member may see the others: they hold
    /// the same key.
    pub async fn members(
        &self,
        caller_id: Uuid,
        drive_id: Uuid,
    ) -> Result<VaultMembers, DomainError> {
        self.require_enabled(caller_id, "members")?;
        let root = self.vault_root(drive_id).await?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Read,
                Resource::Folder(root),
            )
            .await?;
        self.repo.members(drive_id).await
    }

    /// Adds a person, or hands the key to one who is listed without it.
    pub async fn add_member(
        &self,
        caller_id: Uuid,
        drive_id: Uuid,
        role: &str,
        key_version: i32,
        wrap: MemberKeyWrap,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "add_member";
        self.require_enabled(caller_id, ACTION)?;
        self.require_key_holding_owner(caller_id, ACTION, drive_id)
            .await?;
        let Some(role) = vault_role(role) else {
            return Self::refuse(caller_id, ACTION, "role");
        };
        if wrap.user_id == caller_id {
            return Self::refuse(caller_id, ACTION, "self");
        }
        if let Err(reason) = Self::check_member_wrap(&wrap) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        // An active person of the organization with a key set: a guest
        // from outside is never a vault member.
        if self.repo.is_internal_user(wrap.user_id).await? != Some(true) {
            return Self::refuse(caller_id, ACTION, "not_an_internal_user");
        }
        if self.repo.key_set_format(wrap.user_id).await?.is_none() {
            return Self::refuse(caller_id, ACTION, "no_key_set");
        }
        let member_id = wrap.user_id;
        let outcome = self
            .repo
            .add_member(drive_id, role, wrap, key_version, caller_id)
            .await?;
        Self::settle(caller_id, ACTION, outcome)?;
        self.forget_cached_roles(drive_id, Some(member_id)).await;
        tracing::info!(
            target: "audit",
            event = "vault.member_added",
            drive_id = %drive_id,
            subject_id = %member_id,
            role,
            caller_id = %caller_id,
            "🔐 vault member added"
        );
        Ok(())
    }

    pub async fn set_member_role(
        &self,
        caller_id: Uuid,
        drive_id: Uuid,
        user_id: Uuid,
        role: &str,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "set_member_role";
        self.require_enabled(caller_id, ACTION)?;
        self.require_key_holding_owner(caller_id, ACTION, drive_id)
            .await?;
        let Some(role) = vault_role(role) else {
            return Self::refuse(caller_id, ACTION, "role");
        };
        let outcome = self
            .repo
            .set_member_role(drive_id, user_id, role, caller_id)
            .await?;
        Self::settle(caller_id, ACTION, outcome)?;
        self.forget_cached_roles(drive_id, Some(user_id)).await;
        tracing::info!(
            target: "audit",
            event = "vault.member_role_changed",
            drive_id = %drive_id,
            subject_id = %user_id,
            role,
            caller_id = %caller_id,
            "🔐 vault member role changed"
        );
        Ok(())
    }

    /// Replaces the vault's key, and with `remove` takes a person out in
    /// the same step. The only way an owner removes somebody: taking the
    /// grant away and leaving the key they know in use would remove them
    /// from the list and from nothing else.
    pub async fn rotate_key(
        &self,
        caller_id: Uuid,
        mut rotation: KeyRotation,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "rotate_key";
        self.require_enabled(caller_id, ACTION)?;
        let drive_id = rotation.drive_id;
        self.require_key_holding_owner(caller_id, ACTION, drive_id)
            .await?;
        rotation.by = caller_id;
        if let Err(reason) = check_enc_meta(&rotation.enc_meta) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        if rotation.previous_key.len() != KEY_HISTORY_BOX_LEN
            || rotation.previous_key.first() != Some(&1)
        {
            return Self::refuse(caller_id, ACTION, "previous_key");
        }
        if rotation.wraps.is_empty() || rotation.wraps.len() > MAX_VAULT_MEMBERS {
            return Self::refuse(caller_id, ACTION, "wraps");
        }
        for wrap in &rotation.wraps {
            if let Err(reason) = Self::check_member_wrap(wrap) {
                return Self::refuse(caller_id, ACTION, reason);
            }
        }
        if rotation.remove == Some(caller_id) {
            return Self::refuse(caller_id, ACTION, "self");
        }
        let (removed, key_version, copies) =
            (rotation.remove, rotation.key_version, rotation.wraps.len());
        let outcome = self.repo.rotate_key(rotation).await?;
        Self::settle(caller_id, ACTION, outcome)?;
        self.forget_cached_roles(drive_id, removed).await;
        if let Some(removed) = removed {
            tracing::info!(
                target: "audit",
                event = "vault.member_removed",
                drive_id = %drive_id,
                subject_id = %removed,
                caller_id = %caller_id,
                "🔐 vault member removed"
            );
        }
        tracing::info!(
            target: "audit",
            event = "vault.key_replaced",
            drive_id = %drive_id,
            key_version,
            copies,
            caller_id = %caller_id,
            "🔐 vault key replaced"
        );
        Ok(())
    }

    /// The caller leaves a vault. They cannot make a key for the others,
    /// so the vault is marked and an owner's browser replaces it.
    pub async fn leave(&self, caller_id: Uuid, drive_id: Uuid) -> Result<(), DomainError> {
        const ACTION: &str = "leave";
        self.require_enabled(caller_id, ACTION)?;
        let root = self.vault_root(drive_id).await?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Read,
                Resource::Folder(root),
            )
            .await?;
        let outcome = self.repo.remove_member(drive_id, caller_id).await?;
        Self::settle(caller_id, ACTION, outcome)?;
        self.forget_cached_roles(drive_id, Some(caller_id)).await;
        tracing::info!(
            target: "audit",
            event = "vault.member_left",
            drive_id = %drive_id,
            caller_id = %caller_id,
            "🔐 vault member left"
        );
        Ok(())
    }

    /// A member replaces their copy of the key with one they wrapped and
    /// signed themselves, once their browser has opened the copy another
    /// person made. From then on opening the vault needs nobody else's
    /// public key, so it survives that person's account being deleted.
    pub async fn adopt_key(
        &self,
        caller_id: Uuid,
        drive_id: Uuid,
        key_version: i32,
        wrap: MemberKeyWrap,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "adopt_key";
        self.require_enabled(caller_id, ACTION)?;
        let root = self.vault_root(drive_id).await?;
        self.authz
            .require_in_vault(
                Subject::User(caller_id),
                Permission::Read,
                Resource::Folder(root),
            )
            .await?;
        if wrap.user_id != caller_id {
            return Self::refuse(caller_id, ACTION, "not_own_copy");
        }
        if let Err(reason) = Self::check_member_wrap(&wrap) {
            return Self::refuse(caller_id, ACTION, reason);
        }
        if !self
            .repo
            .replace_own_wrap(drive_id, wrap, key_version)
            .await?
        {
            return Self::refuse(caller_id, ACTION, "no_copy_to_replace");
        }
        Ok(())
    }

    /// What the caller recorded about other people's public keys.
    pub async fn pins(&self, caller_id: Uuid) -> Result<Vec<KeyPin>, DomainError> {
        self.require_enabled(caller_id, "pins")?;
        self.repo.pins(caller_id).await
    }

    pub async fn put_pin(&self, caller_id: Uuid, pin: KeyPin) -> Result<(), DomainError> {
        const ACTION: &str = "put_pin";
        self.require_enabled(caller_id, ACTION)?;
        if pin.key_hash.len() != KEY_HASH_LEN || pin.signature.len() != SIGNATURE_LEN {
            return Self::refuse(caller_id, ACTION, "pin_size");
        }
        if self.repo.is_internal_user(caller_id).await? != Some(true) {
            Self::reject(caller_id, ACTION, "not_an_internal_user");
            return Err(DomainError::not_found("VaultPin", "unavailable"));
        }
        let subject_id = pin.subject_id;
        if !self.repo.put_pin(caller_id, pin).await? {
            Self::reject(caller_id, ACTION, "no_such_person");
            return Err(DomainError::not_found("VaultPin", subject_id.to_string()));
        }
        Ok(())
    }
}
