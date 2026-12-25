# =============================================================
# OxiNimbus — comments and suggested edits on files (M4)
# =============================================================
# Threads, replies, @mentions, resolving and moderation on a file; and
# suggested edits that someone who may change the file accepts or
# rejects, with a three-way merge when the file moved on meanwhile.
# On for every organization unless an administrator turns it off.
#
# Pins, in order:
#   1. The switch: on by default, admin-only with a closed body; any
#      member can read whether it is on.
#   2. Who may do what: the owner may comment, moderate and review; a
#      viewer may read but not write; a stranger gets 404 (the file's
#      existence stays hidden); a secure viewer (view-only sharing) gets
#      403 — they see watermarked pages, never the discussion.
#   3. A thread with a quoted anchor and mentions: only a person who can
#      read the file is mentioned and told; a stranger's name comes back
#      unreachable and they are told nothing.
#   4. Replies tell earlier participants; edit is the author's only;
#      resolve and reopen; a moderator's delete keeps the thread's shape.
#   5. Bad input: empty text, an anchor on a reply, an unknown field.
#   6. Suggested edits: a commenter proposes, cannot accept; a viewer
#      cannot propose; unknown base 412, no change 400; the owner
#      accepts and the file holds the text; the author is told.
#   7. Merges: two edits from the same base on different lines merge
#      cleanly (accepted by an editor, not the owner); two on the same
#      line conflict (409 SuggestionConflict), the author updates from
#      the server's merge, the owner rejects with a note.
#   8. Withdraw, once.
#   9. Off: every door refuses (403), nothing is deleted; back on, all
#      of it is still there.
#
# Self-contained: own users and file, removed at the end. Leaves the
# default tenant with comments on and secure view off. Fixtures are
# synthetic.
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
{ "username": "cm-olga", "password": "CmOlgaPassword1!", "email": "cm-olga@example.com", "role": "user" }
HTTP 201
[Captures]
olga_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "cm-ed", "password": "CmEdPassword1!", "email": "cm-ed@example.com", "role": "user" }
HTTP 201
[Captures]
ed_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "cm-cat", "password": "CmCatPassword1!", "email": "cm-cat@example.com", "role": "user" }
HTTP 201
[Captures]
cat_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "cm-val", "password": "CmValPassword1!", "email": "cm-val@example.com", "role": "user" }
HTTP 201
[Captures]
val_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "cm-sue", "password": "CmSuePassword1!", "email": "cm-sue@example.com", "role": "user" }
HTTP 201
[Captures]
sue_id: jsonpath "$.user.id"

POST {{base_url}}/api/admin/users
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "username": "cm-stan", "password": "CmStanPassword1!", "email": "cm-stan@example.com", "role": "user" }
HTTP 201
[Captures]
stan_id: jsonpath "$.user.id"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-olga", "password": "CmOlgaPassword1!" }
HTTP 200
[Captures]
olga_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-ed", "password": "CmEdPassword1!" }
HTTP 200
[Captures]
ed_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-cat", "password": "CmCatPassword1!" }
HTTP 200
[Captures]
cat_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-val", "password": "CmValPassword1!" }
HTTP 200
[Captures]
val_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-sue", "password": "CmSuePassword1!" }
HTTP 200
[Captures]
sue_token: jsonpath "$.access_token"

POST {{base_url}}/api/auth/login
Content-Type: application/json
{ "username": "cm-stan", "password": "CmStanPassword1!" }
HTTP 200
[Captures]
stan_token: jsonpath "$.access_token"

GET {{base_url}}/api/folders
Authorization: Bearer {{olga_token}}
HTTP 200
[Captures]
olga_home: jsonpath "$[0].id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{olga_token}}
[MultipartFormData]
folder_id: {{olga_home}}
file: file,fixtures/hello.txt; text/plain
HTTP 201
[Captures]
txt_id: jsonpath "$.id"

POST {{base_url}}/api/files/upload
Authorization: Bearer {{olga_token}}
[MultipartFormData]
folder_id: {{olga_home}}
file: file,fixtures/blue-image.png; image/png
HTTP 201
[Captures]
png_id: jsonpath "$.id"

