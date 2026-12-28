# =============================================================
# OxiCloud – resilience to a malformed PDF upload
#
# Documents are read for search in a helper process
# (`document_reader.rs`), and `tests/document_text_helper.rs` pins
# what comes back when that ends badly. This scenario is the
# integration pin on top: a malformed PDF traversing the whole
# upload → store → retrieve → thumbnail-probe chain must not take
# the server down, poison the file row, or break downstream reads.
#
# What's exercised:
#   - Upload path: multipart POST with a byte sequence that
#     starts with `%PDF-1.4` but is truncated/malformed deeper
#     in. The CDC chunk store is content-blind — any bytes are
#     storable — so the upload must succeed.
#   - Inline fetch: the stored bytes come back verbatim.
#   - Thumbnail endpoint: a PDF isn't an image or a video, so
#     the handler returns 204 (`is_supported_image` + `is_supported_video`
#     both false — not an error, "no thumbnail available").
#     Must not try to decode the PDF content.
#   - Search-index text extraction (fires async off the lifecycle
#     hook): the helper reports a pdf-extract panic as
#     `ExtractedText::Failed`. No visible failure here.
#   - Name-based search: content extraction failing MUST NOT
#     prevent FILENAME indexing. The file is renamed to a
#     unique needle (`broken-pdf-needle-xyzzy-aaa.pdf`), and a
#     subsequent search must surface it. If the extractor
#     panic ever started propagating up and aborting the
#     indexing path (instead of being caught per-document),
#     this search would return 0 results and the test would
#     flag that regression immediately.
#   - A PDF whose form draws itself: reading it ends the process
#     that does. The server must still answer afterwards, and find
#     the next file by its CONTENT, so its indexing worker is
#     alive too.
#
# Fixture: `tests/fixtures/broken.pdf` — 430 bytes, starts with a
# valid PDF-1.4 header, structurally malformed thereafter.
# Preserved as a known-bad input so the resilience path has a
# stable regression target.
#
# Fixture: `tests/fixtures/self-drawing.pdf` — one page, one form
# XObject that draws itself, made by
#   cargo test --features dev --test document_text_helper \
#        write_the_fixture -- --ignored
#
# Prerequisites: setup.hurl must have run (admin user exists).
#
# Run:
#   hurl --variables-file tests/api/test.env --file-root tests \
#        --test tests/api/broken_pdf_resilience.hurl
# =============================================================


# ─────────────────────────────────────────────────────────────
# Step 1 – Login
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/auth/login
Content-Type: application/json
{
  "username": "{{username}}",
  "password": "{{password}}"
}

HTTP 200
[Captures]
token: jsonpath "$.access_token"


# ─────────────────────────────────────────────────────────────
# Step 2 – Working folder
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/folders
Authorization: Bearer {{token}}
Content-Type: application/json
{
  "name": "hurl-broken-pdf"
}

HTTP 201
[Captures]
folder_id: jsonpath "$.id"


# ─────────────────────────────────────────────────────────────
# Step 3 – Upload the malformed PDF. The upload path is bytes-
# transparent (CDC + content-address, no format validation), so
# this must succeed with 201. If this starts failing with a 4xx,
# someone added upload-time content inspection that would also
# reject every other opaque binary; worth investigating.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/upload
Authorization: Bearer {{token}}
[MultipartFormData]
folder_id: {{folder_id}}
file: file,fixtures/broken.pdf; application/pdf

HTTP 201
[Captures]
file_id: jsonpath "$.id"
file_size: jsonpath "$.size"
[Asserts]
jsonpath "$.mime_type" == "application/pdf"


# ─────────────────────────────────────────────────────────────
# Step 3b – Rename to a filename containing a unique needle that
# nothing else in the suite's upload set uses. The search
# assertion below keys off this string; a shared fixture name
# would collide with other scenarios' files sharing the same
# content hash or name token.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/files/{{file_id}}/rename
Authorization: Bearer {{token}}
Content-Type: application/json
{ "name": "broken-pdf-needle-xyzzy-aaa.pdf" }

HTTP 200


# ─────────────────────────────────────────────────────────────
# Step 4 – Inline fetch. Bytes come back verbatim via the
# content-addressable store — no transformation, no decode. Must
# return 200 with `application/pdf` content-type. The X-Oxicloud-
# Cache header is omitted on first fetch assertions (timing
# depends on cache tier state; `cache_header.hurl` is the pin
# for the header contract).
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{file_id}}?inline=true
Authorization: Bearer {{token}}

