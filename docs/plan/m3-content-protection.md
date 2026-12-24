# Multi-tenant fork — M3 plan (content protection and OCR)

Status: planned 2026-12-17 on fork `main` 1ea5fa8. Phases A to F merged
(F's server side as PR 18, e220633); F's web screens built on `main`
e220633 (branch `claude/project-thread-3kyeia`), not yet merged.
Inputs: [`multi-tenant-m2.md`](multi-tenant-m2.md),
[`../architecture/multi-tenancy.md`](../architecture/multi-tenancy.md),
project handoff § M3.

## Scope

M3 adds content protection on top of M1's tenant isolation and M2's file
platform: OCR for search, scanning before publish, DLP rules and
sensitivity labels with quarantine and controlled release, network (IP)
rules, and protected viewing (no download, watermarked previews). Server
only; native client features are out of scope.

## Decisions this plan follows

- **OCR is an optional add-on, off by default**, set up like OpenCloud's
  Tika extractor: a separate Tika service, chosen by configuration.
- **DLP is optional and off by default per organization (tenant).** Once
  an organization turns a policy on, it **fails closed**: no verdict, a
  scanner error or an outage refuses the exposure; it never lets it through.
- **Defaults match OpenCloud v9.1.1** where we have to pick one, unless the
  OpenCloud default is unsafe.
- **Single crate, upstream layout.** Each add-on sits behind a port in
  `application/ports/` with its adapter in `infrastructure/`; no workspace
  split.

## What exists today (1ea5fa8)

- Content search: one Tantivy index for the whole server
  (`infrastructure/services/search_index/`), fed by `content_index_worker`
  from the built-in extractor (`text_extractor.rs`: plain text, PDF text
  layer, docx/xlsx/pptx, ODF). Hits are filtered by the caller's drives and
  re-checked against grants before a snippet is returned. A scanned PDF
  comes back `Empty`, an image `Unsupported`.
- **Search is forced off in multi-tenant mode**
  (`apply_multi_tenant_feature_limits`; M0 inventory: "one Tantivy index for
  the server"). With it off, no text is extracted there either, so OCR and
  DLP have nothing to work on in multi-tenant mode until search is scoped
  per tenant. That is why phase A comes first.
- `storage.blob_extracted_text` is already keyed by `(tenant_id, blob_hash)`.
- No scanning, staging, labels, quarantine, IP rules, secure view or
  watermarks. Every write door publishes the new bytes the moment they land.

## OpenCloud v9.1.1 reference defaults

Sources: docs.opencloud.eu service pages for `search`, `antivirus`,
`postprocessing`, `policies`, `graph` (read 2026-12-17).

| Setting | OpenCloud v9.1.1 | OxiNimbus today | Plan |
|---|---|---|---|
| Content extractor | `SEARCH_EXTRACTOR_TYPE=basic`; `tika` opt-in | built-in only | `OXICLOUD_CONTENT_EXTRACTOR=basic` (default) or `tika` |
| Tika address | `SEARCH_EXTRACTOR_TIKA_TIKA_URL=http://127.0.0.1:9998` | – | `OXICLOUD_TIKA_URL`, same default |
| Tika stop-word cleaning | `false` | – | same |
| Extraction size limit | `SEARCH_CONTENT_EXTRACTION_SIZE_LIMIT=20 MiB` | 32 MiB | **20 MiB** |
| Steps after upload | `POSTPROCESSING_STEPS=[]` (none) | none | none unless the organization enables a policy |
| Step retry | 5 s base, doubling, 14 retries, then abort (file kept, not reachable) | – | same |
| Virus scanner | `clamav` or `icap`; scan timeout 5 min; 10 workers | – | clamd and ICAP adapters, same defaults |
| Max scan size | 100 MB, mode `partial` (only the first 100 MB scanned) | – | same: first 100 MB scanned, file marked partly scanned (decided 2026-12-18) |
| Infected file | `delete` | – | **quarantine** for administrators to release or delete (decided 2026-12-18) |
| Scanner unreachable | abort: file kept, not published | – | upload refused (503 + `Retry-After`), nothing stored: fail closed, decided 2026-12-21 with scanning during the upload |
| Policy engine | OPA / Rego; a missing rule denies | – | native rules in Rust, no OPA |
| Secure-view share role | exists; not in `GRAPH_AVAILABLE_ROLES` by default | – | off until an administrator enables it |

OpenCloud has no built-in DLP: it relies on an external DLP gateway over
ICAP and the `policies` step. The native detectors in phase D go beyond it,
as the handoff asks.

## Phases

| Phase | What | Why this order |
|---|---|---|
| **A** | Search per organization: content search safe to turn on in multi-tenant mode | OCR text and DLP verdicts both come out of the extraction worker, which does not run in multi-tenant mode today |
| B | OCR add-on through Tika | Needs A; self-contained, no change to who can see what |
| C | Scan before publish (held uploads, quarantine, scanner adapters) | The choke point D enforces through; riskiest, touches every write door |
| D | DLP rules and sensitivity labels, external-sharing enforcement | Needs C's verdicts and B's text |
| E | Network rules: trusted proxies, per-organization IP allow lists | Independent, small |
| F | Protected viewing: secure-view role, no original bytes, watermarked previews | Needs D's labels to decide who is restricted |

### A — Search per organization

- One index for the server, as one database holds every tenant's rows:
  every document carries its file's `tenant_id`, and every query is
  `Must`-scoped to the request's tenant before the drive filter and the
  grant re-check. A task with no tenant finds nothing.
- The extraction worker drains the queue per tenant under that tenant's
  scope (row-level security, its blob namespace), never platform scope,
  for anything that reads a blob. Suspended tenants are skipped.
- The queue triggers copy the file row's tenant into the queue row.
- Lift the multi-tenant block on search (`/api/search`, `/suggest`, GET
  only) once the two-tenant tests pass.
- Extraction size limit 32 MiB → 20 MiB (OpenCloud).
- Evidence: two tenants with the same words in names and content, and one
  byte-identical file; each sees only its own names, snippets, counts and
  suggestions; the identical content is extracted once per tenant;
  existing single-tenant search tests unchanged.

Rejected: one index directory per tenant. Each open Tantivy index keeps
its own writer (a thread and up to 64 MiB of heap) and reader, so memory
grows with the number of tenants, and the worker would juggle open
writers. The isolation it adds over a mandatory tenant term is the same
the database gives with row-level security. Deleting a tenant's documents
is one `delete_term` on `tenant_id`, to be wired in when tenant deletion
exists.

**Result (built 2026-12-17 on 1ea5fa8, merged as PR 10).**

- Index schema version 3 (adds `tenant_id`): an existing index is wiped
  and reseeded once on upgrade; extracted text in
  `storage.blob_extracted_text` is kept, so the reseed re-reads no blob
  it already has text for.
- Migration `20261217000000_search_index_queue_tenant.sql`: the queue
  triggers copy `tenant_id`; index on `(tenant_id, id)` for the
  per-tenant drain.
- Multi-tenant mode serves `GET`/`HEAD` `/api/search` and
  `/api/search/suggest`; the other search routes (cache flush) stay
  refused. A share visitor gets 403 from the policy gate, as before.
- Two behaviours kept from before, now pinned in the gate test:
  `total` counts name matches only; suggestions without `folder_id`
  cover root-level items only.
- Checks: `cargo fmt`, `clippy -D warnings` clean; unit 1,802;
  integration 1,968 (including the 13 Docker-backed tests; one hit a
  Docker Hub pull limit and passed on re-run); Hurl API 175 files /
  4,524 requests; multi-tenant gate passes with the new
  `tests/multitenant/80_search.hurl` (17 requests) and its database
  checks (shared file extracted once per tenant, queues drained, index
  version 3, no tenant-scope warnings in the log). Red check: without
  the tenant clause, `tenant_clause_alone_keeps_tenants_apart` fails.

### B — OCR add-on (Tika)

- The built-in extractor stays the default; Tika is a second extractor
  behind a plain HTTP client. `reqwest` is already a dependency: no new
  crate.
- Server setting picks the extractor (default `basic`); a per-tenant switch,
  default off, on top of it.
- Only what the built-in extractor cannot read goes to Tika: images (JPEG,
  PNG, TIFF), PDFs without a text layer, formats it does not know (legacy
  Office, RTF, mail). The cache row is tagged with the extractor version so
  only those blobs are re-processed when OCR is switched on.
- Tika unreachable or timing out is transient: nothing stored, retried
  later. It is never recorded as "this file has no text".
- Size, time and queue limits; a Compose profile with the Apache Tika
  "full" image (Tesseract inside). Tika is Apache-2.0 and runs as its own
  service, so nothing is linked into the MIT core.
- Evidence: unit and Hurl tests against a fake Tika (text, outage, retry,
  tenant switch off = nothing sent); a real Tika run with a synthetic
  scanned PDF and PNG.

**Result (built 2026-12-17 on main 456dc3a, not yet merged).** Design:
`docs/architecture/content-extraction.md`.

- Settings: `OXICLOUD_CONTENT_EXTRACTOR=basic|tika` (default `basic`),
  `OXICLOUD_TIKA_URL` (default `http://127.0.0.1:9998`, as OpenCloud),
  `OXICLOUD_TIKA_TIMEOUT_SECS` (default 300: OpenCloud 9.3 added this
  timeout with that default; v9.1.1 had none, and an unbounded wait is
  not a safe default). All three are in `example.env`, the config-file
  table and the example TOML.
- Per-organization switch: `GET`/`PUT /api/admin/tenant/ocr`, table
  `storage.tenant_ocr_settings` (migration
  `20261217010000_ocr_setting_and_index_retry.sql`). Off by default in
  multi-tenant mode; on by default on a single-tenant install, where the
  server setting is the organization's choice.
- Routing (`plan_for`, `document_format::ocr_candidate`): pictures and
  legacy formats go to Tika; PDFs and office files only when the
  built-in extractor found no text; plain text never.
- Outage: the file is indexed by name and queued again with
  `not_before`/`attempts` (5 s doubling to one hour, no attempt limit);
  a 30 s circuit breaker; nothing cached. A timeout while Tika still
  answers its health probe (`GET /version`) counts as that file's
  failure, not an outage: otherwise one file that stalls Tika would be
  retried forever. At most 8 Tika calls per batch. Switching on queues
  the organization's existing files once.
- Tika runs as a Compose service under the `ocr` profile
  (`apache/tika:4.3.0-full`, no published port). The client speaks
  `PUT /rmeta/text`, which Tika 3 and 4 both serve.
- Instead of the "extractor port" planned above, the worker holds a
  concrete Tika client and a pure routing function (`plan_for`): there
  is one implementation of each, and the routing is what the unit tests
  pin.
- Kept on purpose: turning the switch off stops new sends but keeps the
  text Tika already extracted (in the cache and the index) until the
  file changes.
- Checks: `cargo fmt`, `clippy -D warnings` clean; frontend
  `npm run check` and Vitest 1,209; unit 1,821; integration 1,987
  (including the 13 Docker-backed tests); Hurl API 176 files / 4,532
  requests including the new `tests/api/admin_tenant_ocr.hurl`;
  multi-tenant gate passes (21 files, 527 requests) with steps 90–94
  against `fake-tika`: switch off sends nothing, only pictures are sent,
  outage stores nothing and retries, recovery indexes, switching another
  organization on backfills; 4 sends in all. `tests/ocr/real-tika.sh`
  passes against `apache/tika:4.3.0-full` and `3.4.0.0-full` (a
  rendered PNG and an image-only PDF become searchable).

### C — Scan before publish

Planned as OpenCloud does it: new bytes held as `processing` after the
upload, published once the scan passes. Built instead as **scanning during
the upload**, as Nextcloud's `files_antivirus` does (decided by Coleman,
2026-12-21): the scan runs between "bytes stored in the chunk store" and
"bytes become a file's content", and the request waits for it.

Why not a `processing` state:

- An async state breaks sync clients either way. Serving the old content
  under the new metadata corrupts their view; a new file missing from
  `PROPFIND` after a `201` makes the Nextcloud client delete its local
  copy.
- With only clean content ever reaching `storage.files`, no read door
  (download, ranges, WebDAV and Nextcloud `GET`, links, ZIP, WOPI,
  thumbnails, previews, search, metadata jobs) needs a new check. A held
  state would have needed a gate on every one of them.
- Nextcloud users (the customer target) already know the answer an
  infected upload gets there: `403`.

The cost: an upload waits for its scan (bounded by the 5 min timeout), and
a scanner outage refuses uploads instead of queueing them. The client
still has its file and retries on `503`.

Decisions (Coleman, cards):

- 2026-12-18: an infected upload is **quarantined** for the organization's
  administrators to release or delete, audited (OpenCloud deletes it).
- 2026-12-18: a file over the scan size has its first 100 MB scanned and
  is then published, recorded as partly scanned (OpenCloud `partial`).
- 2026-12-21: scan during the upload; infected = `403` and held; scanner
  down or timeout = `503` + `Retry-After`, nothing stored.

**Result (built 2026-12-21 on main 0b7cc95, not yet merged).** Design:
`docs/architecture/virus-scanning.md`.

- Settings: `OXICLOUD_ANTIVIRUS_SCANNER=none|clamav|icap` (default
  `none`), `_CLAMAV_SOCKET`, `_ICAP_URL`, `_ICAP_SERVICE`,
  `_SCAN_TIMEOUT_SECS`, `_MAX_SCAN_SIZE`, `_WORKERS`, all with OpenCloud's
  defaults; in `example.env`, the config-file table and the example TOML.
- Per-organization switch `GET`/`PUT /api/admin/tenant/antivirus`, the
  same `TenantSwitchService` as OCR (the OCR switch port was generalised,
  not copied). Off by default in multi-tenant mode, on by default on a
  single-tenant install.
- Twelve doors call the gate: REST upload, replace and chunked; tus;
  WebDAV `PUT`/`PATCH`; Nextcloud `PUT`/`PATCH` and chunked `MOVE`;
  upload-only drops; WOPI PutFile; delta commit; the collaborative
  editor's save; external mounts (staged in the chunk store, scanned,
  then copied).
