# =============================================================
# OxiNimbus multi-tenant — the AI assistant per organization
# =============================================================
# The assistant is off until an organization's administrator names a
# model. A names one on the server's own network, which the operator
# listed FOR A (`OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES=<A's id>=…`). B has
# no assistant, cannot name A's model, and A's settings and key are
# nothing B can see. A question at A is answered from A's files only.
#
# run.sh starts a stand-in model (src/bin/fake-llm.rs) and checks the
# rows, the model's log and the audit lines afterwards.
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

GET {{base_url}}/api/admin/tenant/ai-assistant
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.local_addresses[0]" == "{{llm_url}}"

PUT {{base_url}}/api/admin/tenant/ai-assistant
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true, "api_style": "openai", "base_url": "{{llm_url}}/v1", "model": "fake", "api_key": "key-of-tenant-a", "protected_files": "block" }
HTTP 200
[Asserts]
jsonpath "$.has_api_key" == true

# What the operator listed for A is not B's to see or to use.
GET {{base_url}}/api/admin/tenant/ai-assistant
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.base_url" == ""
jsonpath "$.has_api_key" == false
jsonpath "$.local_addresses" count == 0

PUT {{base_url}}/api/admin/tenant/ai-assistant
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": true, "api_style": "openai", "base_url": "{{llm_url}}/v1", "model": "fake", "protected_files": "block" }
HTTP 400

GET {{base_url}}/api/ai-assistant
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

POST {{base_url}}/api/ai-assistant/ask
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "messages": [ { "role": "user", "text": "search: tenant" } ] }
HTTP 404
[Asserts]
jsonpath "$.error_type" == "AiAssistantOff"

# A's session is nobody at B.
POST {{base_url}}/api/ai-assistant/ask
Host: {{b_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "messages": [ { "role": "user", "text": "search: tenant" } ] }
HTTP 401


# ── 2. A asks; the answer is made of A's files ────────────────

POST {{base_url}}/api/ai-assistant/ask
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "messages": [ { "role": "user", "text": "list" } ] }
HTTP 200
[Asserts]
body contains "\"type\":\"listing\""
body contains "\"outcome\":\"answered\""
