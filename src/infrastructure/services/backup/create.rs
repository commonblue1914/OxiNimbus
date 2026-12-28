//! Taking a snapshot.
//!
//! Order matters and is the whole consistency argument:
//!
//! 1. Every table is read inside ONE read-only `REPEATABLE READ`
//!    transaction, so all table files are the database at a single instant,
//!    with the server running and nothing locked.
//! 2. The list of blobs to copy is read in that same transaction. It is
//!    what those rows name, not what the storage happens to hold.
//! 3. Only then are blobs copied. An upload that lands meanwhile is simply
//!    not in this snapshot. A blob deleted meanwhile stays readable for as
//!    long as the server's deferred deletion keeps it (its bytes are removed
//!    by a later job, not at delete time); if one is gone all the same, it
//!    is counted and the snapshot FAILS rather than being written short.
//! 4. The manifest is written last.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use futures::StreamExt;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, Row};
use uuid::Uuid;

use super::catalog::{self, Table};
use super::store::{self, IndexReader, IndexWriter, Integrity, LiveStorage};
use super::{
    AppliedMigration, BLOB_INDEX_FILE, BackupError, BlobIndexEntry, BlobTotals, Context, DB_DIR,
    MANIFEST_FILE, MANIFEST_FORMAT, Manifest, OrganizationEntry, Report, Repository, Result, Scope,
    SequenceEntry, TableEntry, is_blob_hash, table_file_name,
};

#[derive(Debug, Clone)]
pub struct CreateOptions {
    pub scope: Scope,
    /// Write the snapshot even when the storage cannot produce a blob the
    /// rows name. The gaps are recorded; the default is to fail.
    pub allow_missing: bool,
}

/// How `create` talks while it works. One line per call.
pub type Progress<'a> = &'a (dyn Fn(&str) + Send + Sync);

pub async fn create(
    repo: &Repository,
    database_url: &str,
    storage: &mut LiveStorage,
    options: &CreateOptions,
    progress: Progress<'_>,
) -> Result<(Manifest, Report)> {
    let _lock = repo.lock()?;
    let mut conn = PgConnection::connect(database_url)
        .await
        .context(|| "connecting to the database".to_string())?;
    catalog::enter_platform_scope(&mut conn).await?;

    let previous = repo.snapshot_ids()?.last().cloned();

    sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut conn)
        .await
        .context(|| "starting the read transaction".to_string())?;

    let row = sqlx::query(
        "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYYMMDD\"T\"HH24MISS\"Z\"') AS id, \
                to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS iso, \
                current_setting('server_version') AS version",
    )
    .fetch_one(&mut conn)
    .await
    .context(|| "reading the database clock".to_string())?;
    let stamp: String = row.get("id");
    let rows_as_of: String = row.get("iso");
    let postgres_version: String = row.get("version");

    let migrations = applied_migrations(&mut conn).await?;
    let organizations = organizations(&mut conn, &options.scope).await?;
    if let Scope::Organization { id } = options.scope
        && organizations.is_empty()
    {
        return Err(BackupError(format!("no organization with id {id}")));
    }

    let (snapshot_id, dir) = new_snapshot_dir(repo, &stamp)?;
    let outcome = write_snapshot(
        repo,
        &mut conn,
        storage,
        options,
        progress,
        SnapshotStart {
            snapshot_id: snapshot_id.clone(),
            dir: dir.clone(),
            previous,
            rows_as_of,
            postgres_version,
            migrations,
            organizations,
        },
    )
    .await;
    if outcome.is_err() {
        // Blobs already copied stay in the store (the next run reuses
        // them); the half-written snapshot itself is removed so nothing can
        // mistake it for one.
        let _ = std::fs::remove_dir_all(&dir);
    }
    outcome
}

struct SnapshotStart {
    snapshot_id: String,
    dir: PathBuf,
    previous: Option<String>,
    rows_as_of: String,
    postgres_version: String,
    migrations: Vec<AppliedMigration>,
    organizations: Vec<OrganizationEntry>,
}

