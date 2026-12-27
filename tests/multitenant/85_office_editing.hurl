# =============================================================
# OxiNimbus multi-tenant — Office editing per organization (M4)
# =============================================================
# The operator set up two editors; each organization turns Office
# editing on for itself, picks its own default, and has its own locks.
# An editor's request names no person and no organization, only its
# token: the token decides, whichever address it comes in by.
#
#   plain    called back on each organization's own hostname
#   signed   called back on one address for all (editors.test), and
#            signs its requests
#
# Before M4 WOPI was off altogether on a server with several
# organizations. tests/api/office_editors.hurl covers the protocol;
# run.sh checks the rows and the audit lines.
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
file: file,fixtures/office-a.txt; text/plain
HTTP 201
[Captures]
a_doc: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{b_host}}
Authorization: Bearer {{b_token}}
[MultipartFormData]
folder_id: {{b_home}}
file: file,fixtures/office-b.txt; text/plain
HTTP 201
[Captures]
b_doc: jsonpath "$.id"


# ── 1. Off by default, in every organization ──────────────────

GET {{base_url}}/api/office-editing
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.editors" count == 0

GET {{base_url}}/api/admin/tenant/office-editing
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.available" == true
jsonpath "$.enabled" == false
jsonpath "$.editors" count == 2

