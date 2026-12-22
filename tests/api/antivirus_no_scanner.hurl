# =============================================================
# OxiNimbus — virus scanning on a server WITHOUT a scanner (M3 phase C)
# =============================================================
# The main API pass runs with no `OXICLOUD_ANTIVIRUS_SCANNER`. Scanning
# is an add-on: without a scanner the switch is reported (on, the
# single-tenant default) but `available` is false, and nothing is ever
# refused for it. A regression that made the gate fail closed on a
# missing scanner would refuse every upload on every server that never
# asked for scanning; the upload below would then answer 503.
#
# The scanner-on cases run in their own pass (run.sh section 9,
# `antivirus_scan.hurl`, `antivirus_scanner_down.hurl`).
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

GET {{base_url}}/api/admin/tenant/antivirus
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.available" == false

# The quarantine is empty, and the list answers (no scanner is no error).
GET {{base_url}}/api/admin/tenant/quarantine
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

POST {{base_url}}/api/folders
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "hurl-antivirus-no-scanner" }
HTTP 201
[Captures]
folder_id: jsonpath "$.id"

# Bytes a scanner would flag are stored as they are: there is no scanner.
POST {{base_url}}/api/files/upload
Authorization: Bearer {{admin_token}}
[MultipartFormData]
folder_id: {{folder_id}}
file: file,fixtures/av-infected.txt; text/plain
HTTP 201
[Asserts]
jsonpath "$.name" == "av-infected.txt"

PUT {{base_url}}/webdav/hurl-antivirus-no-scanner/av-webdav.txt
Authorization: Bearer {{admin_token}}
Content-Type: text/plain
`OXI-AV-TEST-INFECTED stored unscanned`
HTTP 201

# Cleanup: to the trash, then out of it.
DELETE {{base_url}}/api/folders/{{folder_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/trash/empty
Authorization: Bearer {{admin_token}}
HTTP *
