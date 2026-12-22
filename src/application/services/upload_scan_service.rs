//! The upload virus scan (M3 phase C): the gate every door's new bytes
//! pass between "stored in the chunk store" and "a file's content".
//!
//! **When it scans.** Only when the server has a scanner
//! (`OXICLOUD_ANTIVIRUS_SCANNER`) AND the organization turned scanning on
//! (`TenantSwitchService`, on by default on a single-tenant install, off
//! for a new organization on a multi-tenant one). Otherwise
//! [`UploadScanService::admit`] admits without reading anything.
//!
//! **What it decides.** Called with the one uncommitted reference an
//! ingest holds:
//!
//! * clean → `Ok`; the caller commits the content as usual. Content larger
//!   than `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE` is published after its first
//!   part passed, and recorded as partly scanned (OpenCloud's `partial`).
//! * infected → `Err(ContentQuarantined)` (403): the reference now belongs
//!   to a held item in `storage.quarantined_uploads`, for the
//!   organization's administrators to release or delete. Nothing reached
//!   any file, so no read door ever serves it.
//! * not scannable (scanner down, timeout, nonsense) → `Err(ScannerUnavailable)`
//!   (503 + `Retry-After`): the reference is given back, nothing is stored,
//!   and the client still has its file.
//!
//! On `Err` the caller must NOT release the reference again.
//!
//! **What it skips.** Content an administrator released before in this
//! organization (the release is an allow decision for those exact bytes),
//! and empty content. Content the caller already owns (instant upload,
//! copy, version restore) never comes here: no new bytes.
//!
//! Design: `docs/architecture/virus-scanning.md`.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::application::ports::antivirus_ports::{
    Held, NewQuarantineItem, PartlyScannedFile, QuarantineDeliveryPort, QuarantineItem,
    QuarantinePort, QuarantineState, ScanContext, ScanFailure, ScanFailureKind, ScanSourcePort,
    ScanVerdict, UploadTarget, VirusScannerPort,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::file_ports::StoredBlob;
use crate::application::services::tenant_switch_service::TenantSwitchService;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;

/// How a gate call admitted content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// No scanner on the server, scanning off for the organization, or
    /// nothing to scan.
    NotRequired,
    /// An administrator released these exact bytes before.
    PreviouslyReleased,
    /// Scanned to the end: clean.
    Clean,
    /// Larger than the scan limit; its first part was clean.
    PartlyClean,
}

/// Scanner settings the gate needs (from `AntivirusConfig`).
#[derive(Debug, Clone, Copy)]
pub struct ScanLimits {
    pub timeout: Duration,
    /// `0` = whole files.
    pub max_scan_size: u64,
    pub workers: usize,
}

pub struct UploadScanService {
    scanner: Option<Arc<dyn VirusScannerPort>>,
    switch: Arc<TenantSwitchService>,
    quarantine: Arc<dyn QuarantinePort>,
    source: Arc<dyn ScanSourcePort>,
    workers: Arc<Semaphore>,
    limits: ScanLimits,
}

/// A page of the quarantine, for administrators.
pub const MAX_PAGE: i64 = 200;

impl UploadScanService {
    pub fn new(
        scanner: Option<Arc<dyn VirusScannerPort>>,
        switch: Arc<TenantSwitchService>,
        quarantine: Arc<dyn QuarantinePort>,
        source: Arc<dyn ScanSourcePort>,
        limits: ScanLimits,
    ) -> Self {
        Self {
            scanner,
            switch,
            quarantine,
            source,
            workers: Arc::new(Semaphore::new(limits.workers.max(1))),
            limits,
        }
    }

    /// The organization's switch (the admin endpoint reads and sets it
    /// through the same instance, so a change applies here at once).
    pub fn switch(&self) -> &Arc<TenantSwitchService> {
        &self.switch
    }

    /// Whether the current organization's uploads are scanned now. For a
    /// door that must route bytes differently when they are (external
    /// mounts). A failure to read the switch counts as yes: the scan then
    /// decides, and refuses rather than pass unscanned bytes.
    pub async fn is_required(&self) -> bool {
        self.scanner.is_some() && self.switch.effective().await.unwrap_or(true)
    }

