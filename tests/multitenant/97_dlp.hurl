# =============================================================
# OxiNimbus multi-tenant — data protection (DLP) per organization (M3 phase D)
# =============================================================
# Off until an organization's administrator turns it on. A turns a
# policy on (card numbers keep a file inside), B leaves it off. Each
# uploads the same bytes. A's copy may not go out by link and is in A's
# findings; B's copy is untouched: same content, other organization,
# other policy. B can neither read A's policy nor A's file's label.
# run.sh checks the verdict was recorded for A's tenant only.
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

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "alice", "password": "AlicePasswordB1!" }
HTTP 200
[Captures]
b_alice_token: jsonpath "$.access_token"


# A allows links for this step (step 50 left them off) and turns them
# off again at the end.
PUT {{base_url}}/api/admin/tenant/link-policy
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "links_enabled": true, "drops_enabled": false, "require_password": false }
HTTP 200


# ── 1. Off by default, in every organization; admins only ─────

GET {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.available" == true

GET {{base_url}}/api/admin/tenant/dlp
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/admin/tenant/dlp
Host: {{b_host}}
Authorization: Bearer {{b_alice_token}}
HTTP 403


# ── 2. The same bytes in both ─────────────────────────────────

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
file: file,fixtures/dlp-card.txt; text/plain
HTTP 201
[Captures]
a_file: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{b_host}}
Authorization: Bearer {{b_token}}
[MultipartFormData]
folder_id: {{b_home}}
file: file,fixtures/dlp-card.txt; text/plain
HTTP 201
[Captures]
b_file: jsonpath "$.id"


# ── 3. A turns a policy on ────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "confidential", "name": "Confidential", "blocks_external": true } ],
  "rules": [ { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" } ]
}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

# B's policy is B's own.
GET {{base_url}}/api/admin/tenant/dlp
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.labels" count == 0

GET {{base_url}}/api/files/{{a_file}}/label
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.rule_label" == "confidential"
jsonpath "$.may_leave" == false

# A's link on it: refused.
POST {{base_url}}/api/shares
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "item_id": "{{a_file}}", "item_type": "file" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

GET {{base_url}}/api/admin/tenant/dlp/findings
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.file_id == '{{a_file}}')].rule_label" == "confidential"
jsonpath "$.items[?(@.file_id == '{{b_file}}')].file_id" not exists


# ── 4. B is untouched, and cannot look into A ─────────────────

GET {{base_url}}/api/files/{{b_file}}/label
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.dlp_enabled" == false
jsonpath "$.may_leave" == true

GET {{base_url}}/api/files/{{a_file}}/label
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

GET {{base_url}}/api/admin/tenant/dlp/findings
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0

# A's token is A's: it opens nothing on B's hostname.
GET {{base_url}}/api/admin/tenant/dlp
Host: {{b_host}}
Authorization: Bearer {{a_token}}
HTTP 401


# ── 5. A turns it off again: the link goes through ───────────

PUT {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 200

POST {{base_url}}/api/shares
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "item_id": "{{a_file}}", "item_type": "file" }
HTTP 201
[Captures]
a_link: jsonpath "$.id"

DELETE {{base_url}}/api/shares/{{a_link}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 204

PUT {{base_url}}/api/admin/tenant/link-policy
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "links_enabled": false, "drops_enabled": false, "require_password": false }
HTTP 200
