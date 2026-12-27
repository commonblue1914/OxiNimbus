# =============================================================
# OxiNimbus — secure view: view-only sharing with watermarks (M3 phase F)
# =============================================================
# An owner shares a file or folder with the `secure_viewer` role: the
# viewer sees names, and pages drawn as PNG with their own name, email
# and the time burnt in, and never the file's bytes. Off per
# organization until its administrator turns it on.
#
# Pins, in order:
#   1. Off by default; admin-only; closed body; any member can read
#      whether it is on. While off, the role cannot be granted (409) and
#      pages are not drawn.
#   2. On: the role is granted on a folder to a member and on a file to
#      an external guest by email; never on a drive.
#   3. The member: folder listing, the PDF's two pages as watermarked
#      PNG (private, no-store), a missing page and an archive refused
#      with CannotPreview. An Office file is drawn from the PDF an editor
#      makes of it, while the organization uses an editor that can.
#   4. Every byte door refuses the member with 403 (not 404: they may
#      see the file exists): download, range, thumbnail, metadata,
#      versions, folder, folder listing and ZIP, batch copy, delta
#      manifest, a public link, a re-share. Batch download and the WOPI
#      editor refuse with 404, as they do everyone they refuse.
#   5. The owner can preview the same pages; a stranger gets 404. The
#      role cannot be put on a drive (400), and the sync doors (WebDAV,
#      the Nextcloud API and its preview door) refuse the member.
#   6. The external guest (magic link): sees their file's page, cannot
#      download it, cannot reach the folder.
#   7. Off again: nothing drawn (403), no new grant (409), the grants
#      stay listed.
#
# Self-contained: own users and folder, removed at the end; the default
# tenant is left with secure view off. Fixtures are synthetic.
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
{ "username": "sv-owen", "password": "SvOwenPassword1!", "email": "sv-owen@example.com", "role": "user" }
HTTP 201
[Captures]
owen_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "sv-sam", "password": "SvSamPassword1!", "email": "sv-sam@example.com", "role": "user" }
HTTP 201
[Captures]
sam_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "sv-stu", "password": "SvStuPassword1!", "email": "sv-stu@example.com", "role": "user" }
HTTP 201
[Captures]
stu_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "sv-owen", "password": "SvOwenPassword1!" }
HTTP 200
[Captures]
owen_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "sv-sam", "password": "SvSamPassword1!" }
HTTP 200
[Captures]
sam_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "sv-stu", "password": "SvStuPassword1!" }
HTTP 200
[Captures]
stu_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{owen_token}}
HTTP 200
[Captures]
owen_home: jsonpath "$[0].id"

GET {{base_url}}/api/folders
Authorization: Bearer {{sam_token}}
HTTP 200
[Captures]
sam_home: jsonpath "$[0].id"

POST {{base_url}}/api/folders
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "name": "sv-board", "parent_id": "{{owen_home}}" }
HTTP 201
[Captures]
board: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{owen_token}}
[MultipartFormData]
folder_id: {{board}}
file: file,fixtures/secure-view-2p.pdf; application/pdf
HTTP 201
[Captures]
pdf_id: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{owen_token}}
[MultipartFormData]
folder_id: {{board}}
file: file,fixtures/blue-image.png; image/png
HTTP 201
[Captures]
png_id: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{owen_token}}
[MultipartFormData]
folder_id: {{board}}
file: file,fixtures/hello.txt; text/plain
HTTP 201
[Captures]
txt_id: jsonpath "$.id"

# The mock converter answers this one like Collabora answers a document
# with a password: 200, and a picture of a lock.
PUT {{base_url}}/webdav/sv-board/locked.txt
Authorization: Bearer {{owen_token}}
Content-Type: text/plain
`LOCKED`
HTTP 201

POST {{base_url}}/api/files/upload
Authorization: Bearer {{owen_token}}
[MultipartFormData]
folder_id: {{board}}
file: file,fixtures/sniff-plain.zip; application/zip
HTTP 201
[Captures]
zip_id: jsonpath "$.id"


# ─────────────────────────────────────────────────────────────
# 1 — Off by default, administrators only, closed body.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{owen_token}}
HTTP 403

