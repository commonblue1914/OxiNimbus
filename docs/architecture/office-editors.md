# Office Editors

People open documents, spreadsheets and presentations in the browser and
work on them together, in Collabora Online or ONLYOFFICE Docs. Those are
separate servers the operator adds. OxiNimbus is the WOPI *host*: it keeps
the files, the rights, the locks and the versions, and an editor is only
ever lent one document at a time.

| Where | What |
|---|---|
| `src/interfaces/api/handlers/wopi_handler.rs` | the protocol, the page an editor runs in, `GET /api/wopi/editor-url` |
| `src/interfaces/api/handlers/wopi_session.rs` | who is behind a request, the addresses |
| `src/application/services/office_editor_service.rs` | an organization's choice; which editor opens a document |
| `src/application/services/wopi_lock_service.rs` | locks |
| `src/application/services/wopi_token_service.rs` | tokens |
| `src/infrastructure/services/wopi_discovery_service.rs`, `wopi_proof.rs` | one editor: its discovery document, its signature, its converter |
| `src/common/office_editors.rs` | the operator's settings |
| `migrations/20261229000000_office_editing.sql` | locks and organization settings |

How to set one up is in [WOPI](/config/wopi). The scope, and what was
turned down, is in `docs/plan/m4-office-editors.md`.

## Two keys

1. **The operator** approves editors in the server's settings:
   `OXICLOUD_WOPI_DISCOVERY_URL` for one, `OXICLOUD_WOPI_EDITORS` and
   `OXICLOUD_WOPI_EDITOR_<name>_…` for several. A mistake there stops the
   server at start-up.
2. **The organization's administrators** switch Office editing on, pick
   which of those editors their people use and which one opens documents
   (Admin › Drive Policies, `GET|PUT /api/admin/tenant/office-editing`).
   Until they do, an organization that has the server to itself uses every
   editor, and one that shares it uses none, like OCR and virus scanning.

`GET /api/office-editing` tells any member which editors there are for
them, and what each does with which file type; the web app shows an action
only where an editor has it. The choice is one row in
`storage.tenant_office_settings`, and a change is logged as
`tenancy.office_editing_set`.

Everything specific to a product sits behind `OfficeEditorPort`. Another
editor that speaks WOPI works as `TYPE=other`; "supported" means it went
through the steps in `tests/office/`.

## Opening a document

`GET /api/wopi/editor-url` checks the caller's right to the file, picks the
editor and answers its address and a token. The web app then frames *our*
page, `/wopi/edit/{id}`, which posts the token to the editor and passes
messages between the two (close, rename, "Save as"). That page asks for the
rights again and names the editor's origin in its own content policy, so
the web app's policy need not allow foreign frames.

Which editor:

- the one the person picked under "Open with", else the organization's
  default, else the first allowed one that has the type;
- but **the one that has the document open**, whoever asks to edit it. Two
  editors would each keep a copy and overwrite each other. If that editor is
  no longer allowed, opening is refused (`OpenInAnotherEditor`) until the
  document is closed there;
- an editor that **did not answer the last time** gives way to another one
  that did, unless the person picked it or it has the document. Nobody waits
  longer than two seconds for an editor's discovery document; a request that
  takes longer goes on without them. Admin › Drive Policies says which
  editor is not answering.

A session stays with its editor. When an administrator takes an editor
away, or switches Office editing off, documents that are open in it can
still be saved and closed; its tokens are worth nothing once the lock is
gone.

## Closing a document

ONLYOFFICE keeps what is typed in the browser for a second or two before it
sends it, and with its own "autosave" switched off until Save is pressed.
`WopiEditor` therefore never takes the editor's frame away (signing out is
the exception), and nothing else on the page opens above it: it sends the
frame to a blank page and closes when that has arrived. An editor with
something unsent has the browser ask first ("Leave site?"), as for a tab
that is closed, and "Stay" goes back to the document. The browser's Back
does the same instead of leaving the page. Taking the frame away lost those
words without a trace.

## Who is asking

An editor's requests carry no sign-in, only the token. `WopiSession` is a
token after every question about it was answered, and no handler runs
without one:

1. it is ours, unexpired, for this file and for this kind of session;
2. it belongs to the organization the request is for;
3. it names an editor the server still has;
4. **that editor signed the request** (WOPI proof keys): a token copied out
   of a browser is worth nothing without the editor's private key;
5. the account is active and was not signed out everywhere since;
6. the organization still uses that editor, or the document is open in it.