async fn write_snapshot(
    repo: &Repository,
    conn: &mut PgConnection,
    storage: &mut LiveStorage,
    options: &CreateOptions,
    progress: Progress<'_>,
    start: SnapshotStart,
) -> Result<(Manifest, Report)> {
    let SnapshotStart {
        snapshot_id,
        dir,
        previous,
        rows_as_of,
        postgres_version,
        migrations,
        mut organizations,
    } = start;
    let organization = match options.scope {
        Scope::Server => None,
        Scope::Organization { id } => Some(id),
    };
    let db_dir = dir.join(DB_DIR);
    std::fs::create_dir_all(&db_dir).context(|| format!("creating {}", db_dir.display()))?;

    // ── 1. tables ──────────────────────────────────────────────────────
    let mut tables = Vec::new();
    let mut report = Report {
        snapshot_id: snapshot_id.clone(),
        ..Report::default()
    };
    for table in catalog::tables(conn).await? {
        let filter = match organization {
            None => None,
            Some(id) => match table.organization_filter(id) {
                Some(f) => Some(f),
                // A server-wide table is not this organization's to carry.
                None => continue,
            },
        };
        let entry = dump_table(conn, &table, filter.as_deref(), &db_dir).await?;
        report.tables += 1;
        report.rows += entry.rows;
        tables.push(entry);
    }
    progress(&format!(
        "{} tables, {} rows read as of {rows_as_of}",
        report.tables, report.rows
    ));

    // ── 2. sequences and the blob work list, same transaction ──────────
    let mut sequences = Vec::new();
    if organization.is_none() {
        for seq in catalog::owned_sequences(conn).await? {
            let row = sqlx::query(&format!("SELECT last_value, is_called FROM {}", seq.quoted))
                .fetch_one(&mut *conn)
                .await
                .context(|| format!("reading sequence {}", seq.name))?;
            sequences.push(SequenceEntry {
                name: seq.name,
                last_value: row.get("last_value"),
                is_called: row.get("is_called"),
            });
        }
    }

    let todo = dir.join("blobs.todo");
    {
        let filter = organization
            .map(|id| format!(" WHERE tenant_id = '{id}'::uuid"))
            .unwrap_or_default();
        let sql = format!(
            "COPY (SELECT tenant_id, hash FROM storage.blobs{filter} \
             ORDER BY tenant_id, hash COLLATE \"C\") TO STDOUT"
        );
        let mut out = std::io::BufWriter::new(
            std::fs::File::create(&todo).context(|| format!("creating {}", todo.display()))?,
        );
        let mut stream = conn
            .copy_out_raw(sql.as_str())
            .await
            .context(|| "listing blobs".to_string())?;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context(|| "listing blobs".to_string())?;
            out.write_all(&chunk)
                .context(|| format!("writing {}", todo.display()))?;
        }
        out.flush()
            .context(|| format!("writing {}", todo.display()))?;
    }

    sqlx::query("COMMIT")
        .execute(&mut *conn)
        .await
        .context(|| "ending the read transaction".to_string())?;

    // ── 3. blobs ───────────────────────────────────────────────────────
    let index_path = dir.join(BLOB_INDEX_FILE);
    let mut index = IndexWriter::create(&index_path)?;
    let mut prior = match &previous {
        Some(id) => Some(Prior::open(&repo.snapshot_dir(id).join(BLOB_INDEX_FILE))?),
        None => None,
    };
    let mut per_org: BTreeMap<Uuid, (u64, u64)> = BTreeMap::new();
    let mut touched_dirs: std::collections::BTreeSet<PathBuf> = Default::default();
    let todo_reader = std::io::BufReader::new(
        std::fs::File::open(&todo).context(|| format!("opening {}", todo.display()))?,
    );
    for line in todo_reader.lines() {
        let line = line.context(|| format!("reading {}", todo.display()))?;
        let (org, hash) = line
            .split_once('\t')
            .ok_or_else(|| BackupError(format!("unexpected blob list line `{line}`")))?;
        let org: Uuid = org
            .parse()
            .context(|| format!("organization id `{org}` in the blob list"))?;
        if !is_blob_hash(hash) {
            return Err(BackupError(format!(
                "storage.blobs holds a hash that is not one: `{hash}`"
            )));
        }
        let known = match prior.as_mut() {
            Some(p) => p.find(org, hash)?,
            None => None,
        };
        let entry = copy_blob(
            repo,
            storage,
            org,
            hash,
            known,
            &mut report,
            &mut touched_dirs,
        )
        .await?;
        if entry.missing {
            progress(&format!(
                "MISSING: blob {hash} of organization {org} is named by the database but the \
                 storage does not have it"
            ));
        }
        if entry.damaged {
            progress(&format!(
                "DAMAGED: blob {hash} of organization {org} does not match its own name in the \
                 server's storage"
            ));
        }
        let totals = per_org.entry(org).or_default();
        totals.0 += 1;
        totals.1 += entry.n;
        index.push(&entry)?;
        report.blobs += 1;
        if report.blobs.is_multiple_of(5000) {
            progress(&format!(
                "{} blobs checked, {} copied",
                report.blobs, report.blobs_copied
            ));
        }
    }
    for d in &touched_dirs {
        store::sync_dir(d)?;
    }
    let blob_count = index.count;
    let stored_bytes = index.stored_bytes;
    let index_sha256 = index.finish()?;
    let _ = std::fs::remove_file(&todo);

    if report.missing_blobs > 0 && !options.allow_missing {
        return Err(BackupError(format!(
            "{} blob(s) named by the database are not in the server's storage, so this would \
             not be a complete backup and no snapshot was written. Run the admin job \
             `backend_consistency` to see them. To write a snapshot that records the gaps \
             instead, repeat with --allow-missing.",
            report.missing_blobs
        )));
    }

    for o in &mut organizations {
        if let Some((count, bytes)) = per_org.get(&o.id) {
            o.blob_count = *count;
            o.blob_bytes = *bytes;
        }
    }

    // ── 4. manifest, last ──────────────────────────────────────────────
    let blobs_copied_by: String = sqlx::query_scalar(
        "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .fetch_one(&mut *conn)
    .await
    .context(|| "reading the database clock".to_string())?;

    let manifest = Manifest {
        format: MANIFEST_FORMAT,
        snapshot_id: snapshot_id.clone(),
        tool_version: env!("CARGO_PKG_VERSION").to_string(),
        scope: options.scope.clone(),
        rows_as_of,
        blobs_copied_by,
        postgres_version,
        migrations,
        organizations,
        tables,
        sequences,
        storage: storage.info.clone(),
        blobs: BlobTotals {
            count: blob_count,
            stored_bytes,
            index_sha256,
        },
        missing_blobs: report.missing_blobs,
        damaged_at_source: report.damaged_blobs,
    };
    write_manifest(&dir, &manifest)?;
    store::sync_dir(&db_dir)?;
    store::sync_dir(&dir)?;
    store::sync_dir(&repo.root.join(super::SNAPSHOTS_DIR))?;
    Ok((manifest, report))
}

