# =============================================================
# OxiNimbus — Office editors: what becomes of the work in a document
#             that is open while something changes around it
# =============================================================
#   1-3  the storage fills up
#   4    the server is upgraded to the version with several editors
#   5    who may add a file beside an old document
#   6    the person's account ends
#
# Plays the editor, like office_editors.hurl: `plain` does not sign,
# `signed` does. docs/architecture/office-editors.md.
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
{ "username": "office-nora", "password": "OfficeNoraPassword1!", "email": "office-nora@example.com", "role": "user" }

HTTP 201
[Captures]
nora_id: jsonpath "$.user.id"


POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "username": "office-niels", "password": "OfficeNielsPassword1!", "email": "office-niels@example.com", "role": "user" }

HTTP 201
[Captures]
niels_id: jsonpath "$.user.id"


POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "office-nora", "password": "OfficeNoraPassword1!" }

HTTP 200
[Captures]
nora: jsonpath "$.access_token"


POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "office-niels", "password": "OfficeNielsPassword1!" }

HTTP 200
[Captures]
niels: jsonpath "$.access_token"


# Room for the document (32 bytes) and hardly more.
POST {{base_url}}/api/drives
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "kind": "shared", "name": "office-tight", "owner": { "type": "user", "id": "{{nora_id}}" }, "quota_bytes": 50 }

HTTP 201
[Captures]
drive: jsonpath "$.id"
root: jsonpath "$.root_folder_id"


POST {{base_url}}/api/files/upload
Authorization: Bearer {{nora}}
[MultipartFormData]
folder_id: {{root}}
file: file,fixtures/hello.txt; text/plain

HTTP 201
[Captures]
doc: jsonpath "$.id"


# ─────────────────────────────────────────────────────────────
# 1 — An editor that does not sign: whoever has the token could be
#     sending this, so it may not fill the storage past its limit.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&editor=plain
Authorization: Bearer {{nora}}

HTTP 200
[Captures]
token: jsonpath "$.access_token"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: tight-one

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: tight-one
Content-Type: application/octet-stream
`sixty characters, which is ten more than the storage has room`

HTTP 507


GET {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}

HTTP 200
[Asserts]
bytes count == 32


# What does not grow can always be saved.
POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: tight-one
Content-Type: application/octet-stream
`shorter than before`

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: tight-one

HTTP 200


# ─────────────────────────────────────────────────────────────
# 2 — PIN: a signed save is stored, storage full or not. Refused, the
#     work was gone: ONLYOFFICE saves after the person has left, so
#     nobody is there to make room. It counts, and the next upload is
#     what has no room.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&editor=signed
Authorization: Bearer {{nora}}

HTTP 200
[Captures]
s_token: jsonpath "$.access_token"
s_url: jsonpath "$.editor_url"


POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}" }

HTTP 200
[Captures]
proof: jsonpath "$.proof"
stamp: jsonpath "$.timestamp"


POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}", "suffix": "/contents" }

HTTP 200
[Captures]
c_proof: jsonpath "$.proof"
c_stamp: jsonpath "$.timestamp"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: tight-two
X-WOPI-Proof: {{proof}}
X-WOPI-TimeStamp: {{stamp}}

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{s_token}}
X-WOPI-Lock: tight-two
X-WOPI-Proof: {{c_proof}}
X-WOPI-TimeStamp: {{c_stamp}}
Content-Type: application/octet-stream
`sixty characters, which is ten more than the storage has room`

HTTP 200


GET {{base_url}}/wopi/files/{{doc}}/contents?access_token={{s_token}}
X-WOPI-Proof: {{c_proof}}
X-WOPI-TimeStamp: {{c_stamp}}

HTTP 200
[Asserts]
bytes count == 61


# The usage is written a moment later, and listed from a cache the job
# clears (drive_quota.hurl).
POST {{base_url}}/api/admin/jobs/usage_reconcile/trigger
Authorization: Bearer {{admin}}
[Options]
delay: 200ms

HTTP 200


GET {{base_url}}/api/drives
Authorization: Bearer {{nora}}

HTTP 200
[Asserts]
jsonpath "$[?(@.id=='{{drive}}')].used_bytes" == 61


POST {{base_url}}/api/files/upload
Authorization: Bearer {{nora}}
[MultipartFormData]
folder_id: {{root}}
file: file,fixtures/hello-copy.txt; text/plain

HTTP 507


# "Save as" is a new file, signed or not. Collabora shows the person the
# `Message` of a 428; on any other refusal it says only that it failed.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Override: PUT_RELATIVE
X-WOPI-SuggestedTarget: copy.txt
X-WOPI-Proof: {{proof}}
X-WOPI-TimeStamp: {{stamp}}
Content-Type: application/octet-stream
`a copy`

HTTP 428
[Asserts]
jsonpath "$.Message" contains "quota"


# ─────────────────────────────────────────────────────────────
# 3 — Still full, still open: it goes on being saved.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{s_token}}
X-WOPI-Lock: tight-two
X-WOPI-Proof: {{c_proof}}
X-WOPI-TimeStamp: {{c_stamp}}
Content-Type: application/octet-stream
`sixty characters, which is ten more than the storage has room, and on`

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: tight-two
X-WOPI-Proof: {{proof}}
X-WOPI-TimeStamp: {{stamp}}

HTTP 200


