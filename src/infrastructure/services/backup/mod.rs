//! Backup and restore: the repository format and what reads and writes it.
//!
//! Driven by `oxicloud backup …` (`src/cli/backup.rs`), never by the running
//! server. Design, the reasons behind it and what was left out:
//! `docs/architecture/backup-and-restore.md`.
//!
//! ## What a backup repository is
//!
//! ```text
//! <repository>/
//!   FORMAT                         "oxinimbus-backup 1"
//!   snapshots/<id>/manifest.json   written LAST; no manifest = not a snapshot
//!   snapshots/<id>/db/<schema>.<table>.copy
//!   snapshots/<id>/blobs.jsonl     every blob the snapshot's rows name
//!   blobs/<organization-id>/<xx>/<hash>.blob
//! ```
//!
//! Snapshots share one blob store. A blob's name is the hash of its content,
//! so a second snapshot copies only what the store lacks.
//!
//! ## The three rules everything here follows
//!
//! * **A snapshot that skipped something never reads as complete.** The
//!   manifest is written last and only when every table and every blob the
//!   rows name was copied. A blob the storage could not produce is a failed
//!   backup unless the operator asked for `--allow-missing`, and then it is
//!   named in the manifest and in every later report.
//! * **Stored bytes are copied as stored.** A blob encrypted at rest stays
//!   encrypted in the repository, and so does a vault file: no key is read,
//!   written or needed. Keys are NOT in a backup.
//! * **Nothing the repository says is trusted on the way back.** Table names
//!   are matched against the target's own catalog, hashes against a strict
//!   pattern, every file against its recorded checksum.

pub mod catalog;
pub mod create;
pub mod prune;
pub mod restore;
pub mod store;
pub mod verify;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// First line of `<repository>/FORMAT`.
pub const FORMAT_LINE: &str = "oxinimbus-backup 1";
/// `manifest.json`'s own version. Bump on any change a reader of the old
/// shape would misread; old snapshots must stay restorable.
pub const MANIFEST_FORMAT: u32 = 1;

pub const SNAPSHOTS_DIR: &str = "snapshots";
pub const BLOBS_DIR: &str = "blobs";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const BLOB_INDEX_FILE: &str = "blobs.jsonl";
pub const DB_DIR: &str = "db";
pub const LOCK_FILE: &str = "LOCK";

/// The default organization (tenant) of every single-organization server.
pub const DEFAULT_ORGANIZATION: Uuid = Uuid::from_u128(0x00000000_0000_4000_8000_000000000001);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BackupError(pub String);

impl BackupError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

pub type Result<T> = std::result::Result<T, BackupError>;

/// Attach "what was being done" to an error from sqlx, io or serde.
pub trait Context<T> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T, E: std::fmt::Display> Context<T> for std::result::Result<T, E> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|e| BackupError(format!("{}: {e}", what())))
    }
}

