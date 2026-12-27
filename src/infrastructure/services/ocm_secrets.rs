//! Secrets of partner sharing: making them, comparing them, and keeping
//! them at rest.
//!
//! Open Cloud Mesh hands a share over with a `sharedSecret`: whoever
//! holds it may read the share over WebDAV. Two kinds pass through this
//! server, and they are kept differently:
//!
//! * **Secrets we issue** (a share we sent). The door looks a caller's
//!   secret up by its SHA-256 ([`hash_secret`]), so the database never
//!   needs the secret itself to let a partner in, and only the hash is
//!   kept.
//! * **Secrets we were given** (a share we received). We must present
//!   them, so they are stored sealed and opened per request.
//!
//! "Sealed" is AES-256-GCM under the partner key ([`OcmSecrets`]), with
//! the organization's id as associated data, laid out as
//! `key fingerprint (8) | nonce (12) | ciphertext and tag`. A database
//! dump without the key yields no usable secret, and a sealed value
//! copied into another organization's row does not open.
//!
//! The key is its own (`OXICLOUD_OCM_SECRET_KEY`, or a file created
//! beside the storage on first use) and NOT derived from the session
//! signing secret: that one is replaced freely (it only logs people out),
//! and tying the two together would turn a session-key change into the
//! silent loss of every received share. The fingerprint in each sealed
//! value makes a changed key a named error ([`SealError::OtherKey`])
//! instead of a failed decryption nobody can explain.
//!
//! A key is only ever made when nothing is sealed yet ([`OcmSecrets::load`]).
//! The file is a sidecar of the storage directory, and that directory is
//! not always kept (a container without a volume, a restore of the
//! database alone, blobs in S3): making a fresh key there would start
//! cleanly and leave every received share unusable, with the old key
//! gone. So the start is told which keys the stored values were sealed
//! with, refuses to replace a missing key, and says at every start which
//! key it uses (`common/di.rs`).
//!
//! See `docs/architecture/partner-sharing.md` § Secrets.

use std::fmt;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rand_core::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const FP_LEN: usize = 8;
const NONCE_LEN: usize = 12;
const KEY_FILE: &str = ".ocm_key";

/// A new shared secret or invitation token: 32 random bytes, URL-safe
/// base64 without padding (43 characters).
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What the database keeps of a secret or token to recognise it again.
/// The input is 256 random bits, so a plain hash is enough: there is
/// nothing to brute-force.
pub fn hash_secret(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// Compare two hashes without telling, through timing, how much matched.
pub fn hashes_equal(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealError {
    /// Sealed under a key this server does not have. Carries that key's
    /// fingerprint, in the form the start-up log prints this server's.
    OtherKey(String),
    /// Too short, altered, or sealed for another organization.
    Unreadable,
}

impl SealError {
    /// A stable key for audit lines.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::OtherKey(_) => "other_key",
            Self::Unreadable => "unreadable",
        }
    }
}

impl fmt::Display for SealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherKey(fp) => write!(
                f,
                "sealed with another partner key (fingerprint {fp}); \
                 restore that key in OXICLOUD_OCM_SECRET_KEY to read it"
            ),
            Self::Unreadable => f.write_str("the sealed secret cannot be read"),
        }
    }
}

impl std::error::Error for SealError {}

#[derive(Debug)]
pub enum KeyError {
    /// `OXICLOUD_OCM_SECRET_KEY` is not base64 of exactly 32 bytes.
    BadSetting,
    /// The key file exists but does not hold a key, or cannot be used.
    BadFile(String),
    /// There is no key, and the database holds secrets sealed with one.
    /// `sealed_with` are the fingerprints of the keys they were sealed
    /// with.
    Missing {
        path: PathBuf,
        sealed_with: Vec<String>,
    },
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadSetting => f.write_str(
                "OXICLOUD_OCM_SECRET_KEY must be base64 of exactly 32 bytes \
                 (for example: openssl rand -base64 32)",
            ),
            Self::BadFile(why) => write!(f, "the partner key file is unusable: {why}"),
            Self::Missing { path, sealed_with } => {
                // A handful names the situation; a restored database has
                // one, and a long list helps nobody.
                let shown = sealed_with
                    .iter()
                    .take(4)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = if sealed_with.len() > 4 { ", ..." } else { "" };
                write!(
                    f,
                    "{} is missing, and the database holds shares received from partners \
                     whose secrets were sealed with it (key fingerprint {shown}{more}). A new \
                     key could not open them, so none was made. Put the key file back, or set \
                     OXICLOUD_OCM_SECRET_KEY to that key. If the key is lost for good, set \
                     OXICLOUD_OCM_SECRET_KEY to a new one (openssl rand -base64 32): the \
                     shares received so far then stay unusable until each partner sends \
                     them again",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for KeyError {}

/// Where the partner key came from at this start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// `OXICLOUD_OCM_SECRET_KEY`.
    Setting,
    /// The key file, as an earlier start left it.
    File,
    /// The key file, made at this start.
    Created,
}

impl KeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Setting => "setting",
            Self::File => "file",
            Self::Created => "created",
        }
    }
}