    /// The gate. See the module docs for what each outcome does with the
    /// caller's reference; on `Err` it is no longer the caller's.
    pub async fn admit(
        &self,
        blob: &StoredBlob,
        context: &ScanContext,
    ) -> Result<Admission, DomainError> {
        let Some(scanner) = &self.scanner else {
            return Ok(Admission::NotRequired);
        };
        if blob.size == 0 {
            return Ok(Admission::NotRequired);
        }
        // A failure to read the switch must not publish unscanned bytes
        // for an organization that may well have scanning on.
        let required = match self.switch.effective().await {
            Ok(required) => required,
            Err(e) => {
                return Err(self
                    .refuse_unscanned(
                        blob,
                        context,
                        ScanFailure::new(ScanFailureKind::Protocol, format!("switch: {e}")),
                    )
                    .await);
            }
        };
        if !required {
            return Ok(Admission::NotRequired);
        }
        match self.quarantine.is_released(&blob.hash).await {
            Ok(true) => return Ok(Admission::PreviouslyReleased),
            Ok(false) => {}
            Err(e) => {
                return Err(self
                    .refuse_unscanned(
                        blob,
                        context,
                        ScanFailure::new(ScanFailureKind::Protocol, format!("allow list: {e}")),
                    )
                    .await);
            }
        }

        let scan_len = self.scan_len(blob.size);
        let partial = scan_len < blob.size;
        let verdict = match tokio::time::timeout(
            self.limits.timeout,
            self.scan_head(scanner.as_ref(), &blob.hash, scan_len),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(ScanFailure::new(
                ScanFailureKind::Timeout,
                format!("no verdict within {} s", self.limits.timeout.as_secs()),
            )),
        };

        match verdict {
            Ok(ScanVerdict::Clean) if partial => {
                // Published either way (the decision was `partial`); the
                // record is what lets an administrator find it.
                if let Err(e) = self
                    .quarantine
                    .record_partial(&blob.hash, scan_len, blob.size, scanner.name())
                    .await
                {
                    tracing::error!(
                        target: "oxicloud::antivirus",
                        hash = %short(&blob.hash),
                        "content published after a partial scan, but the record of it failed: {e}",
                    );
                }
                tracing::info!(
                    target: "oxicloud::antivirus",
                    door = context.door.as_str(),
                    size = blob.size,
                    scanned = scan_len,
                    "upload larger than the scan limit: its first part was clean",
                );
                Ok(Admission::PartlyClean)
            }
            Ok(ScanVerdict::Clean) => Ok(Admission::Clean),
            Ok(ScanVerdict::Infected { threat }) => Err(self
                .hold(blob, context, threat, scanner.name(), partial)
                .await),
            Err(failure) => Err(self.refuse_unscanned(blob, context, failure).await),
        }
    }

    /// How many leading bytes of `size` are scanned (`0` = whole files).
    fn scan_len(&self, size: u64) -> u64 {
        match self.limits.max_scan_size {
            0 => size,
            max => size.min(max),
        }
    }

    async fn scan_head(
        &self,
        scanner: &dyn VirusScannerPort,
        hash: &str,
        len: u64,
    ) -> Result<ScanVerdict, ScanFailure> {
        // Waiting for a worker counts against the same timeout: a backlog
        // refuses uploads (503) instead of holding them open forever.
        let _permit = self
            .workers
            .acquire()
            .await
            .map_err(|_| ScanFailure::new(ScanFailureKind::Protocol, "scan workers closed"))?;
        let body = self
            .source
            .open_head(hash, len)
            .await
            .map_err(|e| ScanFailure::new(ScanFailureKind::ContentUnreadable, e.to_string()))?;
        scanner.scan(body, len).await
    }

