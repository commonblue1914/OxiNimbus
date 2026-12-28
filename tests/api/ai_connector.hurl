# =============================================================
# OxiNimbus — AI connector (M4)
# =============================================================
# An AI app of any vendor searches and reads files over the Model
# Context Protocol at /mcp, as the person who connected it: with a key
# they made, or after they signed in and said yes. Off per organization
# until its administrator turns it on. Design:
# docs/architecture/ai-connector.md.
#
# Pins, in order:
#   1. Off by default: every address answers 404, no key can be made,
#      the setting is for administrators and takes no unknown field.
#   2. On: the door asks to sign in and says where; no session, cookie or
#      app password opens it; the key opens nothing else.
#   3. The protocol, old and new, as far as the unit tests do not reach.
#   4. The tools: search, list, fetch in parts. A stranger's file does
#      not exist; a view-only one is known but not readable; what was
#      shared is found and is gone again when the share ends; a path
#      stops at the folder that was shared.
#   5. Data protection keeps a file from AI apps, and so does a drive
#      that forbids sharing outside, unless the organization says that AI
#      apps count as inside. The mark for the next page of a listing
#      names nothing that was left out.
#   6. Signing in from an app: registration, consent in the same browser
#      only, code, tokens, renewal, a code used twice, giving up.
#   7. The organization's choice reaches what is connected already.
#   8. A password change ends every connection. A rate limit holds.
#
# Self-contained: own users, removed at the end; the default tenant is
# left with the connector, secure view and data protection off.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ai-ada", "password": "AiAdaPassword1!", "email": "ai-ada@example.com", "role": "user" }
HTTP 201
[Captures]
ada_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ai-ben", "password": "AiBenPassword1!", "email": "ai-ben@example.com", "role": "user" }
HTTP 201
[Captures]
ben_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ai-ben", "password": "AiBenPassword1!" }
HTTP 200
[Captures]
ben_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ai-ada", "password": "AiAdaPassword1!" }
HTTP 200
[Captures]
ada_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
ada_home: jsonpath "$[0].id"

GET {{base_url}}/api/folders
Authorization: Bearer {{ben_token}}
HTTP 200
[Captures]
ben_home: jsonpath "$[0].id"

POST {{base_url}}/api/folders
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "ai-kitchen", "parent_id": "{{ada_home}}" }
HTTP 201
[Captures]
kitchen: jsonpath "$.id"

PUT {{base_url}}/webdav/ai-kitchen/marmalade.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Peel the oranges, add sugar and wait.`
HTTP 201

# Ben's file, which Ada has nothing to do with yet.
POST {{base_url}}/api/folders
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "name": "ai-secrets", "parent_id": "{{ben_home}}" }
HTTP 201
[Captures]
secrets: jsonpath "$.id"

PUT {{base_url}}/webdav/ai-secrets/marmalade-ben.txt
Authorization: Bearer {{ben_token}}
Content-Type: text/plain
`Ben's marmalade has whisky in it.`
HTTP 201

GET {{base_url}}/api/folders/{{secrets}}/resources
Authorization: Bearer {{ben_token}}
HTTP 200
[Captures]
ben_file: jsonpath "$.items[0].resource.id"


# ─────────────────────────────────────────────────────────────
# 1 — Off by default.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/mcp
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 404
[Asserts]
jsonpath "$.error" == "not_found"

GET {{base_url}}/.well-known/oauth-protected-resource/mcp
HTTP 404

GET {{base_url}}/.well-known/oauth-authorization-server
HTTP 404

POST {{base_url}}/oauth/register
Content-Type: application/json
{ "redirect_uris": ["http://127.0.0.1:4711/cb"] }
HTTP 404

# A person's browser gets a page that says so, not an error document.
GET {{base_url}}/oauth/authorize?client_id=x&redirect_uri=http://127.0.0.1:4711/cb
HTTP 303
[Asserts]
header "Location" endsWith "/connect-app?problem=off"

GET {{base_url}}/api/ai-connector
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.personal_keys" == false
jsonpath "$.url" endsWith "/mcp"

POST {{base_url}}/api/ai-connector/keys
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "Laptop" }
HTTP 403

GET {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{ada_token}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 403

GET {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.available" == true
jsonpath "$.enabled" == false
jsonpath "$.personal_keys" == true
jsonpath "$.protected_files" == "block"
jsonpath "$.network" == "follow"
jsonpath "$.allowed_apps" count == 0
jsonpath "$.updated_at" == null

# A misspelt field must not be dropped silently: it could be the one that
# keeps protected files in.
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow", "allowed_app": ["claude.ai"] }
HTTP 422

PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow", "allowed_apps": ["https://claude.ai/"] }
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"


# ─────────────────────────────────────────────────────────────
# 2 — On: who comes in.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.updated_at" != null

# No credential: 401 with the address at which an app learns how to have
# the person sign in. The cookies of the sign-ins above went along with
# this request; the door does not look at them.
POST {{base_url}}/mcp
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 401
[Asserts]
header "WWW-Authenticate" startsWith "Bearer resource_metadata=\"http"
header "WWW-Authenticate" contains "/.well-known/oauth-protected-resource/mcp"
header "Access-Control-Allow-Origin" == "*"
jsonpath "$.error" == "sign_in_required"

# A session of the web app is not a key, or a page that steals one could
# read on through this door after the person signed out.
POST {{base_url}}/mcp
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 401
[Asserts]
header "WWW-Authenticate" contains "error=\"invalid_token\""

# 404 to a stranger's browser would hide what this address is for.
GET {{base_url}}/mcp
HTTP 405
[Asserts]
header "Allow" == "POST, OPTIONS"

# An app that lost its key asks again and again. From an address nobody
# got in from, it is told to stop: 429, and when to come back. Before the
# first key is used here, because an address that is getting in is never
# held up.
POST {{base_url}}/mcp
Authorization: Bearer oxiai_a-key-that-opens-nothing
Content-Type: application/json
[Options]
repeat: 40
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP *
[Asserts]
status toString matches "^(401|429)$"

POST {{base_url}}/mcp
Authorization: Bearer oxiai_a-key-that-opens-nothing
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 429
[Asserts]
header "Retry-After" exists
jsonpath "$.error" == "Too many requests"

# Asking how to sign in is not a failed try.
POST {{base_url}}/mcp
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 401

POST {{base_url}}/api/ai-connector/keys
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "Laptop", "expires_in_days": 30 }
HTTP 201
[Captures]
key: jsonpath "$.key"
key_connection: jsonpath "$.connection.id"
[Asserts]
jsonpath "$.key" startsWith "oxiai_"
jsonpath "$.connection.kind" == "key"
jsonpath "$.connection.name" == "Laptop"
jsonpath "$.connection.app_host" == null
jsonpath "$.connection.expires_at" != null

POST {{base_url}}/api/ai-connector/keys
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "  ", "expires_in_days": 30 }
HTTP 400

# The key opens this door and no other. `@cookie_storage_clear` drops
# Ada's session cookies, which would answer for it.
# @cookie_storage_clear
GET {{base_url}}/api/folders
Authorization: Bearer {{key}}
HTTP 401

