# =============================================================
# OxiNimbus — the virus scanner is down (M3 phase C)
# =============================================================
# run.sh section 9 stopped fake-clamd before this file. Scanning is on
# (single-tenant default), so an upload that cannot be scanned is
# REFUSED with 503 `ScannerUnavailable` and `Retry-After: 30`, and
# nothing is stored: never "stored unscanned". A regression that failed
# open here would publish unscanned bytes during every scanner outage,
# silently; these pins catch it on three doors.
#
# The tus upload's bytes are kept for the client's retry;
# `antivirus_scanner_back.hurl` completes it once the scanner is back.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

POST {{base_url}}/api/folders
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "hurl-av-down" }
HTTP 201
[Captures]
folder_id: jsonpath "$.id"
folder_b64: jsonpath "$.id" utf8Encode base64Encode

POST {{base_url}}/api/files/upload
Authorization: Bearer {{admin_token}}
[MultipartFormData]
folder_id: {{folder_id}}
file: file,fixtures/hello.txt; text/plain
HTTP 503
[Asserts]
header "Retry-After" == "30"
jsonpath "$.error_type" == "ScannerUnavailable"

PUT {{base_url}}/webdav/hurl-av-down/down.txt
Authorization: Bearer {{admin_token}}
Content-Type: text/plain
`clean bytes, but nobody can say so right now`
HTTP 503
[Asserts]
header "Retry-After" == "30"

# Nothing of either was stored, and nothing was quarantined.
GET {{base_url}}/api/folders/{{folder_id}}/resources
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0

# tus: the completing PATCH answers 503; the bytes stay (offset = length)
# for a retry.
POST {{base_url}}/api/uploads/tus
Authorization: Bearer {{admin_token}}
Tus-Resumable: 1.0.0
Upload-Length: 21
Upload-Metadata: filename YXYtcmV0cnkudHh0,folder_id {{folder_b64}}
HTTP 201
[Captures]
tus_up: header "Location"

PATCH {{base_url}}{{tus_up}}
Authorization: Bearer {{admin_token}}
Tus-Resumable: 1.0.0
Upload-Offset: 0
Content-Type: application/offset+octet-stream
`retry after an outage`
HTTP 503
[Asserts]
header "Retry-After" == "30"
jsonpath "$.error_type" == "ScannerUnavailable"

# A tus client asks for the offset before resuming. Answering 200 with
# offset == length would read as "done" (tus-js-client), and the file
# was never stored: the answer is the same 503.
HEAD {{base_url}}{{tus_up}}
Authorization: Bearer {{admin_token}}
Tus-Resumable: 1.0.0
HTTP 503
[Asserts]
header "Retry-After" == "30"

GET {{base_url}}/api/folders/{{folder_id}}/resources
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0

GET {{base_url}}/api/admin/tenant/quarantine?state=held&limit=200
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$[?(@.file_name == 'av-retry.txt')]" not exists
