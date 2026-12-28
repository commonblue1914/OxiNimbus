# Drive protection

**What this page covers:** the `protection` property of a drive and the
boundary it draws. It is the first step toward end-to-end encrypted drives
("vaults", [the plan](../plan/vault-e2ee.md)), and it encrypts nothing by
itself. It makes sure that when a drive's content is one day stored encrypted
by the client, no door built for plain content reads it, lists it or writes
plain bytes into it.

No request can create a protected drive yet. The value exists in the
database, is read everywhere, and is set only by test fixtures. **A stored
`client_encrypted` value must never be described as end-to-end encryption.**

## The property

`storage.drives.protection` is `plain` (every drive today) or
`client_encrypted`. In code: `DriveProtection` in
`src/domain/entities/drive.rs`.

- It is separate from `DriveKind`. A personal and a shared drive pass the
  same gate.
- It is not in the `policies` JSON. That bag keeps unknown keys and is
  edited by generic requests and inherited from organization defaults; a
  privacy boundary must not move as a side effect of either.
- It is fixed for the life of the drive. No create, policy or PATCH request
  carries it, and an extra `protection` field in one changes nothing
  (pinned in `tests/api/drive_protection_check.sh`).
- An unknown value is an error at every reader: a CHECK constraint in the
  database, `DriveRepositoryError::InvalidProtection` in the repository, an
  internal error in the authorization engine. Nothing defaults to `plain`,
  and a drive whose protection cannot be resolved is treated as protected.
- `GET /api/drives` reports it (`DriveDto.protection`, read-only), so a
  client can tell which drives it needs keys for.

## Where the gate is

**In the authorization engine**, before any grant is looked at:
`PgAclEngine::check_inner` asks `protection_refuses` for every `File` and
`Folder` resource and answers "not granted" for one in a protected drive.
Every door that asks the engine before touching a file or folder is closed
without knowing about protection, including a door added later. This is the
same place the read-only drive freeze and the data-protection egress check
already sit. `check_files_read_batch` applies the same rule to its
drive-member shortcut.

The drive record itself (`Resource::Drive`) is not gated: members, quota,
policies, rename and deletion keep working, and the drive appears in the
drive list.

The protection of a drive is cached in the engine for 30 seconds
(`drive_protection_cache`). That is safe only because the value never
changes after creation; a later change that lets it move must invalidate
that cache in the same transaction boundary as the write.

### What the caller is told

| Caller | Answer |
|---|---|
| Holds a grant that would otherwise allow the action | `409 Conflict`, `error_type: "ClientEncryptedUnsupported"` (`DomainError::client_encrypted_unsupported`) |
| Holds nothing | The same `404` as for any item they cannot see |
| WebDAV | `404`: a protected drive has no DAV address (`lookup_drive_selector`) |
| Nextcloud, drive picked in the user name | `401`: a drive that cannot be mounted fails the sign-in |
| Anonymous, on a public or upload-only link | `404`: the link does not exist (`share_not_in_protected_drive!`) |
| Doors that already answer `404` to every refusal (batch download, office editor URL) | `404` |

`AuthorizationEngine::require` produces the 409 through
`protection_refusal`, which runs only after `check` said no and returns the
typed error only when the grant check alone would have said yes. A stranger
therefore cannot use the 409 to learn that an id exists.

Audit: `event = "vault.operation_refused"`,
`reason = "client_encrypted_unsupported"`, with subject, permission and
resource ids. Never a file name.

## Lists that cross drives

A list that does not ask the engine per item needs the rule in its own
query. These carry it:

| List | Where |
|---|---|
| Name search, suggestions, top-level folders, subtree listings | `CALLER_CAN_READ_DRIVE` in `folder_db_repository.rs` and `file_blob_read_repository.rs` |
| Photos, map clusters, recent changes | `storage.caller_accessible_drives` (SQL function) |
| Playlists, AI connector answers | the engine, through `check_files_read_batch` |
| Content search, trash list, empty trash | `DriveRepository::content_scope_for` |
| Favourites, recent | predicate in `favorites_pg_repository.rs`, `recent_items_pg_repository.rs` |
| Shared with me, shared by me | `GRANT_NOT_IN_PROTECTED_DRIVE*` in `pg_acl_engine.rs` |
| My links, link lookup by token | `share_not_in_protected_drive!` in `share_pg_repository.rs` |

**Rule for new code:** to scope a cross-drive listing or sweep of files and
folders, use `content_scope_for` or one of the predicates above, never
`list_readable_by` alone. `list_readable_by` answers "which drives does this
person have", and a protected drive belongs in that answer.

The rule is one indexed lookup on `storage.drives` inside the existing
query, not a query per row.

## What this step does not do

- **Background work reads by content hash, not by file.** Text extraction,
  OCR, thumbnails, EXIF, faces, transcoding, virus and data-protection
  scans all key on the blob. Today nothing can put a blob into a protected
  drive, because every write door is refused, so there is nothing for them
  to read. Before a later step accepts encrypted content, blobs need their
  own marker and each worker must skip marked blobs at enqueue and again at
  execution. Deduplication across the boundary has the same dependency.
- Trash retention still removes expired trashed rows in a protected drive.
  It reads no content.
- Rows that existed before a drive became protected (possible only in a
  test) keep their derived data in the database. No door returns it.
- There is no way to create, unlock or use a protected drive. Those are the
  next phases of [the plan](../plan/vault-e2ee.md).

## Tests

- `tests/api/drive_protection_check.sh`: two shared drives filled the same
  way, one then marked protected. About 75 doors and lists, each refusal
  paired with the same request succeeding on the plain twin, for a member,
  a person with one grant, a stranger and an anonymous visitor; the same
  for a personal drive; and after the mark is lifted, the content is
  byte-identical and nothing was written.
- `protection_gate_it` in `pg_acl_engine.rs` (database tests): every
  permission is refused for a member, a stranger gets not-found, the drive
  record is not gated, the batched read check and the SQL function leave
  protected drives out, the database refuses an unknown value.
- `protection_tests` in `drive.rs`: names round-trip, unknown names do not
  parse.

## Rollout

The migration only adds a column with a default, so it is safe to apply
under a running older server. An older server binary does not know the
column and would serve a protected drive as plain: before any release lets
a protected drive exist, the upgrade notes must say that older binaries
cannot be run against the database again.