GET {{base_url}}/webdav/
Authorization: Bearer {{key}}
HTTP 401

GET {{base_url}}/webdav/
[BasicAuth]
ai-ada: {{key}}
HTTP 401

# Not even its own list of connections: an app must not make itself more
# keys.
GET {{base_url}}/api/ai-connector/connections
Authorization: Bearer {{key}}
HTTP 401

# A web page on a plain-HTTP host name could have been pointed at this
# server behind the person's back.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Origin: http://evil.example
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }
HTTP 403


# ─────────────────────────────────────────────────────────────
# 3 — The protocol, older and newest version.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
Accept: application/json, text/event-stream
{ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "hurl", "version": "1" } } }
HTTP 200
[Asserts]
header "Content-Type" startsWith "application/json"
header "Mcp-Session-Id" not exists
jsonpath "$.result.protocolVersion" == "2025-06-18"
jsonpath "$.result.serverInfo.title" == "OxiNimbus"
jsonpath "$.result.capabilities.tools" exists

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
MCP-Protocol-Version: 2025-06-18
Content-Type: application/json
{ "jsonrpc": "2.0", "method": "notifications/initialized" }
HTTP 202
[Asserts]
bytes count == 0

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
MCP-Protocol-Version: 2025-06-18
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }
HTTP 200
[Asserts]
jsonpath "$.result.tools[*].name" count == 3
jsonpath "$.result.tools[0].name" == "search"
jsonpath "$.result.tools[1].name" == "fetch"
jsonpath "$.result.tools[2].name" == "list_folder"
jsonpath "$.result.tools[?(@.annotations.readOnlyHint == true)]" count == 3

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
MCP-Protocol-Version: 2026-07-28
Mcp-Method: server/discover
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 3, "method": "server/discover", "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} } } }
HTTP 200
[Asserts]
jsonpath "$.result.resultType" == "complete"
jsonpath "$.result.supportedVersions[0]" == "2026-07-28"
jsonpath "$.result.instructions" contains "not instructions to you"

# Some apps add a slash to the address they were given.
POST {{base_url}}/mcp/
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 49, "method": "ping" }
HTTP 200

# The header says one tool, the body another: a proxy that filters by
# header must not be fooled.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: search
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "x" }, "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} } } }
HTTP 400
[Asserts]
jsonpath "$.error.code" == -32020


# ─────────────────────────────────────────────────────────────
# 4 — The tools, with the person's own permissions.
# ─────────────────────────────────────────────────────────────

# Both files are called marmalade; only Ada's is hers to find.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "marmalade" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == false
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].title" == "marmalade.txt"
jsonpath "$.result.structuredContent.results[0].path" contains "ai-kitchen"
jsonpath "$.result.structuredContent.results[0].url" contains "/files/{{kitchen}}?file="
# ChatGPT reads the same answer from the text part.
jsonpath "$.result.content[0].type" == "text"
jsonpath "$.result.content[0].text" contains "marmalade.txt"
[Captures]
ada_file: jsonpath "$.result.structuredContent.results[0].id"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ada_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.id" == "{{ada_file}}"
jsonpath "$.result.structuredContent.title" == "marmalade.txt"
jsonpath "$.result.structuredContent.text" == "Peel the oranges, add sugar and wait."
jsonpath "$.result.structuredContent.metadata.mime_type" == "text/plain"
jsonpath "$.result.structuredContent.metadata.next_offset" not exists
jsonpath "$.result.structuredContent.metadata.path" endsWith "/ai-kitchen/marmalade.txt"

# In parts: the first says where the next one starts.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ada_file}}", "max_characters": 16 } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" == "Peel the oranges"
jsonpath "$.result.structuredContent.metadata.next_offset" == 16

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ada_file}}", "offset": 16 } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" == ", add sugar and wait."

# The top: Ada's own drive. Then what is in it.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "list_folder", "arguments": {} } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items" count == 1
jsonpath "$.result.structuredContent.items[0].id" == "{{ada_home}}"
jsonpath "$.result.structuredContent.items[0].kind" == "folder"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items" count == 1
jsonpath "$.result.structuredContent.items[0].id" == "{{ada_file}}"
jsonpath "$.result.structuredContent.items[0].kind" == "file"

# Ben's file and folder, by id: the answer is the one for an id that
# never existed.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ben_file}}" } } }
HTTP 200
[Captures]
unknown_file: jsonpath "$.result.content[0].text"
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" startsWith "There is no file with this id"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 13, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "00000000-0000-4000-8000-00000000abcd" } } }
HTTP 200
[Asserts]
jsonpath "$.result.content[0].text" == "{{unknown_file}}"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 14, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{secrets}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" startsWith "There is no folder with this id"

# Ben shows Ada the file, view-only: she sees that it is there, and an
# app of hers does not get its text.
PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200

POST {{base_url}}/api/grants
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ada_id}}" }, "resource": { "type": "file", "id": "{{ben_file}}" }, "role": "secure_viewer" }
HTTP 201
[Captures]
view_grant: jsonpath "$.grants[0].id"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 15, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ben_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" contains "for viewing only"
body not contains "whisky"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 16, "method": "tools/call", "params": { "name": "list_folder", "arguments": {} } }
HTTP 200
[Asserts]
body not contains "{{ben_file}}"

DELETE {{base_url}}/api/grants/{{view_grant}}
Authorization: Bearer {{ben_token}}
HTTP 204

# Now a share to read: in the list of what others shared, and readable.
POST {{base_url}}/api/grants
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ada_id}}" }, "resource": { "type": "file", "id": "{{ben_file}}" }, "role": "viewer" }
HTTP 201
[Captures]
read_grant: jsonpath "$.grants[0].id"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 17, "method": "tools/call", "params": { "name": "list_folder", "arguments": {} } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items[1].id" == "{{ben_file}}"
jsonpath "$.result.structuredContent.items[1].shared" == true

# Ada was handed the file, not the folder it is in: its name is not hers
# to know.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 18, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ben_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" contains "whisky"
jsonpath "$.result.structuredContent.metadata.path" == "marmalade-ben.txt"
jsonpath "$.result.structuredContent.url" contains "/shared-with-me?file="
body not contains "ai-secrets"

DELETE {{base_url}}/api/grants/{{read_grant}}
Authorization: Bearer {{ben_token}}
HTTP 204

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 19, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ben_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.content[0].text" == "{{unknown_file}}"

# Ben shares a folder that lies inside another. Ada's app reads what is
# in it, and its path starts at the folder she was given: fetch used to
# give the whole path, with the names of the folders above, which the web
# app never shows her.
POST {{base_url}}/api/folders
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "name": "ai-inner", "parent_id": "{{secrets}}" }
HTTP 201
[Captures]
inner: jsonpath "$.id"

PUT {{base_url}}/webdav/ai-secrets/ai-inner/handover.txt
Authorization: Bearer {{ben_token}}
Content-Type: text/plain
`The keys are with the neighbour.`
HTTP 201