/// Copy one blob into the repository unless it is already there.
async fn copy_blob(
    repo: &Repository,
    storage: &mut LiveStorage,
    org: Uuid,
    hash: &str,
    known: Option<BlobIndexEntry>,
    report: &mut Report,
    touched_dirs: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<BlobIndexEntry> {
    let backend = storage.backend(org).await?;
    let dest = repo.blob_path(org, hash);
    let existing = std::fs::metadata(&dest).ok().map(|m| m.len());

    if let Some(have) = existing {
        // Already in the store. It is the same blob if the server's copy
        // has the same stored size and, where blobs can be re-encrypted in
        // place, the same header (a key change keeps the size).
        let same = match backend.blob_size(hash).await {
            Ok(size) if size == have => {
                !storage.may_be_encrypted
                    || store::backend_head(backend.as_ref(), hash).await?
                        == store::file_head(&dest)
                            .context(|| format!("reading {}", dest.display()))?
            }
            _ => false,
        };
        if same {
            report.blobs_already_there += 1;
            let b3 = match known {
                Some(k) if k.n == have && !k.missing && !k.b3.is_empty() => k.b3,
                _ => {
                    store::hash_file(&dest, hash)
                        .context(|| format!("reading {}", dest.display()))?
                        .1
                }
            };
            return Ok(BlobIndexEntry {
                t: org,
                h: hash.to_string(),
                n: have,
                b3,
                missing: false,
                damaged: false,
            });
        }
    }

    let parent = dest.parent().expect("a blob path has a parent");
    std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
    let tmp = dest.with_extension(format!("tmp.{}", std::process::id()));
    let fetched = match store::fetch_to_file(backend.as_ref(), hash, &tmp).await {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    let Some(fetched) = fetched else {
        let _ = std::fs::remove_file(&tmp);
        report.missing_blobs += 1;
        return Ok(BlobIndexEntry {
            t: org,
            h: hash.to_string(),
            n: 0,
            b3: String::new(),
            missing: true,
            damaged: false,
        });
    };

    if fetched.integrity == Integrity::Damaged {
        report.damaged_blobs += 1;
        // The server's copy is damaged. If the repository already holds a
        // copy that proves itself, that one is worth more: keep it.
        if existing.is_some()
            && let Ok((n, b3, Integrity::Proven)) = store::hash_file(&dest, hash)
        {
            let _ = std::fs::remove_file(&tmp);
            report
                .notes
                .insert(format!("kept:{org}:{hash}"), "repository copy kept".into());
            return Ok(BlobIndexEntry {
                t: org,
                h: hash.to_string(),
                n,
                b3,
                missing: false,
                damaged: false,
            });
        }
    }

    std::fs::rename(&tmp, &dest).context(|| format!("placing {}", dest.display()))?;
    touched_dirs.insert(parent.to_path_buf());
    report.blobs_copied += 1;
    report.blob_bytes_copied += fetched.bytes;
    Ok(BlobIndexEntry {
        t: org,
        h: hash.to_string(),
        n: fetched.bytes,
        b3: fetched.b3,
        missing: false,
        damaged: fetched.integrity == Integrity::Damaged,
    })
}

/// The previous snapshot's index, walked in step with the new blob list
/// (both are sorted the same way) so a blob already in the store need not
/// be read again to know its checksum.
struct Prior {
    reader: std::iter::Peekable<IndexReader>,
}

impl Prior {
    fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            reader: IndexReader::open(path)?.peekable(),
        })
    }

    fn find(&mut self, org: Uuid, hash: &str) -> Result<Option<BlobIndexEntry>> {
        let want = (org.to_string(), hash);
        loop {
            match self.reader.peek() {
                None => return Ok(None),
                Some(Err(_)) => {
                    // A damaged old index only costs a re-read of the blob.
                    self.reader.next();
                    return Ok(None);
                }
                Some(Ok(e)) => {
                    let have = (e.t.to_string(), e.h.as_str());
                    if have < (want.0.clone(), want.1) {
                        self.reader.next();
                    } else if have == (want.0.clone(), want.1) {
                        return Ok(self.reader.next().and_then(|r| r.ok()));
                    } else {
                        return Ok(None);
                    }
                }
            }
        }
    }
}

