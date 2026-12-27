# =============================================================
# OxiCloud — changing a public link after the rules changed
# =============================================================
# A link may be made only by someone who may share the item, and only
# where links are allowed. `PUT /api/shares/{id}` used to ask neither
# question: a link that had ended, or was full, could be opened again on
# a drive that now forbids links, and by a person who had since lost the
# item. It checked the password and the longest end date alone, and those
# only when the request happened to mention them.
#
# The rule since: a change that opens the link WIDER (a later end date, no
# password, a higher or removed limit) needs all that a new link needs
# (`ShareService::require_link_allowed`). A change that only narrows it
# skips that gate and meets the password and end-date rules only in what
# it sets, so the link's creator can narrow a link that could no longer be
# made: refusing that would keep the wider link. Which change is which is
# decided in `UpdateShareDto::widens` and unit-tested there; this file pins
# that the rules are asked, at the door. The data protection rule is
# pinned in dlp.hurl, where a policy is set up.
#
#   A. The drive forbids public links, then sharing as a whole.
#   B. The drive wants a password, and an end date within days.
#   C. An upload-only link on such a drive.
#   D. The link's creator is no longer a member of the drive.
#   E. The organization has links, or upload-only links, switched off.
#
# Audit reasons behind the refusals: `share.rejected` with
# forbid_public_links, forbid_sharing, tenant_links_disabled or
# tenant_drops_disabled;
# `drive.public_link_refused` with password_required or expiry_over_cap;
# `authz.denied` for D.
#
# Self-contained: its own users and its own shared drive. E changes the
# default organization's link policy and puts it back.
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
{ "username": "lch_owner", "password": "LchOwnerPassword1!", "email": "lch_owner@example.com", "role": "user" }

HTTP 201
[Captures]
owner_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "lch_former", "password": "LchFormerPassword1!", "email": "lch_former@example.com", "role": "user" }

HTTP 201
[Captures]
former_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "lch_owner", "password": "LchOwnerPassword1!" }

HTTP 200
[Captures]
owner_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "lch_former", "password": "LchFormerPassword1!" }

HTTP 200
[Captures]
former_token: jsonpath "$.access_token"

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "lch-drive", "owner": { "type": "user", "id": "{{owner_id}}" } }

HTTP 201
[Captures]
drive_id: jsonpath "$.id"
root_id: jsonpath "$.root_folder_id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{owner_token}}
[MultipartFormData]
folder_id: {{root_id}}
file: file,fixtures/hello.txt; text/plain

HTTP 201
[Captures]
file_id: jsonpath "$.id"


# ── A. The drive forbids links ───────────────────────────────
# Two links from before the rule: one that has ended, and one with a
# password, a cap and an end date far away.
POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "expires_at": 1000000000 }

HTTP 201
[Captures]
ended_id: jsonpath "$.id"
ended_token: jsonpath "$.token"

POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "max_downloads": 3, "password": "lch-password-one-1!", "expires_at": 33000000000 }

HTTP 201
[Captures]
live_id: jsonpath "$.id"

GET {{base_url}}/api/s/{{ended_token}}

HTTP 410

# A date before 1970 has ended too: stored as sent, it was read back as
# one in the far future, and the link was open.
POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "expires_at": -1 }

HTTP 201
[Captures]
sixties_id: jsonpath "$.id"
sixties_token: jsonpath "$.token"

GET {{base_url}}/api/s/{{sixties_token}}

HTTP 410

DELETE {{base_url}}/api/shares/{{sixties_id}}
Authorization: Bearer {{owner_token}}

HTTP 204

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_public_links": true }

HTTP 200

# Control: a new link is refused here.
POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file" }

HTTP 405

# So the ended one can't come back...
PUT {{base_url}}/api/shares/{{ended_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405
[Asserts]
jsonpath "$.message" contains "public links"

GET {{base_url}}/api/s/{{ended_token}}

HTTP 410

# Nor by a date before 1970: that is an earlier end, so it is let through.
PUT {{base_url}}/api/shares/{{ended_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": -1 }

HTTP 200

GET {{base_url}}/api/s/{{ended_token}}

HTTP 410

# ...and the live one can't be opened any wider, control by control.
PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000001 }

HTTP 405

PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 4 }

HTTP 405

PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": null }

HTTP 405

PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "password": "" }

HTTP 405

# One widening part refuses the whole change, the narrowing part included.
PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 1, "password": "" }

