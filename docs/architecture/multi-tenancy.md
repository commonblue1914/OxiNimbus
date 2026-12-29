# Multi-Tenancy

> Status: **M2, experimental.** Off by default. Single-tenant installs see
> no behaviour change; every existing row belongs to the default tenant.
> Design history and the rejected alternatives: `docs/plan/multi-tenant-m0-inventory.md` § 6.

One OxiCloud server can serve several **tenants** — separate organisations
with their own users, files, shares and jobs — on one database and one
storage directory. A tenant is chosen by the request's **hostname**. Nothing
of one tenant is visible to another through any door the server keeps
open in this mode.

## Switching it on

| Variable | Meaning |
|---|---|
| `OXICLOUD_MULTI_TENANT=true` | Multi-tenant mode. Strictly parsed: anything other than `true/1/yes/on` or `false/0/no/off/""` refuses to boot. |
| `OXICLOUD_DB_MIGRATION_CONNECTION_STRING` | The **owning** role. Migrations run as it, and it grants the runtime role DML at every boot. |
| `OXICLOUD_DB_CONNECTION_STRING` | The **runtime** role. Must own no tenant-scoped table, must not be superuser, must not have `BYPASSRLS`. |
| `OXICLOUD_DEFAULT_TENANT_HOSTNAMES` | Hostnames of the default (platform) tenant, registered at boot. |

Boot refuses multi-tenant mode unless all of these hold (`db.rs::verify_multi_tenant_database`):
PostgreSQL 15+, a runtime role that row-level security binds, an empty
tenant setting that reads as "no tenant", and storage that is **local and
unencrypted** (`di.rs`). The refusals are loud on purpose: a deployment that
could not keep tenants apart must not start in a mode that promises it.

## The one rule: a task runs for exactly one tenant, or for none

`common::tenant_context` holds the tenant of the current tokio task
(`task_local`). Everything else derives from it:

- `scope(t, fut)` runs `fut` for tenant `t`. `current()` answers it.
- **No fallback in multi-tenant mode.** Outside a scope `current()` is
  `None`, and `None` reaches nothing: no rows, no blob namespace, no token
  minting. Single-tenant mode answers the default tenant everywhere.
- `tenant_context::spawn` carries the tenant into a new task. A plain
  `tokio::spawn` drops it — and then fails **closed** (sees nothing), never
  open. Request-path spawns use `tenant_context::spawn`.
- `platform_scope(fut)` is for system sweeps that are pure SQL over rows
  that already exist (folder etag flush, session last-seen, liveness
  gauges, search janitor). It sees every tenant's rows but has no tenant:
  it cannot reach a blob or mint a token.

## Requests: hostname → tenant

`interfaces/middleware/tenant.rs`, installed in `main.rs` only in this mode.

- `Host` → `auth.tenant_hostnames` (cached 15 s, negative answers too).
  Unknown host → **421**. Suspended tenant → **403**.
- The handler **and the response body** run inside the tenant's scope
  (`TenantScopedBody`), because a streamed download polls after the
  handler returns.
