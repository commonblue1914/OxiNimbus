# =============================================================
# OxiNimbus multi-tenant — the virus scanner is down (M3 phase C)
# =============================================================
# run.sh stopped fake-clamd. A scans its uploads: they are refused with
# 503 and `Retry-After`, and nothing is stored. B does not scan: its
# uploads go on as if no scanner existed. One organization's add-on must
# never take another's uploads down with it.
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

PUT {{base_url}}/webdav/av-outage.txt
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: text/plain
`clean, but A cannot have it checked right now`
HTTP 503
[Asserts]
header "Retry-After" == "30"
jsonpath "$.error_type" == "ScannerUnavailable"

GET {{base_url}}/webdav/av-outage.txt
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

PUT {{base_url}}/webdav/av-outage.txt
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: text/plain
`B does not scan; the outage is none of its business`
HTTP 201
