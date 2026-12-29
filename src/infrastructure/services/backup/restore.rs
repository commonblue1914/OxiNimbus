//! Bringing a snapshot back: a whole server, or one organization.
//!
//! ## Whole server
//!
//! Into an EMPTY database and the configured storage, in this order:
//! blobs first (so the database never names a blob that is not there yet),
//! then the rows. Nothing existing is overwritten: a database that already
//! holds tables is refused.
//!
//! ## One organization
//!
//! The snapshot is first loaded, whole, into a scratch database and proven
//! sound there. Only then are that organization's rows replaced in the live
//! database, in one transaction, and no other organization's row is read or
//! written by it. A failure at any point before the commit leaves the live
//! database exactly as it was.
//!
//! ## How rows are loaded
//!
//! The schema is not in a snapshot: it is rebuilt by running the migrations
//! the snapshot was taken at, and the rows are then loaded with `COPY`.
//! After the load the remaining migrations run, so a snapshot from an older
//! version is upgraded by the same code that upgrades a live server.
//!
//! Rows are loaded with triggers and the database's own foreign-key checks
//! off (`session_replication_role = replica`): a parent table may come
//! after its child, and a trigger that counts references must not count
//! them a second time. In place of those checks, every foreign key is
//! checked by query before the transaction commits
//! (`catalog::broken_references`), and any finding rolls it back.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use futures::StreamExt;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgConnection, Row};
use uuid::Uuid;

use super::catalog::{self, Table, quote_ident};
use super::store::{self, IndexReader, Integrity, LiveStorage};
use super::verify::{self, Vouchers};
use super::{
    AppliedMigration, BLOB_INDEX_FILE, BackupError, Context, DB_DIR, Manifest, Repository, Result,
    Scope, table_file_name,
};
use crate::infrastructure::db::migrator;

pub type Progress<'a> = &'a (dyn Fn(&str) + Send + Sync);

#[derive(Debug, Default, Clone)]
pub struct RestoreReport {
    pub tables: u64,
    pub rows: u64,
    pub blobs_written: u64,
    pub blobs_already_there: u64,
    /// A different blob of the same name was already in the storage and was
    /// left alone (it may be the same content under another key).
    pub blobs_left_as_found: u64,
    pub blobs_replaced: u64,
    pub recorded_gaps: u64,
    pub migrations_applied_after_load: u64,
    pub sessions_ended: u64,
}

// ───────────────────────── migrations ─────────────────────────────────

/// The migrations of `manifest` as this binary carries them. Refuses a
/// snapshot from a NEWER schema (it holds columns this code does not know)
/// and one whose migration file differs from ours.
fn migrations_of_snapshot(manifest: &Manifest) -> Result<sqlx::migrate::Migrator> {
    let ours: BTreeMap<i64, &sqlx::migrate::Migration> =
        migrator().iter().map(|m| (m.version, m)).collect();
    let mut subset = Vec::with_capacity(manifest.migrations.len());
    for m in &manifest.migrations {
        let Some(mine) = ours.get(&m.version) else {
            return Err(BackupError(format!(
                "the snapshot was taken at schema migration {}, which this version of the \
                 server does not have. A snapshot can be restored by the version that took it \
                 ({}) or a newer one, never an older one.",
                m.version, manifest.tool_version
            )));
        };
        if hex::encode(&mine.checksum) != m.checksum {
            return Err(BackupError(format!(
                "schema migration {} in the snapshot is not the one this server carries \
                 (different checksum); refusing to load rows into a schema that may differ",
                m.version
            )));
        }
        subset.push((*mine).clone());
    }
    let base = migrator();
    Ok(sqlx::migrate::Migrator {
        migrations: Cow::Owned(subset),
        ignore_missing: base.ignore_missing,
        locking: base.locking,
        no_tx: base.no_tx,
    })
}

async fn applied_versions(conn: &mut PgConnection) -> Result<Vec<AppliedMigration>> {
    let rows = sqlx::query(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(&mut *conn)
    .await
    .context(|| "reading the applied migrations".to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| AppliedMigration {
            version: r.get("version"),
            checksum: hex::encode(r.get::<Vec<u8>, _>("checksum")),
        })
        .collect())
}

// ───────────────────────── rows ───────────────────────────────────────