# Any member may ask whether it is on (the web app's share dialog offers
# the role by it), and gets the switch alone: no who, no when.
GET {{base_url}}/api/secure-view/status
Authorization: Bearer {{owen_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.updated_by" not exists

PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 403

PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "watermark": false }
HTTP 422

# While off, the role cannot be granted: refused in the authorization
# engine's one write path, whichever door asks.
POST {{base_url}}/api/grants
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{sam_id}}" }, "resource": { "type": "folder", "id": "{{board}}" }, "role": "secure_viewer" }
HTTP 409

# The owner may preview, but nothing is drawn while it is off.
GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/1
Authorization: Bearer {{owen_token}}
HTTP 403


# ─────────────────────────────────────────────────────────────
# 2 — On. Grants to a member (folder) and a guest (file).
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.updated_at" exists

GET {{base_url}}/api/secure-view/status
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

POST {{base_url}}/api/grants
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{sam_id}}" }, "resource": { "type": "folder", "id": "{{board}}" }, "role": "secure_viewer" }
HTTP 201
[Asserts]
jsonpath "$.grants[0].role" == "secure_viewer"
[Captures]
sam_grant: jsonpath "$.grants[0].id"

POST {{base_url}}/api/grants
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "email", "email": "sv-guest@externalco.example" }, "resource": { "type": "file", "id": "{{pdf_id}}" }, "role": "secure_viewer" }
HTTP 201
[Captures]
guest_id: jsonpath "$.grants[0].subject.id"

# The role is what the grant says it is, and it grants `view` only.
GET {{base_url}}/api/grants?resource_type=folder&resource_id={{board}}
Authorization: Bearer {{owen_token}}
HTTP 200
[Asserts]
body contains "secure_viewer"

# Pin: "Shared by me" labels each grant from its permissions, and a
# secure viewer's (View only) first fell through to "viewer", telling
# the owner the person could download. Owen gave no other role here.
GET {{base_url}}/api/grants/outgoing/resources
Authorization: Bearer {{owen_token}}
HTTP 200
[Asserts]
body contains "\"role\":\"secure_viewer\""
body not contains "\"role\":\"viewer\""


# ─────────────────────────────────────────────────────────────
# 3 — The member looks.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/secure-view/folders/{{board}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.name" == "sv-board"
jsonpath "$.files" count == 5
jsonpath "$.files[?(@.name == 'secure-view-2p.pdf')].kind" == "pdf"
jsonpath "$.files[?(@.name == 'blue-image.png')].kind" == "image"
jsonpath "$.files[?(@.name == 'hello.txt')].kind" == "office"
jsonpath "$.files[?(@.name == 'sniff-plain.zip')].kind" == null
[Captures]
locked_id: jsonpath "$.files[?(@.name == 'locked.txt')].id"