# Ed may edit, Cat may comment, Val may only view.
POST {{base_url}}/api/grants
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{ed_id}}" }, "resource": { "type": "file", "id": "{{txt_id}}" }, "role": "editor" }
HTTP 201

POST {{base_url}}/api/grants
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{cat_id}}" }, "resource": { "type": "file", "id": "{{txt_id}}" }, "role": "commenter" }
HTTP 201
[Asserts]
jsonpath "$.grants[0].role" == "commenter"

POST {{base_url}}/api/grants
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{val_id}}" }, "resource": { "type": "file", "id": "{{txt_id}}" }, "role": "viewer" }
HTTP 201


# ─────────────────────────────────────────────────────────────
# 1 — The switch.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{admin_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.default_enabled" == true

GET {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{olga_token}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 403

PUT {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true, "moderated": true }
HTTP 422

# Any member may ask (the web app shows the Comments button by it), and
# gets the switch alone: no who, no when.
GET {{base_url}}/api/comments/status
Authorization: Bearer {{val_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == true
jsonpath "$.updated_by" not exists


# ─────────────────────────────────────────────────────────────
# 2 — Who may do what.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.threads" count == 0
jsonpath "$.can_comment" == true
jsonpath "$.can_moderate" == true
jsonpath "$.can_review" == true
jsonpath "$.suggestions_supported" == true
jsonpath "$.open_suggestions" == 0
jsonpath "$.content_hash" matches "^[0-9a-f]{64}$"
[Captures]
hash0: jsonpath "$.content_hash"

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.can_comment" == true
jsonpath "$.can_moderate" == false
jsonpath "$.can_review" == false

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{val_token}}
HTTP 200
[Asserts]
jsonpath "$.can_comment" == false
jsonpath "$.can_review" == false

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{val_token}}
Content-Type: application/json
{ "body": "a viewer cannot write" }
HTTP 403

# A stranger is not told the file exists, by either door.
GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{stan_token}}
HTTP 404

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{stan_token}}
Content-Type: application/json
{ "body": "hello?" }
HTTP 404

GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{stan_token}}
HTTP 404

# A picture takes comments but not suggested edits.
GET {{base_url}}/api/files/{{png_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.suggestions_supported" == false

# A secure viewer (M3 view-only sharing) sees watermarked pages and
# nothing else: the discussion would hand them the file's text in
# quotes, so it answers 403 (they may know the file exists).
PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200

POST {{base_url}}/api/grants
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "subject": { "type": "user", "id": "{{sue_id}}" }, "resource": { "type": "file", "id": "{{txt_id}}" }, "role": "secure_viewer" }
HTTP 201

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{sue_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{sue_token}}
Content-Type: application/json
{ "body": "let me in" }
HTTP 403

GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{sue_token}}
HTTP 403

PUT {{base_url}}/api/admin/tenant/secure-view
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200


# ─────────────────────────────────────────────────────────────
# 3 — A thread with an anchor and mentions.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "@cm-cat is this greeting right? cc @cm-stan", "anchor": { "quote": "Hello from", "start_line": 1 } }
HTTP 201
[Asserts]
jsonpath "$.comment.thread_id" == null
jsonpath "$.comment.mentions" count == 1
jsonpath "$.comment.mentions[0]" == "{{cat_id}}"
jsonpath "$.unreachable_mentions" count == 1
jsonpath "$.unreachable_mentions[0]" == "cm-stan"
# People carry names, never an e-mail address.
body not contains "@example.com"
[Captures]
thread1: jsonpath "$.comment.id"

GET {{base_url}}/api/notifications
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.kind == 'comment_mentioned')].payload.thread_id" == "{{thread1}}"
jsonpath "$.items[?(@.kind == 'comment_mentioned')].payload.file_id" == "{{txt_id}}"
jsonpath "$.items[?(@.kind == 'comment_mentioned')].payload.excerpt" contains "is this greeting right?"

# A stranger named in a comment is told nothing: no name, no excerpt.
GET {{base_url}}/api/notifications
Authorization: Bearer {{stan_token}}
HTTP 200
[Asserts]
jsonpath "$.items" count == 0

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{val_token}}
HTTP 200
[Asserts]
jsonpath "$.threads" count == 1
jsonpath "$.threads[0].id" == "{{thread1}}"
jsonpath "$.threads[0].anchor.quote" == "Hello from"
jsonpath "$.threads[0].anchor.start_line" == 1
jsonpath "$.threads[0].version.state" == "current"
jsonpath "$.threads[0].resolved" == false
body not contains "@example.com"


