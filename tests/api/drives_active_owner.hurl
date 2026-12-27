# =============================================================
# OxiCloud — a shared drive always keeps an ACTIVE owner
# =============================================================
# docs/architecture/owner-departure.md § What an active owner is.
#
# Regression pins. Each door that can take an owner off a drive asked its
# own version of "is there another one", and each counted something that
# cannot manage a drive: a deactivated account, a group with nobody active
# in it, an id that names nobody. Deactivating or deleting an account
# looked only at drives it owned in its own name, not through a group. The
# drive was then left with no one to manage it but a server administrator.
# Now one rule (`drive_owners.rs`) answers for all of them.
#
# Two owners leaving at the same moment is pinned by the integration tests
# in owner_departure_pg_repository.rs.
#
# Own users, groups and drives, deleted at the end.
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
{ "username": "ao-amy", "password": "AoAmyPassword1!", "email": "ao-amy@example.com", "role": "user" }

HTTP 201
[Captures]
amy_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ao-ben", "password": "AoBenPassword1!", "email": "ao-ben@example.com", "role": "user" }

HTTP 201
[Captures]
ben_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ao-cat", "password": "AoCatPassword1!", "email": "ao-cat@example.com", "role": "user" }

HTTP 201
[Captures]
cat_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ao-dan", "password": "AoDanPassword1!", "email": "ao-dan@example.com", "role": "user" }

HTTP 201
[Captures]
dan_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ao-sue", "password": "AoSuePassword1!", "email": "ao-sue@example.com", "role": "user" }

HTTP 201
[Captures]
sue_id: jsonpath "$.user.id"

# ── a deactivated co-owner does not make up for the last active one ──
# ben stays listed as an owner of the drive after he is switched off.
POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ao-members", "owner": { "type": "user", "id": "{{amy_id}}" } }

HTTP 201
[Captures]
d1: jsonpath "$.id"

POST {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ben_id}}" }, "role": "owner" }

HTTP 201

PUT {{base_url}}/api/admin/users/{{ben_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": false }

HTTP 200

DELETE {{base_url}}/api/admin/drives/{{d1}}/members/user/{{amy_id}}
Authorization: Bearer {{admin_token}}

HTTP 400

PATCH {{base_url}}/api/admin/drives/{{d1}}/members/user/{{amy_id}}
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "role": "editor" }

HTTP 400

# Refused means unchanged: the write is rolled back, not only reported.
GET {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$" count == 2
jsonpath "$[?(@.subject.id=='{{amy_id}}')].role" == "owner"
jsonpath "$[?(@.subject.id=='{{ben_id}}')].role" == "owner"

# Nor does an id that names nobody, or a group with nobody in it.
POST {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "00000000-0000-4000-8000-0000000000ab" }, "role": "owner" }

HTTP 201

POST {{base_url}}/api/groups
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ao-empty" }

HTTP 201
[Captures]
g_empty: jsonpath "$.id"

POST {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "subject": { "type": "group", "id": "{{g_empty}}" }, "role": "owner" }

HTTP 201

DELETE {{base_url}}/api/admin/drives/{{d1}}/members/user/{{amy_id}}
Authorization: Bearer {{admin_token}}

HTTP 400

# The one who is switched off can go: amy remains.
DELETE {{base_url}}/api/admin/drives/{{d1}}/members/user/{{ben_id}}
Authorization: Bearer {{admin_token}}

HTTP 204

# Back on, ben counts again, and amy can hand over to him.
POST {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ben_id}}" }, "role": "owner" }

HTTP 201

