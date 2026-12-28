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
//! * quotas, exactly as for an ordinary upload.
//!
//! `docs/architecture/vault-drives.md`.

use std::sync::Arc;

use uuid::Uuid;

use crate::application::ports::vault_drive_ports::{
    DriveKeyWrap, MoveOutcome, NewVaultDrive, VaultDrive, VaultDriveRepository, VaultItem,
    VaultItemKind, check_enc_meta, check_file_header,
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
}
