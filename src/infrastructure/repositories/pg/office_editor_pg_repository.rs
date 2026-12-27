//! PostgreSQL store for Office editing: the locks editors hold
//! (`storage.editor_locks`) and each organization's choice of editors
//! (`storage.tenant_office_settings`), both under row-level security.
//!
//! Locks are here rather than in memory so that a restart does not drop
//! them, and so that the one statement that replaces a file's content
//! (`FileBlobWriteRepository::swap_blob_hash`) can ask, under the file's
//! row lock, whether an editor holds the file (`storage.live_editor_lock`).

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::ports::office_editor_ports::{
    EditorLock, EditorLockStorePort, LockOutcome, LockRequest, LockStep, NewDocumentFormat,
    OfficeChoice, OfficeSettingsStorePort, StoredOfficeChoice, lock_step,
};
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::infrastructure::repositories::pg::pg_error;

fn map_err(entity: &'static str, what: &str, e: sqlx::Error) -> DomainError {
    if pg_error::is_transient(&e) {
        return DomainError::transient_backend(entity, format!("Database unavailable: {e}"));
    }
    DomainError::database_error(format!("{entity} {what}: {e}"))
}

pub struct EditorLockPgRepository {
    pool: Arc<PgPool>,
}

type LockRow = (String, String, Uuid, DateTime<Utc>, bool);

fn lock_of((lock_id, editor, user_id, expires_at, live): LockRow) -> EditorLock {
    EditorLock {
        lock_id,
        editor,
        user_id,
        expires_at,
        live,
    }
}

const LOCK_COLUMNS: &str = "SELECT lock_id, editor, user_id, expires_at, \
     expires_at > clock_timestamp() AS live FROM storage.editor_locks WHERE file_id = $1";

