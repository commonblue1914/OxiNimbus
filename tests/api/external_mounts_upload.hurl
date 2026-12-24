# =============================================================
# OxiCloud — an upload never touches what an external mount already holds
# =============================================================
# An upload into a mount asks for `Create`, and the provider opened its target
# with `File::create`. So a Contributor, who may add files but not change
# those of others, could
#   1. replace any file of the mount by uploading one with its name;
#   2. delete it, by breaking that upload off: the clean-up removed the target;
#   3. write to a file OUTSIDE the mount through a symlink that was there.
# The other upload doors did not know mounts at all. They stored a regular
# file in the mount's top folder, answered 201, and no listing ever showed it.
# But a lookup by path found it before the mount's own file, so
#   4. everybody who came over WebDAV or Nextcloud got that content in place
#      of the real file; an anonymous upload link was enough for it.
# Now a taken name is 409 as in the regular storage, whatever has it, and the
# doors that cannot write into a mount say so (405).
#
# The files are seeded on disk by `run.sh::seed_mount_fixtures` (`upload/` and
# `upload-outside/`, the second one to look at what the symlinks point to).
# The provider's side, dropped requests included: the unit tests in
# `local_fs_mount_provider.rs`.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "username": "mu-own", "password": "MuOwnPassword1!", "email": "mu-own@example.com", "role": "user" }
HTTP 201
[Captures]
own_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "mu-own", "password": "MuOwnPassword1!" }
HTTP 200
[Captures]
own: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "username": "mu-ed", "password": "MuEdPassword1!", "email": "mu-ed@example.com", "role": "user" }
HTTP 201
[Captures]
ed_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "mu-ed", "password": "MuEdPassword1!" }
HTTP 200
[Captures]
ed: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "username": "mu-co", "password": "MuCoPassword1!", "email": "mu-co@example.com", "role": "user" }
HTTP 201
[Captures]
co_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "mu-co", "password": "MuCoPassword1!" }
HTTP 200
[Captures]
co: jsonpath "$.access_token"

POST {{base_url}}/api/drives
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "kind": "shared", "name": "mu-shared", "owner": { "type": "user", "id": "{{own_id}}" } }
HTTP 201
[Captures]
drive_id: jsonpath "$.id"
root_id: jsonpath "$.root_folder_id"

POST {{base_url}}/api/drives/{{drive_id}}/members
Authorization: Bearer {{own}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ed_id}}" }, "role": "editor" }
HTTP 201

POST {{base_url}}/api/drives/{{drive_id}}/members
Authorization: Bearer {{own}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{co_id}}" }, "role": "contributor" }
HTTP 201

POST {{base_url}}/api/admin/external-mounts
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "name": "hurl-upload", "host_path": "{{mount_upload_root}}", "read_only": false, "drive_id": "{{drive_id}}" }
HTTP 201
[Captures]
mount_id: jsonpath "$.mount_folder_id"

POST {{base_url}}/api/admin/external-mounts
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "name": "hurl-upload-outside", "host_path": "{{mount_upload_outside}}", "read_only": false, "drive_id": "{{drive_id}}" }
HTTP 201
[Captures]
outside_id: jsonpath "$.mount_folder_id"

GET {{base_url}}/api/folders/{{mount_id}}/resources?limit=50
Authorization: Bearer {{own}}
HTTP 200
[Captures]
sub_id: jsonpath "$.items[?(@.resource.name == 'sub')].resource.id"
taken_id: jsonpath "$.items[?(@.resource.name == 'taken.txt')].resource.id"

# ── CANARY: neither may delete the file ───────────────────────

DELETE {{base_url}}/api/files/{{taken_id}}
Authorization: Bearer {{ed}}
HTTP 403

DELETE {{base_url}}/api/files/{{taken_id}}
Authorization: Bearer {{co}}
HTTP 403

# ── 1. REST upload: a taken name is refused, for everybody ────

# `on_conflict` is not offered on a mount; only an Owner can make room, by
# deleting the old file.

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{own}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{own}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "real"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/sub/taken.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "real-sub"

# A folder of that name is as taken as a file.

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="sub"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

GET {{base_url}}/api/folders/{{sub_id}}/resources?limit=50
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 1

# ── 2. An upload that breaks off deletes nothing ──────────────

# The closing boundary is missing. The clean-up after it used to remove the
# file that had been there before.

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nHALF`
HTTP *
[Asserts]
status >= 400

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nHALF`
HTTP *
[Asserts]
status >= 400

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nHALF`
HTTP *
[Asserts]
status >= 400

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nHALF`
HTTP *
[Asserts]
status >= 400

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "real"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/sub/taken.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "real-sub"

