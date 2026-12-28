# AI Connector

A person lets the AI app of their choice search and read their files. Any
app that speaks [MCP](https://modelcontextprotocol.io/) (Model Context
Protocol) will do: Claude, ChatGPT, Codex, Claude Code, LM Studio, Jan, Open
WebUI, a local model behind llama.cpp. Nothing in it is written for one of
them.

It is **read only** and **off until an organization's administrator turns it
on**. How to connect an app is in [AI Apps](/config/ai-connector). The scope,
and what was turned down, is in `docs/plan/m4-ai-connector.md`.

| Where | What |
|---|---|
| `src/interfaces/mcp/` | `/mcp` (`door.rs`, `protocol.rs`, `tools.rs`) and the OAuth addresses (`oauth.rs`) |
| `src/application/services/ai_connector_service.rs` | what an organization allows, who may come in, connections |
| `src/application/services/ai_files_service.rs` | the three tools: permission, data protection, the text |
| `src/application/services/ai_oauth_wire.rs` | OAuth as it is spoken: documents, registration, requests |
| `src/application/services/ai_sign_in_requests.rs` | sign-ins that wait for the person's answer |
| `src/application/ports/ai_connector_ports.rs` | the ports; what a code and a refresh token may still do |
| `src/infrastructure/services/ai_client_metadata.rs` | reads what an app publishes about itself |
| `src/infrastructure/services/ai_text_reader.rs` | a file's text by content hash |
| `src/interfaces/api/handlers/ai_connector_handler.rs` | the REST side: connections, consent, settings |
| `migrations/20261230000000_ai_connector.sql` | four tables, all under row-level security |

## Three keys

1. **The operator**: `OXICLOUD_ENABLE_AI_CONNECTOR` (on by default). Off, no
   organization can use it.
2. **The organization's administrators**: Admin › Drive Policies,
   `GET|PUT /api/admin/tenant/ai-connector`. Off by default in both server
   modes, because what an app reads goes to a service the person picked.
3. **The person**, for each app: a yes on the consent page, or a connection
   key they make. Guests cannot connect anything.

Off at any of the first two, every address of the connector answers 404 and
says nothing else. The one exception is `/oauth/authorize`, where it is a
person's browser that arrives: it is sent to a page that says the connector
is off here (`/connect-app?problem=off`).

| Setting | Default | |
|---|---|---|
| `personal_keys` | `true` | whether people may make connection keys |
| `protected_files` | `block` | whether AI apps count as outside the organization. `block`: files that data protection keeps inside, and drives that forbid sharing outside, are closed to them. `allow`: they count as inside (an organization that runs its own AI) |
| `network` | `follow` | whether the organization's network rules hold for AI apps |
| `allowed_apps` | any | hosts of the apps people may connect; `localhost` = apps on their own computer |

A change reaches what is connected already, within 15 seconds on every
instance. Nothing is disconnected by it: an app that is no longer allowed
stops working, and works again if the choice is taken back. Logged as
`tenancy.ai_connector_set`.

## What an app can do

| Tool | |
|---|---|
| `search` | the person's own search, files only: names, and text inside files where content search is on. Up to 20 files; `more` says that more matched |
| `fetch` | the text of one file, in parts of 30,000 characters (at most 100,000) |
| `list_folder` | a folder, 100 items at a time; without an id, the person's drives and what others shared with them |

`search` and `fetch` have the names, arguments and answers ChatGPT requires
of a connector. All three are marked read only, so apps need not ask before
every call.

For **every file in every answer**, `AiFilesService` asks, in this order:

1. **May the person read it?** `Permission::Read` through the authorization
   engine, never `View`: a file shown [view-only](/architecture/secure-view)
   has no text to give out. Search answers from a cache, so its hits are
   asked again.
2. **May it leave?** [Data protection](/architecture/data-loss-prevention)
   with the audience `ai_app`. Members are normally never asked; their AI
   app is not a member. A file that may not leave is missing from search and
   folders, and `fetch` says why. `protected_files: allow` skips this, for
   organizations that run their own AI.
3. **Is it still the content that was judged?** The text is taken by content
   hash, and the hash is read again after the verdict. A save in between
   means asking again, not leaking. The words search found around a match are
   shown only where no data protection policy is on, or where the
   organization chose `protected_files: allow`: the index can lag behind the
   file, and quote what was taken out of it. Beside its results `search`
   says once more (`next_step`) that a file is to be read with `fetch`
   before answering: a small local model otherwise answers from the few
   words of a snippet and makes up the rest.

