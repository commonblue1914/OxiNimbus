# =============================================================
# OxiNimbus — sharing with partner organizations is OFF by default (M4)
# =============================================================
# This suite's server does not set OXICLOUD_ENABLE_OCM, which is the
# operator's default (and OpenCloud's: `OC_ENABLE_OCM=false`). Off must
# mean off at every door, for every caller, without a restart-time
# difference in routing: the routes exist and answer 404, so nothing a
# partner's server could call, and nothing a member could click, does
# anything.
#
# The feature switched ON is exercised where there is a partner to share
# with: `tests/multitenant/83_partner_sharing.hurl` and
# `84_partner_door.hurl`, two organizations on one server. Sharing with a
# real OpenCloud is tried by hand (`tests/ocm/`), not by any suite.
#
# Pins:
#   1. `/api/config` says so, so the web app shows none of it.
#   2. What a partner's server calls: discovery, the three control
#      calls and the file door, all 404, with or without a credential.
#   3. What an administrator and a member call: 404 after the role gate
#      (a plain user is refused the administrator's list as such).
# =============================================================

# Without a session these are a member's routes like any other: the
# sign-in gate answers before the "is it on" question does. FIRST in the
# file on purpose. Hurl keeps one cookie jar per file, so after the
# first login below every request is cookie-authenticated whether or not
# it sends a header (see `anonymous_share_session.hurl`).
GET {{base_url}}/api/partners
HTTP 401

GET {{base_url}}/api/partner-shares
HTTP 401

GET {{base_url}}/api/admin/tenant/partners
HTTP 401

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "{{username}}", "password": "{{password}}" }
HTTP 200
[Captures]
admin_token: jsonpath "$.access_token"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ps-off-user", "password": "PartnerOffPass1!", "email": "ps-off-user@example.com", "role": "user" }
HTTP 201
[Captures]
user_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ps-off-user", "password": "PartnerOffPass1!" }
HTTP 200
[Captures]
user_token: jsonpath "$.access_token"


# ── 1. Published as off ───────────────────────────────────────

GET {{base_url}}/api/config
HTTP 200
[Asserts]
jsonpath "$.features.partner_sharing" == false


# ── 2. What a partner's server calls ──────────────────────────

GET {{base_url}}/.well-known/ocm
HTTP 404

GET {{base_url}}/ocm-provider
HTTP 404

GET {{base_url}}/ocm-provider/
HTTP 404

POST {{base_url}}/ocm/shares
Content-Type: application/json
{ "shareWith": "{{user_id}}@localhost", "name": "x.txt", "providerId": "1",
  "owner": "a@cloud.example", "sender": "a@cloud.example", "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "0123456789abcdef", "permissions": ["read"],
                "uri": "https://cloud.example/ocm/dav/1" } } }
HTTP 404

POST {{base_url}}/ocm/notifications
Content-Type: application/json
{ "notificationType": "SHARE_ACCEPTED", "resourceType": "file", "providerId": "1", "notification": {} }
HTTP 404

POST {{base_url}}/ocm/invite-accepted
Content-Type: application/json
{ "recipientProvider": "cloud.example", "token": "t", "userID": "u", "email": "u@cloud.example", "name": "U" }
HTTP 404

PROPFIND {{base_url}}/ocm/dav/00000000-0000-4000-8000-00000000abcd
Authorization: Bearer anything
HTTP 404

GET {{base_url}}/ocm/dav/00000000-0000-4000-8000-00000000abcd/file.txt
HTTP 404

PUT {{base_url}}/ocm/dav/00000000-0000-4000-8000-00000000abcd/file.txt
Authorization: Bearer anything
```
x
```
HTTP 404


# ── 3. What people call ───────────────────────────────────────

# The administrator's list: the role gate first, then "not here".
GET {{base_url}}/api/admin/tenant/partners
Authorization: Bearer {{user_token}}
HTTP 403

GET {{base_url}}/api/admin/tenant/partners
Authorization: Bearer {{admin_token}}
HTTP 404

POST {{base_url}}/api/admin/tenant/partners
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "host": "cloud.example" }
HTTP 404

PUT {{base_url}}/api/admin/tenant/partners/address
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "hostname": "localhost" }
HTTP 404

GET {{base_url}}/api/partners
Authorization: Bearer {{user_token}}
HTTP 404

GET {{base_url}}/api/partners/contacts
Authorization: Bearer {{user_token}}
HTTP 404

POST {{base_url}}/api/partners/invites
Authorization: Bearer {{user_token}}
Content-Type: application/json
{ "partner_id": "00000000-0000-4000-8000-00000000abcd" }
HTTP 404

POST {{base_url}}/api/partners/invites/accept
Authorization: Bearer {{user_token}}
Content-Type: application/json
{ "invite_code": "bm90LWEtcmVhbC1jb2RlQGNsb3VkLmV4YW1wbGU" }
HTTP 404

GET {{base_url}}/api/partner-shares
Authorization: Bearer {{user_token}}
HTTP 404

GET {{base_url}}/api/partner-shares/00000000-0000-4000-8000-00000000abcd/items
Authorization: Bearer {{user_token}}
HTTP 404

# ── Cleanup ───────────────────────────────────────────────────

DELETE {{base_url}}/api/admin/users/{{user_id}}
Authorization: Bearer {{admin_token}}
HTTP *
[Asserts]
status < 300