GET {{base_url}}/api/wopi/editor-url?file_id={{a_doc}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "OfficeEditingOff"


# ── 2. A turns it on; B is still off ──────────────────────────

PUT {{base_url}}/api/admin/tenant/office-editing
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200

GET {{base_url}}/api/office-editing
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.editors[0].id" == "plain"

GET {{base_url}}/api/wopi/editor-url?file_id={{b_doc}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "OfficeEditingOff"


# ── 3. A's document, called back on A's own hostname ──────────

GET {{base_url}}/api/wopi/editor-url?file_id={{a_doc}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Captures]
a_edit: jsonpath "$.access_token"
a_url: jsonpath "$.editor_url"
[Asserts]
jsonpath "$.editor" == "plain"
jsonpath "$.editor_url" matches "http(:|%3A)(//|%2F%2F)a\\.test"

GET {{base_url}}/wopi/files/{{a_doc}}?access_token={{a_edit}}
Host: {{a_host}}
HTTP 200
[Asserts]
jsonpath "$.BaseFileName" == "office-a.txt"
jsonpath "$.HostEditUrl" startsWith "http://a.test"

# On another organization's hostname the token is worth nothing.
GET {{base_url}}/wopi/files/{{a_doc}}?access_token={{a_edit}}
Host: {{b_host}}
HTTP 401

GET {{base_url}}/wopi/files/{{a_doc}}/contents?access_token={{a_edit}}
Host: {{b_host}}
HTTP 401

GET {{base_url}}/wopi/files/{{a_doc}}/contents?access_token={{a_edit}}
Host: {{platform_host}}
HTTP 401

# Nor does it open B's document on A's.
GET {{base_url}}/wopi/files/{{b_doc}}?access_token={{a_edit}}
Host: {{a_host}}
HTTP 401

GET {{base_url}}/api/wopi/editor-url?file_id={{b_doc}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

POST {{base_url}}/wopi/files/{{a_doc}}?access_token={{a_edit}}
Host: {{a_host}}
X-WOPI-Override: LOCK
X-WOPI-Lock: same-lock
HTTP 200

PUT {{base_url}}/api/files/{{a_doc}}/content
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[MultipartFormData]
file: file,fixtures/office-b.txt; text/plain
HTTP 423


# ── 4. B turns it on with the other editor as its default ─────

PUT {{base_url}}/api/admin/tenant/office-editing
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": true, "default_editor": "signed" }
HTTP 200

GET {{base_url}}/api/office-editing
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.editors[0].id" == "signed"

# A's choice is what it was.
GET {{base_url}}/api/office-editing
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.editors[0].id" == "plain"

GET {{base_url}}/api/wopi/editor-url?file_id={{b_doc}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Captures]
b_edit: jsonpath "$.access_token"
b_url: jsonpath "$.editor_url"
[Asserts]
jsonpath "$.editor" == "signed"
jsonpath "$.editor_url" matches "http(:|%3A)(//|%2F%2F)editors\\.test"


# ── 5. One callback address for every organization ────────────
# editors.test belongs to none. The token says whose request it is.

POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{b_url}}", "token": "{{b_edit}}" }
HTTP 200
[Captures]
b_proof: jsonpath "$.proof"
b_stamp: jsonpath "$.timestamp"

GET {{base_url}}/wopi/files/{{b_doc}}?access_token={{b_edit}}
Host: {{editors_host}}
X-WOPI-Proof: {{b_proof}}
X-WOPI-TimeStamp: {{b_stamp}}
HTTP 200
[Asserts]
jsonpath "$.BaseFileName" == "office-b.txt"
# People still go to B's own address.
jsonpath "$.HostEditUrl" startsWith "http://b.test"

GET {{base_url}}/wopi/files/{{b_doc}}?access_token=not-a-token
Host: {{editors_host}}
HTTP 401

GET {{base_url}}/wopi/files/{{b_doc}}
Host: {{editors_host}}
HTTP 401

# Nothing else is served there: it is no organization's address.
GET {{base_url}}/api/auth/me
Host: {{editors_host}}
Authorization: Bearer {{b_token}}
HTTP 421

GET {{base_url}}/api/office-editing
Host: {{editors_host}}
Authorization: Bearer {{b_token}}
HTTP 421

GET {{base_url}}/wopi/edit/{{b_doc}}?access_token={{b_edit}}
Host: {{editors_host}}
HTTP 421

# The same lock value in A has nothing to do with B's.
POST {{base_url}}/wopi/files/{{b_doc}}?access_token={{b_edit}}
Host: {{editors_host}}
X-WOPI-Override: LOCK
X-WOPI-Lock: same-lock
X-WOPI-Proof: {{b_proof}}
X-WOPI-TimeStamp: {{b_stamp}}
HTTP 200

POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{b_url}}", "token": "{{b_edit}}", "suffix": "/contents" }
HTTP 200
[Captures]
b_save_proof: jsonpath "$.proof"
b_save_stamp: jsonpath "$.timestamp"

POST {{base_url}}/wopi/files/{{b_doc}}/contents?access_token={{b_edit}}
Host: {{editors_host}}
X-WOPI-Lock: same-lock
X-WOPI-Proof: {{b_save_proof}}
X-WOPI-TimeStamp: {{b_save_stamp}}
Content-Type: application/octet-stream
`written in B's editor`
HTTP 200

GET {{base_url}}/api/files/{{b_doc}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
body == "written in B's editor"

GET {{base_url}}/api/files/{{a_doc}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
body contains "of organization A"


# ── 6. Closing: B's unlock leaves A's lock alone ──────────────

POST {{base_url}}/wopi/files/{{b_doc}}?access_token={{b_edit}}
Host: {{editors_host}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: same-lock
X-WOPI-Proof: {{b_proof}}
X-WOPI-TimeStamp: {{b_stamp}}
HTTP 200

POST {{base_url}}/wopi/files/{{a_doc}}?access_token={{a_edit}}
Host: {{a_host}}
X-WOPI-Override: GET_LOCK
HTTP 200
[Asserts]
header "X-WOPI-Lock" == "same-lock"


# ── 7. B switches off; A goes on ──────────────────────────────

PUT {{base_url}}/api/admin/tenant/office-editing
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200

GET {{base_url}}/wopi/files/{{b_doc}}?access_token={{b_edit}}
Host: {{editors_host}}
X-WOPI-Proof: {{b_proof}}
X-WOPI-TimeStamp: {{b_stamp}}
HTTP 401

GET {{base_url}}/wopi/files/{{a_doc}}?access_token={{a_edit}}
Host: {{a_host}}
HTTP 200
