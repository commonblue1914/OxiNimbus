# =============================================================
# OxiNimbus — the virus scanner is back (M3 phase C)
# =============================================================
# run.sh section 9 restarted fake-clamd after
# `antivirus_scanner_down.hurl`. That file left a tus upload whose
# completion was refused with 503: every byte arrived, nothing was
# stored. Its retry (a HEAD, as tus clients send before resuming) now
# scans the kept bytes and stores the file. Pins that a scanner outage
# delays an upload and loses nothing.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

GET {{base_url}}/api/admin/tenant/uploads
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
up_id: jsonpath "$.items[?(@.filename == 'av-retry.txt')].id"
folder_id: jsonpath "$.items[?(@.filename == 'av-retry.txt')].folder_id"
[Asserts]
jsonpath "$.items[?(@.filename == 'av-retry.txt')].offset" == 21

HEAD {{base_url}}/api/uploads/tus/{{up_id}}
Authorization: Bearer {{admin_token}}
Tus-Resumable: 1.0.0
HTTP 200
[Asserts]
header "Upload-Offset" == "21"
header "X-OxiCloud-File-Id" exists

GET {{base_url}}/api/folders/{{folder_id}}/resources
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 1
jsonpath "$.items[0].resource.name" == "av-retry.txt"

DELETE {{base_url}}/api/folders/{{folder_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/trash/empty
Authorization: Bearer {{admin_token}}
HTTP 200
