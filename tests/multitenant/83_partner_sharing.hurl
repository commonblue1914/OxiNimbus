# =============================================================
# OxiNimbus multi-tenant — sharing with partner organizations (M4)
# =============================================================
# Two organizations on one server become partners and share a file and a
# folder through Open Cloud Mesh, exactly as two separate servers would:
# the server calls itself on the partner's hostname. A third organization
# (L) is nobody's partner and gets nothing, with or without ids.
#
# run.sh starts the server with OXICLOUD_ENABLE_OCM=true and a public
# address on `{{ocm_port}}`, so an organization's address for partners is
# `<its hostname>:{{ocm_port}}`. It then checks that every row carries its
# own organization, that no secret is stored in clear, and the audit
# lines, and hands two live shares to 84_partner_door.hurl.
#
#   1. nothing works before an administrator has set it up;
#   2. the partner list is each organization's own;
#   3. a person is reached by invitation only;
#   4. sharing: a view-only file and an editable folder, through either
#      grant door, and never past the drive's own sharing policies;
#   5. the recipient accepts, reads, adds and changes;
#   6. nobody else sees or opens any of it;
#   7. taking it back works at once: role, share, partner. What a share
#      allows is the sender's to say on every request (the recipient's
#      copy is a hint that follows), and sharing again after removing is
#      a new share that the recipient hears of;
#   8. one person switched off by an administrator stays off, whatever
#      invitations are exchanged, until the administrator says otherwise;
#   9. a contact taken off the list keeps what was shared with them, and
#      gets nothing new before a new invitation.
# =============================================================

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordA1!" }
HTTP 200
[Captures]
a_admin: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordB1!" }
HTTP 200
[Captures]
b_admin: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{l_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordL1!" }
HTTP 200
[Captures]
l_admin: jsonpath "$.access_token"

# Two members in each of A and B: the one who shares or receives, and a
# colleague who must not inherit any of it.
POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "username": "ps-ada", "password": "PartnerAdaPassA1!", "email": "ps-ada@a.test", "role": "user" }
HTTP 201
[Captures]
a_ada_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "username": "ps-eve", "password": "PartnerEvePassA1!", "email": "ps-eve@a.test", "role": "user" }
HTTP 201
[Captures]
a_eve_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "username": "ps-bo", "password": "PartnerBoPassB1!", "email": "ps-bo@b.test", "role": "user" }
HTTP 201
[Captures]
b_bo_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "username": "ps-ben", "password": "PartnerBenPassB1!", "email": "ps-ben@b.test", "role": "user" }
HTTP 201

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "ps-ada", "password": "PartnerAdaPassA1!" }
HTTP 200
[Captures]
a_ada: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "ps-eve", "password": "PartnerEvePassA1!" }
HTTP 200
[Captures]
a_eve: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "ps-bo", "password": "PartnerBoPassB1!" }
HTTP 200
[Captures]
b_bo: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "ps-ben", "password": "PartnerBenPassB1!" }
HTTP 200
[Captures]
b_ben: jsonpath "$.access_token"


# ── 1. Before anyone set it up ────────────────────────────────

# The switch is on for the server, and published.
GET {{base_url}}/api/config
Host: {{a_host}}
HTTP 200
[Asserts]
jsonpath "$.features.partner_sharing" == true

# An organization that has not chosen its address does not describe
# itself to anyone.
GET {{base_url}}/.well-known/ocm
Host: {{a_host}}
HTTP 404

GET {{base_url}}/ocm-provider
Host: {{a_host}}
HTTP 404

GET {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.own_host" == null
jsonpath "$.own_host_choices[*]" contains "{{a_host}}"
jsonpath "$.opencloud_entry" == null
jsonpath "$.partners" count == 0

# The partner list is administration: a member neither reads nor changes it.
GET {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 403

POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "host": "{{b_host}}:{{ocm_port}}" }
HTTP 403

# A member has nobody to invite yet.
GET {{base_url}}/api/partners
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 0


# ── 2. Each organization's own address and partner list ───────

# An organization answers to its own hostnames only.
PUT {{base_url}}/api/admin/tenant/partners/address
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "hostname": "{{b_host}}" }
HTTP 400

PUT {{base_url}}/api/admin/tenant/partners/address
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "hostname": "{{a_host}}" }
HTTP 200
[Asserts]
jsonpath "$.own_host" == "{{a_host}}:{{ocm_port}}"
jsonpath "$.opencloud_entry" contains "{{a_host}}:{{ocm_port}}"

# Now A describes itself, on A's hostname only, and names no person.
GET {{base_url}}/.well-known/ocm
Host: {{a_host}}
HTTP 200
[Asserts]
header "Cache-Control" contains "no-store"
jsonpath "$.enabled" == true
jsonpath "$.provider" == "OxiNimbus"
jsonpath "$.endPoint" == "http://{{a_host}}:{{ocm_port}}/ocm"
jsonpath "$.resourceTypes[0].name" == "file"
jsonpath "$.resourceTypes[0].shareTypes[0]" == "user"
jsonpath "$.resourceTypes[0].protocols.webdav" == "/ocm/dav/"
jsonpath "$.capabilities[*]" contains "invites"
body not contains "owner"