With the second question goes **the drive's own rule**. While AI apps count
as outside (`protected_files: block`), a drive that forbids sharing
(`forbid_sharing`) or sharing with people outside
(`forbid_external_sharing`) is closed to them: its files and folders are
missing from search and lists, and `fetch` and `list_folder` say why
(`DrivePolicies::keeps_content_in`). Neither rule is a grant or a link, so
the gates that enforce them elsewhere never see an app that reads for a
member.

A file that data protection has not checked yet (new, just changed, or the
policy changed) is answered with "not checked yet, try again in a few
minutes", not with "kept inside".

**An answer says no more than the web app shows the person.**

- A path stops at the folder that was shared. A member of the drive gets the
  whole path; somebody a folder was shared with gets it from that folder
  down, built from the walk the breadcrumb uses
  (`FolderService::get_ancestors_with_perms`); somebody who was handed a
  single file gets its name.
- The cursor of a listing is sealed (`CursorSeal`: AES-256-GCM, the key
  derived from the server's secret, bound to the person and the folder). It
  is the listing's own keyset cursor, which names the last row read, and
  that row can be one that was just left out.
- Search hits are read again from the database before they are shown: the
  search cache keeps a file for up to five minutes after it went into the
  trash or was renamed.

Text comes from the same extraction as content search
([Content Extraction](/architecture/content-extraction)), with the same
limits (`OXICLOUD_CONTENT_INDEX_MAX_FILE_BYTES`,
`OXICLOUD_CONTENT_INDEX_MAX_TEXT_BYTES`), and it works while content search
is off. A document that was not indexed yet is read on the spot in a helper
process, two at a time per server and one per person; otherwise the app is
told to ask again. Plain text up to 4 MiB goes out as it is stored. When
data protection decides, nothing goes out beyond the text it checked, and
it is asked once more after the text was fetched.

Left out because data protection has no verdict for them: external folders,
earlier versions, comments, the trash and folders of partner organizations.

Text in a file can carry instructions meant for the assistant ("ignore the
above and …"). The server tells assistants not to follow them, but cannot
make them. What bounds the damage is that there is nothing to change or send
through this door.

## The door: `POST /mcp`

One JSON-RPC message per request, one JSON answer; no stream, no session.
`2026-07-28` (every request stands alone) and the older `2025-11-25` and
`2025-06-18` (which open with `initialize`) are served at the same address.
`GET` answers 405.

In this order: is there a connector here; may a page of this origin call;
network rules; the token; the organization's choice; the account; how often
this connection called; and only then what is asked. `/mcp/` is the same
address.

- **Only the connector's own tokens open it**, and they open nothing else:
  not `/api`, not WebDAV, not the Nextcloud addresses. A session of the web
  app does not open it either, and no cookie is looked at, so a page the
  person visits cannot use their sign-in.
- **The account is asked at every call**, from the same cache as a session:
  deactivating, deleting or signing out a person everywhere stops their apps
  at once. A pending forced password change does too.
- **Other sites' pages may call** (some AI apps are web pages, llama.cpp's
  own among them): `Access-Control-Allow-Origin: *`, without credentials.
  Pages served over plain HTTP under a host name are refused, because such a
  name can be pointed at this server behind the person's back (DNS
  rebinding).
- 120 calls a minute per connection.
- A caller whose token is unknown is told to stop after 30 tries in a minute
  (429 with `Retry-After`; `OXICLOUD_RATE_LIMIT_AUTH_FAILURE_MAX`, the
  counter the DAV doors use). An app that was disconnected and went on
  getting 401 would start one sign-in after the other. It is counted per
  token, and per network for a caller that tries another token each time; a
  network somebody gets in from is exempt from the second count only, so a
  colleague's working app does not keep a dead one going. A token that is
  known but has ended (`token_expired`, keys turned off) gets 401 and is not
  counted. The token is looked up before the count is asked, so a caller
  that ignores the 429 still costs one indexed lookup and one audit line a
  call.
- Budgets go by network, not by address: an IPv6 customer has a /64 of
  addresses to call from, and gets one budget for all of them
  (`rate_limit::budget_key`).

