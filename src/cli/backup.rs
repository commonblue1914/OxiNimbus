//! `backup` subcommand domain — snapshots of a whole server or of one
//! organization, and bringing them back.
//!
//! Runs beside the server, not inside it: `create` can be run while the
//! server is serving (it reads one consistent instant of the database and
//! then copies the blobs those rows name); `restore` wants an empty
//! database and a stopped server; `restore-organization` replaces one
//! organization's rows in a live database.
//!
//! Reads the same environment as the server (`OXICLOUD_*`, `.env`), so it
//! finds the same database and the same storage. It connects as the role
//! that owns the tables: `OXICLOUD_DB_MIGRATION_CONNECTION_STRING` when
//! set, else the ordinary connection string.
//!
//! What a backup holds, what it does NOT hold (keys, configuration), and
//! the reasoning: `docs/architecture/backup-and-restore.md`. The operator's
//! guide: `docs/guide/backup-and-restore.md`.
//!
//! Exit status: 0 done; 1 failed, nothing claimed; 2 bad arguments or
//! configuration; 3 done, but with gaps or damage that were reported.

use std::path::PathBuf;

use clap::Subcommand;
use uuid::Uuid;

use crate::common::config::AppConfig;
use crate::infrastructure::services::backup::create::{self, CreateOptions};
use crate::infrastructure::services::backup::prune;
use crate::infrastructure::services::backup::restore::{
    self, OrganizationRestoreOptions, RestoreOptions,
};
use crate::infrastructure::services::backup::store::LiveStorage;
use crate::infrastructure::services::backup::verify;
use crate::infrastructure::services::backup::{BackupError, Repository, Scope};

#[derive(Subcommand)]
pub enum Action {
    /// Take a snapshot into a backup repository (a directory). Safe while
    /// the server runs. The first snapshot copies every blob, later ones
    /// only what is new.
    Create {
        /// The repository directory. Created when missing; must be empty or
        /// already a repository.
        #[arg(long)]
        to: PathBuf,
        /// Snapshot only this organization (id or short name) instead of
        /// the whole server.
        #[arg(long)]
        organization: Option<String>,
        /// Write the snapshot even when the storage has lost a blob the
        /// database names. The gaps are recorded and reported every time.
        #[arg(long)]
        allow_missing: bool,
    },
    /// List the snapshots of a repository and the organizations in each.
    List {
        #[arg(long)]
        from: PathBuf,
    },
    /// Check a snapshot against its own checksums. Needs no database, no
    /// server and no key.
    Verify {
        #[arg(long)]
        from: PathBuf,
        /// Snapshot id; the newest when left out.
        #[arg(long)]
        snapshot: Option<String>,
        /// Check that every blob is present with the right size, without
        /// reading it all.
        #[arg(long)]
        quick: bool,
    },
    /// Restore a whole server into an EMPTY database and the configured
    /// storage. Run it with the server stopped.
    Restore {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        snapshot: Option<String>,
        /// Keep the signed-in sessions the snapshot held (default: end them).
        #[arg(long)]
        keep_sessions: bool,
        /// Go on although blobs are missing or damaged in the repository.
        #[arg(long)]
        accept_gaps: bool,
        /// Check blob sizes only before writing, do not re-hash them.
        #[arg(long)]
        quick: bool,
    },
    /// Put one organization back as it was in a snapshot, leaving every
    /// other organization untouched. Suspend the organization first.
    RestoreOrganization {
        #[arg(long)]
        from: PathBuf,
        /// Organization id or short name, as `backup list` shows it.
        #[arg(long)]
        organization: String,
        #[arg(long)]
        snapshot: Option<String>,
        /// Load and check the snapshot in a scratch database; change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Replace the rows of an organization that is not suspended. Only
        /// with the server stopped.
        #[arg(long)]
        while_active: bool,
        #[arg(long)]
        keep_sessions: bool,
        #[arg(long)]
        accept_gaps: bool,
        #[arg(long)]
        quick: bool,
    },
    /// Remove old snapshots and the blobs only they used.
    Prune {
        #[arg(long)]
        from: PathBuf,
        /// How many of the newest snapshots to keep.
        #[arg(long)]
        keep: usize,
    },
}

