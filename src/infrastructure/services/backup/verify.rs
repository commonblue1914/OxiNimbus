//! Checking a snapshot against its own manifest, without a server, a
//! database or a key.

use std::collections::HashSet;

use uuid::Uuid;

use super::store::{self, IndexReader, Integrity};
use super::{
    BLOB_INDEX_FILE, BlobIndexEntry, DB_DIR, Manifest, Repository, Result, table_file_name,
};

#[derive(Debug, Default)]
pub struct VerifyReport {
    pub tables_checked: u64,
    pub blobs_checked: u64,
    /// Blobs the snapshot itself records as not copied (`--allow-missing`).
    pub recorded_gaps: u64,
    /// Everything that is wrong. Empty = the snapshot is whole.
    pub problems: Vec<String>,
}

/// Checksums of blobs as recorded by every OTHER snapshot of a repository.
///
/// A blob's stored bytes can legitimately change while its name stays: the
/// server re-encrypted it under a new key, and a later snapshot copied the
/// new bytes over the old. The older snapshot's recorded checksum then no
/// longer matches the file. That is not damage if a newer snapshot vouches
/// for the bytes that are there, so a mismatch is looked up here before it
/// is called a problem. Loaded only on the first mismatch.
pub struct Vouchers<'a> {
    repo: &'a Repository,
    except: String,
    loaded: Option<HashSet<(Uuid, String, String)>>,
}

impl<'a> Vouchers<'a> {
    pub fn new(repo: &'a Repository, except: &str) -> Self {
        Self {
            repo,
            except: except.to_string(),
            loaded: None,
        }
    }

    pub fn vouches(&mut self, org: Uuid, hash: &str, b3: &str) -> bool {
        if self.loaded.is_none() {
            let mut set = HashSet::new();
            for id in self.repo.snapshot_ids().unwrap_or_default() {
                if id == self.except {
                    continue;
                }
                let path = self.repo.snapshot_dir(&id).join(BLOB_INDEX_FILE);
                if let Ok(reader) = IndexReader::open(&path) {
                    for e in reader.flatten() {
                        set.insert((e.t, e.h, e.b3));
                    }
                }
            }
            self.loaded = Some(set);
        }
        self.loaded
            .as_ref()
            .is_some_and(|s| s.contains(&(org, hash.to_string(), b3.to_string())))
    }
}

/// Is the repository's copy of `entry` the bytes a snapshot may restore?
/// `Ok(())` or the reason it is not.
pub fn check_blob(
    repo: &Repository,
    entry: &BlobIndexEntry,
    deep: bool,
    vouchers: &mut Vouchers<'_>,
) -> std::result::Result<(), String> {
    let path = repo.blob_path(entry.t, &entry.h);
    let size = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(e) => return Err(format!("blob {} of {}: {e}", entry.h, entry.t)),
    };
    if !deep {
        return if size == entry.n {
            Ok(())
        } else {
            Err(format!(
                "blob {} of {}: {size} bytes in the repository, {} recorded",
                entry.h, entry.t, entry.n
            ))
        };
    }
    let (_, b3, integrity) = store::hash_file(&path, &entry.h)
        .map_err(|e| format!("blob {} of {}: {e}", entry.h, entry.t))?;
    if b3 == entry.b3 || integrity == Integrity::Proven || vouchers.vouches(entry.t, &entry.h, &b3)
    {
        Ok(())
    } else {
        Err(format!(
            "blob {} of {}: the bytes in the repository are not the ones this snapshot recorded",
            entry.h, entry.t
        ))
    }
}

/// Check the table files and the blob index of `manifest` against their
/// recorded checksums. Cheap: reads the metadata half only.
pub fn check_tables_and_index(repo: &Repository, manifest: &Manifest) -> Vec<String> {
    let dir = repo.snapshot_dir(&manifest.snapshot_id);
    let mut problems = Vec::new();
    for table in &manifest.tables {
        let path = dir.join(DB_DIR).join(table_file_name(&table.name));
        match store::sha256_file(&path) {
            Ok(sum) if sum == table.sha256 => {}
            Ok(_) => problems.push(format!(
                "table file {} does not match its recorded checksum",
                table.name
            )),
            Err(e) => problems.push(format!("table file {}: {e}", table.name)),
        }
    }
    match store::sha256_file(&dir.join(BLOB_INDEX_FILE)) {
        Ok(sum) if sum == manifest.blobs.index_sha256 => {}
        Ok(_) => problems.push("the blob index does not match its recorded checksum".into()),
        Err(e) => problems.push(format!("the blob index: {e}")),
    }
    problems
}

/// Verify one snapshot. `deep` re-reads and re-hashes every blob; without
/// it only presence and size are checked.
pub fn verify(repo: &Repository, snapshot_id: &str, deep: bool) -> Result<VerifyReport> {
    let manifest = repo.read_manifest(snapshot_id)?;
    let mut report = VerifyReport {
        tables_checked: manifest.tables.len() as u64,
        problems: check_tables_and_index(repo, &manifest),
        ..VerifyReport::default()
    };
    let index = repo.snapshot_dir(snapshot_id).join(BLOB_INDEX_FILE);
    let Ok(reader) = IndexReader::open(&index) else {
        return Ok(report);
    };
    let mut vouchers = Vouchers::new(repo, snapshot_id);
    let mut seen = 0u64;
    for entry in reader {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                report.problems.push(e.0);
                break;
            }
        };
        seen += 1;
        if entry.missing {
            report.recorded_gaps += 1;
            continue;
        }
        report.blobs_checked += 1;
        if let Err(problem) = check_blob(repo, &entry, deep, &mut vouchers) {
            report.problems.push(problem);
        }
    }
    if seen != manifest.blobs.count {
        report.problems.push(format!(
            "the blob index lists {seen} blobs, the manifest says {}",
            manifest.blobs.count
        ));
    }
    if report.recorded_gaps != manifest.missing_blobs {
        report.problems.push(format!(
            "the blob index records {} gaps, the manifest says {}",
            report.recorded_gaps, manifest.missing_blobs
        ));
    }
    Ok(report)
}
