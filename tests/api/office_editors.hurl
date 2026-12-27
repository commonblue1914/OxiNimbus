# =============================================================
# OxiNimbus — Office editors: locks, saving, signed editors, and
#             the organization's choice (M4, last part)
# =============================================================
# This file plays the editor. `tests/common/wopi_mock_discovery.js` is
# only the two discovery documents, and the signature Hurl cannot make:
#
#   plain    the server's first editor, so the default; does not sign
#   signed   set up with PROOF=required and TYPE=collabora
#
# docs/architecture/office-editors.md. Who may open and save at all is
# wopi_authz.hurl.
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
{ "username": "office-olga", "password": "OfficeOlgaPassword1!", "email": "office-olga@example.com", "role": "user" }

HTTP 201
[Captures]
olga_id: jsonpath "$.user.id"


POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "username": "office-otto", "password": "OfficeOttoPassword1!", "email": "office-otto@example.com", "role": "user" }

HTTP 201
[Captures]
otto_id: jsonpath "$.user.id"


POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "office-otto", "password": "OfficeOttoPassword1!" }

HTTP 200
[Captures]
otto: jsonpath "$.access_token"


POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "office-olga", "password": "OfficeOlgaPassword1!" }

HTTP 200
[Captures]
olga: jsonpath "$.access_token"


GET {{base_url}}/api/folders
Authorization: Bearer {{olga}}

HTTP 200
[Captures]
olga_home: jsonpath "$[0].id"


POST {{base_url}}/api/folders
Authorization: Bearer {{olga}}
Content-Type: application/json
{ "name": "office", "parent_id": "{{olga_home}}" }

HTTP 201
[Captures]
folder: jsonpath "$.id"


# ─────────────────────────────────────────────────────────────
# 1 — Without a stored choice an organization that has the
#     server to itself uses every editor, the first one first.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/office-editing
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.new_documents" == "opendocument"
jsonpath "$.editors" count == 2
jsonpath "$.editors[0].id" == "plain"
jsonpath "$.editors[0].name" == "Plain Office"
jsonpath "$.editors[0].extensions.txt[0]" == "edit"
jsonpath "$.editors[0].extensions.txt[1]" == "view"
jsonpath "$.editors[1].id" == "signed"
jsonpath "$.editors[1].name" == "Collabora Online"
jsonpath "$.editors[1].extensions.doc[0]" == "convert"


GET {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{olga}}

HTTP 403


PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{olga}}
Content-Type: application/json
{ "enabled": false }

HTTP 403


GET {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}

HTTP 200
[Asserts]
jsonpath "$.available" == true
jsonpath "$.enabled" == true
jsonpath "$.editors[0].reachable" == true
jsonpath "$.editors[0].signs_requests" == false
jsonpath "$.editors[1].signs_requests" == true
jsonpath "$.allowed_editors" == null
jsonpath "$.default_editor" == null


# ─────────────────────────────────────────────────────────────
# 2 — Opening and locking. One lock per document, whoever edits.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/upload
Authorization: Bearer {{olga}}
[MultipartFormData]
folder_id: {{folder}}
file: file,fixtures/hello.txt; text/plain

HTTP 201
[Captures]
doc: jsonpath "$.id"


GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&lang=de
Authorization: Bearer {{olga}}

HTTP 200
[Captures]
token: jsonpath "$.access_token"
[Asserts]
jsonpath "$.editor" == "plain"
jsonpath "$.action" == "edit"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{token}}

HTTP 200
[Captures]
loaded_at: jsonpath "$.LastModifiedTime"
[Asserts]
jsonpath "$.BaseFileName" == "hello.txt"
jsonpath "$.SupportsLocks" == true
jsonpath "$.SupportsGetLock" == true
jsonpath "$.UserCanRename" == true
jsonpath "$.UserCanNotWriteRelative" == false
jsonpath "$.LastModifiedTime" matches "^[0-9-]{10}T[0-9:]{8}Z$"
jsonpath "$.HostEditUrl" endsWith "/office/{{doc}}?action=edit&editor=plain"
jsonpath "$.HostViewUrl" endsWith "/office/{{doc}}?action=view&editor=plain"


# The page the editor runs in. It alone knows the editor's origin, and an
# editor's messages (closed, renamed) reach the web app only through it.
GET {{base_url}}/wopi/edit/{{doc}}?access_token={{token}}&action=edit&lang=de

