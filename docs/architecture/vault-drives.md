# Vault Drives

A vault is a drive whose names and files are encrypted in the browser
before anything is sent. The server stores them, checks who may reach
them, counts their size, and cannot read them.

This page is the third step of [the plan](../plan/vault-e2ee.md). The
first is the boundary around such a drive
([Drive Protection](./drive-protection.md)); the second is the key set
each person holds ([Vault Keys](./vault-keys.md)). This step is a
**personal** vault: one person, their own files. Sharing a vault with
other people is the next step and is not built.

## The rule

> **The server is handed ciphertext and nothing that describes it.** A
> name, a type, a size in plain bytes, a date from the person's device
> and the file itself all leave the browser sealed. The server learns how
> many items a folder holds, how they nest, how large each file is and
> when each was written.

What follows from it, and is deliberate:

- **No trash.** Delete is for good. A trash the server runs would keep
  content the person asked to remove, with no way for the server to show
  what it is keeping.
- **No versions, no search, no previews, no thumbnails.** Each needs the
  server to read content.
- **No virus scan and no data-protection scan.** A scan reads bytes; over
  ciphertext it would report "clean" about content it never saw. This is
  the trade an administrator makes by turning vaults on, and the reason
  the switch is the operator's (`OXICLOUD_ENABLE_VAULTS`, off by default).
- **The web app is the only client.** WebDAV, the Nextcloud address, WOPI
  editors, public links, the AI connector and every ordinary REST route
  refuse a vault ([Drive Protection](./drive-protection.md)).

## What a vault is, in the database

A vault is a row of `storage.drives` with `kind = 'shared'` and
`protection = 'client_encrypted'`, an owner grant for the person who made
it, and the default shared-drive quota. Its folders and files are
ordinary rows of `storage.folders` and `storage.files`, so quota,
reference counting of content and the consistency jobs treat them as they
treat any file. What differs:

| Ordinary | In a vault |
|---|---|
| `name` is the name | `name` is the row's own id |
| `mime_type` describes the content | always `application/octet-stream` |
| `category_order` from the type | always 9999 |
| the folder of a drive is named after it | named by the drive's id |

The real details are in side tables (`migrations/20270103000000_vault_drives.sql`),
each row bytes the server cannot open:

| Table | Holds |
|---|---|
| `storage.vault_drives` | the vault's format, its current key version, its sealed name |
| `storage.vault_drive_key_wraps` | per person and key version: the vault key wrapped to that person, signed by whoever wrapped it |
| `storage.vault_folders`, `storage.vault_files` | per item: its sealed details and the key version they were sealed under |

**Ids are chosen by the browser** (random UUIDs) for the vault, every
folder and every file. Keys and names are bound to those ids, so they
must exist before the first request. An id that is taken is refused with
409 and nothing is overwritten.

## Format 1

All of it is in `frontend/src/lib/vault/vaultDriveCrypto.ts`. The byte
layouts of names and files are fixed by vectors from a second
implementation (`scripts/gen-vault-drive-vectors.py`, Python
`cryptography`), so a change that alters them fails
`vaultDriveCrypto.test.ts`. `CTX` below is the text `oxinimbus/vault/v1/`.
Ids are their 16 bytes; numbers are big endian.

### The vault key and its wrap

The vault key is 32 random bytes at key version 1. Two keys come from it
by HKDF-SHA-256 (salt 32 zero bytes, info `CTX` + label): `drive/meta`
for names and `drive/file-key-wrap` for file keys.

It is stored wrapped to a person's public key, the hybrid of their key
set:

```
wrap = format of the receiver's key set (1 byte)
    || ephemeral X25519 public key (32)
    || ML-KEM ciphertext (1568 for ML-KEM-1024, 1088 for ML-KEM-768)
    || nonce (12) || AES-256-GCM(vault key) || tag (16)
```

1661 bytes for a key set of format 2, 1181 for format 1. The key that
seals the box:

