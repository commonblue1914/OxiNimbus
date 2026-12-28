//! Vault keys: what a person's browser needs to open end-to-end encrypted
//! drives, as the server stores it.
//!
//! The server keeps two kinds of thing and can open neither:
//!
//! * the **key set**: the public halves of the person's key pairs in the
//!   clear, and the private halves wrapped by the person's master key;
//! * one **wrap** of that master key per way of unlocking: a passphrase
//!   stretched with Argon2id in the browser, and a recovery phrase.
//!
//! Every byte string here is made by the browser. The server checks sizes
//! and the cost of the stretching, never content. Design, formats and
//! what this does not cover: `docs/architecture/vault-keys.md`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;

/// The key-set layout a browser makes today: X25519 with ML-KEM-1024.
/// A browser that sends a number this server does not know is refused
/// rather than stored and misread later.
pub const VAULT_KEY_FORMAT: i16 = 2;
/// The first layout: X25519 with ML-KEM-768. Still accepted and still
/// opened, so key sets made under it keep working.
pub const VAULT_KEY_FORMAT_MLKEM768: i16 = 1;

/// Size of the public half for receiving keys: an X25519 public key (32
/// bytes) followed by the ML-KEM one (1184 bytes for ML-KEM-768, 1568 for
/// ML-KEM-1024). `None` for a format this server does not know.
pub const fn kem_public_len(format: i16) -> Option<usize> {
    match format {
        VAULT_KEY_FORMAT_MLKEM768 => Some(32 + 1184),
        VAULT_KEY_FORMAT => Some(32 + 1568),
        _ => None,
    }
}
/// Ed25519 public key.
pub const SIG_PUBLIC_LEN: usize = 32;
/// Ed25519 signature.
pub const KEY_PROOF_LEN: usize = 64;
/// AES-256-GCM: nonce (12) + master key (32) + tag (16).
pub const WRAPPED_MASTER_LEN: usize = 12 + 32 + 16;
/// The smallest AES-256-GCM box (nonce + tag) up to room for the three
/// private halves with headroom for a later algorithm set.
pub const WRAPPED_PRIVATE_MIN: usize = 12 + 16;
pub const WRAPPED_PRIVATE_MAX: usize = 8192;
pub const VERIFIER_LEN: usize = 32;
pub const SALT_MIN: usize = 16;
pub const SALT_MAX: usize = 64;

/// Argon2id floor for a passphrase wrap: RFC 9106's second recommended
/// setting (64 MiB, 3 passes). A wrap stretched with less is refused, so a
/// client that was tampered with, or simply old, cannot leave a master
/// key behind a cheap guess. The ceilings only stop a stored wrap from
/// asking a browser for memory or time it cannot give.
pub const ARGON2_MIN_MEMORY_KIB: u32 = 64 * 1024;
pub const ARGON2_MAX_MEMORY_KIB: u32 = 4 * 1024 * 1024;
pub const ARGON2_MIN_ITERATIONS: u32 = 3;
pub const ARGON2_MAX_ITERATIONS: u32 = 64;
pub const ARGON2_MAX_PARALLELISM: u32 = 16;

/// A way of unlocking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapMethod {
    Passphrase,
    Recovery,
}

impl WrapMethod {
    pub const ALL: [WrapMethod; 2] = [WrapMethod::Passphrase, WrapMethod::Recovery];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passphrase => "passphrase",
            Self::Recovery => "recovery",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "passphrase" => Some(Self::Passphrase),
            "recovery" => Some(Self::Recovery),
            _ => None,
        }
    }
}

/// How the browser turned the secret into the key that wraps the master
/// key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapKdf {
    Argon2id {
        memory_kib: u32,
        iterations: u32,
        parallelism: u32,
    },
    /// For a secret that is already 256 random bits.
    HkdfSha256,
}

/// One wrapped copy of the master key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultKeyWrap {
    pub method: WrapMethod,
    pub kdf: WrapKdf,
    pub salt: Vec<u8>,
    pub wrapped_master: Vec<u8>,
}