fn say(line: &str) {
    println!("[backup] {line}");
}

fn fail(e: BackupError) -> u8 {
    eprintln!("[backup] FAILED: {e}");
    1
}

/// The address of the role that owns the tables.
fn database_url(config: &AppConfig) -> String {
    config
        .database
        .migration_connection_string
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| config.database.connection_string.clone())
}

fn open(path: &std::path::Path) -> Result<Repository, u8> {
    Repository::open(path).map_err(|e| {
        eprintln!("[backup] {e}");
        2
    })
}

pub async fn run(action: Action) -> u8 {
    match action {
        Action::Create {
            to,
            organization,
            allow_missing,
        } => run_create(to, organization, allow_missing).await,
        Action::List { from } => run_list(from),
        Action::Verify {
            from,
            snapshot,
            quick,
        } => run_verify(from, snapshot, quick),
        Action::Restore {
            from,
            snapshot,
            keep_sessions,
            accept_gaps,
            quick,
        } => {
            let options = RestoreOptions {
                keep_sessions,
                accept_gaps,
                quick,
            };
            run_restore(from, snapshot, options).await
        }
        Action::RestoreOrganization {
            from,
            organization,
            snapshot,
            dry_run,
            while_active,
            keep_sessions,
            accept_gaps,
            quick,
        } => {
            let options = OrganizationRestoreOptions {
                restore: RestoreOptions {
                    keep_sessions,
                    accept_gaps,
                    quick,
                },
                dry_run,
                while_active,
            };
            run_restore_organization(from, organization, snapshot, options).await
        }
        Action::Prune { from, keep } => run_prune(from, keep),
    }
}

