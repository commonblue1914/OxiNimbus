# =============================================================
# OxiNimbus — organizational units and delegated administration (M4)
# =============================================================
# A tenant's people sit in a tree of units. A unit administrator manages
# the people, groups and sub-units of their unit and everything below
# it — and nothing else, and never files.
#
#   ou-Sales ─┬─ ou-East ── ou-Boston
#             └─ ou-West
#   ou-Engineering
#
#   ana, fay: administrators of ou-Sales (peers)   ben: in ou-East
#   cho: in ou-Boston   dee: in ou-Engineering   eli: in no unit
#   adm: a tenant administrator placed in ou-Sales
#
# Pins, in order:
#   1. Who gets in: a plain user administers nothing (403, and `access`
#      says so without refusing); the tenant administrator builds the
#      tree; sibling names are unique, bad names refused.
#   2. A unit administrator sees their subtree only: the units, the
#      people, and who of them they may manage (not themselves, not a
#      peer administrator, not a tenant administrator).
#   3. No way up or sideways: no top-level unit, nothing outside the
#      subtree (404, as if it did not exist), no change to their own
#      unit's cap, administrators, place or existence.
#   4. Below their own unit they create, rename, move, limit and delete.
#   5. Storage limits inherit: nearest default, smallest cap; a unit
#      administrator cannot give more than the cap, nor "unlimited".
#   6. Creating a person: placed in the unit, the unit's default
#      storage, and a first password that must be replaced.
#   7. Acting on people: outside the subtree 404; peers, tenant
#      administrators and themselves 403; deactivating needs a successor
#      who is someone else within reach; sign-out revokes at once.
#   8. Appointing administrators only below their own unit; a removed
#      administrator loses access on the next request.
#   9. Groups: a unit administrator's group belongs to one of their
#      units; they see and manage only those, add only people they
#      manage and never themselves.
#  10. Administration is not file access: a unit administrator cannot
#      read a file of someone they manage.
#
# Self-contained: own users, units and groups, removed at the end.
# Fixtures are synthetic.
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
{ "username": "ou-ana", "password": "OuAnaPassword1!", "email": "ou-ana@example.com", "role": "user" }
HTTP 201
[Captures]
ana_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-ben", "password": "OuBenPassword1!", "email": "ou-ben@example.com", "role": "user" }
HTTP 201
[Captures]
ben_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-cho", "password": "OuChoPassword1!", "email": "ou-cho@example.com", "role": "user" }
HTTP 201
[Captures]
cho_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-dee", "password": "OuDeePassword1!", "email": "ou-dee@example.com", "role": "user" }
HTTP 201
[Captures]
dee_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-eli", "password": "OuEliPassword1!", "email": "ou-eli@example.com", "role": "user" }
HTTP 201
[Captures]
eli_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-fay", "password": "OuFayPassword1!", "email": "ou-fay@example.com", "role": "user" }
HTTP 201
[Captures]
fay_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ou-adm", "password": "OuAdmPassword1!", "email": "ou-adm@example.com", "role": "admin" }
HTTP 201
[Captures]
adm_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-ana", "password": "OuAnaPassword1!" }
HTTP 200
[Captures]
ana_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-ben", "password": "OuBenPassword1!" }
HTTP 200
[Captures]
ben_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-cho", "password": "OuChoPassword1!" }
HTTP 200
[Captures]
cho_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-dee", "password": "OuDeePassword1!" }
HTTP 200
[Captures]
dee_token: jsonpath "$.access_token"


# ── 1. Who gets in ───────────────────────────────────────────────────

# `access` never refuses an internal user: the web app reads it on every
# page load to decide whether to offer the organization page.
GET {{base_url}}/api/org-units/access
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == true
jsonpath "$.can_manage" == true

GET {{base_url}}/api/org-units/access
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == false
jsonpath "$.can_manage" == false
jsonpath "$.administers" count == 0

