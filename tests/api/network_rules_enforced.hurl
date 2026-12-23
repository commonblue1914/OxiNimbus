# =============================================================
# OxiNimbus — network rules enforced (M3 phase E)
# =============================================================
# Runs in its own server pass (tests/api/run.sh section 10) with
# `OXICLOUD_TRUST_PROXY_CIDR=127.0.0.0/8`: Hurl connects from loopback,
# which plays the reverse proxy, and X-Forwarded-For carries the address
# the proxy saw. That is the deployment the rules are for.
#
# Addresses (all documentation ranges, RFC 5737):
#   203.0.113.0/24  the office, the one allowed range
#   198.51.100.7    somewhere else
#
# Pins, in order:
#   1. This server can tell clients apart, and says which address it sees.
#   2. An administrator cannot switch on rules that would shut out the
#      address they are using; rules for doors they do not use are fine.
#   3. All five doors guarded: sign-in, web, sync and guests each refuse
#      outside and admit inside. A refused sign-in never reaches the
#      password check. Health stays open.
#   4. The address is read right to left: a client naming an office
#      address in front of its own is refused; a chain of the server's
#      own proxies is skipped; an address that cannot be read is refused.
#   5. Only `admin` guarded: members work from anywhere, the admin API
#      only from the office.
#   6. Off again: everything works from anywhere.
#
# Self-contained: own member, file and link, removed at the end. The
# default tenant's rules are left off and empty, as they started.
# =============================================================

POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 203.0.113.7
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
Content-Type: application/json
{ "username": "net-ella", "password": "NetEllaPassword1!", "email": "net-ella@example.com", "role": "user" }
HTTP 201
[Captures]
ella_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "net-ella", "password": "NetEllaPassword1!" }
HTTP 200
[Captures]
ella_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
HTTP 200
[Captures]
ella_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{ella_token}}
[MultipartFormData]
folder_id: {{ella_home}}
file: file,fixtures/hello.txt; text/plain
HTTP 201
[Captures]
hello_id: jsonpath "$.id"

POST {{base_url}}/api/shares
Authorization: Bearer {{ella_token}}
Content-Type: application/json
{ "item_id": "{{hello_id}}", "item_type": "file" }
HTTP 201
[Captures]
hello_link_id: jsonpath "$.id"
hello_link: jsonpath "$.token"


# ─────────────────────────────────────────────────────────────
# 1 — Client addresses can be told apart here.
# ─────────────────────────────────────────────────────────────

GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.client_addresses_verifiable" == true
jsonpath "$.your_address" == "203.0.113.7"

# Without the header the client is the connection itself.
GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.your_address" == "127.0.0.1"


# ─────────────────────────────────────────────────────────────
# 2 — An administrator cannot lock themselves out.
# ─────────────────────────────────────────────────────────────

# From outside the office, guarding the web: refused, naming the address.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24", "label": "Office" }], "restrict": ["web"] }
HTTP 409
[Asserts]
jsonpath "$.error_type" == "Conflict"
jsonpath "$.message" contains "198.51.100.7"

# Guarding sign-in shuts out the next sign-in, so it counts too.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24" }], "restrict": ["sign_in"] }
HTTP 409

# Nothing stored by either.
GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

# Guarding only sync from outside is fine: the administrator does not use
# it here. Switched off again straight after.
PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24" }], "restrict": ["sync"] }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true


# ─────────────────────────────────────────────────────────────
# 3 — Every door guarded.
# ─────────────────────────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24", "label": "Office" }], "restrict": ["sign_in", "web", "sync", "admin", "guests"] }
HTTP 200
[Asserts]
jsonpath "$.restrict" count == 5