```
shared = SHA3-256( ML-KEM secret || X25519 secret || ephemeral public
                   || receiver's X25519 public || "\.//^\" )
kek    = HKDF-SHA-256(shared, salt 32 zero bytes, info CTX "drive-key-wrap")
```

The combiner is X-Wing's (draft-connolly-cfrg-xwing-kem), applied to
whichever ML-KEM size the receiver's key set has: both halves must be
broken to open the box. The additional data is
`CTX "drive-key|" vault id, key version (u32), receiver id, sender id`,
so a wrap moved to another vault, version or person does not open.

The sender signs it with Ed25519 over
`CTX "drive-key-wrap-sig" 0x00 vault id, key version, receiver id, sender id, SHA-256(wrap)`.
For a personal vault sender and receiver are the same person; the web app
refuses a wrap that names anybody else, since it has no way yet to check
another person's key.

### Names and details

```
enc_meta = 0x01 || nonce (12) || AES-256-GCM(meta key, padded JSON) || tag (16)
```

The JSON is `{"n": name, "t": type, "s": plain size, "m": modified}`
(`t`, `s`, `m` for files only), padded with spaces to a multiple of 64
bytes so the box says little about a name's length. 29 to 4096 bytes.
Additional data:
`CTX "meta|" vault id, item id, parent folder id, kind, key version (u32)`,
with kind 0 for the vault itself (parent all zero), 1 for a folder, 2 for
a file.

A name therefore opens only for that item, in that folder, of that vault.
The server cannot show one item under another's name or in another
folder: the web app would show it as unreadable. A move seals the details
again for the new folder, in the same request.

A name is 1 to 255 characters, with no `/`, `\` or control character, no
space at either end, and not `.` or `..`. It is checked before sealing
and again after opening.

### Files

```
header (112 bytes) =
     "OXNV" (4) || 0x01 || key version (u32) || vault id (16) || file id (16)
  || chunk size (u32) || nonce prefix (7)
  || nonce (12) || AES-256-GCM(file-key-wrap key, content key) || tag (16)
then one chunk after another:
     AES-256-GCM(content key, up to 1 MiB of the file) || tag (16)