/// Switch triggers and built-in foreign-key checks off for the current
/// transaction, or explain what the role lacks.
async fn loading_mode(conn: &mut PgConnection) -> Result<()> {
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *conn)
        .await
        .map(|_| ())
        .map_err(|e| {
            BackupError(format!(
                "this database role may not load rows with triggers off ({e}). Connect as a \
                 superuser, or on PostgreSQL 15 and newer let the owning role do it:\n    \
                 GRANT SET ON PARAMETER session_replication_role TO <role>;"
            ))
        })
}

/// Match the snapshot's tables to the target's catalog. Table names from a
/// manifest never reach SQL: only catalog entries do.
fn match_tables<'a>(manifest: &Manifest, catalog: &'a [Table]) -> Result<Vec<(&'a Table, u64)>> {
    let by_name: BTreeMap<String, &Table> = catalog.iter().map(|t| (t.full_name(), t)).collect();
    let mut matched = Vec::with_capacity(manifest.tables.len());
    for entry in &manifest.tables {
        let Some(table) = by_name.get(&entry.name) else {
            return Err(BackupError(format!(
                "the snapshot holds table {} which the schema it names does not have",
                entry.name
            )));
        };
        if table.columns != entry.columns {
            return Err(BackupError(format!(
                "table {} has columns {:?} in the schema but {:?} in the snapshot",
                entry.name, table.columns, entry.columns
            )));
        }
        matched.push((*table, entry.rows));
    }
    if manifest.scope == Scope::Server {
        let in_snapshot: std::collections::BTreeSet<&str> =
            manifest.tables.iter().map(|t| t.name.as_str()).collect();
        if let Some(extra) = catalog
            .iter()
            .find(|t| !in_snapshot.contains(t.full_name().as_str()))
        {
            return Err(BackupError(format!(
                "the schema has table {} but the snapshot has no file for it",
                extra.full_name()
            )));
        }
    }
    Ok(matched)
}

/// Rebuild the schema a snapshot was taken at in an EMPTY database, load
/// its rows, prove every foreign key, then run the newer migrations.
///
/// Returns `(tables, rows, migrations applied after the load)`.
pub async fn load_database(
    repo: &Repository,
    manifest: &Manifest,
    conn: &mut PgConnection,
    progress: Progress<'_>,
) -> Result<(u64, u64, u64)> {
    require_empty_database(conn).await?;
    let at_snapshot = migrations_of_snapshot(manifest)?;
    at_snapshot
        .run(&mut *conn)
        .await
        .context(|| "building the schema the snapshot was taken at".to_string())?;
    catalog::enter_platform_scope(conn).await?;

    let catalog_tables = catalog::tables(conn).await?;
    let matched = match_tables(manifest, &catalog_tables)?;
    let only = match manifest.scope {
        Scope::Server => None,
        Scope::Organization { id } => Some(id),
    };

    sqlx::query("BEGIN")
        .execute(&mut *conn)
        .await
        .context(|| "starting the load".to_string())?;
    loading_mode(conn).await?;

    // Migrations seed a few rows (the default organization, default
    // settings). The snapshot's rows replace them.
    match only {
        None => {
            let all = catalog_tables
                .iter()
                .map(Table::quoted)
                .collect::<Vec<_>>()
                .join(", ");
            if !all.is_empty() {
                sqlx::query(&format!("TRUNCATE {all}"))
                    .execute(&mut *conn)
                    .await
                    .context(|| "emptying the freshly built tables".to_string())?;
            }
        }
        Some(id) => {
            for table in &catalog_tables {
                if let Some(filter) = table.organization_filter(id) {
                    sqlx::query(&format!("DELETE FROM {} WHERE {filter}", table.quoted()))
                        .execute(&mut *conn)
                        .await
                        .context(|| format!("emptying {}", table.full_name()))?;
                }
            }
        }
    }

    let db_dir = repo.snapshot_dir(&manifest.snapshot_id).join(DB_DIR);
    let (mut tables, mut rows) = (0u64, 0u64);
    for (table, expected) in &matched {
        let loaded = load_table(conn, table, &db_dir).await?;
        if loaded != *expected {
            return Err(BackupError(format!(
                "table {}: loaded {loaded} rows, the snapshot recorded {expected}",
                table.full_name()
            )));
        }
        tables += 1;
        rows += loaded;
    }
    progress(&format!("{tables} tables, {rows} rows loaded"));

    let floors: BTreeMap<&str, i64> = manifest
        .sequences
        .iter()
        .filter(|s| s.is_called)
        .map(|s| (s.name.as_str(), s.last_value))
        .collect();
    for seq in catalog::owned_sequences(conn).await? {
        catalog::raise_sequence(conn, &seq, floors.get(seq.name.as_str()).copied()).await?;
    }

    refuse_broken_references(conn, None).await?;
    sqlx::query("COMMIT")
        .execute(&mut *conn)
        .await
        .context(|| "committing the load".to_string())?;
    progress("every reference between rows checked");

    let before = applied_versions(conn).await?.len();
    migrator()
        .run(&mut *conn)
        .await
        .context(|| "upgrading the loaded rows to this version's schema".to_string())?;
    let after = applied_versions(conn).await?.len();
    Ok((tables, rows, (after - before) as u64))
}

