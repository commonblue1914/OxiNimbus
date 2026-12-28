//! Background drainer for `storage.search_index_dirty` — the asynchronous
//! half of content indexing (see migration `20260701000000_content_search_index`).
//!
//! The statement triggers on `storage.files` only append "index me" requests
//! to the queue, taking zero locks on user write paths. This worker turns the
//! requests into Tantivy mutations: every `interval_ms` it drains a batch,
//! re-reads the CURRENT file state (the queue row is a hint, not a payload),
//! extracts text once per unique blob, applies one batched Tantivy commit and
//! only then deletes the processed queue rows.
//!
//! Correctness invariants:
//!   * At-least-once: queue rows are deleted AFTER the Tantivy commit. A
//!     crash in between re-processes the batch — harmless, upserts are
//!     idempotent (delete_term + add_document keyed by file_id).
//!   * Deletes are selected by exact id (`id = ANY(...)`), never by range —
//!     a transaction that began before our SELECT can commit a smaller id
//!     afterwards, and a range delete would discard it unprocessed.
//!   * Latest-op-wins per file within a batch; the authoritative state is
//!     re-fetched from `storage.files` at drain time anyway (a file trashed
//!     after its 'upsert' was queued simply turns into a delete).
//!   * Extraction is keyed by blob hash (content-addressed): N files sharing
//!     a blob cost ONE extraction, renames/moves cost zero re-extraction.
//!     Terminal outcomes (ok/empty/failed/too_large) are cached in
//!     `storage.blob_extracted_text`; transient blob-read errors store
//!     nothing so the next event retries.
//!
//! Resource budget: single worker, one extraction at a time (documents in a
//! helper process, `document_reader.rs`), single-threaded Tantivy writer —
//! the pipeline trickles along on the maintenance pool and never competes
//! with request latency. A document that crashes its helper or runs past
//! its deadline is recorded as failed and the worker goes on; when no
//! helper can be started, nothing is recorded and the file is queued again
//! with a backoff. A batch stops reading after [`BATCH_TIME`] and leaves
//! its other rows queued, so one tenant's slow documents cannot hold up the
//! others.
//!
//! Tenants (M3 phase A): the queue, the files and the extraction cache are
//! tenant-scoped tables, and blobs live in per-tenant namespaces. Each tick
//! finds the active tenants with queued rows (a platform-scope read of the
//! queue, pure SQL) and drains each one inside that tenant's scope, so every
//! row it reads or writes and every blob it opens is that tenant's alone,
//! and every document it indexes carries that tenant's id. Suspended
//! tenants are skipped, as the job scheduler skips them: their rows wait.
//! Single-tenant mode takes the same path with the default tenant.
//!
//! OCR (M3 phase B, optional): with `OXICLOUD_CONTENT_EXTRACTOR=tika` and
//! the tenant's switch on (`TenantSwitchService::effective`, read inside the
//! tenant's scope), files the built-in extractor cannot read go to an
//! Apache Tika server: images and legacy formats always, PDFs and office
//! documents only when the built-in extractor found no text in them. A
//! Tika verdict is cached under its own extractor version, so it never
//! hides behind, or is hidden by, the built-in one. Tika being down is
//! never recorded: the file is queued again with a backoff
//! (`not_before`), and a circuit breaker stops calling Tika for
//! [`TIKA_DOWN_PAUSE`] after a failure. Each batch makes at most
//! [`MAX_OCR_PER_BATCH`] Tika calls and leaves the rest of its rows in the
//! queue, so one tenant's backlog of scans cannot hold up the others.
//! When OCR comes on for a tenant, its existing files are queued once
//! (`queue_ocr_backfills`). Design: `docs/architecture/content-extraction.md`.
//!
//! Data protection (M3 phase D, optional): when the tenant has a DLP
//! policy on, every content this worker resolves also gets a verdict
//! (`DlpService::record`) under the policy's version, from the same text:
//! what the rules found, or "unreadable" when there is no text. A blob that
//! could not be READ gets no verdict (a read failure is not "no text") and
//! is queued again with a backoff, as for Tika. After a policy change the
//! tenant's existing files are re-checked by [`ContentIndexWorker::rescan_tick`]:
//! a walk by content hash from a stored cursor that evaluates the cached
//! text and queues only what was never extracted. Until a content has a
//! verdict for the current version, the policy refuses to let it out.
//! Design: `docs/architecture/data-loss-prevention.md`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::PgPool;
use tracing::{debug, error, info, instrument, warn};
use uuid::Uuid;

use crate::application::ports::tenant_switch_ports::switch_default_for_mode;
use crate::application::services::dlp_service::DlpService;
use crate::application::services::tenant_switch_service::TenantSwitchService;
use crate::common::tenant_context;
use crate::common::text::on_one_line;
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::dlp_detectors::{CompiledPolicy, Evaluation};
use crate::infrastructure::services::blob_handler::BlobHandler;
use crate::infrastructure::services::document_format;
use crate::infrastructure::services::search_index::breaker::Breaker;
use crate::infrastructure::services::search_index::document_reader::{DocumentReader, NotNow};
use crate::infrastructure::services::search_index::kept_text::KeptText;
use crate::infrastructure::services::search_index::tantivy_content_index::{
    EXTRACTOR_VERSION, IndexDocRecord, TIKA_EXTRACTOR_VERSION, TantivyContentIndex,
};
use crate::infrastructure::services::search_index::text_extractor::{self, ExtractedText};
use crate::infrastructure::services::search_index::tika_client::{TikaClient, TikaOutcome};

/// A drain error: database, or the tenant's OCR switch unreadable.
type DrainError = Box<dyn std::error::Error + Send + Sync>;

/// Queue rows drained per batch. Each row may cost a blob read + extraction,
/// so this is far smaller than the tree-etag drain batch.
const DRAIN_BATCH: i64 = 256;

/// Max batches per tick so a huge backlog (initial reseed) cannot monopolise
/// the maintenance connection within one tick.
const MAX_BATCHES_PER_TICK: u32 = 4;

/// Stored preview head per document (snippet source).
const PREVIEW_BYTES: usize = 16 * 1024;

/// Ticks between `blob_extracted_text` orphan sweeps (~1 h at the default
/// 1.5 s interval).
const ORPHAN_SWEEP_TICKS: u64 = 2400;

/// Backoff before the supervisor restarts the drain loop after an abnormal
/// exit (a panic). Long enough that a tight crash-loop can't busy-spin, short
/// enough that indexing resumes promptly.
const WORKER_RESTART_BACKOFF_SECS: u64 = 5;

/// Tika calls per batch. OCR takes seconds per page, so a batch stops
/// there and leaves its remaining rows queued: the next tenant gets its
/// turn within the same tick.
const MAX_OCR_PER_BATCH: usize = 8;

/// After Tika fails to answer, no file is sent to it for this long; files
/// that need it meanwhile are queued again with a backoff.
const TIKA_DOWN_PAUSE: Duration = Duration::from_secs(30);

/// Ticks between passes that queue a tenant's existing files for OCR
/// (~30 s at the default 1.5 s interval). The first tick runs one.
const OCR_BACKFILL_TICKS: u64 = 20;

/// Content hashes per DLP re-scan batch. Each may bring up to the
/// extraction cap of cached text (1 MiB), so this bounds the batch's
/// memory as much as its time.
const RESCAN_BATCH: i64 = 50;

