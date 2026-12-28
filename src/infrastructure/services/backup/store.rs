//! Blobs: reading them from the server's storage as stored, and keeping
//! them in a repository.
//!
//! "As stored" is the point. The server's own read path decrypts; this one
//! goes under it, to the bare backend, so a blob encrypted at rest is copied
//! as ciphertext and no key is ever read. (This is the one place outside
//! the storage layer that builds a bare backend; it reads through the
//! backend's own methods and never builds a path into the live store.)

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::application::ports::blob_storage_ports::BlobStorageBackend;
use crate::common::config::{AppConfig, StorageBackendType};
use crate::infrastructure::services::encrypted_blob_backend::{BlobFormat, HEADER_SIZE};
use crate::infrastructure::services::entry_backend::{ACTIVE_BACKEND_NAME_KEY, build_base_backend};
use crate::infrastructure::services::local_blob_backend::LocalBlobBackend;
use crate::infrastructure::services::tenant_routed_blob_backend::TENANTS_DIR;

use super::{BackupError, BlobIndexEntry, Context, DEFAULT_ORGANIZATION, Result, StorageInfo};

/// The server's blob storage, bare: one backend per organization, with no
/// encryption, cache or retry wrapper around it.
pub struct LiveStorage {
    default: Arc<dyn BlobStorageBackend>,
    storage_path: PathBuf,
    organizations: HashMap<Uuid, Arc<dyn BlobStorageBackend>>,
    pub info: StorageInfo,
    /// Whether any at-rest key is configured, i.e. whether a blob's stored
    /// bytes can change while its name stays (key rotation).
    pub may_be_encrypted: bool,
}

impl LiveStorage {
    /// Resolve the storage the server would boot on, the same way it does:
    /// the entry named in the database, else the first declared entry, else
    /// the built-in default.
    pub async fn resolve(config: &AppConfig, conn: &mut PgConnection) -> Result<Self> {
        // Same question as `resolve_active_entry`, asked on this one
        // connection (that helper takes a pool).
        let stored: Option<String> = if config.storage_entries.is_empty() {
            None
        } else {
            sqlx::query_scalar("SELECT value FROM auth.admin_settings WHERE key = $1")
                .bind(ACTIVE_BACKEND_NAME_KEY)
                .fetch_optional(&mut *conn)
                .await
                .context(|| "reading the active storage entry".to_string())?
        };
        Self::for_entry(config, stored.as_deref()).await
    }

    /// The storage for a named entry (`None`: the first declared entry, or
    /// the built-in default when none is declared). A restore into an empty
    /// database uses this with the entry the snapshot was taken from, which
    /// is the entry the restored database will name as active.
    pub async fn for_entry(config: &AppConfig, stored: Option<&str>) -> Result<Self> {
        let (default, backend, entry, fps): (
            Arc<dyn BlobStorageBackend>,
            StorageBackendType,
            String,
            Vec<String>,
        ) = if config.storage_entries.is_empty() {
            let kind = config.storage.backend.clone();
            let backend: Arc<dyn BlobStorageBackend> = match kind {
                StorageBackendType::Local => Arc::new(LocalBlobBackend::new(&config.storage_path)),
                StorageBackendType::S3 => Arc::new(
                    crate::infrastructure::services::s3_blob_backend::S3BlobBackend::new(
                        config.storage.s3.as_ref().ok_or_else(|| {
                            BackupError::new(
                                "the S3 storage backend is selected but not configured",
                            )
                        })?,
                    ),
                ),
                StorageBackendType::Azure => Arc::new(
                    crate::infrastructure::services::azure_blob_backend::AzureBlobBackend::new(
                        config.storage.azure.as_ref().ok_or_else(|| {
                            BackupError::new(
                                "the Azure storage backend is selected but not configured",
                            )
                        })?,
                    ),
                ),
            };
            let fps = if config.storage.encryption.enabled {
                vec!["legacy-key".to_string()]
            } else {
                Vec::new()
            };
            (backend, kind, "legacy".to_string(), fps)
        } else {
            let entry = match stored {
                Some(name) => config
                    .storage_entries
                    .iter()
                    .find(|e| e.name == name)
                    .ok_or_else(|| {
                        BackupError(format!(
                            "storage entry `{name}` is the active one, but it is not declared in \
                             OXICLOUD_STORAGE_ENTRIES"
                        ))
                    })?,
                None => &config.storage_entries[0],
            };
            let fps = entry
                .encryption_pairs()
                .iter()
                .filter_map(|p| p.fingerprint_short())
                .collect();
            (
                build_base_backend(entry, &config.storage_path),
                entry.backend.clone(),
                entry.name.clone(),
                fps,
            )
        };
        default
            .initialize()
            .await
            .context(|| "opening the server's blob storage".to_string())?;
        let may_be_encrypted = !fps.is_empty();
        Ok(Self {
            default,
            storage_path: config.storage_path.clone(),
            organizations: HashMap::new(),
            info: StorageInfo {
                backend: match backend {
                    StorageBackendType::Local => "local",
                    StorageBackendType::S3 => "s3",
                    StorageBackendType::Azure => "azure",
                }
                .to_string(),
                entry,
                key_fingerprints: fps,
            },
            may_be_encrypted,
        })
    }