async fn refuse_broken_references(conn: &mut PgConnection, org: Option<Uuid>) -> Result<()> {
    let broken = catalog::broken_references(conn, org).await?;
    if broken.is_empty() {
        return Ok(());
    }
    let list = broken
        .iter()
        .take(10)
        .map(|b| {
            format!(
                "{} row(s) of {} point at a missing row of {} ({})",
                b.rows, b.child, b.parent, b.constraint
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(BackupError(format!(
        "the loaded rows do not fit together, nothing was kept: {list}"
    )))
}

async fn load_table(conn: &mut PgConnection, table: &Table, db_dir: &Path) -> Result<u64> {
    let path = db_dir.join(table_file_name(&table.full_name()));
    let file = tokio::fs::File::open(&path)
        .await
        .context(|| format!("opening {}", path.display()))?;
    let sql = format!(
        "COPY {} ({}) FROM STDIN",
        table.quoted(),
        table.quoted_columns()
    );
    let mut copy = conn
        .copy_in_raw(&sql)
        .await
        .context(|| format!("loading table {}", table.full_name()))?;
    if let Err(e) = copy.read_from(file).await {
        let _ = copy.abort("read failed").await;
        return Err(BackupError(format!(
            "loading table {}: {e}",
            table.full_name()
        )));
    }
    copy.finish()
        .await
        .context(|| format!("loading table {}", table.full_name()))
}

async fn require_empty_database(conn: &mut PgConnection) -> Result<()> {
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
          WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
            AND n.nspname NOT LIKE 'pg\\_%'",
    )
    .fetch_one(&mut *conn)
    .await
    .context(|| "looking at the target database".to_string())?;
    if tables > 0 {
        return Err(BackupError::new(
            "the target database already holds tables. A restore never writes over an existing \
             database: create a new, empty one and point the restore at it.",
        ));
    }
    Ok(())
}

// ───────────────────────── blobs ──────────────────────────────────────

/// Check every blob of the snapshot (optionally one organization's) in the
/// repository BEFORE anything is written. Returns the problems found.
pub fn precheck_blobs(
    repo: &Repository,
    manifest: &Manifest,
    only: Option<Uuid>,
    deep: bool,
) -> Result<(u64, Vec<String>)> {
    let index = repo
        .snapshot_dir(&manifest.snapshot_id)
        .join(BLOB_INDEX_FILE);
    let mut vouchers = Vouchers::new(repo, &manifest.snapshot_id);
    let mut problems = Vec::new();
    let mut gaps = 0u64;
    for entry in IndexReader::open(&index)? {
        let entry = entry?;
        if only.is_some_and(|o| o != entry.t) {
            continue;
        }
        if entry.missing {
            gaps += 1;
            continue;
        }
        if let Err(p) = verify::check_blob(repo, &entry, deep, &mut vouchers) {
            problems.push(p);
        }
    }
    Ok((gaps, problems))
}

/// Copy the snapshot's blobs (optionally one organization's) into the
/// server's storage, as stored. Never deletes; replaces an existing blob
/// only when the repository's copy proves itself and the existing one has
/// a different size.
pub async fn restore_blobs(
    repo: &Repository,
    manifest: &Manifest,
    only: Option<Uuid>,
    storage: &mut LiveStorage,
    staging: &Path,
    report: &mut RestoreReport,
    progress: Progress<'_>,
) -> Result<()> {
    std::fs::create_dir_all(staging).context(|| format!("creating {}", staging.display()))?;
    let stage = tempfile::Builder::new()
        .prefix("oxinimbus-restore-")
        .tempdir_in(staging)
        .context(|| format!("creating a staging directory in {}", staging.display()))?;
    let index = repo
        .snapshot_dir(&manifest.snapshot_id)
        .join(BLOB_INDEX_FILE);
    let mut done = 0u64;
    for entry in IndexReader::open(&index)? {
        let entry = entry?;
        if only.is_some_and(|o| o != entry.t) {
            continue;
        }
        if entry.missing {
            report.recorded_gaps += 1;
            continue;
        }
        let backend = storage.backend(entry.t).await?;
        let source = repo.blob_path(entry.t, &entry.h);
        let exists = backend
            .blob_exists(&entry.h)
            .await
            .context(|| format!("looking for blob {} in the storage", entry.h))?;
        let mut replace = false;
        if exists {
            let size = backend
                .blob_size(&entry.h)
                .await
                .context(|| format!("sizing blob {} in the storage", entry.h))?;
            if size == entry.n {
                report.blobs_already_there += 1;
                continue;
            }
            let proven = matches!(
                store::hash_file(&source, &entry.h),
                Ok((_, _, Integrity::Proven))
            );
            if !proven {
                report.blobs_left_as_found += 1;
                continue;
            }
            replace = true;
        }
        // `put_blob` MOVES its source, so hand it a copy.
        let tmp = stage.path().join(format!("{}.blob", entry.h));
        tokio::fs::copy(&source, &tmp)
            .await
            .context(|| format!("staging {}", source.display()))?;
        if replace {
            backend
                .delete_blob(&entry.h)
                .await
                .context(|| format!("replacing blob {} in the storage", entry.h))?;
            report.blobs_replaced += 1;
        }
        backend
            .put_blob(&entry.h, &tmp)
            .await
            .context(|| format!("writing blob {} to the storage", entry.h))?;
        report.blobs_written += 1;
        done += 1;
        if done.is_multiple_of(5000) {
            progress(&format!("{done} blobs written"));
        }
    }
    Ok(())
}

// ───────────────────────── whole server ───────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct RestoreOptions {
    /// Keep the signed-in sessions the snapshot held. Off by default: a
    /// restore ends them, so a session ended after the snapshot (a stolen
    /// laptop, a person who left) does not come back to life.
    pub keep_sessions: bool,
    /// Go on although blobs are missing from or damaged in the repository.
    pub accept_gaps: bool,
    /// Re-hash every blob before writing (default) or check sizes only.
    pub quick: bool,
}

fn refuse_gaps(gaps: u64, problems: &[String], options: &RestoreOptions) -> Result<()> {
    if (gaps == 0 && problems.is_empty()) || options.accept_gaps {
        return Ok(());
    }
    let mut msg = String::new();
    if gaps > 0 {
        msg.push_str(&format!(
            "{gaps} blob(s) were already missing when the snapshot was taken. "
        ));
    }
    if !problems.is_empty() {
        msg.push_str(&format!(
            "{} blob(s) in the repository are missing or damaged, for example: {}. ",
            problems.len(),
            problems
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    msg.push_str(
        "Nothing was restored. The files that use those blobs would be unreadable; to restore \
         everything else anyway, repeat with --accept-gaps.",
    );
    Err(BackupError(msg))
}

/// Restore a whole server: `database_url` must name an empty database.
pub async fn restore_server(
    repo: &Repository,
    snapshot_id: &str,
    database_url: &str,
    storage: &mut LiveStorage,
    staging: &Path,
    options: &RestoreOptions,
    progress: Progress<'_>,
) -> Result<RestoreReport> {
    let manifest = repo.read_manifest(snapshot_id)?;
    if manifest.scope != Scope::Server {
        return Err(BackupError::new(
            "this snapshot holds one organization, not a server; use `restore-organization`",
        ));
    }
    let problems = verify::check_tables_and_index(repo, &manifest);
    if !problems.is_empty() {
        return Err(BackupError(format!(
            "the snapshot is damaged, nothing was restored: {}",
            problems.join("; ")
        )));
    }
    let mut conn = connect(database_url).await?;
    require_empty_database(&mut conn).await?;
    migrations_of_snapshot(&manifest)?;

    let (gaps, problems) = precheck_blobs(repo, &manifest, None, !options.quick)?;
    refuse_gaps(gaps, &problems, options)?;
    progress("snapshot checked");

    let mut report = RestoreReport::default();
    restore_blobs(
        repo,
        &manifest,
        None,
        storage,
        staging,
        &mut report,
        progress,
    )
    .await?;
    progress(&format!(
        "{} blobs written, {} already there",
        report.blobs_written, report.blobs_already_there
    ));

    let (tables, rows, later) = load_database(repo, &manifest, &mut conn, progress).await?;
    report.tables = tables;
    report.rows = rows;
    report.migrations_applied_after_load = later;

    if !options.keep_sessions {
        catalog::enter_platform_scope(&mut conn).await?;
        report.sessions_ended = end_sessions(&mut conn, None).await?;
    }
    Ok(report)
}

/// Make the server build its search index again at its next start.
///
/// The index is a directory beside the storage, not part of a backup, and
/// one left over from before the restore names files the restored database
/// no longer has. The server rebuilds from the database when the index's
/// version marker is missing, so removing the marker is all it takes.
/// `true` when an old index was found.
pub fn forget_search_index(index_dir: &Path) -> Result<bool> {
    use crate::infrastructure::services::search_index::tantivy_content_index::META_FILE;
    match std::fs::remove_file(index_dir.join(META_FILE)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(BackupError(format!(
            "the old search index in {} could not be marked for rebuilding ({e}); remove that \
             directory before starting the server",
            index_dir.display()
        ))),
    }
}

/// Tables that hold a signed-in session or a short-lived sign-in code.
const SESSION_TABLES: &[(&str, &str)] = &[
    ("auth", "sessions"),
    ("auth", "device_codes"),
    ("auth", "magic_link_tokens"),
    ("auth", "ai_sign_in_codes"),
];

async fn end_sessions(conn: &mut PgConnection, org: Option<Uuid>) -> Result<u64> {
    let tables = catalog::tables(conn).await?;
    let mut ended = 0u64;
    for (schema, name) in SESSION_TABLES {
        let Some(table) = tables
            .iter()
            .find(|t| t.schema == *schema && t.name == *name)
        else {
            continue;
        };
        let filter = match org {
            Some(id) => match table.organization_filter(id) {
                Some(f) => format!(" WHERE {f}"),
                None => continue,
            },
            None => String::new(),
        };
        let n = sqlx::query(&format!("DELETE FROM {}{filter}", table.quoted()))
            .execute(&mut *conn)
            .await
            .context(|| format!("ending sessions in {}", table.full_name()))?
            .rows_affected();
        if *name == "sessions" {
            ended += n;
        }
    }
    // Removing the session rows stops renewal; an access token already
    // handed out is refused through the per-person cutoff the server
    // checks on every request (`auth.users.sessions_valid_from`). To the
    // second, because a token's issue time is in whole seconds and one
    // made right after the restore must be accepted.
    if let Some(users) = tables.iter().find(|t| {
        t.schema == "auth"
            && t.name == "users"
            && t.columns.iter().any(|c| c == "sessions_valid_from")
    }) {
        let filter = match org {
            Some(id) => users
                .organization_filter(id)
                .map(|f| format!(" WHERE {f}"))
                .unwrap_or_default(),
            None => String::new(),
        };
        sqlx::query(&format!(
            "UPDATE {} SET sessions_valid_from = date_trunc('second', now()){filter}",
            users.quoted()
        ))
        .execute(&mut *conn)
        .await
        .context(|| "ending signed-in sessions".to_string())?;
    }
    Ok(ended)
}

// ───────────────────────── one organization ───────────────────────────

#[derive(Debug, Clone, Default)]
pub struct OrganizationRestoreOptions {
    pub restore: RestoreOptions,
    /// Load and check the snapshot in the scratch database, change nothing.
    pub dry_run: bool,
    /// Replace the rows of an organization that is not suspended. Only safe
    /// with the server stopped.
    pub while_active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct OrganizationRestoreReport {
    pub restore: RestoreReport,
    pub rows_removed: u64,
    /// Search index work queued so the index follows the restored rows.
    pub search_entries_queued: u64,
    pub dry_run: bool,
    /// State the organization is left in.
    pub state: String,
}

pub async fn connect(database_url: &str) -> Result<PgConnection> {
    let options = PgConnectOptions::from_str(database_url)
        .context(|| "reading the database address".to_string())?;
    options
        .connect()
        .await
        .context(|| "connecting to the database".to_string())
}

/// Restore one organization from a snapshot into a live database.
#[allow(clippy::too_many_arguments)]
pub async fn restore_organization(
    repo: &Repository,
    snapshot_id: &str,
    organization: Uuid,
    database_url: &str,
    storage: &mut LiveStorage,
    staging: &Path,
    options: &OrganizationRestoreOptions,
    progress: Progress<'_>,
) -> Result<OrganizationRestoreReport> {
    let manifest = repo.read_manifest(snapshot_id)?;
    if !manifest.organizations.iter().any(|o| o.id == organization) {
        return Err(BackupError(format!(
            "snapshot {snapshot_id} does not hold organization {organization} (it holds: {})",
            manifest
                .organizations
                .iter()
                .map(|o| format!("{} `{}`", o.id, o.slug))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let problems = verify::check_tables_and_index(repo, &manifest);
    if !problems.is_empty() {
        return Err(BackupError(format!(
            "the snapshot is damaged, nothing was restored: {}",
            problems.join("; ")
        )));
    }

    let mut live = connect(database_url).await?;
    catalog::enter_platform_scope(&mut live).await?;

    // The live database must be at exactly this binary's schema: the
    // scratch copy is upgraded to it, and rows move between the two as-is.
    let live_versions: Vec<i64> = applied_versions(&mut live)
        .await?
        .into_iter()
        .map(|m| m.version)
        .collect();
    let ours: Vec<i64> = migrator().iter().map(|m| m.version).collect();
    if live_versions != ours {
        return Err(BackupError::new(
            "the live database is not at this version's schema. Start the server once on this \
             version (it upgrades the database), then repeat.",
        ));
    }
    migrations_of_snapshot(&manifest)?;

    let live_state: Option<String> =
        sqlx::query_scalar("SELECT state FROM auth.tenants WHERE id = $1")
            .bind(organization)
            .fetch_optional(&mut live)
            .await
            .context(|| "reading the organization's state".to_string())?;
    if live_state.as_deref() == Some("active") && !options.while_active && !options.dry_run {
        return Err(BackupError::new(
            "the organization is active. Suspend it first so nobody works in it while its \
             rows are replaced (POST /api/platform/tenants/{id}/suspend), or stop the server \
             and repeat with --while-active.",
        ));
    }

    let (gaps, problems) =
        precheck_blobs(repo, &manifest, Some(organization), !options.restore.quick)?;
    refuse_gaps(gaps, &problems, &options.restore)?;
    progress("snapshot checked");

    // ── scratch database ───────────────────────────────────────────────
    let scratch_name = format!(
        "oxinimbus_restore_{}_{}",
        snapshot_id.to_ascii_lowercase().replace('-', "_"),
        std::process::id()
    );
    sqlx::query(&format!("CREATE DATABASE {}", quote_ident(&scratch_name)))
        .execute(&mut live)
        .await
        .context(|| {
            "creating a scratch database (the role needs CREATEDB for a single-organization \
             restore)"
                .to_string()
        })?;
    let outcome = restore_organization_via_scratch(
        repo,
        &manifest,
        organization,
        database_url,
        &scratch_name,
        &mut live,
        live_state,
        storage,
        staging,
        options,
        progress,
    )
    .await;
    // The scratch database held every organization of the snapshot: never
    // leave it behind, whatever happened.
    if let Err(e) = sqlx::query(&format!(
        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
        quote_ident(&scratch_name)
    ))
    .execute(&mut live)
    .await
    {
        progress(&format!(
            "WARNING: could not drop the scratch database {scratch_name}: {e}. Drop it by hand."
        ));
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
/// Bring the search index back in line with an organization whose rows
/// were just replaced: every file it has now is read again, and every file
/// it had before the restore and no longer has is taken out. The queue rows
/// the snapshot carried are dropped first, since this covers them.
///
/// Files in a vault are left out, as the queue's own trigger leaves them
/// out: the server cannot read them. Runs after the sequences were raised,
/// because the queue's id comes from one.
async fn queue_search_refresh(conn: &mut PgConnection, organization: Uuid) -> Result<u64> {
    sqlx::query("DELETE FROM storage.search_index_dirty WHERE tenant_id = $1")
        .bind(organization)
        .execute(&mut *conn)
        .await
        .context(|| "clearing the organization's search queue".to_string())?;
    let gone = sqlx::query(
        "INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
         SELECT o.id, 'delete', $1 FROM oxinimbus_restore_old_files o
          WHERE NOT EXISTS (SELECT 1 FROM storage.files f WHERE f.id = o.id AND NOT f.is_trashed)",
    )
    .bind(organization)
    .execute(&mut *conn)
    .await
    .context(|| "queueing search removals".to_string())?
    .rows_affected();
    let back = sqlx::query(
        "INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
         SELECT f.id, 'upsert', f.tenant_id FROM storage.files f
          WHERE f.tenant_id = $1 AND NOT f.is_trashed
            AND NOT EXISTS (SELECT 1 FROM storage.drives d
                             WHERE d.id = f.drive_id AND d.protection <> 'plain')",
    )
    .bind(organization)
    .execute(&mut *conn)
    .await
    .context(|| "queueing search updates".to_string())?
    .rows_affected();
    Ok(gone + back)
}

#[allow(clippy::too_many_arguments)]
async fn restore_organization_via_scratch(
    repo: &Repository,
    manifest: &Manifest,
    organization: Uuid,
    database_url: &str,
    scratch_name: &str,
    live: &mut PgConnection,
    live_state: Option<String>,
    storage: &mut LiveStorage,
    staging: &Path,
    options: &OrganizationRestoreOptions,
    progress: Progress<'_>,
) -> Result<OrganizationRestoreReport> {
    let mut scratch = PgConnectOptions::from_str(database_url)
        .context(|| "reading the database address".to_string())?
        .database(scratch_name)
        .connect()
        .await
        .context(|| "connecting to the scratch database".to_string())?;
    let mut report = OrganizationRestoreReport {
        dry_run: options.dry_run,
        ..Default::default()
    };
    let (_, _, later) = load_database(repo, manifest, &mut scratch, progress).await?;
    report.restore.migrations_applied_after_load = later;
    catalog::enter_platform_scope(&mut scratch).await?;
    progress("snapshot loaded and checked in a scratch database");

    let scratch_tables = catalog::tables(&mut scratch).await?;
    let live_tables = catalog::tables(live).await?;
    if scratch_tables != live_tables {
        return Err(BackupError::new(
            "the scratch copy and the live database do not have the same tables; nothing was \
             changed",
        ));
    }

    // A hostname can belong to one organization only. If another one took
    // it since the snapshot, say so before anything is written.
    for host in manifest
        .organizations
        .iter()
        .filter(|o| o.id == organization)
        .flat_map(|o| &o.hostnames)
    {
        let taken: Option<Uuid> = sqlx::query_scalar(
            "SELECT tenant_id FROM auth.tenant_hostnames WHERE hostname = $1 AND tenant_id <> $2",
        )
        .bind(host)
        .bind(organization)
        .fetch_optional(&mut *live)
        .await
        .context(|| "checking hostnames".to_string())?;
        if let Some(other) = taken {
            return Err(BackupError(format!(
                "hostname {host} belonged to this organization in the snapshot but now belongs \
                 to organization {other}; nothing was changed"
            )));
        }
    }

    if options.dry_run {
        report.state = live_state.unwrap_or_else(|| "absent".into());
        return Ok(report);
    }

    // ── blobs first ────────────────────────────────────────────────────
    restore_blobs(
        repo,
        manifest,
        Some(organization),
        storage,
        staging,
        &mut report.restore,
        progress,
    )
    .await?;
    progress(&format!(
        "{} blobs written, {} already there",
        report.restore.blobs_written, report.restore.blobs_already_there
    ));

    // ── then the rows, in one transaction ──────────────────────────────
    sqlx::query("BEGIN")
        .execute(&mut *live)
        .await
        .context(|| "starting the replacement".to_string())?;
    loading_mode(live).await?;
    // One organization restore at a time per database.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('oxinimbus_restore_organization'))")
        .execute(&mut *live)
        .await
        .context(|| "taking the restore lock".to_string())?;

    let scoped: Vec<(&Table, String)> = live_tables
        .iter()
        .filter_map(|t| t.organization_filter(organization).map(|f| (t, f)))
        .collect();
    // The search index is a file beside the database and is not rolled
    // back with it. Remember which files the organization has now, so the
    // ones the snapshot does not hold can be taken out of the index.
    sqlx::query(
        "CREATE TEMP TABLE oxinimbus_restore_old_files ON COMMIT DROP AS
         SELECT id FROM storage.files WHERE tenant_id = $1",
    )
    .bind(organization)
    .execute(&mut *live)
    .await
    .context(|| "listing the organization's current files".to_string())?;
    for (table, filter) in &scoped {
        report.rows_removed +=
            sqlx::query(&format!("DELETE FROM {} WHERE {filter}", table.quoted()))
                .execute(&mut *live)
                .await
                .context(|| format!("removing current rows of {}", table.full_name()))?
                .rows_affected();
    }
    for (table, filter) in &scoped {
        let out = format!(
            "COPY (SELECT {} FROM {} WHERE {filter}) TO STDOUT",
            table.quoted_columns(),
            table.quoted()
        );
        let into = format!(
            "COPY {} ({}) FROM STDIN",
            table.quoted(),
            table.quoted_columns()
        );
        let mut stream = scratch
            .copy_out_raw(out.as_str())
            .await
            .context(|| format!("reading {} from the scratch copy", table.full_name()))?;
        let mut sink = live
            .copy_in_raw(&into)
            .await
            .context(|| format!("writing {}", table.full_name()))?;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => sink
                    .send(bytes)
                    .await
                    .context(|| format!("writing {}", table.full_name()))?,
                Err(e) => {
                    let _ = sink.abort("source failed").await;
                    return Err(BackupError(format!(
                        "reading {} from the scratch copy: {e}",
                        table.full_name()
                    )));
                }
            };
        }
        drop(stream);
        report.restore.rows += sink
            .finish()
            .await
            .context(|| format!("writing {}", table.full_name()))?;
        report.restore.tables += 1;
    }

    // An organization that was suspended for the restore stays suspended,
    // and one that did not exist arrives suspended: an administrator looks
    // at the result before people are let back in.
    let state = match live_state.as_deref() {
        Some("active") => "active",
        _ => "suspended",
    };
    sqlx::query("UPDATE auth.tenants SET state = $2, updated_at = now() WHERE id = $1")
        .bind(organization)
        .bind(state)
        .execute(&mut *live)
        .await
        .context(|| "setting the organization's state".to_string())?;
    report.state = state.to_string();

    for seq in catalog::owned_sequences(live).await? {
        catalog::raise_sequence(live, &seq, None).await?;
    }
    report.search_entries_queued = queue_search_refresh(live, organization).await?;
    if !options.restore.keep_sessions {
        report.restore.sessions_ended = end_sessions(live, Some(organization)).await?;
    }
    refuse_broken_references(live, Some(organization)).await?;
    sqlx::query("COMMIT")
        .execute(&mut *live)
        .await
        .context(|| "committing the replacement".to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::services::search_index::tantivy_content_index::META_FILE;

    /// A search index left from before a restore names files the restored
    /// database does not have. The server only rebuilds when the version
    /// marker is gone, so the restore must remove exactly that, and must not
    /// fail on a server that never had an index.
    #[test]
    fn an_old_search_index_is_marked_for_rebuilding() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            !forget_search_index(dir.path()).unwrap(),
            "no index: nothing to do"
        );
        assert!(!forget_search_index(&dir.path().join("absent")).unwrap());

        std::fs::write(dir.path().join(META_FILE), b"4").unwrap();
        std::fs::write(dir.path().join("segment"), b"x").unwrap();
        assert!(forget_search_index(dir.path()).unwrap());
        assert!(!dir.path().join(META_FILE).exists());
    }
}
