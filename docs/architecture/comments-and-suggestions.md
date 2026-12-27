# Comments and Suggestions

People who share a file can talk about it next to the file, and suggest
edits to text and Markdown files that someone who may change the file
then accepts or rejects. This is the first part of M4 (collaboration);
Office documents keep their own comments and tracked changes inside the
editor ([Office Editors](/architecture/office-editors) says which format
keeps what).

The code: `CommentService` (`src/application/services/comment_service.rs`)
and `SuggestionService` (`src/application/services/suggestion_service.rs`),
both with module docs; the diff and three-way merge in
`suggestion_text.rs`; the ports in `src/application/ports/comment_ports.rs`;
the tables in `migrations/20261226000000_comments_and_suggestions.sql`; the
routes in `src/interfaces/api/handlers/comment_handler.rs`.

## What there is

- **Threads.** A comment on the file starts a thread; replies join it
  (one level deep). A thread can point at a quote, a line range of a text
  file, or a page of a PDF. Anyone who may comment can resolve a thread
  and reopen it; a reply to a resolved thread reopens it.
- **Mentions.** `@username` names someone of the same organization. They
  get a notification if they can read the file.
- **Version anchors.** Every comment records the file's content hash when
  it was written. A thread then says whether it is about the file as it is
  now, an earlier version still kept (with that version's id, to open it),
  or a version no longer kept.
- **Moderation.** The author can edit and delete their own comments.
  Someone who manages the file (`Manage`: the owner) can delete anyone's.
  A deleted comment keeps its place in the thread, without its text, so
  the replies keep their context.
- **Suggestions.** A proposed new text for the whole file, written
  against the content the author started from. A reviewer sees the diff
  and accepts or rejects it; the author can update or withdraw it.

## Who may do what

Every check is the engine's, on the file, in the service. Handlers only
authenticate.

| Action | Needs |
|---|---|
| read comments and suggestions | `Read` |
| comment, reply, resolve, reopen, suggest | `Comment` and `Read` |
| edit a comment | its author, with `Comment` |
| delete a comment | its author with `Comment`, or `Manage` |
| update a suggestion | its author, with `Comment` |
| withdraw a suggestion | its author (`Read` is enough) |
| accept or reject a suggestion | `Update` and `Read` |

`Comment` belongs to the `commenter`, `editor` and `owner` roles. The
share dialog offers "Can comment" for files and folders; a viewer reads
the discussion without writing in it.

Why `Read` as well as `Comment`: the engine applies the organization's
data protection (DLP) rules to `Read` (and `View`), and a discussion quotes
the file. An outsider whom DLP keeps away from the file is kept away from
its discussion too.

What is refused, and how:

- **A stranger** (no grant): 404 on everything, as for the file itself.
- **A secure viewer** (`View` only, M3): 403. The view-only mode shows the
  pages and nothing else, as OpenCloud's does, so the web app does not
  offer comments there.
- **A public-link visitor**: the routes do not admit visitors.
- **A drive frozen read-only**: `Comment` is refused like any write, so the
  discussion can be read but not added to.
- **Someone who is not the author** editing a comment, or deleting it
  without `Manage`: 403, audited.

## Mentions without an oracle

A mention is resolved when the comment is written: active accounts of the
caller's organization (row-level security) with that username, then only
those who can read the file are kept and notified. The response's
`unreachable_mentions` lists the names that reached nobody, without saying
whether the person does not exist, is inactive or cannot see the file. So
a commenter cannot use mentions to probe for accounts, and someone who
cannot read the file is never told what is in its discussion.

Each comment or suggestion mentions at most 20 people. An edit notifies
only the people it newly names. A reply notifies earlier participants of
the thread who can still read the file (at most 20).

## Suggestions and versions

A suggestion stores the whole proposed text (at most 1 MiB, in the
database like the collaborative editor's document state, so it never holds
a blob reference) and `base_hash`, the content it was written against: the
file's current content or a version the file still keeps. Text means a
text or Markdown file by type or extension, UTF-8, no NUL.

Its detail (`GET …/suggestions/{id}`) says how it stands against the file
now (`merge`):

| `merge` | Meaning | Accepting |
|---|---|---|
| `up_to_date` | written against the current content | writes the proposed text |
| `clean` | the file changed since; the changes touch different lines | writes the three-way merge |
| `conflict` | both changed the same lines | refused (409 `SuggestionConflict`) |
| `base_gone` | the starting content is no longer kept | refused (409 `SuggestionConflict`) |
| `applied` | the file already holds this text | closes it without writing |
| `unsupported` | the file is no longer text this server merges | refused |

For a suggestion that is behind, the detail carries `rebase_text`: the
merge, with conflict markers (`<<<<<<< file now` … `>>>>>>> suggestion`)
where the changes collide, or the proposed text when the starting content
is gone. Its author resolves the markers and updates the suggestion
against the current content; a reviewer then accepts it. **The server
never writes conflict markers into a file.**

The merge is `diffy` (MIT/Apache-2.0), line-based.

## Writing a file without losing anything

An accept writes through the same steps as `PUT /api/files/{id}/content`
(`FileTextAdapter`, `src/infrastructure/services/file_text_adapter.rs`):
the chunk store, the virus scan (door `suggestion`), then
`FileUploadService::update_file_content_by_id_with_perms`, which asks for
`Update` again, checks quota, keeps the previous content as a version and
tells caches, search, sync and the collaborative editor. The editor ends
its live session and, on the next open, starts from the accepted text
rather than its stored copy of the old one (see the *As built* note under
"Blob overwritten out-of-band" in `docs/plan/markdown-collab.md`).

Three things keep it from losing someone's work:

1. **Compare-and-swap.** The write names the content hash the merge was
   computed against. If anyone saved in between, the write fails (412) and
   nothing is overwritten; the reviewer tries again and the merge is
   recomputed.
2. **One accept at a time.** Accepting takes a lease on the suggestion row
   (`applying_since`). A second accept, a reject or the author's update
   waits for it (409). A lease left by a crashed process expires after two
   minutes.
3. **The row is closed only after the write.** The suggestion becomes
   `accepted` only once the file holds the text. A failed write leaves it
   open; a write whose row could not be closed is found by the next accept
   as `applied` and closed then.

Reads name content by hash, and only content that is this file's (its
current content or a retained version) is ever read. A guessed hash of
another file's content reads as "not kept".