impl EditorLockPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl EditorLockStorePort for EditorLockPgRepository {
    async fn apply(
        &self,
        file_id: Uuid,
        editor: &str,
        user_id: Uuid,
        request: LockRequest<'_>,
        ttl_secs: u64,
    ) -> Result<LockOutcome, DomainError> {
        let err = |e| map_err("EditorLock", "apply", e);
        let mut tx = self.pool.begin().await.map_err(err)?;
        // The file's row is the mutex: lock requests queue on it, and so
        // does a write of the content, which locks the same row before it
        // asks for the live lock. `NO KEY UPDATE` leaves other tables'
        // foreign keys to the file alone. Trashing and deleting it lock it
        // too, and what they took away meanwhile cannot be opened any more.
        let exists: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM storage.files WHERE id = $1 AND NOT is_trashed FOR NO KEY UPDATE",
        )
        .bind(file_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(err)?;
        if exists.is_none() {
            return Err(DomainError::not_found("File", file_id.to_string()));
        }
        let current = sqlx::query_as::<_, LockRow>(LOCK_COLUMNS)
            .bind(file_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(err)?
            .map(lock_of);
        match lock_step(current.as_ref(), editor, request) {
            LockStep::Conflict => {
                return Ok(LockOutcome::Conflict(current.filter(|c| c.live)));
            }
            LockStep::Delete => {
                sqlx::query("DELETE FROM storage.editor_locks WHERE file_id = $1")
                    .bind(file_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(err)?;
            }
            LockStep::Write(lock_id) => {
                // A renewal keeps who opened the document and since when.
                sqlx::query(
                    "INSERT INTO storage.editor_locks AS l
                            (file_id, lock_id, editor, user_id, expires_at)
                     VALUES ($1, $2, $3, $4, clock_timestamp() + make_interval(secs => $5))
                     ON CONFLICT (file_id) DO UPDATE SET
                            lock_id      = EXCLUDED.lock_id,
                            editor       = EXCLUDED.editor,
                            user_id      = CASE WHEN l.editor = EXCLUDED.editor
                                                 AND l.lock_id = EXCLUDED.lock_id
                                                THEN l.user_id ELSE EXCLUDED.user_id END,
                            acquired_at  = CASE WHEN l.editor = EXCLUDED.editor
                                                 AND l.lock_id = EXCLUDED.lock_id
                                                THEN l.acquired_at ELSE clock_timestamp() END,
                            refreshed_at = clock_timestamp(),
                            expires_at   = EXCLUDED.expires_at",
                )
                .bind(file_id)
                .bind(lock_id)
                .bind(editor)
                .bind(user_id)
                .bind(ttl_secs as f64)
                .execute(&mut *tx)
                .await
                .map_err(err)?;
            }
        }
        tx.commit().await.map_err(err)?;
        Ok(LockOutcome::Granted)
    }

    async fn current(&self, file_id: Uuid) -> Result<Option<EditorLock>, DomainError> {
        Ok(sqlx::query_as::<_, LockRow>(LOCK_COLUMNS)
            .bind(file_id)
            .fetch_optional(self.pool.as_ref())
            .await
            .map_err(|e| map_err("EditorLock", "read", e))?
            .map(lock_of)
            .filter(|l| l.live))
    }

    async fn purge_expired(&self, older_than_secs: u64) -> Result<u64, DomainError> {
        // Rows of every tenant, and nothing but a delete of dead ones:
        // what `platform_scope` is for.
        tenant_context::platform_scope(async {
            sqlx::query(
                "DELETE FROM storage.editor_locks
                  WHERE expires_at < clock_timestamp() - make_interval(secs => $1)",
            )
            .bind(older_than_secs as f64)
            .execute(self.pool.as_ref())
            .await
            .map(|r| r.rows_affected())
            .map_err(|e| map_err("EditorLock", "purge", e))
        })
        .await
    }
}

pub struct OfficeSettingsPgRepository {
    pool: Arc<PgPool>,
}

impl OfficeSettingsPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl OfficeSettingsStorePort for OfficeSettingsPgRepository {
    async fn get(&self) -> Result<Option<StoredOfficeChoice>, DomainError> {
        type Row = (
            bool,
            Option<Vec<String>>,
            Option<String>,
            String,
            Option<Uuid>,
            DateTime<Utc>,
        );
        let row: Option<Row> = sqlx::query_as(
            "SELECT enabled, allowed_editors, default_editor, new_documents,
                    updated_by, updated_at
               FROM storage.tenant_office_settings
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| map_err("OfficeSettings", "read", e))?;
        Ok(row.map(
            |(enabled, allowed_editors, default_editor, new_documents, updated_by, updated_at)| {
                StoredOfficeChoice {
                    choice: OfficeChoice {
                        enabled,
                        allowed_editors,
                        default_editor,
                        // The column's CHECK admits nothing else.
                        new_documents: NewDocumentFormat::parse(&new_documents).unwrap_or_default(),
                    },
                    updated_by,
                    updated_at,
                }
            },
        ))
    }

    async fn set(&self, choice: &OfficeChoice, updated_by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO storage.tenant_office_settings
                    (enabled, allowed_editors, default_editor, new_documents, updated_by)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled         = EXCLUDED.enabled,
                    allowed_editors = EXCLUDED.allowed_editors,
                    default_editor  = EXCLUDED.default_editor,
                    new_documents   = EXCLUDED.new_documents,
                    updated_by      = EXCLUDED.updated_by,
                    updated_at      = now()",
        )
        .bind(choice.enabled)
        .bind(&choice.allowed_editors)
        .bind(&choice.default_editor)
        .bind(choice.new_documents.as_str())
        .bind(updated_by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| map_err("OfficeSettings", "write", e))
    }
}

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! What a lock promises, against the statements that would break it.
    //! The rules themselves are unit-tested on `lock_step`; here it is the
    //! database's clock, its row locks, and the one write path every
    //! upload, sync client and restore goes through.
    //!
    //! Outside any tenant scope the statements run as the default tenant.
    //! Tenant isolation of both tables is pinned by the multi-tenant gate
    //! (`tests/multitenant/`), which connects as the role the policies
    //! bind.
    use std::time::Duration;