    /// Infected: hand the reference to a held item (or give it back when
    /// the same upload is already held) and build the refusal.
    async fn hold(
        &self,
        blob: &StoredBlob,
        context: &ScanContext,
        threat: String,
        scanner: &'static str,
        partial: bool,
    ) -> DomainError {
        let item = NewQuarantineItem {
            blob_hash: blob.hash.clone(),
            size: blob.size,
            context: context.clone(),
            threat: threat.clone(),
            scanner,
            partial,
        };
        let (quarantine_id, attempts) = match self.quarantine.hold(item).await {
            Ok(Held::New { id }) => (Some(id), 1),
            Ok(Held::Repeat { id, attempts }) => {
                self.source.release(&blob.hash).await;
                (Some(id), attempts)
            }
            Err(e) => {
                // Refused all the same: infected bytes are never published
                // because the record of them failed.
                tracing::error!(
                    target: "oxicloud::antivirus",
                    hash = %short(&blob.hash),
                    "infected upload refused, but it could not be held for review: {e}",
                );
                self.source.release(&blob.hash).await;
                (None, 0)
            }
        };
        tracing::info!(
            target: "audit",
            event = "antivirus.upload_quarantined",
            reason = "infected",
            tenant_id = ?tenant_context::current().map(|t| t.0),
            uploader_id = ?context.uploader,
            door = context.door.as_str(),
            target_kind = context.target.kind(),
            target_id = ?context.target.id(),
            threat = %threat,
            scanner,
            partial,
            quarantine_id = ?quarantine_id,
            attempts,
            hash = %short(&blob.hash),
            "👮🏻‍♂️ upload refused: the virus scanner found {threat}; held for the organization's administrators",
        );
        DomainError::content_quarantined(format!(
            "Virus {threat} was found in the file. The upload was refused and kept for your administrators to review."
        ))
    }

    /// Not scannable: give the reference back and build the refusal.
    async fn refuse_unscanned(
        &self,
        blob: &StoredBlob,
        context: &ScanContext,
        failure: ScanFailure,
    ) -> DomainError {
        self.source.release(&blob.hash).await;
        let reason = failure.kind.reason();
        tracing::info!(
            target: "audit",
            event = "antivirus.upload_refused",
            reason,
            tenant_id = ?tenant_context::current().map(|t| t.0),
            uploader_id = ?context.uploader,
            door = context.door.as_str(),
            hash = %short(&blob.hash),
            "👮🏻‍♂️ upload refused: its content could not be scanned ({reason}); nothing was stored",
        );
        if failure.kind == ScanFailureKind::StreamLimit {
            tracing::error!(
                target: "oxicloud::antivirus",
                "clamd refused a {} byte scan as larger than its StreamMaxLength: raise \
                 StreamMaxLength in clamd.conf or lower OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE \
                 (uploads this large are refused until then)",
                self.scan_len(blob.size),
            );
        } else {
            tracing::warn!(
                target: "oxicloud::antivirus",
                reason,
                "virus scan failed: {}",
                failure.detail,
            );
        }
        DomainError::scanner_unavailable(
            "The file could not be checked for viruses right now and was not stored. Try again shortly.",
        )
    }

    // ── a tenant's administrators ────────────────────────────────────