```

Each file has its own random 32-byte content key, sealed in the header
with the header's first 52 bytes as additional data. Chunk `i` uses the
nonce `prefix (7) || i (u32) || last (1)`, where `last` is 1 for the
final chunk only, and SHA-256 of the whole header as additional data. An
empty file has one empty final chunk.

So chunks cannot be reordered, dropped, repeated or cut off at a chunk
boundary, and a chunk of one file does not open as part of another. On
download the web app hands back nothing until every chunk has opened.

## Doors

All under `/api/vault`, scope `security`, beside the key routes.

| Route | Does |
|---|---|
| `GET /drives` | the caller's vaults, each with the caller's wrapped key |
| `POST /drives` | make a vault |
| `GET /folders/{id}/children` | what is in a folder |
| `POST /folders` | make a folder |
| `POST /files?id&parent_id&key_version` | store one encrypted file, whole; details in the `X-OxiCloud-Vault-Meta` header |
| `GET /files/{id}/content` | the file as stored |
| `PATCH /items/{kind}/{id}` | new details, and optionally a new parent in the same vault |
| `DELETE /items/{kind}/{id}` | delete for good, a folder with everything in it |

Every one of them goes through `PgAclEngine::require_in_vault`, which is
the grant check ([Drive Protection](./drive-protection.md) keeps
`authz.require` refusing a vault for every ordinary caller) plus the
reverse of the boundary:

- no such item, or no grant on it: **404**, the same answer for both;
- the item is in an ordinary drive: **400**. A vault door never touches a
  plain file, so a plain file is never served as "encrypted" and never
  gets vault rows.

Making a vault is a top-level create with no parent to check a grant on.
Its gate is in the service: an active member of the organization (not a
guest) who has a vault key set. `POST /api/vault/drives` is its only door.

What the server checks on the way in, because nothing else can once the
bytes are stored:

- sizes of every sealed field, and that a key wrap is the size and format
  of the caller's own key set;
- the key version is the vault's current one;
- **a file's first 41 bytes** name this vault, this file id and this key
  version, in the vault layout. Plain bytes sent to the vault door by a
  broken or old client are refused instead of stored unencrypted in a
  place that promises encryption.

A file is at most the server's limit for one request
(`storage.direct_put_limit`, set with `OXICLOUD_DIRECT_PUT_MAX_BYTES`);
larger is 413. The default is no limit, so the quota and the browser's
memory bound a file: the web app seals a whole file in memory before it
sends it. An operator who set a limit to push large files onto a
resumable protocol has, for a vault, set a hard limit on file size.
Upload in pieces is a later step.

### Audit events

| Event | When |
|---|---|
| `vault.drive_created` | a vault was made |
| `vault.item_deleted` | an item was deleted for good, with the bytes freed |
| `vault.drive_rejected` | a request was refused; `reason` says which check |
| `vault.operation_refused` | no such item, no grant, or not a vault |

None of them carries a name: the server has none.

## Background work

Workers that interpret content find their work by type, and a vault file
is always `application/octet-stream`:

- the search index is fed by a trigger on `storage.files`; the migration
  makes it skip drives that are not plain;
- `content_rescan`, the one job that rewrites a file's type from its
  bytes, leaves client-encrypted drives out of its sweep, so the type
  cannot change under the other workers;
- the upload hooks for thumbnails, text extraction, media details and the
  two scans are not on the vault door.

Jobs that check structure do cover a vault, and should: reference counts,
missing content, hash verification, backend migration and rotation all
work on ciphertext exactly as on anything else. A vault's content is as
safe from loss as any other file's.

Content is still addressed by its hash. Two vault files never share
content in practice (each has its own random key), and a vault file never
shares content with a plain file unless somebody uploads the ciphertext
itself as a plain file.

## In the browser

- `lib/vault/vaultDriveCrypto.ts`: the format above.
- `lib/vault/vaultSession.ts` (the vault worker): holds opened vault keys
  next to the opened key set, and forgets both together on lock, idle
  lock, sign-out and a new unlock.
- `lib/vault/vaultFiles.ts`: each action as "worker seals, server stores"
  and "server returns, worker opens".
- `routes/vault/+page.svelte`: the screens. Names exist in the page only
  while the key set is open.

A file is encrypted and decrypted whole, in memory. That bounds the size
of a vault file by the browser's memory as well as by the server's
request limit.

## What this does not protect against

Everything in [Vault Keys](./vault-keys.md#what-this-does-not-protect-against)
applies: the web app is served by the server it does not trust, so a
server changed to send a different web app can take the passphrase. In
addition, a server that follows the routes but lies can:

- withhold an item, a folder or a whole vault, or serve an older copy of
  a file or a folder listing (there is no signed record of what a folder
  holds);
- put back an item that was deleted, where it was;
- learn sizes, counts, nesting and times, as the rule above says.

It cannot read a name or a file, make a file the web app accepts, move an
item to another place, or swap two items.

## Not built

- Sharing a vault, changing its key when a member leaves, and checking
  another person's key (the next step of the plan).
- Renaming a vault.
- Upload in pieces, and encrypting a file without holding it in memory.
- An organization recovery key (planned as optional and off by default).

## Tests

- `frontend/src/lib/vault/vaultDriveCrypto.test.ts`: vectors from the
  second implementation, tampering, crossed vaults, items, folders and
  people, key sets of both formats.
- `frontend/src/lib/vault/vaultFiles.test.ts`: every action against the
  real worker logic and a server that records all it is shown; no name,
  type or content reaches it.
- `frontend/src/routes/vault/page.test.ts`: the screens; nothing listed
  before unlock, nothing left on the page after lock.
- `tests/api/vault_drives_check.sh`: the doors against a real server and
  database, including both boundaries and what a delete leaves behind.
- `tests/api/external_users.hurl`: a guest cannot make a vault.
- Unit tests in `vault_drive_ports.rs`; the sweep gate in
  `content_rescan_service.rs`.