/// DLP re-scan batches per tenant per tick.
const RESCAN_BATCHES_PER_TICK: u32 = 4;

/// How long a batch may go on reading documents. One may take half a
/// minute to fail, and a batch has up to [`DRAIN_BATCH`] of them; the rows
/// it does not get to stay queued.
const BATCH_TIME: Duration = Duration::from_secs(60);

/// A kept text as it is stored: the text, and what was written down about
/// whether it was cut.
///
/// Text read before that was written down says nothing (`NULL`). It is only
/// ever OCR text: the built-in extractor's rows are dropped when its version
/// changes, but reading everything through OCR again is too much to ask.
/// Such a text counts as cut from half the limit on. The limit was
/// reached by the raw text, white space and all, so one that was cut can
/// have come out well below it; one wrongly called cut is only kept inside
/// where data protection keeps unread files inside.
pub(crate) fn stored_text(text: String, cut_off: Option<bool>, max_text_bytes: usize) -> KeptText {
    KeptText {
        cut_off: cut_off.unwrap_or(text.len() >= max_text_bytes / 2),
        text,
    }
}

/// Retry delay after `attempts` failed tries: 5 s doubling, capped at one
/// hour (OpenCloud's postprocessing backoff, without its attempt limit:
/// an outage is not the file's fault).
fn retry_delay_secs(attempts: i32) -> i64 {
    let exp = attempts.clamp(0, 10) as u32;
    (5_i64 << exp).min(3600)
}

/// The OCR extractor of a server that runs one.
pub struct OcrExtractor {
    pub tika: TikaClient,
    /// Each tenant's switch, read inside its scope.
    pub setting: Arc<TenantSwitchService>,
}

pub struct ContentIndexWorker {
    maintenance_pool: Arc<PgPool>,
    dedup: Arc<BlobHandler>,
    index: Arc<TantivyContentIndex>,
    interval_ms: u64,
    max_extract_file_bytes: u64,
    max_text_bytes: usize,
    documents: DocumentReader,
    ocr: Option<OcrExtractor>,
    /// Data protection: verdicts and re-scans (`with_dlp`).
    dlp: Option<Arc<DlpService>>,
    tika_up: Breaker,
}

/// A cached extraction row.
#[derive(Debug, Clone)]
struct CachedText {
    text: Option<KeptText>,
    status: String,
    extractor: String,
}

/// What to do for one file's content.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    /// No extractor for it: indexed by name.
    Skip,
    /// A cached result decides.
    Cached(Option<KeptText>),
    /// Over the size limit: record that, index by name.
    TooLarge,
    /// The built-in extractor alone.
    Basic,
    /// The built-in extractor, then OCR if it found no text.
    BasicThenOcr,
    /// OCR alone.
    Ocr,
}

/// Decide what one file needs. `basic`: the built-in extractor reads its
/// format. `ocr`: its tenant has OCR on and the format is an OCR
/// candidate. Pure, so every branch is pinned by a unit test.
fn plan_for(basic: bool, ocr: bool, too_large: bool, cached: Option<&CachedText>) -> Plan {
    if !basic && !ocr {
        return Plan::Skip;
    }
    if let Some(row) = cached {
        return match row.status.as_str() {
            "ok" => Plan::Cached(row.text.clone()),
            "too_large" => Plan::Cached(None),
            // Tika's own "no text" or "failed": final for its version.
            _ if row.extractor == TIKA_EXTRACTOR_VERSION => Plan::Cached(None),
            // The built-in extractor's "no text" or "failed" is what OCR
            // is for: a scanned PDF reads as empty.
            _ if ocr && !too_large => Plan::Ocr,
            _ => Plan::Cached(None),
        };
    }
    if too_large {
        return Plan::TooLarge;
    }
    match (basic, ocr) {
        (true, true) => Plan::BasicThenOcr,
        (true, false) => Plan::Basic,
        (false, true) => Plan::Ocr,
        (false, false) => Plan::Skip,
    }
}

/// What the built-in extractor did with a blob.
enum BasicResult {
    Text(KeptText),
    /// Empty or failed, recorded.
    NoText,
    /// No document can be read at the moment: nothing recorded.
    Later,
    /// Not read (blob read failure): nothing recorded.
    NotRead,
    /// A format the built-in extractor turned out not to read: no text,
    /// nothing recorded.
    Unsupported,
}

/// What one file's content came to in this batch.
#[derive(Debug, Clone)]
enum Resolved {
    Content(Option<KeptText>),
    /// Tika is down, or no helper process could be started: index the name
    /// now, queue the file again later.
    RetryLater,
    /// The blob could not be read: index the name now. No DLP verdict (a
    /// read failure says nothing about the content); with DLP on the file
    /// is queued again later.
    NotRead,
}

impl ContentIndexWorker {
    pub fn new(
        maintenance_pool: Arc<PgPool>,
        dedup: Arc<BlobHandler>,
        index: Arc<TantivyContentIndex>,
        interval_ms: u64,
        max_extract_file_bytes: u64,
        max_text_bytes: usize,
    ) -> Self {
        Self {
            maintenance_pool,
            dedup,
            index,
            // Floor the cadence so a misconfiguration can't busy-loop the
            // maintenance pool.
            interval_ms: interval_ms.max(200),
            max_extract_file_bytes,
            max_text_bytes,
            documents: DocumentReader::default(),
            ocr: None,
            dlp: None,
            tika_up: Breaker::new(TIKA_DOWN_PAUSE),
        }
    }

    /// Add the OCR extractor (`OXICLOUD_CONTENT_EXTRACTOR=tika`).
    pub fn with_ocr(mut self, ocr: OcrExtractor) -> Self {
        self.ocr = Some(ocr);
        self
    }

    /// Record DLP verdicts and run DLP re-scans, for tenants with a policy on.
    pub fn with_dlp(mut self, dlp: Arc<DlpService>) -> Self {
        self.dlp = Some(dlp);
        self
    }

    /// Spawn the indexing loop, supervised. The drain loop logs and survives
    /// every *operational* error (a failed drain just retries next tick), but a
    /// panic in the loop body would otherwise kill the task and silently freeze
    /// the index while the dirty queue grows unbounded. The supervisor restarts
    /// the loop after a panic (with backoff) so indexing self-heals. The first
    /// drain runs immediately to absorb rows left over from a previous run or
    /// the migration backfill.
    #[instrument(skip(self))]
    pub fn start(self, needs_reseed: bool) {
        info!(
            "Starting content-index worker (every {}ms, batch {}, reseed: {}, ocr: {})",
            self.interval_ms,
            DRAIN_BATCH,
            needs_reseed,
            self.ocr.is_some()
        );
        let worker = Arc::new(self);
        tokio::spawn(async move {
            // Reseed/version cleanup runs once, not on every restart. Until
            // it has: the index was wiped already and nothing else says so,
            // so a database that is away for a moment must not leave the
            // existing files out of it for good.
            while let Err(e) = worker.prepare(needs_reseed).await {
                error!(
                    "Content-index prepare failed (next try in {WORKER_RESTART_BACKOFF_SECS} s): {e}"
                );
                tokio::time::sleep(Duration::from_secs(WORKER_RESTART_BACKOFF_SECS)).await;
            }

            // run_loop() never returns under normal operation, so any exit is
            // abnormal: a panic surfaces as a JoinError; a plain return would
            // be a logic bug. Either way, log loudly and restart.
            loop {
                let w = worker.clone();
                match tokio::spawn(async move { w.run_loop().await }).await {
                    Ok(()) => error!(
                        "Content-index drain loop returned unexpectedly; \
                         restarting in {WORKER_RESTART_BACKOFF_SECS}s"
                    ),
                    Err(e) if e.is_panic() => error!(
                        "Content-index drain loop panicked ({e}); \
                         restarting in {WORKER_RESTART_BACKOFF_SECS}s"
                    ),
                    Err(_) => return, // task cancelled — runtime shutting down
                }
                tokio::time::sleep(std::time::Duration::from_secs(WORKER_RESTART_BACKOFF_SECS))
                    .await;
            }
        });
    }