# ─────────────────────────────────────────────────────────────
# 4 — Replies, edits, resolving, moderation.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "body": "Looks fine to me", "thread_id": "{{thread1}}" }
HTTP 201
[Asserts]
jsonpath "$.comment.thread_id" == "{{thread1}}"
[Captures]
reply1: jsonpath "$.comment.id"

# The thread's earlier participant (Olga) is told about the reply.
GET {{base_url}}/api/notifications
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.kind == 'comment_replied')].payload.comment_id" == "{{reply1}}"
jsonpath "$.items[?(@.kind == 'comment_replied')].payload.actor_id" == "{{cat_id}}"

# A reply to a reply joins the thread.
POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "Thanks", "thread_id": "{{reply1}}" }
HTTP 201
[Asserts]
jsonpath "$.comment.thread_id" == "{{thread1}}"

PATCH {{base_url}}/api/files/{{txt_id}}/comments/{{reply1}}
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "body": "Looks fine to me now" }
HTTP 200
[Asserts]
jsonpath "$.comment.body" == "Looks fine to me now"
jsonpath "$.comment.edited_at" exists

# Only its author changes a comment, whatever else they may do.
PATCH {{base_url}}/api/files/{{txt_id}}/comments/{{thread1}}
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "body": "rewritten by someone else" }
HTTP 403

# Deleting someone else's comment takes the right to manage the file.
DELETE {{base_url}}/api/files/{{txt_id}}/comments/{{thread1}}
Authorization: Bearer {{cat_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/comments/{{reply1}}/resolve
Authorization: Bearer {{cat_token}}
HTTP 204

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.threads[0].resolved" == true
jsonpath "$.threads[0].resolved_by" == "{{cat_id}}"
jsonpath "$.threads[0].replies" count == 2

# A viewer cannot resolve or reopen.
POST {{base_url}}/api/files/{{txt_id}}/comments/{{thread1}}/reopen
Authorization: Bearer {{val_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/comments/{{thread1}}/reopen
Authorization: Bearer {{olga_token}}
HTTP 204

# The owner moderates: Cat's reply loses its text, keeps its place.
DELETE {{base_url}}/api/files/{{txt_id}}/comments/{{reply1}}
Authorization: Bearer {{olga_token}}
HTTP 204

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.threads[0].resolved" == false
jsonpath "$.threads[0].replies" count == 2
jsonpath "$.threads[0].replies[0].id" == "{{reply1}}"
jsonpath "$.threads[0].replies[0].deleted" == true
jsonpath "$.threads[0].replies[0].moderated" == true
jsonpath "$.threads[0].replies[0].body" == ""
body not contains "Looks fine to me now"

# A deleted comment cannot be edited back.
PATCH {{base_url}}/api/files/{{txt_id}}/comments/{{reply1}}
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "body": "undo" }
HTTP 404

# A comment is addressed through its own file only.
GET {{base_url}}/api/files/{{png_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.threads" count == 0

DELETE {{base_url}}/api/files/{{png_id}}/comments/{{thread1}}
Authorization: Bearer {{olga_token}}
HTTP 404


# ─────────────────────────────────────────────────────────────
# 5 — Bad input.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "   " }
HTTP 400

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "a reply", "thread_id": "{{thread1}}", "anchor": { "quote": "x" } }
HTTP 400

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "hi", "pinned": true }
HTTP 422

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "to nowhere", "thread_id": "00000000-0000-0000-0000-000000000001" }
HTTP 404


# ─────────────────────────────────────────────────────────────
# 6 — Suggested edits: propose, refuse, accept.
# ─────────────────────────────────────────────────────────────
GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.can_suggest" == true
jsonpath "$.can_review" == false
jsonpath "$.supported" == true
jsonpath "$.content_hash" == "{{hash0}}"

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{val_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash0}}", "proposed_text": "a viewer's idea\n" }
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash0}}", "proposed_text": "Hello from OxiCloud Hurl tests.\n" }
HTTP 400

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "0000000000000000000000000000000000000000000000000000000000000000", "proposed_text": "anything\n" }
HTTP 412

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash0}}", "proposed_text": "alpha\nbravo\ncharlie\ndelta\necho\n", "summary": "Five lines to work on, @cm-olga" }
HTTP 201
[Asserts]
jsonpath "$.suggestion.status" == "open"
jsonpath "$.suggestion.behind" == false
jsonpath "$.suggestion.author_id" == "{{cat_id}}"
jsonpath "$.suggestion.proposed_size" == 31
jsonpath "$.merge" == "up_to_date"
jsonpath "$.diff[0].lines[0].kind" == "remove"
jsonpath "$.diff[0].lines[0].text" == "Hello from OxiCloud Hurl tests."
jsonpath "$.rebase_text" == null
[Captures]
s1: jsonpath "$.suggestion.id"