/// Stream one table to its file with `COPY`, in primary-key order so the
/// same rows always produce the same bytes.
async fn dump_table(
    conn: &mut PgConnection,
    table: &Table,
    filter: Option<&str>,
    db_dir: &Path,
) -> Result<TableEntry> {
    let order = if table.primary_key.is_empty() {
        String::new()
    } else {
        format!(
            " ORDER BY {}",
            table
                .primary_key
                .iter()
                .map(|c| catalog::quote_ident(c))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let sql = format!(
        "COPY (SELECT {cols} FROM {table}{filter}{order}) TO STDOUT",
        cols = table.quoted_columns(),
        table = table.quoted(),
        filter = filter.map(|f| format!(" WHERE {f}")).unwrap_or_default(),
    );
    let path = db_dir.join(table_file_name(&table.full_name()));
    let file = std::fs::File::create(&path).context(|| format!("creating {}", path.display()))?;
    let mut out = std::io::BufWriter::new(file);
    let mut hasher = Sha256::new();
    let (mut rows, mut bytes) = (0u64, 0u64);
    {
        let mut stream = conn
            .copy_out_raw(sql.as_str())
            .await
            .context(|| format!("reading table {}", table.full_name()))?;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context(|| format!("reading table {}", table.full_name()))?;
            // COPY's text format puts one row on one line: a newline inside
            // a value is written as the two characters `\n`.
            rows += chunk.iter().filter(|b| **b == b'\n').count() as u64;
            bytes += chunk.len() as u64;
            hasher.update(&chunk);
            out.write_all(&chunk)
                .context(|| format!("writing {}", path.display()))?;
        }
    }
    out.flush()
        .and_then(|_| out.get_ref().sync_all())
        .context(|| format!("syncing {}", path.display()))?;
    Ok(TableEntry {
        name: table.full_name(),
        columns: table.columns.clone(),
        per_organization: table.per_organization,
        rows,
        bytes,
        sha256: hex::encode(hasher.finalize()),
    })
}

async fn applied_migrations(conn: &mut PgConnection) -> Result<Vec<AppliedMigration>> {
    let rows =
        sqlx::query("SELECT version, checksum, success FROM _sqlx_migrations ORDER BY version")
            .fetch_all(&mut *conn)
            .await
            .context(|| {
                "reading the list of applied migrations (is this an OxiNimbus database?)"
                    .to_string()
            })?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let version: i64 = r.get("version");
        if !r.get::<bool, _>("success") {
            return Err(BackupError(format!(
                "migration {version} is recorded as failed; start the server once and let it \
                 finish before taking a backup"
            )));
        }
        out.push(AppliedMigration {
            version,
            checksum: hex::encode(r.get::<Vec<u8>, _>("checksum")),
        });
    }
    if out.is_empty() {
        return Err(BackupError::new(
            "the database has no applied migrations; there is nothing to back up",
        ));
    }
    Ok(out)
}

