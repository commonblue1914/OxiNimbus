# Backup and Restore

OxiNimbus keeps your data in two places that only make sense together: the
PostgreSQL database (who owns what, names, shares, keys) and the storage
(the bytes of every file). `oxicloud backup` writes both into one directory,
checks what it wrote, and puts it back: the whole server, or one
organization on a server that hosts several.

A backup you have never restored is a hope, not a backup. The last section
is a drill; run it once before you rely on any of this.

## What is in a backup, and what is not

In:

- every row of every table, as of one instant;
- every stored file the database names, exactly as the storage holds it.
  Files in an encrypted vault are copied as the ciphertext they already are.
  The backup never reads a key and never decrypts anything.

Not in, on purpose:

- **your configuration and keys**: the environment file, the database
  password, the storage encryption key if you turned encryption at rest on,
  the OPAQUE server setup, OIDC client secrets. Keep them somewhere else,
  as carefully as the backup itself. A restored server needs the *same*
  values: with another storage key the files are unreadable, and with
  another OPAQUE setup nobody's password works;
- people's vault passphrases and recovery phrases. The server never had
  them. A restored vault opens with the same passphrase as before, and
  with nothing else;
- things the server rebuilds: the search index, uploads that were in
  progress.

The backup directory is as sensitive as the storage. Unless encryption at
rest is on, ordinary files sit in it readable. Encrypt the place you send it
to (Restic and Borg do this for you).

## Take a backup

The server can keep running.

```bash
oxicloud backup create --to /backup/oxinimbus
oxicloud backup verify --from /backup/oxinimbus
oxicloud backup list   --from /backup/oxinimbus
```

`create` reads the same settings as the server (`OXICLOUD_DB_*`,
`OXICLOUD_STORAGE_PATH`, the storage backend), so run it where the server
runs, with the server's environment. With Podman, a one-off container from
the same image does that:

```bash
podman run --rm --user 1001:1001 \
  --network oxinimbus \
  --env-file ~/.config/oxinimbus/oxinimbus.env \
  -v oxinimbus-storage:/app/storage \
  -v /srv/backup/oxinimbus:/backup:Z,U \
  localhost/oxinimbus:local oxicloud backup create --to /backup
```

`--user 1001:1001` is the user the server runs as inside the image, and
`U` hands the backup directory to it; without both, the command stops with
"Permission denied" before writing anything. The files then belong to that
user: read them as yourself (Restic only needs to read), and change them
only through `oxicloud backup`.

(Docker: the same with `docker run` and your Compose network and volume
names; drop `:Z,U` and make the directory writable for user 1001.)

A restore is the same one-off container with `backup restore --from
/backup`, pointed at the empty database, while the server container is
stopped. A storage volume that has never been used is owned by root, so
mount it with `:U` for that one run.

Each run adds a snapshot under `snapshots/`. Stored files are copied once
and shared by all snapshots, so a nightly backup of a quiet server is
small. `prune --keep 14` removes older snapshots and the files only they
used.

The directory is plain files that never change once written, which is what
Restic, Borg and rsync handle best:

```bash
oxicloud backup create --to /backup/oxinimbus \
  && oxicloud backup verify --from /backup/oxinimbus --quick \
  && restic backup /backup/oxinimbus
```

### When a backup says no

| Exit | Meaning |
|---|---|
| 0 | done, nothing to report |
| 1 | failed; no snapshot was written, or nothing was restored |
| 2 | the command line was wrong |
| 3 | finished, but something is missing or damaged; read the output |

If the database names a file the storage cannot produce, `create` stops and
writes nothing: a backup that quietly lacks a file is worse than none.
`--allow-missing` writes the snapshot anyway, records the gap in it, marks
it `INCOMPLETE` in `list`, and exits 3.

## Restore the whole server

Into an **empty** database and, normally, an empty storage. A database that
already has tables is refused.

1. Put the configuration and keys back (see above).
2. Create an empty database and point the settings at it.
3. With the server stopped:

   ```bash
   oxicloud backup restore --from /backup/oxinimbus            # newest snapshot
   oxicloud backup restore --from /backup/oxinimbus --snapshot 20270105T020000Z
   ```

4. Start the server. Run the admin jobs `blobs_consistency` and
   `backend_consistency` once.

The snapshot is checked in full before the first byte is written; a damaged
one restores nothing. A snapshot taken by an older OxiNimbus is brought up
to date after loading. One taken by a *newer* OxiNimbus is refused: restore
with the version that took it, or newer.

Everybody is signed out by a restore (`--keep-sessions` to skip that). Sync
clients that had changes from after the snapshot will see the server go
back in time and may ask what to do with their newer copies.

## Recover one organization

On a server with several organizations, this puts one of them back as it
was in a snapshot and leaves every other organization's rows and files
untouched. The server keeps running.

```bash
# 1. stop people working in it
curl -X POST https://platform.example/api/platform/tenants/<id>/suspend ...
# 2. rehearse: loads and checks the snapshot, changes nothing
oxicloud backup restore-organization --from /backup/oxinimbus --organization acme --dry-run
# 3. do it
oxicloud backup restore-organization --from /backup/oxinimbus --organization acme
# 4. look at the result, then let people back in
curl -X POST https://platform.example/api/platform/tenants/<id>/activate ...
```

The organization is left suspended so that an administrator looks before
anyone signs in. An organization that is still active is refused unless you
pass `--while-active`.

The command loads the snapshot into a scratch database first, so the role
it connects as (the migration role) needs two things it does not need for
ordinary running:

```sql
ALTER ROLE <role> CREATEDB;
GRANT SET ON PARAMETER session_replication_role TO <role>;   -- PostgreSQL 15+
```

It tells you which one is missing, and changes nothing until both are
there. `backup create --organization acme` takes a snapshot of one
organization only, for example before a risky import.

## What a restore cannot undo

- **Vault membership goes back too.** If somebody was taken out of a shared
  vault after the snapshot, restoring that snapshot gives them back the key
  copy they had. Take them out again after the restore.
- Anything uploaded after the snapshot is gone from the server. For a
  single organization, files that only existed after the snapshot stay in
  the storage until the usual cleanup removes them.

## The drill

`tests/backup/run.sh` does all of the above against throwaway databases
with made-up files, including a vault, a damaged backup, a lost file and
two organizations. Read it for the exact sequence, then do your own on a
spare machine: restore last night's backup, sign in, open a large file,
open a vault with its passphrase. Note how long it took. Repeat after every
upgrade.
