//! Vault keys: a person's key set for end-to-end encrypted drives.
//!
//! * `GET  /api/vault/status`               is it on, and has the caller a key set
//! * `GET  /api/vault/keys`                 the caller's own key set and wraps
//! * `POST /api/vault/keys`                 store a first key set (once)
//! * `PUT  /api/vault/keys/wraps/{method}`  replace the passphrase or recovery wrap
//!
//! Thin: authenticate, decode base64, then `VaultKeyService`. There is
//! no id in any path: a person reaches their own key set and nobody
//! else's. All of it is `security` scope, the caller's own credentials,
//! which an app password, a device sign-in and an AI app do not carry.
//! See `docs/architecture/vault-keys.md`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::application::dtos::vault_key_dto::{
    CreateVaultKeysDto, ReplaceVaultKeyWrapDto, VaultKdfDto, VaultKeyWrapDto, VaultKeyWrapInputDto,
    VaultKeysDto, VaultStatusDto,
};
use crate::application::ports::scope_ports::{Condition, Scope};
use crate::application::ports::vault_key_ports::{
    StoredVaultKeys, VERIFIER_LEN, VaultKeySet, VaultKeyWrap, WrapKdf, WrapMethod,
};
use crate::common::di::AppState;
use crate::interfaces::api::policy_router::{GatedRouter, get, post, put};
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::auth::AuthUser;

/// The caller's own credentials, read or write by verb.
const SECURITY: [Condition; 1] = [Condition::scope_by_verb(Scope::Security)];

/// Nested at `/api/vault`, which this router owns whole.
pub fn routes() -> GatedRouter<Arc<AppState>> {
    GatedRouter::new()
        .route("/status", get(get_vault_status).policy(SECURITY))
        .route("/keys", get(get_vault_keys).policy(SECURITY))
        .route("/keys", post(create_vault_keys).policy(SECURITY))
        .route(
            "/keys/wraps/{method}",
            put(replace_vault_key_wrap).policy(SECURITY),
        )
}

fn bad_request(what: &'static str) -> AppError {
    AppError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid vault key request: {what}"),
        "InvalidInput",
    )
}

fn decode(field: &'static str, value: &str) -> Result<Vec<u8>, AppError> {
    B64.decode(value.trim()).map_err(|_| bad_request(field))
}

fn decode_verifier(value: &str) -> Result<[u8; VERIFIER_LEN], AppError> {
    decode("verifier", value)?
        .try_into()
        .map_err(|_| bad_request("verifier"))
}

fn wrap_from_dto(method: WrapMethod, dto: &VaultKeyWrapInputDto) -> Result<VaultKeyWrap, AppError> {
    let kdf = match (
        dto.kdf.name.as_str(),
        dto.kdf.memory_kib,
        dto.kdf.iterations,
        dto.kdf.parallelism,
    ) {
        ("argon2id", Some(memory_kib), Some(iterations), Some(parallelism)) => WrapKdf::Argon2id {
            memory_kib,
            iterations,
            parallelism,
        },
        ("hkdf-sha256", None, None, None) => WrapKdf::HkdfSha256,
        _ => return Err(bad_request("kdf")),
    };
    Ok(VaultKeyWrap {
        method,
        kdf,
        salt: decode("salt", &dto.salt)?,
        wrapped_master: decode("wrapped_master", &dto.wrapped_master)?,
    })
}

fn kdf_to_dto(kdf: WrapKdf) -> VaultKdfDto {
    match kdf {
        WrapKdf::Argon2id {
            memory_kib,
            iterations,
            parallelism,
        } => VaultKdfDto {
            name: "argon2id".to_owned(),
            memory_kib: Some(memory_kib),
            iterations: Some(iterations),
            parallelism: Some(parallelism),
        },
        WrapKdf::HkdfSha256 => VaultKdfDto {
            name: "hkdf-sha256".to_owned(),
            memory_kib: None,
            iterations: None,
            parallelism: None,
        },
    }
}

fn keys_to_dto(stored: StoredVaultKeys) -> VaultKeysDto {
    VaultKeysDto {
        format: stored.set.format,
        kem_public: B64.encode(&stored.set.kem_public),
        sig_public: B64.encode(&stored.set.sig_public),
        key_proof: B64.encode(&stored.set.key_proof),
        wrapped_private: B64.encode(&stored.set.wrapped_private),
        wraps: stored
            .wraps
            .into_iter()
            .map(|w| VaultKeyWrapDto {
                method: w.wrap.method.as_str().to_owned(),
                kdf: kdf_to_dto(w.wrap.kdf),
                salt: B64.encode(&w.wrap.salt),
                wrapped_master: B64.encode(&w.wrap.wrapped_master),
                created_at: w.created_at,
            })
            .collect(),
        created_at: stored.created_at,
        updated_at: stored.updated_at,
    }
}

