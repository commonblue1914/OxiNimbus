# =============================================================
# OxiNimbus multi-tenant — comments and suggested edits (M4)
# =============================================================
# On in every organization until its administrator turns it off. Each
# organization has a member called `cm-member`: A's owner mentions that
# name, and only A's is told. B finds nothing of A's discussion through
# any door, even naming A's comment from a file of its own. A turns
# comments off: A is refused, B carries on. A's member suggests an edit
# that A's owner accepts. run.sh checks the rows and the audit lines.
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


# ── 1. On by default, in every organization ───────────────────

GET {{base_url}}/api/comments/status
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

GET {{base_url}}/api/comments/status
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true


# ── 2. The same username in both organizations ────────────────

POST {{base_url}}/api/admin/users
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "username": "cm-member", "password": "CommentMemberA1!", "email": "cm-member@a.test", "role": "user" }
HTTP 201
[Captures]
a_member: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "username": "cm-member", "password": "CommentMemberB1!", "email": "cm-member@b.test", "role": "user" }
HTTP 201
[Captures]
b_member: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Host: {{a_host}}
Content-Type: application/json
{ "username": "cm-member", "password": "CommentMemberA1!" }
HTTP 200
[Captures]
a_member_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "cm-member", "password": "CommentMemberB1!" }
HTTP 200
[Captures]
b_member_token: jsonpath "$.access_token"


# ── 3. In A: a thread, a mention, a reply ─────────────────────

GET {{base_url}}/api/folders
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
[Captures]
a_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Host: {{a_host}}
Authorization: Bearer {{a_token}}
[MultipartFormData]
folder_id: {{a_home}}
file: file,fixtures/comment-note.txt; text/plain
HTTP 201
[Captures]
a_txt: jsonpath "$.id"

POST {{base_url}}/api/grants
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{a_member}}" }, "resource": { "type": "file", "id": "{{a_txt}}" }, "role": "commenter" }
HTTP 201

POST {{base_url}}/api/files/{{a_txt}}/comments
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "body": "@cm-member please check the greeting", "anchor": { "quote": "Hello" } }
HTTP 201
[Asserts]
jsonpath "$.comment.mentions" count == 1
jsonpath "$.comment.mentions[0]" == "{{a_member}}"
jsonpath "$.unreachable_mentions" count == 0
[Captures]
a_thread: jsonpath "$.comment.id"

# A's member is told (the bell answers in multi-tenant mode)…
GET {{base_url}}/api/notifications
Host: {{a_host}}
Authorization: Bearer {{a_member_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.kind == 'comment_mentioned')].payload.thread_id" == "{{a_thread}}"

# …B's member of the same name is not.
GET {{base_url}}/api/notifications
Host: {{b_host}}
Authorization: Bearer {{b_member_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0

POST {{base_url}}/api/files/{{a_txt}}/comments
Host: {{a_host}}
Authorization: Bearer {{a_member_token}}
Content-Type: application/json
{ "body": "Checked, fine", "thread_id": "{{a_thread}}" }
HTTP 201


# ── 4. B finds nothing of A's ─────────────────────────────────

GET {{base_url}}/api/files/{{a_txt}}/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

POST {{base_url}}/api/files/{{a_txt}}/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "body": "from across the fence" }
HTTP 404

GET {{base_url}}/api/files/{{a_txt}}/suggestions
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

# B's own file, naming A's comment: still nothing.
GET {{base_url}}/api/folders
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Captures]
b_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Host: {{b_host}}
Authorization: Bearer {{b_token}}
[MultipartFormData]
folder_id: {{b_home}}
file: file,fixtures/comment-note.txt; text/plain
HTTP 201
[Captures]
b_txt: jsonpath "$.id"

DELETE {{base_url}}/api/files/{{b_txt}}/comments/{{a_thread}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 404

POST {{base_url}}/api/files/{{b_txt}}/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "body": "reply into A's thread", "thread_id": "{{a_thread}}" }
HTTP 404

GET {{base_url}}/api/files/{{b_txt}}/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.threads" count == 0


# ── 5. A turns comments off; B carries on ─────────────────────

PUT {{base_url}}/api/admin/tenant/comments
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/files/{{a_txt}}/comments
Host: {{a_host}}
Authorization: Bearer {{a_member_token}}
HTTP 403

GET {{base_url}}/api/comments/status
Host: {{b_host}}
Authorization: Bearer {{b_member_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

GET {{base_url}}/api/admin/tenant/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.updated_at" == null

POST {{base_url}}/api/files/{{b_txt}}/comments
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{ "body": "B's own note" }
HTTP 201

PUT {{base_url}}/api/admin/tenant/comments
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200


# ── 6. A suggested edit, accepted in A ────────────────────────

GET {{base_url}}/api/files/{{a_txt}}/suggestions
Host: {{a_host}}
Authorization: Bearer {{a_member_token}}
HTTP 200
[Asserts]
jsonpath "$.can_suggest" == true
jsonpath "$.can_review" == false
[Captures]
a_hash: jsonpath "$.content_hash"

POST {{base_url}}/api/files/{{a_txt}}/suggestions
Host: {{a_host}}
Authorization: Bearer {{a_member_token}}
Content-Type: application/json
{ "base_content_hash": "{{a_hash}}", "proposed_text": "Hello from organization A.\n" }
HTTP 201
[Captures]
a_sugg: jsonpath "$.suggestion.id"

# B cannot decide A's suggestion, even from B's own file.
POST {{base_url}}/api/files/{{b_txt}}/suggestions/{{a_sugg}}/accept
Host: {{b_host}}
Authorization: Bearer {{b_token}}
Content-Type: application/json
{}
HTTP 404

POST {{base_url}}/api/files/{{a_txt}}/suggestions/{{a_sugg}}/accept
Host: {{a_host}}
Authorization: Bearer {{a_token}}
Content-Type: application/json
{}
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "accepted"

GET {{base_url}}/api/files/{{a_txt}}
Host: {{a_host}}
Authorization: Bearer {{a_token}}
HTTP 200
```
Hello from organization A.
```

# B's copy of the same starting file is untouched.
GET {{base_url}}/api/files/{{b_txt}}
Host: {{b_host}}
Authorization: Bearer {{b_token}}
HTTP 200
[Asserts]
body == "Hello there, this is a note to discuss.\n"