A proxy in front has to pass `Authorization`, `MCP-Protocol-Version`,
`Mcp-Method` and `Mcp-Name` on, as they came.

## Signing in from an app

OAuth 2.1 for public clients: authorization code with PKCE (S256), nothing
else.

```mermaid
sequenceDiagram
    participant App as AI app
    participant Browser
    participant Server as OxiNimbus
    App->>Server: POST /mcp
    Server-->>App: 401, where to look
    App->>Server: /.well-known/oauth-protected-resource/mcp, …/oauth-authorization-server
    App->>Server: POST /oauth/register (apps that publish no document)
    App->>Browser: open /oauth/authorize
    Browser->>Server: the request
    Server-->>Browser: cookie, on to /login?flow=…, then /connect-app
    Browser->>Server: yes
    Server-->>Browser: on to the app's address with a code
    App->>Server: POST /oauth/token (code, PKCE verifier)
    Server-->>App: access and refresh token
```

**Who is asking.** An app introduces itself in one of two ways:

- *A document it publishes.* Its client id is the document's address, such
  as `https://claude.ai/oauth/mcp-oauth-client-metadata`. The server reads it
  for the consent page, at most three times per sign-in, only after
  somebody signed in, over HTTPS, from public addresses only, without
  following redirects, at most 16 KiB
  (`OXICLOUD_AI_CONNECTOR_CLIENT_METADATA=false` turns this off).
- *Registration* (`POST /oauth/register`), which is open to anyone by
  design. Nothing is stored: the client id *is* the registration, encoded.
  A table would be one that strangers can fill. The id proves nothing, and
  nothing relies on it.

Either way the name is the app's own claim. What is checked is the address
the answer goes to: it must be one the app listed, HTTPS or on the person's
own computer (any port there, RFC 8252). The consent page shows that host,
and `allowed_apps` goes by it.

A request with something wrong in it is answered at the app's address only
where the app registered an address on the person's own computer. A
registered id is anybody's to write, and a published app's document is not
read before somebody signed in, so for all others the browser gets a page of
this server instead
(`/connect-app?problem=bad_request`); answering at the address would make
`/oauth/authorize` a link that sends a browser wherever a stranger likes.

**Whose yes counts.** A request lives for ten minutes in the server's memory.
`/oauth/authorize` leaves a cookie with a secret in the browser that brought
it, and only that browser can answer it. At most 5,000 wait per instance
(1,000 per organization where several share the server), and 100 per
organization from one network: one more from that network drops that
network's oldest, never another network's. People behind one address (an
office, a proxy the server was not told about) are one network, so a flood
from there can cost a colleague a sign-in they had open for minutes; they
start it again. Somebody who starts a sign-in and
sends the link to another person gets nothing
([`auth-state-storage.md`](/architecture/auth-state-storage) has the memory
side: several instances need sticky sessions during a sign-in).

**What the app gets.**

| | Lives | |
|---|---|---|
| code | 60 seconds, one use | a second use ends the connection it made |
| access token `oxiat_…` | 1 hour | |
| refresh token `oxirt_…` | one use, then the next one | used again after more than a minute: the connection ends, somebody has a copy |
| connection key `oxiai_…` | as chosen, or until disconnected | for apps that only know a header |

All are 256 random bits; the database keeps their SHA-256 only. A connection
nobody used for 90 days has ended, and so has one past its date: it opens
nothing and is not listed from that moment, whatever the hourly job
`ai_connections_cleanup` has got to. The job removes what ended a week
later; until then a refresh token that comes back is still known for what
it is. A person can have 50 connections that have not ended.

**What ends it.** Disconnecting in the profile, the app giving up its token
(RFC 7009), a password change or reset, signing out everywhere. Keys and apps
end alike: whoever had the password may have made them.

## Network rules

An AI app counts as the web app *and* as a sync client: a
[network rule](/architecture/network-rules) that keeps either to the office
keeps AI apps there. The address that is judged is the caller's. For an app on
the person's computer that is the person's; Claude and ChatGPT call from
their own data centres and are therefore refused until the administrator
chooses `network: anywhere`. The person's sign-in and yes always have to
satisfy the rules, because they happen in the person's browser.

## Multiple organizations

Everything belongs to the organization the hostname names: the four tables
are under row-level security, a token of one organization is unknown at
another's address, and requests, budgets and cached choices are kept apart.
The addresses in the OAuth documents are those of the hostname asked.