- Quarantine: table `storage.quarantined_uploads` (held, releasing,
  released, deleted), a registered blob reference source so the garbage
  collector keeps held content; admin list, release (delivers as the
  original user to the original folder or file, renamed on a clash, and
  allows those bytes in the organization), delete. Partly scanned files:
  `storage.partly_scanned_content` and an admin list. Migration
  `20261221000000_upload_virus_scan.sql`.
- Errors: `ContentQuarantined` (403) and `ScannerUnavailable` (503,
  `Retry-After: 30`) in every door's API docs.
- No new crate: clamd `INSTREAM` and ICAP `RESPMOD` clients are in-tree.
  Compose `antivirus` profile with `clamav/clamav:1.5` and
  `StreamMaxLength 100M`; ClamAV is GPL-2.0 and runs as its own service.
- Checks: `cargo fmt`, `clippy -D warnings` clean; frontend
  `npm run check` and Vitest 1,209; unit 1,847; integration 2,019
  (including the Docker-backed tests); Hurl API 180 files / 4,639
  requests, with section 9 against `fake-clamd`: all twelve doors refused
  and held, repeats counted, release to folder, file, drop inbox and
  mount, a release whose folder is gone kept held (409), delete, the
  partial scan (only the first bytes sent), the switch off, the outage on
  REST, WebDAV and tus and the tus upload completing once the scanner is
  back; multi-tenant gate passes (23 files, 560 requests) with steps
  95–96: per-tenant switch, quarantine rows, references and blob
  namespace, cross-tenant 404, outage only where scanning is on.
  `tests/antivirus/real-clamav.sh` passes against `clamav/clamav:1.5`
  (ClamAV 1.5.5): EICAR refused on REST and WebDAV and named
  `Eicar-Test-Signature`, a 120 MB file stored after its first
  100,000,000 bytes passed, whole-file scanning past `StreamMaxLength`
  refused with 503. The gate's OCR search steps (91, 93, 94) now wait
  1.5 s for the index searcher to reload: step 91 failed once in three
  runs without it.