# A plain user administers nothing: every other door is shut.
GET {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
HTTP 403

GET {{base_url}}/api/org-units/users
Authorization: Bearer {{ana_token}}
HTTP 403

POST {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-Rogue" }
HTTP 403

# The tenant administrator builds the tree.
POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "  ou-Sales  ", "description": "Synthetic sales unit" }
HTTP 201
[Captures]
sales_id: jsonpath "$.id"
[Asserts]
jsonpath "$.name" == "ou-Sales"
jsonpath "$.parent_id" == null
jsonpath "$.managed_from_above" == true
jsonpath "$.user_count" == 0

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-East", "parent_id": "{{sales_id}}" }
HTTP 201
[Captures]
east_id: jsonpath "$.id"
[Asserts]
jsonpath "$.parent_id" == "{{sales_id}}"

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-Boston", "parent_id": "{{east_id}}" }
HTTP 201
[Captures]
boston_id: jsonpath "$.id"

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-West", "parent_id": "{{sales_id}}" }
HTTP 201
[Captures]
west_id: jsonpath "$.id"

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-Engineering" }
HTTP 201
[Captures]
eng_id: jsonpath "$.id"

# Sibling names are unique, whatever the case; the same name elsewhere
# in the tree is fine.
POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "OU-EAST", "parent_id": "{{sales_id}}" }
HTTP 409

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-East", "parent_id": "{{eng_id}}" }
HTTP 201
[Captures]
eng_east_id: jsonpath "$.id"

