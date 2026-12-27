# =============================================================
# OxiNimbus — virus scan during the upload (M3 phase C)
# =============================================================
# run.sh section 9 restarts the server with
#   OXICLOUD_ANTIVIRUS_SCANNER=clamav
#   OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET=tcp://127.0.0.1:<fake-clamd>
#   OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE=1KB      (1,000 bytes)
# against `fake-clamd` (src/bin/fake-clamd.rs), which flags any bytes
# holding the marker `OXI-AV-TEST-INFECTED` and logs every scan.
#
# Pins, per upload door: bytes the scanner flags are REFUSED (403,
# `ContentQuarantined`) and never become a file or a new version; they
# are held for the administrators. Every door is listed because the
# gate is called by each door separately: a door that forgot it would
# store infected bytes silently, which is exactly what this catches.
# Then the review: list, release (delivers where the upload was going,
# as the uploader, and allows those bytes from then on), a release that
# cannot deliver (stays held, 409), delete, the partly scanned list,
# and the switch.
#
# Single-tenant server: the switch is on by default.
# Variables from run.sh: mount_av_root (an empty directory).
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "av_user", "password": "AvUserPassword1!", "email": "av_user@example.com", "role": "user" }
HTTP 201
[Captures]
av_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "av_user", "password": "AvUserPassword1!" }
HTTP 200
[Captures]
av: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{av}}
HTTP 200
[Captures]
av_home: jsonpath "$[0].id"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{av}}
Content-Type: application/json
{ "label": "antivirus_scan" }
HTTP 200
[Captures]
nc_user: jsonpath "$.username"
nc_pass: jsonpath "$.password"


# ── 1. The switch ─────────────────────────────────────────────

