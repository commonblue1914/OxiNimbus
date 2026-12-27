# Virus Scanning of Uploads

New file content can be checked by a virus scanner while it is uploaded,
before any file points at it. An infected upload is refused and kept in a
quarantine for the organization's administrators; when the scanner cannot
give a verdict the upload is refused and nothing is stored. Unscanned
bytes never become a file's content.

The gate is `UploadScanService` (`src/application/services/upload_scan_service.rs`,
module doc). The plan and its decisions are in
`docs/plan/m3-content-protection.md` § C.

## Two keys

Scanning needs two yeses, like OCR ([Content Extraction and OCR](/architecture/content-extraction)).

1. **The operator** picks a scanner with `OXICLOUD_ANTIVIRUS_SCANNER`:
   `none` (the default), `clamav` (a clamd daemon) or `icap` (any ICAP
   server, for example c-icap with ClamAV, or a commercial gateway).
2. **The organization's administrators** turn their switch on with
   `PUT /api/admin/tenant/antivirus {"enabled": true}`. In multi-tenant
   mode it is off until they do. On a single-tenant install it is on by
   default, because there the operator is the organization.

`GET /api/admin/tenant/antivirus` answers `{"enabled": …, "available": …}`;
`available` says whether the server has a scanner. A change is logged as
`tenancy.antivirus_setting_set`. The switch lives in
`storage.tenant_antivirus_settings` (row-level security; no row means the
mode's default) and is read through `TenantSwitchService`, the same
service as the OCR switch. A failure to read it counts as "on": the
upload is then refused rather than stored unscanned.

| Setting | Default | OpenCloud v9.1.1 |
|---|---|---|
| `OXICLOUD_ANTIVIRUS_SCANNER` | `none` | antivirus service not started |
| `OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET` | `/run/clamav/clamd.ctl` (also `unix:///…`, `tcp://host:port`) | `ANTIVIRUS_CLAMAV_SOCKET`, same |
| `OXICLOUD_ANTIVIRUS_ICAP_URL` | `icap://127.0.0.1:1344` | `ANTIVIRUS_ICAP_URL`, same |
| `OXICLOUD_ANTIVIRUS_ICAP_SERVICE` | `avscan` | `ANTIVIRUS_ICAP_SERVICE`, same |
| `OXICLOUD_ANTIVIRUS_SCAN_TIMEOUT_SECS` | 300 | 5 min |
| `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE` | `100MB` (100,000,000 bytes; `0` = whole files) | 100 MB, mode `partial` |
| `OXICLOUD_ANTIVIRUS_WORKERS` | 10 | 10 |

The scanner runs as its own service (ClamAV is GPL-2.0; nothing of it is
linked into OxiNimbus). Both clients are small and in-tree
(`src/infrastructure/services/antivirus/`): clamd's `INSTREAM` command
and ICAP `RESPMOD` (RFC 3507). The Compose `antivirus` profile starts
`clamav/clamav:1.5` with `StreamMaxLength 100M`, so the default scan size
fits; a stock `clamd.conf` has 25M, and every upload whose scanned part
is larger is then refused (`scanner_stream_limit`, logged with the fix).

## Where it scans

Every door that brings new bytes stores them in the chunk store, holding
one uncommitted reference, and calls `UploadScanService::admit` before
the bytes become a file's content (`upload_ingest::admit` for the doors
that share the ingest helper):

| Door (`door` in the quarantine and the audit log) | Endpoint |
|---|---|
| `rest_upload` | `POST /api/files/upload` |
| `rest_replace` | `PUT /api/files/{id}/content` |
| `rest_chunked` | `POST /api/uploads/{upload_id}/complete` |
| `tus` | `PATCH /api/uploads/tus/{id}` (the request that completes the upload) |
| `webdav` | `PUT` and `PATCH` on `/webdav/…` |
| `nextcloud` | `PUT` and `PATCH` on `/remote.php/dav/files/…` |
| `nextcloud_chunked` | the chunked-upload `MOVE` on `/remote.php/dav/uploads/…` |
| `drop` | `POST /api/s/{token}/upload` (upload-only links) |
| `wopi` | `POST /wopi/files/{id}/contents` (PutFile), `POST /wopi/files/{id}` with `PUT_RELATIVE` ("Save as") |
| `delta` | `POST /api/files/delta/commit` |
| `collab` | the collaborative editor's save of a Markdown file |
| `external_mount` | uploads into an external storage mount |
| `suggestion` | `POST /api/files/{id}/suggestions/{suggestion_id}/accept` (a reviewer applying a suggested edit) |

An external mount keeps its files outside the chunk store, so for an
organization that scans, the upload is first stored in the chunk store,
scanned, and only clean bytes are copied to the mount; the chunk store's
copy is then given back. A refusal writes nothing to the mount.

**Not scanned, on purpose.** Empty content. Content that adds no new
bytes: a copy, a version restore, an instant upload or a delta commit of
content the caller already owns. Content an administrator released
before in the same organization (the release is an allow decision for
those exact bytes, matched by BLAKE3 hash). Content stored while the
organization had scanning off is not scanned later.

