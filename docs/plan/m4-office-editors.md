# Plan: Office editors (last part of M4)

**Status:** built, base `45bf541`.
What the result does is described in
[Office Editors](../architecture/office-editors.md); this page keeps the
scope, the choices and what was turned down.

## What was asked

More Office editor support, the last part of M4. The handoff asks for:
OxiNimbus stays the WOPI host; the operator can set up several approved
editors; each organization picks its default from an allowed list; a
running session stays with its editor until the file is saved and its lock
released; callback credentials name the organization, the person, the file,
the editor and the rights, and expire; rights are checked again on every
callback; each editor is tested, per build and per format, before it is
listed as supported. Collabora Online first, ONLYOFFICE as the second.

## Where we start (45bf541)

One editor, one discovery URL. Working: open, edit and save in Collabora or
ONLYOFFICE, with rights checked on every call. Missing or wrong:

| Gap | Effect |
|---|---|
| Locks live in memory | a restart drops them; two sessions can then both believe they hold the file ([durable-locks](durable-locks.md)) |
| A lock binds only the editor | an upload or a WebDAV client replaces the file under an open session |
| A save without a lock is taken | same lost update, from another editor |
| Editors' signatures (proof keys) are not checked | a token read out of the browser works from anywhere |
| The token names no organization and no editor | office editing is off on a server with several organizations |
| A deactivated account keeps a working token | up to a day |
| Every failed save answers 500 | the person sees "check your permissions" for a full quota or a virus |
| Save as, rename, "open with", interface language | not there, though the docs said some of it was |
| The page address holds a token that renews itself | a copied address works for ever |

## Scope

**A. The host.** Locks in PostgreSQL (WOPI half of the durable-locks plan)
that name their editor and bind every other way of replacing the content
(423). Proof keys checked. Tokens carry organization and editor, and stop
working when the account does. Save conflicts reported the way Collabora
understands. Save as, rename, convert.

**B. Several editors.** Editor profiles in the server's settings; a card
for each organization's administrators (on or off, which editors, which is
the default, format of new documents); "Open with" for people.

**C. Several organizations on one server.** Office editing opened there.

**D. View-only sharing of Office files**, watermarked, only after the
editor's restrictions were tested here. They did not hold (below), so
Collabora only converts the file and OxiNimbus draws the pages itself.

**E. Evidence.** Both editors run for real; a table per editor, build and
format; time until a withdrawn right takes effect.

## Defaults

OpenCloud 9.x where it has one (project rule since 2026-12-07):

| Setting | OpenCloud | Here |
|---|---|---|
| Office editing | off until the operator adds the service | same |
| With several organizations | (one per server) | off per organization until its administrator turns it on, like OCR and virus scanning |
| Lock lifetime | 30 min, renewed by the editor, binds outside writes | same |
| Save without a lock | only into an empty file | same, plus: a lock that merely ran out and nobody took is honoured |
| Token lifetime | 24 h | same |
| Proof keys | checked; an editor without keys does not work | **checked when the editor publishes a key**, otherwise a warning; `required` makes it strict |
| View-only sharing of Office files | in Collabora, with its watermark | needs a Collabora too, but as pages the server draws |
| Changing a file that is open | content is locked | same, and it cannot be trashed or deleted either, alone or with its folder |
| New documents | OpenDocument; Microsoft formats need a config change | OpenDocument; an administrator can switch |
| Which editor opens a type | operator's file, per type | organization's default, then whichever supports the type |

Proof keys differ on purpose: the Collabora container ships without a key,
so refusing unsigned editors would stop Office editing on every existing
install at the upgrade.

## What the real editors changed

Found with Collabora 26.04.7.1 and ONLYOFFICE 10.0.0 (`tests/office/`):

- **Collabora's watermark is drawn in the browser** and can be switched off
  there. Someone with view-only access therefore never gets an editor
  session ([Secure View](../architecture/secure-view.md)).
- **A reader could undo other people's work** in Collabora with orders sent
  by hand. Readers get a session of their own; they see the last saved
  version, not the typing.
- **ONLYOFFICE keeps the last second or two in the browser.** The web app
  lets the editor leave its frame instead of taking the frame away.
- **ONLYOFFICE saves only after everybody has left, and restarts itself a
  minute or two after its start.** Both lose work, so it is started with a
  script of ours (`deploy/onlyoffice/start.sh`).
- **ONLYOFFICE loses comments** when it writes `.odt`, `.odp` and `.xls`.
  Not ours to fix; the setup guide says so, and the version from before
  keeps them.

## Turned down

- **Tying a token to the browser session.** Signing out right after closing
  a document would refuse the save that arrives seconds later (ONLYOFFICE
  saves only then), losing the whole session's work. Tokens follow the
  account and the rights instead.
- **Refusing to save when a file changed under a valid lock** for editors
  that cannot ask the person (ONLYOFFICE). Its last save is never retried,
  so a refusal strands the edits; saving keeps the other content as a
  version.
- **Forcing a running session to end** when an administrator removes its
  editor. It may finish and save; nobody new gets in.
- **Persisting WebDAV locks in the same change.** Different keys (path,
  depth); stays in the durable-locks plan.
- **Delete from inside the editor.** No editor in scope needs it.
- **A default editor per file type.** One default per organization plus
  "Open with" covers the split; can be added to the same row later.

## Later, not here

Comment-only editing for commenters, opening Office files from public links
(visitors download), Microsoft 365 and other editors, collecting the
per-format table automatically in CI (the fork has none).