GET {{base_url}}/ocm-provider
Host: {{a_host}}
HTTP 200
[Asserts]
jsonpath "$.endPoint" == "http://{{a_host}}:{{ocm_port}}/ocm"

GET {{base_url}}/.well-known/ocm
Host: {{b_host}}
HTTP 404

# B has not set itself up: A's administrator is told so, in words.
POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "{{b_host}}:{{ocm_port}}", "display_name": "Borealis Ltd" }
HTTP 400
[Asserts]
jsonpath "$.message" contains "has not turned on sharing with partners"

PUT {{base_url}}/api/admin/tenant/partners/address
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "hostname": "{{b_host}}" }
HTTP 200

PUT {{base_url}}/api/admin/tenant/partners/address
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
Content-Type: application/json
{ "hostname": "{{l_host}}" }
HTTP 200

POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "{{b_host}}:{{ocm_port}}", "display_name": "Borealis Ltd" }
HTTP 201
[Captures]
a_partner_b: jsonpath "$.id"
[Asserts]
jsonpath "$.host" == "{{b_host}}:{{ocm_port}}"
jsonpath "$.display_name" == "Borealis Ltd"
jsonpath "$.status" == "active"
jsonpath "$.usable" == true
jsonpath "$.software" == "OxiNimbus"
jsonpath "$.supports_invites" == true

# Twice is once.
POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "{{b_host}}:{{ocm_port}}" }
HTTP 409

# Not itself, not a name nothing answers to, not an address inside the
# network, not something that is not a host at all. The answer to all of
# them is a 400, so for the address it does not say why; run.sh reads
# that it was refused as an address (`ip_literal`) and not because
# nothing answered.
POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "{{a_host}}:{{ocm_port}}" }
HTTP 400
[Asserts]
jsonpath "$.message" contains "own address"

POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "nobody.test:{{ocm_port}}" }
HTTP 400

POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "127.0.0.1:{{ocm_port}}" }
HTTP 400

POST {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "host": "http://{{b_host}}/some/path" }
HTTP 400

POST {{base_url}}/api/admin/tenant/partners
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "host": "{{a_host}}:{{ocm_port}}", "display_name": "Aurora GmbH" }
HTTP 201
[Captures]
b_partner_a: jsonpath "$.id"

# Each list is its organization's own: L's is empty, and A's partner id
# means nothing to B or to L.
GET {{base_url}}/api/admin/tenant/partners
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
HTTP 200
[Asserts]
jsonpath "$.partners" count == 0

GET {{base_url}}/api/admin/tenant/partners
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
HTTP 200
[Asserts]
jsonpath "$.partners" count == 1
jsonpath "$.partners[0].host" == "{{a_host}}:{{ocm_port}}"
jsonpath "$.partners[0].id" != "{{a_partner_b}}"

PUT {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}/suspended
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "suspended": true }
HTTP 404

DELETE {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
HTTP 404

POST {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}/check
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.last_error" == null

# What a member is offered: the partners their administrator approved.
GET {{base_url}}/api/partners
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].id" == "{{a_partner_b}}"
jsonpath "$[0].display_name" == "Borealis Ltd"


# ── 3. A person is reached by invitation only ─────────────────

# Not for an organization that is no partner (B's id for A, used at A).
POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "partner_id": "{{b_partner_a}}" }
HTTP 404

POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "partner_id": "{{a_partner_b}}", "note": "for Bo, joint project" }
HTTP 201
[Captures]
invite_id: jsonpath "$.id"
invite_code: jsonpath "$.invite_code"
# What the code holds: `token@host`, as unpadded base64url.
invite_token: jsonpath "$.invite_code" base64UrlSafeDecode charsetDecode "utf-8" regex "^([^@]+)@"
[Asserts]
jsonpath "$.partner_host" == "{{b_host}}:{{ocm_port}}"