    /// The perpetual drain loop. Extracted from [`start`](Self::start) so the
    /// supervisor can run it in a child task and restart it after a panic.
    async fn run_loop(&self) {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(self.interval_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks: u64 = 0;
        loop {
            ticker.tick().await;
            if self.ocr.is_some() && ticks.is_multiple_of(OCR_BACKFILL_TICKS) {
                self.queue_ocr_backfills().await;
            }
            self.drain_tick().await;
            self.rescan_tick().await;

            ticks += 1;
            if ticks.is_multiple_of(ORPHAN_SWEEP_TICKS) {
                self.sweep_orphaned_text().await;
            }
        }
    }

    /// One tick: every active tenant with queued rows gets up to
    /// [`MAX_BATCHES_PER_TICK`] batches, each drained inside that tenant's
    /// scope. A tenant whose drain fails keeps its rows and does not hold
    /// up the others.
    async fn drain_tick(&self) {
        let tenants = match tenant_context::platform_scope(self.tenants_with_work()).await {
            Ok(tenants) => tenants,
            Err(e) => {
                error!("Content-index drain: listing tenants failed (will retry): {e}");
                return;
            }
        };
        for tenant in tenants {
            tenant_context::scope(tenant, async {
                for _ in 0..MAX_BATCHES_PER_TICK {
                    match self.drain_once(tenant).await {
                        Ok(0) => break,
                        Ok(drained) => {
                            debug!(
                                %tenant,
                                "Content-index drain: processed {drained} queue row(s)"
                            );
                            if drained < DRAIN_BATCH as usize {
                                break;
                            }
                        }
                        Err(e) => {
                            error!(
                                %tenant,
                                "Content-index drain failed (queue preserved, will retry): {e}"
                            );
                            break;
                        }
                    }
                }
            })
            .await;
        }
    }

    /// Active tenants with at least one queued row. Platform scope: it reads
    /// the queue across tenants and names them, nothing more.
    async fn tenants_with_work(&self) -> Result<Vec<TenantId>, sqlx::Error> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT t.id FROM auth.tenants t
              WHERE t.state = 'active'
                AND EXISTS (SELECT 1 FROM storage.search_index_dirty d
                             WHERE d.tenant_id = t.id
                               AND (d.not_before IS NULL OR d.not_before <= now()))
              ORDER BY t.id",
        )
        .fetch_all(self.maintenance_pool.as_ref())
        .await?;
        Ok(ids.into_iter().map(TenantId).collect())
    }

    /// Spawn the discard-only janitor used when content search is DISABLED:
    /// the triggers are always installed, so something must keep the queue
    /// from growing unboundedly. Re-enabling the feature reseeds from scratch
    /// (index version marker), so discarding here loses nothing.
    pub fn start_drain_only_janitor(maintenance_pool: Arc<PgPool>) {
        info!("Content search disabled — starting queue janitor (discard-only)");
        // Platform sweep: the queue holds rows of every tenant.
        tokio::spawn(crate::common::tenant_context::platform_scope(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                if let Err(e) = sqlx::query("DELETE FROM storage.search_index_dirty")
                    .execute(maintenance_pool.as_ref())
                    .await
                {
                    error!("Content-search queue janitor failed: {e}");
                }
            }
        }));
    }

    /// Startup housekeeping: drop extraction rows from other extractor
    /// versions and queue their files, or every live file when the on-disk
    /// index was wiped. Platform scope: the statements cover every tenant,
    /// and each queue row names its tenant itself.
    async fn prepare(&self, needs_reseed: bool) -> Result<(), sqlx::Error> {
        tenant_context::platform_scope(self.prepare_all_tenants(needs_reseed)).await
    }

    async fn prepare_all_tenants(&self, needs_reseed: bool) -> Result<(), sqlx::Error> {
        // One transaction: a file whose text is dropped and that is not
        // queued would never be read again.
        let mut tx = self.maintenance_pool.begin().await?;
        let queued = queue_for_this_version(&mut tx, needs_reseed).await?;
        tx.commit().await?;
        if queued > 0 {
            info!("Content index: queued {queued} file(s) (wiped index: {needs_reseed})");
        }

        if self.ocr.is_none() {
            // This run sends nothing to OCR, so files arriving now are read
            // by the built-in extractor alone: whenever OCR comes back,
            // every tenant that has it on must be queued again.
            sqlx::query(
                "UPDATE storage.tenant_ocr_settings SET backfill_queued_at = NULL
                  WHERE backfill_queued_at IS NOT NULL",
            )
            .execute(self.maintenance_pool.as_ref())
            .await?;
        }
        Ok(())
    }

    /// Queue the existing files of every tenant that has OCR on and has
    /// not been queued yet (OCR just turned on, or Tika newly configured).
    /// Platform scope to find them; each tenant's own scope to queue.
    async fn queue_ocr_backfills(&self) {
        let default_on = switch_default_for_mode(tenant_context::is_multi_tenant());
        let due = sqlx::query_scalar::<_, Uuid>(
            "SELECT t.id FROM auth.tenants t
               LEFT JOIN storage.tenant_ocr_settings s ON s.tenant_id = t.id
              WHERE t.state = 'active'
                AND s.backfill_queued_at IS NULL
                AND COALESCE(s.enabled, $1)
              ORDER BY t.id",
        )
        .bind(default_on)
        .fetch_all(self.maintenance_pool.as_ref());
        let due = match tenant_context::platform_scope(due).await {
            Ok(due) => due,
            Err(e) => {
                error!("OCR backfill: listing tenants failed (will retry): {e}");
                return;
            }
        };
        for id in due {
            let tenant = TenantId(id);
            match tenant_context::scope(tenant, self.queue_ocr_backfill(default_on)).await {
                Ok(Some(queued)) => info!(%tenant, "OCR backfill: queued {queued} file(s)"),
                Ok(None) => {}
                Err(e) => error!(%tenant, "OCR backfill failed (will retry): {e}"),
            }
        }
    }

    /// Queue the current tenant's files that have no final text yet, and
    /// mark the tenant done, in one transaction. The setting row is locked
    /// first, so an administrator turning OCR off meanwhile waits and then
    /// clears the mark (and finds nothing queued that it did not want).
    /// `None` when OCR turned off between the listing and here.
    ///
    /// Cost: one `INSERT … SELECT` over the tenant's live files, each
    /// checked against the extraction cache by primary key; files whose
    /// text is already final are not queued, the rest are read once.
    async fn queue_ocr_backfill(&self, default_on: bool) -> Result<Option<u64>, sqlx::Error> {
        let mut tx = self.maintenance_pool.begin().await?;
        let stored: Option<(Option<bool>,)> = sqlx::query_as(
            "SELECT enabled FROM storage.tenant_ocr_settings
              WHERE tenant_id = auth.current_tenant_id() FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?;
        if !stored.and_then(|(e,)| e).unwrap_or(default_on) {
            return Ok(None);
        }
        let queued = sqlx::query(
            "INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
             SELECT f.id, 'upsert', f.tenant_id FROM storage.files f
              WHERE NOT f.is_trashed
                AND f.size <= $1
                AND NOT EXISTS (
                      SELECT 1 FROM storage.blob_extracted_text b
                       WHERE b.tenant_id = f.tenant_id
                         AND b.blob_hash = f.blob_hash
                         AND (b.status IN ('ok', 'too_large') OR b.extractor = $2))",
        )
        .bind(self.max_extract_file_bytes.min(i64::MAX as u64) as i64)
        .bind(TIKA_EXTRACTOR_VERSION)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query(
            "INSERT INTO storage.tenant_ocr_settings (backfill_queued_at) VALUES (now())
             ON CONFLICT (tenant_id) DO UPDATE SET backfill_queued_at = now()",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(queued))
    }

    /// Trip the breaker. Logged once per pause, not once per file.
    fn tika_failed(&self, reason: &str) {
        if self.tika_up.trip() {
            warn!(
                "OCR extractor (Tika) unavailable, files that need it are queued again \
                 (next try in {} s): {reason}",
                TIKA_DOWN_PAUSE.as_secs()
            );
        }
    }

    /// Drain and process one queue batch of `tenant`'s. Runs inside that
    /// tenant's scope: row-level security confines every statement to its
    /// rows, and the blob reads to its namespace. Returns the number of
    /// queue rows consumed (0 = nothing due).
    async fn drain_once(&self, tenant: TenantId) -> Result<usize, DrainError> {
        let tenant_id = tenant.to_string();
        let rows: Vec<(i64, Uuid, String, Option<i32>)> = sqlx::query_as(
            "SELECT id, file_id, op, attempts FROM storage.search_index_dirty
              WHERE not_before IS NULL OR not_before <= now()
              ORDER BY id LIMIT $1",
        )
        .bind(DRAIN_BATCH)
        .fetch_all(self.maintenance_pool.as_ref())
        .await?;

        if rows.is_empty() {
            return Ok(0);
        }

        // Latest op per file wins (rows are id-ordered); the queue order of
        // a file is its first row; its retry count the highest of its rows.
        let mut latest_op: HashMap<Uuid, bool> = HashMap::with_capacity(rows.len());
        let mut first_row: HashMap<Uuid, i64> = HashMap::with_capacity(rows.len());
        let mut attempts_of: HashMap<Uuid, i32> = HashMap::new();
        for (id, file_id, op, attempts) in &rows {
            latest_op.insert(*file_id, op == "upsert");
            first_row.entry(*file_id).or_insert(*id);
            let a = attempts.unwrap_or(0);
            attempts_of
                .entry(*file_id)
                .and_modify(|m| *m = (*m).max(a))
                .or_insert(a);
        }
        let upsert_candidates: Vec<Uuid> = latest_op
            .iter()
            .filter_map(|(id, &upsert)| upsert.then_some(*id))
            .collect();
        let mut deletes: HashSet<Uuid> = latest_op
            .iter()
            .filter_map(|(id, &upsert)| (!upsert).then_some(*id))
            .collect();

        // Authoritative state re-read: a queued 'upsert' whose row vanished
        // or got trashed in the meantime becomes a delete.
        //
        // Post-D7: `fi.user_id` is dropped — no longer projected. The
        // Tantivy `user_id` field survives as defence-in-depth but now
        // always indexes `""`. Every query is Must-scoped by `drive_id`.
        // (file_id, drive_id, name, blob_hash, mime, size).
        type FileIndexRow = (Uuid, String, String, String, String, i64);
        let mut files: Vec<FileIndexRow> = if upsert_candidates.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                "SELECT fi.id, fi.drive_id::text, fi.name,
                        fi.blob_hash, fi.mime_type, fi.size
                   FROM storage.files fi
                  WHERE fi.id = ANY($1) AND NOT fi.is_trashed",
            )
            .bind(&upsert_candidates)
            .fetch_all(self.maintenance_pool.as_ref())
            .await?
        };
        let found: HashSet<Uuid> = files.iter().map(|f| f.0).collect();
        deletes.extend(upsert_candidates.iter().filter(|id| !found.contains(id)));
        // Queue order, so that a batch cut short by its OCR budget leaves
        // the newest rows, not random ones, for the next pass.
        files.sort_by_key(|f| first_row.get(&f.0).copied().unwrap_or(i64::MAX));

        // The tenant's OCR switch, read in its scope. Unreadable = the
        // whole batch waits: indexing images as "nothing to read" would
        // leave them without text for good.
        let ocr_on = match &self.ocr {
            Some(ocr) => ocr.setting.effective().await?,
            None => false,
        };

        // The tenant's DLP policy, read in its scope. Unreadable: the batch
        // is indexed, and its files queued again so their verdicts follow
        // (meanwhile the policy refuses to let them out: no verdict).
        let (dlp_policy, dlp_broken) = match &self.dlp {
            Some(dlp) => match dlp.in_force().await {
                Ok(p) => (p, false),
                Err(e) => {
                    error!(%tenant, "DLP policy unreadable, verdicts wait (files queued again): {e}");
                    (None, true)
                }
            },
            None => (None, false),
        };
        let dlp_wanted = dlp_policy.is_some() || dlp_broken;
        // Per content hash, what the rules should look at: the text, or none.
        let mut dlp_inputs: HashMap<String, Option<KeptText>> = HashMap::new();

        // `supports` lowercases the MIME (and, on a generic MIME, the extension)
        // — 1–2 allocations per call. Classify each file ONCE here and thread the
        // flags through both the wanted-hashes filter and the per-file records
        // loop below, where they used to be re-derived a second time per file.
        let kinds: Vec<(bool, bool)> = files
            .iter()
            .map(|(_, _, name, _, mime, _)| {
                (
                    text_extractor::supports(name, mime),
                    ocr_on && document_format::ocr_candidate(name, mime),
                )
            })
            .collect();

        // Per-blob text: batch-read the extraction cache, extract misses.
        let wanted_hashes: Vec<String> = files
            .iter()
            .zip(&kinds)
            .filter(|&(f, &(basic, ocr))| {
                (basic || ocr) && f.5 as u64 <= self.max_extract_file_bytes
            })
            .map(|(f, _)| f.3.clone())
            .collect();
        let mut cached: HashMap<String, CachedText> = HashMap::new();
        if !wanted_hashes.is_empty() {
            type CachedRow = (String, Option<String>, Option<bool>, String, String);
            let rows: Vec<CachedRow> = sqlx::query_as(
                "SELECT blob_hash, text, cut_off, status, extractor
                   FROM storage.blob_extracted_text
                  WHERE blob_hash = ANY($1)",
            )
            .bind(&wanted_hashes)
            .fetch_all(self.maintenance_pool.as_ref())
            .await?;
            for (hash, text, cut_off, status, extractor) in rows {
                cached.insert(
                    hash,
                    CachedText {
                        text: text.map(|t| stored_text(t, cut_off, self.max_text_bytes)),
                        status,
                        extractor,
                    },
                );
            }
        }

        let mut resolved_by_hash: HashMap<String, Resolved> = HashMap::new();
        let mut ocr_calls = 0usize;
        // Files whose rows stay queued: the batch's OCR budget or its time
        // ran out before them.
        let mut left_for_later: HashSet<Uuid> = HashSet::new();
        let started = Instant::now();
        // Files to queue again with a backoff: Tika was down, or no document
        // could be read.
        let mut retry: Vec<(Uuid, i32)> = Vec::new();
        let mut records = Vec::with_capacity(files.len());
        for ((file_id, drive_id, name, blob_hash, mime, size), (basic, ocr)) in
            files.into_iter().zip(kinds)
        {
            if !left_for_later.is_empty() || started.elapsed() > BATCH_TIME {
                left_for_later.insert(file_id);
                continue;
            }
            let resolved = match resolved_by_hash.get(&blob_hash) {
                Some(done) => done.clone(),
                None => {
                    let too_large = size as u64 > self.max_extract_file_bytes;
                    let plan = plan_for(basic, ocr, too_large, cached.get(&blob_hash));
                    let needs_ocr = matches!(plan, Plan::Ocr | Plan::BasicThenOcr);
                    if needs_ocr && ocr_calls >= MAX_OCR_PER_BATCH {
                        left_for_later.insert(file_id);
                        continue;
                    }
                    let done = self
                        .resolve(plan, &blob_hash, &name, &mime, &mut ocr_calls)
                        .await;
                    resolved_by_hash.insert(blob_hash.clone(), done.clone());
                    done
                }
            };
            let content = match resolved {
                Resolved::Content(content) => {
                    if dlp_broken {
                        retry.push((file_id, attempts_of.get(&file_id).copied().unwrap_or(0)));
                    } else if dlp_policy.is_some() && !dlp_inputs.contains_key(&blob_hash) {
                        dlp_inputs.insert(blob_hash.clone(), content.clone());
                    }
                    content
                }
                Resolved::RetryLater => {
                    retry.push((file_id, attempts_of.get(&file_id).copied().unwrap_or(0)));
                    None
                }
                Resolved::NotRead => {
                    if dlp_wanted {
                        retry.push((file_id, attempts_of.get(&file_id).copied().unwrap_or(0)));
                    }
                    None
                }
            };

            // Snippets are shown on one line.
            let preview = content
                .as_ref()
                .map(|t| on_one_line(&truncate_on_char(&t.text, PREVIEW_BYTES)).into_owned());
            records.push(IndexDocRecord {
                file_id: file_id.to_string(),
                tenant_id: tenant_id.clone(),
                user_id: String::new(),
                drive_id,
                name,
                content: content.map(|t| t.text),
                preview,
            });
        }

        // One batched Tantivy commit, off the async runtime.
        let index = self.index.clone();
        let delete_ids: Vec<String> = deletes.iter().map(Uuid::to_string).collect();
        let applied: Result<(), String> =
            match tokio::task::spawn_blocking(move || index.apply_batch(records, delete_ids)).await
            {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(e) => Err(format!("join: {e}")),
            };
        if let Err(e) = applied {
            // Queue rows survive — the next tick retries the whole batch.
            error!("Tantivy batch apply failed (will retry): {e}");
            return Ok(0);
        }

        // DLP verdicts before the queue rows go: a crash in between
        // re-processes the batch, and recording is idempotent. A failure
        // keeps the whole batch queued, as a failed index commit does.
        if let (Some(dlp), Some(policy)) = (&self.dlp, &dlp_policy)
            && !dlp_inputs.is_empty()
        {
            let verdicts = evaluate_off_runtime(policy.clone(), dlp_inputs).await?;
            dlp.record(policy.version, &verdicts).await?;
        }

        // Only now is the work durable in the index — drop the consumed
        // queue rows, and queue the files that could not be read yet, in one
        // transaction: a crash between the two must not lose the retry.
        let consumed: Vec<i64> = rows
            .iter()
            .filter(|(_, file_id, _, _)| !left_for_later.contains(file_id))
            .map(|r| r.0)
            .collect();
        let mut tx = self.maintenance_pool.begin().await?;
        sqlx::query("DELETE FROM storage.search_index_dirty WHERE id = ANY($1)")
            .bind(&consumed)
            .execute(&mut *tx)
            .await?;
        if !retry.is_empty() {
            let (ids, attempts): (Vec<Uuid>, Vec<i32>) = retry.into_iter().unzip();
            let delays: Vec<i64> = attempts.iter().map(|a| retry_delay_secs(*a)).collect();
            let next: Vec<i32> = attempts.iter().map(|a| a.saturating_add(1)).collect();
            sqlx::query(
                "INSERT INTO storage.search_index_dirty (file_id, op, tenant_id, not_before, attempts)
                 SELECT r.file_id, 'upsert', $4::uuid,
                        now() + make_interval(secs => r.delay), r.attempts
                   FROM unnest($1::uuid[], $2::bigint[], $3::int[]) AS r(file_id, delay, attempts)",
            )
            .bind(&ids)
            .bind(&delays)
            .bind(&next)
            .bind(tenant.0)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        Ok(consumed.len())
    }

    /// Carry out one file's plan. `ocr_calls` counts the batch's Tika calls.
    async fn resolve(
        &self,
        plan: Plan,
        blob_hash: &str,
        name: &str,
        mime: &str,
        ocr_calls: &mut usize,
    ) -> Resolved {
        match plan {
            Plan::Skip => Resolved::Content(None),
            Plan::Cached(content) => Resolved::Content(content),
            Plan::TooLarge => {
                self.store_extraction(blob_hash, None, "too_large", EXTRACTOR_VERSION)
                    .await;
                Resolved::Content(None)
            }
            Plan::Basic => match self.extract_basic(blob_hash, name, mime).await {
                BasicResult::Text(text) => Resolved::Content(Some(text)),
                BasicResult::NoText | BasicResult::Unsupported => Resolved::Content(None),
                BasicResult::NotRead => Resolved::NotRead,
                BasicResult::Later => Resolved::RetryLater,
            },
            Plan::BasicThenOcr => match self.extract_basic(blob_hash, name, mime).await {
                BasicResult::Text(text) => Resolved::Content(Some(text)),
                BasicResult::NoText => {
                    *ocr_calls += 1;
                    self.extract_ocr(blob_hash).await
                }
                BasicResult::Unsupported => Resolved::Content(None),
                BasicResult::NotRead => Resolved::NotRead,
                BasicResult::Later => Resolved::RetryLater,
            },
            Plan::Ocr => {
                *ocr_calls += 1;
                self.extract_ocr(blob_hash).await
            }
        }
    }

    /// Read the blob (the caller checked its size), run the built-in
    /// extractor, and persist the terminal outcome keyed by blob hash. A
    /// blob that could not be read persists nothing — the next queue event
    /// retries — and neither does a helper process that could not be
    /// started.
    async fn extract_basic(&self, blob_hash: &str, name: &str, mime: &str) -> BasicResult {
        if !self.documents.is_ready_for(name, mime) {
            return BasicResult::Later;
        }
        let bytes = match self.dedup.read_blob_bytes(blob_hash).await {
            Ok(bytes) => bytes,
            Err(e) => {
                warn!(
                    "Content-index blob read failed for {blob_hash} (will retry on next event): {e}"
                );
                return BasicResult::NotRead;
            }
        };

        match self
            .documents
            .read(name, mime, bytes, self.max_text_bytes)
            .await
        {
            Ok(ExtractedText::Text(text)) => {
                self.store_extraction(blob_hash, Some(&text), "ok", EXTRACTOR_VERSION)
                    .await;
                BasicResult::Text(text)
            }
            Ok(ExtractedText::Empty) => {
                self.store_extraction(blob_hash, None, "empty", EXTRACTOR_VERSION)
                    .await;
                BasicResult::NoText
            }
            Ok(ExtractedText::Failed(reason)) => {
                warn!("Text extraction failed for blob {blob_hash}: {reason}");
                self.store_extraction(blob_hash, None, "failed", EXTRACTOR_VERSION)
                    .await;
                BasicResult::NoText
            }
            Ok(ExtractedText::Unsupported) => BasicResult::Unsupported,
            Err(NotNow) => BasicResult::Later,
        }
    }

    /// Send the blob to Tika and persist its verdict under the Tika
    /// extractor version. Tika away: nothing persisted, file retried.
    async fn extract_ocr(&self, blob_hash: &str) -> Resolved {
        let Some(ocr) = &self.ocr else {
            return Resolved::Content(None);
        };
        if !self.tika_up.lets_through() {
            return Resolved::RetryLater;
        }
        let bytes = match self.dedup.read_blob_bytes(blob_hash).await {
            Ok(bytes) => bytes,
            Err(e) => {
                warn!(
                    "Content-index blob read failed for {blob_hash} (will retry on next event): {e}"
                );
                return Resolved::NotRead;
            }
        };
        match ocr.tika.extract(bytes, self.max_text_bytes).await {
            TikaOutcome::Text(text) => {
                self.store_extraction(blob_hash, Some(&text), "ok", TIKA_EXTRACTOR_VERSION)
                    .await;
                Resolved::Content(Some(text))
            }
            TikaOutcome::Empty => {
                self.store_extraction(blob_hash, None, "empty", TIKA_EXTRACTOR_VERSION)
                    .await;
                Resolved::Content(None)
            }
            TikaOutcome::Failed(reason) => {
                warn!("OCR extraction failed for blob {blob_hash}: {reason}");
                self.store_extraction(blob_hash, None, "failed", TIKA_EXTRACTOR_VERSION)
                    .await;
                Resolved::Content(None)
            }
            TikaOutcome::TooLarge => {
                self.store_extraction(blob_hash, None, "too_large", TIKA_EXTRACTOR_VERSION)
                    .await;
                Resolved::Content(None)
            }
            TikaOutcome::Unavailable(reason) => {
                self.tika_failed(&reason);
                Resolved::RetryLater
            }
        }
    }

    /// Persist an extraction outcome. A Tika verdict replaces the built-in
    /// extractor's "no text"/"failed" for the same blob (that is what OCR
    /// was asked for); nothing ever replaces text already found.
    async fn store_extraction(
        &self,
        blob_hash: &str,
        text: Option<&KeptText>,
        status: &str,
        extractor: &str,
    ) {
        if let Err(e) = sqlx::query(
            "INSERT INTO storage.blob_extracted_text (blob_hash, text, status, extractor, cut_off)
             VALUES ($1, $2, $3, $4, $6)
             ON CONFLICT (tenant_id, blob_hash) DO UPDATE SET
                    text = EXCLUDED.text,
                    cut_off = EXCLUDED.cut_off,
                    status = EXCLUDED.status,
                    extractor = EXCLUDED.extractor,
                    extracted_at = now()
              WHERE EXCLUDED.extractor = $5
                AND storage.blob_extracted_text.status NOT IN ('ok', 'too_large')
                AND storage.blob_extracted_text.extractor <> $5",
        )
        .bind(blob_hash)
        .bind(text.map(|t| t.text.as_str()))
        .bind(status)
        .bind(extractor)
        .bind(TIKA_EXTRACTOR_VERSION)
        .bind(text.map(|t| t.cut_off))
        .execute(self.maintenance_pool.as_ref())
        .await
        {
            warn!("Failed to cache extraction for blob {blob_hash}: {e}");
        }
    }

    /// Drop extraction rows whose blob no longer backs any live file of
    /// the same tenant. Uses the `idx_files_blob_hash` index; runs hourly on
    /// the maintenance pool, in platform scope (pure SQL over every
    /// tenant's rows). The tenant match matters: the same bytes in another
    /// tenant are that tenant's blob, and must not keep this row alive.
    async fn sweep_orphaned_text(&self) {
        let sweep = sqlx::query(
            "DELETE FROM storage.blob_extracted_text bet
              WHERE NOT EXISTS (SELECT 1 FROM storage.files f
                                 WHERE f.blob_hash = bet.blob_hash
                                   AND f.tenant_id = bet.tenant_id)",
        )
        .execute(self.maintenance_pool.as_ref());
        match tenant_context::platform_scope(sweep).await {
            Ok(result) if result.rows_affected() > 0 => {
                debug!(
                    "Content-index sweep: dropped {} orphaned extraction row(s)",
                    result.rows_affected()
                );
            }
            Ok(_) => {}
            Err(e) => error!("Content-index orphan sweep failed: {e}"),
        }
        if let Some(dlp) = &self.dlp {
            match tenant_context::platform_scope(dlp.store().sweep_orphaned_verdicts()).await {
                Ok(0) => {}
                Ok(n) => debug!("DLP sweep: dropped {n} orphaned verdict(s)"),
                Err(e) => error!("DLP verdict orphan sweep failed: {e}"),
            }
        }
    }

    /// One DLP re-scan step for every tenant whose policy changed since its
    /// files were last checked. Platform scope to find them; each tenant's
    /// own scope to work.
    async fn rescan_tick(&self) {
        let Some(dlp) = &self.dlp else { return };
        let due = match tenant_context::platform_scope(dlp.store().tenants_to_rescan()).await {
            Ok(due) => due,
            Err(e) => {
                error!("DLP re-scan: listing tenants failed (will retry): {e}");
                return;
            }
        };
        for tenant in due {
            tenant_context::scope(tenant, async {
                for _ in 0..RESCAN_BATCHES_PER_TICK {
                    match self.rescan_once(dlp).await {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(e) => {
                            error!(%tenant, "DLP re-scan step failed (will retry): {e}");
                            break;
                        }
                    }
                }
            })
            .await;
        }
    }

    /// Check the next [`RESCAN_BATCH`] contents of the current tenant from
    /// the cursor: evaluate the cached text, and queue for extraction what
    /// was never extracted (the drain then records its verdict). Returns
    /// whether there is more to do.
    ///
    /// Cost: one index range scan on `idx_files_blob_hash` from the cursor
    /// (row-level security filters other tenants' rows out of it), one
    /// primary-key read of the cached text per content. The whole pass
    /// reads each live content of the tenant once.
    async fn rescan_once(&self, dlp: &Arc<DlpService>) -> Result<bool, DrainError> {
        let Some(state) = dlp.store().rescan_state().await? else {
            return Ok(false);
        };
        let Some(policy) = dlp.in_force().await? else {
            return Ok(false);
        };
        if policy.version != state.version {
            // This process's cache is behind the change: next tick.
            return Ok(false);
        }

        // (blob_hash, file_id, name, mime, size, text, cut_off, status, extractor)
        type Row = (
            String,
            Uuid,
            String,
            String,
            i64,
            Option<String>,
            Option<bool>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT DISTINCT ON (f.blob_hash)
                    f.blob_hash, f.id, f.name, f.mime_type, f.size,
                    b.text, b.cut_off, b.status, b.extractor
               FROM storage.files f
               LEFT JOIN storage.blob_extracted_text b
                      ON b.tenant_id = f.tenant_id AND b.blob_hash = f.blob_hash
              WHERE NOT f.is_trashed
                AND ($1::text IS NULL OR f.blob_hash > $1)
              ORDER BY f.blob_hash, f.id
              LIMIT $2",
        )
        .bind(state.cursor.as_deref())
        .bind(RESCAN_BATCH)
        .fetch_all(self.maintenance_pool.as_ref())
        .await?;

        let ocr_on = match &self.ocr {
            Some(ocr) => ocr.setting.effective().await?,
            None => false,
        };
        let done = (rows.len() as i64) < RESCAN_BATCH;
        let last = rows.last().map(|r| r.0.clone());
        let mut inputs: HashMap<String, Option<KeptText>> = HashMap::new();
        let mut to_extract: Vec<Uuid> = Vec::new();
        for (hash, file_id, name, mime, size, text, cut_off, status, extractor) in rows {
            let basic = text_extractor::supports(&name, &mime);
            let ocr = ocr_on && document_format::ocr_candidate(&name, &mime);
            let too_large = size as u64 > self.max_extract_file_bytes;
            let cached = status.map(|status| CachedText {
                text: text.map(|t| stored_text(t, cut_off, self.max_text_bytes)),
                status,
                extractor: extractor.unwrap_or_default(),
            });
            match plan_for(basic, ocr, too_large, cached.as_ref()) {
                Plan::Cached(text) => {
                    inputs.insert(hash, text);
                }
                Plan::Skip | Plan::TooLarge => {
                    inputs.insert(hash, None);
                }
                Plan::Basic | Plan::BasicThenOcr | Plan::Ocr => to_extract.push(file_id),
            }
        }

        if !inputs.is_empty() {
            let verdicts = evaluate_off_runtime(policy.clone(), inputs).await?;
            dlp.record(policy.version, &verdicts).await?;
        }
        if !to_extract.is_empty() {
            sqlx::query(
                "INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
                 SELECT r.id, 'upsert', auth.current_tenant_id()
                   FROM unnest($1::uuid[]) AS r(id)",
            )
            .bind(&to_extract)
            .execute(self.maintenance_pool.as_ref())
            .await?;
        }
        dlp.store()
            .advance_rescan(policy.version, last, done)
            .await?;
        if done {
            info!(
                "DLP re-scan: every file checked against policy version {}",
                policy.version
            );
        }
        Ok(!done)
    }
}