    /// The caller's organization's quarantine, newest first.
    pub async fn list_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        state: Option<QuarantineState>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<QuarantineItem>, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.quarantine
            .list(state, limit.clamp(1, MAX_PAGE), offset.max(0))
            .await
    }

    /// Release a held upload: deliver it where it was going, as the user
    /// it was going as (a new file is renamed on a clash, never replacing
    /// anything; an existing file gets it as a new version), and allow
    /// these exact bytes in the organization from now on. A delivery that
    /// fails (the folder is gone, the user lost access, no room) leaves
    /// the item held and says why.
    pub async fn release_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        delivery: &dyn QuarantineDeliveryPort,
        id: Uuid,
    ) -> Result<QuarantineItem, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let Some(item) = self.quarantine.claim_release(id, caller_id).await? else {
            return Err(DomainError::not_found("QuarantinedUpload", id.to_string()));
        };

        let delivered = match (item.target, item.deliver_as) {
            (UploadTarget::Elsewhere, _) | (_, None) => Ok(None),
            (target, Some(as_user)) => {
                // The delivered file takes a reference of its own; the
                // item keeps its own until the release is recorded.
                match self.source.add_reference(&item.blob_hash).await {
                    Err(e) => Err(e),
                    Ok(()) => match target {
                        UploadTarget::Folder(folder) => delivery
                            .deliver_new_file(
                                as_user,
                                folder,
                                item.file_name.clone(),
                                item.content_type.clone(),
                                item.blob_hash.clone(),
                                item.size,
                            )
                            .await
                            .map(Some),
                        UploadTarget::File(file_id) => delivery
                            .deliver_new_version(
                                as_user,
                                file_id,
                                item.blob_hash.clone(),
                                item.size,
                            )
                            .await
                            .map(Some),
                        UploadTarget::Elsewhere => Ok(None),
                    },
                }
            }
        };

        let file_id = match delivered {
            Ok(file_id) => file_id,
            Err(e) => {
                if let Err(unclaim) = self.quarantine.unclaim(id).await {
                    tracing::error!(
                        target: "oxicloud::antivirus",
                        quarantine_id = %id,
                        "a failed release could not be put back to held (it is retried after a while): {unclaim}",
                    );
                }
                tracing::info!(
                    target: "audit",
                    event = "antivirus.quarantine_release_failed",
                    reason = delivery_failure_reason(&e),
                    caller_id = %caller_id,
                    quarantine_id = %id,
                    "quarantined upload not released: it could not be delivered; still held",
                );
                return Err(DomainError::new(
                    ErrorKind::Conflict,
                    "QuarantinedUpload",
                    format!(
                        "The file could not be delivered ({}); it stays in quarantine. Release it again once that is fixed, or delete it.",
                        delivery_failure_reason(&e)
                    ),
                ));
            }
        };

        self.quarantine
            .mark_released(id, caller_id, file_id)
            .await?;
        // The item's own reference: the delivered file holds one of its own.
        self.source.release(&item.blob_hash).await;
        tracing::info!(
            target: "audit",
            event = "antivirus.quarantine_released",
            caller_id = %caller_id,
            quarantine_id = %id,
            uploader_id = ?item.uploader_id,
            threat = %item.threat,
            file_id = ?file_id,
            "quarantined upload released by an administrator; these bytes are now allowed",
        );
        Ok(QuarantineItem {
            state: QuarantineState::Released,
            decided_by: Some(caller_id),
            released_file_id: file_id,
            ..item
        })
    }

    /// Delete a held upload: its content is given back to the store (the
    /// garbage collector removes it unless something else holds it).
    pub async fn delete_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        id: Uuid,
    ) -> Result<(), DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let Some(item) = self.quarantine.mark_deleted(id, caller_id).await? else {
            return Err(DomainError::not_found("QuarantinedUpload", id.to_string()));
        };
        self.source.release(&item.blob_hash).await;
        tracing::info!(
            target: "audit",
            event = "antivirus.quarantine_deleted",
            caller_id = %caller_id,
            quarantine_id = %id,
            uploader_id = ?item.uploader_id,
            threat = %item.threat,
            "quarantined upload deleted by an administrator",
        );
        Ok(())
    }

    /// Live files of the caller's organization whose content was only
    /// partly scanned.
    pub async fn list_partly_scanned_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<PartlyScannedFile>, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.quarantine
            .list_partly_scanned(limit.clamp(1, MAX_PAGE), offset.max(0))
            .await
    }
}