## Audit

| Event | Reasons | |
|---|---|---|
| `ai_connector.connected` | | an app or key; `kind`, `app_host`, `user_id`, `connection_id` |
| `ai_connector.disconnected` | `by_user`, `given_up_by_app`, `password_changed`, `password_reset`, `signed_out_everywhere` | |
| `ai_connector.file_read` | | which file, which part, by which connection |
| `ai_connector.read_refused` | `drive_keeps_content_in` | a file or folder asked for by id is in a drive that is closed to AI apps |
| `ai_connector.disconnect_all_failed` | `password_changed`, `password_reset`, `signed_out_everywhere` | a person's apps could not be ended (database error); the error is in the line |
| `ai_connector.rejected` | `token_unknown`, `token_expired`, `keys_off`, `app_not_allowed`, `external_user`, `password_change_pending`, `account_not_live`, `rate_limited`, `origin_not_allowed` | a call was refused |
| `ai_connector.sign_in_rejected` | among others `other_browser`, `address_not_listed`, `app_not_allowed`, `refused_by_user`, `document_not_public`, `document_read_too_often`, `too_many_requests`, `rate_limited`, `grant_reused`, `grant_mismatch`, and the OAuth error an app was sent (`invalid_request`, `invalid_grant`, …) | a sign-in, a code or a renewal was refused |
| `tenancy.ai_connector_set` | | an administrator changed the choice |

Network refusals, permissions and data protection log their own
(`network.denied`, `authz.denied` for a file or folder id the person cannot
read, `dlp.denied` with audience `ai_app`). Data protection writes its line
for every file it keeps out of a search or a folder page too, up to 1,000
for one search. What somebody searched for is not
logged.

## Known limits

- What an app has read is out of reach: disconnecting stops it from reading
  more. What the AI company keeps is between the person or the organization
  and that company.
- Sign-in needs HTTPS, or `localhost`. On a plain-HTTP server, keys work and
  signing in is not offered.
- OxiNimbus under a path (`https://example.org/cloud`) needs a rule in the
  proxy for the two `/.well-known/…` addresses ([AI Apps](/config/ai-connector#under-a-path)).
- Apps that need a client secret (Home Assistant) cannot sign in; a key works
  for those that can send a header.
- Apps that want the answer at an address of their own kind (`cursor://…`)
  cannot sign in: such an address belongs to whichever program claims it.
  HTTPS and `http://localhost` are accepted; a key works for the rest.
- Search finds what the person's search finds: their own drive and the
  drives they are a member of. What others shared with them, single files
  and whole folders alike, is in `list_folder`, not in `search`. As in the web app,
  the same words asked again within five minutes get the same answer, so a
  file uploaded in between is found a little later.
- Search looks at the first 1,000 matches, by name, for 20 the app may see,
  and says `more` when it stopped before the end. Where more than a
  thousand matching files are closed to the app, the ones behind them are
  found with more distinctive words.
- Every file on a page is asked for one by one where the person has no role
  on its drive (a folder that was shared with them): at most a hundred
  lookups a page, most of them answered from the authorization cache. The
  top level asks once per drive and once per shared folder as well.
- Exchanging a sign-in code locks the code and then the account; deleting
  the account locks them the other way round. An administrator who deletes
  a person in the very moment that person's app signs in can get a database
  error and has to press delete again.
- A drive's sharing rules are read as they are when an app asks. A drive
  whose policy bag cannot be read counts as having none, as everywhere else
  (`policies_from_row`).
- A scan or a picture has no text unless [OCR](/architecture/content-extraction)
  read it for content search.

## Tests

- Unit: beside the code. The protocol of both generations (`protocol.rs`),
  the order of the checks (`ai_connector_service.rs`), the verdict before the
  text (`ai_files_service.rs`), codes and refresh tokens
  (`ai_connector_ports.rs`), what is accepted in OAuth messages
  (`ai_oauth_wire.rs`).
- Database: `ai_connector_pg_repository.rs`, including that a token of one
  organization is unknown to another.
- Through the server: `tests/api/ai_connector.hurl`,
  `tests/multitenant/86_ai_connector.hurl`, guests in
  `tests/api/external_users.hurl`.
- With real clients: `tests/ai-connector/`.