/// Drop the text other extractor versions left, and queue its files to be
/// read again; with `everything` queue every live file. Returns how many
/// were queued.
async fn queue_for_this_version(
    tx: &mut sqlx::PgTransaction<'_>,
    everything: bool,
) -> Result<u64, sqlx::Error> {
    // One statement each way, so that finding the dropped texts' files is a
    // join and not a search per file.
    const EVERY_FILE: &str = "WITH dropped AS (
             DELETE FROM storage.blob_extracted_text WHERE extractor <> ALL($1::text[]))
         INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
         SELECT f.id, 'upsert', f.tenant_id FROM storage.files f
          WHERE NOT f.is_trashed";
    const FILES_OF_DROPPED: &str = "WITH dropped AS (
             DELETE FROM storage.blob_extracted_text WHERE extractor <> ALL($1::text[])
          RETURNING tenant_id, blob_hash)
         INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
         SELECT f.id, 'upsert', f.tenant_id
           FROM dropped d
           JOIN storage.files f ON f.tenant_id = d.tenant_id AND f.blob_hash = d.blob_hash
          WHERE NOT f.is_trashed";
    let done = sqlx::query(if everything {
        EVERY_FILE
    } else {
        FILES_OF_DROPPED
    })
    .bind(&[EXTRACTOR_VERSION, TIKA_EXTRACTOR_VERSION][..])
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected())
}