What the person may *do* is asked of the authorization engine at every
request, not read from the token. A refusal tells the caller nothing; the
audit log has the reason (`wopi.request_refused`: `bad_token`,
`token_for_another_file`, `token_for_another_session`,
`token_of_another_organization`, `unknown_editor`, `account_not_live`,
`editor_not_allowed`, `proof_missing`, `proof_too_old`, `proof_invalid`,
`token_for_reading`, `may_no_longer_write`, `no_copy_allowed`, …).
A failed signature answers 500, as the protocol wants.

`OXICLOUD_WOPI_EDITOR_<name>_PROOF` decides about signatures: `auto` (the
default) checks them when the editor publishes a key and warns in the log
and in the admin card when it does not; `required` refuses an editor
without; `off` never checks. Collabora's container has no key until it is
given one, which is why `auto` is the default: the upgrade would otherwise
have stopped Office editing on every existing install.

A token lives 24 hours, as in OpenCloud. It is not tied to the browser
session on purpose: ONLYOFFICE stores a document seconds after the last
person closed it, and signing out right then would lose the whole session.

## Locks

An editor takes one lock per document for everyone in it: a row in
`storage.editor_locks`, 30 minutes, renewed while it is open. The rules are
`lock_step` (`src/application/ports/office_editor_ports.rs`).

**While a document is open, no other door changes what is in it or takes it
away.** An upload over it, WebDAV and the Nextcloud API, a version restore,
an accepted suggestion, moving another file onto it, trashing or deleting
it, or the folder around it: all answer 423 `FileLocked`, audited as
`file.write_refused` with reason `open_in_office_editor`. Before, the
editor's next save would have replaced the newer content without a word.
Renaming it or moving it somewhere else changes no content and stays
possible. The check runs inside the one statement that replaces a file's
content, after its row is locked (`storage.live_editor_lock`), so it holds
against an editor that takes its lock at the same moment.

Saving:

- **needs the lock**. Only an empty file may be filled without one, which is
  how a new document starts.
- A lock that merely **ran out** (a suspended laptop) and that nobody took
  since still counts. Refusing would strand the edits and protect nobody.
- A token from **before the upgrade** to this version names no editor, and
  the lock of its session was in the old server's memory. Its next save
  takes the lock anew, so a document that was open meanwhile is not lost.
- When the content is not what Collabora loaded, the answer is 409 with
  `COOLStatusCode` 1010, and Collabora asks the person. ONLYOFFICE cannot
  ask and never repeats a refused last save, so it saves.
- Either way what was replaced stays as a
  [version](/architecture/file-versions).
- **Past the quota** a save that is signed is stored and counted, and the
  next upload is refused: an editor may give up on a refused save, and the
  work with it. An unsigned one that makes the file larger is refused, since
  it could come from anyone with a token. "Save as" makes a new file and
  always needs the space.
- The [virus scan](/architecture/virus-scanning) and the
  [data-protection rules](/architecture/data-loss-prevention) see it like
  any other upload.

"Save as" never replaces a file. Renaming inside the editor keeps the
extension and answers 409 without the lock.

## Readers get a session of their own

To an editor, the address of a document *is* the document: everybody who
opens the same one is in the same copy of it in the editor's memory. People
who may not change the file get another address, `/wopi/files/{id}-view`,
and tokens are good for one of the two only.

The reason is Collabora 26.04.7.1. It takes some orders from readers that
end the document for everyone. The browser never sends them for a reader,
but a reader can by hand, over the connection they have:

- `uno .uno:CloseDoc` closed the document on the people editing it;
- `renamefile …` left it "being renamed" for good, and nothing was saved
  from then on.

Either way, what the others had typed since the last save was gone. With an
address of their own, readers can only do this to each other, where nothing
can be lost. The price is that they see the file as it was last saved, not
as it is being typed. Someone who may write and only opens it to read still
joins the others.

`tests/office/walk.mjs` has both as step `hostile`; run it before dropping
the second address for a newer Collabora.

## View-only sharing

Someone with the `secure_viewer` role never gets an editor session, because
Collabora's own watermark can be switched off in the reader's browser. They
see watermarked pages the server draws from a PDF that Collabora makes: see
[Secure View](/architecture/secure-view).

## Several organizations on one server

Locks and settings are under row-level security. A token names its
organization and is refused on another one's address. The editor is called
back on the hostname the person uses, so that hostname decides the
organization as everywhere; an editor that can only reach the server under
one address gets it through `…_CALLBACK_URL` or `OXICLOUD_WOPI_BASE_URL`,
and there the token decides
([Multi-Tenancy](/architecture/multi-tenancy)).

## What was tested

`tests/office/run.sh` runs OxiNimbus with real editors and does in Chromium
what people do: it types, saves, closes, renames, exports, and compares what
the server has stored. Last run: 2026-12-27, Collabora Online (CODE)
**26.04.7.1** and ONLYOFFICE Docs **10.0.0**, both signing their requests.

