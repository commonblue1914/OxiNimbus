# =============================================================
# OxiNimbus multi-tenant — organizational units, unit administrators
# and group management (M4)
# =============================================================
# Each organization builds its own tree, appoints its own unit
# administrators and manages its own groups — on its own address, which
# refused group management altogether before M4. Both use the same unit,
# group and user names; neither sees, moves, appoints or adds anything of
# the other's, even naming it by id. A unit administrator is an
# administrator of their organization's units only. run.sh checks that
# every row carries its unit's organization, and the audit lines.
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


# ── 1. The same tree and names in both organizations ──────────

POST {{base_url}}/api/org-units
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "mt-Sales" }
HTTP 201
[Captures]
a_sales: jsonpath "$.id"

POST {{base_url}}/api/org-units
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "name": "mt-Sales" }
HTTP 201
[Captures]
b_sales: jsonpath "$.id"

POST {{base_url}}/api/org-units
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "mt-East", "parent_id": "{{a_sales}}" }
HTTP 201
[Captures]
a_east: jsonpath "$.id"

POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "username": "ou-lead", "password": "UnitLeadPassA1!", "email": "ou-lead@a.test", "role": "user" }
HTTP 201
[Captures]
a_lead: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "username": "ou-lead", "password": "UnitLeadPassB1!", "email": "ou-lead@b.test", "role": "user" }
HTTP 201
[Captures]
b_lead: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "username": "ou-staff", "password": "UnitStaffPassA1!", "email": "ou-staff@a.test", "role": "user" }
HTTP 201
[Captures]
a_staff: jsonpath "$.user.id"

PUT {{base_url}}/api/org-units/users/{{a_lead}}/unit
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "org_unit_id": "{{a_sales}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{a_staff}}/unit
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "org_unit_id": "{{a_east}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{b_lead}}/unit
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "org_unit_id": "{{b_sales}}" }
HTTP 200

# A appoints its lead. B's lead, same name, stays a plain user.
POST {{base_url}}/api/org-units/{{a_sales}}/admins
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "user_id": "{{a_lead}}" }
HTTP 201

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "ou-lead", "password": "UnitLeadPassA1!" }
HTTP 200
[Captures]
a_lead_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "ou-lead", "password": "UnitLeadPassB1!" }
HTTP 200
[Captures]
b_lead_token: jsonpath "$.access_token"


# ── 2. Each sees its own organization ─────────────────────────

GET {{base_url}}/api/org-units
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.units" count == 2
body not contains "{{b_sales}}"

GET {{base_url}}/api/org-units
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.units" count == 1
jsonpath "$.units[0].id" == "{{b_sales}}"
jsonpath "$.units[0].admin_count" == 0

GET {{base_url}}/api/org-units
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == false
jsonpath "$.units" count == 2

# A's appointment made nobody an administrator in B.
GET {{base_url}}/api/org-units
Host: {{b_host}}
Authorization: Bearer {{b_lead_token}}
HTTP 403

GET {{base_url}}/api/org-units/access
Host: {{b_host}}
Authorization: Bearer {{b_lead_token}}
HTTP 200
[Asserts]
jsonpath "$.can_manage" == false

# People: A's list holds A's people only.
GET {{base_url}}/api/org-units/users?q=ou-lead
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.users[0].id" == "{{a_lead}}"


# ── 3. Naming the other organization's things by id ───────────

GET {{base_url}}/api/org-units/{{b_sales}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

PATCH {{base_url}}/api/org-units/{{b_sales}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "mt-Taken" }
HTTP 404

DELETE {{base_url}}/api/org-units/{{b_sales}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

# A unit of A cannot hang under a unit of B, nor the other way round.
PUT {{base_url}}/api/org-units/{{a_east}}/parent
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "parent_id": "{{b_sales}}" }
HTTP 404

POST {{base_url}}/api/org-units
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "name": "mt-Annex", "parent_id": "{{b_sales}}" }
HTTP 404

# B's person cannot be placed in, or appointed over, A's unit.
PUT {{base_url}}/api/org-units/users/{{b_lead}}/unit
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "org_unit_id": "{{a_sales}}" }
HTTP 404

