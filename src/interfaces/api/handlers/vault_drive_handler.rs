//! Vault drives: drives whose files are encrypted in the browser.
//!
//! * `GET    /api/vault/drives`                  the caller's vaults
//! * `POST   /api/vault/drives`                  create a vault
//! * `GET    /api/vault/folders/{id}/children`   what is in a folder
//! * `POST   /api/vault/folders`                 create a folder
//! * `POST   /api/vault/files`                   upload an encrypted file
//! * `GET    /api/vault/files/{id}/content`      download it, still encrypted
//! * `PATCH  /api/vault/items/{kind}/{id}`       rename or move
//! * `DELETE /api/vault/items/{kind}/{id}`       delete for good
//!
//! Members and keys of a shared vault: `vault_member_handler`.
//!
//! Thin: authenticate, decode, then `VaultDriveService`, which holds
//! every permission check. These are the only doors into a vault; the
//! ordinary file doors refuse it. All of it is `security` scope, like the
//! keys: a vault is opened with the person's own unlocked key set in the
//! web app, which an app password, a device sign-in and an AI app do not
//! have. See `docs/architecture/vault-drives.md`.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::{Bytes, BytesMut};
use futures::stream::{self, StreamExt};
use http_body_util::BodyStream;
use uuid::Uuid;

use crate::application::dtos::vault_drive_dto::{
    CreateVaultDriveDto, CreateVaultFolderDto, UpdateVaultItemDto, UploadVaultFileQuery,
    VaultDriveDto, VaultItemDto, VaultKeyHistoryDto,
};
use crate::application::ports::scope_ports::{Condition, Scope};
use crate::application::ports::vault_drive_ports::{
    DriveKeyWrap, FILE_HEADER_CHECKED_LEN, FILE_MIN_LEN, VaultDrive, VaultItem, VaultItemKind,
};
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, delete, get, patch, post};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;
use crate::interfaces::upload_ingest;

/// Carries a new file's encrypted details beside its bytes.
pub const VAULT_META_HEADER: &str = "x-oxicloud-vault-meta";

const SECURITY: [Condition; 1] = [Condition::scope_by_verb(Scope::Security)];

/// Merged into the `/api/vault` nest beside the key routes.
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/drives", get(list_vault_drives).policy(SECURITY))
        .route("/drives", post(create_vault_drive).policy(SECURITY))
        .route(
            "/folders/{id}/children",
            get(list_vault_children).policy(SECURITY),
        )
        .route("/folders", post(create_vault_folder).policy(SECURITY))
        .route("/files", post(upload_vault_file).policy(SECURITY))
        .route(
            "/files/{id}/content",
            get(download_vault_file).policy(SECURITY),
        )
        .route(
            "/items/{kind}/{id}",
            patch(update_vault_item).policy(SECURITY),
        )
        .route(
            "/items/{kind}/{id}",
            delete(delete_vault_item).policy(SECURITY),
        )
}

pub(super) fn bad_request(what: &'static str) -> AppError {
    AppError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid vault request: {what}"),
        "InvalidInput",
    )
}

pub(super) fn decode(field: &'static str, value: &str) -> Result<Vec<u8>, AppError> {
    B64.decode(value.trim()).map_err(|_| bad_request(field))
}

fn parse_kind(kind: &str) -> Result<VaultItemKind, AppError> {
    VaultItemKind::parse(kind).ok_or_else(|| bad_request("kind"))
}

fn drive_to_dto(d: VaultDrive) -> VaultDriveDto {
    VaultDriveDto {
        drive_id: d.drive_id,
        root_folder_id: d.root_folder_id,
        format: d.format,
        key_version: d.key_version,
        enc_meta: B64.encode(&d.enc_meta),
        wrap: B64.encode(&d.wrap.wrap),
        signature: B64.encode(&d.wrap.signature),
        wrapped_by: d.wrap.wrapped_by,
        quota_bytes: d.quota_bytes,
        used_bytes: d.used_bytes,
        created_at: d.created_at,
        role: d.role,
        rotation_due: d.rotation_due,
        key_history: d
            .key_history
            .into_iter()
            .map(|h| VaultKeyHistoryDto {
                key_version: h.key_version,
                sealed: B64.encode(&h.sealed),
            })
            .collect(),
    }
}

fn item_to_dto(i: VaultItem) -> VaultItemDto {
    VaultItemDto {
        id: i.id,
        kind: i.kind.as_str().to_owned(),
        parent_id: i.parent_id,
        key_version: i.key_version,
        enc_meta: i.enc_meta.as_deref().map(|m| B64.encode(m)),
        size: i.size,
        created_at: i.created_at,
        updated_at: i.updated_at,
    }
}