| Format | Collabora Online | | | ONLYOFFICE Docs | | |
|---|---|---|---|---|---|---|
| | opens to | stored | comments / tracked changes | opens to | stored | comments / tracked changes |
| `.docx` | edit | at once | kept / kept | edit | after closing | kept / kept |
| `.xlsx` | edit | at once | kept / – | edit | after closing | kept / – |
| `.pptx` | edit | at once | kept / – | edit | after closing | kept / – |
| `.odt` | edit | at once | kept / kept | edit | after closing | **lost** / kept |
| `.ods` | edit | at once | kept / – | edit | after closing | kept / – |
| `.odp` | edit | at once | kept / – | edit | after closing | **lost** / – |
| `.doc` | edit | at once | kept / kept | view, edit a copy | – | – |
| `.xls` | edit | at once | kept / – | edit | after closing | **lost** / – |
| `.ppt` | edit | at once | kept / – | view, edit a copy | – | – |
| `.rtf`, `.csv`, `.txt` | edit | at once | – | edit | after closing | – |

The text that was there and the text typed were both in the stored file
in every row marked "edit".

"Stored" says when the typing reaches the server: Collabora on every save,
ONLYOFFICE five to six seconds after the last person has closed the document
and every five minutes before that (Ctrl+S there does not store). "Lost" comments are lost by ONLYOFFICE
itself when it writes that format; they stay in the version from before.

| | Collabora Online | ONLYOFFICE Docs |
|---|---|---|
| Two people in one document | both stored | both stored |
| Opened to read | takes no lock, stores nothing | same |
| Rename, "Save as", export to PDF | work | work |
| Closing | with the web app's button | also "Close File" in the editor |
| Closing, or going back, the moment after typing | stored | the browser asks, see below |
| Editor stopped while a document is open | stored in 3 s | stored within 10 s, the stop takes 30 s |
| Old format (`.doc`, `.ppt`) | edits it as it is | shows it; "Edit a copy" makes a `.docx` or `.pptx` |
| PDF, pictures | not offered; the web app has its own viewer | PDF under "Open with" |
| Server restarted while a document is open | nothing lost | nothing lost |
| Access withdrawn while someone types | the next save is refused at once | the save after closing is refused (about 9 s) |
| Reader who writes to the editor by hand | cannot touch the editors' session | not tried |
| Secure view (watermarked pages) | 12 formats | no |

A withdrawn right takes effect at the next request, so the time until then
is the editor's: nothing the person types after that is stored, but
Collabora goes on showing them the open document until it asks again.

## Known limits

- **Comment-only editing.** Someone with the commenter role reads in the
  editor and comments in OxiNimbus
  ([Comments](/architecture/comments-and-suggestions)); they cannot write
  comments into the document.
- **Public links.** A visitor downloads an Office file; there is no person
  to open an editor for.
- **Readers can disturb readers** in Collabora, by the orders above.
- **An editor that crashes takes unsaved work with it**: the last five
  minutes at most. ONLYOFFICE would lose the whole session, because by
  itself it saves only after everybody has left and does not pick a document
  up again after a crash (tried). It would also lose what is typed in the
  first minute or two after every start, when its image restarts the
  document service with documents open (seen). `deploy/onlyoffice/start.sh`
  takes care of both. An ONLYOFFICE started without it still behaves that
  way, and we cannot see from here which it is.
- **ONLYOFFICE 10.0.0 sometimes stays on its loading screen**, about once in
  forty openings: one of its own scripts (`ColorPaletteExt.js`) uses another
  before it has arrived. Nothing is open at that point. An editor that has
  not said a word after 20 seconds gets a line above it with "Try Again".
- Collabora's free edition (CODE) greets every new browser with a welcome
  dialog and a tour. That cannot be turned off from here.

## Tests

- Unit: the lock rules, settings and their mistakes, discovery documents of
  both products, signatures (Microsoft's published vectors), tokens, the
  choice of an editor, the converter.
- Integration: locks against concurrent writes and across organizations, the
  settings row.
- API: `tests/api/office_editors.hurl` and `office_saves.hurl` (play the
  editor, signature included; the second is about a full storage, an
  upgrade and a closed account while a document is open), `wopi_authz.hurl`, `wopi_shared_drive.hurl`,
  `secure_view.hurl`.
- Several organizations: `tests/multitenant/85_office_editing.hurl`.
- Real editors: `tests/office/` (needs both images, so not part of the
  usual run).
- Web app (Vitest): `WopiEditor`, `OfficeEditingCard`, the editors store.