/// The partner key. Cheap to clone; never printed.
#[derive(Clone)]
pub struct OcmSecrets {
    cipher: Aes256Gcm,
    fingerprint: [u8; FP_LEN],
}

impl fmt::Debug for OcmSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OcmSecrets({})", self.fingerprint_text())
    }
}

impl OcmSecrets {
    pub fn from_key(key: [u8; 32]) -> Self {
        let digest = Sha256::digest(key);
        let mut fingerprint = [0u8; FP_LEN];
        fingerprint.copy_from_slice(&digest[..FP_LEN]);
        Self {
            cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)),
            fingerprint,
        }
    }

    /// The key from `setting` (`OXICLOUD_OCM_SECRET_KEY`) when given,
    /// else from `<storage>/.ocm_key`.
    ///
    /// `sealed_with` is what the database already holds: the leading
    /// [`FP_LEN`] bytes of every stored sealed secret, which are the
    /// fingerprint of the key it was sealed with. A missing file is
    /// replaced by a fresh key ONLY when that list is empty, the first
    /// start. With anything sealed, a missing key is
    /// [`KeyError::Missing`]: a new key cannot read what the old one
    /// sealed, and making one would leave nothing to say so. An existing
    /// file that does not hold a key is an error for the same reason.
    pub fn load(
        setting: Option<&str>,
        storage_dir: &Path,
        sealed_with: &[Vec<u8>],
    ) -> Result<(Self, KeySource), KeyError> {
        if let Some(raw) = setting.map(str::trim).filter(|s| !s.is_empty()) {
            return decode_key(raw)
                .map(|key| (Self::from_key(key), KeySource::Setting))
                .ok_or(KeyError::BadSetting);
        }
        let path = key_file(storage_dir);
        if let Some(key) = read_key_file(&path)? {
            return Ok((Self::from_key(key), KeySource::File));
        }
        if !sealed_with.is_empty() {
            return Err(KeyError::Missing {
                sealed_with: sealed_with.iter().map(|fp| fingerprint_text(fp)).collect(),
                path,
            });
        }
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        match write_key_file(&path, &STANDARD.encode(key)) {
            Ok(()) => Ok((Self::from_key(key), KeySource::Created)),
            // Another instance starting on the same directory made it
            // between the read and the write. Its key is the key: two
            // instances with a key each could not read each other's rows.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_key_file(&path)?
                .map(|key| (Self::from_key(key), KeySource::File))
                .ok_or_else(|| KeyError::BadFile(format!("{} disappeared", path.display()))),
            Err(e) => Err(KeyError::BadFile(format!("{}: {e}", path.display()))),
        }
    }

    /// The key's fingerprint as the start-up log and error messages show
    /// it: `xx:yy:…`, 8 bytes of SHA-256, the same rendering as the
    /// storage keys'. Not a secret: it names a key without helping anyone
    /// guess it.
    pub fn fingerprint_text(&self) -> String {
        fingerprint_text(&self.fingerprint)
    }

    /// Of the keys the stored secrets were sealed with (`sealed_with`, as
    /// for [`Self::load`]), the fingerprints of those that are not this
    /// one: what this key cannot open.
    pub fn cannot_open(&self, sealed_with: &[Vec<u8>]) -> Vec<String> {
        sealed_with
            .iter()
            .filter(|fp| fp.as_slice() != self.fingerprint)
            .map(|fp| fingerprint_text(fp))
            .collect()
    }

    /// Seal `secret` for `tenant`.
    pub fn seal(&self, tenant: Uuid, secret: &str) -> Vec<u8> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let sealed = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: secret.as_bytes(),
                    aad: tenant.as_bytes(),
                },
            )
            // AES-GCM only fails on inputs of many gigabytes.
            .expect("sealing a short secret cannot fail");
        let mut out = Vec::with_capacity(FP_LEN + NONCE_LEN + sealed.len());
        out.extend_from_slice(&self.fingerprint);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        out
    }

    /// Open what [`Self::seal`] produced for the same `tenant`.
    pub fn open(&self, tenant: Uuid, sealed: &[u8]) -> Result<String, SealError> {
        if sealed.len() < FP_LEN + NONCE_LEN + 16 {
            return Err(SealError::Unreadable);
        }
        let (fingerprint, rest) = sealed.split_at(FP_LEN);
        if fingerprint != self.fingerprint {
            return Err(SealError::OtherKey(fingerprint_text(fingerprint)));
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        let plain = self
            .cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: tenant.as_bytes(),
                },
            )
            .map_err(|_| SealError::Unreadable)?;
        String::from_utf8(plain).map_err(|_| SealError::Unreadable)
    }
}

