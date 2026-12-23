# =============================================================
# OxiNimbus multi-tenant — network rules per organization (M3 phase E)
# =============================================================
# Off until an organization's administrator turns it on. The server for
# this step trusts loopback as a proxy (run.sh), so X-Forwarded-For
# carries the client's address. A guards its sync door to
# 203.0.113.0/24; B sets nothing. A's sync clients are refused from
# outside that range and admitted inside it; A's web app works from
# anywhere (not guarded); B's sync works from anywhere. B can neither
# read nor change A's rules. A switches off at the end.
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


# ── 1. Off by default, in every organization ──────────────────

GET {{base_url}}/api/admin/tenant/network
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.client_addresses_verifiable" == true
jsonpath "$.your_address" == "198.51.100.7"

GET {{base_url}}/api/admin/tenant/network
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false


# ── 2. A guards sync ──────────────────────────────────────────

# From outside the range: allowed, A's administrator does not use sync.
PUT {{base_url}}/api/admin/tenant/network
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24", "label": "A office" }], "restrict": ["sync"] }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

# B still has nothing.
GET {{base_url}}/api/admin/tenant/network
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.allowed" count == 0


# ── 3. Only A's sync door is guarded ──────────────────────────

PROPFIND {{base_url}}/webdav/
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
Depth: 0
HTTP 403

PROPFIND {{base_url}}/webdav/
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 203.0.113.5
Depth: 0
HTTP 207

# Nextcloud's status check is a sync door too.
GET {{base_url}}/status.php
Host: {{a_host}}
X-Forwarded-For: 198.51.100.7
HTTP 403

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200

# B: same server, same address, other organization.
PROPFIND {{base_url}}/webdav/
Host: {{b_host}}
Authorization: Bearer {{b_token}}
X-Forwarded-For: 198.51.100.7
Depth: 0
HTTP 207

GET {{base_url}}/status.php
Host: {{b_host}}
X-Forwarded-For: 198.51.100.7
HTTP 200


# ── 4. B's administrator cannot reach A's rules ───────────────

# A's token on B's hostname is unknown there.
GET {{base_url}}/api/admin/tenant/network
Host: {{b_host}}
Authorization: Bearer {{a_token}}
HTTP 401

# B switching its own rules off changes nothing for A.
PUT {{base_url}}/api/admin/tenant/network
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [] }
HTTP 200

PROPFIND {{base_url}}/webdav/
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
Depth: 0
HTTP 403


# ── 5. A switches off ─────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [] }
HTTP 200

PROPFIND {{base_url}}/webdav/
Host: {{a_host}}
Authorization: Bearer {{a_token}}
X-Forwarded-For: 198.51.100.7
Depth: 0
HTTP 207
