# =============================================================
# OxiNimbus — the built-in AI assistant, operator's switch off
# =============================================================
# Runs in the pass that starts the server with
# OXICLOUD_ENABLE_AI_ASSISTANT=false: whatever an organization stored,
# there is no assistant. Its settings stay readable, so that an
# administrator sees why.

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

GET {{base_url}}/api/config
HTTP 200
[Asserts]
jsonpath "$.features.ai_assistant" == false

# An organization that had it on before the operator turned it off.
PUT {{base_url}}/api/admin/tenant/ai-assistant
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "api_style": "openai", "base_url": "https://models.example.com/v1", "model": "some-model", "protected_files": "block" }
HTTP 200
[Asserts]
jsonpath "$.available" == false

GET {{base_url}}/api/ai-assistant
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.host" == ""

POST {{base_url}}/api/ai-assistant/ask
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "messages": [ { "role": "user", "text": "list" } ] }
HTTP 404
[Asserts]
jsonpath "$.error_type" == "AiAssistantOff"

POST {{base_url}}/api/admin/tenant/ai-assistant/test
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.ok" == false
jsonpath "$.reason" == "not_set_up"

PUT {{base_url}}/api/admin/tenant/ai-assistant
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "api_style": "openai", "base_url": "", "model": "", "protected_files": "block" }
HTTP 200
