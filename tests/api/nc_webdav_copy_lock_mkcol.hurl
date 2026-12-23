# =============================================================
# OxiCloud — COPY, LOCK and MKCOL on the Nextcloud address
# =============================================================
# Multi-tenant fork, M2 phase E follow-up. The WebDAV test program litmus
# passes on `/webdav/` and failed 16 of its tests on
# `/remote.php/dav/files/{user}/`, which is the same files. Both now run
# the same code (`api/handlers/dav_ops.rs`). Pins:
#   1. OPTIONS names what is there: class 2 and COPY, LOCK, UNLOCK;
#   2. COPY existed only at `/webdav/`: files, folders, `Depth: 0`,
#      `Overwrite`, and the refusals that must leave the destination alone;
#   3. what a COPY or MOVE replaces goes to the trash. A MOVE over a folder
#      destroyed that folder for good;
#   4. MKCOL over a file answered 201 and made a folder of the same name
#      beside it; MKCOL with a body ignored the body;
#   5. LOCK existed only at `/webdav/`, and DELETE, MOVE and PROPPATCH
#      here ignored locks taken there;
#   6. custom properties: a person who may only read a file could write
#      them, for everyone who sees the file.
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
{ "username": "ncl-eve", "password": "NclEvePassword1!", "email": "ncl-eve@example.com", "role": "user" }
HTTP 201
[Captures]
eve_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ncl-eve", "password": "NclEvePassword1!" }
HTTP 200
[Captures]
eve_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{eve_token}}
Content-Type: application/json
{ "label": "nc copy lock mkcol" }
HTTP 200
[Captures]
app: jsonpath "$.password"


# ── 1. What the address says it can do ────────────────────────────

OPTIONS {{base_url}}/remote.php/dav/files/ncl-eve/
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
DAV: 1, 2, 3
[Asserts]
header "Allow" contains "COPY"
header "Allow" contains "LOCK"
header "Allow" contains "UNLOCK"


# ── 2. COPY ───────────────────────────────────────────────────────

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/src/
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/src/sub
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