## What each verdict does

| Verdict | Answer | What is kept |
|---|---|---|
| Clean | as without scanning | the file, as usual |
| Clean, but larger than the scan size | as without scanning | the file, plus a row in `storage.partly_scanned_content`; `GET /api/admin/tenant/antivirus/partly-scanned` lists the live files with such content |
| Infected | **403** `ContentQuarantined`, naming the threat | a held item in `storage.quarantined_uploads`; no file |
| No verdict (scanner unreachable, timeout, an answer that is not a verdict, the stream limit, the content unreadable) | **503** `ScannerUnavailable` with `Retry-After: 30` | nothing; the client still has its file |

A replaced file keeps serving its previous content: the new content was
never committed. Waiting for a free worker counts against the scan
timeout, so a backlog refuses uploads (503) instead of holding them open.

The same infected upload repeated (same bytes, uploader, target and
name) does not add items: the held item's `attempts` counts up.

A tus upload refused with 503 is kept (it is not lost with the outage):
its `HEAD` answers 503 while the scanner is down, and the first `HEAD`
after it is back completes it. A tus upload refused as infected
is ended: `HEAD` answers 404, so a client never mistakes it for done.

The collaborative editor keeps text whose save was refused in the live
document and tries again on its next save, so an infected or unscannable
Markdown save is never lost, but each different refused content adds its
own held item.

## The quarantine

Administrators of the organization (the `/api/admin` nest's role and
scope) see only their own organization's items:

| Call | What it does |
|---|---|
| `GET /api/admin/tenant/quarantine?state=held\|releasing\|released\|deleted&limit&offset` | newest first; at most 200 per page |
| `POST /api/admin/tenant/quarantine/{id}/release` | delivers the content where it was going, as the user it was going as: a new file in the folder (renamed on a name clash, never replacing anything), or a new version of the file it was replacing; and allows these bytes in the organization from now on |
| `DELETE /api/admin/tenant/quarantine/{id}` | gives the content back to the store; the garbage collector removes it unless something else holds it |

A held item holds one reference to its content
(`QuarantineReferenceSource` in `blob_reference_sources.rs`), so the
garbage collector keeps it while it waits. The item records the threat,
scanner, door, uploader, target, size, type and whether only part of the
file was scanned. It is never served by any read door.

A release checks what the upload itself would have checked: the user's
permission on the folder or file, the storage and drive quotas. If the
delivery fails (`target_gone`, `no_permission`, `no_room`, `bad_name`,
`delivery_failed`), the answer is 409 with the reason, the item stays
held and `antivirus.quarantine_release_failed` is logged. A release of an
external-mount upload delivers nothing (`released_file_id` is null): it
allows the bytes, and the user uploads again. A release cut off by a
crash stays `releasing` and may be released again after 10 minutes.

Released and deleted items stay as the record of the decision
(`decided_by`, `decided_at`). Held items do not expire.

A release into a folder that has since gone to the trash lands in that
folder (the delivery uses the same insert as a normal upload, which does
not look at the trash flag).

## Audit

| `event` | `reason` | When |
|---|---|---|
| `antivirus.upload_quarantined` | `infected` | an upload was refused as infected and held |
| `antivirus.upload_refused` | `scanner_unreachable`, `scan_timeout`, `scanner_error`, `scanner_stream_limit`, `content_unreadable` | an upload was refused for want of a verdict |
| `antivirus.quarantine_released` | | an administrator released an item |
| `antivirus.quarantine_release_failed` | the delivery reasons above | a release could not deliver |
| `antivirus.quarantine_deleted` | | an administrator deleted an item |
| `tenancy.antivirus_setting_set` | | an organization's switch changed |

## Multiple organizations

The switch, the quarantine, the allow decisions and the partly-scanned
records are rows of the organization, under row-level security; a held
item's content stays in that organization's blob namespace. One
organization releasing content allows it only there. The scan workers
are shared by the whole server. Details: [Multi-Tenancy](/architecture/multi-tenancy) § Virus scanning.

## Tests

- `tests/api/antivirus_*.hurl` (API suite, section 9) against `fake-clamd`
  (`src/bin/fake-clamd.rs`, which flags the marker `OXI-AV-TEST-INFECTED`):
  every door, the quarantine, release and delete, the partial scan, the
  switch, and the outage on REST, WebDAV and tus.
- `tests/multitenant/95_antivirus.hurl`, `96_antivirus_outage.hurl`:
  per-organization switch, quarantine and references, outage in one
  organization only.
- `tests/antivirus/real-clamav.sh` (opt-in, Docker): the real ClamAV
  image as the Compose profile sets it up; EICAR refused on REST and
  WebDAV, a 120 MB file partly scanned, whole-file scanning past
  `StreamMaxLength` refused.
- The ICAP client is covered by unit tests against an in-process server
  only.