# The file's owner (who may change it) is told.
GET {{base_url}}/api/notifications
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.kind == 'suggestion_created')].payload.suggestion_id" == "{{s1}}"

# A commenter proposes but cannot decide.
POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{s1}}/accept
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{s1}}/reject
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{}
HTTP 403

# Only the author withdraws.
POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{s1}}/withdraw
Authorization: Bearer {{olga_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{s1}}/accept
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "note": "Thanks!" }
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "accepted"
jsonpath "$.suggestion.merged" == false
jsonpath "$.suggestion.decided_by" == "{{olga_id}}"
jsonpath "$.suggestion.decision_note" == "Thanks!"
jsonpath "$.merge" == "closed"

GET {{base_url}}/api/files/{{txt_id}}
Authorization: Bearer {{olga_token}}
HTTP 200
```
alpha
bravo
charlie
delta
echo
```

# Accepting twice does nothing more.
POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{s1}}/accept
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{}
HTTP 409

GET {{base_url}}/api/notifications
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.items[?(@.kind == 'suggestion_decided')].payload.outcome" == "accepted"
jsonpath "$.items[?(@.kind == 'suggestion_decided')].payload.suggestion_id" == "{{s1}}"

# The thread written on the old content now says so.
GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.threads[0].version.state" == "earlier"
jsonpath "$.threads[0].version.version_id" exists
jsonpath "$.content_hash" != "{{hash0}}"
[Captures]
hash1: jsonpath "$.content_hash"


# ─────────────────────────────────────────────────────────────
# 7 — Merges: clean, then a conflict.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash1}}", "proposed_text": "ALPHA\nbravo\ncharlie\ndelta\necho\n" }
HTTP 201
[Captures]
sa: jsonpath "$.suggestion.id"

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash1}}", "proposed_text": "alpha\nbravo\ncharlie\ndelta\nECHO\n" }
HTTP 201
[Captures]
sb: jsonpath "$.suggestion.id"

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{sa}}/accept
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{}
HTTP 200

# B was written before A landed: it is behind, and merges cleanly. The
# diff shows what accepting B changes in the file NOW (only line 5).
GET {{base_url}}/api/files/{{txt_id}}/suggestions/{{sb}}
Authorization: Bearer {{ed_token}}
HTTP 200
[Asserts]
jsonpath "$.suggestion.behind" == true
jsonpath "$.merge" == "clean"
body not contains "\"text\":\"alpha\""

# An editor reviews too: reviewing is the right to change the file.
POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{sb}}/accept
Authorization: Bearer {{ed_token}}
Content-Type: application/json
{}
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "accepted"
jsonpath "$.suggestion.merged" == true
jsonpath "$.suggestion.decided_by" == "{{ed_id}}"

GET {{base_url}}/api/files/{{txt_id}}
Authorization: Bearer {{olga_token}}
HTTP 200
```
ALPHA
bravo
charlie
delta
ECHO
```

GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{olga_token}}
HTTP 200
[Captures]
hash2: jsonpath "$.content_hash"

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash2}}", "proposed_text": "Alpha one\nbravo\ncharlie\ndelta\nECHO\n" }
HTTP 201
[Captures]
sc: jsonpath "$.suggestion.id"

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash2}}", "proposed_text": "Alpha two\nbravo\ncharlie\ndelta\nECHO\n", "summary": "the other wording" }
HTTP 201
[Captures]
sd: jsonpath "$.suggestion.id"

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{sc}}/accept
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{}
HTTP 200