GET {{base_url}}/api/secure-view/files/{{pdf_id}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.kind" == "pdf"
jsonpath "$.page_count" == 2
jsonpath "$.problem" == null
# Nothing that leads to the bytes.
jsonpath "$.content_hash" not exists
jsonpath "$.etag" not exists

GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/2
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
header "Content-Type" == "image/png"
header "Cache-Control" == "private, no-store"
header "X-Content-Type-Options" == "nosniff"
bytes startsWith hex,89504e470d0a1a0a;

GET {{base_url}}/api/secure-view/files/{{png_id}}/pages/1
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
bytes startsWith hex,89504e470d0a1a0a;

GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/3
Authorization: Bearer {{sam_token}}
HTTP 422
[Asserts]
jsonpath "$.error_type" == "CannotPreview"

GET {{base_url}}/api/secure-view/files/{{zip_id}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.kind" == null
jsonpath "$.page_count" == null

GET {{base_url}}/api/secure-view/files/{{zip_id}}/pages/1
Authorization: Bearer {{sam_token}}
HTTP 422
[Asserts]
jsonpath "$.error_type" == "CannotPreview"

# An Office file: the pages of the PDF the editor's converter made.
GET {{base_url}}/api/secure-view/files/{{txt_id}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.kind" == "office"
jsonpath "$.page_count" == 2
jsonpath "$.problem" == null

GET {{base_url}}/api/secure-view/files/{{txt_id}}/pages/2
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
header "Content-Type" == "image/png"
header "Cache-Control" == "private, no-store"
bytes startsWith hex,89504e470d0a1a0a;

GET {{base_url}}/api/secure-view/files/{{locked_id}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.kind" == "office"
jsonpath "$.page_count" == null
jsonpath "$.problem" contains "password"

GET {{base_url}}/api/secure-view/files/{{locked_id}}/pages/1
Authorization: Bearer {{sam_token}}
HTTP 422
[Asserts]
jsonpath "$.error_type" == "CannotPreview"

# Only by an editor the organization uses, and that can: the other one is
# no Collabora. Nothing kept from before is shown either.
PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": ["plain"] }
HTTP 200

GET {{base_url}}/api/secure-view/files/{{txt_id}}
Authorization: Bearer {{sam_token}}
HTTP 200
[Asserts]
jsonpath "$.kind" == null

GET {{base_url}}/api/secure-view/files/{{txt_id}}/pages/1
Authorization: Bearer {{sam_token}}
HTTP 422
[Asserts]
jsonpath "$.error_type" == "CannotPreview"

PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": null }
HTTP 200


# ─────────────────────────────────────────────────────────────
# 4 — Every byte door refuses the secure viewer. 403, not 404: the
#     engine's 403-or-404 probe asks `view`, which they hold.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{pdf_id}}
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/files/{{pdf_id}}
Authorization: Bearer {{sam_token}}
Range: bytes=0-7
HTTP 403

GET {{base_url}}/api/files/{{png_id}}/thumbnail/icon
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/files/{{pdf_id}}/metadata
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/files/{{pdf_id}}/versions
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/files/{{pdf_id}}/manifest
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/folders/{{board}}
Authorization: Bearer {{sam_token}}
HTTP 403

GET {{base_url}}/api/folders/{{board}}/resources
Authorization: Bearer {{sam_token}}
HTTP 403
[Asserts]
body not contains "{{pdf_id}}"

GET {{base_url}}/api/folders/{{board}}/download
Authorization: Bearer {{sam_token}}
HTTP 403

# Batch download answers 404 whenever nothing in the request can be
# read, without saying which item or why: the same for a secure viewer
# as for a stranger.
GET {{base_url}}/api/batch/download?file_ids={{pdf_id}}
Authorization: Bearer {{sam_token}}
HTTP 404
[Asserts]
header "Content-Type" not contains "zip"

POST {{base_url}}/api/batch/files/copy
Authorization: Bearer {{sam_token}}
Content-Type: application/json
{ "file_ids": ["{{pdf_id}}"], "target_folder_id": "{{sam_home}}" }
HTTP *
[Asserts]
jsonpath "$.successful" isEmpty

POST {{base_url}}/api/shares
Authorization: Bearer {{sam_token}}
Content-Type: application/json
{ "item_id": "{{pdf_id}}", "item_type": "file" }
HTTP 403

POST {{base_url}}/api/grants
Authorization: Bearer {{sam_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{stu_id}}" }, "resource": { "type": "file", "id": "{{pdf_id}}" }, "role": "viewer" }
HTTP 403

# The WOPI editor maps every refusal to 404 (it never says a file
# exists), and hands out no token.
GET {{base_url}}/api/wopi/editor-url?file_id={{pdf_id}}&action=view
Authorization: Bearer {{sam_token}}
HTTP 404
[Asserts]
body not contains "access_token"

# Not even for an Office file, whose pages they see: the editor hands the
# browser the text, and Collabora leaves out the watermark if that browser
# asks it to.
GET {{base_url}}/api/wopi/editor-url?file_id={{txt_id}}&action=view
Authorization: Bearer {{sam_token}}
HTTP 404

GET {{base_url}}/api/wopi/editor-url?file_id={{txt_id}}&editor=signed
Authorization: Bearer {{sam_token}}
HTTP 404


# ─────────────────────────────────────────────────────────────
# 5 — The owner previews the same pages; a stranger finds nothing.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/1
Authorization: Bearer {{owen_token}}
HTTP 200

GET {{base_url}}/api/secure-view/files/{{pdf_id}}
Authorization: Bearer {{stu_token}}
HTTP 404

GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/1
Authorization: Bearer {{stu_token}}
HTTP 404

GET {{base_url}}/api/secure-view/folders/{{board}}
Authorization: Bearer {{stu_token}}
HTTP 404

GET {{base_url}}/api/drives
Authorization: Bearer {{owen_token}}
HTTP 200
[Captures]
owen_drive: jsonpath "$[0].id"

# The role cannot be put on a drive: a drive role reaches WebDAV and the
# sync clients, which hand out bytes. (A personal drive refuses every new
# member with 405 first, so this asks on a shared drive Owen owns, by
# both doors that write a drive grant.)
POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "sv-shared", "owner": { "type": "user", "id": "{{owen_id}}" } }
HTTP 201
[Captures]
sv_drive: jsonpath "$.id"

POST {{base_url}}/api/grants
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{sam_id}}" }, "resource": { "type": "drive", "id": "{{sv_drive}}" }, "role": "secure_viewer" }
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"

POST {{base_url}}/api/drives/{{sv_drive}}/members
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{sam_id}}" }, "role": "secure_viewer" }
HTTP 400

DELETE {{base_url}}/api/drives/{{sv_drive}}
Authorization: Bearer {{owen_token}}
HTTP 204

# The sync doors. WebDAV and the Nextcloud API reach another person's
# files only through a drive they hold a role on, and a secure viewer
# holds none; the Nextcloud preview door names a file by its number
# and asks for Read. Each refuses Sam: no bytes, no picture.
POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "label": "secure_view hurl owner" }
HTTP 200
[Captures]
owen_nc_user: jsonpath "$.username"
owen_nc_pass: jsonpath "$.password"

PROPFIND {{base_url}}/remote.php/dav/files/{{owen_nc_user}}/sv-board/blue-image.png
Depth: 0
Content-Type: application/xml; charset=utf-8
[BasicAuth]
{{owen_nc_user}}: {{owen_nc_pass}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><oc:fileid/></d:prop></d:propfind>
```
HTTP 207
[Captures]
png_nc_id: xpath "string(//*[local-name()='fileid'])"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{sam_token}}
Content-Type: application/json
{ "label": "secure_view hurl viewer" }
HTTP 200
[Captures]
sam_nc_user: jsonpath "$.username"
sam_nc_pass: jsonpath "$.password"

GET {{base_url}}/index.php/core/preview?fileId={{png_nc_id}}&x=1024&y=1024
[BasicAuth]
{{sam_nc_user}}: {{sam_nc_pass}}
HTTP 404

GET {{base_url}}/remote.php/dav/files/{{owen_nc_user}}/sv-board/blue-image.png
[BasicAuth]
{{sam_nc_user}}: {{sam_nc_pass}}
HTTP 403

GET {{base_url}}/webdav/@drive/{{owen_drive}}/sv-board/blue-image.png
[BasicAuth]
{{sam_nc_user}}: {{sam_nc_pass}}
HTTP 404


# ─────────────────────────────────────────────────────────────
# 6 — The external guest, signed in by the invitation's magic link.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/admin/smtp/test/captured?to=sv-guest@externalco.example
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
magic_url: jsonpath "$.text_body" regex "(https?://[^\\s]+/magic/v1/[A-Za-z0-9_-]+)"

GET {{magic_url}}
HTTP 302
[Captures]
guest_token: cookie "oxicloud_access"

GET {{base_url}}/api/secure-view/files/{{pdf_id}}
Authorization: Bearer {{guest_token}}
HTTP 200
[Asserts]
jsonpath "$.page_count" == 2

GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/1
Authorization: Bearer {{guest_token}}
HTTP 200
[Asserts]
bytes startsWith hex,89504e470d0a1a0a;

GET {{base_url}}/api/files/{{pdf_id}}
Authorization: Bearer {{guest_token}}
HTTP 403

GET {{base_url}}/api/secure-view/folders/{{board}}
Authorization: Bearer {{guest_token}}
HTTP 404


# ─────────────────────────────────────────────────────────────
# 7 — Off again.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/secure-view/status
Authorization: Bearer {{owen_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/secure-view/files/{{pdf_id}}/pages/1
Authorization: Bearer {{sam_token}}
HTTP 403

POST {{base_url}}/api/grants
Authorization: Bearer {{owen_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{stu_id}}" }, "resource": { "type": "file", "id": "{{png_id}}" }, "role": "secure_viewer" }
HTTP 409

GET {{base_url}}/api/grants?resource_type=folder&resource_id={{board}}
Authorization: Bearer {{owen_token}}
HTTP 200
[Asserts]
body contains "{{sam_id}}"


# Cleanup.
DELETE {{base_url}}/api/admin/users/{{guest_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{sam_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{stu_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{owen_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