#[utoipa::path(
    get,
    path = "/api/vault/drives",
    responses(
        (status = 200, body = Vec<VaultDriveDto>, description = "The caller's vaults, each with the caller's wrapped copy of its key. Nothing here opens without the caller's unlocked key set"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "Vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn list_vault_drives(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<Vec<VaultDriveDto>>, AppError> {
    let drives = state
        .applications
        .vault_drive_service
        .list_drives(user.id)
        .await?;
    Ok(Json(drives.into_iter().map(drive_to_dto).collect()))
}

#[utoipa::path(
    post,
    path = "/api/vault/drives",
    request_body = CreateVaultDriveDto,
    responses(
        (status = 201, body = VaultDriveDto, description = "Vault created, owned by the caller"),
        (status = 400, description = "A field has the wrong size or format, the wrap is not the caller's own first key, or the caller has no vault key set yet", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Only members of the organization can create a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "Vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The id is taken", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn create_vault_drive(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<CreateVaultDriveDto>,
) -> Result<(StatusCode, Json<VaultDriveDto>), AppError> {
    let wrap = DriveKeyWrap {
        key_version: 1,
        wrap: decode("wrap", &body.wrap)?,
        signature: decode("signature", &body.signature)?,
        wrapped_by: user.id,
    };
    let drive = state
        .applications
        .vault_drive_service
        .create_drive(
            user.id,
            body.drive_id,
            decode("enc_meta", &body.enc_meta)?,
            wrap,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(drive_to_dto(drive))))
}

#[utoipa::path(
    get,
    path = "/api/vault/folders/{id}/children",
    params(("id" = Uuid, Path, description = "A folder inside a vault, or a vault's top folder")),
    responses(
        (status = 200, body = Vec<VaultItemDto>, description = "Folders first, then files, oldest first. Names are inside `enc_meta`"),
        (status = 400, description = "The folder is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such folder for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn list_vault_children(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<VaultItemDto>>, AppError> {
    let items = state
        .applications
        .vault_drive_service
        .list_children(user.id, id)
        .await?;
    Ok(Json(items.into_iter().map(item_to_dto).collect()))
}

#[utoipa::path(
    post,
    path = "/api/vault/folders",
    request_body = CreateVaultFolderDto,
    responses(
        (status = 201, body = VaultItemDto, description = "Folder created"),
        (status = 400, description = "A field has the wrong size or format, the key version is not the vault's current one, or the parent is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such parent folder for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The id is taken", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn create_vault_folder(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<CreateVaultFolderDto>,
) -> Result<(StatusCode, Json<VaultItemDto>), AppError> {
    let enc_meta = decode("enc_meta", &body.enc_meta)?;
    let item = state
        .applications
        .vault_drive_service
        .create_folder(
            user.id,
            body.id,
            body.parent_id,
            body.key_version,
            &enc_meta,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(item_to_dto(item))))
}

/// Reads the body until the checked part of the file header is in hand.
/// Returns what was read and the rest of the stream.
async fn peek_header(
    body: Body,
) -> Result<
    (
        Bytes,
        impl futures::Stream<Item = Result<Bytes, axum::Error>> + Send,
    ),
    AppError,
> {
    let mut rest = Box::pin(BodyStream::new(body).filter_map(|item| async move {
        match item {
            Ok(frame) => frame.into_data().ok().map(Ok),
            Err(e) => Some(Err(e)),
        }
    }));
    let mut head = BytesMut::new();
    while head.len() < FILE_HEADER_CHECKED_LEN {
        match rest.next().await {
            Some(Ok(bytes)) => head.extend_from_slice(&bytes),
            Some(Err(e)) => {
                return Err(AppError::bad_request(format!("Upload interrupted: {e}")));
            }
            None => break,
        }
    }
    Ok((head.freeze(), rest))
}

#[utoipa::path(
    post,
    path = "/api/vault/files",
    params(
        UploadVaultFileQuery,
        ("X-OxiCloud-Vault-Meta" = String, Header, description = "Base64, 29 to 4096 bytes: the file's name, type, size and date, encrypted"),
    ),
    request_body(content_type = "application/octet-stream", description = "The file, encrypted in the browser in the vault file layout: a 112-byte header naming the vault, the file id and the key version, then the encrypted chunks"),
    responses(
        (status = 201, body = VaultItemDto, description = "File stored"),
        (status = 400, description = "The bytes are not in the vault file layout for this vault, file id and key version, a field has the wrong size, or the parent is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such parent folder for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The id is taken", body = crate::interfaces::errors::ApiErrorBody),
        (status = 413, description = "Larger than this server accepts in one request", body = crate::interfaces::errors::ApiErrorBody),
        (status = 507, description = "Over quota", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn upload_vault_file(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Query(query): Query<UploadVaultFileQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<VaultItemDto>), AppError> {
    let service = &state.applications.vault_drive_service;
    let enc_meta = headers
        .get(VAULT_META_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| bad_request("X-OxiCloud-Vault-Meta"))
        .and_then(|v| decode("X-OxiCloud-Vault-Meta", v))?;

    // Permission, sizes and key version before a byte of the file is read.
    let ticket = service
        .admit_upload(
            user.id,
            query.id,
            query.parent_id,
            query.key_version,
            &enc_meta,
        )
        .await?;

    // Then the public start of the file, before anything is stored.
    let (head, rest) = peek_header(body).await?;
    service.check_upload_header(user.id, &ticket, &head)?;

    let name = ticket.file_id.to_string();
    let source = stream::once(async move { Ok::<_, axum::Error>(head) }).chain(rest);
    let ingested = upload_ingest::ingest_stream_to_cas(
        source,
        &state.core.blob_handler,
        &name,
        "application/octet-stream",
        state.core.config.storage.direct_put_limit(),
        None,
    )
    .await?;

    if ingested.size < FILE_MIN_LEN {
        upload_ingest::discard_ingested(&state.core.blob_handler, &ingested).await;
        service.check_upload_header(user.id, &ticket, &[])?;
        return Err(bad_request("file"));
    }
    if let Err(e) = service.check_quota(user.id, &ticket, ingested.size).await {
        upload_ingest::discard_ingested(&state.core.blob_handler, &ingested).await;
        return Err(e.into());
    }

    let stored = ingested.client_encrypted();
    match service
        .commit_file(user.id, &ticket, &stored.hash, stored.size, &enc_meta)
        .await
    {
        Ok(item) => Ok((StatusCode::CREATED, Json(item_to_dto(item)))),
        Err(e) => {
            upload_ingest::discard_ingested(&state.core.blob_handler, &ingested).await;
            Err(e.into())
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/vault/files/{id}/content",
    params(("id" = Uuid, Path, description = "A file inside a vault")),
    responses(
        (status = 200, content_type = "application/octet-stream", description = "The file as stored: encrypted. Only a browser holding the vault's key can open it"),
        (status = 400, description = "The file is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such file for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn download_vault_file(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let (hash, size) = state
        .applications
        .vault_drive_service
        .file_blob(user.id, id)
        .await?;
    let stream = state.core.blob_handler.read_blob_stream(&hash).await?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        // Ciphertext is only ever handed to the app's own code.
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_DISPOSITION, "attachment")
        .body(Body::from_stream(stream))
        .map_err(|e| AppError::internal_error(format!("response: {e}")))
}

#[utoipa::path(
    patch,
    path = "/api/vault/items/{kind}/{id}",
    params(
        ("kind" = String, Path, description = "`file` or `folder`"),
        ("id" = Uuid, Path, description = "The item"),
    ),
    request_body = UpdateVaultItemDto,
    responses(
        (status = 204, description = "Renamed, moved, or both"),
        (status = 400, description = "A field has the wrong size or format, the destination is in another drive or below the folder itself, or the item is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such item or destination for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn update_vault_item(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((kind, id)): Path<(String, Uuid)>,
    Json(body): Json<UpdateVaultItemDto>,
) -> Result<StatusCode, AppError> {
    let kind = parse_kind(&kind)?;
    let enc_meta = decode("enc_meta", &body.enc_meta)?;
    state
        .applications
        .vault_drive_service
        .update_item(
            user.id,
            kind,
            id,
            body.key_version,
            &enc_meta,
            body.parent_id,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/api/vault/items/{kind}/{id}",
    params(
        ("kind" = String, Path, description = "`file` or `folder`"),
        ("id" = Uuid, Path, description = "The item"),
    ),
    responses(
        (status = 204, description = "Deleted for good, a folder with everything in it. A vault has no trash"),
        (status = 400, description = "The item is not in a vault", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such item for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn delete_vault_item(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((kind, id)): Path<(String, Uuid)>,
) -> Result<StatusCode, AppError> {
    let kind = parse_kind(&kind)?;
    state
        .applications
        .vault_drive_service
        .delete_item(user.id, kind, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
