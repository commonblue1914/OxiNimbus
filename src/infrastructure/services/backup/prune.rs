//! Dropping old snapshots, and the blobs only they used.
//!
//! Snapshots share one blob store, so a blob may be deleted only when NO
//! remaining snapshot names it. The set of names still in use is built from
//! the indexes of every snapshot that stays, and an index that cannot be
//! read stops the run: guessing "unused" is how a backup loses data.

use std::collections::HashSet;

use uuid::Uuid;

use super::store::IndexReader;
use super::{BLOB_INDEX_FILE, BLOBS_DIR, BackupError, Context, Repository, Result};

#[derive(Debug, Default)]
pub struct PruneReport {
    pub snapshots_removed: Vec<String>,
    pub unfinished_removed: Vec<String>,
    pub blobs_removed: u64,
    pub bytes_freed: u64,
}

/// Keep the newest `keep` complete snapshots, remove the rest and every
/// blob no kept snapshot names. `keep` must be at least 1.
pub fn prune(repo: &Repository, keep: usize) -> Result<PruneReport> {
    if keep == 0 {
        return Err(BackupError::new(
            "refusing to remove every snapshot; keep at least 1",
        ));
    }
    let _lock = repo.lock()?;
    let (complete, unfinished) = repo.scan_snapshots()?;
    let cut = complete.len().saturating_sub(keep);
    let (drop, stay) = complete.split_at(cut);

    let mut in_use: HashSet<(Uuid, String)> = HashSet::new();
    for id in stay {
        let path = repo.snapshot_dir(id).join(BLOB_INDEX_FILE);
        for entry in IndexReader::open(&path)? {
            let entry = entry?;
            in_use.insert((entry.t, entry.h));
        }
    }

    let mut report = PruneReport::default();
    for id in drop.iter().chain(&unfinished) {
        let dir = repo.snapshot_dir(id);
        std::fs::remove_dir_all(&dir).context(|| format!("removing {}", dir.display()))?;
    }
    report.snapshots_removed = drop.to_vec();
    report.unfinished_removed = unfinished;

    let blobs = repo.root.join(BLOBS_DIR);
    for org_dir in read_dir(&blobs)? {
        let Some(org) = org_dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.parse::<Uuid>().ok())
        else {
            continue;
        };
        for shard in read_dir(&org_dir)? {
            for file in read_dir(&shard)? {
                let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let keep_it = match name.strip_suffix(".blob") {
                    Some(hash) => in_use.contains(&(org, hash.to_string())),
                    // A leftover `.tmp.<pid>` of a run that died.
                    None => !name.contains(".tmp."),
                };
                if keep_it {
                    continue;
                }
                let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                std::fs::remove_file(&file).context(|| format!("removing {}", file.display()))?;
                report.blobs_removed += 1;
                report.bytes_freed += size;
            }
        }
    }
    Ok(report)
}

fn read_dir(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).context(|| format!("reading {}", dir.display()))? {
        out.push(
            entry
                .context(|| format!("reading {}", dir.display()))?
                .path(),
        );
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::store::IndexWriter;
    use super::super::{BlobIndexEntry, DEFAULT_ORGANIZATION, MANIFEST_FILE};
    use super::*;

    fn snapshot(repo: &Repository, id: &str, hashes: &[&str], complete: bool) {
        let dir = repo.snapshot_dir(id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut index = IndexWriter::create(&dir.join(BLOB_INDEX_FILE)).unwrap();
        for h in hashes {
            index
                .push(&BlobIndexEntry {
                    t: DEFAULT_ORGANIZATION,
                    h: h.to_string(),
                    n: 1,
                    b3: String::new(),
                    missing: false,
                    damaged: false,
                })
                .unwrap();
            let path = repo.blob_path(DEFAULT_ORGANIZATION, h);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        index.finish().unwrap();
        if complete {
            std::fs::write(dir.join(MANIFEST_FILE), b"{}").unwrap();
        }
    }

    /// Snapshots share one blob store. Pruning must remove a blob only when
    /// no snapshot that stays names it: a prune that judged by the removed
    /// snapshot alone would delete `shared` here and leave the newest
    /// snapshot unable to restore.
    #[test]
    fn a_blob_a_kept_snapshot_names_survives() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::open_or_init(dir.path()).unwrap();
        let (old_only, shared, new_only) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let half_done = "d".repeat(64);
        snapshot(&repo, "20270101T000000Z", &[&old_only, &shared], true);
        snapshot(&repo, "20270102T000000Z", &[&shared, &new_only], true);
        // A run that died before its manifest: its directory goes, and so
        // does the blob only it had copied.
        snapshot(&repo, "20270103T000000Z", &[&half_done], false);

        let report = prune(&repo, 1).unwrap();

        assert_eq!(report.snapshots_removed, vec!["20270101T000000Z"]);
        assert_eq!(report.unfinished_removed, vec!["20270103T000000Z"]);
        assert_eq!(report.blobs_removed, 2);
        assert!(!repo.blob_path(DEFAULT_ORGANIZATION, &old_only).exists());
        assert!(!repo.blob_path(DEFAULT_ORGANIZATION, &half_done).exists());
        assert!(repo.blob_path(DEFAULT_ORGANIZATION, &shared).exists());
        assert!(repo.blob_path(DEFAULT_ORGANIZATION, &new_only).exists());
        assert!(repo.snapshot_dir("20270102T000000Z").exists());
    }

    #[test]
    fn keeping_nothing_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::open_or_init(dir.path()).unwrap();
        snapshot(&repo, "20270101T000000Z", &[], true);
        assert!(prune(&repo, 0).is_err());
        assert!(repo.snapshot_dir("20270101T000000Z").exists());
    }
}