HTTP 200
[Asserts]
header "Content-Security-Policy" contains "form-action http://mock-editor.invalid;"
header "Content-Security-Policy" contains "frame-src http://mock-editor.invalid;"
header "Content-Security-Policy" contains "frame-ancestors 'self'"
header "X-Frame-Options" == "SAMEORIGIN"
header "Cache-Control" == "no-store"
body contains "const theirs = \"http://mock-editor.invalid\", ours = location.origin"
body contains "event.origin === theirs"
body contains "parent.postMessage(event.data, ours)"
body contains "editor.postMessage(event.data, theirs)"


# A save without a lock: nobody was protected from it.
POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
Content-Type: application/octet-stream
`nobody holds this`

HTTP 409
[Asserts]
header "X-WOPI-Lock" == ""


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: lock-one

HTTP 200
[Asserts]
header "X-WOPI-ItemVersion" exists


# The same lock again is a renewal, as the second person in a document
# and an editor that repeats itself both ask.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: lock-one

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: GET_LOCK

HTTP 200
[Asserts]
header "X-WOPI-Lock" == "lock-one"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: lock-two

HTTP 409
[Asserts]
header "X-WOPI-Lock" == "lock-one"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: REFRESH_LOCK
X-WOPI-Lock: lock-two

HTTP 409
[Asserts]
header "X-WOPI-Lock" == "lock-one"


# UnlockAndRelock.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK
X-WOPI-Lock: lock-three
X-WOPI-OldLock: lock-one

HTTP 200


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: LOCK

HTTP 400


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: DELETE

HTTP 501


# ─────────────────────────────────────────────────────────────
# 3 — While it is open, no other door replaces or removes it.
#
#     Before M4 an upload or a sync client could put new bytes
#     under an open document; the editor's next save then took
#     them away again without a word.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/files/{{doc}}/content
Authorization: Bearer {{olga}}
[MultipartFormData]
file: file,fixtures/version-v1.txt; text/plain

HTTP 423
[Asserts]
jsonpath "$.error_type" == "FileLocked"


PUT {{base_url}}/webdav/office/hello.txt
Authorization: Bearer {{olga}}
Content-Type: text/plain
`from a sync client`

HTTP 423


DELETE {{base_url}}/webdav/office/hello.txt
Authorization: Bearer {{olga}}

HTTP 423


DELETE {{base_url}}/api/files/{{doc}}
Authorization: Bearer {{olga}}

HTTP 423


# Nor with the folder around it.
DELETE {{base_url}}/api/folders/{{folder}}
Authorization: Bearer {{olga}}

HTTP 423
[Asserts]
jsonpath "$.error_type" == "FileLocked"


# A program that saves by moving a new file over the old one.
PUT {{base_url}}/webdav/office/hello.tmp
Authorization: Bearer {{olga}}
Content-Type: text/plain
`a program's new version`

HTTP 201


MOVE {{base_url}}/webdav/office/hello.tmp
Authorization: Bearer {{olga}}
Destination: {{base_url}}/webdav/office/hello.txt
Overwrite: T

HTTP 423


GET {{base_url}}/api/files/{{doc}}/versions
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$" count == 0


# ─────────────────────────────────────────────────────────────
# 4 — The editor saves. What it replaced is kept as a version.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: lock-one
Content-Type: application/octet-stream
`with a lock from before`

HTTP 409
[Asserts]
header "X-WOPI-Lock" == "lock-three"


# Collabora names the content it loaded. Another one asks the person
# first (1010), and saving again without the header overwrites.
POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: lock-three
X-COOL-WOPI-Timestamp: 2020-01-01T00:00:00Z
Content-Type: application/octet-stream
`based on something older`

HTTP 409
[Asserts]
jsonpath "$.COOLStatusCode" == 1010
jsonpath "$.LastModifiedTime" == "{{loaded_at}}"


POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: lock-three
X-COOL-WOPI-Timestamp: {{loaded_at}}
Content-Type: application/octet-stream
`written in the editor`

HTTP 200
[Asserts]
header "X-WOPI-ItemVersion" exists
jsonpath "$.LastModifiedTime" matches "Z$"


GET {{base_url}}/api/files/{{doc}}/versions
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$" count == 1


GET {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}

HTTP 200
[Asserts]
body == "written in the editor"
header "X-WOPI-ItemVersion" exists