    use moka::sync::Cache;
    use sqlx::postgres::PgPoolOptions;

    use super::*;
    use crate::application::ports::storage_ports::{ContentGuard, FileWritePort};
    use crate::common::errors::ErrorKind;
    use crate::domain::repositories::folder_repository::FolderRepository;
    use crate::infrastructure::repositories::pg::file_blob_write_repository::FileBlobWriteRepository;
    use crate::infrastructure::repositories::pg::folder_db_repository::FolderDbRepository;
    use crate::infrastructure::repositories::pg::transaction_utils::retry_on_deadlock;
    use crate::infrastructure::services::blob_handler::BlobHandler;
    use crate::integration_test_support::{ensure_clean_test_db, seeded_drive, test_db_url};

    const TTL: u64 = 1800;

    struct World {
        pool: Arc<PgPool>,
        locks: EditorLockPgRepository,
        files: Arc<FileBlobWriteRepository>,
        folders: FolderDbRepository,
        user: Uuid,
        folder: Uuid,
        file: Uuid,
    }

    impl World {
        /// One folder with one file per test. A failed assertion skips the
        /// cleanup, so an earlier run's go first.
        async fn new(tag: &str) -> Self {
            let pool = PgPoolOptions::new()
                .max_connections(4)
                .connect(&test_db_url())
                .await
                .expect("connect to test DB — run tests/common/spawn-db.sh first");
            ensure_clean_test_db(&pool).await;
            let (user, drive, root) = seeded_drive(&pool).await;
            let name = format!("rust-test-editor-lock-{tag}");
            retry_on_deadlock("test.clear", || {
                sqlx::query("DELETE FROM storage.folders WHERE name = $1 AND drive_id = $2")
                    .bind(&name)
                    .bind(drive)
                    .execute(&pool)
            })
            .await
            .expect("clear fixture");
            let folder: Uuid = retry_on_deadlock("test.folder", || {
                sqlx::query_scalar(
                    "INSERT INTO storage.folders
                         (name, parent_id, drive_id, created_by, updated_by)
                     VALUES ($1, $2, $3, $4, $4) RETURNING id",
                )
                .bind(&name)
                .bind(root)
                .bind(drive)
                .bind(user)
                .fetch_one(&pool)
            })
            .await
            .expect("seed folder");
            let file: Uuid = retry_on_deadlock("test.file", || {
                sqlx::query_scalar(
                    "INSERT INTO storage.files
                         (name, folder_id, drive_id, blob_hash, size, mime_type,
                          created_by, updated_by, content_modified_by)
                     VALUES ('open.odt', $1, $2, $3, 3, 'text/plain', $4, $4, $4)
                     RETURNING id",
                )
                .bind(folder)
                .bind(drive)
                .bind("a".repeat(64))
                .bind(user)
                .fetch_one(&pool)
            })
            .await
            .expect("seed file");
            let pool = Arc::new(pool);
            Self {
                locks: EditorLockPgRepository::new(pool.clone()),
                files: Arc::new(FileBlobWriteRepository::new(
                    pool.clone(),
                    Arc::new(BlobHandler::new_stub()),
                    Cache::builder().max_capacity(8).build(),
                )),
                folders: FolderDbRepository::new(pool.clone()),
                pool,
                user,
                folder,
                file,
            }
        }

        async fn ask(&self, editor: &str, request: LockRequest<'_>) -> LockOutcome {
            self.locks
                .apply(self.file, editor, self.user, request, TTL)
                .await
                .expect("lock request")
        }

        async fn lapse(&self) {
            sqlx::query(
                "UPDATE storage.editor_locks
                    SET expires_at = clock_timestamp() - interval '1 second'
                  WHERE file_id = $1",
            )
            .bind(self.file)
            .execute(self.pool.as_ref())
            .await
            .expect("let the lock run out");
        }

