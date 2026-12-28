# Vault Sharing

A vault can have more than one person in it. Each of them holds a copy of
the vault's key, wrapped to their own key set; the server still holds no
key and reads nothing.

This page is the fourth step of [the plan](../plan/vault-e2ee.md), on top
of [Vault Drives](./vault-drives.md) (the vault, its key, names and
files) and [Vault Keys](./vault-keys.md) (a person's key set).

## The rule

**A member is two things at once: a grant on the vault's drive, and a
copy of the vault's current key.** The grant decides what the server lets
them do. The copy decides what their browser can open. Neither is written
without the other:

- adding a person stores grant and copy in one transaction;
- taking a person out deletes their grant and **replaces the key** in one
  transaction, because they know the old one;
- the ordinary member doors of a drive (`/api/drives/{id}/members`, the
  grant doors, the admin doors) refuse a vault with 409
  `ClientEncryptedUnsupported`, since they can write only the grant half
  (`DriveManagementService::refuse_if_client_encrypted`).

Members are **people**: internal, active, with a key set. A key is
wrapped to one person's public key, so a group, a guest from outside and a
public link cannot be members. At most `MAX_VAULT_MEMBERS` (200) people.

Roles are the drive roles, three of them:

| role | may |
|---|---|
| `viewer` | list and read |
| `editor` | also add, rename and move |
| `owner` | also delete, and change who is in the vault |

Only an owner deletes: a vault has no trash, so a delete by mistake
cannot be taken back. Every member holds the same key, so a role is what
the **server** enforces; a viewer's browser could seal a new file and the
server refuses to store it.

Only an owner **who holds the current key** adds people, changes roles or
replaces the key (`require_key_holding_owner`). An owner without it could
hand out only a key of their own making, which would cut everybody off
from what is stored. An administrator is not an owner and cannot add
anybody, including themselves.

## Whose key is it

The server hands out each person's public keys
(`GET /api/vault/people/{id}/keys`). A server that wants into a vault
would hand out a key of its own. The browser therefore never wraps a
vault key to a public key, and never opens a copy signed by one, before
`checkPerson` (`frontend/src/lib/vault/vaultPeople.ts`) has accepted it:

1. **The key set holds together.** Its proof, made by its signing key,
   covers the person's id and both public halves
   ([Vault Keys](./vault-keys.md)). This stops the server pairing a real
   signing key with an encryption key it holds, and offering one
   person's key set as another's. It does not stop a whole key set the
   server made in that person's name.
2. **It is the key seen before** (trust on first use). The first time a
   key set meets a person, the browser records a hash of their public
   keys twice:
   - on the server, in `auth.vault_key_pins`, **signed by the recording
     person's own key**, so the server cannot write or alter one; a
     record whose signature does not verify counts as no record;
   - in this browser (`localStorage`, `oxi-vault-key-pins`, by own and
     other id), so a server that drops the signed record is still caught
     where the person was met before.

   A key that differs from either record is refused
   (`PersonKeyChangedError`): nothing is sent, and there is no "accept
   anyway". Key sets are not replaced today, so a changed key is a fault
   or an attack. When replacing a key set is built, it needs a way to
   re-meet.
3. **The security number** closes the first meeting, which the two
   checks above cannot. It is sixty digits derived from the hash. Each
   person sees their own number and the other's; read aloud on a call or
   face to face, equal digits mean the server gave out the real key.
   Comparing is offered, not forced.

What is left: a person who never compares numbers trusts the server on
the day of the first meeting, and only then.

### Layouts

`CONTEXT` is `oxinimbus/vault/v1/`. Ids are the 16 bytes of the UUID.

```
key hash        = SHA-256( CONTEXT "key-hash" 0x00 || user id || u16 format
                           || kem_public || sig_public )
security number = SHA-512( CONTEXT "security-number" 0x00 || key hash ),
                  twelve groups: each 5 bytes, big-endian, mod 100000,
                  five digits, joined by spaces
key record      = Ed25519 signature by the recorder over
                  CONTEXT "key-pin" 0x00 || recorder id || subject id || key hash
```

## A copy of one's own

A person who is added receives a copy that the owner wrapped and signed.
Opening it needs the owner's public key, and the owner's account may be
deleted later. So the first time a member's browser opens such a copy, it
wraps the key to itself, signs that, and stores it in place of the
received one (`PUT /api/vault/drives/{id}/own-key`, an UPDATE of the
caller's own row for the current key version, nothing else). From then on
the vault opens with nobody else's key.

Until that has happened, a member whose sharer's key set is gone sees
the vault listed as closed with the reason, and an owner can hand them
the key again.

## Replacing the key

`POST /api/vault/drives/{id}/key`, by an owner who holds the current key.
The browser makes key `n+1` and sends, in one request:

- the vault's name sealed under the new key;
- key `n` sealed under key `n+1` (below);
- a copy of key `n+1` for each person who stays and can receive it;
- optionally, the person to take out.

The server, in one transaction under the drive's owner lock: checks the
version is exactly `n+1`, that every copy is for a live member and fits
their key-set format, and that the caller is among them; deletes the
removed person's grant; deletes **all** copies of key `n`; stores the
rest; clears `rotation_due`. Afterwards every write names key `n+1`:
`require_key_version` refuses the old version, so nothing more is sealed
under a key the removed person knows.

A member with no copy in the request stays listed without a key
(`has_key: false`), sees no vault, and an owner hands them the key with
the add door. That is what happens to a member whose key set is gone
when the key is replaced.

### Earlier keys

Items keep the key version they were sealed under. So that a member with
only the newest key can open them, each replaced key is kept sealed under
its successor (`storage.vault_drive_key_history`):

```
history key = HKDF-SHA256( key n+1, salt = 32 zero bytes,
                           info = CONTEXT "drive/key-history" )
box (61 B)  = 0x01 || nonce (12) || AES-256-GCM( history key, nonce, key n,
              aad = CONTEXT "key-history|" || drive id || u32 n || u32 n+1 )
```

The browser walks the chain down from the newest key when it opens a
vault. A box that does not open ends the walk: older items show as
unreadable, newer ones open. A removed person holds no newer key and
walks nowhere.

### What replacing the key does not do

**Files and names stored before are not sealed again.** A removed person
who kept key `n` and later got hold of the stored bytes (a database or
storage leak, or a dishonest server) could open what was stored up to
their removal. They could read all of that while they were a member, so
this is what removal can honestly promise: nothing stored **afterwards**
opens for them. Re-sealing old content on removal is not built.

## Leaving, and accounts that end

A member can leave (`POST /api/vault/drives/{id}/leave`): their grant and
copies are deleted. They still know the key, and no owner's browser was
there to replace it. The server cannot make a key, so it marks the vault:

- a trigger on `storage.vault_drive_key_wraps` sets
  `vault_drives.rotation_due` when a copy is deleted (leaving, a deleted
  account); replacing the key clears it;
- the reported `rotation_due` is that mark **or** a copy of the current
  key held by somebody without a live grant or an active account (a
  deactivated account, an ended grant), computed when asked.

Owners see "needs a new key" on the vault and replace it with one click.
Until they do, new items are still sealed under the key the leaver knows.

The last active owner cannot leave or be demoted (`drive_owners`, the
same rule as any shared drive). Where that rule hands a departed owner's
drive to somebody else, that person becomes an owner **without the key**:
listed, and able to do nothing until an owner who holds the key hands it
over. If no owner holds the key any more (the only one lost passphrase
and recovery phrase, or their account is gone), the remaining members
keep reading and writing as their roles allow; nobody can add, remove or
delete. An organization recovery key would be the way out and is not
built.

## Doors

All under `/api/vault`, scope `security`, web session only, and 404 for
everything while `OXICLOUD_ENABLE_VAULTS` is off.

| door | who | what |
|---|---|---|
| `GET /people/{id}/keys` | internal people | another person's public keys |
| `GET /drives/{id}/members` | members | people, roles, `has_key`, `rotation_due` |
| `POST /drives/{id}/members` | owner with key | add a person, or hand the key to a listed one |
| `PATCH /drives/{id}/members/{user}` | owner with key | change a role |
| `POST /drives/{id}/key` | owner with key | replace the key, optionally take one person out |
| `POST /drives/{id}/leave` | members | leave |
| `PUT /drives/{id}/own-key` | members | replace the caller's own copy |
| `GET /pins`, `PUT /pins/{subject}` | the caller's own | key records |

Somebody who is not in the vault gets 404 at every one of them.

### Audit events

`vault.member_added`, `vault.member_role_changed`, `vault.member_removed`,
`vault.key_replaced`, `vault.member_left`; refusals are
`vault.drive_rejected` with the door and a `reason`
(`caller_has_no_key`, `role`, `self`, `no_key_set`,
`not_an_internal_user`, `key_version_mismatch`,
`wraps_do_not_match_members`, `wrap_not_for_key_set`, `last_owner`,
`not_a_member`, `too_many_members`, `previous_key`, `wraps`, `pin_size`,
`no_such_person`, `not_own_copy`, `no_copy_to_replace`). The ordinary
member doors log `drive_membership.rejected` with
`reason = "client_encrypted_drive"`.

## What this does not protect against

Everything in [Vault Drives](./vault-drives.md#what-this-does-not-protect-against)
and [Vault Keys](./vault-keys.md#what-this-does-not-protect-against)
applies. In addition:

- a member can copy what they can read; removal does not take that back;
- content stored before a removal stays under the old key (above);
- the first meeting with a person is trusted unless numbers are compared;
- the server knows who is in a vault, with which role, and when the key
  was replaced;
- the server can hide a member's copy (the vault then does not list for
  them) or keep a removed row; it cannot make a copy that opens.

## Not built

- Re-sealing stored content when somebody is taken out.
- Groups, guests and links as members.
- Replacing a person's key set, and re-meeting after it.
- A signed list of members, so that members could notice a person the
  server shows or hides.
- An organization recovery key.

## Tests

- `frontend/src/lib/vault/vaultSharingCrypto.test.ts`: hash, security
  number, key record and key history against vectors from a second
  implementation (`scripts/gen-vault-sharing-vectors.py`), and each
  refusal.
- `frontend/src/lib/vault/vaultPeople.test.ts`: three people with real
  key sets against a server that records what it is shown: reading,
  own copies, a key set forged in somebody's name, records the server
  dropped or made up, removal, two key changes, leaving.
- `frontend/src/routes/vault/page.test.ts`: the people dialog, and what
  each role is offered.
- `tests/api/vault_sharing_check.sh`: every door against a real server
  and database, the roles, the single-step removal, the ordinary member
  doors.
- `tests/api/vault_keys_off.hurl`: the doors answer 404 when vaults are
  off.