GET {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-MaxExpectedSize: 3

HTTP 412


# ─────────────────────────────────────────────────────────────
# 5 — Renaming and "Save as" from inside the editor.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: RENAME_FILE
X-WOPI-RequestedName: Report
X-WOPI-Lock: lock-one

HTTP 409


# UTF-7: "Übersicht". The extension stays.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: RENAME_FILE
X-WOPI-RequestedName: +ANw-bersicht
X-WOPI-Lock: lock-three

HTTP 200
[Asserts]
jsonpath "$.Name" == "Übersicht"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{token}}

HTTP 200
[Asserts]
jsonpath "$.BaseFileName" == "Übersicht.txt"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: RENAME_FILE
X-WOPI-RequestedName: ../up
X-WOPI-Lock: lock-three

HTTP 400
[Asserts]
header "X-WOPI-InvalidFileNameError" exists


# "Save as" makes a new file and never replaces one.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: PUT_RELATIVE
X-WOPI-SuggestedTarget: .md
Content-Type: application/octet-stream
`saved under another type`

HTTP 200
[Captures]
copy_url: jsonpath "$.Url"
[Asserts]
jsonpath "$.Name" == "Übersicht.md"
jsonpath "$.HostEditUrl" contains "/office/"


# The answer's own address opens it.
GET {{copy_url}}

HTTP 200
[Asserts]
jsonpath "$.BaseFileName" == "Übersicht.md"
jsonpath "$.UserCanWrite" == true


# A suggested name that is taken is changed; an exact one is refused.
POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: PUT_RELATIVE
X-WOPI-SuggestedTarget: .md
Content-Type: application/octet-stream
`and once more`

HTTP 200
[Asserts]
jsonpath "$.Name" != "Übersicht.md"
jsonpath "$.Name" endsWith ".md"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: PUT_RELATIVE
X-WOPI-RelativeTarget: hello.tmp
Content-Type: application/octet-stream
`over an existing file`

HTTP 409


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: PUT_RELATIVE
X-WOPI-RelativeTarget: hello.tmp
X-WOPI-OverwriteRelativeTarget: true
Content-Type: application/octet-stream
`over an existing file`

HTTP 501


# ─────────────────────────────────────────────────────────────
# 6 — One editor per document. Whoever wants to edit one that is
#     open joins the editor it is open in, whatever they picked.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&editor=signed
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.editor" == "plain"


# To read is no conflict.
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&editor=signed&action=view
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.editor" == "signed"


# ─────────────────────────────────────────────────────────────
# 7 — An administrator takes the editor away while the document
#     is open in it: that session may finish and save. A new one
#     is not started, and nobody opens a second editor on it.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": ["signed"], "new_documents": "microsoft" }

HTTP 200
[Asserts]
jsonpath "$.allowed_editors" count == 1
jsonpath "$.updated_by" exists


GET {{base_url}}/api/office-editing
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.new_documents" == "microsoft"
jsonpath "$.editors" count == 1
jsonpath "$.editors[0].id" == "signed"


POST {{base_url}}/wopi/files/{{doc}}/contents?access_token={{token}}
X-WOPI-Lock: lock-three
Content-Type: application/octet-stream
`the last sentence`

HTTP 200


GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}
Authorization: Bearer {{olga}}

HTTP 409
[Asserts]
jsonpath "$.error_type" == "OpenInAnotherEditor"


POST {{base_url}}/wopi/files/{{doc}}?access_token={{token}}
X-WOPI-Override: UNLOCK
X-WOPI-Lock: lock-three

HTTP 200


# Closed: the token is worth nothing in an editor nobody allows.
GET {{base_url}}/wopi/files/{{doc}}?access_token={{token}}

HTTP 401


GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}&editor=plain
Authorization: Bearer {{olga}}

HTTP 422
[Asserts]
jsonpath "$.error_type" == "NoOfficeEditor"


# ─────────────────────────────────────────────────────────────
# 8 — An editor that signs. A token copied out of a browser is
#     not enough: every request needs the editor's signature for
#     this address, this token and this moment. The protocol
#     wants 500 for one that does not have it.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}
Authorization: Bearer {{olga}}

HTTP 200
[Captures]
s_token: jsonpath "$.access_token"
s_url: jsonpath "$.editor_url"
[Asserts]
jsonpath "$.editor" == "signed"
jsonpath "$.editor_url" startsWith "http://signed-editor.invalid/word?"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}