# Sign-in from outside is refused before the password is looked at: a
# wrong password and an unknown account get the same answer.
POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 198.51.100.7
{ "username": "net-ella", "password": "NetEllaPassword1!" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 198.51.100.7
{ "username": "net-ella", "password": "wrong" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 198.51.100.7
{ "username": "net-nobody", "password": "wrong" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 203.0.113.8
{ "username": "net-ella", "password": "NetEllaPassword1!" }
HTTP 200

# Web: the session made earlier is refused from outside, works inside.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 198.51.100.7
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 203.0.113.8
HTTP 200

# Sync: WebDAV answers in plain text, not JSON.
PROPFIND {{base_url}}/webdav/
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 198.51.100.7
Depth: 0
HTTP 403
[Asserts]
body contains "not allowed"

PROPFIND {{base_url}}/webdav/
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 203.0.113.8
Depth: 0
HTTP 207

# Nextcloud's address is the same door.
GET {{base_url}}/status.php
X-Forwarded-For: 198.51.100.7
HTTP 403

# Guests: the public link.
GET {{base_url}}/api/s/{{hello_link}}
X-Forwarded-For: 198.51.100.7
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

GET {{base_url}}/api/s/{{hello_link}}
X-Forwarded-For: 203.0.113.8
HTTP 200

# Health is not a door.
GET {{base_url}}/ready
X-Forwarded-For: 198.51.100.7
HTTP 200


# ─────────────────────────────────────────────────────────────
# 4 — Whose address it is.
# ─────────────────────────────────────────────────────────────

# Regression pin: the server used to take the LEFTMOST X-Forwarded-For
# entry, which is whatever the client sent; a proxy that appends (nginx's
# $proxy_add_x_forwarded_for) puts the real address last. A client
# outside naming an office address must be refused.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 203.0.113.9, 198.51.100.7
HTTP 403

# And junk in front of a real office address changes nothing.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 10.9.9.9, 203.0.113.7
HTTP 200

# The server's own proxies (127.0.0.0/8 here) are skipped from the right.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 198.51.100.7, 203.0.113.9, 127.0.0.2
HTTP 200

# No header: the client is the proxy itself, which is not in the office.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
HTTP 403

# An entry that is not an address: unknown, refused.
GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 203.0.113.9, unknown
HTTP 403


# ─────────────────────────────────────────────────────────────
# 5 — Only the admin door guarded.
# ─────────────────────────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
Content-Type: application/json
{ "enabled": true, "allowed": [{ "cidr": "203.0.113.0/24" }], "restrict": ["admin"] }
HTTP 200

GET {{base_url}}/api/folders
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200

# The administrator's own files work from anywhere ...
GET {{base_url}}/api/folders
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
HTTP 200

# ... the admin API only from the office.
GET {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
HTTP 403
[Asserts]
jsonpath "$.error_type" == "NetworkNotAllowed"

GET {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 198.51.100.7
HTTP 403

GET {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
HTTP 200

# A member is not an administrator wherever they are.
GET {{base_url}}/api/admin/users
Authorization: Bearer {{ella_token}}
X-Forwarded-For: 203.0.113.8
HTTP 403
[Asserts]
jsonpath "$.error_type" != "NetworkNotAllowed"


# ─────────────────────────────────────────────────────────────
# 6 — Off again.
# ─────────────────────────────────────────────────────────────

PUT {{base_url}}/api/admin/tenant/network
Authorization: Bearer {{admin_token}}
X-Forwarded-For: 203.0.113.7
Content-Type: application/json
{ "enabled": false, "allowed": [], "restrict": [] }
HTTP 200

POST {{base_url}}/api/auth/login
Content-Type: application/json
X-Forwarded-For: 198.51.100.7
{ "username": "net-ella", "password": "NetEllaPassword1!" }
HTTP 200

GET {{base_url}}/api/s/{{hello_link}}
X-Forwarded-For: 198.51.100.7
HTTP 200

DELETE {{base_url}}/api/shares/{{hello_link_id}}
Authorization: Bearer {{ella_token}}
HTTP 204

DELETE {{base_url}}/api/admin/users/{{ella_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
