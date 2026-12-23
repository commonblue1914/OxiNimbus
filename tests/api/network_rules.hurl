# =============================================================
# OxiNimbus — network rules: the administrators' API (M3 phase E)
# =============================================================
# An organization's administrators list the address ranges its people may
# connect from and the doors those ranges guard. This file runs in the
# main pass, whose server trusts EVERY address as a proxy
# (`OXICLOUD_TRUST_PROXY_CIDR=0.0.0.0/0` in tests/common/server.env, so
# other tests can set a client address with X-Forwarded-For). On such a
# server any client can name its own address, so rules must refuse to be
# switched on — that refusal is pinned here. Enforcement itself is in
# network_rules_enforced.hurl, on a server that trusts only loopback.
#
# Pins, in order:
#   1. Off by default; the response says this server cannot tell clients
#      apart; administrators only.
#   2. Switching on is refused here (409), with the reason.
#   3. Rules can be stored switched off; every change bumps the version.
#   4. Bad rules are refused: bits past the prefix, a door twice (400);
#      an unknown door or field (422).
#   5. Back to empty and off, as the default tenant started.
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
{ "username": "net-noah", "password": "NetNoahPassword1!", "email": "net-noah@example.com", "role": "user" }
HTTP 201
[Captures]
noah_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "net-noah", "password": "NetNoahPassword1!" }
HTTP 200
[Captures]
noah_token: jsonpath "$.access_token"


# ─────────────────────────────────────────────────────────────
# 1 — Off by default, administrators only.
# ─────────────────────────────────────────────────────────────

GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.enforced" == true
# 0.0.0.0/0 is trusted: this server cannot tell clients apart.
jsonpath "$.client_addresses_verifiable" == false
# The address it sees is the one the request names.
jsonpath "$.your_address" == "198.51.100.7"
jsonpath "$.allowed" count == 0
jsonpath "$.restrict" count == 0
[Captures]
start_version: jsonpath "$.version"

GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{noah_token}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{noah_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [] }
HTTP 403


# ─────────────────────────────────────────────────────────────
# 2 — Switching on is refused on a server that trusts every proxy.
# ─────────────────────────────────────────────────────────────

# Guarding only sync, from an address inside the range: the one thing
# wrong is the server's proxy setting.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24", "label": "Office" }], "restrict": ["sync"] }
HTTP 409
[Asserts]
jsonpath "$.error_type" == "Conflict"
jsonpath "$.message" contains "OXICLOUD_TRUST_PROXY_CIDR"

# On with no range, or no door, is refused before anything else.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "allowed": [], "restrict": ["sync"] }
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24" }], "restrict": [] }
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"


# ─────────────────────────────────────────────────────────────
# 3 — Stored switched off; the version goes up.
# ─────────────────────────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [{ "cidr": "203.0.113.0/24", "label": "Office" }, { "cidr": "2001:db8::/32" }], "restrict": ["sign_in", "sync"] }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.version" > {{start_version}}
jsonpath "$.allowed" count == 2
jsonpath "$.allowed[0].cidr" == "203.0.113.0/24"
jsonpath "$.allowed[0].label" == "Office"
jsonpath "$.restrict[0]" == "sign_in"
jsonpath "$.restrict[1]" == "sync"
jsonpath "$.updated_at" exists

# Stored off, so nothing is refused: a sync request from outside works.
PROPFIND {{base_url}}/webdav/
Authorization: Bearer {{noah_token}}
X-Forwarded-For: 192.0.2.44
Depth: 0
HTTP 207


# ─────────────────────────────────────────────────────────────
# 4 — Bad rules.
# ─────────────────────────────────────────────────────────────

# Bits past the prefix: 10.0.0.0/8 and 10.0.0.5/32 allow very different
# addresses, so it is refused, not guessed.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [{ "cidr": "10.0.0.5/8" }], "restrict": ["sync"] }
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"
jsonpath "$.message" contains "10.0.0.0/8"

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [{ "cidr": "office" }], "restrict": ["sync"] }
HTTP 400

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": ["sync", "sync"] }
HTTP 400

# A door that does not exist, and a field that does not: the body is closed.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": ["vpn"] }
HTTP 422

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [], "default": "deny" }
HTTP 422

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [{ "cidr": "10.0.0.0/8", "note": "x" }], "restrict": [] }
HTTP 422


# ─────────────────────────────────────────────────────────────
# 5 — Back to empty and off.
# ─────────────────────────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [] }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.allowed" count == 0

DELETE {{base_url}}/api/admin/users/{{noah_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