        async fn write(&self, hash: char, guard: ContentGuard<'_>) -> Result<(), ErrorKind> {
            self.files
                .update_file_content_with_blob(
                    &self.file.to_string(),
                    &hash.to_string().repeat(64),
                    4,
                    None,
                    self.user,
                    guard,
                )
                .await
                .map(|_| ())
                .map_err(|e| e.kind)
        }

        /// First letter of the content's hash, and how many old versions.
        async fn content(&self) -> (char, i64) {
            let (hash, versions): (String, i64) = sqlx::query_as(
                "SELECT f.blob_hash,
                        (SELECT COUNT(*) FROM storage.file_versions v WHERE v.file_id = f.id)
                   FROM storage.files f WHERE f.id = $1 AND NOT f.is_trashed",
            )
            .bind(self.file)
            .fetch_one(self.pool.as_ref())
            .await
            .expect("read file");
            (hash.chars().next().unwrap(), versions)
        }

        async fn done(self) {
            retry_on_deadlock("test.cleanup", || {
                sqlx::query("DELETE FROM storage.folders WHERE id = $1")
                    .bind(self.folder)
                    .execute(self.pool.as_ref())
            })
            .await
            .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn a_lock_lasts_until_it_runs_out_or_is_released() {
        let w = World::new("life").await;
        assert_eq!(w.locks.current(w.file).await.unwrap(), None);
        assert_eq!(
            w.ask("collabora", LockRequest::Renew("x")).await,
            LockOutcome::Conflict(None)
        );

        w.ask("collabora", LockRequest::Acquire("x")).await;
        let held = w.locks.current(w.file).await.unwrap().expect("held");
        assert_eq!((held.lock_id.as_str(), held.live), ("x", true));
        assert_eq!((held.editor.as_str(), held.user_id), ("collabora", w.user));
        let LockOutcome::Conflict(Some(seen)) = w.ask("other", LockRequest::Acquire("x")).await
        else {
            panic!("a second editor took a held file");
        };
        assert_eq!(seen.editor, "collabora");

        // Run out: it binds nobody, and its own editor can still renew it.
        w.lapse().await;
        assert_eq!(w.locks.current(w.file).await.unwrap(), None);
        assert_eq!(
            w.ask("collabora", LockRequest::Renew("x")).await,
            LockOutcome::Granted
        );
        assert!(w.locks.current(w.file).await.unwrap().is_some());

        assert_eq!(
            w.ask("collabora", LockRequest::Release("x")).await,
            LockOutcome::Granted
        );
        assert_eq!(w.locks.current(w.file).await.unwrap(), None);

        let gone = w
            .locks
            .apply(
                Uuid::new_v4(),
                "collabora",
                w.user,
                LockRequest::Acquire("x"),
                TTL,
            )
            .await;
        assert_eq!(gone.unwrap_err().kind, ErrorKind::NotFound);
        w.done().await;
    }

    /// Before M4 an upload or a sync client could replace a document while
    /// people were typing in it, and the editor's next save then took the
    /// upload away again.
    #[tokio::test]
    async fn a_file_open_in_an_editor_changes_only_through_that_editor() {
        let w = World::new("writes").await;
        w.ask("collabora", LockRequest::Acquire("x")).await;

        for (guard, what) in [
            (ContentGuard::default(), "an upload"),
            (ContentGuard::expecting(Some("nothing like it")), "a PATCH"),
            (ContentGuard::under_editor_lock("y"), "another editor"),
        ] {
            assert_eq!(
                w.write('b', guard).await,
                Err(ErrorKind::FileLocked),
                "{what}"
            );
        }
        let id = w.file.to_string();
        let trashed = w.files.move_to_trash(&id, w.user).await;
        assert_eq!(trashed.unwrap_err().kind, ErrorKind::FileLocked);
        let deleted = w.files.delete_file(&id).await;
        assert_eq!(deleted.unwrap_err().kind, ErrorKind::FileLocked);
        // Nor with the folder it is in. ONLYOFFICE saves once the last
        // person has left: hours of work would have nowhere to go.
        let folder = w.folder.to_string();
        let trashed = w.folders.move_to_trash(&folder, w.user).await;
        assert_eq!(trashed.unwrap_err().kind, ErrorKind::FileLocked);
        let deleted = w.folders.delete_folder(&folder).await;
        assert_eq!(deleted.unwrap_err().kind, ErrorKind::FileLocked);
        assert_eq!(
            w.content().await,
            ('a', 0),
            "a refused write changed the file"
        );

        let mine = ContentGuard::under_editor_lock("x");
        assert_eq!(w.write('c', mine).await, Ok(()));
        assert_eq!(w.content().await.0, 'c');

        // A lock that ran out protects nobody, and a save under it no
        // longer counts as its editor's (the service renews it first).
        w.lapse().await;
        assert_eq!(w.write('d', mine).await, Err(ErrorKind::FileLocked));
        assert_eq!(w.write('d', ContentGuard::default()).await, Ok(()));
        assert_eq!(w.content().await.0, 'd');
        w.folders.move_to_trash(&folder, w.user).await.unwrap();
        w.done().await;
    }

    /// What becomes of `change` when it starts first and waits for the
    /// file's row while an editor takes its lock.
    async fn while_an_editor_opens<T: Send + 'static>(
        w: &World,
        change: impl Future<Output = Result<T, DomainError>> + Send + 'static,
    ) -> Option<ErrorKind> {
        let mut opening = w.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM storage.files WHERE id = $1 FOR NO KEY UPDATE")
            .bind(w.file)
            .execute(&mut *opening)
            .await
            .unwrap();
        let editor: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *opening)
            .await
            .unwrap();
        let change = tokio::spawn(change);
        // Until the change is really queued behind this transaction.
        let mut waiting = false;
        for _ in 0..100 {
            waiting = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                 WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(editor)
            .fetch_one(w.pool.as_ref())
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(waiting, "the change never reached the file's row");
        sqlx::query(
            "INSERT INTO storage.editor_locks (file_id, lock_id, editor, user_id, expires_at)
             VALUES ($1, 'x', 'collabora', $2, clock_timestamp() + interval '1 hour')",
        )
        .bind(w.file)
        .bind(w.user)
        .execute(&mut *opening)
        .await
        .unwrap();
        opening.commit().await.unwrap();
        change.await.unwrap().err().map(|e| e.kind)
    }