Follow-ups (not built):

- The collaborative editor retries a refused save on every flush, so one
  document can leave several held items (one per distinct content).
  No API test drives the collab door; its gate is covered by review only.
- A release into a folder that went to the trash lands there (the
  shared insert does not look at the trash flag).
- Pre-existing, seen while wiring the doors: the REST chunked completion's
  `mtime` refusal after ingest and some WOPI error paths do not give the
  ingested reference back, so that content's count stays one too high and
  it is never collected (wasted space, no bytes lost).
- The ICAP client is tested against an in-process server only, not a real
  c-icap.
- Content stored while an organization had scanning off is not scanned
  when it turns scanning on (no backfill); a re-scan job fits with D's.

### D — DLP rules and sensitivity labels

- Per-tenant label list and policy, off by default (same pattern as the
  link policy: port, service, `GET/PUT /api/admin/tenant/...`).
- Built-in detectors over extracted text (OCR text included once B is on):
  payment card numbers with a Luhn check, IBAN, US SSN, custom keywords and
  patterns.
- Actions: apply a label, block sharing outside the organization,
  quarantine.
- Enforcement in the service layer beside the link policy: public link
  creation and every visit, grants to external users. Fail closed when a
  file is unscanned or the scanner is down. Audit `dlp.denied` with reasons
  `matched_rule`, `not_scanned`, `scanner_unavailable`.