# ─────────────────────────────────────────────────────────────
# 4 — PIN: a document that was open while the server was upgraded. Its
#     token names no editor, and its lock was in the memory of the old
#     server: no row has it. Answered 409, every save until the document
#     was closed was lost.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/folders
Authorization: Bearer {{niels}}
Content-Type: application/json
{ "name": "office" }

HTTP 201
[Captures]
folder: jsonpath "$.id"


POST {{base_url}}/api/files/upload
Authorization: Bearer {{niels}}
[MultipartFormData]
folder_id: {{folder}}
file: file,fixtures/hello.txt; text/plain

HTTP 201
[Captures]
open_doc: jsonpath "$.id"


POST {{wopi_mock_url}}/token-before-upgrade
Content-Type: application/json
{
  "secret": "test-wopi-secret-do-not-use-in-prod-do-not-use-in-prod",
  "user_id": "{{niels_id}}",
  "file_id": "{{open_doc}}",
  "username": "office-niels"
}

HTTP 200
[Captures]
old_token: jsonpath "$.token"


POST {{base_url}}/wopi/files/{{open_doc}}/contents?access_token={{old_token}}
X-WOPI-Lock: taken-before-the-upgrade
Content-Type: application/octet-stream
`written across the upgrade`

HTTP 200


# From here on the lock is in its row: nobody saves over it.
POST {{base_url}}/wopi/files/{{open_doc}}/contents?access_token={{old_token}}
X-WOPI-Lock: another
Content-Type: application/octet-stream
`not this`

HTTP 409
[Asserts]
header "X-WOPI-Lock" == "taken-before-the-upgrade"


# A token of this version renews what it holds, and only that.
GET {{base_url}}/api/wopi/editor-url?file_id={{open_doc}}
Authorization: Bearer {{niels}}

HTTP 200
[Captures]
n_token: jsonpath "$.access_token"


POST {{base_url}}/wopi/files/{{open_doc}}?access_token={{old_token}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: taken-before-the-upgrade

HTTP 200


POST {{base_url}}/wopi/files/{{open_doc}}/contents?access_token={{n_token}}
X-WOPI-Lock: never-taken
Content-Type: application/octet-stream
`not this either`

HTTP 409


# ─────────────────────────────────────────────────────────────
# 5 — Editing an old format begins with a copy beside it. Who may not
#     add files there is told so before an editor opens.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/files/{{open_doc}}/rename
Authorization: Bearer {{niels}}
Content-Type: application/json
{ "name": "minutes.doc" }

HTTP 200


GET {{base_url}}/api/wopi/editor-url?file_id={{open_doc}}&action=convert
Authorization: Bearer {{niels}}

HTTP 200
[Asserts]
jsonpath "$.action" == "convert"
jsonpath "$.can_convert" == true


POST {{base_url}}/api/grants
Authorization: Bearer {{niels}}
Content-Type: application/json
{
  "subject":  { "type": "user", "id": "{{nora_id}}" },
  "resource": { "type": "file", "id": "{{open_doc}}" },
  "role": "viewer"
}

HTTP 201


GET {{base_url}}/api/wopi/editor-url?file_id={{open_doc}}&action=convert
Authorization: Bearer {{nora}}

HTTP 403
[Asserts]
jsonpath "$.error_type" == "NoCopyAllowed"


# ─────────────────────────────────────────────────────────────
# 6 — SECURITY: an editor's token ends with the account's sessions, not
#     only with its own hour: a new password from an administrator, and
#     a deactivated account. No lock is taken here: nobody could release
#     it, and storage_cleanup_check.sh deletes everything at the end.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/files/{{open_doc}}/rename
Authorization: Bearer {{niels}}
Content-Type: application/json
{ "name": "minutes.txt" }

HTTP 200


GET {{base_url}}/wopi/files/{{open_doc}}?access_token={{n_token}}

HTTP 200


# The cut-off has whole seconds, as a token's own time does.
PUT {{base_url}}/api/admin/users/{{niels_id}}/password
Authorization: Bearer {{admin}}
Content-Type: application/json
[Options]
delay: 1100ms
{ "new_password": "OfficeNielsPassword2!" }

HTTP 200


GET {{base_url}}/wopi/files/{{open_doc}}?access_token={{n_token}}

HTTP 401


POST {{base_url}}/wopi/files/{{open_doc}}/contents?access_token={{n_token}}
X-WOPI-Lock: last
Content-Type: application/octet-stream
`from a session that ended`

HTTP 401


GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}
Authorization: Bearer {{nora}}

HTTP 200
[Captures]
nora_token: jsonpath "$.access_token"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{nora_token}}

HTTP 200


PUT {{base_url}}/api/admin/users/{{nora_id}}/active
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "active": false }

HTTP 200


GET {{base_url}}/wopi/files/{{doc}}?access_token={{nora_token}}

HTTP 401


POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{nora_token}}
X-WOPI-Lock: tight-three
Content-Type: application/octet-stream
`from an account that is closed`

HTTP 401


# ─────────────────────────────────────────────────────────────
# Cleanup. The shared drive stays, as in drive_quota.hurl.
# ─────────────────────────────────────────────────────────────
DELETE {{base_url}}/api/admin/users/{{niels_id}}
Authorization: Bearer {{admin}}

HTTP 200


DELETE {{base_url}}/api/admin/users/{{nora_id}}
Authorization: Bearer {{admin}}

HTTP 200