/// What a snapshot covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    /// Every organization and the server-wide settings.
    Server,
    /// The rows and blobs of one organization. Restorable only with
    /// `restore-organization`, never as a whole server.
    Organization { id: Uuid },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub snapshot_id: String,
    /// Version of the binary that took it (`CARGO_PKG_VERSION`).
    pub tool_version: String,
    pub scope: Scope,
    /// The database clock when the rows were read. Every table file is from
    /// this one instant.
    pub rows_as_of: String,
    /// The database clock when the last blob was copied.
    pub blobs_copied_by: String,
    pub postgres_version: String,
    /// Every schema migration the source had applied, in order. Restore
    /// applies exactly these before loading, then the rest.
    pub migrations: Vec<AppliedMigration>,
    pub organizations: Vec<OrganizationEntry>,
    pub tables: Vec<TableEntry>,
    pub sequences: Vec<SequenceEntry>,
    pub storage: StorageInfo,
    pub blobs: BlobTotals,
    /// Blobs the rows name that the storage could not produce. Empty unless
    /// the snapshot was taken with `--allow-missing`.
    #[serde(default)]
    pub missing_blobs: u64,
    /// Blobs whose stored bytes did not match their own name when read.
    #[serde(default)]
    pub damaged_at_source: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedMigration {
    pub version: i64,
    /// Hex of sqlx's checksum of the migration file.
    pub checksum: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizationEntry {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub state: String,
    pub hostnames: Vec<String>,
    pub blob_count: u64,
    pub blob_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableEntry {
    /// `schema.table`, as the catalog spells it.
    pub name: String,
    pub columns: Vec<String>,
    /// Whether the table has a `tenant_id` column.
    pub per_organization: bool,
    pub rows: u64,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SequenceEntry {
    /// `schema.sequence`.
    pub name: String,
    pub last_value: i64,
    pub is_called: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageInfo {
    /// `local`, `s3` or `azure`.
    pub backend: String,
    /// Name of the storage entry, `legacy` when none is declared.
    pub entry: String,
    /// Fingerprints of the keys the copied blobs are encrypted under, as
    /// `oxicloud storage fingerprint` prints them. Empty = nothing is
    /// encrypted at rest. The keys themselves are never in a backup.
    pub key_fingerprints: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BlobTotals {
    pub count: u64,
    pub stored_bytes: u64,
    pub index_sha256: String,
}

/// One line of `blobs.jsonl`. Sorted by `(t, h)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobIndexEntry {
    /// Organization.
    pub t: Uuid,
    /// Content hash: the blob's name.
    pub h: String,
    /// Stored size in bytes (with any header), 0 when missing.
    pub n: u64,
    /// BLAKE3 of the stored bytes. Empty when missing.
    pub b3: String,
    /// The storage could not produce this blob.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// The stored bytes did not match the name when read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub damaged: bool,
}

/// `^[0-9a-f]{64}$`. Checked before a hash is ever joined to a path: the
/// index is read from a repository that may have travelled.
pub fn is_blob_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A snapshot id is `YYYYMMDDTHHMMSSZ`, optionally `-N`.
pub fn is_snapshot_id(s: &str) -> bool {
    let (stamp, suffix) = match s.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let b = stamp.as_bytes();
    let stamp_ok = b.len() == 16
        && b[8] == b'T'
        && b[15] == b'Z'
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[9..15].iter().all(u8::is_ascii_digit);
    let suffix_ok = suffix.is_none_or(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()));
    stamp_ok && suffix_ok
}

/// A table file's name for `schema.table`.
pub fn table_file_name(table: &str) -> String {
    format!("{table}.copy")
}

/// A backup repository on a local path.
#[derive(Debug, Clone)]
pub struct Repository {
    pub root: PathBuf,
}

impl Repository {
    /// Open an existing repository. Refuses a directory that is not one.
    pub fn open(root: &Path) -> Result<Self> {
        let marker = root.join("FORMAT");
        let text = std::fs::read_to_string(&marker).context(|| {
            format!(
                "{} is not a backup repository (no FORMAT file)",
                root.display()
            )
        })?;
        if text.lines().next() != Some(FORMAT_LINE) {
            return Err(BackupError(format!(
                "{} has an unknown repository format `{}`; this binary reads `{FORMAT_LINE}`",
                root.display(),
                text.lines().next().unwrap_or("")
            )));
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    /// Open, or initialise an empty directory as a repository. A directory
    /// that already holds something else is refused rather than adopted.
    pub fn open_or_init(root: &Path) -> Result<Self> {
        if root.join("FORMAT").exists() {
            return Self::open(root);
        }
        std::fs::create_dir_all(root).context(|| format!("creating {}", root.display()))?;
        let occupied = std::fs::read_dir(root)
            .context(|| format!("reading {}", root.display()))?
            .next()
            .is_some();
        if occupied {
            return Err(BackupError(format!(
                "{} is not empty and is not a backup repository; give an empty directory",
                root.display()
            )));
        }
        std::fs::create_dir_all(root.join(SNAPSHOTS_DIR))
            .and_then(|_| std::fs::create_dir_all(root.join(BLOBS_DIR)))
            .and_then(|_| std::fs::write(root.join("FORMAT"), format!("{FORMAT_LINE}\n")))
            .context(|| format!("initialising {}", root.display()))?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn snapshot_dir(&self, id: &str) -> PathBuf {
        self.root.join(SNAPSHOTS_DIR).join(id)
    }

    /// Where a blob lives in the repository. `hash` must have passed
    /// [`is_blob_hash`].
    pub fn blob_path(&self, organization: Uuid, hash: &str) -> PathBuf {
        self.root
            .join(BLOBS_DIR)
            .join(organization.to_string())
            .join(&hash[..2])
            .join(format!("{hash}.blob"))
    }

    /// Ids of complete snapshots (those with a manifest), oldest first.
    pub fn snapshot_ids(&self) -> Result<Vec<String>> {
        Ok(self.scan_snapshots()?.0)
    }

    /// `(complete, incomplete)` snapshot directory names, each sorted.
    pub fn scan_snapshots(&self) -> Result<(Vec<String>, Vec<String>)> {
        let dir = self.root.join(SNAPSHOTS_DIR);
        let mut complete = Vec::new();
        let mut incomplete = Vec::new();
        for entry in std::fs::read_dir(&dir).context(|| format!("reading {}", dir.display()))? {
            let entry = entry.context(|| format!("reading {}", dir.display()))?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_snapshot_id(&name) {
                continue;
            }
            if entry.path().join(MANIFEST_FILE).is_file() {
                complete.push(name);
            } else {
                incomplete.push(name);
            }
        }
        complete.sort();
        incomplete.sort();
        Ok((complete, incomplete))
    }

    /// Resolve `latest` or an id to a complete snapshot's id.
    pub fn resolve_snapshot(&self, wanted: Option<&str>) -> Result<String> {
        let ids = self.snapshot_ids()?;
        match wanted {
            None | Some("latest") => ids.last().cloned().ok_or_else(|| {
                BackupError(format!(
                    "{} holds no complete snapshot",
                    self.root.display()
                ))
            }),
            Some(id) if ids.iter().any(|x| x == id) => Ok(id.to_string()),
            Some(id) => Err(BackupError(format!(
                "no complete snapshot `{id}` in {} (have: {})",
                self.root.display(),
                if ids.is_empty() {
                    "none".to_string()
                } else {
                    ids.join(", ")
                }
            ))),
        }
    }

    pub fn read_manifest(&self, id: &str) -> Result<Manifest> {
        let path = self.snapshot_dir(id).join(MANIFEST_FILE);
        let text =
            std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
        let manifest: Manifest =
            serde_json::from_str(&text).context(|| format!("parsing {}", path.display()))?;
        if manifest.format != MANIFEST_FORMAT {
            return Err(BackupError(format!(
                "snapshot {id} has manifest format {}; this binary reads {MANIFEST_FORMAT}",
                manifest.format
            )));
        }
        Ok(manifest)
    }

    /// Take the repository's lock. Held for the life of the guard.
    pub fn lock(&self) -> Result<RepositoryLock> {
        let path = self.root.join(LOCK_FILE);
        let body = format!("pid {} at {}\n", std::process::id(), chrono::Utc::now());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                use std::io::Write;
                let _ = f.write_all(body.as_bytes());
                Ok(RepositoryLock { path })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let holder = std::fs::read_to_string(&path).unwrap_or_default();
                Err(BackupError(format!(
                    "{} is in use by another backup command ({}). If that command is no longer \
                     running, delete {} and try again.",
                    self.root.display(),
                    holder.trim(),
                    path.display()
                )))
            }
            Err(e) => Err(BackupError(format!("locking {}: {e}", path.display()))),
        }
    }
}

/// Removes the lock file when dropped.
pub struct RepositoryLock {
    path: PathBuf,
}

impl Drop for RepositoryLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Counters a command reports at its end.
#[derive(Debug, Default, Clone, Serialize)]
pub struct Report {
    pub snapshot_id: String,
    pub tables: u64,
    pub rows: u64,
    pub blobs: u64,
    pub blobs_copied: u64,
    pub blobs_already_there: u64,
    pub blob_bytes_copied: u64,
    pub missing_blobs: u64,
    pub damaged_blobs: u64,
    pub notes: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_hash_pattern_is_strict() {
        assert!(is_blob_hash(&"a".repeat(64)));
        assert!(is_blob_hash(&"0123456789abcdef".repeat(4)));
        assert!(!is_blob_hash(&"A".repeat(64)), "upper case is not a name");
        assert!(!is_blob_hash(&"a".repeat(63)));
        assert!(!is_blob_hash(&format!("../{}", "a".repeat(61))));
        assert!(!is_blob_hash(""));
    }

    #[test]
    fn snapshot_id_pattern() {
        assert!(is_snapshot_id("20270101T000000Z"));
        assert!(is_snapshot_id("20270101T000000Z-2"));
        assert!(!is_snapshot_id("20270101T000000Z-"));
        assert!(!is_snapshot_id("../20270101T000000Z"));
        assert!(!is_snapshot_id("latest"));
    }

    #[test]
    fn a_directory_with_other_content_is_not_adopted() {
        // Pointing `--to` at the storage directory by mistake must not turn
        // it into a repository and start writing beside the live blobs.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("something"), b"x").unwrap();
        let err = Repository::open_or_init(dir.path()).unwrap_err();
        assert!(err.0.contains("not empty"), "{err}");
        assert!(!dir.path().join("FORMAT").exists());
    }

    #[test]
    fn init_then_open_and_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::open_or_init(dir.path()).unwrap();
        Repository::open(dir.path()).unwrap();
        let guard = repo.lock().unwrap();
        assert!(repo.lock().is_err(), "a second lock must be refused");
        drop(guard);
        repo.lock().unwrap();
    }

    #[test]
    fn a_directory_without_a_manifest_is_not_a_snapshot() {
        // The manifest is written last, so a run that died half-way leaves
        // a directory `latest` must never resolve to.
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::open_or_init(dir.path()).unwrap();
        std::fs::create_dir_all(repo.snapshot_dir("20270101T000000Z").join(DB_DIR)).unwrap();
        let (complete, incomplete) = repo.scan_snapshots().unwrap();
        assert!(complete.is_empty());
        assert_eq!(incomplete, vec!["20270101T000000Z".to_string()]);
        assert!(repo.resolve_snapshot(None).is_err());
    }
}