    /// A storage rooted at a plain directory. For tests.
    pub fn local(storage_path: &Path) -> Self {
        Self {
            default: Arc::new(LocalBlobBackend::new(storage_path)),
            storage_path: storage_path.to_path_buf(),
            organizations: HashMap::new(),
            info: StorageInfo {
                backend: "local".into(),
                entry: "legacy".into(),
                key_fingerprints: Vec::new(),
            },
            may_be_encrypted: false,
        }
    }

    /// The backend that holds `organization`'s blobs: the configured one for
    /// the default organization, its own directory under `.tenants/` for any
    /// other. Same rule as `TenantRoutedBlobBackend`.
    pub async fn backend(&mut self, organization: Uuid) -> Result<Arc<dyn BlobStorageBackend>> {
        if organization == DEFAULT_ORGANIZATION {
            return Ok(self.default.clone());
        }
        if let Some(b) = self.organizations.get(&organization) {
            return Ok(b.clone());
        }
        let root = self
            .storage_path
            .join(TENANTS_DIR)
            .join(organization.to_string());
        let backend: Arc<dyn BlobStorageBackend> = Arc::new(LocalBlobBackend::new(&root));
        backend
            .initialize()
            .await
            .context(|| format!("opening blob storage of organization {organization}"))?;
        self.organizations.insert(organization, backend.clone());
        Ok(backend)
    }
}

/// What reading a blob's stored bytes says about them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    /// The content hashes to the blob's name.
    Proven,
    /// The bytes are not encrypted at rest and do NOT hash to the name.
    Damaged,
    /// Encrypted at rest (or an old header-less shape that may be): only the
    /// key holder can tell. Not a finding.
    Unknowable,
}

/// Hashes a blob's stored bytes twice as they stream past: BLAKE3 of all of
/// them (what the index records), and BLAKE3 of the content, which for a
/// blob that is not encrypted at rest must equal its name.
pub struct StoredHasher {
    whole: blake3::Hasher,
    body: blake3::Hasher,
    head: Vec<u8>,
    decided: bool,
    format: BlobFormat,
    bytes: u64,
}

impl Default for StoredHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StoredHasher {
    pub fn new() -> Self {
        Self {
            whole: blake3::Hasher::new(),
            body: blake3::Hasher::new(),
            head: Vec::with_capacity(HEADER_SIZE),
            decided: false,
            format: BlobFormat::Legacy,
            bytes: 0,
        }
    }

    fn decide(&mut self) {
        self.format = BlobFormat::classify(&self.head);
        // No header: the content is everything. Otherwise the header comes
        // first, then content (or ciphertext, which `finish` ignores).
        if self.format == BlobFormat::Legacy {
            self.body.update(&self.head);
        }
        self.decided = true;
    }

    pub fn update(&mut self, mut chunk: &[u8]) {
        self.whole.update(chunk);
        self.bytes += chunk.len() as u64;
        if !self.decided {
            let need = HEADER_SIZE - self.head.len();
            let take = need.min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
            if self.head.len() < HEADER_SIZE {
                return;
            }
            self.decide();
        }
        self.body.update(chunk);
    }

    /// `(stored bytes, BLAKE3 of the stored bytes, verdict against `name`)`.
    pub fn finish(mut self, name: &str) -> (u64, String, Integrity) {
        if !self.decided {
            // Shorter than a header: header-less by definition.
            self.decide();
        }
        let body = self.body.finalize().to_hex().to_string();
        let integrity = match self.format {
            BlobFormat::PlaintextV1 if body == name => Integrity::Proven,
            BlobFormat::PlaintextV1 => Integrity::Damaged,
            BlobFormat::Legacy if body == name => Integrity::Proven,
            // Header-less and not matching: either damaged, or the old
            // header-less ciphertext. Cannot be told apart without the key.
            BlobFormat::Legacy => Integrity::Unknowable,
            BlobFormat::EncryptedV1 { .. } => Integrity::Unknowable,
        };
        (
            self.bytes,
            self.whole.finalize().to_hex().to_string(),
            integrity,
        )
    }
}

