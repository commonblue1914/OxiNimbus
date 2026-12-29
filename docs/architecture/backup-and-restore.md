# Backup and Restore

As built. The operator's view is in the
[guide](/guide/backup-and-restore); the earlier design discussion, with the
alternatives it weighed, is [`docs/plan/backup-and-restore.md`](../plan/backup-and-restore.md).
Code: `src/infrastructure/services/backup/` (the work) and
`src/cli/backup.rs` (the command line). Practice run:
`tests/backup/run.sh`.

## What it has to guarantee

The database and the blob store are one state held in two places. A backup
is only worth having if a restore yields a server where **every file row
has its bytes**, and it must say so loudly when it cannot.

1. A snapshot never names a blob it does not hold, unless the gap is
   written into the snapshot and the run exits non-zero.
2. A read failure is never taken as proof of absence. Only the backend's
   explicit "does not exist" makes a blob *missing*; any other error stops
   the run.
3. A restore checks the whole snapshot before writing anything, and checks
   every foreign key before it commits.
4. Recovering one organization changes no row and no blob of another.
5. No key is read, and nothing is decrypted, at any point.

## The repository

```
<repository>/
  FORMAT                      "oxinimbus-backup 1"
  LOCK                        held while a command writes
  snapshots/<UTC time>[-N]/
    db/<schema>.<table>.copy  one file per table, PostgreSQL COPY text
    blobs.jsonl               every blob the rows name: org, hash, size, BLAKE3
    manifest.json             written LAST; a snapshot without one is unfinished
  blobs/<organization>/<xx>/<hash>.blob
```

Blobs are content-addressed and shared by all snapshots, so each run copies
only what is new. Files are written to a temporary name, synced, renamed,
and never rewritten, which suits file-level tools (Restic, Borg, rsync).
`prune` builds the set of blobs still in use from the indexes of the
snapshots that stay; an index it cannot read stops it.

The manifest records the scope (server or one organization), the instant
the rows are as of, the applied migrations with their checksums, the table
list with row counts and SHA-256, sequence positions, the storage entry
that was active, and totals including `missing_blobs`.

## Taking a snapshot

**Rows first, then blobs.** All tables are exported inside one
`REPEATABLE READ READ ONLY` transaction, so the rows are consistent as of
one instant while the server keeps writing. The list of blobs to copy comes
from `storage.blobs` *in that same transaction*. Blobs are copied after it
ends. A blob the rows name cannot have been garbage-collected in between
without the row that names it having gone first, and that deletion is not
in our view; if it happens anyway the blob is reported missing rather than
skipped. The other order (blobs, then rows) could capture rows naming blobs
uploaded after the copy pass, which is guarantee 1 broken silently.

**No `pg_dump`.** Tables are discovered from the catalog and exported with
`COPY (SELECT … ORDER BY <primary key>) TO STDOUT`. The image needs no
PostgreSQL client tools of a matching major version, a table added by a
later migration is picked up with no list to maintain, and an organization
snapshot is the same code with a `WHERE tenant_id = …`. The cost is that the
schema is not in the dump; see restore.

**Blobs are copied as stored**, from the bare backend underneath any
encryption wrapper: with encryption at rest the repository holds the same
ciphertext as the storage, and vault blobs are client ciphertext either
way. Integrity is judged from what can be known without a key: a plaintext
blob must hash to its name; an encrypted one is vouched for by its recorded
BLAKE3 of the stored bytes. A source blob that fails its own check is
recorded as `damaged`, and never replaces a good copy already in the
repository.

Non-default organizations' blobs live under `<storage>/.tenants/<id>/`;
the default organization's on the configured backend
([multi-tenancy](/architecture/multi-tenancy)). `LiveStorage` hides that
difference from the rest of the code.

## Restoring a server

1. Verify tables and blob index against the manifest; verify blobs
   (`--quick`: presence and size only). Refuse recorded gaps unless
   `--accept-gaps`.
2. Require an empty database.
3. Write blobs. An existing blob of the same name and size is left alone.
4. Rebuild the schema by running **exactly the migrations the snapshot
   lists**, comparing checksums with the binary's. A snapshot naming a
   migration this binary does not have (it is newer) is refused.
5. Load each table with `COPY FROM STDIN` under
   `SET LOCAL session_replication_role = replica`: triggers and foreign
   keys are off, because tables load in name order and counting triggers
   must not count a second time.
6. In place of those checks, run an anti-join for **every** foreign key in
   the catalog. One orphan aborts the transaction.
7. Raise sequences to at least their recorded position (never lower).
8. Commit, then run the migrations the snapshot did not have.
9. End sessions: delete the session and sign-in-code tables and set
   `auth.users.sessions_valid_from`, because deleting rows does not revoke
   access tokens already issued.
10. Remove the search index's version marker if an index from before the
    restore is lying in the storage; the server rebuilds it at start.

## Recovering one organization

Loading one organization's rows straight into the live database would mean
trusting the snapshot before it has been checked. Instead:

1. The whole snapshot is restored into a scratch database
   (`oxinimbus_restore_<snapshot>_<pid>`) with steps 4–8 above, so it is
   verified and at the live schema version. The scratch database is dropped
   on every exit path.
2. The table lists of scratch and live must be equal.
3. The organization's blobs are written to its own namespace.
4. One transaction on the live database, under an advisory lock: delete the
   organization's rows from every tenant-scoped table, stream them in from
   scratch (`COPY … TO STDOUT` piped to `COPY … FROM STDIN`), raise
   sequences, queue search index work (removal for files that no longer
   exist, re-read for those that do, vault files left out), end that
   organization's sessions, check every foreign key for its rows, commit.
5. The organization is left `suspended` unless it was restored while
   active on request.

Server-wide tables (`auth.admin_settings`, `storage.drive_policy_defaults`)
are not touched; of `auth.tenants` only the organization's own row is.

The role needs `CREATEDB` and, since PostgreSQL 15,
`GRANT SET ON PARAMETER session_replication_role`. Both are checked before
anything is written.

## Vaults

A vault's keys exist on the server only as copies sealed to a passphrase,
a recovery phrase or a member's public key
([vault keys](/architecture/vault-keys), [vault sharing](/architecture/vault-sharing)).
Those rows and the ciphertext blobs are backed up like any other, byte for
byte. So a restored vault is exactly as usable as the original and exactly
as closed to the operator. Two consequences belong to the design, not to
bugs:

- restoring an older snapshot restores older membership and older key
  copies; a member removed since then has their copy back;
- losing a passphrase and the recovery phrase loses the vault, with or
  without a backup.

## Known limits

- Rows are exported in full each run; only blobs are incremental. Fine at
  the 10k-user target, not a design for much larger databases.
- Scheduling, off-site copies and encryption of the repository are left to
  the tools operators already run.
- Tried in containers (Podman as root, image built from this tree): backup,
  verify, list, and a restore into a new database and a new volume. Not
  tried: rootless Podman with SELinux enforcing, and Docker.
- The practice run uses local storage without encryption at rest. S3,
  Azure and the encrypted wrapper go through the same backend trait but
  have no end-to-end run yet.
- Not in a snapshot: configuration and keys, the search index, external
  mounts' contents, uploads in progress.
- After recovering one organization, blobs only its discarded rows named
  stay until the ordinary blob garbage collection removes them.
