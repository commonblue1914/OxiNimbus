//! Vault keys: storing and handing back what a person's browser needs to
//! open end-to-end encrypted drives.
//!
//! The server is a locker here, not a party to the encryption. It never
//! sees a passphrase, a recovery phrase, the master key or a private
//! half; it stores wrapped bytes and returns them to their owner only.
//! What it does enforce:
//!
//! * a person reads and changes their OWN key set, nobody else's (there
//!   is no resource to grant: the caller's id is the key);
//! * a key set is made once and never overwritten;
//! * a new key set comes with both wraps, so nobody is left without a
//!   recovery phrase;
//! * a passphrase wrap is stretched at least as hard as the floor in
//!   `vault_key_ports`;
//! * a wrap is replaced only by a browser that proves it has the master
//!   key open (the verifier), so a stolen session cannot swap in a wrap
//!   of its own and wait for the owner to store files.
//!
//! An administrator resetting a password touches none of this: the
//! passphrase is not the sign-in password, and no admin door reaches
//! these tables. `docs/architecture/vault-keys.md`.

use std::sync::Arc;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::application::ports::vault_key_ports::{
    ReplaceWrap, StoredVaultKeys, VERIFIER_LEN, VaultKeyRepository, VaultKeySet, VaultKeyWrap,
    WrapMethod,
};
use crate::common::errors::DomainError;

pub struct VaultKeyService {
    repo: Arc<dyn VaultKeyRepository>,
    /// The operator's switch (`OXICLOUD_ENABLE_VAULTS`).
    enabled: bool,
}

fn verifier_hash(verifier: &[u8; VERIFIER_LEN]) -> [u8; 32] {
    Sha256::digest(verifier).into()
}

