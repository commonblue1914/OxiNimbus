# Vault keys

Each person who uses vaults has one **vault key set**: the keys their
browser needs to open the vaults they are a member of. This page describes
how a key set is made, where its parts live, what the server enforces, and
what the design does not protect against.

A vault is a drive whose `protection` is `client_encrypted`
([Drive Protection](/architecture/drive-protection)). This step stores and
opens key sets only. Nothing is encrypted with them yet; personal and
shared vaults follow (`docs/plan/vault-e2ee.md`).

## The rule

**The server stores bytes it cannot open.** The passphrase and the recovery
phrase never leave the browser. The server holds the public keys, the
private keys wrapped by a master key, and that master key wrapped twice:
once by a key stretched from the passphrase, once by a key derived from
the recovery phrase.

Two consequences, both deliberate:

- An administrator can reset the password a person signs in with. That
  does not open, change or remove the vault key set
  (`tests/api/vault_keys.hurl`).
- Nobody can reset a vault passphrase. A person who loses the passphrase
  **and** the recovery phrase has lost their vaults. The web app says so
  before a key set is made, and does not store one until the person has
  typed back three words of the phrase.

## Switch

`OXICLOUD_ENABLE_VAULTS`, off by default. While it is off, `GET
/api/vault/status` answers `enabled: false`, every other `/api/vault` route
answers 404, and the web app hides the page. `/api/config` publishes it as
`features.vaults`.

## Format 2

All of this is in `frontend/src/lib/vault/vaultCrypto.ts`. The byte layouts
are fixed by test vectors made by a second implementation
(`scripts/gen-vault-vectors.py`, Python `cryptography`), so a change that
alters them fails `vaultCrypto.test.ts`.

| Part | What it is |
|---|---|
| Master key | 32 random bytes. Never stored or sent unwrapped. |
| Subkeys | HKDF-SHA-256(master, salt = 32 zero bytes, info = `oxinimbus/vault/v1/` + label), labels `private-wrap` and `verifier`. |
| Encryption key pair | X25519 together with ML-KEM-1024 (FIPS 203). Public half: 32 + 1568 bytes. |
| Signing key pair | Ed25519. |
| Private bundle | `0x01`, X25519 private key (32), ML-KEM seed (64), Ed25519 seed (32), sealed with the `private-wrap` subkey. |
| Key proof | Ed25519 signature over `oxinimbus/vault/v1/key-proof`, `0x00`, the owner's id (16 bytes), the format (u16, big endian) and both public halves. |
| Passphrase wrap | Argon2id (64 MiB, 3 passes, 4 lanes, 16-byte salt) over the NFKC-normalized passphrase, then AES-256-GCM of the master key. |
| Recovery wrap | 32 random bytes shown as 24 BIP-39 English words; HKDF-SHA-256 with a 32-byte salt and label `recovery-kek`, then AES-256-GCM of the master key. |

Every sealed box is `nonce (12) || ciphertext || tag (16)`, AES-256-GCM.
The additional data binds each box to its owner and its purpose, so a box
copied to another account or another slot does not open:

- a wrap: `oxinimbus/vault/v1/wrap|<method>|` + the owner's id;
- the private bundle: `oxinimbus/vault/v1/private|` + the owner's id +
  SHA-256 of both public halves.

On opening, the browser checks all of it before trusting any of it: the
wrap opens, the private bundle opens, the private keys produce the stored
public keys, and the key proof verifies. Anything else is `tampered` and
nothing is opened.

**Format 1** is the same layout with ML-KEM-768 (public half 32 + 1184
bytes). It was what the first key sets were made with, for a few hours
before ML-KEM-1024 (the CNSA 2.0 level) replaced it. Such a key set still
opens and still works, and is told apart by its `format`; the format is
inside the signed key proof, so one cannot be passed off as the other.
New key sets are always format 2. The server accepts both and checks the
public key's size against the format it claims.

The post-quantum half is there from the first key set because key sets
live for years and what is encrypted to them can be kept by whoever
copies the server's disk. Both halves must be broken to read it.

### Libraries

X25519, Ed25519, AES-GCM, HKDF and SHA-256 come from the browser
(WebCrypto). Three small MIT libraries cover the rest, in pure JavaScript
because the default Content-Security-Policy does not allow WebAssembly:
`@noble/hashes` (Argon2id), `@noble/post-quantum` (ML-KEM) and
`@scure/bip39` (the word list). They are bundled into the vault worker
only and credited in `frontend/src/lib/credits.ts`.

Where the runtime has its own ML-KEM, a test expands the same seed with
both and compares the public keys.

## In the browser