    /// The write's own snapshot is older than the lock, so a plain subquery
    /// would let it through; `storage.live_editor_lock` is VOLATILE for
    /// exactly this case.
    #[tokio::test]
    async fn a_write_already_waiting_sees_a_lock_taken_meanwhile() {
        let w = World::new("race").await;
        let (files, file, user) = (w.files.clone(), w.file.to_string(), w.user);
        let refused = while_an_editor_opens(&w, async move {
            files
                .update_file_content_with_blob(
                    &file,
                    &"b".repeat(64),
                    4,
                    None,
                    user,
                    ContentGuard::default(),
                )
                .await
        });
        assert_eq!(refused.await, Some(ErrorKind::FileLocked));
        assert_eq!(w.content().await, ('a', 0));
        w.done().await;
    }

    /// Found in review: whether the document is open was asked first and the
    /// rows were locked after, so someone who opened it in between kept
    /// typing into a file that had gone to the trash with its folder.
    #[tokio::test]
    async fn a_removal_already_waiting_sees_a_lock_taken_meanwhile() {
        for (tag, folder, forever) in [
            ("race-trash", false, false),
            ("race-delete", false, true),
            ("race-folder", true, false),
            ("race-folder-delete", true, true),
        ] {
            let w = World::new(tag).await;
            let (files, folders) = (w.files.clone(), FolderDbRepository::new(w.pool.clone()));
            let (file, dir, user) = (w.file.to_string(), w.folder.to_string(), w.user);
            let refused = while_an_editor_opens(&w, async move {
                match (folder, forever) {
                    (false, false) => files.move_to_trash(&file, user).await,
                    (false, true) => files.delete_file(&file).await,
                    (true, false) => folders.move_to_trash(&dir, user).await,
                    (true, true) => folders.delete_folder(&dir).await,
                }
            });
            assert_eq!(refused.await, Some(ErrorKind::FileLocked), "{tag}");
            assert_eq!(w.content().await, ('a', 0), "{tag}");
            w.done().await;
        }
    }