/// Run the DLP rules over a batch of texts on the blocking pool: matching
/// up to 1 MiB of text per content is CPU work.
async fn evaluate_off_runtime(
    policy: Arc<CompiledPolicy>,
    inputs: HashMap<String, Option<KeptText>>,
) -> Result<Vec<(String, Evaluation)>, DrainError> {
    tokio::task::spawn_blocking(move || {
        inputs
            .into_iter()
            .map(|(hash, kept)| {
                let cut_off = kept.as_ref().is_some_and(|t| t.cut_off);
                let eval = policy.evaluate(kept.as_ref().map(|t| t.text.as_str()), cut_off);
                (hash, eval)
            })
            .collect()
    })
    .await
    .map_err(|e| format!("DLP evaluation: {e}").into())
}

/// Truncate on a char boundary at most `max_bytes` into `s`.
fn truncate_on_char(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::services::helper_process::HelperProcess;

    /// A server that cannot start another process says nothing about the
    /// documents: they are queued again, and neither written down as failed
    /// nor sent to OCR as if nothing had been found in them. Nothing is
    /// fetched for them either (the stub has no database to ask).
    #[tokio::test]
    async fn documents_wait_while_no_helper_can_be_started() {
        let dir = tempfile::tempdir().unwrap();
        let (index, _) = TantivyContentIndex::open_or_rebuild(dir.path()).unwrap();
        let blobs = Arc::new(BlobHandler::new_stub());
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://invalid:5432/none")
            .unwrap();
        let mut worker =
            ContentIndexWorker::new(Arc::new(pool), blobs, Arc::new(index), 1500, 1024, 1024);
        worker.documents = DocumentReader::with_helper(
            HelperProcess::with_command("/nonexistent/oxicloud", ["x"]),
            Duration::from_secs(5),
        );
        let first = worker
            .documents
            .read("a.pdf", "application/pdf", "%PDF".into(), 1024)
            .await;
        assert_eq!(first, Err(NotNow));

        let mut ocr_calls = 0;
        for plan in [Plan::Basic, Plan::BasicThenOcr] {
            let resolved = worker
                .resolve(plan, "hash", "a.pdf", "application/pdf", &mut ocr_calls)
                .await;
            assert!(matches!(resolved, Resolved::RetryLater), "{resolved:?}");
        }
        assert_eq!(ocr_calls, 0);
    }

    /// DLP keeps a file inside when part of it was not read. What the reader
    /// said about that decides, never the length: a text can stop well short
    /// of the limit, and one of exactly the limit can be whole.
    #[test]
    fn what_was_written_down_decides_whether_a_text_was_cut() {
        assert!(stored_text("short".into(), Some(true), 1000).cut_off);
        assert!(!stored_text("a".repeat(1000), Some(false), 1000).cut_off);
    }

    /// OCR text from before it was written down: the raw text was cut at
    /// twice the limit, white space included, so half the limit is suspect.
    #[test]
    fn older_ocr_text_near_the_limit_counts_as_cut() {
        assert!(!stored_text("a".repeat(499), None, 1000).cut_off);
        assert!(stored_text("a".repeat(500), None, 1000).cut_off);
        assert!(stored_text("a".repeat(1000), None, 1000).cut_off);
    }

    fn whole(text: &str) -> KeptText {
        KeptText {
            text: text.to_owned(),
            cut_off: false,
        }
    }

    fn row(status: &str, extractor: &str, text: Option<&str>) -> CachedText {
        CachedText {
            text: text.map(whole),
            status: status.to_owned(),
            extractor: extractor.to_owned(),
        }
    }

    /// Nothing changes for a tenant without OCR: the built-in extractor
    /// and its cache decide exactly as before phase B.
    #[test]
    fn without_ocr_the_built_in_extractor_decides_alone() {
        assert_eq!(plan_for(true, false, false, None), Plan::Basic);
        assert_eq!(plan_for(false, false, false, None), Plan::Skip);
        assert_eq!(plan_for(true, false, true, None), Plan::TooLarge);
        let empty = row("empty", EXTRACTOR_VERSION, None);
        assert_eq!(
            plan_for(true, false, false, Some(&empty)),
            Plan::Cached(None)
        );
        let ok = row("ok", EXTRACTOR_VERSION, Some("text"));
        assert_eq!(
            plan_for(true, false, false, Some(&ok)),
            Plan::Cached(Some(whole("text")))
        );
    }

    /// With OCR on: pictures go to Tika alone, documents only after the
    /// built-in extractor found nothing (a scanned PDF reads as empty).
    #[test]
    fn with_ocr_tika_reads_what_the_built_in_extractor_cannot() {
        // An image: the built-in extractor has no reader for it.
        assert_eq!(plan_for(false, true, false, None), Plan::Ocr);
        // A PDF never seen: built-in first, Tika if it finds nothing.
        assert_eq!(plan_for(true, true, false, None), Plan::BasicThenOcr);
        // A PDF the built-in extractor already found empty or failed on.
        for status in ["empty", "failed"] {
            let basic = row(status, EXTRACTOR_VERSION, None);
            assert_eq!(plan_for(true, true, false, Some(&basic)), Plan::Ocr);
        }
        // Text already found is never sent to Tika.
        let ok = row("ok", EXTRACTOR_VERSION, Some("layer"));
        assert_eq!(
            plan_for(true, true, false, Some(&ok)),
            Plan::Cached(Some(whole("layer")))
        );
        // Over the size limit: nothing is sent anywhere.
        assert_eq!(plan_for(false, true, true, None), Plan::TooLarge);
        let big = row("too_large", EXTRACTOR_VERSION, None);
        assert_eq!(plan_for(true, true, false, Some(&big)), Plan::Cached(None));
    }

    /// Tika's own verdict is final for its version: its "no text" on a
    /// blank page must not send the file back to Tika on every event.
    #[test]
    fn a_tika_verdict_is_final_and_kept_after_ocr_is_turned_off() {
        for status in ["empty", "failed"] {
            let tika = row(status, TIKA_EXTRACTOR_VERSION, None);
            assert_eq!(
                plan_for(false, true, false, Some(&tika)),
                Plan::Cached(None)
            );
        }
        // OCR turned off later: text Tika found stays searchable.
        let tika_ok = row("ok", TIKA_EXTRACTOR_VERSION, Some("ocr text"));
        assert_eq!(
            plan_for(true, false, false, Some(&tika_ok)),
            Plan::Cached(Some(whole("ocr text")))
        );
    }

    #[test]
    fn retries_back_off_from_five_seconds_to_an_hour() {
        assert_eq!(retry_delay_secs(0), 5);
        assert_eq!(retry_delay_secs(1), 10);
        assert_eq!(retry_delay_secs(5), 160);
        assert_eq!(retry_delay_secs(10), 3600);
        assert_eq!(retry_delay_secs(1000), 3600);
        assert_eq!(retry_delay_secs(-3), 5);
    }

    #[test]
    fn truncates_on_char_boundary() {
        assert_eq!(truncate_on_char("patatas", 4), "pata");
        // 'ñ' is 2 bytes — a cut landing inside it must back off ("ñoño" is
        // ñ:0-1 o:2 ñ:3-4 o:5, so a 4-byte cut falls mid-ñ and yields "ño").
        assert_eq!(truncate_on_char("ñoño", 4), "ño");
        assert_eq!(truncate_on_char("ok", 10), "ok");
    }
}

