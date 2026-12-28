# =============================================================
# OxiNimbus — vault keys with the operator's switch OFF
# =============================================================
# Runs in a pass started with OXICLOUD_ENABLE_VAULTS=false, which
# is also the default. Off must mean off at the routes, not only
# in the web app: a server whose operator never turned the
# feature on must not take anybody's key material.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }

HTTP 200
[Captures]
token: jsonpath "$.access_token"

GET {{base_url}}/api/config

HTTP 200
[Asserts]
jsonpath "$.features.vaults" == false

# `status` still answers, so the web app can tell "off" from "broken".
GET {{base_url}}/api/vault/status
Authorization: Bearer {{token}}

HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.has_keys" == false

GET {{base_url}}/api/vault/keys
Authorization: Bearer {{token}}

HTTP 404

POST {{base_url}}/api/vault/keys
Authorization: Bearer {{token}}
Content-Type: application/json
{
  "format": 1,
  "kem_public": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ==",
  "sig_public": "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=",
  "key_proof": "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAw==",
  "wrapped_private": "BAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE",
  "verifier": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=",
  "wraps": {
    "passphrase": { "kdf": { "name": "argon2id", "memory_kib": 65536, "iterations": 3, "parallelism": 4 }, "salt": "BwcHBwcHBwcHBwcHBwcHBw==", "wrapped_master": "CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI" },
    "recovery":   { "kdf": { "name": "hkdf-sha256" }, "salt": "CwsLCwsLCwsLCwsLCwsLCwsLCwsLCwsLCwsLCwsLCws=", "wrapped_master": "DAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM" }
  }
}

HTTP 404

PUT {{base_url}}/api/vault/keys/wraps/passphrase
Authorization: Bearer {{token}}
Content-Type: application/json
{
  "verifier": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU=",
  "unlocked_with": "passphrase",
  "wrap": { "kdf": { "name": "argon2id", "memory_kib": 65536, "iterations": 3, "parallelism": 4 }, "salt": "BwcHBwcHBwcHBwcHBwcHBw==", "wrapped_master": "CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI" }
}

HTTP 404

# ─────────────────────────────────────────────────────────────
# The doors for what is inside a vault are off with the switch too:
# no list, no new vault, nothing read, changed or deleted. 404 on
# each, before the body or the id is looked at, so the filler here
# is never checked.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/vault/drives
Authorization: Bearer {{token}}

HTTP 404

POST {{base_url}}/api/vault/drives
Authorization: Bearer {{token}}
Content-Type: application/json
{ "drive_id": "7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a11", "enc_meta": "AA==", "wrap": "AA==", "signature": "AA==" }

HTTP 404

GET {{base_url}}/api/vault/folders/7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a11/children
Authorization: Bearer {{token}}

HTTP 404

POST {{base_url}}/api/vault/folders
Authorization: Bearer {{token}}
Content-Type: application/json
{ "id": "7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a12", "parent_id": "7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a11", "key_version": 1, "enc_meta": "AA==" }

HTTP 404

POST {{base_url}}/api/vault/files?id=7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a13&parent_id=7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a11&key_version=1
Authorization: Bearer {{token}}
Content-Type: application/octet-stream
X-OxiCloud-Vault-Meta: AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ==
```
not a vault file
```

HTTP 404

GET {{base_url}}/api/vault/files/7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a13/content
Authorization: Bearer {{token}}

HTTP 404

PATCH {{base_url}}/api/vault/items/file/7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a13
Authorization: Bearer {{token}}
Content-Type: application/json
{ "enc_meta": "AA==", "key_version": 1 }

HTTP 404

DELETE {{base_url}}/api/vault/items/folder/7b0f8a52-3d0e-4c57-9a35-5f0b6f1c0a11
Authorization: Bearer {{token}}

HTTP 404