# The invitation is Ada's: her colleague does not see or withdraw it.
GET {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
HTTP 200
[Asserts]
jsonpath "$.invites" count == 0

DELETE {{base_url}}/api/partners/invites/{{invite_id}}
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
HTTP 404

GET {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.invites" count == 1
jsonpath "$.invites[0].note" == "for Bo, joint project"
# The code is shown once; the list does not carry it.
body not contains "{{invite_code}}"

# A's code in the hands of L, who is no partner of A: L's server never
# calls A, and the code stays good.
POST {{base_url}}/api/partners/invites/accept
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
Content-Type: application/json
{ "invite_code": "{{invite_code}}" }
HTTP 403

# A caller without the code gets nothing from the server-to-server door.
POST {{base_url}}/ocm/invite-accepted
Host: {{a_host}}
Content-Type: application/json
{ "recipientProvider": "{{b_host}}:{{ocm_port}}", "token": "not-the-token", "userID": "x", "email": "x@b.test", "name": "X" }
HTTP 400

# The right code named for an organization that is not A's partner: it is
# the organization that is refused, and the code stays good (Bo uses it
# next). This step used to send a made-up token, so it would have passed
# with the check on the organization gone; run.sh reads
# `unknown_partner`. That a partner cannot use a code made for another
# partner is the store's own test
# (`an_invitation_is_redeemed_once_and_only_by_its_partner`).
POST {{base_url}}/ocm/invite-accepted
Host: {{a_host}}
Content-Type: application/json
{ "recipientProvider": "{{l_host}}:{{ocm_port}}", "token": "{{invite_token}}", "userID": "x", "email": "x@l.test", "name": "X" }
HTTP 400

POST {{base_url}}/api/partners/invites/accept
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "invite_code": "{{invite_code}}" }
HTTP 200
[Captures]
b_contact_ada: jsonpath "$.id"
[Asserts]
jsonpath "$.name" == "ps-ada"
jsonpath "$.partner_host" == "{{a_host}}:{{ocm_port}}"
jsonpath "$.partner_name" == "Aurora GmbH"
jsonpath "$.usable" == true

# Once.
POST {{base_url}}/api/partners/invites/accept
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
Content-Type: application/json
{ "invite_code": "{{invite_code}}" }
HTTP 400

GET {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.invites" count == 0

GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_contact_bo: jsonpath "$[0].id"
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].name" == "ps-bo"
jsonpath "$[0].partner_name" == "Borealis Ltd"

# A contact is a person's own: colleagues on either side have none.
GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

GET {{base_url}}/api/partners/contacts
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

# A member has 20 invitations open at most: each is a live code. The
# answer is the one for a limit, and says what to do about it.
POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
Content-Type: application/json
[Options]
repeat: 20
{ "partner_id": "{{a_partner_b}}" }
HTTP 201

POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
Content-Type: application/json
{ "partner_id": "{{a_partner_b}}" }
HTTP 507
[Asserts]
jsonpath "$.message" contains "20 invitations"

# The contact is not a member: it does not show up where members are
# looked up, and nobody signs in as it.
GET {{base_url}}/api/address-books/system/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
body contains "ps-eve@a.test"
body not contains "{{a_contact_bo}}"
body not contains "partner.invalid"

GET {{base_url}}/api/address-books/system/contacts?q=ps-bo
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
body not contains "{{a_contact_bo}}"


# ── 4. Sharing: a view-only file and an editable folder ───────

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_ada_home: jsonpath "$[0].id"
a_ada_drive: jsonpath "$[0].drive_id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[MultipartFormData]
folder_id: {{a_ada_home}}
file: file,fixtures/partner-report.txt; text/plain
HTTP 201
[Captures]
a_report: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[MultipartFormData]
folder_id: {{a_ada_home}}
file: file,fixtures/only-a.txt; text/plain
HTTP 201
[Captures]
a_private: jsonpath "$.id"

POST {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "name": "ps-Joint project", "parent_id": "{{a_ada_home}}" }
HTTP 201
[Captures]
a_joint: jsonpath "$.id"

POST {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "name": "Drafts", "parent_id": "{{a_joint}}" }
HTTP 201
[Captures]
a_drafts: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[MultipartFormData]
folder_id: {{a_joint}}
file: file,fixtures/partner-plan.md; text/markdown
HTTP 201

# A second folder, shared for 84_partner_door.hurl.
POST {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "name": "ps-Door", "parent_id": "{{a_ada_home}}" }
HTTP 201
[Captures]
a_door: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[MultipartFormData]
folder_id: {{a_door}}
file: file,fixtures/partner-plan.md; text/markdown
HTTP 201

# Only a contact of one's own: Eve owns a file and cannot share it with
# Ada's contact.
GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
HTTP 200
[Captures]
a_eve_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
[MultipartFormData]
folder_id: {{a_eve_home}}
file: file,fixtures/only-a.txt; text/plain
HTTP 201
[Captures]
a_eve_file: jsonpath "$.id"

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_eve_file}}" },
  "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.message" contains "Invite them first"

# A partner's person can view or edit, nothing more, and only files and
# folders.
POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "owner" }
HTTP 403

# The drive's own rules decide first, whichever door the share comes
# through. `PUT /api/grants/role` is an upsert, so it creates a share
# with a partner's person just like `POST /api/grants` does; it used to
# do so without the drive's policies being read at all, and a file in a
# drive that forbids sharing outside the organization went to the
# partner's server. Both doors answer the policy's 405 now, and nothing
# is sent (run.sh reads the two `grant.rejected` lines).
PATCH {{base_url}}/api/drives/{{a_ada_drive}}/policies
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "forbid_external_sharing": true }
HTTP 200
[Asserts]
jsonpath "$.forbid_external_sharing" == true

PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 405
[Asserts]
jsonpath "$.message" contains "external sharing"

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 405
[Asserts]
jsonpath "$.message" contains "external sharing"

# The broader rule, no sharing of single items at all, likewise.
PATCH {{base_url}}/api/drives/{{a_ada_drive}}/policies
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "forbid_external_sharing": false, "forbid_sharing": true }
HTTP 200
[Asserts]
jsonpath "$.forbid_sharing" == true
jsonpath "$.forbid_external_sharing" == false

PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "editor" }
HTTP 405
[Asserts]
jsonpath "$.message" contains "per-resource sharing"

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "editor" }
HTTP 405

PATCH {{base_url}}/api/drives/{{a_ada_drive}}/policies
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "forbid_sharing": false }
HTTP 200
[Asserts]
jsonpath "$.forbid_sharing" == false
jsonpath "$.forbid_external_sharing" == false

# So does the organization's data protection: a person at a partner is an
# external recipient. A file the policy keeps inside is refused at both
# doors, before anything is sent. (What happens to such a file inside a
# folder that is shared already is 84's.)
PUT {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{
  "enabled": true, "unreadable": "block",
  "labels": [ { "key": "confidential", "name": "Confidential", "blocks_external": true } ],
  "rules": [ { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" } ]
}
HTTP 200

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[MultipartFormData]
folder_id: {{a_ada_home}}
file: file,fixtures/dlp-card.txt; text/plain
HTTP 201
[Captures]
a_card: jsonpath "$.id"

GET {{base_url}}/api/files/{{a_card}}/label
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[Options]
retry: 40
retry-interval: 500ms
HTTP 200
[Asserts]
jsonpath "$.rule_label" == "confidential"
jsonpath "$.may_leave" == false

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_card}}" },
  "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_card}}" },
  "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.error_type" == "DataProtectionBlocked"

PUT {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 200

# Nothing reached B while the policies stood.
GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 201
[Captures]
a_grant_report: jsonpath "$.grants[0].id"
[Asserts]
jsonpath "$.grants[0].role" == "viewer"
jsonpath "$.grants[0].is_partner" == true
# Their own server tells them: no mail and no bell from here.
jsonpath "$.notification.total_recipients" == 0

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "editor" }
HTTP 201
[Captures]
a_grant_joint: jsonpath "$.grants[0].id"

# The third share goes through the other door: with no policy in the
# way, the upsert creates a share with a partner's person like the POST.
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_door}}" },
  "role": "editor" }
HTTP 200
[Asserts]
jsonpath "$[0].role" == "editor"
jsonpath "$[0].is_partner" == true

# Sharing the same thing again changes the role here and sends nothing.
POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 201
[Asserts]
jsonpath "$.grants[0].id" == "{{a_grant_report}}"

# Every list of who has access says which of them is a person at a
# partner. The lists used to give nothing but the account's number, and a
# partner's person is an account no member may look up, so the screens
# showed "Unknown user" (section 9 asks the same again without the
# contact). The access list of one item, the member next to them:
POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_eve_id}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "viewer" }
HTTP 201
[Captures]
a_grant_eve: jsonpath "$.grants[0].id"
[Asserts]
jsonpath "$.grants[0].is_partner" == false

GET {{base_url}}/api/grants?resource_type=folder&resource_id={{a_joint}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[?(@.subject.id == '{{a_contact_bo}}')].is_partner" == true
jsonpath "$[?(@.subject.id == '{{a_eve_id}}')].is_partner" == false

# …the same people one folder further down, where the access comes from
# above…
GET {{base_url}}/api/folders/{{a_drafts}}/ancestors?include_grants=true
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.effective_grants[?(@.subject.id == '{{a_contact_bo}}')].is_partner" == true
jsonpath "$.effective_grants[?(@.subject.id == '{{a_eve_id}}')].is_partner" == false

# …and what Ada shared, in the plain list and in each order of the paged
# one (every order is a statement of its own).
GET {{base_url}}/api/grants/outgoing
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[?(@.id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$[?(@.id == '{{a_grant_eve}}')].is_partner" == false

GET {{base_url}}/api/grants/outgoing/resources
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_joint}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_eve}}')].is_partner" == false

GET {{base_url}}/api/grants/outgoing/resources?order_by=name
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_eve}}')].is_partner" == false

GET {{base_url}}/api/grants/outgoing/resources?order_by=type
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_eve}}')].is_partner" == false

GET {{base_url}}/api/grants/outgoing/resources?order_by=subject
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_eve}}')].is_partner" == false

GET {{base_url}}/api/grants/outgoing/resources?order_by=role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_report}}')].is_partner" == true
jsonpath "$.items[*].grants[?(@.grant_id == '{{a_grant_eve}}')].is_partner" == false