/// Stable `reason` key for a failed delivery.
fn delivery_failure_reason(e: &DomainError) -> &'static str {
    match e.kind {
        ErrorKind::NotFound => "target_gone",
        ErrorKind::AccessDenied => "no_permission",
        ErrorKind::QuotaExceeded => "no_room",
        ErrorKind::InvalidInput => "bad_name",
        _ => "delivery_failed",
    }
}

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(12)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::antivirus_ports::{
        MockQuarantineDeliveryPort, MockQuarantinePort, MockScanSourcePort, MockVirusScannerPort,
        UploadDoor,
    };
    use crate::application::ports::tenant_switch_ports::MockTenantSwitchPort;
    use crate::application::services::tenant_switch_service::TenantSwitchKind;
    use crate::domain::entities::tenant::TenantId;

    const HASH: &str = "4f2a0c4d9b1e7a3c5d6e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c";

    fn blob(size: u64) -> StoredBlob {
        StoredBlob {
            hash: HASH.to_string(),
            size,
            is_new_blob: true,
        }
    }

    fn context() -> ScanContext {
        ScanContext {
            door: UploadDoor::RestUpload,
            uploader: Some(Uuid::from_u128(7)),
            deliver_as: Some(Uuid::from_u128(7)),
            file_name: "report.pdf".into(),
            content_type: "application/pdf".into(),
            target: UploadTarget::Folder(Some(Uuid::from_u128(9))),
        }
    }

    fn switch(on: bool) -> Arc<TenantSwitchService> {
        let mut port = MockTenantSwitchPort::new();
        port.expect_get().returning(move || Ok(Some(on)));
        Arc::new(TenantSwitchService::new(
            TenantSwitchKind::Antivirus,
            Arc::new(port),
            true,
        ))
    }

    fn limits(max_scan_size: u64) -> ScanLimits {
        ScanLimits {
            timeout: Duration::from_secs(5),
            max_scan_size,
            workers: 2,
        }
    }

    fn scanner(verdict: Result<ScanVerdict, ScanFailure>, expect_len: u64) -> MockVirusScannerPort {
        let mut s = MockVirusScannerPort::new();
        s.expect_name().return_const("clamav");
        s.expect_scan()
            .times(1)
            .withf(move |_, len| *len == expect_len)
            .returning(move |_, _| verdict.clone());
        s
    }

    fn source(open_len: Option<u64>, releases: usize) -> MockScanSourcePort {
        let mut src = MockScanSourcePort::new();
        if let Some(n) = open_len {
            src.expect_open_head()
                .times(1)
                .withf(move |h, len| h == HASH && *len == n)
                .returning(|_, _| Ok(Box::pin(futures::stream::empty())));
        }
        src.expect_release().times(releases).return_const(());
        src
    }

    fn not_released(q: &mut MockQuarantinePort) {
        q.expect_is_released().returning(|_| Ok(false));
    }

    async fn in_tenant<F: std::future::Future>(f: F) -> F::Output {
        tenant_context::scope(TenantId(Uuid::from_u128(1)), f).await
    }

    /// No scanner on the server: nothing is read, nothing is asked, the
    /// upload goes through as before phase C.
    #[tokio::test]
    async fn a_server_without_a_scanner_admits_without_reading() {
        let svc = UploadScanService::new(
            None,
            switch(true),
            Arc::new(MockQuarantinePort::new()),
            Arc::new(source(None, 0)),
            limits(100),
        );
        let got = in_tenant(svc.admit(&blob(10), &context())).await;
        assert_eq!(got.unwrap(), Admission::NotRequired);
    }

    /// The organization has scanning off: its uploads are not sent to the
    /// scanner, even though the server has one.
    #[tokio::test]
    async fn an_organization_with_scanning_off_is_not_scanned() {
        let mut s = MockVirusScannerPort::new();
        s.expect_scan().times(0);
        let svc = UploadScanService::new(
            Some(Arc::new(s)),
            switch(false),
            Arc::new(MockQuarantinePort::new()),
            Arc::new(source(None, 0)),
            limits(100),
        );
        let got = in_tenant(svc.admit(&blob(10), &context())).await;
        assert_eq!(got.unwrap(), Admission::NotRequired);
    }

    #[tokio::test]
    async fn clean_content_is_admitted_and_keeps_its_reference() {
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        let svc = UploadScanService::new(
            Some(Arc::new(scanner(Ok(ScanVerdict::Clean), 10))),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(10), 0)),
            limits(100),
        );
        let got = in_tenant(svc.admit(&blob(10), &context())).await;
        assert_eq!(got.unwrap(), Admission::Clean);
    }

    /// Coleman's pick (2026-12-18): a file over the limit has its first
    /// 100 MB scanned and is then published, marked as partly scanned.
    #[tokio::test]
    async fn content_over_the_limit_is_scanned_up_to_it_and_recorded() {
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        q.expect_record_partial()
            .times(1)
            .withf(|h, scanned, size, scanner| {
                h == HASH && *scanned == 100 && *size == 250 && scanner == "clamav"
            })
            .returning(|_, _, _, _| Ok(()));
        let svc = UploadScanService::new(
            Some(Arc::new(scanner(Ok(ScanVerdict::Clean), 100))),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(100), 0)),
            limits(100),
        );
        let got = in_tenant(svc.admit(&blob(250), &context())).await;
        assert_eq!(got.unwrap(), Admission::PartlyClean);
    }

    /// Infected: refused with ContentQuarantined, and the reference is the
    /// held item's now (not released).
    #[tokio::test]
    async fn infected_content_is_held_and_refused() {
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        q.expect_hold()
            .times(1)
            .withf(|item| {
                item.threat == "Eicar-Signature"
                    && item.context.door == UploadDoor::RestUpload
                    && !item.partial
            })
            .returning(|_| {
                Ok(Held::New {
                    id: Uuid::from_u128(5),
                })
            });
        let svc = UploadScanService::new(
            Some(Arc::new(scanner(
                Ok(ScanVerdict::Infected {
                    threat: "Eicar-Signature".into(),
                }),
                10,
            ))),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(10), 0)),
            limits(100),
        );
        let err = in_tenant(svc.admit(&blob(10), &context()))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ContentQuarantined);
        assert!(err.message.contains("Eicar-Signature"), "{}", err.message);
    }

    /// A sync client sending the same infected file again: one held item,
    /// its count goes up, and the repeat's reference is given back.
    #[tokio::test]
    async fn a_repeated_infected_upload_gives_its_reference_back() {
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        q.expect_hold().times(1).returning(|_| {
            Ok(Held::Repeat {
                id: Uuid::from_u128(5),
                attempts: 3,
            })
        });
        let svc = UploadScanService::new(
            Some(Arc::new(scanner(
                Ok(ScanVerdict::Infected {
                    threat: "Eicar-Signature".into(),
                }),
                10,
            ))),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(10), 1)),
            limits(100),
        );
        let err = in_tenant(svc.admit(&blob(10), &context()))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ContentQuarantined);
    }

    /// Coleman's pick (2026-12-21): a scanner that is down refuses the
    /// upload (503) and nothing stays stored.
    #[tokio::test]
    async fn a_scanner_failure_refuses_and_gives_the_reference_back() {
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        let svc = UploadScanService::new(
            Some(Arc::new(scanner(
                Err(ScanFailure::new(ScanFailureKind::Unreachable, "refused")),
                10,
            ))),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(10), 1)),
            limits(100),
        );
        let err = in_tenant(svc.admit(&blob(10), &context()))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ScannerUnavailable);
    }

    /// A scanner that never answers is a refusal after the timeout, not a
    /// hung upload and not a pass.
    #[tokio::test]
    async fn a_scanner_that_never_answers_is_a_refusal() {
        struct Stuck;
        #[async_trait::async_trait]
        impl VirusScannerPort for Stuck {
            fn name(&self) -> &'static str {
                "icap"
            }
            async fn scan(
                &self,
                _body: crate::application::ports::antivirus_ports::ScanBody,
                _len: u64,
            ) -> Result<ScanVerdict, ScanFailure> {
                futures::future::pending().await
            }
        }
        let mut q = MockQuarantinePort::new();
        not_released(&mut q);
        let svc = UploadScanService::new(
            Some(Arc::new(Stuck)),
            switch(true),
            Arc::new(q),
            Arc::new(source(Some(10), 1)),
            ScanLimits {
                timeout: Duration::from_millis(50),
                max_scan_size: 0,
                workers: 1,
            },
        );
        let err = in_tenant(svc.admit(&blob(10), &context()))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::ScannerUnavailable);
    }

    /// Bytes an administrator released are not scanned again (the release
    /// is the organization's allow decision for them).
    #[tokio::test]
    async fn released_bytes_pass_without_a_scan() {
        let mut q = MockQuarantinePort::new();
        q.expect_is_released().returning(|_| Ok(true));
        let mut s = MockVirusScannerPort::new();
        s.expect_scan().times(0);
        let svc = UploadScanService::new(
            Some(Arc::new(s)),
            switch(true),
            Arc::new(q),
            Arc::new(source(None, 0)),
            limits(100),
        );
        let got = in_tenant(svc.admit(&blob(10), &context())).await;
        assert_eq!(got.unwrap(), Admission::PreviouslyReleased);
    }

    fn held_item(target: UploadTarget) -> QuarantineItem {
        QuarantineItem {
            id: Uuid::from_u128(5),
            blob_hash: HASH.into(),
            size: 10,
            file_name: "report.pdf".into(),
            content_type: "application/pdf".into(),
            door: "rest_upload".into(),
            uploader_id: Some(Uuid::from_u128(7)),
            deliver_as: Some(Uuid::from_u128(7)),
            target,
            threat: "Eicar-Signature".into(),
            scanner: "clamav".into(),
            partial: false,
            attempts: 1,
            quarantined_at: chrono::Utc::now(),
            last_seen_at: chrono::Utc::now(),
            state: QuarantineState::Releasing,
            decided_by: None,
            decided_at: None,
            released_file_id: None,
        }
    }

    struct Admin;
    impl AdminCallerPort for Admin {
        async fn admin_caller_flags(
            &self,
            _id: Uuid,
        ) -> Result<crate::domain::entities::user::UserFlags, DomainError> {
            Ok(crate::domain::entities::user::UserFlags {
                role: crate::domain::entities::user::UserRole::Admin,
                is_external: false,
                active: true,
                force_password_change: false,
                sessions_valid_from: None,
                revoked_session_ids: [].into(),
                tenant_id: crate::domain::entities::tenant::DEFAULT_TENANT_ID,
                membership_active: true,
            })
        }
    }

    /// A failed delivery leaves the item held (claim undone), gives the
    /// delivery's extra reference... to the delivery (which owns it), and
    /// never gives the item's own reference back.
    #[tokio::test]
    async fn a_release_that_cannot_deliver_stays_held() {
        let mut q = MockQuarantinePort::new();
        q.expect_claim_release()
            .returning(|_, _| Ok(Some(held_item(UploadTarget::Folder(None)))));
        q.expect_unclaim().times(1).returning(|_| Ok(()));
        q.expect_mark_released().times(0);
        let mut src = source(None, 0);
        src.expect_add_reference().times(1).returning(|_| Ok(()));
        let mut delivery = MockQuarantineDeliveryPort::new();
        delivery
            .expect_deliver_new_file()
            .returning(|_, _, _, _, _, _| Err(DomainError::not_found("Folder", "gone")));
        let svc =
            UploadScanService::new(None, switch(true), Arc::new(q), Arc::new(src), limits(100));
        let authz =
            crate::application::ports::authorization_ports::test_support::FakeEngine::granting(
                vec![],
            );
        let err = in_tenant(svc.release_with_perms(
            Uuid::from_u128(1),
            &Admin,
            &authz,
            &delivery,
            Uuid::from_u128(5),
        ))
        .await
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Conflict);
    }

    /// A delivered release records the new file and gives the item's own
    /// reference back (the file holds its own).
    #[tokio::test]
    async fn a_release_delivers_and_frees_the_items_reference() {
        let mut q = MockQuarantinePort::new();
        q.expect_claim_release()
            .returning(|_, _| Ok(Some(held_item(UploadTarget::File(Uuid::from_u128(8))))));
        q.expect_mark_released()
            .times(1)
            .withf(|_, _, file| *file == Some(Uuid::from_u128(8)))
            .returning(|_, _, _| Ok(()));
        let mut src = source(None, 1);
        src.expect_add_reference().times(1).returning(|_| Ok(()));
        let mut delivery = MockQuarantineDeliveryPort::new();
        delivery
            .expect_deliver_new_version()
            .times(1)
            .returning(|_, file_id, _, _| Ok(file_id));
        let svc =
            UploadScanService::new(None, switch(true), Arc::new(q), Arc::new(src), limits(100));
        let authz =
            crate::application::ports::authorization_ports::test_support::FakeEngine::granting(
                vec![],
            );
        let item = in_tenant(svc.release_with_perms(
            Uuid::from_u128(1),
            &Admin,
            &authz,
            &delivery,
            Uuid::from_u128(5),
        ))
        .await
        .unwrap();
        assert_eq!(item.state, QuarantineState::Released);
        assert_eq!(item.released_file_id, Some(Uuid::from_u128(8)));
    }
}