PUT {{base_url}}/api/admin/users/{{ben_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": true }

HTTP 200

DELETE {{base_url}}/api/admin/drives/{{d1}}/members/user/{{amy_id}}
Authorization: Bearer {{admin_token}}

HTTP 204

GET {{base_url}}/api/admin/drives/{{d1}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$[?(@.subject.id=='{{ben_id}}')].role" == "owner"
jsonpath "$[?(@.subject.id=='{{amy_id}}')]" not exists

# ── a new drive starts with an active owner ───────────────────
PUT {{base_url}}/api/admin/users/{{dan_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": false }

HTTP 200

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ao-refused", "owner": { "type": "user", "id": "{{dan_id}}" } }

HTTP 400

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ao-refused", "owner": { "type": "user", "id": "00000000-0000-4000-8000-0000000000ab" } }

HTTP 400

PUT {{base_url}}/api/admin/users/{{dan_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": true }

HTTP 200

# ── owner through a group: deactivation gives custody ─────────
# amy owns the drive only as the one member of its owner group, one level
# down.
POST {{base_url}}/api/groups
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ao-inner" }

HTTP 201
[Captures]
g_inner: jsonpath "$.id"

POST {{base_url}}/api/groups/{{g_inner}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "user_id": "{{amy_id}}" }

HTTP 201

POST {{base_url}}/api/groups
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "name": "ao-outer" }

HTTP 201
[Captures]
g_outer: jsonpath "$.id"

POST {{base_url}}/api/groups/{{g_outer}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "group_id": "{{g_inner}}" }

HTTP 201

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ao-by-group", "owner": { "type": "group", "id": "{{g_outer}}" } }

HTTP 201
[Captures]
d2: jsonpath "$.id"

PUT {{base_url}}/api/admin/users/{{amy_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{sue_id}}" }

HTTP 200

GET {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$[?(@.subject.id=='{{sue_id}}')].role" == "owner"
jsonpath "$[?(@.subject.id=='{{g_outer}}')].role" == "owner"

# Reactivation takes it back, as for a drive owned in one's own name.
PUT {{base_url}}/api/admin/users/{{amy_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": true }

HTTP 200

GET {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[?(@.subject.id=='{{g_outer}}')].role" == "owner"

# With another active member nobody has to step in.
POST {{base_url}}/api/groups/{{g_outer}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "user_id": "{{cat_id}}" }

HTTP 201

PUT {{base_url}}/api/admin/users/{{amy_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": false, "successor_id": "{{sue_id}}" }

HTTP 200

GET {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$" count == 1

# ── groups: the last ACTIVE member stays, and so does the group ──
# amy (switched off) would still be in it, so the rule that a group is
# never emptied does not see this.
DELETE {{base_url}}/api/groups/{{g_outer}}/members/user/{{cat_id}}
Authorization: Bearer {{admin_token}}

HTTP 409

GET {{base_url}}/api/groups/{{g_outer}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$[*].id" contains "{{cat_id}}"

# A second owner row changes nothing while its account is switched off:
# the group can be neither thinned out nor deleted.
POST {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{dan_id}}" }, "role": "owner" }

HTTP 201

PUT {{base_url}}/api/admin/users/{{dan_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": false }

HTTP 200

DELETE {{base_url}}/api/groups/{{g_outer}}/members/user/{{cat_id}}
Authorization: Bearer {{admin_token}}

HTTP 409

DELETE {{base_url}}/api/groups/{{g_outer}}
Authorization: Bearer {{admin_token}}

HTTP 409

GET {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$" count == 2

# With dan back on, both go through.
PUT {{base_url}}/api/admin/users/{{dan_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": true }

HTTP 200

DELETE {{base_url}}/api/groups/{{g_outer}}/members/user/{{cat_id}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/groups/{{g_outer}}
Authorization: Bearer {{admin_token}}

HTTP 204

GET {{base_url}}/api/admin/drives/{{d2}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].subject.id" == "{{dan_id}}"

# ── owner through a group: the account is deleted ─────────────
# The successor becomes an owner for good.
PUT {{base_url}}/api/admin/users/{{amy_id}}/active
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "active": true }

HTTP 200

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ao-by-group-2", "owner": { "type": "group", "id": "{{g_inner}}" } }

HTTP 201
[Captures]
d3: jsonpath "$.id"

DELETE {{base_url}}/api/admin/users/{{amy_id}}?successor_id={{sue_id}}
Authorization: Bearer {{admin_token}}

HTTP 200

GET {{base_url}}/api/admin/drives/{{d3}}/members
Authorization: Bearer {{admin_token}}

HTTP 200
[Asserts]
jsonpath "$[?(@.subject.id=='{{sue_id}}')].role" == "owner"

# ── cleanup ──────────────────────────────────────────────────
DELETE {{base_url}}/api/groups/{{g_inner}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/groups/{{g_empty}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/admin/drives/{{d1}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/admin/drives/{{d2}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/admin/drives/{{d3}}
Authorization: Bearer {{admin_token}}

HTTP 204

DELETE {{base_url}}/api/admin/users/{{ben_id}}
Authorization: Bearer {{admin_token}}

HTTP 200

DELETE {{base_url}}/api/admin/users/{{cat_id}}
Authorization: Bearer {{admin_token}}

HTTP 200

DELETE {{base_url}}/api/admin/users/{{dan_id}}
Authorization: Bearer {{admin_token}}

HTTP 200

DELETE {{base_url}}/api/admin/users/{{sue_id}}
Authorization: Bearer {{admin_token}}

HTTP 200