DELETE {{base_url}}/api/grants/{{a_grant_eve}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 204


# ── 5. The recipient accepts, reads, adds and changes ─────────

# The share shows up once A's server has proved it can be opened.
GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
[Options]
retry: 20
retry-interval: 500ms
HTTP 200
[Captures]
b_share_report: jsonpath "$[?(@.name == 'partner-report.txt')].id"
b_share_joint: jsonpath "$[?(@.name == 'ps-Joint project')].id"
[Asserts]
jsonpath "$" count == 3
jsonpath "$[?(@.name == 'partner-report.txt')].state" == "pending"
jsonpath "$[?(@.name == 'partner-report.txt')].is_folder" == false
jsonpath "$[?(@.name == 'partner-report.txt')].can_write" == false
jsonpath "$[?(@.name == 'ps-Joint project')].is_folder" == true
jsonpath "$[?(@.name == 'ps-Joint project')].can_write" == true
jsonpath "$[0].sender_name" == "ps-ada"
jsonpath "$[0].partner_name" == "Aurora GmbH"
# What opens the share never leaves the server.
body not contains "secret"

# The bell says so, to the recipient alone.
GET {{base_url}}/api/notifications
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body contains "partner_share_received"
body contains "ps-Joint project"

GET {{base_url}}/api/notifications
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
HTTP 200
[Asserts]
body not contains "partner_share_received"

# Nothing is fetched for a share nobody said yes to.
GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 412

POST {{base_url}}/api/partner-shares/{{b_share_joint}}/accept
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.state" == "accepted"

POST {{base_url}}/api/partner-shares/{{b_share_report}}/accept
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.share.id" == "{{b_share_joint}}"
jsonpath "$.item.is_folder" == true
jsonpath "$.children" count == 2
jsonpath "$.children[*].name" contains "Drafts"
jsonpath "$.children[*].name" contains "partner-plan.md"
jsonpath "$.children[?(@.name == 'partner-plan.md')].size" == 22

# A file comes down as a download, whatever it claims to be.
GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
header "Content-Type" == "application/octet-stream"
header "Content-Disposition" contains "attachment"
header "X-Content-Type-Options" == "nosniff"
header "Cache-Control" contains "no-store"
body == "plan for partners, v1\n"

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Range: bytes=0-3
HTTP 206
[Asserts]
header "Content-Range" == "bytes 0-3/22"
body == "plan"

# A folder is no download, and asking for one says nothing about the
# share: this used to answer 503, "could not be reached", and mark a
# working share as unreachable in Bo's list.
GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 400
[Asserts]
jsonpath "$.message" contains "folder"

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'ps-Joint project')].last_error" == null

# A shared file is the share itself.
GET {{base_url}}/api/partner-shares/{{b_share_report}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.item.is_folder" == false
jsonpath "$.children" count == 0

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# An editor adds a file, changes it, and makes a folder.
GET {{base_url}}/api/auth/me
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_ada_used: jsonpath "$.full.storage_used_bytes"

PUT {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts/from-bo.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
first draft by Bo
```
HTTP 204

PUT {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts/from-bo.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
second draft by Bo, longer
```
HTTP 204

POST {{base_url}}/api/partner-shares/{{b_share_joint}}/folders
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "path": "Drafts/From Borealis" }
HTTP 201

POST {{base_url}}/api/partner-shares/{{b_share_joint}}/folders
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "path": "Drafts/From Borealis" }
HTTP 409

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items?path=Drafts
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.path" == "Drafts"
jsonpath "$.children[*].name" contains "from-bo.txt"
jsonpath "$.children[*].name" contains "From Borealis"
jsonpath "$.children[?(@.name == 'from-bo.txt')].size" == 27

