# =============================================================
# OxiNimbus multi-tenant — the door a partner's server reads through (M4)
# =============================================================
# `/ocm/dav/{share}` called the way a partner organization's server calls
# it: no session, no cookie, only the share's id and its secret. The two
# shares are the ones 83_partner_sharing.hurl left live on A (a view-only
# file and an editable folder). The real secrets exist only inside B's
# sealed rows, so run.sh replaced their hashes with the hashes of two
# known strings and passes the share ids:
#
#   file_share / file_secret      A's `partner-report.txt`, viewer
#   folder_share / folder_secret  A's `ps-Door`, editor
#
# Every refusal here is a statement about the door, not about a session:
# the wrong secret, the other share's secret, another organization's
# hostname, a verb the door does not have, a path that leaves the share.
# =============================================================


# ── 1. Who gets in ────────────────────────────────────────────

OPTIONS {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200
[Asserts]
header "Allow" == "OPTIONS, PROPFIND, GET, HEAD, PUT, MKCOL, MOVE"

# Without what opens it, a share that exists and one that does not give
# the same answer, to the byte. These are A's real numbers, so the door
# finds the share and still says nothing of it.
PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Depth: 0
HTTP 401
[Asserts]
header "WWW-Authenticate" == "Bearer realm=\"OxiNimbus\""
bytes count == 0

PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer not-the-secret
Depth: 0
HTTP 401
[Asserts]
header "WWW-Authenticate" == "Bearer realm=\"OxiNimbus\""
bytes count == 0

PROPFIND {{base_url}}/ocm/dav/00000000-0000-4000-8000-00000000abcd
Host: {{a_host}}
Authorization: Bearer not-the-secret
Depth: 0
HTTP 401
[Asserts]
header "WWW-Authenticate" == "Bearer realm=\"OxiNimbus\""
bytes count == 0

# A secret opens its own share and no other.
PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
Depth: 0
HTTP 401

GET {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 401

# A share is its organization's: the same id and secret on another
# organization's hostname are unknown there.
PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{b_host}}
Authorization: Bearer {{folder_secret}}
Depth: 0
HTTP 401

GET {{base_url}}/ocm/dav/{{file_share}}
Host: {{l_host}}
Authorization: Bearer {{file_secret}}
HTTP 401

# Basic credentials are not how this door is opened, whatever they hold.
PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
[BasicAuth]
{{folder_share}}: {{folder_secret}}
HTTP 401

# Nor is the secret in the address.
GET {{base_url}}/ocm/dav/{{file_share}}?sharedSecret={{file_secret}}
Host: {{a_host}}
HTTP 401

# The door has no index.
PROPFIND {{base_url}}/ocm/dav
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP *
[Asserts]
status >= 400
status < 500


# ── 2. A shared folder, as an editor ──────────────────────────

PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Depth: 1
HTTP 207
[Asserts]
xpath "count(//*[local-name()='response'])" == 2
xpath "string(//*[local-name()='response'][1]/*[local-name()='href'])" == "/ocm/dav/{{folder_share}}/"
xpath "string(//*[local-name()='response'][1]//*[local-name()='displayname'])" == "ps-Door"
xpath "string(//*[local-name()='response'][2]/*[local-name()='href'])" == "/ocm/dav/{{folder_share}}/partner-plan.md"
xpath "string(//*[local-name()='response'][2]//*[local-name()='getcontentlength'])" == "22"
# Nothing of the owner's account: no quota, no owner, no internal ids,
# no path above the share.
body not contains "quota"
body not contains "owner"
body not contains "ps-ada"
body not contains "/webdav"

# A partner's server cannot ask for the whole tree at once.
PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Depth: infinity
HTTP 403

GET {{base_url}}/ocm/dav/{{folder_share}}/partner-plan.md
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200
[Asserts]
header "ETag" exists
body == "plan for partners, v1\n"

HEAD {{base_url}}/ocm/dav/{{folder_share}}/partner-plan.md
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200
[Asserts]
header "Content-Length" == "22"

GET {{base_url}}/ocm/dav/{{folder_share}}/partner-plan.md
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Range: bytes=5-7
HTTP 206
[Asserts]
body == "for"

GET {{base_url}}/ocm/dav/{{folder_share}}/no-such-file.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 404

PUT {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
written through the door
```
HTTP 201

# "Only if it is not there yet" is honoured.
PUT {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
If-None-Match: *
```
second writer
```
HTTP 412

# So is "only if it is still what I read".
PUT {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
If-Match: "not-the-etag"
```
stale writer
```
HTTP 412

GET {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200
[Asserts]
body == "written through the door\n"

PUT {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
written through the door, again
```
HTTP 204

MKCOL {{base_url}}/ocm/dav/{{folder_share}}/Made%20by%20partner
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 201

MKCOL {{base_url}}/ocm/dav/{{folder_share}}/Made%20by%20partner
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405

# A file into a folder that is not there is not a way to make folders.
PUT {{base_url}}/ocm/dav/{{folder_share}}/missing/deep.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
x
```
HTTP 409

MOVE {{base_url}}/ocm/dav/{{folder_share}}/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{folder_share}}/Made%20by%20partner/door.txt
Overwrite: F
HTTP 201

# A move never replaces anything, whatever the caller asks for.
PUT {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
second file
```
HTTP 201

MOVE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{folder_share}}/Made%20by%20partner/door.txt
Overwrite: T
HTTP 412

GET {{base_url}}/ocm/dav/{{folder_share}}/Made%20by%20partner/door.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200
[Asserts]
body == "written through the door, again\n"


# ── 3. What the door does not have ────────────────────────────

# An editor from a partner adds and changes; removing is the owner's.
DELETE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405
[Asserts]
header "Allow" == "OPTIONS, PROPFIND, GET, HEAD, PUT, MKCOL, MOVE"

DELETE {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405

COPY {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{folder_share}}/copy.txt
HTTP 405

PROPPATCH {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405

LOCK {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405

POST {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 405

GET {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200


# ── 4. A path stays inside its share ──────────────────────────

# The shared folder itself does not move, and nothing moves out of it:
# not into the other share, not into the owner's files, not to another
# server.
MOVE {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{folder_share}}/Made%20by%20partner/self
HTTP 403

MOVE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{file_share}}/second.txt
HTTP 400

MOVE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/webdav/second.txt
HTTP 400

MOVE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://elsewhere.test/ocm/dav/{{folder_share}}/second.txt
# Refused before the door is reached: on a server with several
# organizations a destination on another hostname may be another
# organization's (`tenancy.request_rejected`, destination_on_other_host).
HTTP 502

MOVE {{base_url}}/ocm/dav/{{folder_share}}/second.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{folder_share}}/../escaped.txt
HTTP 400

# `..` in any spelling is refused before anything is looked up.
GET {{base_url}}/ocm/dav/{{folder_share}}/..%2f..%2fpartner-report.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 400

GET {{base_url}}/ocm/dav/{{folder_share}}/%2e%2e/partner-report.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 400

PUT {{base_url}}/ocm/dav/{{folder_share}}/..%2fescaped.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
x
```
HTTP 400


# ── 5. A shared file, view-only ───────────────────────────────

PROPFIND {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
Depth: 0
HTTP 207
[Asserts]
xpath "count(//*[local-name()='response'])" == 1
xpath "string(//*[local-name()='href'])" == "/ocm/dav/{{file_share}}"
xpath "string(//*[local-name()='displayname'])" == "partner-report.txt"
xpath "string(//*[local-name()='getcontentlength'])" == "33"

GET {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# OpenCloud names a shared file under its share; both forms are the file.
GET {{base_url}}/ocm/dav/{{file_share}}/partner-report.txt
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

# Only its own name: the file's neighbours are not in the share.
GET {{base_url}}/ocm/dav/{{file_share}}/only-a.txt
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 404

PUT {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
```
overwritten
```
HTTP 403

PUT {{base_url}}/ocm/dav/{{file_share}}/new.txt
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
```
x
```
HTTP 403

MKCOL {{base_url}}/ocm/dav/{{file_share}}/dir
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 403

MOVE {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{file_share}}/renamed.txt
HTTP 403

GET {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"


# ── 6. The owner's side: what the partner wrote is theirs to keep or bin ──

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "ps-ada", "password": "PartnerAdaPassA1!" }
HTTP 200
[Captures]
a_ada: jsonpath "$.access_token"
a_ada_id: jsonpath "$.user.full.user.id"

# Her session is not a way through this door, not even to her own files.
GET {{base_url}}/ocm/dav/{{folder_share}}/partner-plan.md
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 401

GET {{base_url}}/api/files?folder_id={{door_folder_id}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$[*].name" contains "second.txt"
jsonpath "$[*].name" contains "partner-plan.md"
jsonpath "$[*].name" not contains "escaped.txt"

# A shared file its recipient may edit still cannot be moved (the
# view-only share above never got further than "read-only"). Ada makes
# the report editable for a moment; the door answers 403 and says why in
# the audit log (`file_move`; this refusal, the shared folder's own move
# and a destination outside the share used to write no line).
GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_contact_bo: jsonpath "$[0].id"

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_ada_home: jsonpath "$[0].id"

GET {{base_url}}/api/files?folder_id={{a_ada_home}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_report: jsonpath "$[?(@.name == 'partner-report.txt')].id"

PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "editor" }
HTTP 200

MOVE {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
Destination: http://{{a_host}}:{{ocm_port}}/ocm/dav/{{file_share}}/renamed.txt
HTTP 403

PUT {{base_url}}/api/grants/role
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_contact_bo}}" },
  "resource": { "type": "file", "id": "{{a_report}}" },
  "role": "viewer" }
HTTP 200

# What the partner overwrote is still there: the door's second PUT of
# door.txt (moved since) left the first text as an earlier version.
GET {{base_url}}/api/folders/{{door_folder_id}}/resources
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_made: jsonpath "$.items[?(@.resource.name == 'Made by partner')].resource.id"

GET {{base_url}}/api/files?folder_id={{a_made}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_door_file: jsonpath "$[?(@.name == 'door.txt')].id"

GET {{base_url}}/api/files/{{a_door_file}}/versions
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Captures]
a_door_version: jsonpath "$[0].id"
[Asserts]
jsonpath "$" count == 1

GET {{base_url}}/api/files/{{a_door_file}}/versions/{{a_door_version}}/content
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
body == "written through the door\n"

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "owner", "password": "OwnerPasswordA1!" }
HTTP 200
[Captures]
a_admin: jsonpath "$.access_token"

# A's data protection stands at the door too. The folder was shared
# before the policy was turned on, and before the file was put in it: the
# partner neither sees the file nor gets it, while the policy keeps it
# inside.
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
folder_id: {{door_folder_id}}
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

PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Depth: 1
HTTP 207
[Asserts]
body not contains "dlp-card.txt"

GET {{base_url}}/ocm/dav/{{folder_share}}/dlp-card.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 404

PUT {{base_url}}/api/admin/tenant/dlp
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "enabled": false, "unreadable": "block", "labels": [], "rules": [] }
HTTP 200

# With the policy off the same request is answered: it was the policy.
GET {{base_url}}/ocm/dav/{{folder_share}}/dlp-card.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
HTTP 200

# Then the limits on space. What a partner writes into Ada's folder is
# charged to Ada, so it has to fit her own limit as well. The gate asked
# only for the limit of whoever writes, and a stand-in account has none:
# a partner could fill her drive to any size, and every old version of
# her files was deleted to make room that was never enough.
GET {{base_url}}/api/admin/users/{{a_ada_id}}
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Captures]
a_ada_limit: jsonpath "$.storage_quota_bytes"

PUT {{base_url}}/api/admin/users/{{a_ada_id}}/quota
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "quota_bytes": 1 }
HTTP 200

PUT {{base_url}}/ocm/dav/{{folder_share}}/no-room.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
no room for this
```
HTTP 507

PUT {{base_url}}/api/admin/users/{{a_ada_id}}/quota
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "quota_bytes": {{a_ada_limit}} }
HTTP 200

# And A's storage quota. What a partner writes is A's file and counts for
# A; with no room left the door says so, as `/webdav` does.
POST {{base_url}}/api/auth/login
Host: {{platform_host}}
Content-Type: application/json
{ "username": "root", "password": "RootPassword1!" }
HTTP 200
[Captures]
root_token: jsonpath "$.access_token"

PUT {{base_url}}/api/platform/tenants/{{tenant_a_id}}/quota
Host: {{platform_host}}
Authorization: Bearer {{root_token}}
Content-Type: application/json
{ "quota_bytes": 1 }
HTTP 200

PUT {{base_url}}/ocm/dav/{{folder_share}}/no-room.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
no room for this
```
HTTP 507

PUT {{base_url}}/api/platform/tenants/{{tenant_a_id}}/quota
Host: {{platform_host}}
Authorization: Bearer {{root_token}}
Content-Type: application/json
{ "quota_bytes": null }
HTTP 200


# ── 7. Removing the partner closes every share with it at once ─

DELETE {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 204

# The records went with the partner, so the door does not know the shares
# any more: 401, the answer for a share that never was, and not the 403
# of one that is there and may not be used.
GET {{base_url}}/ocm/dav/{{file_share}}
Host: {{a_host}}
Authorization: Bearer {{file_secret}}
HTTP 401

PROPFIND {{base_url}}/ocm/dav/{{folder_share}}
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
Depth: 0
HTTP 401

PUT {{base_url}}/ocm/dav/{{folder_share}}/after-removal.txt
Host: {{a_host}}
Authorization: Bearer {{folder_secret}}
```
x
```
HTTP 401

GET {{base_url}}/api/admin/tenant/partners
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 200
[Asserts]
jsonpath "$.partners" count == 0

# A removed partner is off the list for every route, the check included:
# it used to call the removed partner's server and answer 200 with the
# row, writing the outcome into the tombstone (run.sh reads that it did
# not).
POST {{base_url}}/api/admin/tenant/partners/{{a_partner_b}}/check
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
HTTP 404

# The member's contact is gone with the partner, and so are the grants.
GET {{base_url}}/api/partners/contacts
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 0

GET {{base_url}}/api/grants?resource_type=folder&resource_id={{door_folder_id}}
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
HTTP 200
[Asserts]
jsonpath "$" count == 0


# ── 8. A member's own limit on accepting invitations ──────────

# Each attempt is one call to the partner's server, and the partner counts
# those against the whole organization. With no limit of their own, one
# member repeating this request used up what every colleague's shares and
# invitations to that partner are sent on. Ten a minute per member; the
# count is taken before the code is read, so junk counts too. (A's owner
# has accepted nothing so far, in this file or the one before.)
POST {{base_url}}/api/partners/invites/accept
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
[Options]
repeat: 10
{ "invite_code": "not an invitation" }
HTTP 400

POST {{base_url}}/api/partners/invites/accept
Host: {{a_host}}
Authorization: Bearer {{a_admin}}
Content-Type: application/json
{ "invite_code": "not an invitation" }
HTTP 429
[Asserts]
jsonpath "$.error_type" == "RateLimited"

# The limit is that member's: a colleague is still answered.
POST {{base_url}}/api/partners/invites/accept
Host: {{a_host}}
Authorization: Bearer {{a_ada}}
Content-Type: application/json
{ "invite_code": "not an invitation" }
HTTP 400
