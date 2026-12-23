//! Where a secure view reads files, folders and content: the file and
//! folder repositories and the blob handler (the one content read path,
//! chunk-manifest aware). No authorization here; `SecureViewService`
//! asks the engine before it calls any of this.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;

use crate::application::ports::secure_view_ports::{
    SecureViewSourcePort, ViewableFile, ViewableFolder,
};
use crate::application::ports::storage_ports::FileReadPort;
use crate::common::errors::DomainError;
use crate::domain::entities::file::File;
use crate::domain::entities::folder::Folder;
use crate::domain::repositories::folder_repository::FolderRepository;
use crate::infrastructure::repositories::pg::file_blob_read_repository::FileBlobReadRepository;
use crate::infrastructure::repositories::pg::folder_db_repository::FolderDbRepository;
use crate::infrastructure::services::blob_handler::BlobHandler;

pub struct SecureViewSource {
    files: Arc<FileBlobReadRepository>,
    folders: Arc<FolderDbRepository>,
    blobs: Arc<BlobHandler>,
}

impl SecureViewSource {
    pub fn new(
        files: Arc<FileBlobReadRepository>,
        folders: Arc<FolderDbRepository>,
        blobs: Arc<BlobHandler>,
    ) -> Self {
        Self {
            files,
            folders,
            blobs,
        }
    }
}

fn viewable_file(file: &File) -> ViewableFile {
    ViewableFile {
        id: file.id().to_string(),
        name: file.name().to_string(),
        mime_type: file.mime_type().to_string(),
        size: file.size(),
        modified_at: file.modified_at(),
        content_hash: file.content_hash().to_string(),
    }
}

fn viewable_folder(folder: &Folder) -> ViewableFolder {
    ViewableFolder {
        id: folder.id().to_string(),
        name: folder.name().to_string(),
    }
}

#[async_trait]
impl SecureViewSourcePort for SecureViewSource {
    async fn file(&self, id: &str) -> Result<ViewableFile, DomainError> {
        Ok(viewable_file(&self.files.get_file(id).await?))
    }

    async fn folder(&self, id: &str) -> Result<ViewableFolder, DomainError> {
        Ok(viewable_folder(&self.folders.get_folder(id).await?))
    }

    async fn children(
        &self,
        folder_id: &str,
    ) -> Result<(Vec<ViewableFolder>, Vec<ViewableFile>), DomainError> {
        let mut folders: Vec<ViewableFolder> = self
            .folders
            .list_folders(Some(folder_id))
            .await?
            .iter()
            .map(viewable_folder)
            .collect();
        let mut files: Vec<ViewableFile> = self
            .files
            .list_files(Some(folder_id))
            .await?
            .iter()
            .map(viewable_file)
            .collect();
        folders.sort_by(|a, b| a.name.cmp(&b.name));
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((folders, files))
    }

    async fn content(&self, content_hash: &str) -> Result<Bytes, DomainError> {
        self.blobs.read_blob_bytes(content_hash).await
    }
}
