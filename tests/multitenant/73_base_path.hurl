# =============================================================
# OxiCloud — permissions when served under OXICLOUD_BASE_PATH
# =============================================================
# run.sh restarted the server with `OXICLOUD_BASE_PATH=/cloud`;
# `cloud_url` carries it. The permission gate looked its declarations up
# under the prefixed path and found none, so every operation fell back to
# "any signed-in user, any scope": a plain user reached the administration
# API, and a read-only app password could write. Nothing ran the server
# under a base path, so no test saw it.
# =============================================================

# ── 1. Administration stays with administrators ───────────────

POST {{cloud_url}}/api/auth/login
Host: {{platform_host}}
Content-Type: application/json
{ "username": "root", "password": "RootPassword1!" }
HTTP 200
[Captures]
root_token: jsonpath "$.access_token"

POST {{cloud_url}}/api/admin/users
Host: {{platform_host}}
Authorization: Bearer {{root_token}}
Content-Type: application/json
{ "username": "bp-plain", "password": "PlainPassword1!", "email": "bp-plain@platform.test", "role": "user" }
HTTP 201
[Captures]
plain_id: jsonpath "$.user.id"

POST {{cloud_url}}/api/auth/login
Host: {{platform_host}}
Content-Type: application/json
{ "username": "bp-plain", "password": "PlainPassword1!" }
HTTP 200
[Captures]
plain_token: jsonpath "$.access_token"

GET {{cloud_url}}/api/admin/settings/oidc
Host: {{platform_host}}
Authorization: Bearer {{plain_token}}
HTTP 403

PUT {{cloud_url}}/api/admin/settings/oidc
Host: {{platform_host}}
Authorization: Bearer {{plain_token}}
Content-Type: application/json
{}
HTTP 403

# The gate refuses the caller, not the path.
GET {{cloud_url}}/api/admin/settings/oidc
Host: {{platform_host}}
Authorization: Bearer {{root_token}}
HTTP 200

# The same on a tenant's own hostname.
POST {{cloud_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "tusmate", "password": "TusMatePassword1!" }
HTTP 200
[Captures]
mate_token: jsonpath "$.access_token"

GET {{cloud_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{mate_token}}
HTTP 403


# ── 2. A read-only app password stays read-only ───────────────

POST {{cloud_url}}/api/auth/app-passwords
Host: {{a_host}}
Authorization: Bearer {{mate_token}}
Content-Type: application/json
{ "label": "read only" }
HTTP 200
[Captures]
ro_id: jsonpath "$.id"
ro_app: jsonpath "$.password"

PUT {{cloud_url}}/remote.php/dav/files/tusmate/under-cloud.txt
Host: {{a_host}}
[BasicAuth]
tusmate: {{ro_app}}
`written with full rights`
HTTP 201

PATCH {{cloud_url}}/api/auth/app-passwords/{{ro_id}}
Host: {{a_host}}
Authorization: Bearer {{mate_token}}
Content-Type: application/json
{ "scopes": "oxicloud:files:ro" }
HTTP 200

PUT {{cloud_url}}/remote.php/dav/files/tusmate/under-cloud.txt
Host: {{a_host}}
[BasicAuth]
tusmate: {{ro_app}}
`overwritten`
HTTP 403

PUT {{cloud_url}}/webdav/under-cloud.txt
Host: {{a_host}}
[BasicAuth]
tusmate: {{ro_app}}
`overwritten`
HTTP 403

POST {{cloud_url}}/remote.php/dav/files/tusmate/
Host: {{a_host}}
Tus-Resumable: 1.0.0
Upload-Length: 11
Upload-Metadata: filename dW5kZXItY2xvdWQudHh0
Content-Type: application/offset+octet-stream
[BasicAuth]
tusmate: {{ro_app}}
`overwritten`
HTTP 403

GET {{cloud_url}}/remote.php/dav/files/tusmate/under-cloud.txt
Host: {{a_host}}
[BasicAuth]
tusmate: {{ro_app}}
HTTP 200
[Asserts]
body == "written with full rights"


# ── 3. The way out of a forced password change ────────────────
# `/api/auth/me` and the change itself are let through by path; under a
# base path they were refused with everything else.

PUT {{cloud_url}}/api/admin/users/{{plain_id}}/password
Host: {{platform_host}}
Authorization: Bearer {{root_token}}
Content-Type: application/json
{ "new_password": "TemporaryPassword1!" }
HTTP 200

POST {{cloud_url}}/api/auth/login
Host: {{platform_host}}
Content-Type: application/json
{ "username": "bp-plain", "password": "TemporaryPassword1!" }
HTTP 200
[Captures]
temp_token: jsonpath "$.access_token"

GET {{cloud_url}}/api/folders
Host: {{platform_host}}
Authorization: Bearer {{temp_token}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "PasswordChangeRequired"

GET {{cloud_url}}/api/auth/me
Host: {{platform_host}}
Authorization: Bearer {{temp_token}}
HTTP 200
[Asserts]
jsonpath "$.force_password_change" == true