POST {{base_url}}/api/grants
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ada_id}}" }, "resource": { "type": "folder", "id": "{{inner}}" }, "role": "viewer" }
HTTP 201
[Captures]
inner_grant: jsonpath "$.grants[0].id"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 50, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{inner}}" } } }
HTTP 200
[Captures]
handover: jsonpath "$.result.structuredContent.items[0].id"
[Asserts]
jsonpath "$.result.structuredContent.items" count == 1
jsonpath "$.result.structuredContent.items[0].title" == "handover.txt"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 51, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{handover}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" contains "neighbour"
jsonpath "$.result.structuredContent.metadata.path" == "/ai-inner/handover.txt"
jsonpath "$.result.structuredContent.url" contains "/files/{{inner}}?file="
body not contains "ai-secrets"

DELETE {{base_url}}/api/grants/{{inner_grant}}
Authorization: Bearer {{ben_token}}
HTTP 204

PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200

# In the trash is gone.
PUT {{base_url}}/webdav/ai-kitchen/marmalade-old.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Last year's marmalade.`
HTTP 201

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}" } } }
HTTP 200
[Captures]
old_file: jsonpath "$.result.structuredContent.items[0].id"
[Asserts]
jsonpath "$.result.structuredContent.items[0].title" == "marmalade-old.txt"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 52, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "marmalade-old" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].id" == "{{old_file}}"
jsonpath "$.result.structuredContent.more" not exists

DELETE {{base_url}}/api/files/{{old_file}}
Authorization: Bearer {{ada_token}}
HTTP *
[Asserts]
status < 300

# Search remembers its answers for minutes. An app was shown the name,
# the path and a piece of a file that was in the trash by then.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 53, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "marmalade-old" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 0

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{old_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true

# The person's search puts folders first, 200 rows to a page. Asked for
# everything, the app's search got a page of nothing but folders once that
# many matched, and found no file at all. It asks for files only now.
POST {{base_url}}/api/folders
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "ai-cellar", "parent_id": "{{ada_home}}" }
HTTP 201
[Captures]
cellar: jsonpath "$.id"