    /// The other way round: the document went to the trash while its editor
    /// was starting.
    #[tokio::test]
    async fn a_file_in_the_trash_is_not_locked() {
        let w = World::new("trashed").await;
        let id = w.file.to_string();
        w.files.move_to_trash(&id, w.user).await.unwrap();
        let refused = w
            .locks
            .apply(w.file, "collabora", w.user, LockRequest::Acquire("x"), TTL)
            .await;
        assert_eq!(refused.unwrap_err().kind, ErrorKind::NotFound);
        w.done().await;
    }

    #[tokio::test]
    async fn the_sweep_takes_only_what_ran_out_long_ago() {
        let w = World::new("sweep").await;
        w.ask("collabora", LockRequest::Acquire("x")).await;
        w.locks.purge_expired(3600).await.unwrap();
        assert!(w.locks.current(w.file).await.unwrap().is_some());

        let rows = async || -> i64 {
            sqlx::query_scalar("SELECT COUNT(*) FROM storage.editor_locks WHERE file_id = $1")
                .bind(w.file)
                .fetch_one(w.pool.as_ref())
                .await
                .unwrap()
        };
        // Just run out: kept, its editor may still come back.
        w.lapse().await;
        w.locks.purge_expired(3600).await.unwrap();
        assert_eq!(rows().await, 1);
        // Long ago. The sweep takes every test's rows, so not "all that ran
        // out": another test has just let one lapse and goes on with it.
        sqlx::query(
            "UPDATE storage.editor_locks
                SET expires_at = clock_timestamp() - interval '2 hours' WHERE file_id = $1",
        )
        .bind(w.file)
        .execute(w.pool.as_ref())
        .await
        .unwrap();
        w.locks.purge_expired(3600).await.unwrap();
        assert_eq!(rows().await, 0);
        w.done().await;
    }

    /// Only this test writes the table. It leaves no row, which is what
    /// "the server's default" reads as.
    #[tokio::test]
    async fn an_organizations_choice_round_trips() {
        let pool = Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        );
        let clear = async || {
            sqlx::query("DELETE FROM storage.tenant_office_settings")
                .execute(pool.as_ref())
                .await
                .unwrap()
        };
        clear().await;
        let repo = OfficeSettingsPgRepository::new(pool.clone());
        assert_eq!(repo.get().await.unwrap(), None);
        let who = Uuid::from_u128(0x000f_f1ce);
        for choice in [
            OfficeChoice {
                enabled: true,
                allowed_editors: Some(vec!["onlyoffice".into(), "collabora".into()]),
                default_editor: Some("onlyoffice".into()),
                new_documents: NewDocumentFormat::Microsoft,
            },
            OfficeChoice {
                enabled: false,
                allowed_editors: None,
                default_editor: None,
                new_documents: NewDocumentFormat::OpenDocument,
            },
        ] {
            repo.set(&choice, who).await.unwrap();
            let stored = repo.get().await.unwrap().unwrap();
            assert_eq!(stored.choice, choice);
            assert_eq!(stored.updated_by, Some(who));
        }
        clear().await;
    }
}