GET {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.available" == true

# Administrators only, on every endpoint of the surface.
GET {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{av}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{av}}
Content-Type: application/json
{ "enabled": false }
HTTP 403

GET {{base_url}}/api/admin/tenant/quarantine
Authorization: Bearer {{av}}
HTTP 403

GET {{base_url}}/api/admin/tenant/antivirus/partly-scanned
Authorization: Bearer {{av}}
HTTP 403

# Closed body: a misspelt field must not read as "off".
PUT {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enable": false }
HTTP 422


# ── 2. Every upload door refuses flagged bytes ────────────────
# Each refusal is 403 `ContentQuarantined` naming the threat, and each
# file name is different so every door leaves its own held item.

# REST upload.
POST {{base_url}}/api/files/upload
Authorization: Bearer {{av}}
[MultipartFormData]
folder_id: {{av_home}}
file: file,fixtures/av-infected.txt; text/plain
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"
jsonpath "$.message" contains "Fake.Test.Signature"

# A clean file in the same place is stored as always (and is the
# target of the replace, PATCH and WOPI doors below).
POST {{base_url}}/api/files/upload
Authorization: Bearer {{av}}
[MultipartFormData]
folder_id: {{av_home}}
file: file,fixtures/hello.txt; text/plain
HTTP 201
[Captures]
clean_id: jsonpath "$.id"
clean_hash: jsonpath "$.content_hash"

# REST replace: the file keeps its content.
PUT {{base_url}}/api/files/{{clean_id}}/content
Authorization: Bearer {{av}}
[MultipartFormData]
file: file,fixtures/av-infected.txt; text/plain
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

GET {{base_url}}/api/files/{{clean_id}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.content_hash" == "{{clean_hash}}"

# REST chunked upload (deprecated door, still served).
POST {{base_url}}/api/uploads
Authorization: Bearer {{av}}
Content-Type: application/json
{ "filename": "av-chunked.txt", "folder_id": "{{av_home}}", "content_type": "text/plain",
  "total_size": 140, "chunk_size": 1048576 }
HTTP 201
[Captures]
chunked_id: jsonpath "$.upload_id"

PATCH {{base_url}}/api/uploads/{{chunked_id}}?chunk_index=0
Authorization: Bearer {{av}}
Content-Type: application/octet-stream
file,fixtures/av-infected.txt;
HTTP 200

POST {{base_url}}/api/uploads/{{chunked_id}}/complete
Authorization: Bearer {{av}}
Content-Type: application/json
{}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

# tus: the PATCH that delivers the last byte is refused, and the upload
# is over (a flagged file is not kept for a retry).
POST {{base_url}}/api/folders
Authorization: Bearer {{av}}
Content-Type: application/json
{ "name": "av-tus", "parent_id": "{{av_home}}" }
HTTP 201
[Captures]
tus_folder: jsonpath "$.id"
tus_folder_b64: jsonpath "$.id" utf8Encode base64Encode

POST {{base_url}}/api/uploads/tus
Authorization: Bearer {{av}}
Tus-Resumable: 1.0.0
Upload-Length: 24
Upload-Metadata: filename YXYtdHVzLnR4dA==,folder_id {{tus_folder_b64}}
HTTP 201
[Captures]
tus_up: header "Location"

PATCH {{base_url}}{{tus_up}}
Authorization: Bearer {{av}}
Tus-Resumable: 1.0.0
Upload-Offset: 0
Content-Type: application/offset+octet-stream
`OXI-AV-TEST-INFECTED tus`
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

HEAD {{base_url}}{{tus_up}}
Authorization: Bearer {{av}}
Tus-Resumable: 1.0.0
HTTP 404

# WebDAV PUT: nothing appears at the path.
PUT {{base_url}}/webdav/av-webdav.txt
Authorization: Bearer {{av}}
Content-Type: text/plain
`OXI-AV-TEST-INFECTED webdav`
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

GET {{base_url}}/webdav/av-webdav.txt
Authorization: Bearer {{av}}
HTTP 404

# Nextcloud PUT.
PUT {{base_url}}/remote.php/dav/files/{{nc_user}}/av-nc.txt
Content-Type: text/plain
[BasicAuth]
{{nc_user}}: {{nc_pass}}
`OXI-AV-TEST-INFECTED nextcloud`
HTTP 403

# Nextcloud PATCH (partial update): the patched result is scanned, and
# the file keeps its content.
PATCH {{base_url}}/remote.php/dav/files/{{nc_user}}/hello.txt
X-Update-Range: append
Content-Type: text/plain
[BasicAuth]
{{nc_user}}: {{nc_pass}}
`OXI-AV-TEST-INFECTED patch`
HTTP 403

GET {{base_url}}/api/files/{{clean_id}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.content_hash" == "{{clean_hash}}"

# Nextcloud chunked upload: the assembly (MOVE .file) is refused.
MKCOL {{base_url}}/remote.php/dav/uploads/{{nc_user}}/av-chunks
[BasicAuth]
{{nc_user}}: {{nc_pass}}
HTTP 201

PUT {{base_url}}/remote.php/dav/uploads/{{nc_user}}/av-chunks/00001
[BasicAuth]
{{nc_user}}: {{nc_pass}}
`OXI-AV-TEST-INFECTED nextcloud chunked`
HTTP 201

MOVE {{base_url}}/remote.php/dav/uploads/{{nc_user}}/av-chunks/.file
Destination: {{base_url}}/remote.php/dav/files/{{nc_user}}/av-ncchunk.txt
[BasicAuth]
{{nc_user}}: {{nc_pass}}
HTTP 403

# Delta upload: two loose chunks ("OXI-AV-TEST-" and "INFECTED delta
# door\n"; the marker spans both), then the commit is refused. Proves the
# gate reads a chunk manifest, not just a single blob.
PUT {{base_url}}/api/files/delta/chunks
Authorization: Bearer {{av}}
Content-Type: application/octet-stream
hex,0000000c4f58492d41562d544553542d00000014494e4645435445442064656c746120646f6f720a;
HTTP 200

POST {{base_url}}/api/files/delta/commit
Authorization: Bearer {{av}}
Content-Type: application/json
{
  "file_hash": "f838ffec74d659bd7edb49acc94602096b6c4e5cfbad49533a6a7ebafbde6b48",
  "chunks": [
    { "h": "2b1513fe1eaa4a66241135394e805931afe31e89dd7e22045664f8b39625e10b", "s": 12 },
    { "h": "513bdc708984f84fa28399e950da7c70a8d74f739cf451251583794bc57dbdeb", "s": 20 }
  ],
  "name": "av-delta.txt",
  "folder_id": "{{av_home}}"
}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

# WOPI PutFile (an editor saving): the file keeps its content.
GET {{base_url}}/api/wopi/editor-url?file_id={{clean_id}}&action=edit
Authorization: Bearer {{av}}
HTTP 200
[Captures]
wopi_token: jsonpath "$.access_token"

POST {{base_url}}/wopi/files/{{clean_id}}?access_token={{wopi_token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: av
HTTP 200

POST {{base_url}}/wopi/files/{{clean_id}}/contents?access_token={{wopi_token}}
X-WOPI-Lock: av
Content-Type: application/octet-stream
`OXI-AV-TEST-INFECTED wopi`
HTTP 403

POST {{base_url}}/wopi/files/{{clean_id}}?access_token={{wopi_token}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: av
HTTP 200

GET {{base_url}}/api/files/{{clean_id}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.content_hash" == "{{clean_hash}}"

# Upload-only link (drop). Uploaded by a visitor; a release delivers as
# the link's creator.
POST {{base_url}}/api/folders
Authorization: Bearer {{av}}
Content-Type: application/json
{ "name": "av-inbox", "parent_id": "{{av_home}}" }
HTTP 201
[Captures]
inbox_id: jsonpath "$.id"

POST {{base_url}}/api/shares
Authorization: Bearer {{av}}
Content-Type: application/json
{ "item_id": "{{inbox_id}}", "item_type": "folder", "permission": "upload_only" }
HTTP 201
[Captures]
drop_id: jsonpath "$.id"
drop_token: jsonpath "$.token"

# A throwaway session, signed out at once: its sign-out clears the cookie
# jar, so the drop upload below goes as an anonymous visitor.
POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "av_user", "password": "AvUserPassword1!" }
HTTP 200
[Captures]
throwaway: jsonpath "$.access_token"

POST {{base_url}}/api/auth/logout
Authorization: Bearer {{throwaway}}
HTTP 200

POST {{base_url}}/api/s/{{drop_token}}/upload
[MultipartFormData]
file: file,fixtures/av-infected.txt; text/plain
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

# The refused upload did not count against the link.
GET {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.upload.files_received" == 0
jsonpath "$.upload.bytes_received" == 0

# External folder (mount): the gate scans before a byte is written to
# the folder on disk.
GET {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
admin_drive: jsonpath "$[0].id"

POST {{base_url}}/api/admin/external-mounts
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "hurl-av-mount", "host_path": "{{mount_av_root}}", "read_only": false, "drive_id": "{{admin_drive}}" }
HTTP 201
[Captures]
mount_id: jsonpath "$.mount_folder_id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{admin_token}}
[MultipartFormData]
folder_id: {{mount_id}}
file: file,fixtures/av-mount.txt; text/plain
HTTP 403
[Asserts]
jsonpath "$.error_type" == "ContentQuarantined"

# Nothing reached the folder on disk (a mount listing reads the disk).
GET {{base_url}}/api/folders/{{mount_id}}/resources
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0


# ── 3. The quarantine ─────────────────────────────────────────

# Twelve held items: one per door.
GET {{base_url}}/api/admin/tenant/quarantine?state=held&limit=200
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 12
jsonpath "$[?(@.door == 'rest_upload')].door" == "rest_upload"
jsonpath "$[?(@.door == 'rest_replace')].door" == "rest_replace"
jsonpath "$[?(@.door == 'rest_chunked')].door" == "rest_chunked"
jsonpath "$[?(@.door == 'tus')].door" == "tus"
jsonpath "$[?(@.door == 'webdav')].door" == "webdav"
jsonpath "$[?(@.door == 'nextcloud')]" count == 2
jsonpath "$[?(@.door == 'nextcloud_chunked')].door" == "nextcloud_chunked"
jsonpath "$[?(@.door == 'delta')].door" == "delta"
jsonpath "$[?(@.door == 'wopi')].door" == "wopi"
jsonpath "$[?(@.door == 'drop')].door" == "drop"
jsonpath "$[?(@.door == 'external_mount')].door" == "external_mount"
jsonpath "$[?(@.door == 'rest_upload')].file_name" == "av-infected.txt"
jsonpath "$[?(@.door == 'rest_upload')].uploader_id" == "{{av_id}}"
jsonpath "$[?(@.door == 'rest_upload')].target_kind" == "folder"
jsonpath "$[?(@.door == 'rest_upload')].target_id" == "{{av_home}}"
jsonpath "$[?(@.door == 'rest_upload')].threat" == "Fake.Test.Signature"
jsonpath "$[?(@.door == 'rest_upload')].scanner" == "clamav"
jsonpath "$[?(@.door == 'rest_upload')].partial" == false
jsonpath "$[?(@.door == 'rest_upload')].attempts" == 1
jsonpath "$[?(@.door == 'rest_replace')].target_kind" == "file"
jsonpath "$[?(@.door == 'rest_replace')].target_id" == "{{clean_id}}"
jsonpath "$[?(@.door == 'tus')].target_id" == "{{tus_folder}}"
jsonpath "$[?(@.door == 'delta')].content_hash" == "f838ffec74d659bd7edb49acc94602096b6c4e5cfbad49533a6a7ebafbde6b48"
jsonpath "$[?(@.door == 'drop')].uploader_id" == null
jsonpath "$[?(@.door == 'drop')].deliver_as" == "{{av_id}}"
jsonpath "$[?(@.door == 'drop')].target_id" == "{{inbox_id}}"
jsonpath "$[?(@.door == 'external_mount')].target_kind" == "elsewhere"
[Captures]
q_rest: jsonpath "$[?(@.door == 'rest_upload')].id"
q_replace: jsonpath "$[?(@.door == 'rest_replace')].id"
q_tus: jsonpath "$[?(@.door == 'tus')].id"
q_webdav: jsonpath "$[?(@.door == 'webdav')].id"
q_drop: jsonpath "$[?(@.door == 'drop')].id"
q_mount: jsonpath "$[?(@.door == 'external_mount')].id"

GET {{base_url}}/api/admin/tenant/quarantine?state=infected
Authorization: Bearer {{admin_token}}
HTTP 400

# A sync client sending the same refused file again is one item, counted.
POST {{base_url}}/api/files/upload
Authorization: Bearer {{av}}
[MultipartFormData]
folder_id: {{av_home}}
file: file,fixtures/av-infected.txt; text/plain
HTTP 403

GET {{base_url}}/api/admin/tenant/quarantine?state=held&limit=200
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 12
jsonpath "$[?(@.id == '{{q_rest}}')].attempts" == 2


# ── 4. Release ────────────────────────────────────────────────

# Unknown and malformed ids: the same 404.
POST {{base_url}}/api/admin/tenant/quarantine/00000000-0000-4000-8000-00000000dead/release
Authorization: Bearer {{admin_token}}
HTTP 404

POST {{base_url}}/api/admin/tenant/quarantine/not-an-id/release
Authorization: Bearer {{admin_token}}
HTTP 404

POST {{base_url}}/api/admin/tenant/quarantine/{{q_rest}}/release
Authorization: Bearer {{av}}
HTTP 403

# The REST upload is delivered where it was going, as its uploader.
POST {{base_url}}/api/admin/tenant/quarantine/{{q_rest}}/release
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
released_file: jsonpath "$.released_file_id"
[Asserts]
jsonpath "$.state" == "released"
jsonpath "$.released_file_id" isString
jsonpath "$.decided_at" isString

GET {{base_url}}/api/files/{{released_file}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.name" == "av-infected.txt"
jsonpath "$.folder_id" == "{{av_home}}"
jsonpath "$.content_hash" == "e406241a7add97a035ed0be6b232902f93c31ef52d43e1fe8a7bd2659dfd63f0"

# Released once: the same bytes now pass in this organization, through
# any door, without another review.
PUT {{base_url}}/webdav/av-after-release.txt
Authorization: Bearer {{av}}
Content-Type: text/plain
file,fixtures/av-infected.txt;
HTTP 201

# The replace is delivered as a new version of the file it was for.
POST {{base_url}}/api/admin/tenant/quarantine/{{q_replace}}/release
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.released_file_id" == "{{clean_id}}"

GET {{base_url}}/api/files/{{clean_id}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.content_hash" == "e406241a7add97a035ed0be6b232902f93c31ef52d43e1fe8a7bd2659dfd63f0"

# A release that cannot be delivered stays held and says why: the tus
# upload's folder is gone (deleted, and the trash emptied).
DELETE {{base_url}}/api/folders/{{tus_folder}}
Authorization: Bearer {{av}}
HTTP 204

DELETE {{base_url}}/api/trash/empty
Authorization: Bearer {{av}}
HTTP 200

POST {{base_url}}/api/admin/tenant/quarantine/{{q_tus}}/release
Authorization: Bearer {{admin_token}}
HTTP 409
[Asserts]
jsonpath "$.message" contains "target_gone"

GET {{base_url}}/api/admin/tenant/quarantine?state=held&limit=200
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$[?(@.id == '{{q_tus}}')].state" == "held"

# The drop is delivered into the link's folder, as the link's creator.
POST {{base_url}}/api/admin/tenant/quarantine/{{q_drop}}/release
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
drop_file: jsonpath "$.released_file_id"

GET {{base_url}}/api/files/{{drop_file}}?metadata=true
Authorization: Bearer {{av}}
HTTP 200
[Asserts]
jsonpath "$.folder_id" == "{{inbox_id}}"

# An external folder's item has nowhere to be delivered: the release
# only allows its bytes, and the same upload then passes.
POST {{base_url}}/api/admin/tenant/quarantine/{{q_mount}}/release
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.state" == "released"
jsonpath "$.released_file_id" == null

POST {{base_url}}/api/files/upload
Authorization: Bearer {{admin_token}}
[MultipartFormData]
folder_id: {{mount_id}}
file: file,fixtures/av-mount.txt; text/plain
HTTP 201
[Captures]
mount_file: jsonpath "$.id"


# ── 5. Delete ─────────────────────────────────────────────────

DELETE {{base_url}}/api/admin/tenant/quarantine/{{q_webdav}}
Authorization: Bearer {{av}}
HTTP 403

DELETE {{base_url}}/api/admin/tenant/quarantine/{{q_webdav}}
Authorization: Bearer {{admin_token}}
HTTP 204

# Once: deleted items can be neither deleted again nor released.
DELETE {{base_url}}/api/admin/tenant/quarantine/{{q_webdav}}
Authorization: Bearer {{admin_token}}
HTTP 404

POST {{base_url}}/api/admin/tenant/quarantine/{{q_webdav}}/release
Authorization: Bearer {{admin_token}}
HTTP 404

GET {{base_url}}/api/admin/tenant/quarantine?state=deleted
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].id" == "{{q_webdav}}"
jsonpath "$[0].decided_at" isString

# Deleted, never released: the same bytes are still refused.
PUT {{base_url}}/webdav/av-webdav.txt
Authorization: Bearer {{av}}
Content-Type: text/plain
`OXI-AV-TEST-INFECTED webdav`
HTTP 403

GET {{base_url}}/api/admin/tenant/quarantine?state=released
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 4

# Paging.
GET {{base_url}}/api/admin/tenant/quarantine?limit=2
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2


# ── 6. A file larger than the scan limit ──────────────────────
# 1,077 bytes, the marker after byte 1,000: only the first 1,000 bytes
# are sent (run.sh checks fake-clamd's log), it passes and is stored,
# and it is listed for the administrators.
POST {{base_url}}/api/files/upload
Authorization: Bearer {{av}}
[MultipartFormData]
folder_id: {{av_home}}
file: file,fixtures/av-tail.txt; text/plain
HTTP 201
[Captures]
tail_id: jsonpath "$.id"

GET {{base_url}}/api/admin/tenant/antivirus/partly-scanned
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].file_id" == "{{tail_id}}"
jsonpath "$[0].name" == "av-tail.txt"
jsonpath "$[0].size" == 1077
jsonpath "$[0].scanned_bytes" == 1000
jsonpath "$[0].scanner" == "clamav"


# ── 7. Off: nothing is scanned ────────────────────────────────

PUT {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.available" == true

PUT {{base_url}}/webdav/av-while-off.txt
Authorization: Bearer {{av}}
Content-Type: text/plain
`OXI-AV-TEST-INFECTED while scanning is off`
HTTP 201

PUT {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true


# ── 8. Cleanup ────────────────────────────────────────────────
# The held items stay (run.sh section 9 runs after the storage check).

DELETE {{base_url}}/api/files/{{mount_file}}
Authorization: Bearer {{admin_token}}
HTTP *

DELETE {{base_url}}/api/admin/external-mounts/{{mount_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/admin/users/{{av_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