# Same line changed both ways: refused, file untouched, suggestion open.
POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}/accept
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{}
HTTP 409
[Asserts]
jsonpath "$.error_type" == "SuggestionConflict"

GET {{base_url}}/api/files/{{txt_id}}
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
body startsWith "Alpha one\n"

GET {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "open"
jsonpath "$.suggestion.applying" == false
jsonpath "$.merge" == "conflict"
jsonpath "$.rebase_text" contains "<<<<<<< file now"
jsonpath "$.rebase_text" contains "Alpha one"
jsonpath "$.rebase_text" contains "Alpha two"
jsonpath "$.rebase_text" contains ">>>>>>> suggestion"
[Captures]
hash3: jsonpath "$.content_hash"

# Only its author updates it.
PUT {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash3}}", "proposed_text": "Alpha by Olga\nbravo\ncharlie\ndelta\nECHO\n" }
HTTP 403

PUT {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash3}}", "proposed_text": "Alpha one and two\nbravo\ncharlie\ndelta\nECHO\n", "summary": "merged wording" }
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "open"
jsonpath "$.suggestion.behind" == false
jsonpath "$.suggestion.summary" == "merged wording"
jsonpath "$.merge" == "up_to_date"

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}/reject
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "note": "Keeping the first wording" }
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "rejected"
jsonpath "$.suggestion.decision_note" == "Keeping the first wording"

# A settled suggestion is not updated.
PUT {{base_url}}/api/files/{{txt_id}}/suggestions/{{sd}}
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash3}}", "proposed_text": "again\n" }
HTTP 409

GET {{base_url}}/api/files/{{txt_id}}
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
body startsWith "Alpha one\n"


# ─────────────────────────────────────────────────────────────
# 8 — Withdraw, once.
# ─────────────────────────────────────────────────────────────
POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash3}}", "proposed_text": "Never mind\n" }
HTTP 201
[Captures]
se: jsonpath "$.suggestion.id"

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{se}}/withdraw
Authorization: Bearer {{cat_token}}
HTTP 200
[Asserts]
jsonpath "$.suggestion.status" == "withdrawn"

POST {{base_url}}/api/files/{{txt_id}}/suggestions/{{se}}/withdraw
Authorization: Bearer {{cat_token}}
HTTP 409

GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{val_token}}
HTTP 200
[Asserts]
jsonpath "$.can_suggest" == false
jsonpath "$.suggestions" count == 6
# Listed without their text.
jsonpath "$.suggestions[0].proposed_text" not exists


# ─────────────────────────────────────────────────────────────
# 9 — Off, and back on.
# ─────────────────────────────────────────────────────────────
PUT {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": false }
HTTP 200
[Asserts]
jsonpath "$.enabled" == false
jsonpath "$.updated_by" exists

GET {{base_url}}/api/comments/status
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.enabled" == false

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
Content-Type: application/json
{ "body": "while off" }
HTTP 403

GET {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{olga_token}}
HTTP 403

POST {{base_url}}/api/files/{{txt_id}}/suggestions
Authorization: Bearer {{cat_token}}
Content-Type: application/json
{ "base_content_hash": "{{hash3}}", "proposed_text": "while off\n" }
HTTP 403

# A stranger still learns nothing while it is off.
GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{stan_token}}
HTTP 404

PUT {{base_url}}/api/admin/tenant/comments
Authorization: Bearer {{admin_token}}
Content-Type: application/json
{ "enabled": true }
HTTP 200
[Asserts]
jsonpath "$.enabled" == true

GET {{base_url}}/api/files/{{txt_id}}/comments
Authorization: Bearer {{olga_token}}
HTTP 200
[Asserts]
jsonpath "$.threads" count == 1
jsonpath "$.threads[0].replies" count == 2


# Cleanup.
DELETE {{base_url}}/api/admin/users/{{stan_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{sue_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{val_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{cat_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{ed_id}}
Authorization: Bearer {{admin_token}}
HTTP 200

DELETE {{base_url}}/api/admin/users/{{olga_id}}
Authorization: Bearer {{admin_token}}
HTTP 200
