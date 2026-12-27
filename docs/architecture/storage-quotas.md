# Storage Quotas

OxiCloud supports per-user storage quotas to limit disk usage.

## Enabling Quotas

```bash
OXICLOUD_ENABLE_USER_STORAGE_QUOTAS=true
```

## How It Works

1. Each user has a `storage_quota` field (in bytes, `0` = unlimited)
2. On every file upload, the current usage is checked against the quota
3. If the upload would exceed the quota, it's rejected with `507 Insufficient Storage` (`QuotaExceeded`)
4. Admins can view and set quotas via the admin panel or API

## Usage Calculation

The storage usage service recalculates logical usage from the user's home folder tree and sums file sizes recursively. Directory entries are skipped and the final value is written back to `auth.users.storage_used`.

Between two recalculations (the `usage_reconcile` job) an upload
adds its size right away, to the drive and to **the user who owns the
personal drive it lands in, whoever made the upload**: a colleague or an
external editor writing into somebody else's folder, or a person at a
partner organization writing through a share. A shared drive counts
towards no user.

## Whose limit an upload must fit

Every upload, by whichever protocol, asks one gate
(`StorageUsageService::check_upload_quotas` by drive,
`check_upload_quotas_by_folder` by folder; one query). In this order:

1. the limit of **whoever uploads**;
2. the limit of **the drive's owner**, when the drive is somebody else's
   personal one: that is who the bytes are charged to;
3. the **drive's** own cap;
4. the [organization's quota](#tenant-quota).

The owner's limit was not asked for at first. A colleague with room to
spare, or an account without a limit of its own (every external person,
a partner's included), could take the owner past theirs by any amount,
and the pruning that follows deleted every old version the owner had
without making the file fit. The refusal names no figures ("The owner of
this folder does not have enough storage space left for this file"):
they are not the uploader's to read. As with the other limits, only
current files count, so a write that fits beside them is taken and the
owner's **oldest versions give way** to it, whoever wrote.

Copies, moves and restores from the trash ask as before: copies and
moves the drive's cap and the organization's quota, a restore the limit
of whoever restores as well.

## API

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/admin/users/{id}/quota` | Get user's quota and current usage |
| PUT | `/api/admin/users/{id}/quota` | Set user's quota |

## Admin Panel

The admin panel (`/admin.html`) shows each user's current usage vs. quota with a visual progress bar.

The dashboard also exposes aggregate quota stats such as:

- total quota bytes
- total used bytes
- overall storage usage percent
- users above 80% usage
- users over quota

## File Versions

Old versions of a file count against the same quota as the file: a
drive's usage is its files **plus their versions**
(`storage.drive_stored_bytes`). The drive and user gates count current
content: a write is refused only if it would not fit beside the
current content, and once it lands over the limit the oldest versions
are pruned. So a write is never refused because of history alone, at
any of the three levels (drive, user, tenant). See
[File Versions](file-versions.md#quota).

## Tenant Quota

A tenant (an organisation in [multi-tenant mode](multi-tenancy.md); a
single-tenant install is the default tenant) may have a storage quota
on top of the drive and user quotas. M2 phase B of the multi-tenant fork;
migration `20261208000000_tenant_quotas.sql`.

- **What it counts:** everything the tenant stores — current file
  content (trashed included, as the other quotas count it) plus file
  versions. `auth.tenants.storage_quota_bytes`, NULL = unlimited.
- **Who sets it:** the platform operator,
  `PUT /api/platform/tenants/{id}/quota` (`{"quota_bytes": n}`; `0` or
  `null` lifts it, negative is 400, unknown fields 422, unknown tenant
  404). Read with `GET /api/platform/tenants/{id}/storage`. Both are the
  platform's: Owner role, default tenant's hostnames only.
- **Who sees it:** the tenant's own administrators,
  `GET /api/admin/tenant/storage` — quota, used, version and current
  bytes, and what is still available. Plain users get 403.
- **Clients see it too:** `quota-available-bytes` over WebDAV and `free`
  in the Nextcloud user's `quota` are the smallest of the drive's, the
  user's and the tenant's room.
- **The gate counts current content only** (`used - version bytes`), on
  every door the user and drive gates already guard (upload, chunked,
  delta and by-hash uploads, growth on save, copy, trash restore): the
  tenant columns ride on the same single query, so no extra round trip.
  Checked last, so a refusal names the narrowest limit. Refused writes
  get 507 `QuotaExceeded` ("Your organization's storage quota is full" —
  no figures, the totals are the organisation's) and audit
  `tenancy.quota_exceeded`, reason `tenant_quota`. A refusal by the
  narrower limits is audited as `storage.quota_exceeded`, reasons
  `user_quota`, `owner_quota` (with `owner_id`) and `drive_quota`.
- **History gives way, as for the other quotas:** once a write lands and
  the tenant stores more than its quota, `storage.tenant_quota_prune`
  deletes the tenant's **oldest versions across all its drives** until it
  fits (audit `tenancy.versions_pruned_for_quota`). It runs after an
  upload's usage delta, after a kept version settles, in the hourly
  `file_versions_retention` job and when the quota is set. It never
  deletes a file or current content, so a save is never refused because
  of history alone.
- **Cost when unused: nothing.** The counters live in
  `storage.tenant_usage` (tenant-scoped, RLS), which has a row **only
  while the tenant has a quota**. Statement triggers on `storage.drives`
  and `storage.file_versions` adjust it once per statement; for a tenant
  without a row they match nothing. The counters are a cache:
  `usage_reconcile` recomputes them (`storage.tenant_usage_recompute`).
- **Lock order:** drive rows, then the tenant row, then user rows — the
  order every usage write takes. Two prunes of one tenant are serialised
  by an advisory lock.

Moving a user's drives to a successor when the user leaves
([Owner Departure](owner-departure.md)) moves bytes between two users'
envelopes inside the tenant, so the tenant total does not change.

The drive and user gates follow the same rule: they count current
content too, and history gives way after the write
([File Versions](file-versions.md#quota)).

## Deduplication Interaction

Storage usage is calculated based on **logical file size** (what the user uploaded), not physical blob size. This means:

- If two users upload the same 100 MB file, each user's quota is charged 100 MB
- But on disk, only one 100 MB blob exists

This ensures fair quota accounting while maintaining dedup benefits.