/// Hash a file on disk the way [`StoredHasher`] does.
pub fn hash_file(path: &Path, name: &str) -> std::io::Result<(u64, String, Integrity)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = StoredHasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish(name))
}

/// The first bytes of a file, at most a header's worth.
pub fn file_head(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut head = vec![0u8; HEADER_SIZE];
    let mut file = std::fs::File::open(path)?;
    let mut filled = 0;
    while filled < head.len() {
        let n = file.read(&mut head[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    head.truncate(filled);
    Ok(head)
}

/// Outcome of streaming one blob out of a backend into a file.
pub struct Fetched {
    pub bytes: u64,
    pub b3: String,
    pub integrity: Integrity,
}

/// Stream `hash` from `backend` into `dest` (created, synced, not renamed).
/// `Ok(None)` when the backend says the blob does not exist.
pub async fn fetch_to_file(
    backend: &dyn BlobStorageBackend,
    hash: &str,
    dest: &Path,
) -> Result<Option<Fetched>> {
    let mut stream = match backend.get_blob_stream(hash).await {
        Ok(s) => s,
        Err(e) => {
            // A read error is never proof of absence: only an explicit
            // "does not exist" from the backend makes a blob missing.
            return match backend.blob_exists(hash).await {
                Ok(false) => Ok(None),
                _ => Err(BackupError(format!("reading blob {hash}: {e}"))),
            };
        }
    };
    let mut file = tokio::fs::File::create(dest)
        .await
        .context(|| format!("creating {}", dest.display()))?;
    let mut hasher = StoredHasher::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context(|| format!("reading blob {hash}"))?;
        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .context(|| format!("writing {}", dest.display()))?;
    }
    file.sync_all()
        .await
        .context(|| format!("syncing {}", dest.display()))?;
    let (bytes, b3, integrity) = hasher.finish(hash);
    Ok(Some(Fetched {
        bytes,
        b3,
        integrity,
    }))
}

/// The first header's worth of a blob in a backend.
pub async fn backend_head(backend: &dyn BlobStorageBackend, hash: &str) -> Result<Vec<u8>> {
    let mut stream = backend
        .get_blob_range_stream(hash, 0, Some(HEADER_SIZE as u64))
        .await
        .context(|| format!("reading the start of blob {hash}"))?;
    let mut head = Vec::with_capacity(HEADER_SIZE);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context(|| format!("reading the start of blob {hash}"))?;
        head.extend_from_slice(&chunk);
        if head.len() >= HEADER_SIZE {
            break;
        }
    }
    head.truncate(HEADER_SIZE);
    Ok(head)
}

/// Writes `blobs.jsonl`, hashing it as it goes.
pub struct IndexWriter {
    file: std::io::BufWriter<std::fs::File>,
    hasher: Sha256,
    pub count: u64,
    pub stored_bytes: u64,
}

impl IndexWriter {
    pub fn create(path: &Path) -> Result<Self> {
        let file =
            std::fs::File::create(path).context(|| format!("creating {}", path.display()))?;
        Ok(Self {
            file: std::io::BufWriter::new(file),
            hasher: Sha256::new(),
            count: 0,
            stored_bytes: 0,
        })
    }

    pub fn push(&mut self, entry: &BlobIndexEntry) -> Result<()> {
        let mut line =
            serde_json::to_vec(entry).context(|| "encoding a blob index line".to_string())?;
        line.push(b'\n');
        self.hasher.update(&line);
        self.file
            .write_all(&line)
            .context(|| "writing the blob index".to_string())?;
        self.count += 1;
        self.stored_bytes += entry.n;
        Ok(())
    }

    /// Flush, sync and return the file's SHA-256.
    pub fn finish(mut self) -> Result<String> {
        self.file
            .flush()
            .and_then(|_| self.file.get_ref().sync_all())
            .context(|| "syncing the blob index".to_string())?;
        Ok(hex::encode(self.hasher.finalize()))
    }
}

/// Reads `blobs.jsonl` line by line.
pub struct IndexReader {
    lines: std::io::Lines<BufReader<std::fs::File>>,
    path: PathBuf,
}

impl IndexReader {
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).context(|| format!("opening {}", path.display()))?;
        Ok(Self {
            lines: BufReader::new(file).lines(),
            path: path.to_path_buf(),
        })
    }
}