#[cfg(feature = "integration_tests")]
#[allow(dead_code, unused_imports)]
mod integration_tests {
    use super::*;
    use crate::integration_test_support::{seeded_drive, test_db_url};

    // Guards the files of an install that has a new extractor: their old text
    // goes and they are queued with it. When only a wiped index queued them,
    // a start that broke off between the two left them without text for good,
    // for search, data protection and AI apps. OCR text stays.
    #[tokio::test]
    async fn old_text_is_dropped_and_its_files_are_queued_together() {
        let pool = PgPool::connect(&test_db_url()).await.unwrap();
        let (_, drive, _) = seeded_drive(&pool).await;
        // Never committed: it is about every row, also other tests'.
        let mut tx = pool.begin().await.unwrap();
        let mut files = HashMap::new();
        for (extractor, trashed) in [
            ("rust-native-1", false),
            ("rust-native-1", true),
            (EXTRACTOR_VERSION, false),
            (TIKA_EXTRACTOR_VERSION, false),
        ] {
            let hash = format!("rust-test-{}", Uuid::new_v4().simple());
            sqlx::query("INSERT INTO storage.blobs (hash, size, ref_count) VALUES ($1, 1, 1)")
                .bind(&hash)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO storage.blob_extracted_text (blob_hash, text, status, extractor)
                 VALUES ($1, 'x', 'ok', $2)",
            )
            .bind(&hash)
            .bind(extractor)
            .execute(&mut *tx)
            .await
            .unwrap();
            let file: Uuid = sqlx::query_scalar(
                "INSERT INTO storage.files (name, drive_id, blob_hash, size, is_trashed)
                 VALUES ($1, $2, $1, 1, $3) RETURNING id",
            )
            .bind(&hash)
            .bind(drive)
            .bind(trashed)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            files.insert((extractor, trashed), (file, hash));
        }
        // What the trigger on new files queued.
        let forget = "DELETE FROM storage.search_index_dirty WHERE file_id = ANY($1)";
        let ids: Vec<Uuid> = files.values().map(|(id, _)| *id).collect();

        for (everything, queued) in [
            (false, vec![("rust-native-1", false)]),
            (
                true,
                vec![
                    ("rust-native-1", false),
                    (EXTRACTOR_VERSION, false),
                    (TIKA_EXTRACTOR_VERSION, false),
                ],
            ),
        ] {
            sqlx::query(forget)
                .bind(&ids)
                .execute(&mut *tx)
                .await
                .unwrap();
            queue_for_this_version(&mut tx, everything).await.unwrap();
            let got: HashSet<Uuid> = sqlx::query_scalar(
                "SELECT file_id FROM storage.search_index_dirty WHERE file_id = ANY($1)",
            )
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await
            .unwrap()
            .into_iter()
            .collect();
            let want: HashSet<Uuid> = queued.iter().map(|key| files[key].0).collect();
            assert_eq!(got, want, "everything: {everything}");
        }
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM storage.blob_extracted_text WHERE blob_hash = ANY($1)",
        )
        .bind(
            files
                .values()
                .map(|(_, hash)| hash.clone())
                .collect::<Vec<_>>(),
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(kept, 2, "this version's and the OCR text");
    }
}
