# Secure View

An owner can share a file or folder so that someone can **look at it but
never take it away**. The viewer sees names and pages; each page is drawn
on the server as a picture with the viewer's own name, email and the time
burnt in. The file's own bytes never leave the server for them, on any
door. OpenCloud calls the same role "Can view (secure)".

It is off until an organization's administrator turns it on, like every
M3 add-on. While it is off nobody can be given the role and no page is
drawn.

The role and its permission are in `src/domain/services/authorization.rs`
(`Role::SecureViewer`, `Permission::View`). The grant check is
`PgAclEngine::require_secure_viewer_grant`
(`src/infrastructure/services/pg_acl_engine.rs`). Viewing is
`SecureViewService` (`src/application/services/secure_view_service.rs`,
module doc). Drawing happens in the helper process in
`src/infrastructure/services/secure_view/` (module docs). The plan is
`docs/plan/m3-content-protection.md` § F.

## View is not Read

The engine has a permission below `Read`: `View`, which means "may know
this exists, see its name and listing, and see it drawn". `Read` is the
file's bytes.

| Role | Holds |
|---|---|
| owner, editor, contributor, commenter, viewer | `View` and `Read` (and whatever else they held before) |
| `secure_viewer` | `View` only |

Every door that hands out bytes asks the engine for `Read`, and it did
before this role existed. So the new role is refused everywhere by
default, and no door had to learn about it. A door added later that asks
for `Read` refuses it too. Only the secure-view API below asks for `View`.

`View` is never stronger than `Read`, so no existing caller lost access:
`Role::allows` says every role holds `View`, and the SQL cascade
(`roles_implying`) lists every role for it.

## Who can be given it

All checks are in `PgAclEngine::set_role`, the one place every grant is
written, whichever API asks:

- **Only files and folders.** A drive, playlist, calendar or address book
  is refused (400): a drive grant reaches WebDAV and sync clients, which
  are byte doors through and through.