- A re-scan job when a policy is turned on or changed; label changes only
  by authorized users, audited.
- Evidence: allow, deny, relabel and retry across REST and DAV doors.

Decision (2026-12-22, recommended and taken while Coleman was away; he can
overrule it): once an organization has a policy on, files whose text
cannot be read (pictures without OCR, video, archives, encrypted files,
files over the extraction limit) **stay inside by default**, with an
organization switch (`unreadable: allow`) to let them out.

**Result (built 2026-12-22 on main 060a1e8, merged 2026-12-23 as PR 16).**
Design: `docs/architecture/data-loss-prevention.md`.

- "Outside" is a public-link visitor or an external user. WebDAV,
  CalDAV, CardDAV and the Nextcloud API admit internal users only, so the
  DAV doors cannot reach an outsider; nothing there needed a change.
- Policy `GET`/`PUT /api/admin/tenant/dlp` (whole policy per request,
  closed body; version bumped on every change), findings
  `GET /api/admin/tenant/dlp/findings`, labels
  `GET`/`PUT /api/files/{id}/label` (raise: edit rights; lower or remove:
  manage rights; review: administrators). Migration
  `20261222000000_dlp_rules_and_labels.sql`: `storage.tenant_dlp_policies`,
  `storage.dlp_content_verdicts`, `storage.file_labels` (copied with the
  file by `copy_file_satellites`).
