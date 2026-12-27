# =============================================================
# OxiNimbus — data protection (DLP) and sensitivity labels (M3 phase D)
# =============================================================
# An organization's administrator turns a policy on: labels, rules that
# find sensitive content, and what to do with files whose text cannot be
# read. Files the policy keeps inside the organization cannot go out by
# public link or to an external user, and cannot be read by either.
# Members are never affected.
#
# Pins, in order:
#   1. Off by default; admin-only; the body is closed; a bad policy is
#      refused with the reason; labels cannot be set while it is off.
#   2. On: every file is checked again; a file with a card number gets
#      the rule's label and may not leave; a file with no readable text
#      may not leave either (the default); a clean file may.
#   3. Doors: a link made before the policy now refuses its visitor; new
#      links and grants to outsiders are refused for the file and for a
#      folder holding it; the clean file still goes out.
#   4. A share visitor (no session) on a folder link made before the
#      policy: the blocked files are hidden from the listing, unreadable
#      by id, and the folder ZIP is refused; the clean file reads.
#   5. Labels by hand: raising one blocks, removing it lets out again;
#      an administrator's review overrides the rules for that content;
#      a label still on files cannot be dropped from the policy.
#   6. The organization's switch for unreadable files ("allow").
#   7. Off again: the old link works; the policy is put back to empty.
#
# Self-contained: own member and folder, removed at the end; the external
# guest it invites is removed too. The default tenant's policy is left off
# with no labels or rules, as it started.
#
# Fixtures are synthetic: `4111 1111 1111 1111` is the public Visa test
# number. Needs OXICLOUD_ENABLE_SEARCH=true (tests/common/server.env): the
# rules read the text content search extracts.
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
{ "username": "dlp-mia", "password": "DlpMiaPassword1!", "email": "dlp-mia@example.com", "role": "user" }
HTTP 201
[Captures]
mia_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "dlp-mia", "password": "DlpMiaPassword1!" }
HTTP 200
[Captures]
mia_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{mia_token}}
HTTP 200
[Captures]
mia_home: jsonpath "$[0].id"

POST {{base_url}}/api/folders
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "name": "dlp-share", "parent_id": "{{mia_home}}" }
HTTP 201
[Captures]
share_folder: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{mia_token}}
[MultipartFormData]
folder_id: {{share_folder}}
file: file,fixtures/dlp-card.txt; text/plain
HTTP 201
[Captures]
card_id: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{mia_token}}
[MultipartFormData]
folder_id: {{share_folder}}
file: file,fixtures/dlp-clean.txt; text/plain
HTTP 201
[Captures]
clean_id: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{mia_token}}
[MultipartFormData]
folder_id: {{share_folder}}
file: file,fixtures/dlp-opaque.bin; application/octet-stream
HTTP 201
[Captures]
opaque_id: jsonpath "$.id"

# Links made while the policy is off: one on the card file, one on the
# folder. Both are checked again once it is on.
POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{card_id}}", "item_type": "file" }
HTTP 201
[Captures]
card_link_id: jsonpath "$.id"
card_link: jsonpath "$.token"

POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{share_folder}}", "item_type": "folder" }
HTTP 201
[Captures]
folder_link_id: jsonpath "$.id"
folder_link: jsonpath "$.token"


# ─────────────────────────────────────────────────────────────
# 1 — Off by default, administrators only, closed body.
# ─────────────────────────────────────────────────────────────

# Off, nothing defined, and this server can check content (search on).
GET {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.available" == true
jsonpath "$.rescan_complete" == true
jsonpath "$.unreadable" == "block"
jsonpath "$.labels" count == 0
jsonpath "$.rules" count == 0

GET {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{mia_token}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 403

GET {{base_url}}/api/admin/tenant/dlp/findings
Authorization: Bearer {{mia_token}}
HTTP 403

# A misspelt field must not be dropped silently (it could be the switch).
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enable": true, "unreadable": "block", "labels": [], "rules": [] }
HTTP 422

# A rule that applies a label the policy does not define.
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "internal", "name": "Internal", "blocks_external": false } ],
  "rules": [ { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" } ]
}
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"

# A pattern that does not compile.
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "internal", "name": "Internal", "blocks_external": false } ],
  "rules": [ { "key": "bad", "name": "Bad", "detector": "pattern", "pattern": "(unclosed", "label": "internal" } ]
}
HTTP 400
[Asserts]
jsonpath "$.error_type" == "InvalidInput"