fn fingerprint_text(fingerprint: &[u8]) -> String {
    fingerprint
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn decode_key(raw: &str) -> Option<[u8; 32]> {
    let bytes = STANDARD
        .decode(raw)
        .or_else(|_| URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')))
        .ok()?;
    bytes.try_into().ok()
}

/// Where the key is kept when no setting holds it.
pub fn key_file(storage_dir: &Path) -> PathBuf {
    storage_dir.join(KEY_FILE)
}

/// The key in the file at `path`, or `None` when there is no such file.
///
/// A file that exists and is empty is read again for a moment before it
/// is called unusable: another instance starting on the same directory
/// creates the file and then writes it, and this one may look in between.
fn read_key_file(path: &Path) -> Result<Option<[u8; 32]>, KeyError> {
    let mut looks = 0;
    loop {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(KeyError::BadFile(format!("{}: {e}", path.display()))),
        };
        if text.trim().is_empty() && looks < 20 {
            looks += 1;
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }
        return decode_key(text.trim())
            .map(Some)
            .ok_or_else(|| KeyError::BadFile(format!("{} does not hold a key", path.display())));
    }
}

/// Write the key so that only the server's user can read it, and never
/// over an existing file.
fn write_key_file(path: &Path, encoded: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(encoded.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets(byte: u8) -> OcmSecrets {
        OcmSecrets::from_key([byte; 32])
    }

    #[test]
    fn tokens_are_long_random_and_url_safe() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }

    #[test]
    fn hashes_identify_a_secret() {
        assert_eq!(hash_secret("abc"), hash_secret("abc"));
        assert_ne!(hash_secret("abc"), hash_secret("abd"));
        assert!(hashes_equal(&hash_secret("abc"), &hash_secret("abc")));
        assert!(!hashes_equal(&hash_secret("abc"), &hash_secret("abd")));
        assert!(!hashes_equal(
            &hash_secret("abc"),
            &hash_secret("abc")[..31]
        ));
    }

    #[test]
    fn a_sealed_secret_opens_for_its_organization_only() {
        let s = secrets(7);
        let tenant = Uuid::from_u128(1);
        let sealed = s.seal(tenant, "the shared secret");
        assert_eq!(s.open(tenant, &sealed).unwrap(), "the shared secret");
        // The same bytes in another organization's row do not open.
        assert_eq!(
            s.open(Uuid::from_u128(2), &sealed),
            Err(SealError::Unreadable)
        );
        // Sealing twice gives different bytes (a fresh nonce each time).
        assert_ne!(sealed, s.seal(tenant, "the shared secret"));
        // The plaintext is not in the sealed bytes.
        assert!(!sealed.windows(6).any(|w| w == b"shared"));
    }

    // The case the fingerprint exists for: the key was replaced (a
    // restored database beside a new storage directory). The error must
    // say so, with the fingerprint an operator can look for.
    #[test]
    fn a_secret_sealed_with_another_key_is_named_as_such() {
        let old = secrets(1);
        let new = secrets(2);
        let tenant = Uuid::from_u128(1);
        let sealed = old.seal(tenant, "x");
        assert_eq!(
            new.open(tenant, &sealed),
            Err(SealError::OtherKey(old.fingerprint_text()))
        );
        assert_eq!(old.fingerprint_text().len(), 8 * 2 + 7);
    }

    #[test]
    fn altered_or_truncated_values_do_not_open() {
        let s = secrets(7);
        let tenant = Uuid::from_u128(1);
        let mut sealed = s.seal(tenant, "the shared secret");
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(s.open(tenant, &sealed), Err(SealError::Unreadable));
        assert_eq!(s.open(tenant, &sealed[..10]), Err(SealError::Unreadable));
        assert_eq!(s.open(tenant, &[]), Err(SealError::Unreadable));
    }

    #[test]
    fn the_key_comes_from_the_setting_when_given() {
        let dir = tempfile::tempdir().unwrap();
        let encoded = STANDARD.encode([9u8; 32]);
        let (s, source) = OcmSecrets::load(Some(&encoded), dir.path(), &[]).unwrap();
        assert_eq!(source, KeySource::Setting);
        assert_eq!(s.fingerprint_text(), secrets(9).fingerprint_text());
        // No file is written when the setting holds the key.
        assert!(!dir.path().join(KEY_FILE).exists());
        assert!(matches!(
            OcmSecrets::load(Some("too-short"), dir.path(), &[]),
            Err(KeyError::BadSetting)
        ));
    }

    #[test]
    fn the_key_file_is_created_once_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let (first, made) = OcmSecrets::load(None, dir.path(), &[]).unwrap();
        let (second, found) = OcmSecrets::load(Some("  "), dir.path(), &[]).unwrap();
        assert_eq!((made, found), (KeySource::Created, KeySource::File));
        assert_eq!(first.fingerprint_text(), second.fingerprint_text());
        let tenant = Uuid::from_u128(1);
        assert_eq!(second.open(tenant, &first.seal(tenant, "s")).unwrap(), "s");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    // A damaged key file must stop the server from quietly making a new
    // key: everything sealed so far would become unreadable.
    #[test]
    fn a_damaged_key_file_is_an_error_not_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(KEY_FILE), "not a key").unwrap();
        assert!(matches!(
            OcmSecrets::load(None, dir.path(), &[]),
            Err(KeyError::BadFile(_))
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(KEY_FILE)).unwrap(),
            "not a key"
        );
    }

    /// What the database holds of a secret sealed with `key`: its first
    /// bytes, the fingerprint.
    fn stored(key: &OcmSecrets) -> Vec<u8> {
        key.seal(Uuid::from_u128(1), "s")[..FP_LEN].to_vec()
    }

    // The storage directory was not kept (a container without a volume, a
    // database restored on another host, blobs in S3) and the server made
    // a fresh key: it started cleanly, and from then on every share
    // received from a partner failed for the member who opened it, with
    // the key that could read them gone. With anything sealed in the
    // database a missing key now stops the start, names the key that is
    // wanted, and makes nothing.
    #[test]
    fn a_missing_key_is_not_replaced_while_sealed_secrets_exist() {
        let dir = tempfile::tempdir().unwrap();
        let old = secrets(1);
        let error = OcmSecrets::load(None, dir.path(), &[stored(&old)]).unwrap_err();
        assert!(matches!(error, KeyError::Missing { .. }), "{error}");
        let text = error.to_string();
        assert!(text.contains(&old.fingerprint_text()), "{text}");
        assert!(text.contains("OXICLOUD_OCM_SECRET_KEY"), "{text}");
        assert!(text.contains(KEY_FILE), "{text}");
        assert!(!dir.path().join(KEY_FILE).exists());

        // Put back, by either way, and the start goes on with that key.
        let encoded = STANDARD.encode([1u8; 32]);
        let (by_setting, _) =
            OcmSecrets::load(Some(&encoded), dir.path(), &[stored(&old)]).unwrap();
        assert_eq!(
            by_setting.cannot_open(&[stored(&old)]),
            Vec::<String>::new()
        );
        std::fs::write(dir.path().join(KEY_FILE), &encoded).unwrap();
        let (by_file, source) = OcmSecrets::load(None, dir.path(), &[stored(&old)]).unwrap();
        assert_eq!(source, KeySource::File);
        assert_eq!(by_file.fingerprint_text(), old.fingerprint_text());
    }

    // A key that is there but is not the one the stored secrets were
    // sealed with (the setting changed, another install's file): the
    // start has to be able to say so, with both fingerprints.
    #[test]
    fn a_key_names_the_stored_secrets_it_cannot_open() {
        let (old, new) = (secrets(1), secrets(2));
        assert_eq!(
            new.cannot_open(&[stored(&old), stored(&new)]),
            vec![old.fingerprint_text()]
        );
        assert_eq!(new.cannot_open(&[]), Vec::<String>::new());
        // A value too short to carry a fingerprint is not this key's.
        assert_eq!(new.cannot_open(&[vec![1, 2]]), vec!["01:02".to_string()]);
    }

    // Two instances starting at once on one directory: the second found
    // the file made by the first and refused to start with a bare "File
    // exists", or read it before it was written. It takes the first
    // one's key.
    #[test]
    fn a_key_file_another_instance_is_writing_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEY_FILE);
        std::fs::write(&path, "").unwrap();
        let encoded = STANDARD.encode([5u8; 32]);
        let writer = std::thread::spawn({
            let path = path.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                std::fs::write(&path, format!("{encoded}\n")).unwrap();
            }
        });
        let (key, source) = OcmSecrets::load(None, dir.path(), &[]).unwrap();
        writer.join().unwrap();
        assert_eq!(source, KeySource::File);
        assert_eq!(key.fingerprint_text(), secrets(5).fingerprint_text());
    }
}
