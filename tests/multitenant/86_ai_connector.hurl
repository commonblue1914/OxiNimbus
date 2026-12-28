# =============================================================
# OxiNimbus multi-tenant — AI apps per organization (M4)
# =============================================================
# The connector is off until an organization's administrator turns it on.
# A turns it on; B is as if there were none. Then B turns it on too, and
# nothing of A's opens anything at B: not a key, not a sign-in waiting for
# an answer, not a code, not a token. The addresses an app is given are
# those of the hostname it asked at.
#
# run.sh starts the server with an https address, so that signing in is
# offered; the cookie is therefore `Secure`, and sent by hand here. It
# checks the rows and the audit lines afterwards.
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


# ── 1. A turns it on; B is as if there were none ──────────────

PUT {{base_url}}/api/admin/tenant/ai-connector
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200
[Asserts]
jsonpath "$.url" == "https://{{a_host}}/mcp"

GET {{base_url}}/api/admin/tenant/ai-connector
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.updated_at" == null

POST {{base_url}}/mcp
Host: {{b_host}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 404

GET {{base_url}}/.well-known/oauth-authorization-server
Host: {{b_host}}
HTTP 404

POST {{base_url}}/mcp
Host: {{a_host}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 401
[Asserts]
header "WWW-Authenticate" contains "https://{{a_host}}/.well-known/oauth-protected-resource/mcp"

GET {{base_url}}/.well-known/oauth-authorization-server
Host: {{a_host}}
HTTP 200
[Asserts]
jsonpath "$.issuer" == "https://{{a_host}}"
jsonpath "$.token_endpoint" == "https://{{a_host}}/oauth/token"


# ── 2. A key of A's, at A and at B ────────────────────────────

PUT {{base_url}}/webdav/ai-connector-a.txt
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: text/plain
`Only organization A knows about the heron.`
HTTP 201

PUT {{base_url}}/webdav/ai-connector-b.txt
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: text/plain
`Only organization B knows about the ibis.`
HTTP 201

POST {{base_url}}/api/ai-connector/keys
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "A's laptop" }
HTTP 201
[Captures]
a_key: jsonpath "$.key"

POST {{base_url}}/mcp
Host: {{a_host}}
Authorization: Bearer {{a_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "ai-connector" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].title" == "ai-connector-a.txt"
jsonpath "$.result.structuredContent.results[0].url" startsWith "https://{{a_host}}/files/"
[Captures]
a_file: jsonpath "$.result.structuredContent.results[0].id"

# Off at B: not even that the key is unknown.
POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{a_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }
HTTP 404

PUT {{base_url}}/api/admin/tenant/ai-connector
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200

POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{a_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }
HTTP 401

POST {{base_url}}/api/ai-connector/keys
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "name": "B's laptop" }
HTTP 201
[Captures]
b_key: jsonpath "$.key"

# A's file, asked for by its id at B.
POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{b_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{a_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
body not contains "heron"

POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{b_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "ai-connector" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].title" == "ai-connector-b.txt"


# ── 3. A sign-in started at A ─────────────────────────────────

# The app registers at A. The id is the registration itself, so B would
# understand it too; it opens nothing.
POST {{base_url}}/oauth/register
Host: {{a_host}}
Content-Type: application/json
{ "client_name": "Desk app", "redirect_uris": ["http://127.0.0.1:4711/cb"] }
HTTP 201
[Captures]
client: jsonpath "$.client_id"

# A resource of A's named at B is not B's.
GET {{base_url}}/oauth/authorize
Host: {{b_host}}
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
resource: https://{{a_host}}/mcp
HTTP 303
[Asserts]
header "Location" startsWith "http://127.0.0.1:4711/cb?error=invalid_target"

GET {{base_url}}/oauth/authorize
Host: {{a_host}}
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
resource: https://{{a_host}}/mcp
HTTP 303
[Captures]
flow: header "Location" regex "^https://a\\.test/login\\?flow=([0-9a-f]+)$"
flow_cookie: header "Set-Cookie" regex "^([^;]+);"
[Asserts]
header "Set-Cookie" contains "Secure"

GET {{base_url}}/api/auth/pending-flow/{{flow}}
Host: {{b_host}}
HTTP 404

POST {{base_url}}/api/ai-connector/requests/{{flow}}/approve
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Cookie: {{flow_cookie}}
HTTP 404

GET {{base_url}}/api/auth/pending-flow/{{flow}}
Host: {{a_host}}
HTTP 200
[Asserts]
jsonpath "$.kind" == "ai_connector"

POST {{base_url}}/api/ai-connector/requests/{{flow}}/approve
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Cookie: {{flow_cookie}}
HTTP 200
[Captures]
code: jsonpath "$.redirect_to" regex "[?&]code=([^&]+)"
[Asserts]
jsonpath "$.redirect_to" contains "iss=https%3A%2F%2Fa.test"

# The code, the tokens: each unknown at B, and no worse for having been
# tried there.
POST {{base_url}}/oauth/token
Host: {{b_host}}
[Form]
grant_type: authorization_code
code: {{code}}
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_verifier: dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
HTTP 400
[Asserts]
jsonpath "$.error" == "invalid_grant"

POST {{base_url}}/oauth/token
Host: {{a_host}}
[Form]
grant_type: authorization_code
code: {{code}}
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_verifier: dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
HTTP 200
[Captures]
access: jsonpath "$.access_token"
refresh: jsonpath "$.refresh_token"

POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{access}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 7, "method": "tools/list" }
HTTP 401

POST {{base_url}}/oauth/token
Host: {{b_host}}
[Form]
grant_type: refresh_token
refresh_token: {{refresh}}
client_id: {{client}}
HTTP 400

POST {{base_url}}/oauth/revoke
Host: {{b_host}}
[Form]
token: {{refresh}}
HTTP 200

POST {{base_url}}/mcp
Host: {{a_host}}
Authorization: Bearer {{access}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{a_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" contains "heron"

POST {{base_url}}/oauth/token
Host: {{a_host}}
[Form]
grant_type: refresh_token
refresh_token: {{refresh}}
client_id: {{client}}
HTTP 200

# A's list is A's: two connections there, one at B.
GET {{base_url}}/api/ai-connector/connections
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2

GET {{base_url}}/api/ai-connector/connections
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].name" == "B's laptop"
[Captures]
b_connection: jsonpath "$[0].id"

DELETE {{base_url}}/api/ai-connector/connections/{{b_connection}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404


# ── 4. A's choice is A's ──────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/ai-connector
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": false, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200

POST {{base_url}}/mcp
Host: {{a_host}}
Authorization: Bearer {{a_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }
HTTP 404

POST {{base_url}}/mcp
Host: {{b_host}}
Authorization: Bearer {{b_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }
HTTP 200
