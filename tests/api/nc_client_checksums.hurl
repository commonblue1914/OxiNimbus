# =============================================================
# OxiCloud — what rclone (`vendor = nextcloud`) needs from an upload
# =============================================================
# Multi-tenant fork, M2 phase E follow-up. rclone's Nextcloud mode failed
# on every file, small or large, and an rclone sync that had an error
# deletes nothing on the other side. The requests below are the ones it
# sends. Pins:
#   1. the URL of a chunked upload may end in a slash, on every verb. It
#      was a 404, so no file over 10 MiB arrived;
#   2. `PATCH` + `X-Recalculate-Hash` answers with the file's checksum. It
#      was a 400, and rclone then deletes the file it has just stored;
#   3. listings carry the checksums that are known (`oc:checksums`), so a
#      client need not ask;
#   4. an upload that does not match its own `OC-Checksum` is refused and
#      leaves the file as it was, whole or in chunks;
#   5. a checksum is for those who may read the file.
#
# The digests are sha1sum / md5sum of the literal bodies.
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
{ "username": "nck-dee", "password": "NckDeePassword1!", "email": "nck-dee@example.com", "role": "user" }
HTTP 201
[Captures]
dee_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "nck-dee", "password": "NckDeePassword1!" }
HTTP 200
[Captures]
dee_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/app-passwords
Authorization: Bearer {{dee_token}}
Content-Type: application/json
{ "label": "nc client checksums" }
HTTP 200
[Captures]
app: jsonpath "$.password"


# ── 1. A chunked upload, addressed as rclone does ─────────────────

