//! Embedded full-text content index (Tantivy) and its feeding pipeline.
//!
//! The pieces, mirroring the thumbnail/tree-etag architecture:
//!
//! * [`tantivy_content_index`] — the embedded BM25 index over file names and
//!   extracted content. Lives on local disk (`{storage}/.search-index`),
//!   single-writer, microsecond queries. A DERIVED artifact: PostgreSQL is
//!   the source of truth and the index is rebuilt (reseeded) whenever its
//!   on-disk schema version differs from the binary's.
//! * [`document_reader`] — the text of one file, for whoever needs it.
//!   Starts a helper process per document, so that a hostile one can end
//!   nothing else.
//! * [`text_extractor`] — what that helper runs: pure-Rust text extraction
//!   (plain text/code, PDF, Office OOXML/ODF).
//! * [`content_index_worker`] — drains `storage.search_index_dirty` (fed by
//!   statement triggers on `storage.files`), extracts text once per unique
//!   blob (BLAKE3-keyed cache in `storage.blob_extracted_text`), and applies
//!   batched Tantivy mutations. Never touches a request path.
//! * [`tika_client`] — the optional OCR extractor: an Apache Tika server
//!   for what [`text_extractor`] cannot read (images, scanned PDFs, legacy
//!   Office). Off unless `OXICLOUD_CONTENT_EXTRACTOR=tika` and the file's
//!   organization has it on.

mod breaker;
pub mod content_index_worker;
pub mod document_reader;
pub mod kept_text;
pub(crate) mod plain_text;
pub mod tantivy_content_index;
pub mod text_extractor;
pub mod tika_client;
mod workbook;
mod zipped_xml;