impl VaultKeyWrap {
    /// Sizes, the pairing of method and stretching, and the Argon2id
    /// floor. `Err` carries a stable reason key for the audit line.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.wrapped_master.len() != WRAPPED_MASTER_LEN {
            return Err("bad_wrapped_master");
        }
        if !(SALT_MIN..=SALT_MAX).contains(&self.salt.len()) {
            return Err("bad_salt");
        }
        match (self.method, self.kdf) {
            (
                WrapMethod::Passphrase,
                WrapKdf::Argon2id {
                    memory_kib,
                    iterations,
                    parallelism,
                },
            ) => {
                if memory_kib < ARGON2_MIN_MEMORY_KIB || iterations < ARGON2_MIN_ITERATIONS {
                    return Err("weak_kdf");
                }
                if memory_kib > ARGON2_MAX_MEMORY_KIB
                    || iterations > ARGON2_MAX_ITERATIONS
                    || !(1..=ARGON2_MAX_PARALLELISM).contains(&parallelism)
                {
                    return Err("kdf_out_of_range");
                }
                Ok(())
            }
            (WrapMethod::Recovery, WrapKdf::HkdfSha256) => Ok(()),
            // A passphrase that is not stretched, or a recovery phrase
            // filed as if it were one.
            _ => Err("kdf_method_mismatch"),
        }
    }
}

/// A person's key set as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultKeySet {
    pub format: i16,
    pub kem_public: Vec<u8>,
    pub sig_public: Vec<u8>,
    pub key_proof: Vec<u8>,
    pub wrapped_private: Vec<u8>,
}

impl VaultKeySet {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Some(kem_public_len) = kem_public_len(self.format) else {
            return Err("unknown_format");
        };
        if self.kem_public.len() != kem_public_len {
            return Err("bad_kem_public");
        }
        if self.sig_public.len() != SIG_PUBLIC_LEN {
            return Err("bad_sig_public");
        }
        if self.key_proof.len() != KEY_PROOF_LEN {
            return Err("bad_key_proof");
        }
        if !(WRAPPED_PRIVATE_MIN..=WRAPPED_PRIVATE_MAX).contains(&self.wrapped_private.len()) {
            return Err("bad_wrapped_private");
        }
        Ok(())
    }
}