HTTP 405

GET {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}

HTTP 200
[Asserts]
jsonpath "$.max_downloads" == 3
jsonpath "$.has_password" == true
jsonpath "$.expires_at" startsWith "3015-"

# Narrowing it still works: fewer downloads, an earlier end, another
# password.
PUT {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 2, "expires_at": 32000000000, "password": "lch-password-two-2!" }

HTTP 200
[Asserts]
jsonpath "$.max_downloads" == 2
jsonpath "$.has_password" == true
jsonpath "$.expires_at" startsWith "2984-"

# `forbid_sharing` covers links too, on its own.
PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_public_links": false, "forbid_sharing": true }

HTTP 200

PUT {{base_url}}/api/shares/{{ended_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405

# With both rules off, the same change is allowed and opens the link.
PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_sharing": false }

HTTP 200

PUT {{base_url}}/api/shares/{{ended_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 200

GET {{base_url}}/api/s/{{ended_token}}

HTTP 200

DELETE {{base_url}}/api/shares/{{ended_id}}
Authorization: Bearer {{owner_token}}

HTTP 204

DELETE {{base_url}}/api/shares/{{live_id}}
Authorization: Bearer {{owner_token}}

HTTP 204


# ── B. A password, and an end date within days ───────────────
# The two rules were checked against what the request mentions, so an old
# link that breaks one was opened wider by not mentioning it.
POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "expires_at": 1000000000 }

HTTP 201
[Captures]
bare_id: jsonpath "$.id"
bare_token: jsonpath "$.token"

POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "max_downloads": 1 }

HTTP 201
[Captures]
endless_id: jsonpath "$.id"

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "require_public_link_password": true }

HTTP 200

PUT {{base_url}}/api/shares/{{bare_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405
[Asserts]
jsonpath "$.message" contains "password"

GET {{base_url}}/api/s/{{bare_token}}

HTTP 410

# Narrowing a link that breaks the rule does not need the password first.
PUT {{base_url}}/api/shares/{{bare_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 999999999 }

HTTP 200

# With a password in the same change it is what a new link would be.
PUT {{base_url}}/api/shares/{{bare_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000, "password": "lch-password-one-1!" }

HTTP 200
[Asserts]
jsonpath "$.has_password" == true

GET {{base_url}}/api/s/{{bare_token}}

HTTP 401

# And from then on the password it has counts, mentioned or not.
PUT {{base_url}}/api/shares/{{bare_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000001 }

HTTP 200

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "require_public_link_password": false, "max_public_link_days": 7 }

HTTP 200

# This one never ends, longer than any cap: no more downloads through it.
PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 50 }

HTTP 405
[Asserts]
jsonpath "$.message" contains "7 days"

# An end date is held to the cap even where it narrows the link.
PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405
[Asserts]
jsonpath "$.message" contains "7 days"

# With an end date inside the cap (long past, so that no clock arithmetic
# is needed here) the same change goes through.
PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 50, "expires_at": 1000000000 }

HTTP 200
[Asserts]
jsonpath "$.max_downloads" == 50

# And from then on the end date it has counts, mentioned or not.
PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 60 }

HTTP 200

# A date the database can't hold means "ended" too. It was an error, and
# one raised after the rest of the change had been stored.
PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 70, "expires_at": -300000000000 }

HTTP 200
[Asserts]
jsonpath "$.max_downloads" == 70
jsonpath "$.expires_at" == "1970-01-01T00:00:00Z"

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "max_public_link_days": null }

HTTP 200


# ── C. An upload-only link ───────────────────────────────────
# Its end date and limits are stored apart from a read link's.
POST {{base_url}}/api/shares
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "item_id": "{{root_id}}", "item_type": "folder", "permission": "upload_only", "max_file_bytes": 40, "max_total_bytes": 100, "max_files": 2, "expires_at": 1000000000 }

HTTP 201
[Captures]
drop_id: jsonpath "$.id"
drop_token: jsonpath "$.token"

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_public_links": true }

HTTP 200

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_files": 3 }

HTTP 405

GET {{base_url}}/api/s/{{drop_token}}