async fn run_create(to: PathBuf, organization: Option<String>, allow_missing: bool) -> u8 {
    let config = AppConfig::from_env();
    let url = database_url(&config);
    let repo = match Repository::open_or_init(&to) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[backup] {e}");
            return 2;
        }
    };
    let mut conn = match restore::connect(&url).await {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let scope = match organization {
        None => Scope::Server,
        Some(name) => match organization_in_database(&mut conn, &name).await {
            Ok(id) => Scope::Organization { id },
            Err(e) => {
                eprintln!("[backup] {e}");
                return 2;
            }
        },
    };
    let mut storage = match LiveStorage::resolve(&config, &mut conn).await {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    drop(conn);
    let options = CreateOptions {
        scope,
        allow_missing,
    };
    match create::create(&repo, &url, &mut storage, &options, &say).await {
        Ok((manifest, report)) => {
            say(&format!(
                "snapshot {} written: {} tables, {} rows, {} blobs ({} copied, {} already in \
                 the repository)",
                manifest.snapshot_id,
                report.tables,
                report.rows,
                report.blobs,
                report.blobs_copied,
                report.blobs_already_there
            ));
            if !manifest.storage.key_fingerprints.is_empty() {
                say(&format!(
                    "blobs are encrypted at rest under key(s) {}. The keys are NOT in the \
                     backup: keep them somewhere else, or this backup cannot be read.",
                    manifest.storage.key_fingerprints.join(", ")
                ));
            }
            say("not in a backup: the server's configuration and keys (.env, storage keys).");
            if report.missing_blobs > 0 || report.damaged_blobs > 0 {
                eprintln!(
                    "[backup] WARNING: {} blob(s) missing from the storage and {} damaged in \
                     it. The snapshot records them; the files that use them cannot be restored \
                     from it.",
                    report.missing_blobs, report.damaged_blobs
                );
                return 3;
            }
            0
        }
        Err(e) => fail(e),
    }
}

async fn organization_in_database(
    conn: &mut sqlx::PgConnection,
    name: &str,
) -> Result<Uuid, BackupError> {
    let found: Option<Uuid> = match name.parse::<Uuid>() {
        Ok(id) => {
            sqlx::query_scalar("SELECT id FROM auth.tenants WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *conn)
                .await
        }
        Err(_) => {
            sqlx::query_scalar("SELECT id FROM auth.tenants WHERE slug = $1")
                .bind(name)
                .fetch_optional(&mut *conn)
                .await
        }
    }
    .map_err(|e| BackupError(format!("looking up organization `{name}`: {e}")))?;
    found.ok_or_else(|| BackupError(format!("no organization `{name}` in the database")))
}

fn run_list(from: PathBuf) -> u8 {
    let repo = match open(&from) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let (complete, unfinished) = match repo.scan_snapshots() {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    if complete.is_empty() {
        println!("no complete snapshot in {}", from.display());
    }
    for id in &complete {
        match repo.read_manifest(id) {
            Ok(m) => {
                let what = match m.scope {
                    Scope::Server => "whole server".to_string(),
                    Scope::Organization { id } => format!("organization {id} only"),
                };
                println!(
                    "{id}  {what}  rows as of {}  {} blobs, {} bytes  (version {})",
                    m.rows_as_of, m.blobs.count, m.blobs.stored_bytes, m.tool_version
                );
                if m.missing_blobs > 0 || m.damaged_at_source > 0 {
                    println!(
                        "    INCOMPLETE: {} blob(s) missing, {} damaged when it was taken",
                        m.missing_blobs, m.damaged_at_source
                    );
                }
                for o in &m.organizations {
                    println!(
                        "    {}  {}  \"{}\"  {}  {} blobs  {}",
                        o.id,
                        o.slug,
                        o.display_name,
                        o.state,
                        o.blob_count,
                        o.hostnames.join(",")
                    );
                }
            }
            Err(e) => println!("{id}  UNREADABLE: {e}"),
        }
    }
    for id in &unfinished {
        println!("{id}  unfinished (no manifest); `backup prune` removes it");
    }
    0
}

fn run_verify(from: PathBuf, snapshot: Option<String>, quick: bool) -> u8 {
    let repo = match open(&from) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let id = match repo.resolve_snapshot(snapshot.as_deref()) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[backup] {e}");
            return 2;
        }
    };
    match verify::verify(&repo, &id, !quick) {
        Ok(report) => {
            for p in &report.problems {
                eprintln!("[backup] PROBLEM: {p}");
            }
            say(&format!(
                "snapshot {id}: {} table files and {} blobs checked{}, {} problem(s), {} gap(s) \
                 recorded when it was taken",
                report.tables_checked,
                report.blobs_checked,
                if quick { " (sizes only)" } else { "" },
                report.problems.len(),
                report.recorded_gaps
            ));
            if report.problems.is_empty() && report.recorded_gaps == 0 {
                0
            } else {
                3
            }
        }
        Err(e) => fail(e),
    }
}

async fn run_restore(from: PathBuf, snapshot: Option<String>, options: RestoreOptions) -> u8 {
    let config = AppConfig::from_env();
    let url = database_url(&config);
    let repo = match open(&from) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let id = match repo.resolve_snapshot(snapshot.as_deref()) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[backup] {e}");
            return 2;
        }
    };
    // The database is empty and cannot name a storage entry yet: use the
    // one the snapshot was taken from, which the restored rows will name.
    let manifest = match repo.read_manifest(&id) {
        Ok(m) => m,
        Err(e) => return fail(e),
    };
    let entry = Some(manifest.storage.entry.as_str()).filter(|e| *e != "legacy");
    let mut storage = match LiveStorage::for_entry(&config, entry).await {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    match restore::restore_server(
        &repo,
        &id,
        &url,
        &mut storage,
        &config.temp_dir,
        &options,
        &say,
    )
    .await
    {
        Ok(report) => {
            say(&format!(
                "snapshot {id} restored: {} tables, {} rows, {} blobs written ({} were already \
                 there), {} newer migration(s) applied, {} session(s) ended",
                report.tables,
                report.rows,
                report.blobs_written,
                report.blobs_already_there,
                report.migrations_applied_after_load,
                report.sessions_ended
            ));
            let index_dir = config
                .content_search
                .index_dir
                .clone()
                .unwrap_or_else(|| config.storage_path.join(".search-index"));
            match restore::forget_search_index(&index_dir) {
                Ok(true) => say("an older search index was found; the server rebuilds it at start"),
                Ok(false) => {}
                Err(e) => return fail(e),
            }
            say(
                "next: start the server with the SAME configuration and keys as before, then \
                 run the admin jobs `blobs_consistency` and `backend_consistency`.",
            );
            if report.recorded_gaps > 0 || report.blobs_left_as_found > 0 {
                eprintln!(
                    "[backup] WARNING: {} blob(s) were not in the snapshot; {} blob(s) already \
                     in the storage differ from the snapshot's and were left as found.",
                    report.recorded_gaps, report.blobs_left_as_found
                );
                return 3;
            }
            0
        }
        Err(e) => fail(e),
    }
}