# Nothing above was stored.
GET {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.labels" count == 0

# Off: a file reads as free to leave, and labels come with the policy.
GET {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
HTTP 200
[Asserts]
jsonpath "$.dlp_enabled" == false
jsonpath "$.may_leave" == true

PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": "confidential" }
HTTP 409


# ─────────────────────────────────────────────────────────────
# 2 — On. Unreadable files: block (the default).
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [
    { "key": "internal", "name": "Internal", "blocks_external": false },
    { "key": "confidential", "name": "Confidential", "blocks_external": true }
  ],
  "rules": [
    { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" }
  ]
}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.labels" count == 2
jsonpath "$.rules[0].min_matches" == 1
[Captures]
version_on: jsonpath "$.version"

# The existing files are checked again in the background; until a file
# is, it may not leave. The re-check finishes...
GET {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.rescan_complete" == true

# ...and each file gets its verdict (a file never extracted before is
# queued for extraction first, so it may come a little later).
GET {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.dlp_enabled" == true
jsonpath "$.scanned" == true
jsonpath "$.rule_label" == "confidential"
jsonpath "$.effective_label" == "confidential"
jsonpath "$.may_leave" == false
jsonpath "$.reason" == "matched_rule"

GET {{base_url}}/api/files/{{clean_id}}/label
Authorization: Bearer {{mia_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.rule_label" == null
jsonpath "$.may_leave" == true

# No text to check: kept in, by default.
GET {{base_url}}/api/files/{{opaque_id}}/label
Authorization: Bearer {{mia_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == false
jsonpath "$.reason" == "unreadable"

# The findings list the card file with counts, never the matched text.
GET {{base_url}}/api/admin/tenant/dlp/findings?label=confidential
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
# (Hurl 8 unwraps a filter with one match; none is "not exists".)
jsonpath "$.items[?(@.file_id == '{{card_id}}')].rule_label" == "confidential"
jsonpath "$.items[?(@.file_id == '{{card_id}}')].matches.cards" == 1
jsonpath "$.items[?(@.file_id == '{{clean_id}}')].file_id" not exists
body not contains "4111"

GET {{base_url}}/api/admin/tenant/dlp/findings?limit=0
Authorization: Bearer {{admin_token}}
HTTP 400


# ─────────────────────────────────────────────────────────────
# 3 — The doors out.
# ─────────────────────────────────────────────────────────────

# The link made before the policy: its visitor is refused at the door.
GET {{base_url}}/api/s/{{card_link}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

# New links: refused for the file, and for the folder that holds it...
POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{card_id}}", "item_type": "file" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{share_folder}}", "item_type": "folder" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

# ...and the old link on the card file may be narrowed but not opened
# wider. A change to a link used to skip this check, so its owner could go
# on adding downloads to a link that could no longer be made.
PUT {{base_url}}/api/shares/{{card_link_id}}
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "max_downloads": 5 }
HTTP 200

PUT {{base_url}}/api/shares/{{card_link_id}}
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "max_downloads": 6 }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

# ...but the clean file goes out.
POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{clean_id}}", "item_type": "file" }
HTTP 201
[Captures]
clean_link_id: jsonpath "$.id"
clean_link: jsonpath "$.token"

GET {{base_url}}/api/s/{{clean_link}}
HTTP 200

# A guest from outside the organization: the card file and its folder
# are refused, the clean file is granted.
POST {{base_url}}/api/grants
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "subject": { "type": "email", "email": "dlp-guest@example.com" }, "resource": { "type": "file", "id": "{{card_id}}" }, "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

POST {{base_url}}/api/grants
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "subject": { "type": "email", "email": "dlp-guest@example.com" }, "resource": { "type": "folder", "id": "{{share_folder}}" }, "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

POST {{base_url}}/api/grants
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "subject": { "type": "email", "email": "dlp-guest@example.com" }, "resource": { "type": "file", "id": "{{clean_id}}" }, "role": "viewer" }
HTTP 201
[Captures]
guest_id: jsonpath "$.grants[0].subject.id"

# Members are not affected: the owner reads the card file as before.
GET {{base_url}}/api/files/{{card_id}}
Authorization: Bearer {{mia_token}}
HTTP 200


# ─────────────────────────────────────────────────────────────
# 4 — A share visitor with no session, on the folder link made before
#     the policy. The cookie jar holds the last login's cookies (mia's);
#     ending her session clears them, leaving only the share ring. The
#     admin keeps using a bearer token, which no cookie carries.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/auth/logout
Authorization: Bearer {{mia_token}}
HTTP 200

# A folder link lands (only file links are refused at the door: a folder
# may hold files that can go out), and hands over the ring.
GET {{base_url}}/api/s/{{folder_link}}
HTTP 200

# CANARY: a share visitor, not a user. Everything below depends on it.
GET {{base_url}}/api/auth/me
HTTP 403

# The listing shows only what may leave.
GET {{base_url}}/api/folders/{{share_folder}}/resources
HTTP 200
[Asserts]
jsonpath "$.items" count == 1
jsonpath "$.items[0].resource.id" == "{{clean_id}}"

# By id: the kept files are not there for the visitor (404, as for any
# file outside the link); the clean one reads.
# (`GET /api/files/{id}` is the download.)
GET {{base_url}}/api/files/{{card_id}}
HTTP 404

GET {{base_url}}/api/files/{{card_id}}/metadata
HTTP 404

GET {{base_url}}/api/files/{{opaque_id}}
HTTP 404

GET {{base_url}}/api/files/{{clean_id}}
HTTP 200
[Asserts]
body contains "Picnic menu"

GET {{base_url}}/api/files/{{clean_id}}/metadata
HTTP 200

# The whole folder as a ZIP would carry the card file: refused.
GET {{base_url}}/api/folders/{{share_folder}}/download
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

# Mia signs back in.
POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "dlp-mia", "password": "DlpMiaPassword1!" }
HTTP 200
[Captures]
mia_token: jsonpath "$.access_token"


# ─────────────────────────────────────────────────────────────
# 5 — Labels by hand.
# ─────────────────────────────────────────────────────────────

# A label that is not the policy's.
PUT {{base_url}}/api/files/{{clean_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": "secret" }
HTTP 400

# Raising one: the clean file's link stops working at once.
PUT {{base_url}}/api/files/{{clean_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": "confidential" }
HTTP 200
[Asserts]
jsonpath "$.label" == "confidential"
jsonpath "$.effective_label" == "confidential"
jsonpath "$.may_leave" == false
jsonpath "$.reason" == "labelled"

GET {{base_url}}/api/s/{{clean_link}}
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

# Only an administrator records a review.
PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": "internal", "review": true }
HTTP 403

# A person's label never lowers what a rule found: "internal" by hand on
# the card file leaves it confidential.
PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": "internal" }
HTTP 200
[Asserts]
jsonpath "$.effective_label" == "confidential"
jsonpath "$.may_leave" == false

# A label still on files cannot be dropped from the policy.
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "confidential", "name": "Confidential", "blocks_external": true } ],
  "rules": [ { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" } ]
}
HTTP 409

# Removing the labels (the owner may: owners hold manage rights).
PUT {{base_url}}/api/files/{{clean_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": null }
HTTP 200
[Asserts]
jsonpath "$.label" == null
jsonpath "$.may_leave" == true

PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "label": null }
HTTP 200

GET {{base_url}}/api/s/{{clean_link}}
HTTP 200

# An administrator's review of this exact content overrides the rules:
# the card file's old link lands again (a false positive cleared).
PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "label": "internal", "review": true }
HTTP 200
[Asserts]
jsonpath "$.reviewed" == true
jsonpath "$.effective_label" == "internal"
jsonpath "$.may_leave" == true

GET {{base_url}}/api/s/{{card_link}}
HTTP 200

# The review withdrawn: kept in again.
PUT {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "label": null, "review": true }
HTTP 200
[Asserts]
jsonpath "$.reviewed" == false
jsonpath "$.may_leave" == false

GET {{base_url}}/api/s/{{card_link}}
HTTP 403


# ─────────────────────────────────────────────────────────────
# 6 — The organization lets unreadable files out. A new version: every
#     file is checked again.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "allow",
  "labels": [
    { "key": "internal", "name": "Internal", "blocks_external": false },
    { "key": "confidential", "name": "Confidential", "blocks_external": true }
  ],
  "rules": [
    { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" }
  ]
}
HTTP 200
[Asserts]
jsonpath "$.unreadable" == "allow"
jsonpath "$.version" > {{version_on}}

GET {{base_url}}/api/files/{{opaque_id}}/label
Authorization: Bearer {{mia_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == true

# The card file stays in under the new version too.
GET {{base_url}}/api/files/{{card_id}}/label
Authorization: Bearer {{mia_token}}
[Options]
retry: 40
retry-interval: 500
HTTP 200
[Asserts]
jsonpath "$.scanned" == true
jsonpath "$.may_leave" == false


# ─────────────────────────────────────────────────────────────
# 7 — Off again: nothing is refused. Then put the policy back to empty.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/dlp
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.labels" count == 0

GET {{base_url}}/api/s/{{card_link}}
HTTP 200

POST {{base_url}}/api/shares
Authorization: Bearer {{mia_token}}
Content-Type: application/json
{ "item_id": "{{card_id}}", "item_type": "file" }
HTTP 201
[Captures]
card_link2_id: jsonpath "$.id"


# Cleanup.
DELETE {{base_url}}/api/shares/{{card_link2_id}}
Authorization: Bearer {{mia_token}}
HTTP 204

DELETE {{base_url}}/api/shares/{{card_link_id}}
Authorization: Bearer {{mia_token}}
HTTP 204

DELETE {{base_url}}/api/shares/{{folder_link_id}}
Authorization: Bearer {{mia_token}}
HTTP 204

DELETE {{base_url}}/api/shares/{{clean_link_id}}
Authorization: Bearer {{mia_token}}
HTTP 204

DELETE {{base_url}}/api/admin/users/{{guest_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{mia_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
