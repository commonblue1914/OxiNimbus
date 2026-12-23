# =============================================================
# OxiNimbus multi-tenant — secure view per organization (M3 phase F)
# =============================================================
# Off until an organization's administrator turns it on. A turns it on
# and shares a picture with one of its members as a secure viewer, who
# sees it drawn with a watermark and cannot download it. B, still off,
# can neither grant the role nor have anything drawn, and finds nothing
# of A's. A switches off at the end. run.sh checks the switch rows and
# the audit lines.
# =============================================================

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordA1!" }
HTTP 200
[Captures]
a_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordB1!" }
HTTP 200
[Captures]
b_token: jsonpath "$.access_token"


# ── 1. Off by default, in every organization ──────────────────

GET {{base_url}}/api/admin/tenant/secure-view
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/admin/tenant/secure-view
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false


# ── 2. A turns it on; B is still off ──────────────────────────

PUT {{base_url}}/api/admin/tenant/secure-view
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

GET {{base_url}}/api/admin/tenant/secure-view
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false


# ── 3. In A: a member sees the picture drawn, never its bytes ─

POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "username": "sv-viewer", "password": "SecureViewerA1!", "email": "sv-viewer@a.test", "role": "user" }
HTTP 201
[Captures]
a_viewer: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "sv-viewer", "password": "SecureViewerA1!" }
HTTP 200
[Captures]
a_viewer_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Captures]
a_home: jsonpath "$[0].id"

POST {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "sv-a", "parent_id": "{{a_home}}" }
HTTP 201
[Captures]
a_folder: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[MultipartFormData]
folder_id: {{a_folder}}
file: file,fixtures/ocr-a.png; image/png
HTTP 201
[Captures]
a_png: jsonpath "$.id"

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_viewer}}" }, "resource": { "type": "file", "id": "{{a_png}}" }, "role": "secure_viewer" }
HTTP 201

GET {{base_url}}/api/secure-view/files/{{a_png}}/pages/1
Host: {{a_host}}
Authorization: Bearer {{a_viewer_token}}
HTTP 200
[Asserts]
header "Content-Type" == "image/png"
header "Cache-Control" == "private, no-store"

GET {{base_url}}/api/files/{{a_png}}
Host: {{a_host}}
Authorization: Bearer {{a_viewer_token}}
HTTP 403


# ── 4. In B (off): no grant, nothing drawn, nothing of A's ────

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "username": "sv-viewer", "password": "SecureViewerB1!", "email": "sv-viewer@b.test", "role": "user" }
HTTP 201
[Captures]
b_viewer: jsonpath "$.user.id"

GET {{base_url}}/api/folders
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Captures]
b_home: jsonpath "$[0].id"

POST {{base_url}}/api/folders
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "name": "sv-b", "parent_id": "{{b_home}}" }
HTTP 201
[Captures]
b_folder: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{b_host}}
Authorization: Bearer {{b_token}}
[MultipartFormData]
folder_id: {{b_folder}}
file: file,fixtures/ocr-a.png; image/png
HTTP 201
[Captures]
b_png: jsonpath "$.id"

POST {{base_url}}/api/grants
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{b_viewer}}" }, "resource": { "type": "file", "id": "{{b_png}}" }, "role": "secure_viewer" }
HTTP 409

GET {{base_url}}/api/secure-view/files/{{b_png}}/pages/1
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 403

# A's file does not exist on B's side, switch or no switch.
GET {{base_url}}/api/secure-view/files/{{a_png}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

GET {{base_url}}/api/secure-view/files/{{a_png}}/pages/1
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404


# ── 5. A switches off; its viewer sees nothing drawn ──────────

PUT {{base_url}}/api/admin/tenant/secure-view
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200

GET {{base_url}}/api/secure-view/files/{{a_png}}/pages/1
Host: {{a_host}}
Authorization: Bearer {{a_viewer_token}}
HTTP 403