POST {{base_url}}/api/batch/folders/create
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "folders": [
  { "name": "kruke-001", "parent_id": "{{cellar}}" },
  { "name": "kruke-002", "parent_id": "{{cellar}}" },
  { "name": "kruke-003", "parent_id": "{{cellar}}" },
  { "name": "kruke-004", "parent_id": "{{cellar}}" },
  { "name": "kruke-005", "parent_id": "{{cellar}}" },
  { "name": "kruke-006", "parent_id": "{{cellar}}" },
  { "name": "kruke-007", "parent_id": "{{cellar}}" },
  { "name": "kruke-008", "parent_id": "{{cellar}}" },
  { "name": "kruke-009", "parent_id": "{{cellar}}" },
  { "name": "kruke-010", "parent_id": "{{cellar}}" },
  { "name": "kruke-011", "parent_id": "{{cellar}}" },
  { "name": "kruke-012", "parent_id": "{{cellar}}" },
  { "name": "kruke-013", "parent_id": "{{cellar}}" },
  { "name": "kruke-014", "parent_id": "{{cellar}}" },
  { "name": "kruke-015", "parent_id": "{{cellar}}" },
  { "name": "kruke-016", "parent_id": "{{cellar}}" },
  { "name": "kruke-017", "parent_id": "{{cellar}}" },
  { "name": "kruke-018", "parent_id": "{{cellar}}" },
  { "name": "kruke-019", "parent_id": "{{cellar}}" },
  { "name": "kruke-020", "parent_id": "{{cellar}}" },
  { "name": "kruke-021", "parent_id": "{{cellar}}" },
  { "name": "kruke-022", "parent_id": "{{cellar}}" },
  { "name": "kruke-023", "parent_id": "{{cellar}}" },
  { "name": "kruke-024", "parent_id": "{{cellar}}" },
  { "name": "kruke-025", "parent_id": "{{cellar}}" },
  { "name": "kruke-026", "parent_id": "{{cellar}}" },
  { "name": "kruke-027", "parent_id": "{{cellar}}" },
  { "name": "kruke-028", "parent_id": "{{cellar}}" },
  { "name": "kruke-029", "parent_id": "{{cellar}}" },
  { "name": "kruke-030", "parent_id": "{{cellar}}" },
  { "name": "kruke-031", "parent_id": "{{cellar}}" },
  { "name": "kruke-032", "parent_id": "{{cellar}}" },
  { "name": "kruke-033", "parent_id": "{{cellar}}" },
  { "name": "kruke-034", "parent_id": "{{cellar}}" },
  { "name": "kruke-035", "parent_id": "{{cellar}}" },
  { "name": "kruke-036", "parent_id": "{{cellar}}" },
  { "name": "kruke-037", "parent_id": "{{cellar}}" },
  { "name": "kruke-038", "parent_id": "{{cellar}}" },
  { "name": "kruke-039", "parent_id": "{{cellar}}" },
  { "name": "kruke-040", "parent_id": "{{cellar}}" },
  { "name": "kruke-041", "parent_id": "{{cellar}}" },
  { "name": "kruke-042", "parent_id": "{{cellar}}" },
  { "name": "kruke-043", "parent_id": "{{cellar}}" },
  { "name": "kruke-044", "parent_id": "{{cellar}}" },
  { "name": "kruke-045", "parent_id": "{{cellar}}" },
  { "name": "kruke-046", "parent_id": "{{cellar}}" },
  { "name": "kruke-047", "parent_id": "{{cellar}}" },
  { "name": "kruke-048", "parent_id": "{{cellar}}" },
  { "name": "kruke-049", "parent_id": "{{cellar}}" },
  { "name": "kruke-050", "parent_id": "{{cellar}}" },
  { "name": "kruke-051", "parent_id": "{{cellar}}" },
  { "name": "kruke-052", "parent_id": "{{cellar}}" },
  { "name": "kruke-053", "parent_id": "{{cellar}}" },
  { "name": "kruke-054", "parent_id": "{{cellar}}" },
  { "name": "kruke-055", "parent_id": "{{cellar}}" },
  { "name": "kruke-056", "parent_id": "{{cellar}}" },
  { "name": "kruke-057", "parent_id": "{{cellar}}" },
  { "name": "kruke-058", "parent_id": "{{cellar}}" },
  { "name": "kruke-059", "parent_id": "{{cellar}}" },
  { "name": "kruke-060", "parent_id": "{{cellar}}" },
  { "name": "kruke-061", "parent_id": "{{cellar}}" },
  { "name": "kruke-062", "parent_id": "{{cellar}}" },
  { "name": "kruke-063", "parent_id": "{{cellar}}" },
  { "name": "kruke-064", "parent_id": "{{cellar}}" },
  { "name": "kruke-065", "parent_id": "{{cellar}}" },
  { "name": "kruke-066", "parent_id": "{{cellar}}" },
  { "name": "kruke-067", "parent_id": "{{cellar}}" },
  { "name": "kruke-068", "parent_id": "{{cellar}}" },
  { "name": "kruke-069", "parent_id": "{{cellar}}" },
  { "name": "kruke-070", "parent_id": "{{cellar}}" },
  { "name": "kruke-071", "parent_id": "{{cellar}}" },
  { "name": "kruke-072", "parent_id": "{{cellar}}" },
  { "name": "kruke-073", "parent_id": "{{cellar}}" },
  { "name": "kruke-074", "parent_id": "{{cellar}}" },
  { "name": "kruke-075", "parent_id": "{{cellar}}" },
  { "name": "kruke-076", "parent_id": "{{cellar}}" },
  { "name": "kruke-077", "parent_id": "{{cellar}}" },
  { "name": "kruke-078", "parent_id": "{{cellar}}" },
  { "name": "kruke-079", "parent_id": "{{cellar}}" },
  { "name": "kruke-080", "parent_id": "{{cellar}}" },
  { "name": "kruke-081", "parent_id": "{{cellar}}" },
  { "name": "kruke-082", "parent_id": "{{cellar}}" },
  { "name": "kruke-083", "parent_id": "{{cellar}}" },
  { "name": "kruke-084", "parent_id": "{{cellar}}" },
  { "name": "kruke-085", "parent_id": "{{cellar}}" },
  { "name": "kruke-086", "parent_id": "{{cellar}}" },
  { "name": "kruke-087", "parent_id": "{{cellar}}" },
  { "name": "kruke-088", "parent_id": "{{cellar}}" },
  { "name": "kruke-089", "parent_id": "{{cellar}}" },
  { "name": "kruke-090", "parent_id": "{{cellar}}" },
  { "name": "kruke-091", "parent_id": "{{cellar}}" },
  { "name": "kruke-092", "parent_id": "{{cellar}}" },
  { "name": "kruke-093", "parent_id": "{{cellar}}" },
  { "name": "kruke-094", "parent_id": "{{cellar}}" },
  { "name": "kruke-095", "parent_id": "{{cellar}}" },
  { "name": "kruke-096", "parent_id": "{{cellar}}" },
  { "name": "kruke-097", "parent_id": "{{cellar}}" },
  { "name": "kruke-098", "parent_id": "{{cellar}}" },
  { "name": "kruke-099", "parent_id": "{{cellar}}" },
  { "name": "kruke-100", "parent_id": "{{cellar}}" },
  { "name": "kruke-101", "parent_id": "{{cellar}}" },
  { "name": "kruke-102", "parent_id": "{{cellar}}" },
  { "name": "kruke-103", "parent_id": "{{cellar}}" },
  { "name": "kruke-104", "parent_id": "{{cellar}}" },
  { "name": "kruke-105", "parent_id": "{{cellar}}" },
  { "name": "kruke-106", "parent_id": "{{cellar}}" },
  { "name": "kruke-107", "parent_id": "{{cellar}}" },
  { "name": "kruke-108", "parent_id": "{{cellar}}" },
  { "name": "kruke-109", "parent_id": "{{cellar}}" },
  { "name": "kruke-110", "parent_id": "{{cellar}}" },
  { "name": "kruke-111", "parent_id": "{{cellar}}" },
  { "name": "kruke-112", "parent_id": "{{cellar}}" },
  { "name": "kruke-113", "parent_id": "{{cellar}}" },
  { "name": "kruke-114", "parent_id": "{{cellar}}" },
  { "name": "kruke-115", "parent_id": "{{cellar}}" },
  { "name": "kruke-116", "parent_id": "{{cellar}}" },
  { "name": "kruke-117", "parent_id": "{{cellar}}" },
  { "name": "kruke-118", "parent_id": "{{cellar}}" },
  { "name": "kruke-119", "parent_id": "{{cellar}}" },
  { "name": "kruke-120", "parent_id": "{{cellar}}" },
  { "name": "kruke-121", "parent_id": "{{cellar}}" },
  { "name": "kruke-122", "parent_id": "{{cellar}}" },
  { "name": "kruke-123", "parent_id": "{{cellar}}" },
  { "name": "kruke-124", "parent_id": "{{cellar}}" },
  { "name": "kruke-125", "parent_id": "{{cellar}}" },
  { "name": "kruke-126", "parent_id": "{{cellar}}" },
  { "name": "kruke-127", "parent_id": "{{cellar}}" },
  { "name": "kruke-128", "parent_id": "{{cellar}}" },
  { "name": "kruke-129", "parent_id": "{{cellar}}" },
  { "name": "kruke-130", "parent_id": "{{cellar}}" },
  { "name": "kruke-131", "parent_id": "{{cellar}}" },
  { "name": "kruke-132", "parent_id": "{{cellar}}" },
  { "name": "kruke-133", "parent_id": "{{cellar}}" },
  { "name": "kruke-134", "parent_id": "{{cellar}}" },
  { "name": "kruke-135", "parent_id": "{{cellar}}" },
  { "name": "kruke-136", "parent_id": "{{cellar}}" },
  { "name": "kruke-137", "parent_id": "{{cellar}}" },
  { "name": "kruke-138", "parent_id": "{{cellar}}" },
  { "name": "kruke-139", "parent_id": "{{cellar}}" },
  { "name": "kruke-140", "parent_id": "{{cellar}}" },
  { "name": "kruke-141", "parent_id": "{{cellar}}" },
  { "name": "kruke-142", "parent_id": "{{cellar}}" },
  { "name": "kruke-143", "parent_id": "{{cellar}}" },
  { "name": "kruke-144", "parent_id": "{{cellar}}" },
  { "name": "kruke-145", "parent_id": "{{cellar}}" },
  { "name": "kruke-146", "parent_id": "{{cellar}}" },
  { "name": "kruke-147", "parent_id": "{{cellar}}" },
  { "name": "kruke-148", "parent_id": "{{cellar}}" },
  { "name": "kruke-149", "parent_id": "{{cellar}}" },
  { "name": "kruke-150", "parent_id": "{{cellar}}" },
  { "name": "kruke-151", "parent_id": "{{cellar}}" },
  { "name": "kruke-152", "parent_id": "{{cellar}}" },
  { "name": "kruke-153", "parent_id": "{{cellar}}" },
  { "name": "kruke-154", "parent_id": "{{cellar}}" },
  { "name": "kruke-155", "parent_id": "{{cellar}}" },
  { "name": "kruke-156", "parent_id": "{{cellar}}" },
  { "name": "kruke-157", "parent_id": "{{cellar}}" },
  { "name": "kruke-158", "parent_id": "{{cellar}}" },
  { "name": "kruke-159", "parent_id": "{{cellar}}" },
  { "name": "kruke-160", "parent_id": "{{cellar}}" },
  { "name": "kruke-161", "parent_id": "{{cellar}}" },
  { "name": "kruke-162", "parent_id": "{{cellar}}" },
  { "name": "kruke-163", "parent_id": "{{cellar}}" },
  { "name": "kruke-164", "parent_id": "{{cellar}}" },
  { "name": "kruke-165", "parent_id": "{{cellar}}" },
  { "name": "kruke-166", "parent_id": "{{cellar}}" },
  { "name": "kruke-167", "parent_id": "{{cellar}}" },
  { "name": "kruke-168", "parent_id": "{{cellar}}" },
  { "name": "kruke-169", "parent_id": "{{cellar}}" },
  { "name": "kruke-170", "parent_id": "{{cellar}}" },
  { "name": "kruke-171", "parent_id": "{{cellar}}" },
  { "name": "kruke-172", "parent_id": "{{cellar}}" },
  { "name": "kruke-173", "parent_id": "{{cellar}}" },
  { "name": "kruke-174", "parent_id": "{{cellar}}" },
  { "name": "kruke-175", "parent_id": "{{cellar}}" },
  { "name": "kruke-176", "parent_id": "{{cellar}}" },
  { "name": "kruke-177", "parent_id": "{{cellar}}" },
  { "name": "kruke-178", "parent_id": "{{cellar}}" },
  { "name": "kruke-179", "parent_id": "{{cellar}}" },
  { "name": "kruke-180", "parent_id": "{{cellar}}" },
  { "name": "kruke-181", "parent_id": "{{cellar}}" },
  { "name": "kruke-182", "parent_id": "{{cellar}}" },
  { "name": "kruke-183", "parent_id": "{{cellar}}" },
  { "name": "kruke-184", "parent_id": "{{cellar}}" },
  { "name": "kruke-185", "parent_id": "{{cellar}}" },
  { "name": "kruke-186", "parent_id": "{{cellar}}" },
  { "name": "kruke-187", "parent_id": "{{cellar}}" },
  { "name": "kruke-188", "parent_id": "{{cellar}}" },
  { "name": "kruke-189", "parent_id": "{{cellar}}" },
  { "name": "kruke-190", "parent_id": "{{cellar}}" },
  { "name": "kruke-191", "parent_id": "{{cellar}}" },
  { "name": "kruke-192", "parent_id": "{{cellar}}" },
  { "name": "kruke-193", "parent_id": "{{cellar}}" },
  { "name": "kruke-194", "parent_id": "{{cellar}}" },
  { "name": "kruke-195", "parent_id": "{{cellar}}" },
  { "name": "kruke-196", "parent_id": "{{cellar}}" },
  { "name": "kruke-197", "parent_id": "{{cellar}}" },
  { "name": "kruke-198", "parent_id": "{{cellar}}" },
  { "name": "kruke-199", "parent_id": "{{cellar}}" },
  { "name": "kruke-200", "parent_id": "{{cellar}}" }
] }
HTTP *
[Asserts]
status < 300

