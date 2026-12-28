//! Shared vaults: who holds a vault's key.
//!
//! * `GET    /api/vault/people/{user_id}/keys`           a person's public keys
//! * `GET    /api/vault/drives/{id}/members`             who is in the vault
//! * `POST   /api/vault/drives/{id}/members`             add a person, with their copy of the key
//! * `PATCH  /api/vault/drives/{id}/members/{user_id}`   change a role
//! * `POST   /api/vault/drives/{id}/key`                 replace the key, and take a person out
//! * `POST   /api/vault/drives/{id}/leave`               leave the vault
//! * `PUT    /api/vault/drives/{id}/own-key`             the caller's copy, wrapped again by the caller
//! * `GET    /api/vault/pins`                            keys the caller has seen
//! * `PUT    /api/vault/pins/{subject_id}`               record one
//!
//! Thin, like `vault_drive_handler`: decode, then `VaultDriveService`,
//! which holds every check. These are the only doors that change a
//! vault's members; the ordinary drive-member doors refuse a vault. See
//! `docs/architecture/vault-sharing.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use uuid::Uuid;

use super::vault_drive_handler::decode;
use crate::application::dtos::vault_drive_dto::{
    AddVaultMemberDto, AdoptVaultKeyDto, PutVaultKeyPinDto, RotateVaultKeyDto,
    SetVaultMemberRoleDto, VaultKeyPinDto, VaultMemberDto, VaultMembersDto, VaultPersonKeysDto,
};
use crate::application::ports::scope_ports::{Condition, Scope};
use crate::application::ports::vault_drive_ports::{KeyPin, KeyRotation, MemberKeyWrap};
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, patch, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

const SECURITY: [Condition; 1] = [Condition::scope_by_verb(Scope::Security)];

/// Merged into the `/api/vault` nest beside the key and drive routes.
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route(
            "/people/{user_id}/keys",
            get(get_vault_person_keys).policy(SECURITY),
        )
        .route(
            "/drives/{id}/members",
            get(list_vault_members).policy(SECURITY),
        )
        .route(
            "/drives/{id}/members",
            post(add_vault_member).policy(SECURITY),
        )
        .route(
            "/drives/{id}/members/{user_id}",
            patch(set_vault_member_role).policy(SECURITY),
        )
        .route("/drives/{id}/key", post(rotate_vault_key).policy(SECURITY))
        .route("/drives/{id}/leave", post(leave_vault).policy(SECURITY))
        .route(
            "/drives/{id}/own-key",
            put(adopt_vault_key).policy(SECURITY),
        )
        .route("/pins", get(list_vault_key_pins).policy(SECURITY))
        .route(
            "/pins/{subject_id}",
            put(put_vault_key_pin).policy(SECURITY),
        )
}