# It first removes what an interrupted run may have left: nothing here,
# and any 4xx is fine with it.
DELETE {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/
[BasicAuth]
nck-dee: {{app}}
HTTP *
[Asserts]
status < 500

MKCOL {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/
[BasicAuth]
nck-dee: {{app}}
HTTP 201

# Chunks are named by their byte range.
PUT {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/000000000000000-000000000000010
[BasicAuth]
nck-dee: {{app}}
`part one, `
HTTP 201

PUT {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/000000000000010-000000000000018
[BasicAuth]
nck-dee: {{app}}
`part two`
HTTP 201

PROPFIND {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/
Depth: 1
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Asserts]
xpath "count(//*[local-name()='response'])" == 3

# 4. Damaged on the way: refused, and the chunks stay for another try.
MOVE {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/.file
Destination: {{base_url}}/remote.php/dav/files/nck-dee/big.bin
OC-Checksum: SHA1:0000000000000000000000000000000000000000
[BasicAuth]
nck-dee: {{app}}
HTTP 400

PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/big.bin
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 404

MOVE {{base_url}}/remote.php/dav/uploads/nck-dee/rclone-chunked-upload-1/.file
Destination: {{base_url}}/remote.php/dav/files/nck-dee/big.bin
X-OC-Mtime: 1700000001
OC-Checksum: SHA1:ccd946d5363e0040000de69113ba02f66350cc98
[BasicAuth]
nck-dee: {{app}}
HTTP 201
X-OC-Mtime: accepted

# 3. What it compares next, in one listing.
PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/
Depth: 1
Content-Type: application/xml; charset=utf-8
[BasicAuth]
nck-dee: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><d:getcontentlength/><oc:checksums/></d:prop></d:propfind>
```
HTTP 207
[Asserts]
xpath "string(//*[local-name()='response'][*[local-name()='href' and contains(., 'big.bin')]]//*[local-name()='checksums']/*[local-name()='checksum'])" == "SHA1:ccd946d5363e0040000de69113ba02f66350cc98"
xpath "string(//*[local-name()='response'][*[local-name()='href' and contains(., 'big.bin')]]//*[local-name()='getcontentlength'])" == "18"

GET {{base_url}}/remote.php/dav/files/nck-dee/big.bin
[BasicAuth]
nck-dee: {{app}}
HTTP 200
[Asserts]
body == "part one, part two"

# DELETE of an upload session, with the slash.
MKCOL {{base_url}}/remote.php/dav/uploads/nck-dee/given-up/
[BasicAuth]
nck-dee: {{app}}
HTTP 201

DELETE {{base_url}}/remote.php/dav/uploads/nck-dee/given-up/
[BasicAuth]
nck-dee: {{app}}
HTTP 204

PROPFIND {{base_url}}/remote.php/dav/uploads/nck-dee/given-up/
Depth: 1
[BasicAuth]
nck-dee: {{app}}
HTTP 404


# ── 2, 3. Asking for a checksum ───────────────────────────────────

PUT {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
[BasicAuth]
nck-dee: {{app}}
`checksum me`
HTTP 201

# Nobody has computed one: the property is left out, not empty.
PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Captures]
sum_etag: xpath "string(//*[local-name()='getetag'])"
[Asserts]
xpath "//*[local-name()='checksums']" not exists

PATCH {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
X-Recalculate-Hash: sha1
[BasicAuth]
nck-dee: {{app}}
HTTP 204
OC-Checksum: SHA1:00337cfb20489c72b736b268fdba32c027bdd62b

PATCH {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
X-Recalculate-Hash: MD5
[BasicAuth]
nck-dee: {{app}}
HTTP 204
OC-Checksum: MD5:f11c72a98bf0b6e31f0b0af786a43ba7

# From now on both are in the listing; asking changed nothing else.
PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Asserts]
xpath "string(//*[local-name()='checksums']/*[local-name()='checksum'])" == "SHA1:00337cfb20489c72b736b268fdba32c027bdd62b MD5:f11c72a98bf0b6e31f0b0af786a43ba7"
xpath "string(//*[local-name()='getetag'])" == {{sum_etag}}

# A copy is the same content: known without reading it again.
COPY {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
Destination: {{base_url}}/remote.php/dav/files/nck-dee/sum-copy.txt
[BasicAuth]
nck-dee: {{app}}
HTTP 201

PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/sum-copy.txt
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Asserts]
xpath "string(//*[local-name()='checksums']/*[local-name()='checksum'])" startsWith "SHA1:00337cfb20489c72b736b268fdba32c027bdd62b"

# New content, new checksum: the old one must not stick to the file.
PUT {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
[BasicAuth]
nck-dee: {{app}}
`changed`
HTTP 204

PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Asserts]
xpath "//*[local-name()='checksums']" not exists

PATCH {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
X-Recalculate-Hash: sha1
[BasicAuth]
nck-dee: {{app}}
HTTP 204
OC-Checksum: SHA1:37c6c57bedf4305ef41249c1794760b5cb8fad17

PATCH {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
X-Recalculate-Hash: crc32
[BasicAuth]
nck-dee: {{app}}
HTTP 400

PATCH {{base_url}}/remote.php/dav/files/nck-dee/no-such.txt
X-Recalculate-Hash: sha1
[BasicAuth]
nck-dee: {{app}}
HTTP 404

# `oc:checksums` is the server's to say, not a client's.
PROPPATCH {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
Content-Type: application/xml; charset=utf-8
[BasicAuth]
nck-dee: {{app}}
```
<?xml version="1.0" encoding="utf-8"?>
<d:propertyupdate xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:set><d:prop><oc:checksums>SHA1:forged</oc:checksums></d:prop></d:set></d:propertyupdate>
```
HTTP 207
[Asserts]
xpath "string(//*[local-name()='status'])" contains "403"


# ── 4. A checksum sent with a whole-file PUT ──────────────────────

PUT {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
OC-Checksum: SHA1:00337cfb20489c72b736b268fdba32c027bdd62b
[BasicAuth]
nck-dee: {{app}}
`damaged on the way`
HTTP 400

GET {{base_url}}/remote.php/dav/files/nck-dee/sum.txt
[BasicAuth]
nck-dee: {{app}}
HTTP 200
[Asserts]
body == "changed"

PUT {{base_url}}/remote.php/dav/files/nck-dee/put.txt
OC-Checksum: MD5:8977dfac2f8e04cb96e66882235f5aba
[BasicAuth]
nck-dee: {{app}}
`changed`
HTTP 201

# The same content as sum.txt, whose SHA-1 was asked for above: one row
# per content, so both digests are known for both files.
PROPFIND {{base_url}}/remote.php/dav/files/nck-dee/put.txt
Depth: 0
[BasicAuth]
nck-dee: {{app}}
HTTP 207
[Asserts]
xpath "string(//*[local-name()='checksums']/*[local-name()='checksum'])" == "SHA1:37c6c57bedf4305ef41249c1794760b5cb8fad17 MD5:8977dfac2f8e04cb96e66882235f5aba"

# One this server cannot compute is ignored, as Nextcloud ignores it.
PUT {{base_url}}/remote.php/dav/files/nck-dee/odd.txt
OC-Checksum: SHA3-256:00
[BasicAuth]
nck-dee: {{app}}
`odd`
HTTP 201


# ── 5. Who may ask ────────────────────────────────────────────────

# An account sees its own tree only; the URL of another one is refused
# before any file is looked up.
PATCH {{base_url}}/remote.php/dav/files/{{username}}/sum.txt
X-Recalculate-Hash: sha1
[BasicAuth]
nck-dee: {{app}}
HTTP *
[Asserts]
status >= 403
status <= 404
header "OC-Checksum" not exists

# The drives of a deleted user go to the admin, trash included. Later
# scenarios look for their own item on the first page of the admin's trash,
# so leave none.
DELETE {{base_url}}/api/trash/empty
Authorization: Bearer {{dee_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{dee_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