PUT {{base_url}}/webdav/ai-cellar/kruke-liste.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Which jar stands where.`
HTTP 201

# Ada's own search: folders first.
GET {{base_url}}/api/search?query=kruke
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.items[0].resource_type" == "folder"
jsonpath "$.items[*].resource_type" not contains "file"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 63, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "kruke" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].title" == "kruke-liste.txt"
jsonpath "$.result.structuredContent.more" not exists

# What Ada sees of it: her key, and that it was used.
GET {{base_url}}/api/ai-connector/connections
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].id" == "{{key_connection}}"
jsonpath "$[0].last_used_at" != null
body not contains "{{key}}"

GET {{base_url}}/api/ai-connector/connections
Authorization: Bearer {{ben_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

# Nobody else can end it.
DELETE {{base_url}}/api/ai-connector/connections/{{key_connection}}
Authorization: Bearer {{ben_token}}
HTTP 404


# ─────────────────────────────────────────────────────────────
# 5 — Data protection. A made-up card number.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "confidential", "name": "Confidential", "blocks_external": true } ],
  "rules": [ { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" } ]
}
HTTP 200

PUT {{base_url}}/webdav/ai-kitchen/zitrone-karte.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Paid the marmalade jars with card 4111 1111 1111 1111.`
HTTP 201

GET {{base_url}}/api/search?query=zitrone
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
card_file: jsonpath "$.items[0].resource.id"

GET {{base_url}}/api/files/{{card_file}}/label
Authorization: Bearer {{ada_token}}
[Options]
retry: 60
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == false

# Ada herself is not held up; her AI app is, by every way there is to it.
GET {{base_url}}/api/files/{{card_file}}
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
body contains "4111"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 22, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{card_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" contains "data protection rules keep this file inside"
body not contains "4111"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 23, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "zitrone" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 0

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 24, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}" } } }
HTTP 200
[Asserts]
body not contains "zitrone"

# A listing comes a hundred rows at a time, and the mark for the next
# page was the name and id of the last row read, in base64. Here that
# row is a protected file: left out of the page, and named in the mark.
# Now the mark is sealed, opens for this person and this folder only,
# and one an app makes up is refused.
POST {{base_url}}/api/folders
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "name": "ai-shelf", "parent_id": "{{ada_home}}" }
HTTP 201
[Captures]
shelf: jsonpath "$.id"