- Detectors in-tree (`regex`, MIT/Apache, the only new crate): card
  numbers (Luhn + network prefixes), IBAN (country length + mod-97), US
  SSN (formatted, SSA exclusions), keywords, patterns (linear-time
  engine, compiled size capped).
- Verdicts come from the content-index worker, from the text it already
  extracts, per (tenant, content hash, policy version); a blob read
  failure records nothing and is retried; a policy change starts a
  re-check that walks contents by hash from a cursor. No verdict for the
  current version = stays inside.
- Enforcement in the authorization engine for every read of a file by an
  outsider (`check`, `check_files_read_batch`), so download, preview,
  thumbnails, metadata, WOPI, collaboration and search follow; listings
  hide what may not leave; links, grants to external users, a file
  link's landing, folder ZIPs and old versions check explicitly (folders
  by one streamed subtree walk). Refusal: `403 DataProtectionBlocked`,
  or the usual `404` on a read.
- Audit: `dlp.denied` with reasons `matched_rule`, `labelled`,
  `not_scanned`, `unreadable`, `partly_read`, `old_version`,
  `dlp_unavailable` (the plan's `scanner_unavailable`, renamed: it is the
  policy that is unavailable, not a scanner), `dlp.label_set`,
  `tenancy.dlp_policy_set`, `tenancy.dlp_policy_rejected`.