# With a free name nothing stays behind, and the retry gets it.

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="retry.txt"\r\nContent-Type: text/plain\r\n\r\nHALF`
HTTP *
[Asserts]
status >= 400

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/retry.txt
Authorization: Bearer {{own}}
HTTP 404

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="retry.txt"\r\nContent-Type: text/plain\r\n\r\nWHOLE\r\n--hurl--\r\n`
HTTP 201

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/retry.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "WHOLE"

# ── 3. A symlink leads nobody out of the mount ────────────────

# `link.txt` points to `secret.txt` outside, `dangling.txt` to a file that does
# not exist there. Uploading used to write the first and create the second.

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="link.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="dangling.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="link.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ed}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="dangling.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{own}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="link.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

POST {{base_url}}/api/files/upload
Authorization: Bearer {{own}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="dangling.txt"\r\nContent-Type: text/plain\r\n\r\nNEW\r\n--hurl--\r\n`
HTTP 409

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload-outside/secret.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "secret"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload-outside/created.txt
Authorization: Bearer {{own}}
HTTP 404

# ── 4. The other doors do not hide a file of the mount ────────

GET {{base_url}}/api/folders
Authorization: Bearer {{co}}
HTTP 200
[Captures]
co_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{co_home}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="mine.txt"\r\nContent-Type: text/plain\r\n\r\nFORGED\r\n--hurl--\r\n`
HTTP 201

GET {{base_url}}/api/folders/{{co_home}}/resources?limit=50
Authorization: Bearer {{co}}
HTTP 200
[Captures]
mine_hash: jsonpath "$.items[?(@.resource.name == 'mine.txt')].resource.content_hash"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{co}}
Content-Type: application/json
{ "label": "mount upload" }
HTTP 200
[Captures]
co_app: jsonpath "$.password"

POST {{base_url}}/api/shares
Authorization: Bearer {{own}}
Content-Type: application/json
{ "item_id": "{{mount_id}}", "item_type": "folder", "permission": "upload_only" }
HTTP 201
[Captures]
drop_token: jsonpath "$.token"

