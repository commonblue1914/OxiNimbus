//! The locks Office editors take on files (WOPI).
//!
//! An editor takes one lock for everyone working in a document. It is a
//! row in the database, so it survives a restart, and it binds more than
//! editors: while it is live no other door may replace the file
//! (`ContentGuard`, `storage.live_editor_lock`). The rules are
//! [`lock_step`](crate::application::ports::office_editor_ports::lock_step);
//! this service adds the lifetime and the sweep.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use crate::application::ports::office_editor_ports::{
    EditorLock, EditorLockStorePort, LockOutcome, LockRequest,
};
use crate::common::errors::DomainError;

/// How long a lock that ran out is remembered, so that the editor that let
/// it run out can still finish its save: as long as an access token lives.
const KEEP_EXPIRED: Duration = Duration::from_secs(24 * 3600);
const SWEEP_EVERY: Duration = Duration::from_secs(3600);

pub struct WopiLockService {
    store: Arc<dyn EditorLockStorePort>,
    ttl_secs: u64,
}

impl WopiLockService {
    pub fn new(store: Arc<dyn EditorLockStorePort>, ttl_secs: u64) -> Self {
        Self { store, ttl_secs }
    }

    /// Carry out what `editor` asks of the file's lock. The caller has
    /// checked that the person may do it.
    pub async fn apply(
        &self,
        file_id: Uuid,
        editor: &str,
        user_id: Uuid,
        request: LockRequest<'_>,
    ) -> Result<LockOutcome, DomainError> {
        self.store
            .apply(file_id, editor, user_id, request, self.ttl_secs)
            .await
    }

    /// The live lock on a file.
    pub async fn current(&self, file_id: Uuid) -> Result<Option<EditorLock>, DomainError> {
        self.store.current(file_id).await
    }

    /// Remove, now and then, the rows of editors that never came back.
    /// A file's row is reused by the next lock, so this is housekeeping
    /// and not part of the rules.
    pub fn start_cleanup_task(self: &Arc<Self>) {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SWEEP_EVERY);
            loop {
                interval.tick().await;
                if let Err(error) = service.store.purge_expired(KEEP_EXPIRED.as_secs()).await {
                    tracing::warn!(target: "oxicloud::wopi", %error, "Old editor locks not removed");
                }
            }
        });
    }
}