PUT {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
[BasicAuth]
ncl-eve: {{app}}
`original`
HTTP 201

PUT {{base_url}}/remote.php/dav/files/ncl-eve/src/sub/deep.txt
[BasicAuth]
ncl-eve: {{app}}
`deep`
HTTP 201

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

GET {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "original"

# `Overwrite: F` refuses, the default replaces.
PUT {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
`mine`
HTTP 204

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Overwrite: F
[BasicAuth]
ncl-eve: {{app}}
HTTP 412

GET {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "mine"

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 204

GET {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "original"

# A folder with everything in it, then one without its members.
COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/full/
Depth: infinity
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

GET {{base_url}}/remote.php/dav/files/ncl-eve/full/sub/deep.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "deep"

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/shallow/
Depth: 0
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

PROPFIND {{base_url}}/remote.php/dav/files/ncl-eve/shallow/
Depth: 1
[BasicAuth]
ncl-eve: {{app}}
HTTP 207
[Asserts]
xpath "count(//*[local-name()='response'])" == 1

# Refusals that must not have cost the destination anything.
COPY {{base_url}}/remote.php/dav/files/ncl-eve/no-such.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 404

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/no-such-folder/x.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 409

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/src/sub/
[BasicAuth]
ncl-eve: {{app}}
HTTP 409

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/sub/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/src/
[BasicAuth]
ncl-eve: {{app}}
HTTP 409

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/src
[BasicAuth]
ncl-eve: {{app}}
HTTP 403

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/{{username}}/stolen.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 400

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 400

GET {{base_url}}/remote.php/dav/files/ncl-eve/src/sub/deep.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "deep"

GET {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
body == "original"


# ── 3. What is replaced goes to the trash ─────────────────────────

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-copy
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

PUT {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-copy/precious.txt
[BasicAuth]
ncl-eve: {{app}}
`precious`
HTTP 201

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-copy/
Overwrite: T
[BasicAuth]
ncl-eve: {{app}}
HTTP 204

GET {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-copy/precious.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 404

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-move
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

PUT {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-move/precious.txt
[BasicAuth]
ncl-eve: {{app}}
`precious`
HTTP 201

MOVE {{base_url}}/remote.php/dav/files/ncl-eve/shallow/
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/replaced-by-move/
Overwrite: T
[BasicAuth]
ncl-eve: {{app}}
HTTP 204

PROPFIND {{base_url}}/remote.php/dav/trashbin/ncl-eve/trash/
Depth: 1
[BasicAuth]
ncl-eve: {{app}}
HTTP 207
[Asserts]
xpath "boolean(//*[local-name()='trashbin-filename'][text()='replaced-by-copy'])" == true
xpath "boolean(//*[local-name()='trashbin-filename'][text()='replaced-by-move'])" == true
xpath "boolean(//*[local-name()='trashbin-filename'][text()='c d.txt'])" == true


# ── 4. MKCOL ──────────────────────────────────────────────────────

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 405

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/src
[BasicAuth]
ncl-eve: {{app}}
HTTP 405

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/no-such-folder/x
[BasicAuth]
ncl-eve: {{app}}
HTTP 409

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/with-body
Content-Type: text/plain
[BasicAuth]
ncl-eve: {{app}}
`a body this server does not understand`
HTTP 415

MKCOL {{base_url}}/remote.php/dav/files/ncl-eve/with-body
Content-Type: application/xml
[BasicAuth]
ncl-eve: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:mkcol xmlns:d="DAV:"/>
```
HTTP 400

PROPFIND {{base_url}}/remote.php/dav/files/ncl-eve/with-body
Depth: 0
[BasicAuth]
ncl-eve: {{app}}
HTTP 404


# ── 5. Locks ──────────────────────────────────────────────────────

LOCK {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Depth: 0
Timeout: Second-600
Content-Type: application/xml; charset=utf-8
[BasicAuth]
ncl-eve: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:">
  <D:lockscope><D:exclusive/></D:lockscope>
  <D:locktype><D:write/></D:locktype>
  <D:owner>an editor</D:owner>
</D:lockinfo>
```
HTTP 200
[Captures]
lock: xpath "string(//*[local-name()='locktoken']/*[local-name()='href'])"
[Asserts]
header "Lock-Token" == "<{{lock}}>"
xpath "string(//*[local-name()='lockroot']/*[local-name()='href'])" endsWith "/remote.php/dav/files/ncl-eve/c%20d.txt"

# Nobody else gets one, at either address.
LOCK {{base_url}}/webdav/c%20d.txt
Authorization: Bearer {{eve_token}}
Content-Type: application/xml; charset=utf-8
```
<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockinfo>
```
HTTP 423

# Every verb that changes the file needs the token.
PUT {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
`blocked`
HTTP 423

PUT {{base_url}}/webdav/c%20d.txt
Authorization: Bearer {{eve_token}}
`blocked`
HTTP 423

DELETE {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 423

MOVE {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/moved.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 423

MOVE {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 423

COPY {{base_url}}/remote.php/dav/files/ncl-eve/src/a%20b.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 423

PROPPATCH {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
ncl-eve: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:x="http://example.org/ns"><d:set><d:prop><x:color>red</x:color></d:prop></d:set></d:propertyupdate>
```
HTTP 423

# A copy FROM it changes nothing about it, and a star is the reader's own.
COPY {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Destination: {{base_url}}/remote.php/dav/files/ncl-eve/from-locked.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 201

PROPPATCH {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
ncl-eve: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:set><d:prop><oc:favorite>1</oc:favorite></d:prop></d:set></d:propertyupdate>
```
HTTP 207
[Asserts]
xpath "string(//*[local-name()='status'])" contains "200"

# With the token: refresh, write, set a property.
LOCK {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
If: (<{{lock}}>)
Timeout: Second-1200
[BasicAuth]
ncl-eve: {{app}}
HTTP 200
[Asserts]
xpath "string(//*[local-name()='locktoken']/*[local-name()='href'])" == {{lock}}

PUT {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
If: (<{{lock}}>)
[BasicAuth]
ncl-eve: {{app}}
`by the editor`
HTTP 204

PROPPATCH {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
If: (<{{lock}}>)
Content-Type: application/xml; charset=utf-8
[BasicAuth]
ncl-eve: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:x="http://example.org/ns"><d:set><d:prop><x:color>red</x:color></d:prop></d:set></d:propertyupdate>
```
HTTP 207
[Asserts]
xpath "string(//*[local-name()='status'])" contains "200"

# The wrong token ends nothing.
UNLOCK {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Lock-Token: <opaquelocktoken:00000000-0000-0000-0000-000000000000>
[BasicAuth]
ncl-eve: {{app}}
HTTP *
[Asserts]
status >= 400
status < 500

# Taken here, ended there: it is one lock.
UNLOCK {{base_url}}/webdav/c%20d.txt
Authorization: Bearer {{eve_token}}
Lock-Token: <{{lock}}>
HTTP 204

# Taken there, it holds here.
LOCK {{base_url}}/webdav/c%20d.txt
Authorization: Bearer {{eve_token}}
Content-Type: application/xml; charset=utf-8
```
<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockinfo>
```
HTTP 200
[Captures]
native_lock: xpath "string(//*[local-name()='locktoken']/*[local-name()='href'])"

DELETE {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 423

UNLOCK {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
Lock-Token: <{{native_lock}}>
[BasicAuth]
ncl-eve: {{app}}
HTTP 204

DELETE {{base_url}}/remote.php/dav/files/ncl-eve/c%20d.txt
[BasicAuth]
ncl-eve: {{app}}
HTTP 204


# ── 6. A viewer of a shared drive ─────────────────────────────────
# The drive is reached with its root folder's id after the account name.
# The name is put together in a variable because Hurl does not parse a `~`
# there (see nc_multidrive_move_regression.hurl).

POST {{base_url}}/api/drives
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "kind": "shared", "name": "ncl-shared", "owner": { "type": "user", "id": "{{eve_id}}" } }
HTTP 201
[Captures]
shared_id: jsonpath "$.id"
shared_root: jsonpath "$.root_folder_id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "ncl-vic", "password": "NclVicPassword1!", "email": "ncl-vic@example.com", "role": "user" }
HTTP 201
[Captures]
vic_id: jsonpath "$.user.id"

POST {{base_url}}/api/grants
Authorization: Bearer {{eve_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{vic_id}}" }, "resource": { "type": "drive", "id": "{{shared_id}}" }, "role": "viewer" }
HTTP 201

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "ncl-vic", "password": "NclVicPassword1!" }
HTTP 200
[Captures]
vic_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{vic_token}}
Content-Type: application/json
{ "label": "nc viewer" }
HTTP 200
[Captures]
vic_app: jsonpath "$.password"

GET {{base_url}}/ready
[Options]
variable: eve_shared=ncl-eve~{{shared_root}}
HTTP 200

GET {{base_url}}/ready
[Options]
variable: vic_shared=ncl-vic~{{shared_root}}
HTTP 200

PUT {{base_url}}/remote.php/dav/files/{{eve_shared}}/board.txt
[BasicAuth]
{{eve_shared}}: {{app}}
`for reading`
HTTP 201

GET {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
[BasicAuth]
{{vic_shared}}: {{vic_app}}
HTTP 200
[Asserts]
body == "for reading"

PROPPATCH {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
{{vic_shared}}: {{vic_app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:x="http://example.org/ns"><d:set><d:prop><x:color>graffiti</x:color></d:prop></d:set></d:propertyupdate>
```
HTTP 403

PROPFIND {{base_url}}/remote.php/dav/files/{{eve_shared}}/board.txt
Depth: 0
[BasicAuth]
{{eve_shared}}: {{app}}
HTTP 207
[Asserts]
xpath "//*[local-name()='color']" not exists

# The viewer's own star stays possible, and so does reading a checksum.
PROPPATCH {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
{{vic_shared}}: {{vic_app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:set><d:prop><oc:favorite>1</oc:favorite></d:prop></d:set></d:propertyupdate>
```
HTTP 207
[Asserts]
xpath "string(//*[local-name()='status'])" contains "200"

PATCH {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
X-Recalculate-Hash: sha1
[BasicAuth]
{{vic_shared}}: {{vic_app}}
HTTP 204
[Asserts]
header "OC-Checksum" startsWith "SHA1:"

# A viewer can neither lock a file against its editors nor copy into the
# drive.
LOCK {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
{{vic_shared}}: {{vic_app}}
```
<?xml version="1.0" encoding="utf-8"?>
<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockinfo>
```
HTTP 403

COPY {{base_url}}/remote.php/dav/files/{{vic_shared}}/board.txt
Destination: {{base_url}}/remote.php/dav/files/{{vic_shared}}/board-copy.txt
[BasicAuth]
{{vic_shared}}: {{vic_app}}
HTTP 403


# ── Cleanup ───────────────────────────────────────────────────────

# The drives of a deleted user go to the admin, trash included. Later
# scenarios look for their own item on the first page of the admin's trash,
# so leave none.
DELETE {{base_url}}/api/trash/empty
Authorization: Bearer {{eve_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{vic_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{eve_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