- **Deny by default:** only an allowlist of `/api` areas is served
  (auth, files, folders, uploads, drives, trash, recent, favorites, grants,
  users, shares, groups, org-units, config, status, i18n, plus GET-only
  contact search, and under `/api/s/{token}` exactly the link landing, the
  password check and the drop upload), and the file-sync doors listed
  under [WebDAV and Nextcloud clients](#webdav-and-nextcloud-clients-m2-phase-e).
  Everything else answers 404 with audit `tenancy.surface_blocked`.
- A `COPY` or `MOVE` whose `Destination` names another host is refused
  with 502 (RFC 4918 § 9.8.4; audit `tenancy.request_rejected`, reason
  `destination_on_other_host`). The handlers read only the destination's
  path, so without this a move "to tenant B" was carried out inside
  tenant A and reported as done.
  `/api/setup`, `/api/admin/*` (except users, sessions and
  `/api/admin/tenant`) and `/api/platform/*` are the default tenant's
  only.
- Features that are not tenant-isolated yet are **forced off** in config
  (`AppConfig::apply_multi_tenant_feature_limits`): music, photos,
  places, faces, video thumbnails, external mounts, CalDAV, CardDAV,
  calendars, message bus, markdown collaboration. Also off: ZIP /
  batch download (through a public link too), content-hash lookups and
  magic-link invitations.
- Public links and upload-only drops are served (M2 phase C) but are
  **off per tenant until its administrator enables them**; see
  [Public links](#public-links-and-drops-m2-phase-c).
- Office editing is served (M4) and also starts **off per tenant**; see
  [Office editing](#office-editing-m4).
- Resumable uploads (tus, `/api/uploads/tus`) are served (M2 phase D);
  see [Resumable uploads](#resumable-uploads-m2-phase-d).

## Credentials

- An access token carries `tid` (omitted for the default tenant, so
  existing tokens stay valid). `JwtService::validate_token` rejects a
  token whose tenant is not the request's — one check that covers every
  door that validates a token (Bearer, cookie, refresh). Audit:
  `tenancy.cross_tenant_rejected`, reason `token_of_other_tenant`.
- Minting outside a tenant scope is refused in multi-tenant mode.
- App passwords (Basic auth) and Login Flow v2 are per tenant; see
  [WebDAV and Nextcloud clients](#webdav-and-nextcloud-clients-m2-phase-e).
- Live per-request user flags (`get_user_flags`) answer NotFound for a
  user of another tenant, and revoke a token whose user's **membership**
  (`auth.tenant_memberships.state`) is no longer active. Login and refresh
  check membership too.

## Database

Migration `20261206000000_tenants.sql`.

- `auth.tenants`, `auth.tenant_hostnames`, `auth.tenant_memberships`.
  The default tenant is `00000000-0000-4000-8000-000000000001`.
- Every tenant-owned table gets `tenant_id NOT NULL`, defaulting to
  `auth.current_tenant_id()` for new rows. Uniqueness that was global
  (usernames, blob hashes, manifests, one active run per job…) is now per
  tenant. Foreign keys between tenant-owned tables are **composite**
  `(id, tenant_id)`, so a reference across tenants is a constraint
  violation (23503), not a policy question. `storage.role_grants`, whose
  parties are polymorphic, has a trigger that raises the same error.
- **Row-level security**, policy `tenant_isolation`:
  `tenant_id = auth.current_tenant_id() OR auth.in_platform_scope()`, for
  both reads and writes. `ENABLE`, not `FORCE`: the owning role must see
  every tenant so a data migration never silently processes one.
- `auth.current_tenant_id()` reads the connection setting
  `oxicloud.tenant_id`: unset → default tenant (single-tenant installs),
  `''` → NULL (no tenant: matches nothing), `'*'` → NULL but
  `in_platform_scope()` is true.
- **Every pool checkout rewrites the setting** from the acquiring task
  (`db.rs`, `before_acquire`), including to "none". A pooled connection
  therefore never carries the previous task's tenant. Cost: one round
  trip per checkout, multi-tenant mode only.

## Storage

`TenantRoutedBlobBackend` wraps the configured backend:

- default tenant → the existing backend, existing paths (no byte copy on
  upgrade);
- any other tenant → `<storage>/.tenants/<tenant-id>/.blobs/…`, created on
  first use;
- no tenant → error and audit `tenancy.blob_access_without_tenant`.

Routing happens **when the future is polled**, not when the method is
called, so a future built before entering a scope still lands in the
right namespace. Identical content uploaded by two tenants is two blobs;
deleting one leaves the other.

## Background jobs

The scheduler runs every registered job **once per active tenant**, each
under that tenant's scope (`scheduler::engine::run_per_tenant`); suspended
tenants are skipped, and a failure in any tenant fails the run.
`jobs.recoverable_runs`, `jobs.run_findings` and
`storage.pending_actions` are tenant-scoped, so cleanup in one tenant
(trash purge → blob GC → `backend_reclaim` unlink) never sees another's
rows or files.

## File versions (M2)

File versions (`docs/architecture/file-versions.md`) are tenant-isolated and
stay **on** in multi-tenant mode. `storage.file_versions` is tenant-scoped
like `storage.files` (RLS `tenant_isolation`, composite FK
`(file_id, tenant_id)`), and a version's blob reference lives in the same
tenant blob namespace as the file it came from. The version endpoints sit
under `/api/files/*`, which the allowlist already serves.

## Tenant quotas (M2 phase B)

The platform operator can give a tenant a storage quota
(`PUT /api/platform/tenants/{id}/quota`); it counts the tenant's files
and versions, refuses writes past it (507, audit
`tenancy.quota_exceeded`) and prunes the tenant's oldest versions rather
than refuse a save. The tenant's administrators read it at
`GET /api/admin/tenant/storage` on their own hostnames. The counters
(`storage.tenant_usage`) are tenant-scoped with RLS and exist only while
a quota is set. Details: [Storage Quotas](storage-quotas.md#tenant-quota).

## Owner departure (M2 phase B)

When a tenant admin deactivates or deletes a user, the user's files stay
in the tenant: deactivation gives a successor custody, delete or
"transfer now" hands the personal drives over whole (a completely empty
one is removed at delete instead). The successor must
be a user of the same tenant — RLS hides every other tenant's users, so
one from elsewhere is refused as unknown — and the custody records
(`storage.owner_departure_grants`) are tenant-scoped with composite
foreign keys to `auth.users (id, tenant_id)`. The same applies in
single-tenant mode. Details: [Owner Departure](owner-departure.md).

## Public links and drops (M2 phase C)

A link's token opens only on its own tenant's hostnames; on any other it
answers like an unknown token (404; audit `share.access_rejected`,
reason `token_of_other_tenant`). The visitor session and the unlock
cookie carry the tenant and are ignored elsewhere. The link tables
(`storage.shares`, `share_drops`, `share_drop_uploads`,
`tenant_link_policies`) are tenant-scoped with RLS. Each tenant's
administrators switch links and drops on and set the rules at
`GET/PUT /api/admin/tenant/link-policy`; the default in this mode is
off. An anonymous drop upload runs in the tenant's scope through the
normal upload path, so it lands in the tenant's blob namespace and counts
on its quotas. Details: [Public Links and Drops](public-links-and-drops.md).

## Resumable uploads (M2 phase D)

An upload exists only in the tenant it was created in, and only for its
creator. Its row (`storage.resumable_uploads`) is tenant-scoped with RLS
and tied to the creating user by a composite foreign key. On another
tenant's hostname the upload's id answers like an id nobody has (404;
audit `tus.access_rejected`, reason `upload_of_other_tenant`, found by
a lookup that runs after the answer is decided). The bytes of an
unfinished upload sit inside the tenant's storage root
(`<storage>/.tenants/<tenant-id>/.uploads/tus/`); the finished file
goes through the normal upload path into the tenant's blob namespace
and counts on the user, drive and tenant quotas, which are checked when
the upload is created and again when it completes. Unfinished uploads
live 24 hours and can be bounded per user and per tenant
(`OXICLOUD_TUS_MAX_INFLIGHT_BYTES_PER_USER`, `..._PER_TENANT`; no cap
by default, as in OpenCloud). A tenant's administrators list and clear
them under `/api/admin/tenant/uploads`, and the
expiry job runs once per tenant under that tenant's context. Details:
[Resumable Uploads and Conflict Handling](resumable-uploads.md).

## Office editing (M4)

`/wopi/*` and `/api/wopi/editor-url` are open on every tenant's hostname
when the operator has approved an editor. What keeps tenants apart:

- Locks (`storage.editor_locks`) and the tenant's choice of editors
  (`storage.tenant_office_settings`) carry `tenant_id` and are under forced
  RLS. The switch starts off for every tenant.
- A WOPI token names its tenant (`tid`). On another tenant's hostname it is
  refused, audited as `wopi.request_refused` with reason
  `token_of_another_organization`.
- An editor is told to call back on the hostname the person uses, so the
  hostname decides the tenant as everywhere. Where the operator gives
  editors one address for all (`OXICLOUD_WOPI_BASE_URL`, or an editor's
  `CALLBACK_URL`), that address belongs to no tenant; for `/wopi/files/*`
  on it, and nothing else, the signed token names the tenant
  (`OfficeCallbacks` in `middleware/tenant.rs`).
- The editors themselves are shared. One document is one process in
  Collabora and one key in ONLYOFFICE, both made from the full address with
  the file's UUID, so two tenants never meet in one. Collabora lets itself
  be framed only by the addresses it was started with, so the operator lists
  every tenant's (`COLLABORA_FRAME_ANCESTORS`, `docs/config/wopi.md`).

The rest is in [Office Editors](/architecture/office-editors); the test is
`tests/multitenant/85_office_editing.hurl`.

## WebDAV and Nextcloud clients (M2 phase E)

`/webdav` follows `OXICLOUD_ENABLE_WEBDAV` as in single-tenant mode, and
the Nextcloud API `OXICLOUD_ENABLE_NEXTCLOUD` (off by default). With the
second on, `OXICLOUD_MULTI_TENANT` serves the file-sync part of it and
nothing else.

| Open on every tenant's hostname | Still 404 |
|---|---|
| `/webdav`; `/status.php`; `/remote.php/webdav`; `/remote.php/dav/{files,uploads,trashbin,versions,avatars}`; `/ocs` capabilities, user, users, app password, notifications, recommendations, sharing, search; `/index.php/{204,login/v2,core/preview,avatar}`; `/login/v2`; `/api/auth/app-passwords`, `/api/auth/pending-flow` | `/caldav`, `/carddav`, `/remote.php/dav/{calendars,addressbooks,principals}`, `/.well-known/{caldav,carddav}`, any other `/remote.php`, `/ocs` or `/index.php` path, `/public.php`, `/ocm` |

**Why calendars and contacts stay off.** Their tables carry `tenant_id`
and RLS, but the doors were not walked: discovery under `/.well-known`,
principal URLs, shared calendars and their sync collections each need the
same review the file doors got here. Not trivially contained, so not done.

### Client credentials

Two tenants can each have an `owner`, so nothing may be keyed by username
alone.

| State | Key |
|---|---|
| App password lookup | the request's tenant, by RLS |
| Verification cache (300 s) | tenant + username + secret |
| Failed-login lockout | tenant + username + client address |
| Pending Login Flow v2 pairings | the tenant that started it; also a cap per tenant, so one tenant cannot use up the table |
| Back-off of a client that keeps failing (429) | tenant + client address + user agent |

An app password of tenant A on B's hostname is refused exactly like one
nobody has: 401, audit `auth.login_rejected`, reason
`credential_of_other_tenant`. That line names the 8-character prefix only
when the secret MATCHED a stored credential. A secret that matched none
(`unknown_app_password`) is most likely the user's account password typed
into a client, and no part of it is logged. Nor is a pairing's token:
whoever holds the poll token can collect the app password.

A pairing started on A cannot be described, granted, denied or polled on
B: 404, audit `nc_login_flow.rejected`, reason `flow_of_other_tenant`.
The attempt does not consume it. The URLs handed to the client (login
page, poll endpoint, `server`, theming) are built from the hostname the
request came in on (`tenant_context::base_url_here`), not from the
instance's one base URL.

### Ids, paths and state

- **Numeric file ids** come from one sequence for the whole server, so a
  neighbour's id is easy to guess. On `versions/{id}` and
  `core/preview?fileId=` a foreign id answers like an unknown one. So do
  trash item ids and the folder id in a `user~{folder}` drive marker.
  Audit `nc.object_rejected`, reasons `unknown_object`, `not_accessible`,
  `object_of_other_tenant`, with the door in `door`.
- **WebDAV locks** are held in memory per drive and path. They were keyed
  by path alone, so two users' (and two tenants') files at the same path
  locked each other out, in single-tenant mode too.
- **Chunked uploads** (`/remote.php/dav/uploads/{user}/{session}`) are
  staged in `<storage>/.tenants/<id>/.uploads/nextcloud/`. The default
  tenant keeps its existing directory. A session nobody has written to for
  24 hours is removed by the `resumable_uploads_expiry` job.
- **A chunked upload is stored only when it is whole.** The final `MOVE`
  compares the chunks with the client's `OC-Total-Length` (400 on a
  mismatch, as in Nextcloud). Without that header the client is taken at
  its word, except that a session without any chunk does not empty a file
  that has content. Audit `upload.assembly_rejected`, reasons
  `size_mismatch`, `no_chunks`, `unknown_session`. The chunks stay, so the
  client can send the missing one and `MOVE` again.

### What the clients on this address rely on

`/webdav` and `/remote.php/dav/files/{user}` name the same files. What a
verb means is written once, in `interfaces/api/handlers/dav_ops.rs`,
`dav_transfer.rs` and `webdav_handler.rs`; the two handlers differ in how a URL names a file and
in the properties they list. So COPY, LOCK, UNLOCK and the MKCOL rules are
the same at both, and they share one lock store.

- **Checksums.** rclone's Nextcloud mode wants the SHA-1 of every file it
  has sent: from the listing, or, when that has none, by `PATCH` +
  `X-Recalculate-Hash`, and then deletes the file again when the answer is
  not a 2xx. SHA-1 and MD5 are kept with the content,
  in `storage.content_checksums`
  ([content facts](derived-and-attached-blobs.md#content-facts--the-third-shape)),
  and listed as `oc:checksums` when known. The row belongs to the tenant:
  keyed by content alone, a listing would tell one tenant that another has
  the same file.
- **`OC-Checksum` on an upload is compared** (400, audit
  `upload.checksum_rejected`, reason `checksum_mismatch`), for a whole-file
  `PUT` and for the `MOVE` that assembles chunks. Nextcloud only writes it
  down; OpenCloud refuses, and so does this server. A checksum it cannot
  compute is ignored.
- **A locked file refuses every verb that changes it** without the token:
  423, audit `webdav.write_refused`, reason `locked`. A `LOCK` on a file
  that has one: `webdav.lock_denied`, reason `already_locked`.
- **Custom properties** take `Update` on the file, because everybody who
  sees the file sees them. The favourite star is the reader's own and
  takes `Read`. They are listed in the same `propstat` as the size and the
  ETag: the Nextcloud client keeps only the last one with status 200.

### Nextcloud file versions, tus, quotas

- `/remote.php/dav/versions/{user}/versions/{fileid}` serves the history
  of [File Versions](file-versions.md#nextcloud-clients).
- `files.tus_support` is advertised and a tus creation `POST` to a WebDAV
  folder URL works: [Resumable Uploads](resumable-uploads.md#tus-on-the-webdav-path).
- `quota-available-bytes`, `quota-used-bytes` and the OCS `quota` block
  report the smallest of the drive's, the user's and the tenant's room.
  The gates are the ones every other door uses, so a write past any of
  them is 507.

## Search (M3 phase A)

`GET /api/search`, `GET /api/search/suggest`, the Nextcloud unified
search (`/ocs/v2.php/search`) and the Nextcloud `d:searchrequest` are
served in multi-tenant mode; all of them go through `SearchService`.

- **Names** come from SQL over `storage.files` and `storage.folders`,
  under row-level security like every other listing.
- **Content** comes from the one Tantivy index of the server. Every
  document carries its file's `tenant_id`, and every query is
  `Must`-scoped to the request's tenant before the drive filter and the
  grant re-check (`tantivy_content_index.rs`). A task with no tenant
  finds nothing. Content-only hits are then hydrated through SQL under
  row-level security, so a stale or foreign id drops out there too.
- **Indexing.** `ContentIndexWorker` lists the active tenants with queued
  rows (platform scope, pure SQL) and drains each one inside its own
  scope: its queue rows, its files, its cached text
  (`storage.blob_extracted_text`, keyed by tenant and hash) and its blob
  namespace. Suspended tenants are skipped and keep their rows. The queue
  triggers copy the file row's tenant into the queue row.
- The results cache is keyed by user id, which is unique across tenants;
  flushing it (`DELETE /api/admin/search/cache`) stays a platform-tenant
  operation.
- When tenant deletion is built, it must also delete the tenant's index
  documents (one `delete_term` on `tenant_id`); until then a file's own
  delete removes its document.

## OCR (M3 phase B)

OCR through Apache Tika is a server add-on (`OXICLOUD_CONTENT_EXTRACTOR=tika`)
with a per-tenant switch on top: `GET`/`PUT /api/admin/tenant/ocr`, any
administrator of the tenant, stored in `storage.tenant_ocr_settings`
under row-level security. It is off for every tenant until its
administrators turn it on; a single-tenant install defaults to on. The
worker reads the switch inside the tenant's scope before sending any of
that tenant's files, and Tika's text is cached per tenant like the
built-in extractor's. Turning it on queues the tenant's existing files
once. Details: [Content Extraction and OCR](/architecture/content-extraction).

## Virus scanning (M3 phase C)

Scanning uploads is a server add-on (`OXICLOUD_ANTIVIRUS_SCANNER=clamav`
or `icap`) with a per-tenant switch on top: `GET`/`PUT
/api/admin/tenant/antivirus`, any administrator of the tenant, stored in
`storage.tenant_antivirus_settings` under row-level security. Off for
every tenant until its administrators turn it on; a single-tenant install
defaults to on. The gate reads the switch inside the uploading request's
tenant scope, so one tenant's setting never scans or refuses another's
uploads.

- The quarantine (`storage.quarantined_uploads`), the allow decisions a
  release makes and the partly-scanned records
  (`storage.partly_scanned_content`) are rows of the tenant, under
  row-level security; `GET /api/admin/tenant/quarantine` lists only the
  caller's tenant, and another tenant's item id answers 404 to release
  and delete.
- A held item's content stays in the tenant's own blob namespace, with
  its reference counted there. Releasing content allows those bytes in
  that tenant only: the same bytes uploaded to another tenant that scans
  are scanned and refused there.
- The scanner and its workers (`OXICLOUD_ANTIVIRUS_WORKERS`) are shared by
  the whole server: a scanner outage refuses uploads (503) in every tenant
  that has scanning on and in none that has it off.

Details: [Virus Scanning of Uploads](/architecture/virus-scanning). Gate
steps 95–96 cover it against `fake-clamd`.

## Data protection (M3 phase D)

Each tenant has its own DLP policy (`GET`/`PUT /api/admin/tenant/dlp`,
any administrator of the tenant), off until they turn it on, in both
modes. The server only needs content search on
(`OXICLOUD_ENABLE_SEARCH`, the default): the rules read the text the
content-index worker extracts.

- The policy (`storage.tenant_dlp_policies`), the verdicts
  (`storage.dlp_content_verdicts`) and the labels people set
  (`storage.file_labels`) are rows of the tenant, under row-level
  security. Verdicts are keyed by (tenant, content hash, policy version),
  as the extraction cache is, so the same bytes in two tenants are judged
  by each tenant's own policy, and a tenant with DLP off gets none.
- The worker records verdicts and runs each tenant's re-check after a
  policy change inside that tenant's scope; the tenants due a re-check
  are found with one platform-scope read.
- "Outside" means outside the request's tenant: a public-link visitor of
  that tenant's link, or that tenant's external users. Another tenant's
  users never reach the tenant's files at all.
- The policy is cached per tenant for 15 s in each process.

Details: [Data Loss Prevention and Sensitivity Labels](/architecture/data-loss-prevention).
Gate step 97 covers it.

## Network rules (M3 phase E)

Each tenant has its own network rules (`GET`/`PUT
/api/admin/tenant/network`, any administrator of the tenant): the address
ranges its people may connect from and the doors those ranges guard. Off
until they turn it on, in both modes.

- The rules are a row of the tenant (`auth.tenant_network_rules`, under
  row-level security), cached per tenant for 15 s in each process.
- Both request gates run inside the tenant binding, so a request on a
  tenant's hostname is judged by that tenant's rules only, and a tenant
  with no rules refuses nothing.
- The client's address is read once for the whole server
  (`OXICLOUD_TRUST_PROXY_CIDR` is the operator's, not a tenant's). A
  server that trusts every proxy refuses to let any tenant switch rules
  on.

Details: [Network Rules](/architecture/network-rules). Gate step 98
covers it.

## Secure view (M3 phase F)

Each tenant has its own secure-view switch (`GET`/`PUT
/api/admin/tenant/secure-view`, any administrator of the tenant). Off
until they turn it on, in both modes.

- The switch is a row of the tenant (`storage.tenant_secure_view_settings`,
  under row-level security), cached per tenant for 15 s in each process.
- The grant gate and the page gate both read the caller's own tenant, so
  one tenant turning it on lets nobody in another tenant grant the role
  or have a page drawn.
- Drawing limits (`OXICLOUD_SECURE_VIEW_*`) are the operator's, shared by
  every tenant; the helper processes are counted per server process.

Details: [Secure View](/architecture/secure-view). Gate step 99 covers it.

## Comments and suggested edits (M4)

Each tenant has its own comments switch (`GET`/`PUT
/api/admin/tenant/comments`, any administrator of the tenant). On until
they turn it off, in both modes; the default lives in
`comment_service::DEFAULT_ENABLED`.

- Comments, suggestions and the switch are rows of the tenant
  (`collab.comments`, `collab.suggestions`,
  `collab.tenant_comment_settings`, under row-level security). Their
  foreign keys carry the tenant, so a comment names a file of its own
  tenant only, and a reply a thread of the same file.
- `@mentions` are looked up in `auth.users` under row-level security: the
  same username in two tenants is two people, and only the writer's
  tenant's is told.
- The routes are on the allowlist: `/api/files/{id}/comments…` and
  `…/suggestions…` (under `/api/files`), `GET /api/comments/status`, and
  the bell, `/api/notifications`, which was closed in multi-tenant mode
  until mentions needed it. Its rows are the user's own and under
  row-level security.
- The message bus is off in multi-tenant mode, so the web app refreshes
  an open discussion every 20 seconds instead of live updates.

Details: [Comments and Suggestions](/architecture/comments-and-suggestions).
Gate step 81 covers it.

## Organizational units and groups (M4)

Units, unit administrators and group management are served on every
tenant's hostname (`/api/org-units`, `/api/groups`). Until M4 only the
share picker's `GET /api/groups/search` was open in this mode, so an
organization other than the default one could not manage its own groups.

- `auth.org_units`, `auth.org_unit_users`, `auth.org_unit_groups` and
  `auth.org_unit_admins` are tenant-scoped under row-level security.
  Their foreign keys carry the tenant, so a unit's parent, its people,
  its groups and its administrators are always the same tenant's; the
  same holds for `auth.subject_groups` and `auth.subject_group_members`
  since M1.
- A caller's authority is read per request, under the same policy
  (`OrgUnitService::authority`): an assignment in one tenant is
  invisible in every other, and so is the unit it names.
- An id from another tenant answers 404, like one that does not exist:
  a unit, a person, a group, and a group offered as a nested member.
- Storage defaults and caps are per unit; the tenant's own quota still
  binds every write.

Details: [Organizational Units and Delegated Administration](/architecture/delegated-administration).
Gate step 82 covers it.

## Partner organizations (M4)

Sharing with partner organizations (`OXICLOUD_ENABLE_OCM`, off by
default) is not switched off in this mode: two organizations of one
server become partners exactly as two servers do, each by the other's
hostname. Nothing passes between them in memory. A call to a partner
that is another organization here goes to this process's own listener
with the partner's name in `Host`, and comes in through the tenant
layer like any request for that organization.

- Every `ocm.*` table is tenant-scoped under row-level security with
  composite foreign keys: a partner, a contact, an invitation, a sent
  and a received share are always one organization's. A stand-in
  account for a partner's person is a user of the organization that
  knows them, and of no other.
- Each organization chooses its **address for partners** from its own
  registered hostnames. It is stored, never taken from a later
  request's `Host`.
- The tenant layer opens `/.well-known/ocm`, `/ocm-provider`,
  `/ocm/shares`, `/ocm/notifications`, `/ocm/invite-accepted` and
  `/ocm/dav` on every tenant's hostname. A share id or secret of one
  organization presented on another's hostname is an unknown share
  (`401`), like one that does not exist.
- An operator's `OXICLOUD_OCM_INTERNAL_HOSTS` entry names the
  organization it applies to, so one organization's exception to the
  public-address rule is not another's.
- The key that seals received secrets is the server's, and each sealed
  value is bound to its organization's id: copied into another
  organization's row it does not open.
- Such a call arrives from this machine's own address whichever
  organization makes it. So that the budgets at a partner's door are
  each caller's own, it carries the calling organization's id and a
  token only this process has, and is counted as that organization
  ([Partner sharing § Limits](partner-sharing.md#limits-and-housekeeping)).
- The housekeeping pass runs once per organization that has partners,
  in that organization's scope. The organizations are handled side by
  side with a bound and a time limit each, so one organization's slow
  partner does not hold up another organization's pass
  ([Partner sharing § Limits](partner-sharing.md#limits-and-housekeeping)).

Details: [Sharing with Partner Organizations](/architecture/partner-sharing).
Gate steps 83 and 84 cover it.

## AI apps (M4)

The AI connector (`OXICLOUD_ENABLE_AI_CONNECTOR`, on by default) works on
every tenant's hostname and is off until that tenant's administrators turn
it on (`/api/admin/tenant/ai-connector`).

- `auth.ai_connections`, `auth.ai_connection_tokens`,
  `auth.ai_sign_in_codes` and `storage.tenant_ai_connector_settings` are
  tenant-scoped under row-level security. A token is looked up under the
  tenant the hostname names, so one tenant's token is an unknown one on
  another's.
- `/mcp`, `/oauth/*` and the two `/.well-known/oauth-*` documents are open on
  every tenant's hostname; the addresses in them are that hostname's.
- A sign-in that waits for the person's answer is held in memory with its
  tenant, and each tenant may have a fifth of them waiting at most.

Details: [AI Connector](/architecture/ai-connector). Gate step 86 covers it.

## AI assistant

The built-in assistant (`OXICLOUD_ENABLE_AI_ASSISTANT`, on by default) is
off on every tenant until that tenant's administrators name a model
(`/api/admin/tenant/ai-assistant`).

- `storage.tenant_ai_assistant_settings` is tenant-scoped under row-level
  security: one row per tenant, holding where its model is and the sealed
  key for it. The key is sealed with the tenant's id as associated data,
  so a row copied to another tenant does not open.
- An address on the server's own network is usable only where the operator
  listed it, and in multi-tenant mode an entry of
  `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES` must name the tenant it is for
  (`<tenant id>=http://host:port`); an entry without one is refused at
  start. Otherwise any tenant's administrator could point the server at a
  neighbour's model, or at the platform's own services.
- A question runs under the asker's tenant context from start to end
  (`tenant_context::spawn`), so every search and read behind an answer is
  the asker's tenant's.
- The limits on questions (one at a time, twenty a minute) are keyed by
  tenant and person.

Design: [AI Assistant](/architecture/ai-assistant).

## Last connection, SSO invitations, countries (upstream sync, 2026-12)

What came in with OxiCloud main d6c1f821, and how it sits with tenants:

- **Last connection** (`auth.users.last_seen_at`, `last_seen_ip`) is a
  column of the user, so row-level security keeps it in the user's
  tenant. It is written by the session last-seen flush (platform scope,
  pure SQL over existing rows) and by an app-password sign-in, in the
  request's tenant. A tenant's administrators see it for their own users
  only.
- **SSO invitations** (`sso_pending`, `POST /api/admin/users`) can be
  created by any tenant's administrators, and the row is the tenant's.
  Single sign-on is served on the default tenant's hostnames only (`/api/auth/oidc`
  is not on the allowlist), so an invitation in another tenant cannot be
  claimed: the account signs in only once its administrator sets a
  password. The same holds for the OIDC admin-group role sync.
- **Countries beside addresses** come from one database file for the
  whole server (`OXICLOUD_GEOIP_DATABASE_PATH`, the operator's), which
  holds no tenant data. Its optional `geoip_update` job runs once per
  active tenant like every job; the first run fetches the month's file
  and the rest find it current and skip.

Gate step 45 covers the first two.

## Tenant administration

`/api/platform/tenants` (default tenant, Owner role, admin scope):
list, create (tenant + hostnames + first owner, atomically from the
caller's view: if owner creation fails the tenant is left suspended and
the error says so), suspend, activate, and the storage quota
(`/{id}/quota`, `/{id}/storage`). The default tenant cannot be
suspended. Tenant admins manage their own users and sessions through the
existing `/api/admin/users` and `/api/admin/sessions` (which includes
naming a successor and `POST /api/admin/users/{id}/handover`), and read
their storage at `/api/admin/tenant/storage`, and set their link policy
at `/api/admin/tenant/link-policy` and their data-protection policy at
`/api/admin/tenant/dlp`.

## Known limits (M1)

- Local, unencrypted storage only. Backend migration and storage admin
  tools are not tenant-aware and stay default-tenant only.
- Granting to the "all internal users" group fails outside the default
  tenant (the group row is the default tenant's).
- A hostname or tenant state change takes up to 15 s to reach other
  server processes (host cache TTL).
- Everything in the forced-off feature list above.
- A public-link token is unique across the whole server, not per tenant.
- Pending Nextcloud pairings, WebDAV locks and the app-password cache are
  held by one server process: several processes need sticky routing
  ([Where authentication state lives](auth-state-storage.md)).
- Mails that carry a link (login help, for example) still use the
  instance's base URL, not the tenant's hostname.
- A read link's open visitor session outlives a password change until
  the session expires (8 h); revoking the link ends it at once.

## Tests

| What | Where |
|---|---|
| Two tenants end to end: upload, list, share, download, cross-tenant refusals, disabled surfaces, cleanup isolation, revocation of each credential type, suspended membership | `tests/multitenant/run.sh` (Hurl + DB/disk checks) |
| Runtime role + one-connection pool: missing/stale context sees nothing, foreign writes refused, cross-tenant FK rejected; every app table is tenant-scoped or on the platform list; every FK between tenant tables carries `tenant_id` | `tests/multi_tenant_db_isolation.rs` (`--features integration_tests`) |
| File versions across tenants: every version door 404s across tenants, mixed file/version ids refused, deleting one tenant's version leaves the other's identical bytes | `tests/multitenant/12_versions.hurl` + DB checks in `run.sh` |
| Tenant quota and owner departure: a fresh tenant's quota refuses a write and prunes history instead of refusing a save, lifting it lifts the refusal, other tenants unaffected, no platform API on a tenant hostname; a successor from another tenant refused, another tenant's admin cannot act on the user, custody records and handed-over drives stay in the tenant, refusals audited | `tests/multitenant/40_tenant_quota_and_departure.hurl` + DB and log checks in `run.sh` |
| Last connection and SSO invitations: B's invitation not in A's list and unknown on A's hostname, no single sign-on on B's hostname, the last-connection rollup reaches B's rows | `tests/multitenant/45_last_seen_and_sso.hurl` + DB checks in `run.sh` |
| Tenant quota counters: triggers keep them in step, pruning takes the oldest versions and never a file, recompute repairs drift, another tenant's writes leave them alone | `tenant_quota_pg_repository.rs` (`--features integration_tests`) |
| Public links and drops: one tenant's token, visitor session and unlock cookie refused on the other's hostname exactly like an unknown token; links off by default and closed again when the admin switches them off; a drop's file, blob and provenance rows land in its own tenant; audit reasons present, no full token in the log | `tests/multitenant/50_links_and_drops.hurl` + DB, blob and log checks in `run.sh`; `multi_tenant_db_isolation.rs` step 10 |
| WebDAV and the Nextcloud API on two tenants with the same user name, paths and upload ids: app passwords, pairings, locks, chunk sessions, versions, trash ids, drive markers and tus uploads of one tenant unknown on the other; destinations on another host refused; tenant quota reported and enforced; a deactivated user's client shut out; chunks staged per tenant; no part of an unmatched password in the log | `tests/multitenant/70_webdav_and_nextcloud.hurl` + DB, disk and log checks in `run.sh`; `multi_tenant_db_isolation.rs` step 11 |
| The same bytes in two tenants, a checksum known in one only; a lock taken at the Nextcloud address of one tenant without effect on the other | `tests/multitenant/70_webdav_and_nextcloud.hurl` sections 3 and 9 + row checks in `run.sh` |
| An abandoned chunked upload of one tenant removed, another tenant's current one kept | `tests/multitenant/72_chunk_session_expiry.hurl` + disk checks in `run.sh`; unit test in `nextcloud_chunked_upload_service.rs` |
| Roles and credential scopes hold when the server runs under `OXICLOUD_BASE_PATH` | `tests/multitenant/73_base_path.hurl`; unit test in `middleware/policy.rs` |
| `/webdav/` listing every drive at its root: each tenant's own drives only, the same drive name in two tenants kept apart, app passwords valid after a restart | `tests/multitenant/71_webdav_drive_root.hurl` |
| Search on two tenants with the same words in names and content: each sees only its own files, names, snippets, counts and suggestions; another tenant's file id is never a hit | `tests/multitenant/80_search.hurl` + index checks in `run.sh`; unit tests in `tantivy_content_index.rs` |
| OCR: off by default, only the tenant that turned it on sends pictures to Tika, its text found only there; a Tika outage queues the scan again; turning it on later reads the tenant's earlier pictures | `tests/multitenant/90_ocr_switch.hurl` to `94_ocr_backfill.hurl` against `fake-tika` + log checks in `run.sh` |
| Virus scanning: off by default, one tenant's switch scans and refuses only its own uploads; quarantine rows, references and blob namespace per tenant; another tenant's item 404s; a release allows the bytes in that tenant only; a scanner outage refuses only where scanning is on | `tests/multitenant/95_antivirus.hurl`, `96_antivirus_outage.hurl` against `fake-clamd` + DB, disk, scan-log and audit checks in `run.sh` |
| Data protection: off by default; one tenant's policy keeps its own copy of some bytes in and leaves another tenant's copy of the same bytes alone; verdict and policy rows per tenant; another tenant's file label 404s, its findings stay empty | `tests/multitenant/97_dlp.hurl` + DB and audit checks in `run.sh` |
| Network rules: one tenant's rules refuse its own sync clients from outside its range, the other tenant's sync and the first tenant's web app keep working; switching off restores it | `tests/multitenant/98_network_rules.hurl` + audit checks in `run.sh` |
| Secure view: one tenant's switch lets it grant the role and draw its pages; the other tenant can do neither, and finds nothing of the first's; switching off stops drawing | `tests/multitenant/99_secure_view.hurl` + DB and audit checks in `run.sh` |
| AI apps: one tenant's switch, keys, waiting sign-ins, codes and tokens unknown on the other's hostname, its files unknown to the other's app, addresses of the hostname asked | `tests/multitenant/86_ai_connector.hurl` + DB and audit checks in `run.sh`; `ai_connector_pg_repository.rs` (`--features integration_tests`) |
| AI assistant: one tenant's model, key and switch unknown on the other's hostname, an own-network address listed for one tenant refused to the other, the model asked with that tenant's key and files only | `tests/multitenant/87_ai_assistant.hurl` + DB, model-log and audit checks in `run.sh` |
| Units, unit administrators and groups: two tenants with the same unit and group names; one tenant's unit, person, group and unit administrator unknown (404) on the other's hostname; a unit administrator's reach ends at the tenant; every new row carries its own tenant | `tests/multitenant/82_org_units.hurl` + DB and audit checks in `run.sh`; unit test in `middleware/tenant.rs` |
| Context rules, routing, hostname parsing, allowlist | unit tests in `tenant_context.rs`, `tenant_routed_blob_backend.rs`, `tenant_ports.rs`, `middleware/tenant.rs` |