HTTP 200
[Asserts]
header "Content-Type" == "application/pdf"
header "Content-Length" == "{{file_size}}"


# ─────────────────────────────────────────────────────────────
# Step 5 – Thumbnail probe. A PDF isn't matched by
# `is_supported_image` or `is_supported_video`, so the handler
# returns 204 (No Content) rather than running any decoder on
# the malformed bytes. If this ever returns 200 for a PDF, the
# thumbnail service grew PDF rendering — great, but then this
# test needs to be refined to assert that the rendering handled
# the malformed input gracefully (likely 204 or 500 with no
# process crash).
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{file_id}}/thumbnail/preview
Authorization: Bearer {{token}}
Accept: image/webp

HTTP 204


# ─────────────────────────────────────────────────────────────
# Step 6 – Second inline fetch, after any async hooks (text
# extraction, lifecycle processing) have had a chance to touch
# the row. If an extractor panic poisoned something DB-side, a
# subsequent read would error out. Server must still return the
# bytes.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{file_id}}?inline=true
Authorization: Bearer {{token}}

HTTP 200
[Asserts]
header "Content-Type" == "application/pdf"
header "Content-Length" == "{{file_size}}"


# ─────────────────────────────────────────────────────────────
# Step 7 – (dropped) — the row-survives-async-hooks property we
# wanted to pin is already covered by step 6: the second inline
# fetch returns the bytes with `Content-Type: application/pdf`
# after any lifecycle hooks have run. Nothing more to assert
# here without listing the folder.
#
# ⚠ The original reason given for dropping it has EXPIRED. It read:
# "`/api/files/{id}/metadata` returns EXIF image metadata, so a PDF
# response there is just `{message}`". Since 2026-10 that endpoint
# also serves document creation dates, so a VALID pdf does return a
# row. This fixture is malformed on purpose, so it still reports
# nothing — but the premise no longer generalises, and anyone
# reinstating this step should assert the absence of a claimed date
# rather than assume the endpoint cannot produce one.
#
# ─────────────────────────────────────────────────────────────
# Step 8 – Name-based search. The real resilience assertion:
# even though the PDF content extractor rejects the malformed
# body, the FILENAME path through the search index must still work.
# Content-extraction failure MUST NOT prevent name indexing;
# otherwise a broken-document upload would silently become
# invisible in search.
#
# `[Options] delay: 2500ms` matches the pattern in
# `search_basic.hurl`: the content-index worker is async with a
# default `OXICLOUD_CONTENT_INDEX_FLUSH_MS = 1500ms`; a 2.5-
# second wait drains it comfortably on CI. Raise if a slower
# machine flakes.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/search?query=broken-pdf-needle-xyzzy
Authorization: Bearer {{token}}
[Options]
delay: 2500ms

HTTP 200
[Asserts]
jsonpath "$.items" count >= 1
body contains "{{file_id}}"


# ─────────────────────────────────────────────────────────────
# Step 9 – The self-drawing PDF, and a text file right behind it in
# the indexing queue. The worker takes the queue in order, so when the
# text is found the PDF has been read before it.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/upload
Authorization: Bearer {{token}}
[MultipartFormData]
folder_id: {{folder_id}}
file: file,fixtures/self-drawing.pdf; application/pdf

HTTP 201
[Captures]
self_drawing_id: jsonpath "$.id"


PUT {{base_url}}/webdav/hurl-broken-pdf/note.txt
Authorization: Bearer {{token}}
Content-Type: text/plain
`the turnipledger comes after it`

HTTP 201


# Asked once, after a wait: an empty answer would stay in the search
# cache.
GET {{base_url}}/api/search?query=turnipledger
Authorization: Bearer {{token}}
[Options]
delay: 4000ms

HTTP 200
[Asserts]
jsonpath "$.items" count == 1
jsonpath "$.items[0].resource.name" == "note.txt"


# Found by its name, and still there to download.
GET {{base_url}}/api/search?query=self-drawing
Authorization: Bearer {{token}}

HTTP 200
[Asserts]
body contains "{{self_drawing_id}}"


GET {{base_url}}/api/files/{{self_drawing_id}}?inline=true
Authorization: Bearer {{token}}

HTTP 200
[Asserts]
header "Content-Type" == "application/pdf"


# ─────────────────────────────────────────────────────────────
# Step 10 – Cleanup. Standard teardown so re-runs or sibling
# scenarios don't see this folder lingering.
# ─────────────────────────────────────────────────────────────
DELETE {{base_url}}/api/folders/{{folder_id}}
Authorization: Bearer {{token}}

HTTP *
