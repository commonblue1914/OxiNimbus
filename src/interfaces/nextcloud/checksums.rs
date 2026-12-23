//! Checksums as Nextcloud and ownCloud clients use them.
//!
//! | Wire | Meaning |
//! |---|---|
//! | `OC-Checksum: SHA1:<hex>` on an upload | what the client hashed before sending; compared here |
//! | `PATCH` + `X-Recalculate-Hash: sha1` | "read the file and tell me its SHA-1" |
//! | `oc:checksums` in a listing | what is known, so the client need not ask |
//!
//! `rclone` with `vendor = nextcloud` needs the second one: after every
//! upload it asks, and when the answer is not a 2xx it deletes the file it
//! has just stored. It also skips all deletions of a sync that had an
//! error, so one missing answer breaks the whole sync.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use uuid::Uuid;

use crate::application::ports::chunked_upload_ports::ChecksumAlg;
use crate::common::di::AppState;
use crate::infrastructure::repositories::pg::file_metadata_repository::ContentFacts;
use crate::interfaces::errors::AppError;
use crate::interfaces::upload_ingest::{
    ChecksumTee, IngestedBlob, checksum_tee, discard_ingested, finalize_checksum_tee,
};

/// Carries a checksum: the client's on an upload, this server's in an answer.
const OC_CHECKSUM: &str = "OC-Checksum";
/// Asks this server to hash a stored file.
pub(super) const RECALCULATE_HASH: &str = "X-Recalculate-Hash";

/// `SHA1:<hex>`, the spelling Nextcloud uses everywhere.
fn format_checksum(alg: ChecksumAlg, hex: &str) -> String {
    format!("{}:{hex}", alg.as_str().to_ascii_uppercase())
}

/// The value of `oc:checksum` for a file: every checksum known, separated
/// by spaces as Nextcloud writes them. `None` when none is.
pub(super) fn known_checksums(facts: Option<&ContentFacts>) -> Option<String> {
    let known = &facts?.checksums;
    let list: Vec<String> = [ChecksumAlg::Sha1, ChecksumAlg::Md5]
        .into_iter()
        .filter_map(|alg| known.get(alg).map(|hex| format_checksum(alg, hex)))
        .collect();
    (!list.is_empty()).then(|| list.join(" "))
}

/// The checksum a client sent along with an upload, checked while the
/// bytes are stored. Nextcloud only writes the claim down; OpenCloud and
/// ownCloud refuse an upload that does not match it, and so does this
/// server: the client has just told us the bytes were damaged on the way.
pub(super) struct DeclaredChecksum {
    alg: ChecksumAlg,
    hex: String,
    tee: ChecksumTee,
}

impl DeclaredChecksum {
    /// The first checksum in `OC-Checksum` this server can compute. The
    /// header may list several (`SHA1:… MD5:…`).
    ///
    /// One it cannot read is ignored and logged, like a malformed
    /// `X-OC-Mtime`: Nextcloud stores such an upload, so a client that
    /// sends one works there.
    pub(super) fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let raw = headers.get(OC_CHECKSUM)?;
        let found = raw.to_str().ok().and_then(|v| {
            v.split_whitespace()
                .find_map(|c| ChecksumAlg::parse_declared(c).ok())
        });
        if found.is_none() {
            tracing::warn!(
                target: "oxicloud::nextcloud",
                header = %String::from_utf8_lossy(raw.as_bytes()),
                "OC-Checksum names no checksum this server can compute; the upload is stored unchecked",
            );
        }
        let (alg, hex) = found?;
        Some(Self {
            alg,
            hex,
            tee: checksum_tee(alg),
        })
    }

    /// What the ingest feeds while it stores the bytes.
    pub(super) fn tee(&self) -> ChecksumTee {
        self.tee.clone()
    }

    /// Compare once the bytes are in. On a mismatch they are released again
    /// and the upload is refused; nothing has been written to the file.
    pub(super) async fn verify(
        &self,
        state: &AppState,
        ingested: IngestedBlob,
        user_id: Uuid,
        drive_id: Uuid,
    ) -> Result<IngestedBlob, AppError> {
        if finalize_checksum_tee(&self.tee).as_deref() == Some(self.hex.as_str()) {
            return Ok(ingested);
        }
        discard_ingested(&state.core.blob_handler, &ingested).await;
        tracing::info!(
            target: "audit",
            event = "upload.checksum_rejected",
            reason = "checksum_mismatch",
            caller_id = %user_id,
            drive_id = %drive_id,
            algorithm = self.alg.as_str(),
            "👮🏻‍♂️ upload refused: the content does not match the checksum the client sent with it",
        );
        Err(AppError::bad_request(format!(
            "The content does not match its {} checksum",
            self.alg.as_str()
        )))
    }

    /// Keep the checksum of content that matched it ([`Self::verify`]), so
    /// listings show it. Never fails the upload: the file is stored, and a
    /// client that needs the checksum can still ask for it.
    pub(super) async fn keep(&self, state: &AppState, content_hash: &str) {
        if let Err(e) = state
            .repositories
            .content_checksum_repository
            .record(content_hash, self.alg, &self.hex)
            .await
        {
            tracing::warn!(
                target: "oxicloud::nextcloud",
                error = %e,
                "could not keep the checksum of an upload; it is computed again when a client asks",
            );
        }
    }
}

/// `PATCH` + `X-Recalculate-Hash: sha1` → `204` with `OC-Checksum`.
pub(super) async fn recalculate(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    file_id: &str,
    user_id: Uuid,
) -> Result<Response<Body>, AppError> {
    let wanted = headers
        .get(RECALCULATE_HASH)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let alg = ChecksumAlg::parse_tus(&wanted.trim().to_ascii_lowercase()).ok_or_else(|| {
        AppError::bad_request(format!(
            "{RECALCULATE_HASH} must be one of: {}",
            ChecksumAlg::TUS_ALGORITHMS
        ))
    })?;
    let hex = state
        .applications
        .file_retrieval_service
        .content_checksum_with_perms(file_id, user_id, alg)
        .await
        .map_err(AppError::from)?;
    Ok(Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(OC_CHECKSUM, format_checksum(alg, &hex))
        .body(Body::empty())
        .unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA1: &str = "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed";

    fn declared(value: &str) -> Option<(ChecksumAlg, String)> {
        let mut headers = HeaderMap::new();
        headers.insert(OC_CHECKSUM, value.parse().expect("header value"));
        DeclaredChecksum::from_headers(&headers).map(|d| (d.alg, d.hex))
    }

    /// The clients disagree on the spelling, and some send a list whose
    /// first entry may be one nobody else computes.
    #[test]
    fn reads_the_checksum_clients_declare() {
        let sha1 = Some((ChecksumAlg::Sha1, SHA1.to_string()));
        assert_eq!(declared(&format!("SHA1:{SHA1}")), sha1);
        assert_eq!(declared(&format!("sha1:{}", SHA1.to_uppercase())), sha1);
        assert_eq!(declared(&format!("SHA3-256:00 SHA1:{SHA1}")), sha1);
        assert_eq!(declared("SHA1:not-a-digest"), None);
        assert_eq!(declared(""), None);
        assert!(DeclaredChecksum::from_headers(&HeaderMap::new()).is_none());
    }
}