async fn organizations(conn: &mut PgConnection, scope: &Scope) -> Result<Vec<OrganizationEntry>> {
    let only = match scope {
        Scope::Server => None,
        Scope::Organization { id } => Some(*id),
    };
    let rows = sqlx::query(
        "SELECT t.id, t.slug, t.display_name, t.state, \
                ARRAY(SELECT h.hostname::text FROM auth.tenant_hostnames h \
                       WHERE h.tenant_id = t.id ORDER BY 1) AS hostnames \
           FROM auth.tenants t WHERE $1::uuid IS NULL OR t.id = $1 ORDER BY t.created_at, t.id",
    )
    .bind(only)
    .fetch_all(&mut *conn)
    .await
    .context(|| "listing organizations".to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| OrganizationEntry {
            id: r.get("id"),
            slug: r.get("slug"),
            display_name: r.get("display_name"),
            state: r.get("state"),
            hostnames: r.get("hostnames"),
            blob_count: 0,
            blob_bytes: 0,
        })
        .collect())
}

fn new_snapshot_dir(repo: &Repository, stamp: &str) -> Result<(String, PathBuf)> {
    let parent = repo.root.join(super::SNAPSHOTS_DIR);
    std::fs::create_dir_all(&parent).context(|| format!("creating {}", parent.display()))?;
    for n in 1..1000 {
        let id = if n == 1 {
            stamp.to_string()
        } else {
            format!("{stamp}-{n}")
        };
        let dir = parent.join(&id);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok((id, dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(BackupError(format!("creating {}: {e}", dir.display()))),
        }
    }
    Err(BackupError(format!(
        "could not create a snapshot directory for {stamp}"
    )))
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<()> {
    let tmp = dir.join(format!("{MANIFEST_FILE}.tmp"));
    let path = dir.join(MANIFEST_FILE);
    let body =
        serde_json::to_vec_pretty(manifest).context(|| "encoding the manifest".to_string())?;
    let mut f = std::fs::File::create(&tmp).context(|| format!("creating {}", tmp.display()))?;
    f.write_all(&body)
        .and_then(|_| f.sync_all())
        .context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).context(|| format!("placing {}", path.display()))
}
