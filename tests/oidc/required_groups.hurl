# ─────────────────────────────────────────────────────────────────────
# Required groups — "signed in at the identity provider" is not the same
# as "allowed on this server".
#
# Rule under test (`OXICLOUD_OIDC_REQUIRED_GROUPS`, also the admin panel's
# `required_groups`): when it names groups, an SSO sign-in completes only
# for someone whose token carries one of them (or an admin group).
# Everyone else lands on `/login?login_error=not_permitted` and gets no
# account. Empty — the default — admits everyone, as before.
#
# Why this is a full-stack file and not only the unit tests beside
# `oidc_sign_in_permitted`: the refusal has to happen BEFORE just-in-time
# provisioning, and the allowed case has to still work. A gate placed
# after the account lookup passes every unit test and still leaves an
# account behind for each person it turns away; a gate that refuses
# everyone passes the refusal pin alone.
#
# The identity used is the fake IdP's `sub-user-outside-groups`
# (`fake_idp/server.js`): flat `groups: ["outside-team"]`, nested
# `realm_access.roles: ["nested-role"]`.
#
# The settings are changed through the admin API and put back at the end.
# They are process-wide, so this file must not run beside another one.
#
# Run: bash tests/oidc/run.sh
# ─────────────────────────────────────────────────────────────────────


# ─────────────────────────────────────────────────────────────
# 0 — Admin session (password), and the settings as they stand.
#     The save body must echo the env-pinned fields unchanged, or
#     the server answers 409.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/auth/login
Content-Type: application/json
{
  "username": "{{username}}",
  "password": "{{password}}"
}

HTTP 200
[Captures]
rg_admin_token: cookie "oxicloud_access"
rg_admin_csrf: cookie "oxicloud_csrf"


GET {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}

HTTP 200
[Captures]
rg_issuer: jsonpath "$.issuer_url"
rg_client_id: jsonpath "$.client_id"
[Asserts]
# The defaults an install that never heard of the setting runs with.
jsonpath "$.required_groups" == ""
jsonpath "$.groups_claim" == "groups"


# ─────────────────────────────────────────────────────────────
# 1 — Require a group the outside identity does not hold.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}
X-CSRF-Token: {{rg_admin_csrf}}
Content-Type: application/json
{
  "enabled": true,
  "issuer_url": "{{rg_issuer}}",
  "client_id": "{{rg_client_id}}",
  "required_groups": "members-only, second-team",
  "groups_claim": "groups"
}

HTTP *
[Asserts]
status < 300


GET {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}

HTTP 200
[Asserts]
jsonpath "$.required_groups" == "members-only, second-team"


POST {{oidc_issuer}}/control/set-sub
Content-Type: application/json
{ "sub": "sub-user-outside-groups" }

HTTP 200


# ─────────────────────────────────────────────────────────────
# 2 — THE PIN, refusal half. The IdP signs the person in; OxiNimbus
#     sends them back to the login page with the dedicated key.
#     `callback_denied` here would mean the reason was lost on the
#     way to the handler and the person is told their link expired.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/auth/oidc/authorize
[Options]
location: false

HTTP 307
[Captures]
rg_idp_url_1: header "Location"


GET {{rg_idp_url_1}}
[Options]
location: true
location-trusted: true

HTTP *
[Asserts]
url == "{{base_url}}/login?login_error=not_permitted"


# No account was provisioned for the person turned away. A gate that
# ran after just-in-time provisioning would leave `oidcoutside` here.
GET {{base_url}}/api/admin/users?limit=200
Authorization: Bearer {{rg_admin_token}}

HTTP 200
[Asserts]
body not contains "oidcoutside"
body not contains "oidc-outside@example.com"


# ─────────────────────────────────────────────────────────────
# 3 — THE PIN, allowed half, through a NESTED claim. Point the
#     group claim at `realm_access.roles` and require the role the
#     same identity does hold there. Same person, now admitted.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}
X-CSRF-Token: {{rg_admin_csrf}}
Content-Type: application/json
{
  "enabled": true,
  "issuer_url": "{{rg_issuer}}",
  "client_id": "{{rg_client_id}}",
  "required_groups": "nested-role",
  "groups_claim": "realm_access.roles"
}

HTTP *
[Asserts]
status < 300


GET {{base_url}}/api/auth/oidc/authorize
[Options]
location: false

HTTP 307
[Captures]
rg_idp_url_2: header "Location"


GET {{rg_idp_url_2}}
[Options]
location: true
location-trusted: true

HTTP 200
[Captures]
rg_code: url regex "oidc_code=([a-f0-9]+)"
[Asserts]
url matches "^{{base_url}}/login\\?oidc_code=[a-f0-9]+$"


POST {{base_url}}/api/auth/oidc/exchange
Content-Type: application/json
{ "code": "{{rg_code}}" }

HTTP 200
[Captures]
rg_outside_token: jsonpath "$.access_token"


GET {{base_url}}/api/auth/me
Authorization: Bearer {{rg_outside_token}}

HTTP 200
[Asserts]
jsonpath "$.full.user.username" == "oidcoutside"
# Admitted by the required group, not promoted by it.
jsonpath "$.full.user.role" == "user"


# ─────────────────────────────────────────────────────────────
# 4 — A RETURNING account is refused too once the requirement no
#     longer matches: the gate is checked on every sign-in, not only
#     the first.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}
X-CSRF-Token: {{rg_admin_csrf}}
Content-Type: application/json
{
  "enabled": true,
  "issuer_url": "{{rg_issuer}}",
  "client_id": "{{rg_client_id}}",
  "required_groups": "members-only",
  "groups_claim": "realm_access.roles"
}

HTTP *
[Asserts]
status < 300


GET {{base_url}}/api/auth/oidc/authorize
[Options]
location: false

HTTP 307
[Captures]
rg_idp_url_3: header "Location"


GET {{rg_idp_url_3}}
[Options]
location: true
location-trusted: true

HTTP *
[Asserts]
url == "{{base_url}}/login?login_error=not_permitted"


# ─────────────────────────────────────────────────────────────
# 5 — Put everything back: no requirement, default claim, default
#     identity. An empty string clears the requirement; a blank
#     claim name falls back to `groups`.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}
X-CSRF-Token: {{rg_admin_csrf}}
Content-Type: application/json
{
  "enabled": true,
  "issuer_url": "{{rg_issuer}}",
  "client_id": "{{rg_client_id}}",
  "required_groups": "",
  "groups_claim": ""
}

HTTP *
[Asserts]
status < 300


GET {{base_url}}/api/admin/settings/oidc
Authorization: Bearer {{rg_admin_token}}

HTTP 200
[Asserts]
jsonpath "$.required_groups" == ""
jsonpath "$.groups_claim" == "groups"


# With the requirement cleared, the identity that was just refused signs
# in again — the open default really is open.


GET {{base_url}}/api/auth/oidc/authorize
[Options]
location: false

HTTP 307
[Captures]
rg_idp_url_4: header "Location"


GET {{rg_idp_url_4}}
[Options]
location: true
location-trusted: true

HTTP 200
[Asserts]
url matches "^{{base_url}}/login\\?oidc_code=[a-f0-9]+$"


POST {{oidc_issuer}}/control/set-sub
Content-Type: application/json
{}

HTTP 200