## The organization's switch

On by default (`comment_service::DEFAULT_ENABLED`, the one place the
default lives; the table stores only an administrator's explicit choice).
An administrator turns it off under Admin → Drive policies
(`PUT /api/admin/tenant/comments`). Off: comments and suggestions are
hidden and no new ones are taken (403, audited as `comment.rejected` /
`comments_off`); nothing is deleted, and turning it back on shows them
again. Members read the switch at `GET /api/comments/status`.

## Organizations

All three tables (`collab.comments`, `collab.suggestions`,
`collab.tenant_comment_settings`) carry `tenant_id` under row-level
security, with foreign keys that carry the tenant: a comment can only name
a file of its own organization, and a reply only a thread of the same
file. People are looked up through `auth.users`, also under row-level
security, so a mention never reaches another organization.

In multi-tenant mode the routes are open on every organization's hostname
(`/api/files/{id}/comments`, `/api/files/{id}/suggestions`,
`/api/comments/status`, and the bell, `/api/notifications`, which carries
mentions). The live updates of the message bus are off in that mode; the
web app refreshes an open discussion every 20 seconds instead.

## In the web app

- **The viewer's Comments button** opens the discussion beside the file
  (`CommentsPanel`, in `frontend/src/lib/components/comments/`). It is
  there for signed-in people while the organization has comments on, and
  never on a public link's page. Below a 48rem-wide viewer the panel
  covers the file instead of sitting beside it.
- **Threads** show the quoted text, whether they were written on an
  earlier version, replies, and Edit / Delete / Resolve / Reopen where the
  server says the person may. "Quote selection" anchors a new thread to
  the text selected in the file. Typing `@` offers people from the same
  directory search as the share dialog.
- **Suggested edits** (a tab, for text files): the diff, how the
  suggestion stands against the file now, Accept and Reject with an
  optional note for reviewers, Update and Withdraw for its author. A new
  suggestion starts from the file's text; one that fell behind starts
  from the server's merge, conflict markers included. The text is read
  with its byte-order mark kept, and Windows line endings are put back
  after editing, so a suggestion never proposes changes nobody made.
- **Sharing** offers "Can comment" (the `commenter` role: read, comment,
  suggest) on files and folders while comments are on.
- **Notifications** for mentions, replies and suggestions link to
  `/discussion/{file_id}` (with `?thread=` or `?suggestion=`), which
  opens the file onto its discussion: a mention on a file shared by
  itself gives no folder to browse.
- **The switch** is a card on Admin → Drive policies.

## Audit

| `event` | `reason` | When |
|---|---|---|
| `comment.rejected` | `comments_off` | the organization has them off |
| `comment.rejected` | `not_author` | editing someone else's comment or suggestion, or deleting one without `Manage` |
| `comment.rejected` | `no_comment_permission` | deleting one's own comment after losing `Comment` |
| `comment.rejected` | `thread_closed` | replying to a thread whose first comment was deleted |
| `comment.rejected` | `too_many` | 2,000 comments on one file, or 100 open suggestions (20 per author) |
| `comment.deleted` | (moderated) | a moderator deleted someone else's comment |
| `tenancy.comments_set` | | an administrator switched comments on or off |

Engine refusals (`Read`, `Comment`, `Update`) are `authz.denied` as
everywhere.

## Not yet

- Live updates on the message bus (`file:{id}:comments`, reserved in
  `docs/plan/message-bus.md`); the web app polls an open discussion.
- Email for mentions (in-app notifications only).
- Comments on files inside external storage mounts (they have no row in
  `storage.files`).
- Comments and tracked changes inside Office documents: the Office editor
  part of M4.