impl VaultKeyService {
    pub fn new(repo: Arc<dyn VaultKeyRepository>, enabled: bool) -> Self {
        Self { repo, enabled }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Off answers as if the routes did not exist, like every other
    /// operator switch.
    fn require_enabled(&self, caller_id: Uuid, action: &'static str) -> Result<(), DomainError> {
        if self.enabled {
            return Ok(());
        }
        tracing::info!(
            target: "audit",
            event = "vault.keys_rejected",
            reason = "disabled",
            action,
            caller_id = %caller_id,
            "👮🏻‍♂️ vault keys are turned off on this server"
        );
        Err(DomainError::not_found("VaultKeys", "disabled"))
    }

    fn reject(caller_id: Uuid, action: &'static str, reason: &'static str) {
        tracing::info!(
            target: "audit",
            event = "vault.keys_rejected",
            reason,
            action,
            caller_id = %caller_id,
            "👮🏻‍♂️ vault key request refused"
        );
    }

    /// Whether the feature is on and whether the caller has a key set.
    /// Answers even when the feature is off, so the web app can tell.
    pub async fn status(&self, caller_id: Uuid) -> Result<(bool, bool), DomainError> {
        if !self.enabled {
            return Ok((false, false));
        }
        Ok((true, self.repo.exists(caller_id).await?))
    }

    /// The caller's own key set.
    pub async fn get(&self, caller_id: Uuid) -> Result<StoredVaultKeys, DomainError> {
        self.require_enabled(caller_id, "get")?;
        self.repo
            .get(caller_id)
            .await?
            .ok_or_else(|| DomainError::not_found("VaultKeys", "not set up"))
    }

    /// Stores the caller's first key set with its passphrase and recovery
    /// wraps.
    pub async fn create(
        &self,
        caller_id: Uuid,
        set: VaultKeySet,
        verifier: &[u8; VERIFIER_LEN],
        passphrase: VaultKeyWrap,
        recovery: VaultKeyWrap,
    ) -> Result<StoredVaultKeys, DomainError> {
        self.require_enabled(caller_id, "create")?;
        if let Err(reason) = set.validate() {
            Self::reject(caller_id, "create", reason);
            return Err(DomainError::validation_error(format!(
                "Vault key set refused: {reason}"
            )));
        }
        if passphrase.method != WrapMethod::Passphrase || recovery.method != WrapMethod::Recovery {
            Self::reject(caller_id, "create", "kdf_method_mismatch");
            return Err(DomainError::validation_error(
                "Vault key set refused: kdf_method_mismatch",
            ));
        }
        for wrap in [&passphrase, &recovery] {
            if let Err(reason) = wrap.validate() {
                Self::reject(caller_id, "create", reason);
                return Err(DomainError::validation_error(format!(
                    "Vault key wrap refused: {reason}"
                )));
            }
        }
        let created = self
            .repo
            .create(
                caller_id,
                &set,
                &verifier_hash(verifier),
                &[passphrase, recovery],
            )
            .await?;
        if !created {
            Self::reject(caller_id, "create", "already_set");
            return Err(DomainError::already_exists("VaultKeys", "key set"));
        }
        tracing::info!(
            target: "audit",
            event = "vault.keys_created",
            caller_id = %caller_id,
            format = set.format,
            "🔐 vault key set created"
        );
        self.repo.get(caller_id).await?.ok_or_else(|| {
            DomainError::internal_error("VaultKeys", "key set vanished after it was created")
        })
    }

    /// Replaces one wrap: a new passphrase, or a new recovery phrase.
    /// `unlocked_with` is what the browser says it opened the master key
    /// with; it is recorded, not trusted for anything.
    pub async fn replace_wrap(
        &self,
        caller_id: Uuid,
        verifier: &[u8; VERIFIER_LEN],
        unlocked_with: WrapMethod,
        wrap: VaultKeyWrap,
    ) -> Result<(), DomainError> {
        self.require_enabled(caller_id, "replace_wrap")?;
        if let Err(reason) = wrap.validate() {
            Self::reject(caller_id, "replace_wrap", reason);
            return Err(DomainError::validation_error(format!(
                "Vault key wrap refused: {reason}"
            )));
        }
        match self
            .repo
            .replace_wrap(caller_id, &verifier_hash(verifier), &wrap)
            .await?
        {
            ReplaceWrap::Replaced => {
                tracing::info!(
                    target: "audit",
                    event = "vault.wrap_replaced",
                    caller_id = %caller_id,
                    method = wrap.method.as_str(),
                    unlocked_with = unlocked_with.as_str(),
                    "🔐 vault key wrap replaced"
                );
                if unlocked_with == WrapMethod::Recovery {
                    tracing::info!(
                        target: "audit",
                        event = "vault.recovery_used",
                        caller_id = %caller_id,
                        method = wrap.method.as_str(),
                        "🔐 vault unlocked with the recovery phrase to set a new wrap"
                    );
                }
                Ok(())
            }
            ReplaceWrap::NoKeys => {
                Self::reject(caller_id, "replace_wrap", "no_keys");
                Err(DomainError::not_found("VaultKeys", "not set up"))
            }
            ReplaceWrap::VerifierMismatch => {
                Self::reject(caller_id, "replace_wrap", "verifier_mismatch");
                Err(DomainError::access_denied(
                    "VaultKeys",
                    "This browser has not unlocked the vault key",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::vault_key_ports::{
        ARGON2_MIN_ITERATIONS, ARGON2_MIN_MEMORY_KIB, KEM_PUBLIC_LEN, KEY_PROOF_LEN,
        MockVaultKeyRepository, SIG_PUBLIC_LEN, VAULT_KEY_FORMAT, WRAPPED_MASTER_LEN, WrapKdf,
    };
    use crate::common::errors::ErrorKind;

    fn set() -> VaultKeySet {
        VaultKeySet {
            format: VAULT_KEY_FORMAT,
            kem_public: vec![1; KEM_PUBLIC_LEN],
            sig_public: vec![2; SIG_PUBLIC_LEN],
            key_proof: vec![3; KEY_PROOF_LEN],
            wrapped_private: vec![4; 300],
        }
    }

    fn passphrase() -> VaultKeyWrap {
        VaultKeyWrap {
            method: WrapMethod::Passphrase,
            kdf: WrapKdf::Argon2id {
                memory_kib: ARGON2_MIN_MEMORY_KIB,
                iterations: ARGON2_MIN_ITERATIONS,
                parallelism: 4,
            },
            salt: vec![5; 16],
            wrapped_master: vec![6; WRAPPED_MASTER_LEN],
        }
    }

    fn recovery() -> VaultKeyWrap {
        VaultKeyWrap {
            method: WrapMethod::Recovery,
            kdf: WrapKdf::HkdfSha256,
            salt: vec![7; 32],
            wrapped_master: vec![8; WRAPPED_MASTER_LEN],
        }
    }

    /// Off means off for writes and reads alike, and the store is never
    /// asked: a switch that only hid the web page would leave the routes
    /// taking key material nobody meant to accept.
    #[tokio::test]
    async fn off_answers_not_found_without_touching_the_store() {
        let svc = VaultKeyService::new(Arc::new(MockVaultKeyRepository::new()), false);
        let id = Uuid::new_v4();
        assert_eq!(svc.status(id).await.unwrap(), (false, false));
        assert_eq!(svc.get(id).await.unwrap_err().kind, ErrorKind::NotFound);
        let err = svc
            .create(id, set(), &[9; 32], passphrase(), recovery())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
        let err = svc
            .replace_wrap(id, &[9; 32], WrapMethod::Passphrase, passphrase())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
    }

    /// A weak wrap is refused before the store sees it, at creation and
    /// at replacement.
    #[tokio::test]
    async fn a_weak_passphrase_wrap_never_reaches_the_store() {
        let svc = VaultKeyService::new(Arc::new(MockVaultKeyRepository::new()), true);
        let mut weak = passphrase();
        weak.kdf = WrapKdf::Argon2id {
            memory_kib: 19 * 1024,
            iterations: 2,
            parallelism: 1,
        };
        let id = Uuid::new_v4();
        let err = svc
            .create(id, set(), &[9; 32], weak.clone(), recovery())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
        let err = svc
            .replace_wrap(id, &[9; 32], WrapMethod::Passphrase, weak)
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    /// The two wraps cannot be swapped or doubled: a "recovery" slot
    /// holding a second passphrase wrap would leave the person without a
    /// recovery phrase while the app says they have one.
    #[tokio::test]
    async fn both_wraps_must_be_what_they_are_filed_as() {
        let svc = VaultKeyService::new(Arc::new(MockVaultKeyRepository::new()), true);
        let err = svc
            .create(Uuid::new_v4(), set(), &[9; 32], passphrase(), passphrase())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn a_second_key_set_is_a_conflict() {
        let mut repo = MockVaultKeyRepository::new();
        repo.expect_create().returning(|_, _, _, _| Ok(false));
        let svc = VaultKeyService::new(Arc::new(repo), true);
        let err = svc
            .create(Uuid::new_v4(), set(), &[9; 32], passphrase(), recovery())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::AlreadyExists);
    }

    /// The store is given the SHA-256 of the verifier, never the verifier
    /// itself: a copy of the database must not hold what authorizes a
    /// replacement.
    #[tokio::test]
    async fn the_store_only_ever_sees_the_verifiers_hash() {
        let verifier = [0x42u8; 32];
        let expected: [u8; 32] = Sha256::digest(verifier).into();
        let mut repo = MockVaultKeyRepository::new();
        repo.expect_replace_wrap()
            .withf(move |_, hash, _| *hash == expected && *hash != verifier)
            .returning(|_, _, _| Ok(ReplaceWrap::Replaced));
        let svc = VaultKeyService::new(Arc::new(repo), true);
        svc.replace_wrap(
            Uuid::new_v4(),
            &verifier,
            WrapMethod::Passphrase,
            passphrase(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_wrong_verifier_is_forbidden_and_no_keys_is_not_found() {
        let mut repo = MockVaultKeyRepository::new();
        repo.expect_replace_wrap()
            .times(1)
            .returning(|_, _, _| Ok(ReplaceWrap::VerifierMismatch));
        repo.expect_replace_wrap()
            .times(1)
            .returning(|_, _, _| Ok(ReplaceWrap::NoKeys));
        let svc = VaultKeyService::new(Arc::new(repo), true);
        let id = Uuid::new_v4();
        let err = svc
            .replace_wrap(id, &[1; 32], WrapMethod::Passphrase, passphrase())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::AccessDenied);
        let err = svc
            .replace_wrap(id, &[1; 32], WrapMethod::Recovery, recovery())
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
    }
}