impl Iterator for IndexReader {
    type Item = Result<BlobIndexEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let line = match self.lines.next()? {
            Ok(l) => l,
            Err(e) => {
                return Some(Err(BackupError(format!(
                    "reading {}: {e}",
                    self.path.display()
                ))));
            }
        };
        Some(
            serde_json::from_str::<BlobIndexEntry>(&line)
                .context(|| format!("parsing a line of {}", self.path.display()))
                .and_then(|entry| {
                    if super::is_blob_hash(&entry.h) {
                        Ok(entry)
                    } else {
                        Err(BackupError(format!(
                            "{} names a blob `{}` that is not a content hash",
                            self.path.display(),
                            entry.h
                        )))
                    }
                }),
        )
    }
}

/// SHA-256 of a file, as hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .context(|| format!("reading {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// fsync a directory, so a rename into it survives a power loss.
pub fn sync_dir(dir: &Path) -> Result<()> {
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .context(|| format!("syncing {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAGIC: &[u8] = b"OXCPT\x00\x01";

    fn name_of(content: &[u8]) -> String {
        blake3::hash(content).to_hex().to_string()
    }

    fn run(stored: &[u8], name: &str, step: usize) -> (u64, String, Integrity) {
        let mut h = StoredHasher::new();
        for chunk in stored.chunks(step.max(1)) {
            h.update(chunk);
        }
        h.finish(name)
    }

    #[test]
    fn a_plain_blob_with_a_header_proves_itself() {
        let content = b"hello backup";
        let mut stored = MAGIC.to_vec();
        stored.extend_from_slice(&[0u8; 8]);
        stored.extend_from_slice(content);
        // Whatever the read sizes, including ones that split the header.
        for step in [1, 3, 15, 16, 4096] {
            let (n, b3, verdict) = run(&stored, &name_of(content), step);
            assert_eq!(n, stored.len() as u64);
            assert_eq!(b3, blake3::hash(&stored).to_hex().to_string());
            assert_eq!(verdict, Integrity::Proven, "step {step}");
        }
    }

    #[test]
    fn a_flipped_byte_in_a_plain_blob_is_damage() {
        // The check a backup makes for free: content that no longer hashes
        // to its own name is reported the moment it is read.
        let content = b"hello backup";
        let mut stored = MAGIC.to_vec();
        stored.extend_from_slice(&[0u8; 8]);
        stored.extend_from_slice(b"hellp backup");
        assert_eq!(run(&stored, &name_of(content), 7).2, Integrity::Damaged);
    }

    #[test]
    fn a_header_less_blob_proves_itself_and_a_short_one_too() {
        // Organizations other than the default one store without a header.
        let content = b"raw";
        assert_eq!(run(content, &name_of(content), 2).2, Integrity::Proven);
        let empty = b"";
        assert_eq!(run(empty, &name_of(empty), 1).2, Integrity::Proven);
    }

    #[test]
    fn an_encrypted_blob_is_never_called_damaged() {
        // Without the key nothing can be said, and saying "damaged" would
        // send an operator chasing a fault that is not there.
        let mut stored = MAGIC.to_vec();
        stored.extend_from_slice(&[9u8; 8]);
        stored.extend_from_slice(b"ciphertext-and-tag");
        assert_eq!(run(&stored, &name_of(b"x"), 5).2, Integrity::Unknowable);
    }

    #[test]
    fn the_index_refuses_a_name_that_is_not_a_hash() {
        // The index is joined to paths on restore; a line naming
        // `../../etc/x` must stop the run, not be followed.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blobs.jsonl");
        std::fs::write(
            &path,
            format!(
                "{{\"t\":\"{}\",\"h\":\"../../../etc/passwd\",\"n\":1,\"b3\":\"\"}}\n",
                DEFAULT_ORGANIZATION
            ),
        )
        .unwrap();
        let mut reader = IndexReader::open(&path).unwrap();
        let err = reader.next().unwrap().unwrap_err();
        assert!(err.0.contains("not a content hash"), "{err}");
    }

    #[test]
    fn index_round_trip_and_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blobs.jsonl");
        let entry = BlobIndexEntry {
            t: DEFAULT_ORGANIZATION,
            h: "a".repeat(64),
            n: 42,
            b3: "b".repeat(64),
            missing: false,
            damaged: false,
        };
        let mut w = IndexWriter::create(&path).unwrap();
        w.push(&entry).unwrap();
        let sum = w.finish().unwrap();
        assert_eq!(sum, sha256_file(&path).unwrap());
        let back: Vec<_> = IndexReader::open(&path)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(back, vec![entry]);
    }
}