DELETE {{base_url}}/api/org-units/{{eng_east_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

# "/" would break the "A / B" paths the web app shows.
POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou/Slash" }
HTTP 400

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "   " }
HTTP 400

POST {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-Orphan", "parent_id": "00000000-0000-4000-8000-000000000001" }
HTTP 404

# Place people (tenant administrator), then appoint ana and fay.
PUT {{base_url}}/api/org-units/users/{{ana_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{sales_id}}" }
HTTP 200
[Asserts]
jsonpath "$.org_unit_id" == "{{sales_id}}"

PUT {{base_url}}/api/org-units/users/{{fay_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{sales_id}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{adm_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{sales_id}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{ben_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{east_id}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{cho_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{boston_id}}" }
HTTP 200

PUT {{base_url}}/api/org-units/users/{{dee_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{eng_id}}" }
HTTP 200

POST {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "user_id": "{{ana_id}}" }
HTTP 201
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].user_id" == "{{ana_id}}"

POST {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "user_id": "{{fay_id}}" }
HTTP 201
[Asserts]
jsonpath "$" count == 2

# Appointing twice is not an error and adds nobody.
POST {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "user_id": "{{fay_id}}" }
HTTP 201
[Asserts]
jsonpath "$" count == 2

# The tenant administrator's view: every unit, and the people in none.
GET {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == true
jsonpath "$.unassigned_user_count" >= 1
jsonpath "$.units[?(@.name=='ou-Sales')].user_count" == 3
jsonpath "$.units[?(@.name=='ou-Sales')].admin_count" == 2
jsonpath "$.units[?(@.name=='ou-Sales')].child_count" == 2
jsonpath "$.units[?(@.name=='ou-Engineering')].user_count" == 1

GET {{base_url}}/api/org-units/users?unassigned=true&q=ou-eli
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.users[0].id" == "{{eli_id}}"
jsonpath "$.users[0].org_unit_id" == null


# ── 2. A unit administrator sees their subtree only ──────────────────

GET {{base_url}}/api/org-units/access
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == false
jsonpath "$.can_manage" == true
jsonpath "$.administers" count == 1
jsonpath "$.administers[0]" == "{{sales_id}}"

GET {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.is_tenant_admin" == false
jsonpath "$.unassigned_user_count" == null
jsonpath "$.units" count == 4
jsonpath "$.units[?(@.name=='ou-Engineering')]" not exists
# Her own unit: hers to run, not hers to reshape.
jsonpath "$.units[?(@.name=='ou-Sales')].administered_by_you" == true
jsonpath "$.units[?(@.name=='ou-Sales')].managed_from_above" == false
jsonpath "$.units[?(@.name=='ou-East')].administered_by_you" == false
jsonpath "$.units[?(@.name=='ou-East')].managed_from_above" == true
jsonpath "$.units[?(@.name=='ou-Boston')].managed_from_above" == true

# Everyone in her subtree, and nobody else: not dee (Engineering), not
# eli (no unit).
GET {{base_url}}/api/org-units/users
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 5
body not contains "ou-dee"
body not contains "ou-eli"
jsonpath "$.users[?(@.id=='{{ben_id}}')].can_manage" == true
jsonpath "$.users[?(@.id=='{{cho_id}}')].can_manage" == true
# Not herself, not her peer, not a tenant administrator.
jsonpath "$.users[?(@.id=='{{ana_id}}')].can_manage" == false
jsonpath "$.users[?(@.id=='{{fay_id}}')].can_manage" == false
jsonpath "$.users[?(@.id=='{{adm_id}}')].can_manage" == false
jsonpath "$.users[?(@.id=='{{fay_id}}')].administers[0]" == "{{sales_id}}"

GET {{base_url}}/api/org-units/users?unit_id={{sales_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 3

GET {{base_url}}/api/org-units/users?unit_id={{east_id}}&include_below=true
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 2

GET {{base_url}}/api/org-units/users?q=OU-CHO
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.users[0].id" == "{{cho_id}}"


# ── 3. No way up or sideways ─────────────────────────────────────────

# Outside the subtree reads exactly like something that does not exist.
GET {{base_url}}/api/org-units/{{eng_id}}
Authorization: Bearer {{ana_token}}
HTTP 404

GET {{base_url}}/api/org-units/users?unit_id={{eng_id}}
Authorization: Bearer {{ana_token}}
HTTP 404

GET {{base_url}}/api/org-units/{{eng_id}}/admins
Authorization: Bearer {{ana_token}}
HTTP 404

PATCH {{base_url}}/api/org-units/{{eng_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-Taken-Over" }
HTTP 404

POST {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-Annex", "parent_id": "{{eng_id}}" }
HTTP 404

# People in no unit are the tenant administrators' to place.
GET {{base_url}}/api/org-units/users?unassigned=true
Authorization: Bearer {{ana_token}}
HTTP 403

# A top-level unit is a tenant decision.
POST {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-Empire" }
HTTP 403

# Her own unit is managed from above: she cannot lift its cap, appoint
# a peer, appoint herself lower down, move it or delete it.
PATCH {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "max_quota_bytes": 10737418240 }
HTTP 403

PATCH {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "max_quota_bytes": null }
HTTP 403

POST {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ben_id}}" }
HTTP 403

DELETE {{base_url}}/api/org-units/{{sales_id}}/admins/{{fay_id}}
Authorization: Bearer {{ana_token}}
HTTP 403

POST {{base_url}}/api/org-units/{{east_id}}/admins
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ana_id}}" }
HTTP 403

PUT {{base_url}}/api/org-units/{{sales_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{eng_id}}" }
HTTP 403

DELETE {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{ana_token}}
HTTP 403

# …and a unit below hers cannot be moved out of her reach, nor made
# top-level.
PUT {{base_url}}/api/org-units/{{east_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{eng_id}}" }
HTTP 404

PUT {{base_url}}/api/org-units/{{east_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": null }
HTTP 403

# Nothing above moved: fay still administers Sales.
GET {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2


# ── 4. Below her own unit she runs things ────────────────────────────

# What she may do to her own unit: rename it and describe it.
PATCH {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "description": "Renamed by its own administrator" }
HTTP 200
[Asserts]
jsonpath "$.description" == "Renamed by its own administrator"
jsonpath "$.parent_id" == null

POST {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-North", "parent_id": "{{sales_id}}" }
HTTP 201
[Captures]
north_id: jsonpath "$.id"
[Asserts]
jsonpath "$.parent_id" == "{{sales_id}}"
jsonpath "$.managed_from_above" == true

PATCH {{base_url}}/api/org-units/{{north_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-North-Renamed", "description": "" }
HTTP 200
[Asserts]
jsonpath "$.name" == "ou-North-Renamed"
jsonpath "$.description" == null

# A sibling's name is taken on rename too.
PATCH {{base_url}}/api/org-units/{{north_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-west" }
HTTP 409

# Move Boston under West, see it there, and move it back.
PUT {{base_url}}/api/org-units/{{boston_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{west_id}}" }
HTTP 200
[Asserts]
jsonpath "$.parent_id" == "{{west_id}}"

# A unit cannot move into itself or below itself.
PUT {{base_url}}/api/org-units/{{west_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{boston_id}}" }
HTTP 400

PUT {{base_url}}/api/org-units/{{west_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{west_id}}" }
HTTP 400

PUT {{base_url}}/api/org-units/{{boston_id}}/parent
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "parent_id": "{{east_id}}" }
HTTP 200
[Asserts]
jsonpath "$.parent_id" == "{{east_id}}"

# An empty unit goes; one that still holds people or units does not.
DELETE {{base_url}}/api/org-units/{{north_id}}
Authorization: Bearer {{ana_token}}
HTTP 204

GET {{base_url}}/api/org-units/{{north_id}}
Authorization: Bearer {{ana_token}}
HTTP 404

DELETE {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ana_token}}
HTTP 409

GET {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ana_token}}
HTTP 200


# ── 5. Storage limits inherit ────────────────────────────────────────

# From above, ana gives East a 2 GiB cap and a 1 GiB default.
PATCH {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "max_quota_bytes": 2147483648, "default_quota_bytes": 1073741824 }
HTTP 200
[Asserts]
jsonpath "$.max_quota_bytes" == 2147483648
jsonpath "$.effective_max_quota_bytes" == 2147483648
jsonpath "$.effective_default_quota_bytes" == 1073741824

# Boston sets nothing and inherits both.
GET {{base_url}}/api/org-units/{{boston_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.max_quota_bytes" == null
jsonpath "$.default_quota_bytes" == null
jsonpath "$.effective_max_quota_bytes" == 2147483648
jsonpath "$.effective_default_quota_bytes" == 1073741824

# A default above the cap in force would offer what is then refused.
PATCH {{base_url}}/api/org-units/{{boston_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "default_quota_bytes": 3221225472 }
HTTP 400

PATCH {{base_url}}/api/org-units/{{boston_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "default_quota_bytes": 0 }
HTTP 400

# The tenant administrator caps Sales at 5 GiB. Ana, who lives under
# that cap, cannot hand a unit below her more than it.
PATCH {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "max_quota_bytes": 5368709120 }
HTTP 200
[Asserts]
jsonpath "$.effective_max_quota_bytes" == 5368709120

PATCH {{base_url}}/api/org-units/{{west_id}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "max_quota_bytes": 10737418240 }
HTTP 400

# West inherits Sales' cap; the smallest cap on the path wins for East.
GET {{base_url}}/api/org-units
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.units[?(@.name=='ou-West')].effective_max_quota_bytes" == 5368709120
jsonpath "$.units[?(@.name=='ou-Boston')].effective_max_quota_bytes" == 2147483648


# ── 6. Creating a person ─────────────────────────────────────────────

# A unit administrator may NOT choose the new account's password.
# REGRESSION (found in the 0.1.0 security review): a unit administrator who
# could set the password of an account they created would hold a credential
# into it. The create refuses any password from a unit administrator; the
# person is emailed a sign-in link. The branch this guards is the delegated
# gate in create_user_gated (auth_application_service.rs).
POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-gus", "password": "OuGusPassword1!", "email": "ou-gus@example.com" }
HTTP 403

# With no password and a real email it is allowed: the person is emailed a
# sign-in link, and the account waits for confirmation (§ 9b). (The allowed-caller half of the gate pin: a gate that
# refused everyone would pass the refusal above on its own.)
POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-gus", "email": "ou-gus@example.com" }
HTTP 201
[Captures]
gus_id: jsonpath "$.id"
[Asserts]
jsonpath "$.org_unit_id" == "{{boston_id}}"
jsonpath "$.role" == "user"
jsonpath "$.is_external" == false
jsonpath "$.active" == true
# No amount named: the unit's default in force.
jsonpath "$.storage_quota_bytes" == 1073741824
jsonpath "$.can_manage" == true
jsonpath "$.awaiting_confirmation" == true
jsonpath "$.invitation" == "sent"

# An email is required, since there must be somewhere to send the invite.
POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-gus2" }
HTTP 400

# REGRESSION: the form and the docs promised an invitation that nothing
# sent, and an account without a password could not set one. The email goes
# out at creation, its link signs the person in, and that session sets the
# first password. (Read before the refused sign-in below, which mails
# another link of its own.)
GET {{base_url}}/api/admin/smtp/test/captured?to=ou-gus@example.com
Authorization: Bearer {{admin_token}}
HTTP 200
[Captures]
gus_link_token: jsonpath "$.text_body" regex "/magic/v1/([^\\s]+)"
[Asserts]
jsonpath "$.subject" contains "created an OxiNimbus account for you"

# The account carries no password: a full administrator sees
# `has_password == false`, and a password sign-in as the person fails.
GET {{base_url}}/api/admin/users/{{gus_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.has_password" == false

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-gus", "password": "OuGusPassword1!" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "AccessDenied"

GET {{base_url}}/magic/v1/{{gus_link_token}}
HTTP 302
[Captures]
gus_token: cookie "oxicloud_access"

PUT {{base_url}}/api/auth/change-password
Authorization: Bearer {{gus_token}}
Content-Type: application/json
{ "current_password": "", "new_password": "OuGusOwnPass1!" }
HTTP 200

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-gus", "password": "OuGusOwnPass1!" }
HTTP 200
[Captures]
gus_token: jsonpath "$.access_token"

# From now on it takes the current password, like anyone else's.
PUT {{base_url}}/api/auth/change-password
Authorization: Bearer {{gus_token}}
Content-Type: application/json
{ "current_password": "", "new_password": "OuGusOtherPass1!" }
HTTP 403

# More than the cap, or "unlimited" (0) under a cap, is refused at
# creation and afterwards; the cap itself is allowed. (No password: a unit
# administrator may not set one — see the gate pin above.)
POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-hal", "email": "ou-hal@example.com", "quota_bytes": 3221225472 }
HTTP 400

POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-hal", "email": "ou-hal@example.com", "quota_bytes": 0 }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{gus_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 3221225472 }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{gus_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 0 }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{gus_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 2147483648 }
HTTP 200
[Asserts]
jsonpath "$.storage_quota_bytes" == 2147483648

# A tenant administrator is not bound by a unit's cap.
PUT {{base_url}}/api/org-units/users/{{gus_id}}/quota
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "quota_bytes": 3221225472 }
HTTP 200
[Asserts]
jsonpath "$.storage_quota_bytes" == 3221225472

# Not in a unit she cannot see.
POST {{base_url}}/api/org-units/{{eng_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-hal", "email": "ou-hal@example.com" }
HTTP 404

# Nothing was created by the refused attempts.
GET {{base_url}}/api/org-units/users?q=ou-hal
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 0


# ── 10 (early, while cho still has her session). Not file access ─────

GET {{base_url}}/api/folders
Authorization: Bearer {{cho_token}}
HTTP 200
[Captures]
cho_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{cho_token}}
[MultipartFormData]
folder_id: {{cho_home}}
file: file,fixtures/hello.txt; text/plain
HTTP 201
[Captures]
cho_file: jsonpath "$.id"

# Ana manages cho's account. That gives her nothing of cho's files.
GET {{base_url}}/api/files/{{cho_file}}
Authorization: Bearer {{ana_token}}
HTTP 404

GET {{base_url}}/api/folders/{{cho_home}}
Authorization: Bearer {{ana_token}}
HTTP 404


# ── 7. Acting on people ──────────────────────────────────────────────

# Outside the subtree: unknown, whatever the action.
PUT {{base_url}}/api/org-units/users/{{dee_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 1073741824 }
HTTP 404

PUT {{base_url}}/api/org-units/users/{{eli_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{sales_id}}" }
HTTP 404

POST {{base_url}}/api/org-units/users/{{dee_id}}/sign-out
Authorization: Bearer {{ana_token}}
HTTP 404

PUT {{base_url}}/api/org-units/users/{{dee_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{ben_id}}" }
HTTP 404

# A peer administrator, a tenant administrator, herself: visible, and
# not hers to manage. One unit administrator must not lock out another.
PUT {{base_url}}/api/org-units/users/{{fay_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{ben_id}}" }
HTTP 403

POST {{base_url}}/api/org-units/users/{{fay_id}}/sign-out
Authorization: Bearer {{ana_token}}
HTTP 403

PUT {{base_url}}/api/org-units/users/{{adm_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 1073741824 }
HTTP 403

PUT {{base_url}}/api/org-units/users/{{ana_id}}/quota
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "quota_bytes": 2147483648 }
HTTP 403

PUT {{base_url}}/api/org-units/users/{{ana_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{west_id}}" }
HTTP 403

# Moving people: within her units, never out of them.
PUT {{base_url}}/api/org-units/users/{{ben_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{west_id}}" }
HTTP 200
[Asserts]
jsonpath "$.org_unit_id" == "{{west_id}}"

PUT {{base_url}}/api/org-units/users/{{ben_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{eng_id}}" }
HTTP 404

PUT {{base_url}}/api/org-units/users/{{ben_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": null }
HTTP 403

PUT {{base_url}}/api/org-units/users/{{ben_id}}/unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{east_id}}" }
HTTP 200

# Turning an account off hands its files to a successor. Ana must name
# one — never herself, and only someone within her reach.
PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{ana_id}}" }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{dee_id}}" }
HTTP 404

# Still on after three refusals.
GET {{base_url}}/api/org-units/users?q=ou-ben
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.users[0].active" == true

PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{cho_id}}" }
HTTP 200
[Asserts]
jsonpath "$.active" == false

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-ben", "password": "OuBenPassword1!" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "AccountDeactivated"

# A successor makes no sense when turning an account back on.
PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": true, "successor_id": "{{cho_id}}" }
HTTP 400

PUT {{base_url}}/api/org-units/users/{{ben_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": true }
HTTP 200
[Asserts]
jsonpath "$.active" == true

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ou-ben", "password": "OuBenPassword1!" }
HTTP 200
[Captures]
ben_token: jsonpath "$.access_token"

# Sign-out takes effect on the very next request, not when the token
# would have expired.
GET {{base_url}}/api/auth/me
Authorization: Bearer {{cho_token}}
HTTP 200

POST {{base_url}}/api/org-units/users/{{cho_id}}/sign-out
Authorization: Bearer {{ana_token}}
HTTP 204

GET {{base_url}}/api/auth/me
Authorization: Bearer {{cho_token}}
HTTP 401

# Still not hers to read, after everything above.
GET {{base_url}}/api/files/{{cho_file}}
Authorization: Bearer {{ana_token}}
HTTP 404


# ── 8. Appointing administrators ─────────────────────────────────────

POST {{base_url}}/api/org-units/{{east_id}}/admins
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ben_id}}" }
HTTP 201
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].user_id" == "{{ben_id}}"

# Not someone she cannot see.
POST {{base_url}}/api/org-units/{{east_id}}/admins
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{dee_id}}" }
HTTP 404

# Ben now runs East and Boston, and only those.
GET {{base_url}}/api/org-units
Authorization: Bearer {{ben_token}}
HTTP 200
[Asserts]
jsonpath "$.units" count == 2
# East is the top of his reach: its parent is not his to see.
jsonpath "$.units[?(@.name=='ou-East')].parent_id" == null
jsonpath "$.units[?(@.name=='ou-East')].managed_from_above" == false
jsonpath "$.units[?(@.name=='ou-Boston')].parent_id" == "{{east_id}}"
# The cap set above him still binds what he sees.
jsonpath "$.units[?(@.name=='ou-East')].effective_max_quota_bytes" == 2147483648

GET {{base_url}}/api/org-units/{{west_id}}
Authorization: Bearer {{ben_token}}
HTTP 404

GET {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{ben_token}}
HTTP 404

# He manages cho and gus (Boston); ana, above him, is out of his sight.
GET {{base_url}}/api/org-units/users
Authorization: Bearer {{ben_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 3
body not contains "ou-ana"
jsonpath "$.users[?(@.id=='{{cho_id}}')].can_manage" == true
jsonpath "$.users[?(@.id=='{{ben_id}}')].can_manage" == false

PUT {{base_url}}/api/org-units/users/{{ana_id}}/active
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{cho_id}}" }
HTTP 404

# East's cap was set above him: he lives within it. Its default is his.
PATCH {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "max_quota_bytes": null }
HTTP 403

PATCH {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ben_token}}
Content-Type: application/json
{ "default_quota_bytes": 536870912 }
HTTP 200
[Asserts]
jsonpath "$.effective_default_quota_bytes" == 536870912
jsonpath "$.max_quota_bytes" == 2147483648

# Ana still manages ben: he administers a unit strictly below hers.
GET {{base_url}}/api/org-units/users?q=ou-ben
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.users[0].can_manage" == true
jsonpath "$.users[0].administers[0]" == "{{east_id}}"

# Removed, he is out on his next request — nothing is cached.
DELETE {{base_url}}/api/org-units/{{east_id}}/admins/{{ben_id}}
Authorization: Bearer {{ana_token}}
HTTP 204

DELETE {{base_url}}/api/org-units/{{east_id}}/admins/{{ben_id}}
Authorization: Bearer {{ana_token}}
HTTP 404

GET {{base_url}}/api/org-units
Authorization: Bearer {{ben_token}}
HTTP 403

GET {{base_url}}/api/org-units/access
Authorization: Bearer {{ben_token}}
HTTP 200
[Asserts]
jsonpath "$.can_manage" == false


# ── 9. Groups ────────────────────────────────────────────────────────

# A plain user still cannot manage groups at all.
GET {{base_url}}/api/groups
Authorization: Bearer {{dee_token}}
HTTP 403

POST {{base_url}}/api/groups
Authorization: Bearer {{dee_token}}
Content-Type: application/json
{ "name": "ou-rogue-team" }
HTTP 403

# A tenant-wide group, made by the tenant administrator.
POST {{base_url}}/api/groups
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ou-everyone" }
HTTP 201
[Captures]
all_group: jsonpath "$.id"
[Asserts]
jsonpath "$.org_unit_id" == null

# Ana's groups belong to one of her units.
POST {{base_url}}/api/groups
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-no-unit-team" }
HTTP 403

POST {{base_url}}/api/groups
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-eng-team", "org_unit_id": "{{eng_id}}" }
HTTP 404

POST {{base_url}}/api/groups
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-east-team", "org_unit_id": "{{east_id}}" }
HTTP 201
[Captures]
east_group: jsonpath "$.id"
[Asserts]
jsonpath "$.org_unit_id" == "{{east_id}}"
jsonpath "$.can_manage" == true

# The refused attempts left no group behind.
GET {{base_url}}/api/groups?q=ou-eng-team
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 0

# She lists her units' groups only; the tenant-wide one is not hers.
GET {{base_url}}/api/groups
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.items[0].id" == "{{east_group}}"
jsonpath "$.items[0].org_unit_id" == "{{east_id}}"

GET {{base_url}}/api/groups/{{all_group}}
Authorization: Bearer {{ana_token}}
HTTP 404

PATCH {{base_url}}/api/groups/{{all_group}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-captured" }
HTTP 404

DELETE {{base_url}}/api/groups/{{all_group}}
Authorization: Bearer {{ana_token}}
HTTP 404

POST {{base_url}}/api/groups/{{all_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ben_id}}" }
HTTP 404

GET {{base_url}}/api/groups/{{all_group}}/members
Authorization: Bearer {{ana_token}}
HTTP 404

# The tenant administrator sees both, each with its unit.
GET {{base_url}}/api/groups?q=ou-e
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 2
jsonpath "$.items[?(@.name=='ou-east-team')].org_unit_id" == "{{east_id}}"
jsonpath "$.items[?(@.name=='ou-everyone')].org_unit_id" == null

GET {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.group_count" == 1

# One unit's groups (the organization page's Groups tab): the unit's own
# only, not the ones below it. A unit outside her reach reads as unknown,
# for the filter as for everything else.
GET {{base_url}}/api/groups?org_unit_id={{east_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1
jsonpath "$.items[0].id" == "{{east_group}}"

GET {{base_url}}/api/groups?org_unit_id={{sales_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 0

GET {{base_url}}/api/groups?org_unit_id={{eng_id}}
Authorization: Bearer {{ana_token}}
HTTP 404

GET {{base_url}}/api/groups?org_unit_id={{east_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 1

GET {{base_url}}/api/groups?org_unit_id={{eng_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.total" == 0

# Members: people she manages. Never herself — membership can carry
# access to files — and nobody outside her reach.
POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ben_id}}" }
HTTP 201

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{cho_id}}" }
HTTP 201

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ana_id}}" }
HTTP 403

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{dee_id}}" }
HTTP 404

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{fay_id}}" }
HTTP 403

# Nesting a group she does not manage would pull its people in.
POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "group_id": "{{all_group}}" }
HTTP 404

GET {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2

GET {{base_url}}/api/groups/{{east_group}}/effective-members
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 2

DELETE {{base_url}}/api/groups/{{east_group}}/members/user/{{ben_id}}
Authorization: Bearer {{ana_token}}
HTTP 204

PATCH {{base_url}}/api/groups/{{east_group}}
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "name": "ou-east-crew" }
HTTP 200
[Asserts]
jsonpath "$.name" == "ou-east-crew"
jsonpath "$.org_unit_id" == "{{east_id}}"
jsonpath "$.member_count" == 1

# Moving a group: between her units, not out of them.
PUT {{base_url}}/api/groups/{{east_group}}/org-unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{boston_id}}" }
HTTP 200
[Asserts]
jsonpath "$.org_unit_id" == "{{boston_id}}"

PUT {{base_url}}/api/groups/{{east_group}}/org-unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{eng_id}}" }
HTTP 404

PUT {{base_url}}/api/groups/{{east_group}}/org-unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": null }
HTTP 403

PUT {{base_url}}/api/groups/{{all_group}}/org-unit
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "org_unit_id": "{{east_id}}" }
HTTP 404

# A unit that still holds a group is not empty.
GET {{base_url}}/api/org-units/{{boston_id}}
Authorization: Bearer {{ana_token}}
HTTP 200
[Asserts]
jsonpath "$.group_count" == 1

# The tenant administrator can make it tenant-wide, at which point it
# leaves ana's view; and attach it again.
PUT {{base_url}}/api/groups/{{east_group}}/org-unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": null }
HTTP 200
[Asserts]
jsonpath "$.org_unit_id" == null

GET {{base_url}}/api/groups/{{east_group}}
Authorization: Bearer {{ana_token}}
HTTP 404

PUT {{base_url}}/api/groups/{{east_group}}/org-unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{east_id}}" }
HTTP 200


# ── 9b. Accounts a unit administrator created wait for confirmation ──
#
# REGRESSION (found in the 0.1.0 security review): an account a unit
# administrator created had at once the same standing as one the
# organization knows. Until an organization administrator confirms it, a
# unit administrator cannot give it group membership, custody of someone's
# files, or a unit to administer. Each door is pinned on its own: the check
# is called per door (`OrgUnitService::require_confirmed`).
POST {{base_url}}/api/org-units/{{boston_id}}/users
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "username": "ou-ivy", "email": "ou-ivy@example.com" }
HTTP 201
[Captures]
ivy_id: jsonpath "$.id"

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ivy_id}}" }
HTTP 403

PUT {{base_url}}/api/org-units/users/{{cho_id}}/active
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{ivy_id}}" }
HTTP 403

POST {{base_url}}/api/org-units/{{boston_id}}/admins
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ivy_id}}" }
HTTP 403

# She cannot confirm it herself; someone who administers nothing cannot
# either.
POST {{base_url}}/api/org-units/users/{{ivy_id}}/confirm
Authorization: Bearer {{ana_token}}
HTTP 403

POST {{base_url}}/api/org-units/users/{{ivy_id}}/confirm
Authorization: Bearer {{dee_token}}
HTTP 403

# Taking someone out of their unit and back does not confirm them.
PUT {{base_url}}/api/org-units/users/{{ivy_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": null }
HTTP 200
[Asserts]
jsonpath "$.awaiting_confirmation" == true

PUT {{base_url}}/api/org-units/users/{{ivy_id}}/unit
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "org_unit_id": "{{boston_id}}" }
HTTP 200
[Asserts]
jsonpath "$.awaiting_confirmation" == true

# Confirmed by an organization administrator (twice changes nothing), the
# account is like any other she manages.
POST {{base_url}}/api/org-units/users/{{ivy_id}}/confirm
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.awaiting_confirmation" == false

POST {{base_url}}/api/org-units/users/{{ivy_id}}/confirm
Authorization: Bearer {{admin_token}}
HTTP 200

POST {{base_url}}/api/groups/{{east_group}}/members
Authorization: Bearer {{ana_token}}
Content-Type: application/json
{ "user_id": "{{ivy_id}}" }
HTTP 201

DELETE {{base_url}}/api/admin/users/{{ivy_id}}
Authorization: Bearer {{admin_token}}
HTTP 200


# ── 9c. Deleting the group; the share picker ──

DELETE {{base_url}}/api/groups/{{east_group}}
Authorization: Bearer {{ana_token}}
HTTP 204

# The share picker is unchanged: any internal user finds groups there.
GET {{base_url}}/api/groups/search?q=ou-every
Authorization: Bearer {{dee_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1


# ── Cleanup ──────────────────────────────────────────────────────────

DELETE {{base_url}}/api/groups/{{all_group}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/admin/users/{{gus_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{adm_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{fay_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{eli_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{dee_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{cho_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{ben_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

# Deleting the people emptied the units; deleting ana took her
# assignment with her.
GET {{base_url}}/api/org-units/{{sales_id}}/admins
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$" count == 1

DELETE {{base_url}}/api/admin/users/{{ana_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/org-units/{{boston_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/org-units/{{west_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/org-units/{{east_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/org-units/{{sales_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

DELETE {{base_url}}/api/org-units/{{eng_id}}
Authorization: Bearer {{admin_token}}
HTTP 204

GET {{base_url}}/api/org-units
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.units[?(@.name=='ou-Sales')]" not exists
