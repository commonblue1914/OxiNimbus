//! One running digest over content that arrives in pieces, for every
//! algorithm a client may name ([`ChecksumAlg`]).
//!
//! Used while a body is being stored (`interfaces::upload_ingest`) and
//! when a client asks for the checksum of a stored file
//! (`FileRetrievalService::content_checksum_with_perms`), so the two can
//! never spell the same digest differently.

// The `Digest` trait (re-exported by `md5`, `sha1` and `sha2` from the
// `digest` crate) gives the hashers their `new` / `update` / `finalize`
// methods. Importing once via `sha2` covers all of them.
use sha2::Digest as _;

use crate::application::ports::chunked_upload_ports::ChecksumAlg;

/// Algorithm-agnostic incremental hasher.
///
/// Per-frame `update` is sub-millisecond for every algorithm at the frame
/// sizes a body or a blob stream produces, so callers need no
/// `spawn_blocking` (which the old buffered path used because it hashed
/// the full multi-MB chunk in one shot).
pub enum IncrementalHasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    // Boxing — blake3::Hasher is ~1.7 KB on the stack while md5::Md5
    // (~100 bytes) and sha2::Sha256 (~100 bytes) are tiny; boxing the
    // outlier keeps the enum size proportional to the common case
    // rather than the worst case.
    Blake3(Box<blake3::Hasher>),
    Adler32(adler2::Adler32),
}

impl IncrementalHasher {
    pub fn new(alg: ChecksumAlg) -> Self {
        match alg {
            ChecksumAlg::Md5 => Self::Md5(md5::Md5::new()),
            ChecksumAlg::Sha1 => Self::Sha1(sha1::Sha1::new()),
            ChecksumAlg::Sha256 => Self::Sha256(sha2::Sha256::new()),
            ChecksumAlg::Blake3 => Self::Blake3(Box::new(blake3::Hasher::new())),
            ChecksumAlg::Adler32 => Self::Adler32(adler2::Adler32::new()),
        }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(h) => h.update(bytes),
            Self::Sha1(h) => h.update(bytes),
            Self::Sha256(h) => h.update(bytes),
            Self::Blake3(h) => {
                h.update(bytes);
            }
            Self::Adler32(h) => h.write_slice(bytes),
        }
    }

    pub fn finalize_hex(self) -> String {
        match self {
            Self::Md5(h) => crate::common::fmt::hex_lower(&h.finalize()),
            Self::Sha1(h) => crate::common::fmt::hex_lower(&h.finalize()),
            Self::Sha256(h) => crate::common::fmt::hex_lower(&h.finalize()),
            Self::Blake3(h) => h.finalize().to_hex().to_string(),
            // Big-endian, as RFC 1950 writes it and as OpenCloud prints it.
            Self::Adler32(h) => format!("{:08x}", h.checksum()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adler-32 must come out as OpenCloud prints it (big-endian hex,
    /// zero-padded), whatever the frame boundaries were.
    #[test]
    fn adler32_matches_the_reference_value_across_frames() {
        let mut whole = IncrementalHasher::new(ChecksumAlg::Adler32);
        whole.update(b"hello world");
        assert_eq!(whole.finalize_hex(), "1a0b045d");
        let mut split = IncrementalHasher::new(ChecksumAlg::Adler32);
        split.update(b"hello");
        split.update(b" world");
        assert_eq!(split.finalize_hex(), "1a0b045d");
        // Empty input: the initial value 1, padded to eight digits.
        assert_eq!(
            IncrementalHasher::new(ChecksumAlg::Adler32).finalize_hex(),
            "00000001"
        );
    }
}
