# =============================================================
# OxiNimbus multi-tenant — virus scan during the upload (M3 phase C)
# =============================================================
# run.sh restarted the server with `OXICLOUD_ANTIVIRUS_SCANNER=clamav`
# pointing at `fake-clamd`, which logs every scan and flags the marker
# `OXI-AV-TEST-INFECTED`. The server has a scanner; each organization
# decides whether its uploads use it, and in multi-tenant mode that is
# off until its administrator turns it on.
#
# A turns scanning on, B leaves it off. The same flagged file is then
# refused in A and stored in B. Each organization's quarantine is its
# own: B's administrator can neither see nor decide A's items, and A's
# release allows the bytes in A only. run.sh checks the scanner saw
# only A's uploads (and B's, once B turned scanning on).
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

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "alice", "password": "AlicePasswordB1!" }
HTTP 200
[Captures]
b_alice_token: jsonpath "$.access_token"


# ── 1. Off by default, in every organization ──────────────────

GET {{base_url}}/api/admin/tenant/antivirus
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.available" == true

GET {{base_url}}/api/admin/tenant/antivirus
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.available" == true

# A regular member can neither read nor flip it, nor see the quarantine.
PUT {{base_url}}/api/admin/tenant/antivirus
Host: {{b_host}}
Authorization: Bearer {{b_alice_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 403

GET {{base_url}}/api/admin/tenant/quarantine
Host: {{b_host}}
Authorization: Bearer {{b_alice_token}}
HTTP 403


# ── 2. A turns it on; B's stays off ───────────────────────────

PUT {{base_url}}/api/admin/tenant/antivirus
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

GET {{base_url}}/api/admin/tenant/antivirus
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false


# ── 3. The same file: refused in A, stored in B ───────────────

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Captures]
a_home: jsonpath "$[0].id"

GET {{base_url}}/api/folders
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Captures]
b_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[MultipartFormData]
folder_id: {{a_home}}
file: file,fixtures/av-infected.txt; text/plain
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[MultipartFormData]
folder_id: {{a_home}}
file: file,fixtures/av-clean.txt; text/plain
HTTP 201

PUT {{base_url}}/webdav/av-a.txt
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: text/plain
`OXI-AV-TEST-INFECTED tenant A over WebDAV`
HTTP 403

# B has scanning off: stored as sent, and never sent to the scanner.
POST {{base_url}}/api/files/upload
Host: {{b_host}}
Authorization: Bearer {{b_token}}
[MultipartFormData]
folder_id: {{b_home}}
file: file,fixtures/av-infected.txt; text/plain
HTTP 201


# ── 4. Each organization's quarantine is its own ──────────────

GET {{base_url}}/api/admin/tenant/quarantine
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2
[Captures]
a_rest_item: jsonpath "$[?(@.door == 'rest_upload')].id"
a_dav_item: jsonpath "$[?(@.door == 'webdav')].id"

GET {{base_url}}/api/admin/tenant/quarantine
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

# B's administrator, by id: the same 404 as an unknown item.
POST {{base_url}}/api/admin/tenant/quarantine/{{a_rest_item}}/release
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

DELETE {{base_url}}/api/admin/tenant/quarantine/{{a_rest_item}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

# Nor from the platform's hostname.
GET {{base_url}}/api/admin/tenant/quarantine
Host: {{platform_host}}
Authorization: Bearer {{a_token}}
HTTP 401


# ── 5. A's administrator decides ──────────────────────────────

POST {{base_url}}/api/admin/tenant/quarantine/{{a_rest_item}}/release
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Captures]
a_released: jsonpath "$.released_file_id"
[Asserts]
jsonpath "$.state" == "released"

GET {{base_url}}/api/files/{{a_released}}?metadata=true
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.name" == "av-infected.txt"
jsonpath "$.folder_id" == "{{a_home}}"

DELETE {{base_url}}/api/admin/tenant/quarantine/{{a_dav_item}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 204

# Released in A: the same bytes now pass in A.
PUT {{base_url}}/webdav/av-again.txt
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: text/plain
file,fixtures/av-infected.txt;
HTTP 201


# ── 6. B turns it on: A's release allows nothing in B ─────────

PUT {{base_url}}/api/admin/tenant/antivirus
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200

PUT {{base_url}}/webdav/av-b.txt
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: text/plain
file,fixtures/av-infected.txt;
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

GET {{base_url}}/api/admin/tenant/quarantine?state=held
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].file_name" == "av-b.txt"

# Off again, for the outage scenario (96): B must not depend on a scanner
# it does not use.
PUT {{base_url}}/api/admin/tenant/antivirus
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200