# It is A's file, in A's folder, under A's rules.
GET {{base_url}}/api/files?folder_id={{a_drafts}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[*].name" contains "from-bo.txt"

# And it takes up Ada's space. The bytes used to be charged to whoever
# uploaded them, here the account that stands in for Bo, which may use
# none: the database refused, the server logged a failure, and Ada's
# figure waited for the next sweep. (It is written right after the
# answer, hence the retry.)
GET {{base_url}}/api/auth/me
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
[Options]
retry: 20
retry-interval: 250ms
HTTP 200
[Asserts]
jsonpath "$.full.storage_used_bytes" > {{a_ada_used}}

# A view-only share takes nothing. It is A that says so: B's server asks
# (run.sh reads `ocm.dav_rejected` / `read_only` at A's door and
# `partner_share.rejected` / `read_only` where B passes the answer on).
PUT {{base_url}}/api/partner-shares/{{b_share_report}}/content?path=partner-report.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
overwritten
```
HTTP 403
[Asserts]
jsonpath "$.message" contains "view-only"

# A write names what it writes.
PUT {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
overwritten
```
HTTP 400

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# A path stays inside the share.
GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items?path=..
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 400

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts/../../only-a.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 400

PUT {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=../escaped.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
x
```
HTTP 400

GET {{base_url}}/api/files?folder_id={{a_ada_home}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[*].name" not contains "escaped.txt"


# ── 6. Nobody else sees or opens any of it ────────────────────

# Bo's colleague, B's administrator, and the other organizations: the
# share is Bo's.
GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
HTTP 404

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
HTTP 404

DELETE {{base_url}}/api/partner-shares/{{b_share_joint}}
Host: {{b_host}}
Authorization: Bearer {{b_ben}}
HTTP 404

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 404

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
HTTP 404

GET {{base_url}}/api/partner-shares
Host: {{l_host}}
Authorization: Bearer {{l_admin}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

# A's contact id is no subject in B or L.
POST {{base_url}}/api/grants
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 404

# The number B gave the share is B's own and no share at A: A's door does
# not know it. (That a share which exists gives the same answer as one
# that does not, and that a member's session opens neither, is asked in
# 84 with A's own numbers, which nobody outside A's database has here.)
PROPFIND {{base_url}}/ocm/dav/{{b_share_joint}}
Host: {{a_host}}
Authorization: Bearer not-the-secret
HTTP 401
[Asserts]
header "WWW-Authenticate" contains "Bearer"

# An offer from nobody's partner, or naming nobody, changes nothing. The
# answer is the same either way, so a caller learns nothing from it.
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}", "name": "forged.txt", "providerId": "forged-1",
  "owner": "someone@{{l_host}}:{{ocm_port}}", "sender": "someone@{{l_host}}:{{ocm_port}}",
  "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "s3cret-forged-000000000000", "permissions": ["read"],
                "uri": "http://{{l_host}}:{{ocm_port}}/ocm/dav/00000000-0000-4000-8000-00000000abcd" } } }
HTTP 201

# From the real partner but not from a contact of the recipient (Ben has
# none): accepted on the wire, kept from the person.
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}", "name": "forged-2.txt", "providerId": "forged-2",
  "owner": "stranger@{{a_host}}:{{ocm_port}}", "sender": "stranger@{{a_host}}:{{ocm_port}}",
  "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "s3cret-forged-000000000001", "permissions": ["read"],
                "uri": "http://{{a_host}}:{{ocm_port}}/ocm/dav/00000000-0000-4000-8000-00000000abcd" } } }
HTTP 201

# From the real contact's address, but with nothing behind it at A: the
# proof fails, and it is never shown.
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}", "name": "forged-3.txt", "providerId": "forged-3",
  "owner": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}", "sender": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}",
  "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "s3cret-forged-000000000002", "permissions": ["read"],
                "uri": "http://{{a_host}}:{{ocm_port}}/ocm/dav/00000000-0000-4000-8000-00000000abcd" } } }
HTTP 201

# The same secret again under another id. The proof asks whether A
# serves the secret, not who sent the offer, so a secret that proves once
# would prove for every copy: one secret is one share, and the copy is
# not kept (run.sh counts one row for this secret, none for `forged-4`,
# and reads `ocm.share_rejected` / `secret_already_used`).
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}", "name": "forged-4.txt", "providerId": "forged-4",
  "owner": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}", "sender": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}",
  "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "s3cret-forged-000000000002", "permissions": ["read", "write"],
                "uri": "http://{{a_host}}:{{ocm_port}}/ocm/dav/00000000-0000-4000-8000-00000000abcd" } } }
HTTP 201

# Malformed is told so; a body that is not an offer is not stored.
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}" }
HTTP 400

# A notification is read and answered, and changes nothing.
POST {{base_url}}/ocm/notifications
Host: {{a_host}}
Content-Type: application/json
{ "notificationType": "SHARE_UNSHARED", "resourceType": "file", "providerId": "{{b_share_joint}}",
  "notification": { "sharedSecret": "x" } }
HTTP 201

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
[Options]
delay: 3s
HTTP 200
[Asserts]
jsonpath "$" count == 3
body not contains "forged"


# ── 7. Taking it back works at once ───────────────────────────

# What a share allows is A's to change, at any time, and no message
# tells B's server when it does. B's server used to go by the offer for
# ever: it refused Bo's write to a share A had since made editable,
# without asking A, and showed "view only" on it for good. It asks A on
# every request now. What it keeps is a hint for the list, corrected
# from what A answers: A's door says what the share's top item allows,
# a write that A takes shows it is editable, and A's "no" to a write
# shows it is not.
#
# Ada makes the view-only report editable. Nobody told B, so Bo's list
# still says what the offer said…
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "editor" }
HTTP 200

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'partner-report.txt')].can_write" == false

# …until Bo opens the share: A's door says what it allows today.
GET {{base_url}}/api/partner-shares/{{b_share_report}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.share.can_write" == true

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'partner-report.txt')].can_write" == true

# And the write goes through (the same bytes: the report stays what the
# later steps read).
PUT {{base_url}}/api/partner-shares/{{b_share_report}}/content?path=partner-report.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
figures for the partner, made up
```
HTTP 204

# View-only again, and Bo's side follows the same way.
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_report}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.share.can_write" == false

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# The folder, view-only from now on: the very next change is refused,
# reading goes on.
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "viewer" }
HTTP 200

PUT {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts/late.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
too late
```
HTTP 403
[Asserts]
jsonpath "$.message" contains "view-only"

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200

# A's "no" is what Bo's list shows from then on…
GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'ps-Joint project')].can_write" == false

# …and it does not stand in A's way. Editable again: Bo's very next
# write is taken, with no look at the share in between, although B's own
# row said "view only" a moment ago.
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "editor" }
HTTP 200

PUT {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=Drafts/late.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
not too late after all
```
HTTP 204

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'ps-Joint project')].can_write" == true