- **Only people.** A user (members and external guests) or a group. A
  public-link token is refused: a link visitor has no name to put on the
  page. The grant doors refuse a token whatever the role (405, reason
  `link_token_subject` or the drive's own policy); the role's own check
  stays behind them as a second barrier (400).
- **Only while the organization has it on.** Off: 409. With no
  secure-view service wired (a test build), every such grant is refused.
  If the switch cannot be read, the grant is refused with 503 rather than
  guessed.

Every refusal is audited as `grant.rejected` (reasons below). The usual
grant rules still apply on top: only someone who may share the item can
give the role.

An external guest is invited the usual way, by email, and signs in by
the magic link. The role is the same for them.

## What a secure viewer reaches

| Request | Answer |
|---|---|
| `GET /api/secure-view/files/{id}` | name, type, size, date, `kind` (`pdf`, `image`, `office` or null), page count, and `problem` when it cannot be drawn |
| `GET /api/secure-view/files/{id}/pages/{page}` | one page as PNG, watermarked; pages count from 1 |
| `GET /api/secure-view/folders/{id}` | the folder's sub-folders and files, by name |

Each asks the engine for `View` first (a stranger gets 404, as everywhere)
and then whether the organization has secure view on (off: 403). Every
role holds `View`, so an owner or editor can open the same pages and see
what the viewer sees; only a secure viewer is limited to them.

A page is sent with `Cache-Control: private, no-store` and
`X-Content-Type-Options: nosniff`, so no shared cache keeps a copy with
someone's name on it.

A file that cannot be drawn answers `422 CannotPreview`: a type nothing
here draws, a file over the size limit, a page that does not exist, a
broken or password-protected file, or one that is too large or too slow to
draw. The `problem` field in the file's description carries the same
reason, so a client can say so before asking for pages. When every helper
is busy, or the Office editor behind an Office file is, the answer is 503
and asking again shortly is worth it; the web app offers that.

## Every other door

A secure viewer gets **403, not 404**, on a byte door for a file they may
view: they already know it exists, and 404 would only confuse them.
`AuthorizationEngine::require` decides between the two by asking for
`View` when `Read` is refused (it used to ask for `Read` itself on
non-read permissions); someone with no role at all still gets 404. Some
doors answer 404 to everyone they refuse, and so to a secure viewer too:
batch download (when nothing in the request can be read), the WOPI
editor, WebDAV and the Nextcloud API (another person's drive is not
found), and the Nextcloud preview door.

The API test pins each of these doors for a member with the role:

- download, a byte range, thumbnails, metadata, versions, the delta-sync
  manifest;
- the folder, its listing (`/resources`), its ZIP, and batch download and
  copy;
- a public link and a re-share (sharing needs more than `View`);
- the WOPI editor (no token is handed out);
- WebDAV and the Nextcloud API, which reach another person's files only
  through a drive the caller holds a role on (a secure viewer holds
  none), and the Nextcloud preview door, which names a file by its number
  and asks for `Read`.

Search looks only inside drives the caller holds a role on and checks
each hit for `Read` again, so a secure viewer's files do not appear in
their search results (see Known limits).

## Drawing pages

Drawing an untrusted PDF is the riskiest thing this feature does, so it
never happens in the server process. The server starts a copy of its own
binary (`/proc/self/exe`) with a hidden first argument,
`__secure-view-render`, which `main.rs` recognises before it reads any
configuration or starts a runtime. That helper:

- reads one JSON request line and then the file's bytes on stdin, and
  writes the page count or the PNG on stdout;
- runs with a cleared environment (it never sees database URLs or
  secrets) and `/` as its working directory;
- limits itself before reading the file: address space
  (`OXICLOUD_SECURE_VIEW_RENDER_MEMORY`), CPU seconds (the render
  timeout), no files written, no core dumps, 16 open files;
- catches a panic and reports it as a file it cannot draw.

The server side counts helpers with a semaphore
(`OXICLOUD_SECURE_VIEW_WORKERS`); when every helper is busy for the whole
timeout, the request is refused with 503 and nothing queues behind it. It
kills a helper that outlives the timeout and caps what it reads back. A
helper that dies, runs out of memory or time is the file's fault, not an
outage: the answer is `422 CannotPreview`, and the failure is logged.

`helper_process.rs` holds this for both kinds of helper: the other one
reads [the text of documents](content-extraction.md#documents-are-read-in-a-helper-process).

What it draws:

- **PDF** with [hayro](https://github.com/LaurenzV/hayro), a pure-Rust
  renderer, on a white page, scaled so the longer side is
  `OXICLOUD_SECURE_VIEW_MAX_SIDE` pixels.
- **Pictures** (PNG, JPEG, GIF, WebP) through the same bounded decoder
  as thumbnails (50 megapixels), turned upright by their
  EXIF orientation, flattened onto white, and never enlarged. A picture
  is one page.
- **The watermark**: two lines, "username · email" and the time in UTC,
  repeated across the whole page at 30° in mid-grey at a third opacity,
  in DejaVu Sans Bold bundled into the binary. Control characters are
  removed, at most four lines of 120 characters are drawn, and a
  character the font lacks becomes "?" rather than nothing. A page is
  never drawn without a watermark: the renderer refuses an empty one.

Page counts are cached by the file's content hash for an hour, so
listing a document does not start a helper each time.

## Office files

A document, spreadsheet or presentation is drawn from a PDF of it, by the
helper above and with the same watermark. The PDF is made by the converter
Collabora Online has beside its editor: the server sends it the content,
gets the PDF back, and the viewer's browser never talks to Collabora.

So Office files can be opened here while the organization has Office
editing on and may use a Collabora
([Office Editors](/architecture/office-editors)); otherwise their `kind`
is null, as before. ONLYOFFICE cannot do it: its converter fetches the
file itself, from an address it would have to be given.

- `OfficePdfPort` (`src/application/ports/secure_view_ports.rs`) is the
  seam, `OfficeEditorService` picks the editor, `WopiDiscoveryService::to_pdf`
  (`src/infrastructure/services/wopi_discovery_service.rs`) asks it.
- Two files at a time per editor, a minute at most each, asking again when
  Collabora says it is busy (it takes four at once from everyone).
- The PDF is kept in memory for ten minutes after it was last used, by
  content and type, 64 MB of them or one file of the largest size. It is
  never stored.
- The file goes under a made-up name, because Collabora prints the name on
  the pages of a spreadsheet and the PDF serves every file with the same
  content.
- `OXICLOUD_SECURE_VIEW_MAX_INPUT_SIZE` binds the file and its PDF.

What it looks like: tracked changes are shown as such, comments are not,
and a spreadsheet is cut into pages the way it would print, so its print
ranges and hidden sheets decide what is there.

**Why not in the editor itself.** Collabora can open a file read-only with
a watermark (`WatermarkText`), and OpenCloud's secure view does that. It
was built here and taken out again: in version 26.04.7.1 the browser
decides how it gets the document. Spreadsheets and presentations are sent
as drawing instructions, with every word and no watermark, by default; for
text documents the default is marked pictures, and changing one value in
the page's own script (`vector`) gets the unmarked instructions too. A
restriction that the restricted person can switch off is none, so a secure
viewer never gets an editor session (`/api/wopi/editor-url` answers 404).

## The organization's switch

`GET`/`PUT /api/admin/tenant/secure-view` with `{ "enabled": true }`
(closed body), for any administrator of the organization. Stored in
`storage.tenant_secure_view_settings` under row-level security, one row
per organization; no row means off.

Turning it off stops new grants (409) and stops drawing (403) at once in
the process that changed it and within 15 seconds everywhere else. It
deletes nothing: existing grants stay, are listed as before, and work
again when it is turned back on. An administrator who wants them gone
revokes them.

`GET /api/secure-view/status` answers `{ "enabled": bool }` to any
signed-in member or external user (not to a link visitor): a client needs
it to decide whether to offer the role when sharing. It carries the switch
alone; who changed it and when stay with the administrators.

## Web app

- **Sharing.** The share dialog and the "Shared by me" role menu offer
  "Secure view" on a file or folder while the switch is on, from one role
  list (`shareRoles()` in `frontend/src/lib/utils/grantFormat.ts`). A
  person who already holds the role is shown with it, switch or no
  switch, so their row never reads as "Can view" (which downloads).
- **Viewing.** `/secure-view/file/{id}` shows the pages as pictures from
  the page door, one `<img>` per page, loaded as they scroll into view;
  `/secure-view/folder/{id}` lists a shared folder, each file opening in
  the viewer (files that cannot be drawn are listed but not linked).
  Nothing on these pages reaches the bytes. Right-click, dragging and
  printing the pages are discouraged, which slows down casual copying
  only; the watermark is what makes a leaked page traceable.
- **Arriving.** "Shared with me" marks view-only items ("View only"),
  opens them in the viewer, offers no Download or ZIP and asks for no
  thumbnail. An item is view-only when its `permissions` hold `view` but
  not `read`. The bell sends a `share_granted` with role `secure_viewer`
  to the viewer too.
- **Administering.** Admin › Drive Policies carries the switch card.

## Data protection (DLP)

The data-protection policy applies to `View` as it does to `Read`: a file
the policy keeps inside the organization is not drawn for an external
guest, and they get the same answer as for any file they cannot reach.
See [Data Loss Prevention](/architecture/data-loss-prevention).

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `OXICLOUD_SECURE_VIEW_MAX_INPUT_SIZE` | 50 MB | larger files are not drawn (`CannotPreview`), checked before the file is read |
| `OXICLOUD_SECURE_VIEW_MAX_SIDE` | 1600 | longer side of a drawn page in pixels, 256 to 4096 |
| `OXICLOUD_SECURE_VIEW_RENDER_TIMEOUT_SECS` | 20 | wall-clock and CPU limit for one helper |
| `OXICLOUD_SECURE_VIEW_RENDER_MEMORY` | 1 GiB | address-space limit for one helper, at least 256 MiB |
| `OXICLOUD_SECURE_VIEW_WORKERS` | 2 | helpers drawing at once per server process |

A value that does not parse stops the server at start-up. Full list:
`docs/config/env.md`.

## Audit

| Event | Reason | When |
|---|---|---|
| `grant.rejected` | `secure_view_resource_kind` | the role on anything but a file or folder |
| `grant.rejected` | `secure_view_public_link` | the role for a link token (second barrier; the grant doors answer first, with `link_token_subject`) |
| `grant.rejected` | `secure_view_off` | the organization has it off |
| `grant.rejected` | `secure_view_unavailable` | the switch could not be read, or no service is wired |
| `secure_view.rejected` | `secure_view_off` | a page or description asked for while off |
| `secure_view.page_viewed` | – | a page drawn: who, which file, which page |
| `tenancy.secure_view_set` | – | an administrator turned it on or off |

Refusals by the engine itself (`View` not held) are the usual
`authz.denied`. A page view is logged because who looked at what, when,
is the point of the feature; a description or listing is not.

## Multiple organizations

The switch is per organization and the row is under row-level security:
one organization turning it on does nothing for another. The grant gate
and the page gate both read the caller's own organization. A file in
another organization is not found, as for every other door.

## Licences

Everything added is permissive, as `AGENTS.md` requires: hayro
(Apache-2.0 OR MIT), whose dependencies are all Apache, MIT, BSD-3-Clause
or Zlib; ab_glyph (Apache-2.0) for the text; rustix (Apache-2.0 OR MIT)
for the limits; and the DejaVu fonts (Bitstream Vera licence;
`src/infrastructure/services/secure_view/fonts/LICENSE-DejaVu.txt`).
MuPDF, Poppler and Ghostscript were ruled out (AGPL / GPL). Pdfium (BSD /
Apache) was the alternative: faster and more complete, but a native
library to ship for every platform.

## Known limits

- **A screen can be photographed.** The watermark names who looked and
  when; it does not stop a camera. That is the same for every product in
  this class.
- **Office files need a Collabora** the organization may use, and look
  like a print of the file (see Office files).
- **The web app only discourages copying.** Blocking right-click, drag
  and print stops nothing a screenshot cannot do; see the camera above.
- **New text is in English only.** The web app's new strings are in
  `en.json`; other languages show them in English until translated.
- **Not searchable for the viewer.** Search matches on the text inside
  files, which is the content, so it stays a `Read` door.
- **hayro is young.** Some PDFs draw imperfectly or not at all
  (`CannotPreview`); none of them can reach the server process. Replacing
  the renderer is a change inside the helper only.
- **Pages are drawn on every request**; only the page count is cached.
  The worker limit keeps that bounded.

## Tests

- Unit: the role holds `View` and nothing else; the grant gate (off, no
  gate, switch unreadable, wrong kind, link token, allowed); the service
  (switch off, admin only, a file that cannot be drawn, the watermark
  text, page count caching, one PDF per Office file however many ask);
  the converter's address, a busy one, and answers that are no PDF; the
  helper's request line; drawing (PDF page
  size, a missing page and a broken PDF refused, the watermark always
  drawn, pictures never enlarged, cleaned watermark lines, characters the
  font lacks).
- Integration: the switch round-trips through PostgreSQL.
- API: `tests/api/secure_view.hurl`: off by default and admin-only; the
  role granted on a folder to a member and on a file to an external guest;
  pages drawn as watermarked PNG, an Office file's too while an editor
  that converts is allowed; every door above refused; the owner
  previews too, a stranger gets 404; the role refused on a drive; off
  again stops drawing and granting and keeps the grants.
- With a real Collabora: `tests/office/`, step `secure`, 12 formats.
- Multi-tenant gate: `tests/multitenant/99_secure_view.hurl`, one
  organization's switch does not turn on the other's.
- The members' status endpoint: in `secure_view.hurl` (off, on, off; no
  who or when in the answer).
- Web app (Vitest): the role list and when "Secure view" is offered
  (`grantFormat.test.ts`, `ShareDialog.test.ts`, `shared/page.test.ts`);
  view-only detection and error wording (`utils/secureView.test.ts`);
  the status store, including a failed lookup reading as off; the viewer
  pages (`routes/secure-view/**/page.test.ts`: only page-door pictures,
  retry, files that cannot be drawn, 403 versus 404); "Shared with me"
  (opens in the viewer, no Download, no thumbnail, the badge); the bell's
  links (`notificationLinks.test.ts`); the admin card (save, and a
  refusal shown in the card).