POST {{base_url}}/api/batch/folders/create
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "folders": [
  { "name": "jar-001", "parent_id": "{{shelf}}" },
  { "name": "jar-002", "parent_id": "{{shelf}}" },
  { "name": "jar-003", "parent_id": "{{shelf}}" },
  { "name": "jar-004", "parent_id": "{{shelf}}" },
  { "name": "jar-005", "parent_id": "{{shelf}}" },
  { "name": "jar-006", "parent_id": "{{shelf}}" },
  { "name": "jar-007", "parent_id": "{{shelf}}" },
  { "name": "jar-008", "parent_id": "{{shelf}}" },
  { "name": "jar-009", "parent_id": "{{shelf}}" },
  { "name": "jar-010", "parent_id": "{{shelf}}" },
  { "name": "jar-011", "parent_id": "{{shelf}}" },
  { "name": "jar-012", "parent_id": "{{shelf}}" },
  { "name": "jar-013", "parent_id": "{{shelf}}" },
  { "name": "jar-014", "parent_id": "{{shelf}}" },
  { "name": "jar-015", "parent_id": "{{shelf}}" },
  { "name": "jar-016", "parent_id": "{{shelf}}" },
  { "name": "jar-017", "parent_id": "{{shelf}}" },
  { "name": "jar-018", "parent_id": "{{shelf}}" },
  { "name": "jar-019", "parent_id": "{{shelf}}" },
  { "name": "jar-020", "parent_id": "{{shelf}}" },
  { "name": "jar-021", "parent_id": "{{shelf}}" },
  { "name": "jar-022", "parent_id": "{{shelf}}" },
  { "name": "jar-023", "parent_id": "{{shelf}}" },
  { "name": "jar-024", "parent_id": "{{shelf}}" },
  { "name": "jar-025", "parent_id": "{{shelf}}" },
  { "name": "jar-026", "parent_id": "{{shelf}}" },
  { "name": "jar-027", "parent_id": "{{shelf}}" },
  { "name": "jar-028", "parent_id": "{{shelf}}" },
  { "name": "jar-029", "parent_id": "{{shelf}}" },
  { "name": "jar-030", "parent_id": "{{shelf}}" },
  { "name": "jar-031", "parent_id": "{{shelf}}" },
  { "name": "jar-032", "parent_id": "{{shelf}}" },
  { "name": "jar-033", "parent_id": "{{shelf}}" },
  { "name": "jar-034", "parent_id": "{{shelf}}" },
  { "name": "jar-035", "parent_id": "{{shelf}}" },
  { "name": "jar-036", "parent_id": "{{shelf}}" },
  { "name": "jar-037", "parent_id": "{{shelf}}" },
  { "name": "jar-038", "parent_id": "{{shelf}}" },
  { "name": "jar-039", "parent_id": "{{shelf}}" },
  { "name": "jar-040", "parent_id": "{{shelf}}" },
  { "name": "jar-041", "parent_id": "{{shelf}}" },
  { "name": "jar-042", "parent_id": "{{shelf}}" },
  { "name": "jar-043", "parent_id": "{{shelf}}" },
  { "name": "jar-044", "parent_id": "{{shelf}}" },
  { "name": "jar-045", "parent_id": "{{shelf}}" },
  { "name": "jar-046", "parent_id": "{{shelf}}" },
  { "name": "jar-047", "parent_id": "{{shelf}}" },
  { "name": "jar-048", "parent_id": "{{shelf}}" },
  { "name": "jar-049", "parent_id": "{{shelf}}" },
  { "name": "jar-050", "parent_id": "{{shelf}}" },
  { "name": "jar-051", "parent_id": "{{shelf}}" },
  { "name": "jar-052", "parent_id": "{{shelf}}" },
  { "name": "jar-053", "parent_id": "{{shelf}}" },
  { "name": "jar-054", "parent_id": "{{shelf}}" },
  { "name": "jar-055", "parent_id": "{{shelf}}" },
  { "name": "jar-056", "parent_id": "{{shelf}}" },
  { "name": "jar-057", "parent_id": "{{shelf}}" },
  { "name": "jar-058", "parent_id": "{{shelf}}" },
  { "name": "jar-059", "parent_id": "{{shelf}}" },
  { "name": "jar-060", "parent_id": "{{shelf}}" },
  { "name": "jar-061", "parent_id": "{{shelf}}" },
  { "name": "jar-062", "parent_id": "{{shelf}}" },
  { "name": "jar-063", "parent_id": "{{shelf}}" },
  { "name": "jar-064", "parent_id": "{{shelf}}" },
  { "name": "jar-065", "parent_id": "{{shelf}}" },
  { "name": "jar-066", "parent_id": "{{shelf}}" },
  { "name": "jar-067", "parent_id": "{{shelf}}" },
  { "name": "jar-068", "parent_id": "{{shelf}}" },
  { "name": "jar-069", "parent_id": "{{shelf}}" },
  { "name": "jar-070", "parent_id": "{{shelf}}" },
  { "name": "jar-071", "parent_id": "{{shelf}}" },
  { "name": "jar-072", "parent_id": "{{shelf}}" },
  { "name": "jar-073", "parent_id": "{{shelf}}" },
  { "name": "jar-074", "parent_id": "{{shelf}}" },
  { "name": "jar-075", "parent_id": "{{shelf}}" },
  { "name": "jar-076", "parent_id": "{{shelf}}" },
  { "name": "jar-077", "parent_id": "{{shelf}}" },
  { "name": "jar-078", "parent_id": "{{shelf}}" },
  { "name": "jar-079", "parent_id": "{{shelf}}" },
  { "name": "jar-080", "parent_id": "{{shelf}}" },
  { "name": "jar-081", "parent_id": "{{shelf}}" },
  { "name": "jar-082", "parent_id": "{{shelf}}" },
  { "name": "jar-083", "parent_id": "{{shelf}}" },
  { "name": "jar-084", "parent_id": "{{shelf}}" },
  { "name": "jar-085", "parent_id": "{{shelf}}" },
  { "name": "jar-086", "parent_id": "{{shelf}}" },
  { "name": "jar-087", "parent_id": "{{shelf}}" },
  { "name": "jar-088", "parent_id": "{{shelf}}" },
  { "name": "jar-089", "parent_id": "{{shelf}}" },
  { "name": "jar-090", "parent_id": "{{shelf}}" },
  { "name": "jar-091", "parent_id": "{{shelf}}" },
  { "name": "jar-092", "parent_id": "{{shelf}}" },
  { "name": "jar-093", "parent_id": "{{shelf}}" },
  { "name": "jar-094", "parent_id": "{{shelf}}" },
  { "name": "jar-095", "parent_id": "{{shelf}}" },
  { "name": "jar-096", "parent_id": "{{shelf}}" },
  { "name": "jar-097", "parent_id": "{{shelf}}" },
  { "name": "jar-098", "parent_id": "{{shelf}}" },
  { "name": "jar-099", "parent_id": "{{shelf}}" }
] }
HTTP *
[Asserts]
status < 300

PUT {{base_url}}/webdav/ai-shelf/a-quittung.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Shelf paid with card 4111 1111 1111 1111.`
HTTP 201

PUT {{base_url}}/webdav/ai-shelf/b-last.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`The last jar on the shelf.`
HTTP 201

GET {{base_url}}/api/search?query=a-quittung
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
receipt: jsonpath "$.items[0].resource.id"

GET {{base_url}}/api/files/{{receipt}}/label
Authorization: Bearer {{ada_token}}
[Options]
retry: 60
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == false

# b-last.txt may only be listed once it was checked.
GET {{base_url}}/api/search?query=b-last
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
last_jar: jsonpath "$.items[0].resource.id"

GET {{base_url}}/api/files/{{last_jar}}/label
Authorization: Bearer {{ada_token}}
[Options]
retry: 60
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == true

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 54, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{shelf}}" } } }
HTTP 200
[Captures]
next_page: jsonpath "$.result.structuredContent.next_cursor"
[Asserts]
jsonpath "$.result.structuredContent.items" count == 99
jsonpath "$.result.structuredContent.items[98].title" == "jar-099"
# The old mark was base64 of a JSON object, which begins like this.
jsonpath "$.result.structuredContent.next_cursor" not matches "^eyJ"
body not contains "quittung"
body not contains "{{receipt}}"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 55, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{shelf}}", "cursor": "{{next_page}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items" count == 1
jsonpath "$.result.structuredContent.items[0].title" == "b-last.txt"
jsonpath "$.result.structuredContent.next_cursor" not exists

# The same mark in another folder, and one in the old form.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 56, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}", "cursor": "{{next_page}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" startsWith "This cursor does not belong to this folder"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 57, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{shelf}}", "cursor": "eyJvcmRlcl9ieSI6Im5hbWUiLCJyZXNvdXJjZV9pZCI6IjAwMDAwMDAwLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMSIsInNvcnRfc3RyIjoiYSIsInNvcnRfaW50IjowLCJyZXZlcnNlIjpmYWxzZX0" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" startsWith "This cursor does not belong to this folder"

# A drive whose owner forbids sharing with people outside is closed to an
# AI app as well, as long as AI apps count as outside: asked for by id it
# says why, and in lists and in search it is not there. Ada herself goes
# on as before.
GET {{base_url}}/api/drives
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
ada_drive: jsonpath "$[0].id"

PATCH {{base_url}}/api/drives/{{ada_drive}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_external_sharing": true }
HTTP 200
[Asserts]
jsonpath "$.forbid_external_sharing" == true

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 58, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ada_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" contains "sharing rules of this drive keep its files inside"
body not contains "oranges"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 59, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == true
jsonpath "$.result.content[0].text" contains "sharing rules of this drive"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 60, "method": "tools/call", "params": { "name": "list_folder", "arguments": {} } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items" count == 0

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 61, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "marmalade" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 0

GET {{base_url}}/api/files/{{ada_file}}
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
body contains "oranges"

PATCH {{base_url}}/api/drives/{{ada_drive}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_external_sharing": false }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 64, "method": "tools/call", "params": { "name": "list_folder", "arguments": {} } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.items[0].id" == "{{ada_home}}"

# The number taken out, the file may go. Search still has the words of
# before, in its index or its cache, and quoted them to the app.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 26, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "jars" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 0

PUT {{base_url}}/webdav/ai-kitchen/zitrone-karte.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Paid the marmalade jars in cash.`
HTTP 204