# The share taken back: the very next read is refused, and Bo is told
# why on the share. A's administrator reads the right number at once too:
# the count on the partner's card used to go by the records, which stay
# until the housekeeping gets to them, five minutes at the least.
GET {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.partners[?(@.id == '{{a_partner_b}}')].sent_count" == 3

DELETE {{base_url}}/api/grants/{{a_grant_joint}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 204

GET {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.partners[?(@.id == '{{a_partner_b}}')].sent_count" == 2

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403
[Asserts]
jsonpath "$.message" contains "no longer gives access"

GET {{base_url}}/api/partner-shares/{{b_share_joint}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'ps-Joint project')].last_error" == "withdrawn"
jsonpath "$[?(@.name == 'partner-report.txt')].last_error" == null

# Bo clears it from the list; the other share is untouched.
DELETE {{base_url}}/api/partner-shares/{{b_share_joint}}
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 204

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200

# Ada shares the folder again, at once. That is a new share and Bo hears
# of it. A's record of the share that was taken back is still there (the
# housekeeping leaves one alone for five minutes), and a share on top of
# it used to be taken for a role change: a grant was written at A, Ada
# was told "shared", and nothing was sent, so Bo had nothing to open it
# with. This time view-only, and until a date.
POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "viewer",
  "expires_at": "2099-01-01T00:00:00Z" }
HTTP 201
[Captures]
a_grant_joint_again: jsonpath "$.grants[0].id"

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
[Options]
retry: 20
retry-interval: 500ms
HTTP 200
[Captures]
b_share_joint_again: jsonpath "$[?(@.name == 'ps-Joint project')].id"
[Asserts]
jsonpath "$" count == 3
jsonpath "$[?(@.name == 'ps-Joint project')].state" == "pending"
jsonpath "$[?(@.name == 'ps-Joint project')].can_write" == false
jsonpath "$[?(@.name == 'ps-Joint project')].expires_at" startsWith "2099-01-01"

POST {{base_url}}/api/partner-shares/{{b_share_joint_again}}/accept
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_joint_again}}/content?path=partner-plan.md
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "plan for partners, v1\n"

# Ada thinks again: an editor after all, and with no end date. B's row
# still says what the offer said, "view only, until 2099". Neither is
# B's to enforce: the write is A's to take, and A takes it.
PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "editor" }
HTTP 200
[Asserts]
jsonpath "$[0].role" == "editor"

PUT {{base_url}}/api/partner-shares/{{b_share_joint_again}}/content?path=Drafts/again.txt
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/octet-stream
```
shared again, editable again
```
HTTP 204

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'ps-Joint project')].can_write" == true

# Taken back and cleared once more: what follows, and 84, start from the
# two shares Bo kept.
DELETE {{base_url}}/api/grants/{{a_grant_joint_again}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 204

GET {{base_url}}/api/partner-shares/{{b_share_joint_again}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

DELETE {{base_url}}/api/partner-shares/{{b_share_joint_again}}
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 204

# A's administrator suspends the partner: everything with B stops, in
# both directions, and nothing is deleted.
PUT {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}/suspended
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "suspended": true }
HTTP 200
[Asserts]
jsonpath "$.status" == "suspended"
jsonpath "$.usable" == false

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "folder", "id": "{{a_joint}}" },
  "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.message" contains "switched off"

POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "partner_id": "{{a_partner_b}}" }
HTTP 404

GET {{base_url}}/api/partners
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[0].usable" == false

# Back on: what was there works again, with nothing sent anew.
PUT {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}/suspended
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "suspended": false }
HTTP 200
[Asserts]
jsonpath "$.usable" == true

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# An end date on the partnership that has passed is a suspension.
PUT {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "display_name": "Borealis Ltd", "expires_at": "2020-01-01T00:00:00Z" }
HTTP 200
[Asserts]
jsonpath "$.usable" == false

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "display_name": "Borealis Ltd" }
HTTP 200
[Asserts]
jsonpath "$.usable" == true
jsonpath "$.expires_at" == null

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200


# ── 8. One person switched off stays off ──────────────────────

# A's administrator switches Bo off: one person of the partner, not the
# partner. What was shared with Bo stops at A's door on the next request,
# and Ada sees that the contact cannot be used.
PUT {{base_url}}/api/admin/users/{{a_contact_bo}}/active
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "active": false }
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[0].usable" == false

# A new invitation exchanged with Bo used to switch his account back on,
# by any member and without a line in the audit log: the invitation path
# took every switched-off account for one that a partner's removal had
# switched off. It is refused instead, in both directions, and the
# account stays as the administrator left it.
#
# Ada invites, Bo's server redeems: refused before the code is used up,
# so the invitation is still Ada's to withdraw.
POST {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "partner_id": "{{a_partner_b}}", "note": "again, for Bo" }
HTTP 201
[Captures]
again_invite_id: jsonpath "$.id"
again_invite_code: jsonpath "$.invite_code"

POST {{base_url}}/api/partners/invites/accept
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "invite_code": "{{again_invite_code}}" }
HTTP 400

GET {{base_url}}/api/partners/invites
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.invites" count == 1

DELETE {{base_url}}/api/partners/invites/{{again_invite_id}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 204

# Bo invites, Ada accepts: B's server answers that Bo invited, and A
# does not make him a contact again.
POST {{base_url}}/api/partners/invites
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "partner_id": "{{b_partner_a}}" }
HTTP 201
[Captures]
bo_invite_code: jsonpath "$.invite_code"