- Checks: `cargo fmt`, `clippy --all-features -D warnings` clean;
  frontend `npm run check` and Vitest 1,209; unit 1,882; integration
  2,054 (including a database test that a verdict never goes back to an
  older policy version); Hurl API 181 files / 4,746 requests, with
  `tests/api/dlp.hurl` (the policy endpoints, the re-check, verdicts for a
  card number, clean text and an unreadable file, links, grants, a file
  link's landing, a share visitor with no session on a folder link,
  labels, a review, the `unreadable` switch, off again); multi-tenant gate
  passes (24 files, 614 requests) with step 97: one organization's policy
  keeps its copy of some bytes in, the other's copy of the same bytes is
  untouched, verdict and policy rows in the first only.

Not built:

- The plan's **quarantine** action. A rule can label a file and keep it
  inside; it cannot take a file away from members. An open choice below.
- Known limits in the design doc: external mounts are outside DLP;
  "Shared with me" still lists names to an external user; drive
  membership is checked at read time only; a refused email grant may
  still have created the guest's account; SSNs only when formatted; only
  the first 1 MiB of text is checked.

### E — Network rules

- A trusted-proxy list decides which hop's address is the client's.
- Per-tenant CIDR allow rules for sign-in, API and sync.
- Evidence: allowed and blocked addresses on each door; a forged
  `X-Forwarded-For` from an untrusted hop is ignored.

Finding (2026-12-23, before any rule was written): the server took the
**leftmost** `X-Forwarded-For` entry from a trusted proxy. Behind a proxy
that appends (nginx's `$proxy_add_x_forwarded_for`, the setting in our own
deployment guide) that entry is the client's own text, so any client could
name its address: past the login lockout and the per-address rate limits,
into audit lines and session records, and past any allow list this phase
would add. The reading is now right to left, skipping trusted proxies;
it is part of this phase because the rules mean nothing without it.

Decisions (ours; OpenCloud has no address rules, so there is no default to
match):

- **Five doors**, each guarded or not: `sign_in`, `web`, `sync`, `admin`,
  `guests`. The plan's "API" is `web` (a member's REST calls), with
  `admin` on top for operations that need an administrator; `guests`
  covers public-link visitors and external users, so an organization can
  keep links working only from its own network.
- **Sign-in and sync are refused before any credential is read**, so a
  guarded sign-in from outside learns nothing about the account. Web,
  admin and guests are decided once the caller is known, because the
  same path is a member's call or a visitor's.
- **An administrator cannot lock themselves out**: a change that would
  refuse their own address on sign-in, web or admin is refused (409).
  The operator's way back in after an address change is
  `OXICLOUD_NETWORK_RULES_ENFORCE=false` (rules kept, nothing refused,
  logged loudly).
- **A server that trusts every proxy cannot have rules**: switching on is
  refused (409), and rules already on refuse every guarded request.