The opened key set exists in one place: a dedicated worker
(`vaultWorker.ts`, logic in `vaultSession.ts`). The page sends a secret in
and gets back only what may be shown (the recovery phrase, once) or sent
to the server (wrapped copies and the verifier). `stores/vault.svelte.ts`
runs the steps that involve both the worker and the server.

- One worker per tab. A reload or a closed tab is a locked key.
- It locks after 15 minutes without a key press or a pointer, and on
  sign-out.
- Changing the passphrase or the recovery phrase asks for the current
  passphrase even while the key is open, so an unattended open tab is not
  enough to take a vault over.
- A new recovery phrase replaces the old one only after three of its
  words were typed back.

## On the server

Tables `auth.vault_keys` (one row per person) and `auth.vault_key_wraps`
(one row per person and method), tenant-scoped with row-level security,
removed with the account. Routes, all needing the `security` scope:

| Route | Does |
|---|---|
| `GET /api/vault/status` | whether the switch is on and whether the caller has a key set |
| `GET /api/vault/keys` | the caller's own key set; never anybody else's wraps |
| `POST /api/vault/keys` | store a first key set; 409 if there is one |
| `PUT /api/vault/keys/wraps/{method}` | replace the passphrase or the recovery wrap |

The server cannot check that a key set is good, only that it has the
right shape, and it refuses what would weaken one
(`application/ports/vault_key_ports.rs`):

- exact lengths for keys, proof and wraps, and a known format;
- a passphrase wrap must be Argon2id with at least 64 MiB and 3 passes
  (and at most 4 GiB, 64 passes, 16 lanes; the browser on its side
  refuses to stretch with more than 1 GiB, so a stored wrap cannot ask
  it for more than it can give); a recovery wrap must be HKDF;
- **a wrap is replaced only with the verifier.** The browser derives it
  from the opened master key and sends it when the key set is made; the
  server keeps its SHA-256 and compares in constant time. A stolen
  session without the passphrase therefore cannot swap in a wrap for a
  key of its own. A key set is never replaced as a whole.

A person whose password change is pending cannot reach these routes, like
the rest of the API.

### Audit events

| Event | When |
|---|---|
| `vault.keys_created` | a first key set was stored |
| `vault.wrap_replaced` | a passphrase or recovery wrap was replaced (`method`, `unlocked_with`) |
| `vault.recovery_used` | a passphrase was replaced after opening with the recovery phrase |
| `vault.keys_rejected` | a refusal; `reason` is one of `disabled`, `already_set`, `verifier_mismatch`, `no_keys`, `weak_kdf`, `kdf_out_of_range`, `kdf_method_mismatch`, `unknown_format` or a `bad_*` length key |

## Why a vault passphrase, and not the sign-in password

The plan was for people who sign in with a password to unlock by signing
in, through the export key of the OPAQUE sign-in. That is only blind to
the server where OPAQUE is the one way to sign in, and it is not today:
`OXICLOUD_AUTH_OPAQUE_MODE` is off by default, the older sign-in and the
change-password form send the password to the server, and every OPAQUE
re-registration (a password change, the silent move from the older
sign-in) changes the export key. A vault unlocked by a password the
server sees is not end-to-end encrypted.

So in this step everyone has a vault passphrase, whatever way they sign
in. The format has room for more wraps per key set; unlocking by sign-in
can be added as a third method for servers that run OPAQUE only.

## What this does not protect against

- **A server that sends a changed web app.** The browser runs whatever
  code the server delivers. A server under an attacker's control can
  deliver code that sends the passphrase away. The worker does not help
  there. This is the limit of every web-only client; closing it needs
  an app that is not delivered by the server it distrusts.
- **A weak passphrase.** Whoever copies the server's database can try
  passphrases against the wrap. Argon2id makes each try cost 64 MiB and
  about a second; it does not make a short passphrase long. The web app
  asks for 12 characters at least.
- **The machine in front of the person.** Malware or a browser extension
  with access to the page sees what the person types.
- **Memory.** The master key is bytes in the worker's memory while the
  key is open. It is overwritten on lock, as far as JavaScript can
  promise that.

The ML-KEM library has not had an independent audit, and neither has this
design. An outside security review is needed before vaults are offered
for data that matters.

## Tests

- `frontend/src/lib/vault/vaultCrypto.test.ts`: vectors, tampering, wrong
  secrets, crossed accounts and methods.
- `frontend/src/lib/vault/vaultSession.test.ts`: what the worker hands out
  and when, recovery in a second session.
- `frontend/src/routes/profile/vault/page.test.ts`: the screens against the
  real worker logic; nothing stored before the words were typed back.
- `tests/api/vault_keys.hurl`, `tests/api/vault_keys_off.hurl`: the routes,
  every refusal, another person's verifier, an administrator's password
  reset.
- Unit tests in `vault_key_ports.rs` and `vault_key_service.rs`.