POST {{base_url}}/api/partners/invites/accept
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "invite_code": "{{bo_invite_code}}" }
HTTP 403
[Asserts]
jsonpath "$.message" contains "switched this person off"

# Still off: the door for Bo's share is as shut as before.
GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403

GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 1
jsonpath "$[0].usable" == false

# Nobody gives such an account a password either (it answered 500, from
# the database's own refusal).
PUT {{base_url}}/api/admin/users/{{a_contact_bo}}/password
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "new_password": "No-Password-For-A-Standin-1!" }
HTTP 400

# Nor makes the person a member of A: they are B's. (This one went on to
# the database's refusal too, and answered 500.)
POST {{base_url}}/api/admin/users/{{a_contact_bo}}/promote-to-internal
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 403

GET {{base_url}}/api/admin/users/{{a_contact_bo}}
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.user.is_external" == true

# Only the administrator switches Bo back on, and then it all works as
# it did.
PUT {{base_url}}/api/admin/users/{{a_contact_bo}}/active
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "active": true }
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# The other side of a suspension: B's own administrator suspends A, and
# Bo's use of what he received from A stops at B, before A is asked
# (run.sh reads the audit line; this refusal used to write none). Bo has
# an invitation for someone at A out at that moment.
POST {{base_url}}/api/partners/invites
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
Content-Type: application/json
{ "partner_id": "{{b_partner_a}}" }
HTTP 201
[Captures]
bo_second_code: jsonpath "$.invite_code"
bo_second_token: jsonpath "$.invite_code" base64UrlSafeDecode charsetDecode "utf-8" regex "^([^@]+)@"

PUT {{base_url}}/api/admin/tenant/partners/{{b_partner_a}}/suspended
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "suspended": true }
HTTP 200

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 403
[Asserts]
jsonpath "$.message" contains "switched off"

# Nothing comes in from A either. An offer in the name of Bo's own
# contact is answered like any offer and not kept (run.sh counts no row
# for `forged-5`)…
POST {{base_url}}/ocm/shares
Host: {{b_host}}
Content-Type: application/json
{ "shareWith": "{{b_bo_id}}@{{b_host}}:{{ocm_port}}", "name": "forged-5.txt", "providerId": "forged-5",
  "owner": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}", "sender": "{{a_ada_id}}@{{a_host}}:{{ocm_port}}",
  "shareType": "user", "resourceType": "file",
  "protocol": { "name": "webdav", "webdav": { "sharedSecret": "s3cret-forged-000000000005", "permissions": ["read"],
                "uri": "http://{{a_host}}:{{ocm_port}}/ocm/dav/00000000-0000-4000-8000-00000000abcd" } } }
HTTP 201

# …and the invitation Bo made before cannot be used from there.
POST {{base_url}}/ocm/invite-accepted
Host: {{b_host}}
Content-Type: application/json
{ "recipientProvider": "{{a_host}}:{{ocm_port}}", "token": "{{bo_second_token}}", "userID": "{{a_ada_id}}", "email": "ps-ada@a.test", "name": "ps-ada" }
HTTP 400

PUT {{base_url}}/api/admin/tenant/partners/{{b_partner_a}}/suspended
Host: {{b_host}}
Authorization: Bearer {{b_admin}}
Content-Type: application/json
{ "suspended": false }
HTTP 200
[Asserts]
jsonpath "$.usable" == true

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200


# ── 9. A contact taken off the list ───────────────────────────

# Removing a contact ends the acquaintance, not the shares: Bo goes on
# reading what he has. It is Ada's list, so Eve removes nothing from it.
DELETE {{base_url}}/api/partners/contacts/{{a_contact_bo}}
Host: {{a_host}}
Authorization: Bearer {{a_eve}}
HTTP 404

DELETE {{base_url}}/api/partners/contacts/{{a_contact_bo}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 204

GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# Ada's list of what she shared still says that this is a person at a
# partner: it is a fact about the account and no longer one her contacts
# could tell.
GET {{base_url}}/api/grants?resource_type=file&resource_id={{a_report}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[?(@.subject.id == '{{a_contact_bo}}')].is_partner" == true

GET {{base_url}}/api/grants/outgoing/resources
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$.items[*].grants[?(@.subject_id == '{{a_contact_bo}}')].is_partner" contains true
jsonpath "$.items[*].grants[?(@.subject_id == '{{a_contact_bo}}')].is_partner" not contains false

# Nothing new goes to him…
POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_private}}" },
  "role": "viewer" }
HTTP 403
[Asserts]
jsonpath "$.message" contains "Invite them first"

# …until one of them accepts an invitation of the other. This is the one
# Bo made before B suspended A: refused then, it was not used up. He is
# the same person as before, not a second one.
POST {{base_url}}/api/partners/invites/accept
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "invite_code": "{{bo_second_code}}" }
HTTP 200
[Asserts]
jsonpath "$.id" == "{{a_contact_bo}}"
jsonpath "$.usable" == true
