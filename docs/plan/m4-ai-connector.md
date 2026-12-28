# Plan: AI connector (after M4)

**Status:** in progress, base `2e8e043`.
What the result does is described in
[AI Connector](../architecture/ai-connector.md); this page keeps the scope,
the choices and what was turned down.

## What was asked

One connector that local AI, OpenAI and Claude can all use, so a person can
let the assistant of their choice search and open their files. With each
person's own permissions. Data protection, view-only sharing and network
rules keep working. Not tied to one AI company.

The assistant *inside* OxiNimbus is a separate, later piece of work.

## The standard

[MCP](https://modelcontextprotocol.io/) (Model Context Protocol), the open
standard all three speak. Checked 2026-12-27, not taken from memory:

- Current version `2026-07-28`: every request stands alone, no session.
  Several apps still open with the older handshake (Codex CLI asks for
  `2025-06-18`). The specification allows both on one address, so we serve
  `2026-07-28`, `2025-11-25` and `2025-06-18` at `/mcp`.
- Sign-in is OAuth 2.1 with PKCE. ChatGPT accepts nothing else. An app
  introduces itself with a document it publishes (client ID metadata
  document) or, the older way, by registering. Both are still in use.
- Most local apps can send a fixed `Authorization` header instead.

## Scope

**A. The door.** `POST /mcp`, read only. Three tools: `search`, `fetch`,
`list_folder`. `search` and `fetch` have the shape ChatGPT requires; every
other client takes them as ordinary tools.

**B. Two ways in.** Signing in from the AI app (OAuth, with a page that says
which app asks and where the answer goes), and a personal connection key for
local apps that only know a header.

**C. The person's side.** Profile → AI apps: the address to paste, connected
apps with when they were last used, disconnect, create a key.

**D. The administrator's side.** Policies → AI apps: on or off, keys allowed
or not, which apps, what happens with protected files, whether an AI app has
to come from the organization's own network.

**E. Evidence.** The official conformance suite, and real clients: the MCP
Inspector, the Python and TypeScript SDKs, Claude Code, Codex CLI, and a
local model on llama.cpp.

## Defaults

OpenCloud 9.x has no counterpart, so the rule for optional add-ons applies
(as for OCR and DLP): **off for every organization** until its administrator
turns it on, whether the server is shared or not. What is read through it
leaves the server for an AI company the person picked.

| Setting | Default | Why |
|---|---|---|
| Protected files | not available to AI apps, and neither are drives that forbid sharing or sharing outside | an AI service is outside the organization |
| Network rules | also apply to AI apps | a rule that says "office only" must not be opened by a new door |
| Apps | any | the consent page names the app; the administrator can list the allowed ones |
| Personal keys | allowed | local apps often know nothing else |

The operator's switch (`OXICLOUD_ENABLE_AI_CONNECTOR`) is on, so that an
administrator can find the setting; off, no organization can use it.

## Choices

**Our own small protocol layer, not the `rmcp` crate.** The door answers six
methods with plain JSON. The crate would bring six new packages and second
copies of two more, spawns its own tasks (which lose the tenant, and with it
row-level security), and leaves origin checks off by default. OAuth would be
ours either way. The conformance suite and real clients check the result.

**Opaque tokens, stored as hashes, good for `/mcp` only.** A JWT would be
accepted by any door that forgot to check its audience. A random token means
nothing to the other doors, and disconnecting works at once. Not kept in
`auth.sessions`: an AI app is not a session of the web app.

**Registration without a table.** Registering is open to anyone by design, so
a table of clients is a table strangers can fill. A registered client's id
*is* its registration, encoded. It proves nothing, and nothing relies on it:
the consent page says that the name is the app's own claim and shows where
the answer goes, and the code goes to a listed address only.

**The network rule is checked on every call, with the caller's address.** For
an AI app on the person's computer that is the person's address. Claude and
ChatGPT call from their own data centres, so with network rules set they are
refused until the administrator chooses "anywhere". The person's own sign-in
on the consent page still has to satisfy the rules.

**`Read`, never `View`.** A view-only file has no text to give out.

**Judged by content.** The text handed out is looked up by the content hash
that data protection just judged, so a save in between cannot slip through.

**One switch for "AI apps are outside".** `protected_files` began as data
protection's question alone. A drive can also say that its content stays
with its members (`forbid_sharing`) or inside the organization
(`forbid_external_sharing`), and those rules are enforced where grants and
links are made, which an app that reads for a member never passes. Rather
than a second switch that an administrator has to find and understand, the
one switch answers both: `block` (the default) closes such drives to AI apps
as it closes protected files; `allow` says that the organization's AI is
inside, and then neither rule has anything to keep in. Turned down: leaving
drive rules out and saying so in the help text (a drive marked "nothing
leaves" that an outside service reads is a surprise no help text repairs),
and counting `forbid_public_links` too (an app is no anonymous visitor; it
reads for a member).

**Search asks for files only, and reads on.** The person's search puts
folders first and answers a page at a time. The connector asks for files
alone (`SearchTypeFilter::File`, new, server-side) and reads up to five
pages of 200 until it has 20 the app may see, because what an app may not
see would otherwise use up the page without a word.

**No more than the web app shows.** A path starts at the folder that was
shared, the cursor of a listing is sealed, and a search hit is read again
before it is shown. Each of the three had leaked a name: of a folder above a
share, of a file a listing had just left out, of a file in the trash.

## Turned down

| Idea | Why not |
|---|---|
| Writing (upload, move, comment) | not asked; a file's text can carry instructions, and a read-only door bounds what they can do |
| Resources and prompts | the Claude API, AnythingLLM and Home Assistant take tools only |
| An OpenAPI tool server for Open WebUI | it speaks MCP itself |
| Comments, old versions, trash, external folders, partner shares | data protection has no verdict for them; they can follow |
| Confidential clients (client secrets) | Home Assistant alone needs them; a key works there through a bridge |
| A sixth network door | the rules say where people may be; a separate choice says it more plainly |