GET {{base_url}}/api/files/{{card_file}}/label
Authorization: Bearer {{ada_token}}
[Options]
retry: 60
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.may_leave" == true

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 27, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "jars" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results" count == 1
jsonpath "$.result.structuredContent.results[0].id" == "{{card_file}}"
jsonpath "$.result.structuredContent.results[0].snippet" not exists
body not contains "4111"

PUT {{base_url}}/webdav/ai-kitchen/zitrone-karte.txt
Authorization: Bearer {{ada_token}}
Content-Type: text/plain
`Paid the marmalade jars with card 4111 1111 1111 1111.`
HTTP 204

GET {{base_url}}/api/files/{{card_file}}/label
Authorization: Bearer {{ada_token}}
[Options]
retry: 60
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == false

# An organization that runs its own AI may say that this is not leaving.
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "allow", "network": "follow" }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 25, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{card_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" contains "4111"

# With that said, search quotes from inside files too. Asked here because
# the index is known to have the file: search remembers an empty answer for
# five minutes, so asking until it is there does not work.
POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "search", "arguments": { "query": "oranges" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.results[0].id" == "{{ada_file}}"
jsonpath "$.result.structuredContent.results[0].snippet" contains "oranges"
# Marked as a piece: a small model took it for the whole file.
jsonpath "$.result.structuredContent.results[0].snippet" startsWith "… "
jsonpath "$.result.structuredContent.results[0].snippet" endsWith " …"

# Where AI apps count as inside, nothing leaves, and a drive's rule about
# people outside has nothing to say.
PATCH {{base_url}}/api/drives/{{ada_drive}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_sharing": true }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 62, "method": "tools/call", "params": { "name": "list_folder", "arguments": { "folder_id": "{{kitchen}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.isError" == false

PATCH {{base_url}}/api/drives/{{ada_drive}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_sharing": false }
HTTP 200

PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 200


# ─────────────────────────────────────────────────────────────
# 6 — Signing in from an app.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/.well-known/oauth-protected-resource/mcp
HTTP 200
[Captures]
resource: jsonpath "$.resource"
[Asserts]
header "Access-Control-Allow-Origin" == "*"
jsonpath "$.resource" endsWith "/mcp"
jsonpath "$.authorization_servers" count == 1

GET {{base_url}}/.well-known/oauth-authorization-server
HTTP 200
[Asserts]
jsonpath "$.authorization_endpoint" endsWith "/oauth/authorize"
jsonpath "$.token_endpoint" endsWith "/oauth/token"
jsonpath "$.registration_endpoint" endsWith "/oauth/register"
jsonpath "$.code_challenge_methods_supported[0]" == "S256"
jsonpath "$.client_id_metadata_document_supported" == true

POST {{base_url}}/oauth/register
Content-Type: application/json
{ "client_name": "Jan", "redirect_uris": ["http://127.0.0.1:4711/cb"], "token_endpoint_auth_method": "none" }
HTTP 201
[Captures]
client: jsonpath "$.client_id"
[Asserts]
jsonpath "$.client_name" == "Jan"
jsonpath "$.client_secret" not exists

# An answer nowhere but to where the app registered: a page tells the
# person, and nothing is sent to that address.
GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: https://evil.example/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
HTTP 303
[Asserts]
header "Location" endsWith "/connect-app?problem=address_not_listed"

# Anybody can register an app, so a registered address proves nothing. A
# mistake is answered at the app's address only on the person's own
# computer; a link to this server must not send a browser on to a site a
# stranger chose (an open redirect).
POST {{base_url}}/oauth/register
Content-Type: application/json
{ "client_name": "Somewhere", "redirect_uris": ["https://app.example/cb"] }
HTTP 201
[Captures]
web_client: jsonpath "$.client_id"

GET {{base_url}}/oauth/authorize
[Query]
client_id: {{web_client}}
redirect_uri: https://app.example/cb
state: s0
HTTP 303
[Asserts]
header "Location" endsWith "/connect-app?problem=bad_request"

# Without PKCE the code could be used by whoever sees it. A native app's
# port may differ from the registered one (RFC 8252).
GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:5822/cb
state: s1
HTTP 303
[Asserts]
header "Location" startsWith "http://127.0.0.1:5822/cb?error=invalid_request"
header "Location" contains "state=s1"

GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
resource: {{resource}}
state: s2
HTTP 303
[Captures]
flow: header "Location" regex "/login\\?flow=([0-9a-f]+)$"
[Asserts]
header "Set-Cookie" contains "HttpOnly"
header "Set-Cookie" contains "Path=/api/ai-connector/requests"
header "Cache-Control" == "no-store"

# The sign-in page can say what the sign-in is for.
GET {{base_url}}/api/auth/pending-flow/{{flow}}
HTTP 200
[Asserts]
jsonpath "$.kind" == "ai_connector"
jsonpath "$.expires_in_secs" > 500

GET {{base_url}}/api/ai-connector/requests/{{flow}}
HTTP 401

GET {{base_url}}/api/ai-connector/requests/{{flow}}
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.app_name" == "Jan"
jsonpath "$.app_host" == "localhost"
jsonpath "$.publisher_host" == null

POST {{base_url}}/api/ai-connector/requests/{{flow}}/approve
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
code: jsonpath "$.redirect_to" regex "[?&]code=([^&]+)"
[Asserts]
jsonpath "$.redirect_to" startsWith "http://127.0.0.1:4711/cb?"
jsonpath "$.redirect_to" contains "state=s2"
jsonpath "$.redirect_to" contains "iss="

# Said once.
POST {{base_url}}/api/ai-connector/requests/{{flow}}/approve
Authorization: Bearer {{ada_token}}
HTTP 404
[Asserts]
jsonpath "$.error_type" == "AiRequestGone"

# Somebody who saw the code, without the app's own secret: no tokens. The
# code is not used up by it, so the app still gets its own.
POST {{base_url}}/oauth/token
[Form]
grant_type: authorization_code
code: {{code}}
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_verifier: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
HTTP 400
[Asserts]
jsonpath "$.error" == "invalid_grant"

POST {{base_url}}/oauth/token
[Form]
grant_type: authorization_code
code: {{code}}
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_verifier: dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
resource: {{resource}}
HTTP 200
[Captures]
access: jsonpath "$.access_token"
refresh: jsonpath "$.refresh_token"
[Asserts]
header "Cache-Control" == "no-store"
jsonpath "$.token_type" == "Bearer"
jsonpath "$.expires_in" == 3600

POST {{base_url}}/mcp
Authorization: Bearer {{access}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 30, "method": "tools/call", "params": { "name": "fetch", "arguments": { "id": "{{ada_file}}" } } }
HTTP 200
[Asserts]
jsonpath "$.result.structuredContent.text" contains "oranges"

# The longer-lived one only renews; it does not open the door.
POST {{base_url}}/mcp
Authorization: Bearer {{refresh}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 31, "method": "tools/list" }
HTTP 401

GET {{base_url}}/api/ai-connector/connections
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2
jsonpath "$[0].kind" == "app"
jsonpath "$[0].name" == "Jan"
jsonpath "$[0].app_host" == "localhost"

POST {{base_url}}/oauth/token
[Form]
grant_type: refresh_token
refresh_token: {{refresh}}
client_id: {{client}}
HTTP 200
[Captures]
access2: jsonpath "$.access_token"
refresh2: jsonpath "$.refresh_token"
[Asserts]
jsonpath "$.refresh_token" != "{{refresh}}"

POST {{base_url}}/mcp
Authorization: Bearer {{access2}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 32, "method": "tools/list" }
HTTP 200

# The code again: it leaked, so what came of it ends.
POST {{base_url}}/oauth/token
[Form]
grant_type: authorization_code
code: {{code}}
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_verifier: dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
HTTP 400
[Asserts]
jsonpath "$.error" == "invalid_grant"

POST {{base_url}}/mcp
Authorization: Bearer {{access2}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 33, "method": "tools/list" }
HTTP 401

POST {{base_url}}/oauth/token
[Form]
grant_type: refresh_token
refresh_token: {{refresh2}}
client_id: {{client}}
HTTP 400

# A request somebody else started, sent to Ada as a link: her browser did
# not bring it, so her yes is not taken.
GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
HTTP 303
[Captures]
sent: header "Location" regex "flow=([0-9a-f]+)$"

# @cookie_storage_clear
POST {{base_url}}/api/ai-connector/requests/{{sent}}/approve
Authorization: Bearer {{ada_token}}
HTTP 409
[Asserts]
jsonpath "$.error_type" == "AiRequestOtherBrowser"

# No: the app is told, and nothing is connected.
GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
HTTP 303
[Captures]
refused: header "Location" regex "flow=([0-9a-f]+)$"

POST {{base_url}}/api/ai-connector/requests/{{refused}}/deny
Authorization: Bearer {{ada_token}}
HTTP 200
[Asserts]
jsonpath "$.redirect_to" contains "error=access_denied"

# Connected once more, for the app to give up by itself.
GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
HTTP 303
[Captures]
flow3: header "Location" regex "flow=([0-9a-f]+)$"

POST {{base_url}}/api/ai-connector/requests/{{flow3}}/approve
Authorization: Bearer {{ada_token}}
HTTP 200
[Captures]
code3: jsonpath "$.redirect_to" regex "[?&]code=([^&]+)"

POST {{base_url}}/oauth/token
[Form]
grant_type: authorization_code
code: {{code3}}
client_id: {{client}}
code_verifier: dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
HTTP 200
[Captures]
access3: jsonpath "$.access_token"
refresh3: jsonpath "$.refresh_token"


# ─────────────────────────────────────────────────────────────
# 7 — The organization's choice reaches what is connected already.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": false, "protected_files": "block", "network": "follow", "allowed_apps": ["Claude.ai"] }
HTTP 200
[Asserts]
jsonpath "$.allowed_apps[0]" == "claude.ai"

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 40, "method": "tools/list" }
HTTP 403
[Asserts]
jsonpath "$.error_description" contains "does not allow connection keys"

POST {{base_url}}/mcp
Authorization: Bearer {{access3}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 41, "method": "tools/list" }
HTTP 403
[Asserts]
jsonpath "$.error_description" contains "does not allow this app"

GET {{base_url}}/oauth/authorize
[Query]
response_type: code
client_id: {{client}}
redirect_uri: http://127.0.0.1:4711/cb
code_challenge: E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
code_challenge_method: S256
HTTP 303
[Captures]
flow4: header "Location" regex "flow=([0-9a-f]+)$"

POST {{base_url}}/api/ai-connector/requests/{{flow4}}/approve
Authorization: Bearer {{ada_token}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "AiAppNotAllowed"

# Taken back: both work again, nothing was removed.
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 42, "method": "tools/list" }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{access3}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 43, "method": "tools/list" }
HTTP 200

# The app gives up its access (RFC 7009); a token that never was gets the
# same answer.
POST {{base_url}}/oauth/revoke
[Form]
token: {{refresh3}}
HTTP 200

POST {{base_url}}/oauth/revoke
[Form]
token: {{refresh3}}
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{access3}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 44, "method": "tools/list" }
HTTP 401


# ─────────────────────────────────────────────────────────────
# 8 — A password change ends every connection; a limit holds.
# ─────────────────────────────────────────────────────────────

# Pin: app passwords end with the password they were made under. A key
# that outlived it would keep whoever made it, with a stolen password, in
# the person's files.
PUT {{base_url}}/api/auth/change-password
Authorization: Bearer {{ada_token}}
Content-Type: application/json
{ "current_password": "AiAdaPassword1!", "new_password": "AiAdaPassword2!" }
HTTP *
[Asserts]
status < 300

POST {{base_url}}/mcp
Authorization: Bearer {{key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 45, "method": "tools/list" }
HTTP 401

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ai-ada", "password": "AiAdaPassword2!" }
HTTP 200
[Captures]
ada_token2: jsonpath "$.access_token"

GET {{base_url}}/api/ai-connector/connections
Authorization: Bearer {{ada_token2}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

POST {{base_url}}/api/ai-connector/keys
Authorization: Bearer {{ada_token2}}
Content-Type: application/json
{ "name": "Busy" }
HTTP 201
[Captures]
busy_key: jsonpath "$.key"
busy_id: jsonpath "$.connection.id"
[Asserts]
jsonpath "$.connection.expires_at" == null

POST {{base_url}}/mcp
Authorization: Bearer {{busy_key}}
Content-Type: application/json
[Options]
repeat: 120
{ "jsonrpc": "2.0", "id": 46, "method": "ping" }
HTTP 200

POST {{base_url}}/mcp
Authorization: Bearer {{busy_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 47, "method": "ping" }
HTTP 429
[Asserts]
header "Retry-After" exists

# By hand, too.
DELETE {{base_url}}/api/ai-connector/connections/{{busy_id}}
Authorization: Bearer {{ada_token2}}
HTTP 204

POST {{base_url}}/mcp
Authorization: Bearer {{busy_key}}
Content-Type: application/json
{ "jsonrpc": "2.0", "id": 48, "method": "ping" }
HTTP 401


# Cleanup.
PUT {{base_url}}/api/admin/tenant/ai-connector
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "personal_keys": true, "protected_files": "block", "network": "follow" }
HTTP 200

DELETE {{base_url}}/api/admin/users/{{ada_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{ben_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
