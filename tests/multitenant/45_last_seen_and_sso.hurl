# =============================================================
# OxiCloud multi-tenant — last connection and SSO invitations
# (sync with upstream OxiCloud main d6c1f821)
# =============================================================
# Runs after 40, with `a_host` and `b_host` set by run.sh. Upstream added
# two facts to the admin users list: when an account was last seen (and
# from which address), and an SSO invitation (`sso_pending`) that an
# administrator creates before the person's first single sign-on. Both
# are columns of auth.users, so row-level security should keep them in
# their tenant; this file pins that it does:
#   1. B's owner invites an SSO account on B's hostname;
#   2. A's owner cannot see or touch it: it is not in A's list, and its
#      id is unknown on A's hostname (404, like any other tenant's user);
#   3. single sign-on is not served on B's hostname at all, so nothing
#      on B can claim the invitation;
#   4. B's owner sees their own last connection; A's list never shows
#      B's accounts.
# run.sh checks after this file that the last-connection rollup, which
# runs in platform scope, wrote B's owner's row and only B's rows.
# =============================================================

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordB1!" }
HTTP 200
[Captures]
b_token: jsonpath "$.access_token"
b_owner_id: jsonpath "$.user.full.user.id"

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordA1!" }
HTTP 200
[Captures]
a_token: jsonpath "$.access_token"


# ── 1. B invites an SSO account ──────────────────────────────

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "username": "invited", "email": "invited@b.test", "sso_pending": true }
HTTP 201
[Captures]
invited_id: jsonpath "$.user.id"
[Asserts]
jsonpath "$.sso_pending" == true
jsonpath "$.has_password" == false


# ── 2. A cannot see or touch it ──────────────────────────────

GET {{base_url}}/api/admin/users?limit=100
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.users[*].user.id" not includes "{{invited_id}}"
jsonpath "$.users[*].user.id" not includes "{{b_owner_id}}"
jsonpath "$.users[*].user.email" not includes "invited@b.test"

GET {{base_url}}/api/admin/users/{{invited_id}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

PUT {{base_url}}/api/admin/users/{{invited_id}}/password
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "new_password": "NotYoursToSet42!" }
HTTP 404


# ── 3. No single sign-on on B's hostname ─────────────────────
# Not on the multi-tenant allowlist, so the invitation can never be
# claimed through B. Answered before any OIDC setting is read.

GET {{base_url}}/api/auth/oidc/authorize
Host: {{b_host}}
HTTP 404


# ── 4. Last connection, each tenant its own ──────────────────

GET {{base_url}}/api/admin/users?limit=100
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.users[*].user.id" includes "{{invited_id}}"
jsonpath "$.users[*].user.id" includes "{{b_owner_id}}"
jsonpath "$.users[?(@.user.id == '{{invited_id}}')].sso_pending" == true

DELETE {{base_url}}/api/admin/users/{{invited_id}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