POST {{base_url}}/api/org-units/{{a_sales}}/admins
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "user_id": "{{b_lead}}" }
HTTP 404

# A's unit administrator reaches nothing of B's either.
PUT {{base_url}}/api/org-units/users/{{b_lead}}/quota
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
Content-Type: application/json
{ "quota_bytes": 1073741824 }
HTTP 404

POST {{base_url}}/api/org-units/users/{{b_lead}}/sign-out
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
HTTP 404

# A's token is no use on B's address.
GET {{base_url}}/api/org-units
Host: {{b_host}}
Authorization: Bearer {{a_token}}
HTTP 401

# Still B's, untouched.
GET {{base_url}}/api/org-units/{{b_sales}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.name" == "mt-Sales"
jsonpath "$.user_count" == 1
jsonpath "$.admin_count" == 0


# ── 4. A unit administrator creates a person in their own organization ──

# A unit administrator may not choose the account's password (0.1.0
# security-check fix): no password, a real email, and the person is invited
# to sign in and set their own. The account waits in A for confirmation by
# A's administrator; B's cannot give it.
POST {{base_url}}/api/org-units/{{a_east}}/users
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
Content-Type: application/json
{ "username": "ou-hire", "email": "ou-hire@a.test" }
HTTP 201
[Captures]
a_hire: jsonpath "$.id"
[Asserts]
jsonpath "$.org_unit_id" == "{{a_east}}"
jsonpath "$.awaiting_confirmation" == true

POST {{base_url}}/api/org-units/users/{{a_hire}}/confirm
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

GET {{base_url}}/api/org-units/users?q=ou-hire
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 0

# The name is free in B: the account exists in A only.
POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "ou-hire", "password": "UnitHirePassA1!" }
HTTP 403


# ── 5. Groups, managed on each organization's own address ─────

POST {{base_url}}/api/groups
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
Content-Type: application/json
{ "name": "mt-team", "org_unit_id": "{{a_east}}" }
HTTP 201
[Captures]
a_group: jsonpath "$.id"

POST {{base_url}}/api/groups
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "name": "mt-team" }
HTTP 201
[Captures]
b_group: jsonpath "$.id"

# A unit of the other organization is no unit at all.
POST {{base_url}}/api/groups
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "name": "mt-cross", "org_unit_id": "{{a_east}}" }
HTTP 404

GET {{base_url}}/api/groups?q=mt-
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.items[0].id" == "{{a_group}}"
jsonpath "$.items[0].org_unit_id" == "{{a_east}}"

GET {{base_url}}/api/groups?q=mt-
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.items[0].id" == "{{b_group}}"

GET {{base_url}}/api/groups/{{b_group}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

DELETE {{base_url}}/api/groups/{{b_group}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 404

PUT {{base_url}}/api/groups/{{b_group}}/org-unit
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "org_unit_id": "{{a_east}}" }
HTTP 404

PUT {{base_url}}/api/groups/{{a_group}}/org-unit
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "org_unit_id": "{{b_sales}}" }
HTTP 404

# Members: B's person and B's group are unknown in A — as unknown, not
# as a server error from the foreign key.
POST {{base_url}}/api/groups/{{a_group}}/members
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "user_id": "{{b_lead}}" }
HTTP 404

POST {{base_url}}/api/groups/{{a_group}}/members
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "group_id": "{{b_group}}" }
HTTP 404

POST {{base_url}}/api/groups/{{a_group}}/members
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
Content-Type: application/json
{ "user_id": "{{b_lead}}" }
HTTP 404

POST {{base_url}}/api/groups/{{a_group}}/members
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
Content-Type: application/json
{ "user_id": "{{a_staff}}" }
HTTP 201

GET {{base_url}}/api/groups/{{a_group}}/members
Host: {{a_host}}
Authorization: Bearer {{a_lead_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].id" == "{{a_staff}}"

GET {{base_url}}/api/groups/{{b_group}}/members
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

# The share picker finds each organization's own group under the name.
GET {{base_url}}/api/groups/search?q=mt-team
Host: {{b_host}}
Authorization: Bearer {{b_lead_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].id" == "{{b_group}}"