- Not gated: static files, WOPI's protocol door (its token comes from a
  gated call), session refresh, the OIDC back-channel logout, health and
  metrics.

**Result (built 2026-12-23 on main c09fcda; merged as PR 17, f843500).**
Design: `docs/architecture/network-rules.md`.

- `GET`/`PUT /api/admin/tenant/network` (whole document, closed body,
  version bumped on every change). Migration
  `20261223000000_tenant_network_rules.sql`: `auth.tenant_network_rules`
  under row-level security. No new crate.
- Client address: `trusted_proxy::client_addr`, used by the gates, the
  login lockout, rate limits, sessions and the request span. An entry
  that is not an address makes the address unreadable, which a guarded
  door refuses.
- Refusals: `403 NetworkNotAllowed` (plain text off `/api`); rules that
  cannot be read: `503 NetworkRulesUnavailable` with `Retry-After: 30`.
  Rules cached per organization for 15 s per process.
- Audit: `network.denied` (reasons `address_not_allowed`,
  `address_unknown`, `proxy_trusts_everyone`, `rules_unavailable`,
  `no_tenant_in_scope`), `tenancy.network_rules_set`,
  `tenancy.network_rules_rejected`, `config.proxy_trusts_everyone`,
  `config.network_rules_not_enforced`.
- Checks: `cargo fmt`, `clippy --all-features -D warnings` clean;
  frontend `npm run check` and Vitest 1,211; unit 1,913 (including the
  right-to-left reading and its regression pin); integration 2,087
  (including the rules store and its version); Hurl API 183 files / 4,817
  requests, with `tests/api/network_rules.hurl` (main pass, every address
  trusted: off by default, administrators only, switching on refused,
  validation) and `tests/api/network_rules_enforced.hurl` (its own pass,
  loopback trusted: lockout protection, each door refused outside and
  admitted inside, a client naming an office address in front of its own
  refused, admin-only rules, off again); multi-tenant gate passes (25
  files, 631 requests) with step 98: A guards its sync door, A's sync is
  refused outside its range and admitted inside, A's web app and all of
  B work from the same address.

Not built: country or device rules, time windows, rules per user or
group. Known limits are in the design doc.

### F — Protected viewing

- A "can view (secure)" role, off until an administrator enables it.
- Such a viewer never receives original bytes on any door: download,
  range, ZIP, WebDAV and Nextcloud, versions, thumbnails above preview size,
  public links, WOPI.
- Server-rendered previews with the viewer's name and time baked in; images
  and PDFs first, other formats refused until a renderer exists. The PDF
  page renderer runs as a separate process; its licence is checked first.
- Evidence: a secure viewer tries every door and gets no original bytes.

Decisions:

- **A permission below `Read`.** `View` (may know it exists, see names,
  see it drawn); the role `secure_viewer` holds only `View`. Every byte
  door already asked for `Read`, so the role is refused on all of them
  without touching any, and so is every door added later. The engine's
  "403 or 404" probe now asks for `View`, so a secure viewer is told
  "forbidden", not "not found", on a file they may view.
- **Grants checked in one place**, `PgAclEngine::set_role`: files and
  folders only (a drive grant would reach WebDAV and sync), people and
  groups only (a link visitor has no name to watermark), and only while
  the organization has it on.
- **Off stops drawing, keeps grants.** Turning the switch off stops new
  grants (409) and stops drawing (403) at once; grants are kept and work
  again when it is turned back on. OpenCloud: the role exists but is not
  in `GRAPH_AVAILABLE_ROLES` by default.
- **PDF renderer: hayro** (pure Rust, Apache-2.0 OR MIT), chosen on
  2026-12-23 so the work could go on, not yet confirmed by Coleman;
  Pdfium can still replace it. MuPDF, Poppler and Ghostscript are
  AGPL / GPL. The
  renderer runs in a copy of the server binary started with a hidden
  argument, with a cleared environment and limits on memory, CPU, files
  and open files; replacing it touches the helper only.