HTTP 500


POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}" }

HTTP 200
[Captures]
proof: jsonpath "$.proof"
stamp: jsonpath "$.timestamp"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Proof: {{proof}}
X-WOPI-TimeStamp: {{stamp}}

HTTP 200
[Asserts]
jsonpath "$.UserCanWrite" == true


# The signature is for that address only.
GET {{base_url}}/wopi/files/{{doc}}/contents?access_token={{s_token}}
X-WOPI-Proof: {{proof}}
X-WOPI-TimeStamp: {{stamp}}

HTTP 500


POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}", "key": "foreign" }

HTTP 200
[Captures]
foreign_proof: jsonpath "$.proof"
foreign_stamp: jsonpath "$.timestamp"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Proof: {{foreign_proof}}
X-WOPI-TimeStamp: {{foreign_stamp}}

HTTP 500


# Older than 20 minutes: a recorded request.
POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}", "age_seconds": 1500 }

HTTP 200
[Captures]
late_proof: jsonpath "$.proof"
late_stamp: jsonpath "$.timestamp"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Proof: {{late_proof}}
X-WOPI-TimeStamp: {{late_stamp}}

HTTP 500


# While an editor changes keys, some of its processes still sign with the
# previous one.
POST {{wopi_mock_url}}/sign
Content-Type: application/json
{ "editor_url": "{{s_url}}", "token": "{{s_token}}", "key": "old" }

HTTP 200
[Captures]
old_proof: jsonpath "$.proof"
old_stamp: jsonpath "$.timestamp"


GET {{base_url}}/wopi/files/{{doc}}?access_token={{s_token}}
X-WOPI-Proof: {{old_proof}}
X-WOPI-TimeStamp: {{old_stamp}}

HTTP 200


# ─────────────────────────────────────────────────────────────
# 9 — An old format opens as a converted copy, not for editing.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/upload
Authorization: Bearer {{olga}}
[MultipartFormData]
folder_id: {{folder}}
file: file,fixtures/hello.txt; text/plain

HTTP 201
[Captures]
letter: jsonpath "$.id"


PUT {{base_url}}/api/files/{{letter}}/rename
Authorization: Bearer {{olga}}
Content-Type: application/json
{ "name": "letter.doc" }

HTTP 200


GET {{base_url}}/api/wopi/editor-url?file_id={{letter}}
Authorization: Bearer {{olga}}

HTTP 422
[Asserts]
jsonpath "$.error_type" == "NoOfficeEditor"


GET {{base_url}}/api/wopi/editor-url?file_id={{letter}}&action=convert
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.action" == "convert"
jsonpath "$.editor_url" startsWith "http://signed-editor.invalid/convert?"


# ─────────────────────────────────────────────────────────────
# 10 — What an administrator cannot choose, and switching it off.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": ["word-perfect"] }

HTTP 400


PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": [] }

HTTP 400


PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": ["plain"], "default_editor": "signed" }

HTTP 400


PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": false }

HTTP 200


GET {{base_url}}/api/office-editing
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.editors" count == 0


GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}
Authorization: Bearer {{olga}}

HTTP 403
[Asserts]
jsonpath "$.error_type" == "OfficeEditingOff"


# Someone who may not see the file learns nothing, off or on.
GET {{base_url}}/api/wopi/editor-url?file_id={{doc}}
Authorization: Bearer {{otto}}

HTTP 404


# ─────────────────────────────────────────────────────────────
# Cleanup: the default choice again, and the users.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/office-editing
Authorization: Bearer {{admin}}
Content-Type: application/json
{ "enabled": true, "allowed_editors": null, "default_editor": "plain" }

HTTP 200


# The default an administrator picks comes first.
GET {{base_url}}/api/office-editing
Authorization: Bearer {{olga}}

HTTP 200
[Asserts]
jsonpath "$.editors[0].id" == "plain"
jsonpath "$.editors" count == 2


# Closed, so it can go to the trash.
DELETE {{base_url}}/api/folders/{{folder}}
Authorization: Bearer {{olga}}

HTTP 204


DELETE {{base_url}}/api/admin/users/{{olga_id}}
Authorization: Bearer {{admin}}

HTTP 200


DELETE {{base_url}}/api/admin/users/{{otto_id}}
Authorization: Bearer {{admin}}

HTTP 200
