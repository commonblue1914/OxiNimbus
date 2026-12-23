//! SHA-1 / MD5 of stored content (`storage.content_checksums`), for the
//! Nextcloud and ownCloud clients that compare those instead of BLAKE3.
//!
//! Content facts in the sense of
//! `docs/architecture/derived-and-attached-blobs.md`: keyed by content,
//! holding no reference, removed with their source by
//! `BlobHandler::purge_content_facts`. Listings read them together with
//! the capture metadata (`FileMetadataRepository::get_batch`), so a page
//! costs no extra round trip.

use std::sync::Arc;

use sqlx::PgPool;

use crate::application::ports::chunked_upload_ports::ChecksumAlg;
use crate::common::errors::DomainError;

/// The checksums known for one content, lowercase hex.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContentChecksums {
    pub sha1: Option<String>,
    pub md5: Option<String>,
}

impl ContentChecksums {
    pub fn get(&self, alg: ChecksumAlg) -> Option<&str> {
        match alg {
            ChecksumAlg::Sha1 => self.sha1.as_deref(),
            ChecksumAlg::Md5 => self.md5.as_deref(),
            _ => None,
        }
    }
}

pub struct ContentChecksumRepository {
    pool: Arc<PgPool>,
}

impl ContentChecksumRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    /// Whether a checksum of this kind is kept. The others are computed
    /// when asked for: no sync client reads them back from a listing.
    pub fn keeps(alg: ChecksumAlg) -> bool {
        matches!(alg, ChecksumAlg::Sha1 | ChecksumAlg::Md5)
    }

    /// Keep a checksum of the content stored under `source_hash`. A no-op
    /// for an algorithm that is not kept ([`Self::keeps`]).
    ///
    /// `hex` must come from hashing that very content. A client's claim is
    /// not that until it has been compared.
    pub async fn record(
        &self,
        source_hash: &str,
        alg: ChecksumAlg,
        hex: &str,
    ) -> Result<(), DomainError> {
        let (sha1, md5) = match alg {
            ChecksumAlg::Sha1 => (Some(hex), None),
            ChecksumAlg::Md5 => (None, Some(hex)),
            _ => return Ok(()),
        };
        sqlx::query(
            "INSERT INTO storage.content_checksums (source_hash, sha1, md5)
             VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id, source_hash) DO UPDATE SET
                 sha1 = COALESCE(EXCLUDED.sha1, content_checksums.sha1),
                 md5  = COALESCE(EXCLUDED.md5, content_checksums.md5)",
        )
        .bind(source_hash)
        .bind(sha1)
        .bind(md5)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("ContentChecksum", format!("record: {e}")))?;
        Ok(())
    }

    /// The checksums known for the content stored under `source_hash`.
    pub async fn get(&self, source_hash: &str) -> Result<ContentChecksums, DomainError> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT sha1, md5 FROM storage.content_checksums WHERE source_hash = $1",
        )
        .bind(source_hash)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| DomainError::internal_error("ContentChecksum", format!("get: {e}")))?;
        Ok(row
            .map(|(sha1, md5)| ContentChecksums { sha1, md5 })
            .unwrap_or_default())
    }
}