- **Pictures and PDFs first.** Office files answer `CannotPreview` until
  the server checks WOPI proof keys (without them a WOPI token in the
  viewer's browser could fetch the original).

**Result (built 2026-12-23 on main f843500, not yet merged).** Design:
`docs/architecture/secure-view.md`.

- API: `GET /api/secure-view/files/{id}`, `…/files/{id}/pages/{page}`
  (watermarked PNG, `private, no-store`), `…/folders/{id}`; switch at
  `GET`/`PUT /api/admin/tenant/secure-view`. New error `422
  CannotPreview`.
- Migrations `20261224000000_grant_role_secure_viewer.sql` (adds the enum
  value, alone in its file) and
  `20261224000001_tenant_secure_view_settings.sql` (the switch, under
  row-level security).
- New crates: `hayro` 0.10, `ab_glyph` 0.2 (watermark text), `rustix` 1
  (limits); DejaVu Sans Bold bundled with its licence. Five
  `OXICLOUD_SECURE_VIEW_*` settings (size, page side, timeout, memory,
  workers).
- Audit: `grant.rejected` (reasons `secure_view_resource_kind`,
  `secure_view_public_link`, `secure_view_off`,
  `secure_view_unavailable`), `secure_view.rejected` (`secure_view_off`),
  `secure_view.page_viewed`, `tenancy.secure_view_set`.
- Checks: `cargo fmt`, `clippy --all-features -D warnings` clean;
  frontend `npm run check` and Vitest 1,212; unit 1,934 (the role, the
  grant gate, the service, the helper's request line, drawing, and the
  "shared by me" label); integration 2,109 (including the switch store);
  Hurl API 184 files / 4,882 requests, with `tests/api/secure_view.hurl`
  (74 requests: off by default, administrators only, the role on a
  folder and on a file for an external guest, watermarked pages, every
  byte door refused with its exact status, the role refused on a shared
  drive by both grant doors, off again); multi-tenant gate passes (26
  files, 655 requests) with step 99: A's switch draws A's pages, B can
  neither grant the role nor have a page drawn, and finds nothing of A's.
- Found while testing: the "shared by me" listing labels grants from
  their permissions, and a secure viewer's came back as "viewer" (the
  role that downloads). Fixed, with a unit pin and an API pin.

Web screens (after the server side merged): "Secure view" in the share
dialog and the "Shared by me" menu while the switch is on; viewer pages
for a file and a folder; "Shared with me" marks view-only items, opens
them in the viewer and offers no download; the bell links there; the
switch card in Admin › Drive Policies. One server addition: `GET
/api/secure-view/status` for members, so the share dialog knows whether
to offer the role. Checks: frontend `npm run check`, Vitest 1,251;
`clippy --all-features -D warnings` clean; `secure_view.hurl` 77
requests; a browser walk-through as owner, recipient (desktop and phone)
and administrator.

Not built: office files through Collabora (needs WOPI proof keys);
drawing text files; translations of the new web strings. Known limits are
in the design doc.

## Open choices (asked when the phase starts)

- C (decided 2026-12-18): an infected upload is quarantined, not deleted.
- C (decided 2026-12-18): a file over the scan size limit is scanned in
  part (OpenCloud).
- D (decided 2026-12-22, see § D): files DLP cannot read stay inside by
  default once a policy is on; an organization switch lets them out.
- D (open): should a DLP rule be able to quarantine a file (take it away
  from members too), as the plan listed? Not built.
- E (taken 2026-12-23, see § E): five doors; sign-in and sync refused
  before credentials are read; no self-lockout; no rules on a server that
  trusts every proxy.
- F (taken 2026-12-23, see § F; not yet confirmed by Coleman): hayro, in
  its own process; Pdfium remains the alternative.

## Working rules

Each phase is built and tested in full before it is committed, and merged
as its own pull request, as in M2.