HTTP 410

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_file_bytes": 30, "max_total_bytes": 60, "max_files": 1 }

HTTP 200
[Asserts]
jsonpath "$.upload.max_file_bytes" == 30
jsonpath "$.upload.max_total_bytes" == 60
jsonpath "$.upload.max_files" == 1

PATCH {{base_url}}/api/drives/{{drive_id}}/policies
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "forbid_public_links": false }

HTTP 200

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000, "max_files": 3 }

HTTP 200
[Asserts]
jsonpath "$.upload.max_files" == 3

GET {{base_url}}/api/s/{{drop_token}}

HTTP 200


# ── D. The creator is no longer a member ─────────────────────
# A co-owner of the drive makes a link that has ended and one that is
# open, and is then taken off the drive.
POST {{base_url}}/api/drives/{{drive_id}}/members
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{former_id}}" }, "role": "owner" }

HTTP 201

POST {{base_url}}/api/shares
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "expires_at": 1000000000 }

HTTP 201
[Captures]
former_ended_id: jsonpath "$.id"
former_ended_token: jsonpath "$.token"

POST {{base_url}}/api/shares
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file", "max_downloads": 3 }

HTTP 201
[Captures]
former_live_id: jsonpath "$.id"

# As a viewer they see the file and may not share it: 403.
PATCH {{base_url}}/api/drives/{{drive_id}}/members/user/{{former_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "role": "viewer" }

HTTP 200

PUT {{base_url}}/api/shares/{{former_live_id}}
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "max_downloads": null }

HTTP 403

DELETE {{base_url}}/api/drives/{{drive_id}}/members/user/{{former_id}}
Authorization: Bearer {{owner_token}}

HTTP 204

# Control: the file is gone for them, and so is making a link to it.
GET {{base_url}}/api/files/{{file_id}}
Authorization: Bearer {{former_token}}

HTTP 404

POST {{base_url}}/api/shares
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "item_id": "{{file_id}}", "item_type": "file" }

HTTP 404

# Their ended link is no way back in, and the open one gives no more.
PUT {{base_url}}/api/shares/{{former_ended_id}}
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 404

GET {{base_url}}/api/s/{{former_ended_token}}

HTTP 410

PUT {{base_url}}/api/shares/{{former_live_id}}
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "max_downloads": null }

HTTP 404

# They may still narrow or delete what they made.
PUT {{base_url}}/api/shares/{{former_live_id}}
Authorization: Bearer {{former_token}}
Content-Type: application/json
{ "max_downloads": 1 }

HTTP 200
[Asserts]
jsonpath "$.max_downloads" == 1

DELETE {{base_url}}/api/shares/{{former_live_id}}
Authorization: Bearer {{former_token}}

HTTP 204

DELETE {{base_url}}/api/shares/{{former_ended_id}}
Authorization: Bearer {{former_token}}

HTTP 204


# ── E. Links switched off for the organization ───────────────
PUT {{base_url}}/api/admin/tenant/link-policy
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "links_enabled": false, "drops_enabled": true, "require_password": false }

HTTP 200

PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 405

PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_downloads": 5 }

HTTP 200

# Links on, upload-only links off: that one is the upload-only link's.
PUT {{base_url}}/api/admin/tenant/link-policy
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "links_enabled": true, "drops_enabled": false, "require_password": false }

HTTP 200

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_files": 4 }

HTTP 405
[Asserts]
jsonpath "$.message" contains "Upload-only links"

PUT {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "max_files": 2 }

HTTP 200

PUT {{base_url}}/api/admin/tenant/link-policy
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "links_enabled": true, "drops_enabled": true, "require_password": false, "max_expiry_days": null }

HTTP 200

PUT {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}
Content-Type: application/json
{ "expires_at": 33000000000 }

HTTP 200


# ── Teardown ─────────────────────────────────────────────────
DELETE {{base_url}}/api/shares/{{endless_id}}
Authorization: Bearer {{owner_token}}

HTTP 204

DELETE {{base_url}}/api/shares/{{bare_id}}
Authorization: Bearer {{owner_token}}

HTTP 204

DELETE {{base_url}}/api/shares/{{drop_id}}
Authorization: Bearer {{owner_token}}

HTTP 204