async fn run_restore_organization(
    from: PathBuf,
    organization: String,
    snapshot: Option<String>,
    options: OrganizationRestoreOptions,
) -> u8 {
    let config = AppConfig::from_env();
    let url = database_url(&config);
    let repo = match open(&from) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let id = match repo.resolve_snapshot(snapshot.as_deref()) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[backup] {e}");
            return 2;
        }
    };
    // The organization is looked up in the SNAPSHOT: it may no longer
    // exist in the live database, which is one reason to restore it.
    let manifest = match repo.read_manifest(&id) {
        Ok(m) => m,
        Err(e) => return fail(e),
    };
    let wanted = organization.parse::<Uuid>().ok();
    let Some(org) = manifest
        .organizations
        .iter()
        .find(|o| Some(o.id) == wanted || o.slug == organization)
    else {
        eprintln!(
            "[backup] snapshot {id} holds no organization `{organization}`; see `backup list`"
        );
        return 2;
    };
    let mut conn = match restore::connect(&url).await {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let mut storage = match LiveStorage::resolve(&config, &mut conn).await {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    drop(conn);
    match restore::restore_organization(
        &repo,
        &id,
        org.id,
        &url,
        &mut storage,
        &config.temp_dir,
        &options,
        &say,
    )
    .await
    {
        Ok(report) if report.dry_run => {
            say(&format!(
                "dry run: organization `{}` of snapshot {id} loads and checks out; nothing was \
                 changed",
                org.slug
            ));
            0
        }
        Ok(report) => {
            say(&format!(
                "organization `{}` restored from snapshot {id}: {} current rows replaced by {} \
                 rows in {} tables, {} blobs written ({} already there), {} session(s) ended",
                org.slug,
                report.rows_removed,
                report.restore.rows,
                report.restore.tables,
                report.restore.blobs_written,
                report.restore.blobs_already_there,
                report.restore.sessions_ended
            ));
            say(&format!(
                "{} search index update(s) queued; search catches up after the server's next \
                 pass",
                report.search_entries_queued
            ));
            if report.state == "suspended" {
                say(&format!(
                    "the organization is suspended. Look at it, then let people back in: POST \
                     /api/platform/tenants/{}/activate",
                    org.id
                ));
            }
            if report.restore.recorded_gaps > 0 || report.restore.blobs_left_as_found > 0 {
                eprintln!(
                    "[backup] WARNING: {} blob(s) were not in the snapshot; {} blob(s) already \
                     in the storage differ from the snapshot's and were left as found.",
                    report.restore.recorded_gaps, report.restore.blobs_left_as_found
                );
                return 3;
            }
            0
        }
        Err(e) => fail(e),
    }
}

fn run_prune(from: PathBuf, keep: usize) -> u8 {
    let repo = match open(&from) {
        Ok(r) => r,
        Err(code) => return code,
    };
    match prune::prune(&repo, keep) {
        Ok(report) => {
            say(&format!(
                "{} snapshot(s) and {} unfinished run(s) removed, {} blob(s) deleted, {} bytes \
                 freed",
                report.snapshots_removed.len(),
                report.unfinished_removed.len(),
                report.blobs_removed,
                report.bytes_freed
            ));
            0
        }
        Err(e) => {
            eprintln!("[backup] {e}");
            2
        }
    }
}