#[utoipa::path(
    get,
    path = "/api/vault/status",
    responses(
        (status = 200, body = VaultStatusDto, description = "Whether vault keys are on for this server and whether the caller has set up a key set"),
        (status = 401, description = "Authentication required"),
    ),
    tag = "vault",
)]
pub async fn get_vault_status(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<VaultStatusDto>, AppError> {
    let (enabled, has_keys) = state.applications.vault_key_service.status(user.id).await?;
    Ok(Json(VaultStatusDto { enabled, has_keys }))
}

#[utoipa::path(
    get,
    path = "/api/vault/keys",
    responses(
        (status = 200, body = VaultKeysDto, description = "The caller's own key set: public halves, the wrapped private halves and one wrapped master key per unlock method. Nothing here opens without a secret the server never receives"),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "The caller has no key set yet, or vault keys are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn get_vault_keys(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
) -> Result<Json<VaultKeysDto>, AppError> {
    let stored = state.applications.vault_key_service.get(user.id).await?;
    Ok(Json(keys_to_dto(stored)))
}

#[utoipa::path(
    post,
    path = "/api/vault/keys",
    request_body = CreateVaultKeysDto,
    responses(
        (status = 201, body = VaultKeysDto, description = "Key set stored"),
        (status = 400, description = "A field has the wrong size, the format is unknown, or the passphrase wrap is stretched below the floor (Argon2id, 64 MiB, 3 passes)", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 404, description = "Vault keys are off on this server", body = crate::interfaces::errors::ApiErrorBody),
        (status = 409, description = "The caller already has a key set. It is never overwritten", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn create_vault_keys(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Json(body): Json<CreateVaultKeysDto>,
) -> Result<(StatusCode, Json<VaultKeysDto>), AppError> {
    let set = VaultKeySet {
        format: body.format,
        kem_public: decode("kem_public", &body.kem_public)?,
        sig_public: decode("sig_public", &body.sig_public)?,
        key_proof: decode("key_proof", &body.key_proof)?,
        wrapped_private: decode("wrapped_private", &body.wrapped_private)?,
    };
    let verifier = decode_verifier(&body.verifier)?;
    let passphrase = wrap_from_dto(WrapMethod::Passphrase, &body.wraps.passphrase)?;
    let recovery = wrap_from_dto(WrapMethod::Recovery, &body.wraps.recovery)?;
    let stored = state
        .applications
        .vault_key_service
        .create(user.id, set, &verifier, passphrase, recovery)
        .await?;
    Ok((StatusCode::CREATED, Json(keys_to_dto(stored))))
}

#[utoipa::path(
    put,
    path = "/api/vault/keys/wraps/{method}",
    params(("method" = String, Path, description = "`passphrase` or `recovery`")),
    request_body = ReplaceVaultKeyWrapDto,
    responses(
        (status = 204, description = "Wrap replaced. The old passphrase or recovery phrase no longer opens the key set"),
        (status = 400, description = "Unknown method, a field of the wrong size, or stretching below the floor", body = crate::interfaces::errors::ApiErrorBody),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "The verifier does not match: this browser has not unlocked the key set", body = crate::interfaces::errors::ApiErrorBody),
        (status = 404, description = "The caller has no key set, or vault keys are off on this server", body = crate::interfaces::errors::ApiErrorBody),
    ),
    tag = "vault",
)]
pub async fn replace_vault_key_wrap(
    State(state): State<Arc<AppState>>,
    user: AuthUser,
    Path(method): Path<String>,
    Json(body): Json<ReplaceVaultKeyWrapDto>,
) -> Result<StatusCode, AppError> {
    let method = WrapMethod::parse(&method).ok_or_else(|| bad_request("method"))?;
    let unlocked_with =
        WrapMethod::parse(&body.unlocked_with).ok_or_else(|| bad_request("unlocked_with"))?;
    let verifier = decode_verifier(&body.verifier)?;
    let wrap = wrap_from_dto(method, &body.wrap)?;
    state
        .applications
        .vault_key_service
        .replace_wrap(user.id, &verifier, unlocked_with, wrap)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