#[utoipa::path(
    get,
    path = "/api/vault/people/{user_id}/keys",
    params(("user_id" = Uuid, Path, description = "A person of the caller's organization")),
    responses(
        (status = 200, body = VaultPersonKeysDto, description = "The person's public keys. The browser checks `key_proof` and compares the key with the one it saw before"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such person, they have no vault key set, the caller is a guest, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn get_vault_person_keys(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(user_id): Path<Uuid>,
) -> Result<Json<VaultPersonKeysDto>, AppError> {
    let keys = state
        .applications
        .vault_drive_service
        .person_keys(user.id, user_id)
        .await?;
    Ok(Json(VaultPersonKeysDto {
        user_id: keys.user_id,
        username: keys.username,
        format: keys.format,
        kem_public: B64.encode(&keys.kem_public),
        sig_public: B64.encode(&keys.sig_public),
        key_proof: B64.encode(&keys.key_proof),
    }))
}

#[utoipa::path(
    get,
    path = "/api/vault/drives/{id}/members",
    params(("id" = Uuid, Path, description = "A vault")),
    responses(
        (status = 200, body = VaultMembersDto, description = "The people in the vault"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn list_vault_members(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(drive_id): Path<Uuid>,
) -> Result<Json<VaultMembersDto>, AppError> {
    let listed = state
        .applications
        .vault_drive_service
        .members(user.id, drive_id)
        .await?;
    Ok(Json(VaultMembersDto {
        members: listed
            .members
            .into_iter()
            .map(|m| VaultMemberDto {
                user_id: m.user_id,
                username: m.username,
                role: m.role,
                has_key: m.has_key,
            })
            .collect(),
        rotation_due: listed.rotation_due,
    }))
}

#[utoipa::path(
    post,
    path = "/api/vault/drives/{id}/members",
    params(("id" = Uuid, Path, description = "A vault")),
    request_body = AddVaultMemberDto,
    responses(
        (status = 204, description = "The person is a member and holds a copy of the key"),
        (status = 400, description = "A field has the wrong size or format, the person has no vault key set or is a guest, the key was replaced in the meantime, or the caller holds no copy of the key", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault for the caller, the caller is not an owner, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn add_vault_member(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(drive_id): Path<Uuid>,
    Json(body): Json<AddVaultMemberDto>,
) -> Result<StatusCode, AppError> {
    let wrap = MemberKeyWrap {
        user_id: body.user_id,
        wrap: decode("wrap", &body.wrap)?,
        signature: decode("signature", &body.signature)?,
    };
    state
        .applications
        .vault_drive_service
        .add_member(user.id, drive_id, &body.role, body.key_version, wrap)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    patch,
    path = "/api/vault/drives/{id}/members/{user_id}",
    params(
        ("id" = Uuid, Path, description = "A vault"),
        ("user_id" = Uuid, Path, description = "A member"),
    ),
    request_body = SetVaultMemberRoleDto,
    responses(
        (status = 204, description = "Role changed"),
        (status = 400, description = "Unknown role, the vault would have no active owner, or the caller holds no copy of the key", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault or member for the caller, the caller is not an owner, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn set_vault_member_role(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path((drive_id, user_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<SetVaultMemberRoleDto>,
) -> Result<StatusCode, AppError> {
    state
        .applications
        .vault_drive_service
        .set_member_role(user.id, drive_id, user_id, &body.role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/vault/drives/{id}/key",
    params(("id" = Uuid, Path, description = "A vault")),
    request_body = RotateVaultKeyDto,
    responses(
        (status = 204, description = "The vault has a new key. Every copy of the old one is gone from the server, and the person named in `remove` is no longer a member"),
        (status = 400, description = "A field has the wrong size or format, the version is not the next one, a copy is for somebody who is not a member, the caller's own copy is missing, the vault would have no active owner, or the caller holds no copy of the key", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault for the caller, the caller is not an owner, the person to remove is not a member, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn rotate_vault_key(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(drive_id): Path<Uuid>,
    Json(body): Json<RotateVaultKeyDto>,
) -> Result<StatusCode, AppError> {
    let mut wraps = Vec::with_capacity(body.wraps.len());
    for w in &body.wraps {
        wraps.push(MemberKeyWrap {
            user_id: w.user_id,
            wrap: decode("wrap", &w.wrap)?,
            signature: decode("signature", &w.signature)?,
        });
    }
    let rotation = KeyRotation {
        drive_id,
        key_version: body.key_version,
        enc_meta: decode("enc_meta", &body.enc_meta)?,
        previous_key: decode("previous_key", &body.previous_key)?,
        wraps,
        remove: body.remove,
        by: user.id,
    };
    state
        .applications
        .vault_drive_service
        .rotate_key(user.id, rotation)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/vault/drives/{id}/leave",
    params(("id" = Uuid, Path, description = "A vault")),
    responses(
        (status = 204, description = "The caller is no longer a member. The vault is marked for a new key"),
        (status = 400, description = "The caller is the vault's only active owner", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn leave_vault(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(drive_id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    state
        .applications
        .vault_drive_service
        .leave(user.id, drive_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/api/vault/drives/{id}/own-key",
    params(("id" = Uuid, Path, description = "A vault")),
    request_body = AdoptVaultKeyDto,
    responses(
        (status = 204, description = "The caller's copy of the key is now one the caller made and signed"),
        (status = 400, description = "A field has the wrong size or format, or the caller holds no copy of the key at that version", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such vault for the caller, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn adopt_vault_key(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(drive_id): Path<Uuid>,
    Json(body): Json<AdoptVaultKeyDto>,
) -> Result<StatusCode, AppError> {
    let wrap = MemberKeyWrap {
        user_id: user.id,
        wrap: decode("wrap", &body.wrap)?,
        signature: decode("signature", &body.signature)?,
    };
    state
        .applications
        .vault_drive_service
        .adopt_key(user.id, drive_id, body.key_version, wrap)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/vault/pins",
    responses(
        (status = 200, body = Vec<VaultKeyPinDto>, description = "The public keys the caller has seen for other people, each signed by the caller"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "Vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn list_vault_key_pins(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<Vec<VaultKeyPinDto>>, AppError> {
    let pins = state.applications.vault_drive_service.pins(user.id).await?;
    Ok(Json(
        pins.into_iter()
            .map(|p| VaultKeyPinDto {
                subject_id: p.subject_id,
                key_hash: B64.encode(&p.key_hash),
                signature: B64.encode(&p.signature),
            })
            .collect(),
    ))
}

#[utoipa::path(
    put,
    path = "/api/vault/pins/{subject_id}",
    params(("subject_id" = Uuid, Path, description = "The person whose key was seen")),
    request_body = PutVaultKeyPinDto,
    responses(
        (status = 204, description = "Recorded"),
        (status = 400, description = "A field has the wrong size or format", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "No such person, the caller is a guest, or vaults are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn put_vault_key_pin(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(subject_id): Path<Uuid>,
    Json(body): Json<PutVaultKeyPinDto>,
) -> Result<StatusCode, AppError> {
    let pin = KeyPin {
        subject_id,
        key_hash: decode("key_hash", &body.key_hash)?,
        signature: decode("signature", &body.signature)?,
    };
    state
        .applications
        .vault_drive_service
        .put_pin(user.id, pin)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
