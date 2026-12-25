//! A file's text, for comments and suggestions (M4): the
//! [`FileTextPort`] over the file and version repositories, the chunk
//! store and the ordinary save path.
//!
//! Reads name content by hash and only ever return content that is this
//! file's (its current content or one of its retained versions), so a
//! suggestion can never be used to read another file's bytes by guessing
//! a hash. Writes go through the same steps as `PUT /api/files/{id}/content`:
//! the chunk store, the virus scan (door `suggestion`), then
//! `FileUploadService::update_file_content_by_id_with_perms` (which asks
//! for `Update` again, checks quota, swaps the content with a
//! compare-and-swap, keeps the previous content as a version and tells
//! caches, search and sync).

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use uuid::Uuid;

use crate::application::ports::antivirus_ports::{ScanContext, UploadDoor, UploadTarget};
use crate::application::ports::comment_ports::{FileHead, FileTextPort};
use crate::application::ports::file_ports::StoredBlob;
use crate::application::ports::file_version_ports::FileVersionRepository;
use crate::application::ports::storage_ports::FileReadPort;
use crate::application::services::file_upload_service::FileUploadService;
use crate::application::services::suggestion_text;
use crate::application::services::upload_scan_service::UploadScanService;
use crate::common::errors::DomainError;
use crate::infrastructure::repositories::pg::file_blob_read_repository::FileBlobReadRepository;
use crate::infrastructure::repositories::pg::file_version_pg_repository::FileVersionPgRepository;
use crate::infrastructure::services::blob_handler::BlobHandler;

pub struct FileTextAdapter {
    files: Arc<FileBlobReadRepository>,
    versions: Arc<FileVersionPgRepository>,
    blobs: Arc<BlobHandler>,
    upload_scan: Arc<UploadScanService>,
    uploads: Arc<FileUploadService>,
}

impl FileTextAdapter {
    pub fn new(
        files: Arc<FileBlobReadRepository>,
        versions: Arc<FileVersionPgRepository>,
        blobs: Arc<BlobHandler>,
        upload_scan: Arc<UploadScanService>,
        uploads: Arc<FileUploadService>,
    ) -> Self {
        Self {
            files,
            versions,
            blobs,
            upload_scan,
            uploads,
        }
    }

    /// The size of the content `hash` names, if it is this file's current
    /// content or one of its retained versions.
    async fn size_of(&self, file_id: Uuid, hash: &str) -> Result<Option<u64>, DomainError> {
        let head = self.head(file_id).await?;
        if head.content_hash == hash {
            return Ok(Some(head.size));
        }
        Ok(self
            .versions
            .list(file_id)
            .await?
            .into_iter()
            .find(|v| v.blob_hash == hash)
            .map(|v| v.size))
    }
}

#[async_trait]
impl FileTextPort for FileTextAdapter {
    async fn head(&self, file_id: Uuid) -> Result<FileHead, DomainError> {
        let parts = self
            .files
            .get_file(&file_id.to_string())
            .await?
            .into_parts();
        Ok(FileHead {
            id: file_id,
            name: parts.name,
            mime_type: parts.mime_type,
            size: parts.size,
            content_hash: parts.blob_hash,
            created_by: parts.created_by,
            updated_by: parts.updated_by,
        })
    }

    async fn read_text(
        &self,
        file_id: Uuid,
        hash: &str,
        max_bytes: u64,
    ) -> Result<Option<String>, DomainError> {
        match self.size_of(file_id, hash).await? {
            Some(size) if size <= max_bytes => {}
            _ => return Ok(None),
        }
        let bytes = self.blobs.read_blob_bytes(hash).await?;
        if bytes.len() as u64 > max_bytes {
            return Ok(None);
        }
        Ok(suggestion_text::bytes_to_text(bytes.to_vec()))
    }

    async fn knows_content(&self, file_id: Uuid, hash: &str) -> Result<bool, DomainError> {
        Ok(self.size_of(file_id, hash).await?.is_some())
    }

    async fn write_text(
        &self,
        caller_id: Uuid,
        file_id: Uuid,
        text: String,
        expected_hash: &str,
    ) -> Result<String, DomainError> {
        let head = self.head(file_id).await?;
        let content = Bytes::from(text.into_bytes());
        let source = futures::stream::once(async move { Ok::<_, std::io::Error>(content) });
        let stored = self
            .blobs
            .store_from_stream(source, Some(head.mime_type.clone()))
            .await?;
        let blob = StoredBlob {
            hash: stored.hash().to_string(),
            size: stored.size(),
            is_new_blob: !stored.was_deduplicated(),
        };
        // On a refusal the gate has already quarantined or released the
        // reference; on success the save below takes it over.
        self.upload_scan
            .admit(
                &blob,
                &ScanContext {
                    door: UploadDoor::Suggestion,
                    uploader: Some(caller_id),
                    deliver_as: Some(caller_id),
                    file_name: head.name.clone(),
                    content_type: head.mime_type.clone(),
                    target: UploadTarget::File(file_id),
                },
            )
            .await?;
        let saved = self
            .uploads
            .update_file_content_by_id_with_perms(
                caller_id,
                &file_id.to_string(),
                blob,
                None,
                Some(expected_hash),
            )
            .await?;
        Ok(saved.content_hash)
    }
}