GET {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/taken.txt
[Options]
variable: nc_co=mu-co~{{root_id}}
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 200
[Asserts]
body == "real"

# ── `taken.txt`: the name of a file in the mount

PUT {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{co}}
`FORGED`
HTTP 405

PUT {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/taken.txt
[BasicAuth]
{{nc_co}}: {{co_app}}
`FORGED`
HTTP 405

MKCOL {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-taken
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 201

PUT {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-taken/00001
[BasicAuth]
{{nc_co}}: {{co_app}}
`FORGED`
HTTP 201

MOVE {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-taken/.file
Destination: {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/taken.txt
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 405

# A refused upload keeps its parts for another try; take them away.

DELETE {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-taken
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 204

POST {{base_url}}/api/files/by-hash
Authorization: Bearer {{co}}
Content-Type: application/json
{ "name": "taken.txt", "folder_id": "{{mount_id}}", "hash": "{{mine_hash}}" }
HTTP 405

POST {{base_url}}/api/files/delta/commit
Authorization: Bearer {{co}}
Content-Type: application/json
{ "file_hash": "{{mine_hash}}", "chunks": [{ "h": "{{mine_hash}}", "s": 6 }], "name": "taken.txt", "folder_id": "{{mount_id}}" }
HTTP 405

POST {{base_url}}/api/uploads
Authorization: Bearer {{co}}
Content-Type: application/json
{ "filename": "taken.txt", "folder_id": "{{mount_id}}", "content_type": "text/plain", "total_size": 6, "chunk_size": 1048576 }
HTTP 201
[Captures]
upload_id: jsonpath "$.upload_id"

PATCH {{base_url}}/api/uploads/{{upload_id}}?chunk_index=0
Authorization: Bearer {{co}}
Content-Type: application/octet-stream
`FORGED`
HTTP 200

POST {{base_url}}/api/uploads/{{upload_id}}/complete
Authorization: Bearer {{co}}
HTTP 405

DELETE {{base_url}}/api/uploads/{{upload_id}}
Authorization: Bearer {{co}}
HTTP 204

# An upload link: no account at all.

POST {{base_url}}/api/s/{{drop_token}}/upload
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nFORGED\r\n--hurl--\r\n`
HTTP 404

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{ed}}
HTTP 200
[Asserts]
body == "real"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/fresh.txt
Authorization: Bearer {{ed}}
HTTP 404

# ── `fresh.txt`: a free name (it was lost: 201, and in no listing)

PUT {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/fresh.txt
Authorization: Bearer {{co}}
`FORGED`
HTTP 405

PUT {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/fresh.txt
[BasicAuth]
{{nc_co}}: {{co_app}}
`FORGED`
HTTP 405

MKCOL {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-fresh
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 201

PUT {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-fresh/00001
[BasicAuth]
{{nc_co}}: {{co_app}}
`FORGED`
HTTP 201

MOVE {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-fresh/.file
Destination: {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/fresh.txt
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 405

# A refused upload keeps its parts for another try; take them away.

DELETE {{base_url}}/remote.php/dav/uploads/mu-co~{{root_id}}/mu-fresh
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 204

POST {{base_url}}/api/files/by-hash
Authorization: Bearer {{co}}
Content-Type: application/json
{ "name": "fresh.txt", "folder_id": "{{mount_id}}", "hash": "{{mine_hash}}" }
HTTP 405

POST {{base_url}}/api/files/delta/commit
Authorization: Bearer {{co}}
Content-Type: application/json
{ "file_hash": "{{mine_hash}}", "chunks": [{ "h": "{{mine_hash}}", "s": 6 }], "name": "fresh.txt", "folder_id": "{{mount_id}}" }
HTTP 405

POST {{base_url}}/api/uploads
Authorization: Bearer {{co}}
Content-Type: application/json
{ "filename": "fresh.txt", "folder_id": "{{mount_id}}", "content_type": "text/plain", "total_size": 6, "chunk_size": 1048576 }
HTTP 201
[Captures]
upload_id: jsonpath "$.upload_id"

PATCH {{base_url}}/api/uploads/{{upload_id}}?chunk_index=0
Authorization: Bearer {{co}}
Content-Type: application/octet-stream
`FORGED`
HTTP 200

POST {{base_url}}/api/uploads/{{upload_id}}/complete
Authorization: Bearer {{co}}
HTTP 405

DELETE {{base_url}}/api/uploads/{{upload_id}}
Authorization: Bearer {{co}}
HTTP 204

# An upload link: no account at all.

POST {{base_url}}/api/s/{{drop_token}}/upload
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="file"; filename="fresh.txt"\r\nContent-Type: text/plain\r\n\r\nFORGED\r\n--hurl--\r\n`
HTTP 404

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{ed}}
HTTP 200
[Asserts]
body == "real"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/fresh.txt
Authorization: Bearer {{ed}}
HTTP 404

GET {{base_url}}/remote.php/dav/files/mu-co~{{root_id}}/hurl-upload/taken.txt
[BasicAuth]
{{nc_co}}: {{co_app}}
HTTP 200
[Asserts]
body == "real"

GET {{base_url}}/api/folders/{{mount_id}}/resources?limit=50
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
jsonpath "$.items[*].resource.name" not contains "fresh.txt"
jsonpath "$.items[*].resource.name" contains "taken.txt"

# The same doors into a regular folder of that drive still work.

MKCOL {{base_url}}/webdav/@drive/{{drive_id}}/mu-regular
Authorization: Bearer {{own}}
HTTP 201

PUT {{base_url}}/webdav/@drive/{{drive_id}}/mu-regular/new.txt
Authorization: Bearer {{co}}
`FINE`
HTTP 201

GET {{base_url}}/webdav/@drive/{{drive_id}}/mu-regular/new.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "FINE"

# ── 5. What has to keep working: a new file, by a Contributor ───

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="new.txt"\r\nContent-Type: text/plain\r\n\r\nFIRST\r\n--hurl--\r\n`
HTTP 201

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{sub_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="new.txt"\r\nContent-Type: text/plain\r\n\r\nFIRST-SUB\r\n--hurl--\r\n`
HTTP 201

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/new.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "FIRST"

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/sub/new.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "FIRST-SUB"

# An Owner makes room and uploads again.

DELETE {{base_url}}/api/files/{{taken_id}}
Authorization: Bearer {{own}}
HTTP 204

POST {{base_url}}/api/files/upload
Authorization: Bearer {{co}}
Content-Type: multipart/form-data; boundary=hurl
`--hurl\r\nContent-Disposition: form-data; name="folder_id"\r\n\r\n{{mount_id}}\r\n--hurl\r\nContent-Disposition: form-data; name="file"; filename="taken.txt"\r\nContent-Type: text/plain\r\n\r\nSECOND\r\n--hurl--\r\n`
HTTP 201

GET {{base_url}}/webdav/@drive/{{drive_id}}/hurl-upload/taken.txt
Authorization: Bearer {{own}}
HTTP 200
[Asserts]
body == "SECOND"

# ── Clean up ──────────────────────────────────────────────────

DELETE {{base_url}}/api/admin/external-mounts/{{mount_id}}
Authorization: Bearer {{admin}}
HTTP 204

DELETE {{base_url}}/api/admin/external-mounts/{{outside_id}}
Authorization: Bearer {{admin}}
HTTP 204