/// A key set with its wraps and dates, as read back.
#[derive(Debug, Clone)]
pub struct StoredVaultKeys {
    pub set: VaultKeySet,
    pub wraps: Vec<StoredVaultKeyWrap>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct StoredVaultKeyWrap {
    pub wrap: VaultKeyWrap,
    pub created_at: DateTime<Utc>,
}

/// What became of an attempt to replace a wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceWrap {
    Replaced,
    /// The person has no key set.
    NoKeys,
    /// The key set's verifier is not the one presented: the caller's
    /// browser does not hold this master key.
    VerifierMismatch,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait VaultKeyRepository: Send + Sync {
    /// The person's key set, or `None` when they have not set one up.
    async fn get(&self, user_id: Uuid) -> Result<Option<StoredVaultKeys>, DomainError>;

    /// Whether the person has a key set, without reading it.
    async fn exists(&self, user_id: Uuid) -> Result<bool, DomainError>;

    /// Stores a new key set with its wraps, all or nothing. `false` when
    /// the person already has one: an existing set is never overwritten,
    /// since everything wrapped to it would be lost.
    async fn create(
        &self,
        user_id: Uuid,
        set: &VaultKeySet,
        verifier_hash: &[u8; 32],
        wraps: &[VaultKeyWrap],
    ) -> Result<bool, DomainError>;

    /// Replaces the wrap for `wrap.method`, only while the key set's
    /// verifier hash is `verifier_hash`. The check and the write are one
    /// statement.
    async fn replace_wrap(
        &self,
        user_id: Uuid,
        verifier_hash: &[u8; 32],
        wrap: &VaultKeyWrap,
    ) -> Result<ReplaceWrap, DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passphrase_wrap() -> VaultKeyWrap {
        VaultKeyWrap {
            method: WrapMethod::Passphrase,
            kdf: WrapKdf::Argon2id {
                memory_kib: ARGON2_MIN_MEMORY_KIB,
                iterations: ARGON2_MIN_ITERATIONS,
                parallelism: 4,
            },
            salt: vec![1; 16],
            wrapped_master: vec![2; WRAPPED_MASTER_LEN],
        }
    }

    #[test]
    fn a_wrap_at_the_floor_is_accepted() {
        assert_eq!(passphrase_wrap().validate(), Ok(()));
        let recovery = VaultKeyWrap {
            method: WrapMethod::Recovery,
            kdf: WrapKdf::HkdfSha256,
            salt: vec![1; 32],
            wrapped_master: vec![2; WRAPPED_MASTER_LEN],
        };
        assert_eq!(recovery.validate(), Ok(()));
    }

    /// The floor is the point of checking at all: a passphrase wrap with
    /// cheap stretching is what an attacker with a copy of the database
    /// would hope to find.
    #[test]
    fn stretching_below_the_floor_is_refused() {
        let mut w = passphrase_wrap();
        w.kdf = WrapKdf::Argon2id {
            memory_kib: ARGON2_MIN_MEMORY_KIB - 1,
            iterations: 3,
            parallelism: 4,
        };
        assert_eq!(w.validate(), Err("weak_kdf"));
        w.kdf = WrapKdf::Argon2id {
            memory_kib: ARGON2_MIN_MEMORY_KIB,
            iterations: 2,
            parallelism: 4,
        };
        assert_eq!(w.validate(), Err("weak_kdf"));
    }

    #[test]
    fn a_passphrase_that_is_not_stretched_is_refused() {
        let mut w = passphrase_wrap();
        w.kdf = WrapKdf::HkdfSha256;
        assert_eq!(w.validate(), Err("kdf_method_mismatch"));
        let mut r = passphrase_wrap();
        r.method = WrapMethod::Recovery;
        assert_eq!(r.validate(), Err("kdf_method_mismatch"));
    }

    #[test]
    fn sizes_are_exact() {
        let mut w = passphrase_wrap();
        w.wrapped_master.pop();
        assert_eq!(w.validate(), Err("bad_wrapped_master"));
        let mut w = passphrase_wrap();
        w.salt = vec![0; 15];
        assert_eq!(w.validate(), Err("bad_salt"));
        let mut w = passphrase_wrap();
        w.kdf = WrapKdf::Argon2id {
            memory_kib: ARGON2_MAX_MEMORY_KIB + 1,
            iterations: 3,
            parallelism: 4,
        };
        assert_eq!(w.validate(), Err("kdf_out_of_range"));
    }

    #[test]
    fn an_unknown_format_is_refused_not_guessed() {
        let set = |format: i16, kem: usize| VaultKeySet {
            format,
            kem_public: vec![0; kem],
            sig_public: vec![0; SIG_PUBLIC_LEN],
            key_proof: vec![0; KEY_PROOF_LEN],
            wrapped_private: vec![0; 200],
        };
        assert_eq!(set(3, 1600).validate(), Err("unknown_format"));
        assert_eq!(set(0, 1216).validate(), Err("unknown_format"));
        // ML-KEM-1024 is what a browser makes now; ML-KEM-768 key sets
        // from the first layout are still stored and handed back.
        assert_eq!(set(2, 1600).validate(), Ok(()));
        assert_eq!(set(1, 1216).validate(), Ok(()));
        // Each format has its own size: a 768 key filed as 1024 is refused.
        assert_eq!(set(2, 1216).validate(), Err("bad_kem_public"));
        assert_eq!(set(1, 1600).validate(), Err("bad_kem_public"));
    }

    #[test]
    fn method_names_round_trip() {
        for m in WrapMethod::ALL {
            assert_eq!(WrapMethod::parse(m.as_str()), Some(m));
        }
        assert_eq!(WrapMethod::parse("opaque"), None);
    }
}
