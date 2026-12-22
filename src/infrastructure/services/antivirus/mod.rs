//! Virus scanner clients for the upload scan (M3 phase C): clamd
//! (`INSTREAM`) and ICAP (RFC 3507 `RESPMOD`), plus the read side of the
//! chunk store the scan reads content from.
//!
//! Both clients open one connection per scan and send only the bytes they
//! are given (the first `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE`). The caller,
//! `UploadScanService`, bounds the whole scan with the scan timeout; the
//! clients bound only the connect.
//!
//! Design: `docs/architecture/virus-scanning.md`.

pub mod clamd;
pub mod icap;

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::application::ports::antivirus_ports::{ScanBody, ScanSourcePort, VirusScannerPort};
use crate::common::config::{AntivirusConfig, AntivirusScannerKind};
use crate::common::errors::DomainError;
use crate::infrastructure::services::blob_handler::BlobHandler;

/// How long opening a connection to the scanner may take. A scanner that
/// does not accept within this is down for this upload (503).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection to a scanner, over TCP or a Unix socket.
pub(crate) trait ScanStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ScanStream for T {}
pub(crate) type BoxedStream = Pin<Box<dyn ScanStream>>;

/// The scanner the server is configured with, or `None` (no scanning).
/// A configuration this server cannot use is refused at startup: an
/// operator who asked for scanning must not get a server that admits
/// everything.
pub fn scanner_from_config(
    config: &AntivirusConfig,
) -> Result<Option<Arc<dyn VirusScannerPort>>, String> {
    match config.scanner {
        AntivirusScannerKind::None => Ok(None),
        AntivirusScannerKind::Clamav => Ok(Some(Arc::new(clamd::ClamdScanner::new(
            &config.clamav_socket,
        )?))),
        AntivirusScannerKind::Icap => Ok(Some(Arc::new(icap::IcapScanner::new(
            &config.icap_url,
            &config.icap_service,
        )?))),
    }
}

#[async_trait]
impl ScanSourcePort for BlobHandler {
    async fn open_head(&self, hash: &str, len: u64) -> Result<ScanBody, DomainError> {
        // `[0, len)`: only the bytes the scanner is to see are read.
        self.read_blob_range_stream(hash, 0, Some(len)).await
    }

    async fn release(&self, hash: &str) {
        self.release_uncommitted(hash).await;
    }

    async fn add_reference(&self, hash: &str) -> Result<(), DomainError> {
        BlobHandler::add_reference(self, hash).await
    }
}
