# Partner sharing against a real OpenCloud

    tests/ocm/run.sh            run everything, stop everything
    KEEP=1 tests/ocm/run.sh     leave both servers up afterwards
    tests/ocm/run.sh down       stop what a KEEP=1 run left up

One OxiNimbus and one OpenCloud 9.1.1, each behind TLS under its own
name (`https://nimbus.test`, `https://opencloud.test`), exchange
invitations and shares over Open Cloud Mesh in both directions. The
Hurl suites in `tests/multitenant/` pin OxiNimbus against itself; this
run is the only place where the other server is the product partner
sharing was written to work with. The design is in
`docs/architecture/partner-sharing.md`.

It prints one line per step: `ok` with what was seen, `FAILED` with the
reason, or `not run` when a step it depends on failed. Exit status: 0
when every step passed, 1 when a step failed or was not run, 2 when the
rig could not be built.

A good run ends `24 ok, 0 failed, 0 not run` and exits 0.

## What it needs

- Docker, with these images (pulled when missing):
  `mirror.gcr.io/opencloudeu/opencloud:9.1.1`,
  `mirror.gcr.io/library/caddy:2-alpine`,
  `mirror.gcr.io/library/postgres:18.2-alpine3.23`.
  Docker is what this was run with, and it calls `docker` by name, as
  `tests/common/` does. Podman is not a matter of another name here:
  its default network is described differently (the script reads the
  bridge gateway's address the way Docker reports it), and without root
  there is no such address on the host for Caddy to answer on.
- `curl`, `jq`, `cmp`, `base64`, and `node` (run with 22; the tap uses
  nothing newer than 18).
- A built server: `cargo build --features dev --bin oxicloud`. The
  script builds nothing and uses `target/debug/oxicloud` as it is. It
  does not need the web app (`static-dist/`) and does not read it.
  **The run proves that binary, not the tree:** when files under `src/`
  or `migrations/` are newer than the binary, the script says how many
  (a `rig: note:` line) and carries on.
- `/etc/hosts` entries `127.0.0.2 opencloud.test` and
  `127.0.0.3 nimbus.test`. It adds them when missing, says so, and leaves
  them in place.
- Free ports: 5544 (PostgreSQL), 8196 (OxiNimbus), 8197 and 8198 (the
  recording taps), 8199 (OpenCloud), 8200 (the second OxiNimbus of step
  1d), all on 127.0.0.1, and 443 on 127.0.0.2, 127.0.0.3 and the Docker
  bridge gateway. The first six can be moved with `OCM_INTEROP_PG_PORT`,
  `OCM_INTEROP_NIMBUS_PORT`, `OCM_INTEROP_NIMBUS_TAP_PORT`,
  `OCM_INTEROP_OPENCLOUD_TAP_PORT`, `OCM_INTEROP_OPENCLOUD_PORT` and
  `OCM_INTEROP_UNTRUSTING_PORT`.
- The system's certificate roots at `/etc/ssl/certs/ca-certificates.crt`
  (`OCM_INTEROP_SYSTEM_ROOTS` names another file). Step 1d is not run
  without them.

It takes about 40 seconds once the images are local (most of it
OpenCloud's first start); allow a few minutes for the first pull.

Everything it starts is named `ocm-interop-*`: the containers
`ocm-interop-pg`, `ocm-interop-caddy` and `ocm-interop-opencloud`, the
server processes `ocm-interop-oxinimbus` and, during step 1d,
`ocm-interop-oxinimbus-untrusting` (symlinks to the binary, so the
processes can be recognised) and the tap `ocm-interop-tap`. All of it is
stopped when the script ends, also after a failure or Ctrl-C, unless
`KEEP=1`. It touches no other container.

The work directory (`/var/tmp/ocm-interop`, or `OCM_INTEROP_WORK`) is
deleted and rebuilt by every run. The script refuses a setting whose
last part does not start with `ocm-interop`.

## Layout

    this script ──► Caddy 127.0.0.3:443 ─► tap :8197 ─► OxiNimbus :8196 ─► PostgreSQL :5544
    this script ──► Caddy 127.0.0.2:443 ─► tap :8198 ─► OpenCloud :8199 (container port 9200)
    OpenCloud   ──► Caddy <bridge gateway>:443 ─► the same taps

- **Caddy** (`Caddyfile`, host network) answers both names with
  certificates from its own throwaway authority. Each server is given
  that authority's root through `SSL_CERT_FILE`, so every call between
  the two is verified, in both directions. OpenCloud's calls to itself
  run with its development switches (`opencloud init --insecure true`,
  `OC_INSECURE=true`); in 9.1.1 those do not reach its OCM clients,
  which fail with `x509: certificate signed by unknown authority` until
  they are given the root.
- **OpenCloud runs in Docker's bridge network**, not on the host
  network: on the host network its internal services would take some
  sixty loopback ports. It reaches both names through the bridge gateway
  (`--add-host`), where Caddy listens too.
- **The tap** (`tap.mjs`) sits between Caddy and each server and writes
  every exchange to `/var/tmp/ocm-interop/tap.jsonl`. That is how the
  run quotes exactly what OpenCloud sent to OxiNimbus and the reverse,
  how it shows that a file Alan downloaded was fetched at OxiNimbus's
  door with the share's secret, and where it reads the secret of a share
  OxiNimbus sent, the way OpenCloud holds it, for the checks in step 7.
  The tap is behind Caddy, so it does not see TLS; step 1d covers that.
- **OxiNimbus** runs with `OXICLOUD_ENABLE_OCM=true`,
  `OXICLOUD_BASE_URL=https://nimbus.test` and
  `OXICLOUD_OCM_INTERNAL_HOSTS=opencloud.test` (the name resolves to a
  loopback address here, which the server refuses to call otherwise).
- **The second OxiNimbus of step 1d** is the same binary with the same
  settings but for one: `SSL_CERT_FILE` names the system's roots, which
  do not hold Caddy's authority. It has its own database in the same
  PostgreSQL and port 8200 with nothing in front; only the script calls
  it, and the step stops it.
- **OpenCloud** gets `OC_ENABLE_OCM=true`, its demo users, and an
  `ocmproviders.json` holding the entry OxiNimbus prints for it
  (`opencloud_entry` of `GET /api/admin/tenant/partners`), wrapped in a
  list. OpenCloud accepted that entry unchanged.

After a run, `/var/tmp/ocm-interop/` holds `evidence.txt` (every check,
with the bodies both sides sent), `out/` (each answer's body and
headers), `tap.jsonl` and `logs/`. The next run deletes it. The record
holds the made-up accounts' passwords and share secrets in clear; it is
a test rig, never point it at a real server.

## What it proves

People: Ada Example and Grace Sample in OxiNimbus; OpenCloud's demo
users Alan, Mary and Lynn. All data is made up.

| Step | What happens | Passes when |
|---|---|---|
| 1a, 1b | `GET /.well-known/ocm` on both | both describe themselves, with invitations |
| 1c | OxiNimbus's admin adds `opencloud.test` as a partner and checks it | `active`, `usable`, no `last_error`; the recording shows OxiNimbus's call |
| 1d | the same request to an OxiNimbus whose trust store lacks the rig's authority | `400` "The server's certificate could not be verified.", audit `tenancy.partner_rejected` / `certificate`, a warning in its log that names the cause (`UnknownIssuer`), no request of it reached OpenCloud, nothing stored. With 1c this shows the certificate is verified |
| 2 | Ada invites; Alan accepts in OpenCloud (`/sciencemesh/accept-invite`) | OpenCloud's `POST /ocm/invite-accepted` is answered `200`; both list the contact; OxiNimbus stored one remote user under the id OpenCloud sent, one contact, one external stand-in account without a password |
| 3a | Mary invites (`/sciencemesh/generate-invite`); Grace accepts with token and provider domain | both list the contact |
| 3b | Lynn invites; Grace accepts with the single code `base64(token@host)` | both list the contact |
| 4a | Ada shares a folder (two files, a subfolder) with Alan as viewer | Alan sees it, lists it and downloads all three through OpenCloud, byte-identical, and each was fetched at OxiNimbus's door with the share's secret |
| 4b | Ada shares one file as viewer | Alan downloads it, byte-identical; OpenCloud fetched it at `{uri}/{file name}` and never asked `{uri}` alone |
| 4c | Ada shares a folder as editor | Alan's two uploads and new folder, made through OpenCloud, exist in OxiNimbus, both files byte-identical, in Ada's drive, recorded as made by Alan's stand-in |
| 5a | Mary shares a folder with Grace as viewer | the offer shows within 90 s; before that OxiNimbus asked OpenCloud for the item with the offered secret and got `207`, and Grace's list never named the offer while it was unverified; Grace accepts (`200`), browses, downloads byte-identical; her upload is passed on, refused by OpenCloud (`403`) and shown to her as "view-only", nothing in Mary's folder; OpenCloud's door says the share is view-only |
| 5b | Mary shares one file as viewer | the same proof, then the file byte-identical |
| 5c | Mary shares a folder as editor | the same proof; Grace's upload and new folder, made through OxiNimbus, exist in OpenCloud, bytes identical; OpenCloud's door says the share may be changed |
| 6a | Ada removes the grant of 4a | OpenCloud answers Alan's listing and download with a refusal (an answer in the 400s or 500s, no file names, no bytes); OxiNimbus's door gave OpenCloud `403` for that share and nothing else; audit `no_live_grant` |
| 6b | Mary removes the share of 5a | Grace's next read is refused with `403` ("no longer gives access"), shows nothing stale, and the share says `withdrawn` |
| 7a | one live share's secret on another live share's address, both ways, `GET`, `PROPFIND` and `PUT`; and the removed share's secret | its own secret `200`; every other `401`, nothing read, nothing written; audit `bad_secret` naming the share asked for |
| 7b | secret of 4a after its grant was removed | `403` (`no_live_grant`), or `401` (`unknown_share`) once housekeeping forgot the share; audit naming the share |
| 7c | `PUT` with a viewer secret | `403`, audit `read_only` naming the share, file unchanged at the door and for its owner |
| 7d | `POST /ocm/shares` from a host that is not a partner | answered the uniform `201`, nothing stored or shown, audit `ocm.share_rejected` / `unknown_partner` |
| 7e | `/ocm/invite-accepted` with a used token | `400`, audit `ocm.invite_rejected` / `unknown_token`, no contact and no remote user added |
| 7f | `POST /ocm/shares` copied from Mary's real offer, with a share id and secret OpenCloud never issued | answered `201`, kept `unverified`; OxiNimbus asks OpenCloud twice, is never answered `207`; the offer never shows in Grace's list and is `404` by its id |
| 8a | every `WARN` and `ERROR` line of OxiNimbus's log | each is explained by a step |
| 8b | every refusal in OxiNimbus's audit log | each is one a step provoked |
| 8c | the space Alan's uploads of 4c take up | Ada's account and her personal drive say the same number of bytes; Alan's stand-in uses none |

A "refusal" in step 6 is an HTTP answer in the 400s or 500s. No answer
at all does not count: a server that is down proves nothing about
access.

## What the first run found

The run was written against a server that failed steps 6b and 8a. What
it found is fixed, and what pins each fix is a test beside the code;
this rig shows the same against the real thing:

- a share OpenCloud had taken back said "could not be reached. Try again
  in a moment.", for good (6b; the `500` below is why);
- every upload a partner made was charged to the partner's stand-in
  account, which may hold nothing: a warning in the log each time, and
  the owner's used space missed it until the next sweep (8a, 8c). It was
  not specific to partners: any upload into somebody else's personal
  drive was charged to the uploader;
- a certificate that did not verify was "No server could be reached at
  that address.", with nothing in the log (1d);
- the door's `405` and its `400` for a path that leaves the share wrote
  no audit line, and neither did an offer given up unproved;
- etags were written with `&quot;`, which is valid XML, and OpenCloud,
  which does not decode it, showed its users exactly that.

One thing stays as it is, because it is OpenCloud's: **a role change of a
share never reaches it.** Changing a sent share from viewer to editor
sends nothing, as designed, and the door honours the new role at once: a
`PUT` through OpenCloud then works. OpenCloud keeps showing the role it
was told at first (Viewer, no write permissions), and after a change
back its user's writes end in `500`. It ignores `/ocm/notifications`
(its handler only logs), so only removing and sharing again updates what
it shows. Seen by hand on this rig, not asserted by the script.

## What OpenCloud 9.1.1 does, as recorded by this run

Facts the OxiNimbus side relies on or has to live with.

- **A share it has taken back is a `500`.** Its door
  (`/dav/ocm/{share id}`) answers a secret it does not know, or none,
  with `500` and an empty body; a live share's secret on another share's
  id, or on one that does not exist, with `401`; a live share and a path
  that is not there with `404`; a `PUT` with a view-only share's secret
  with `403`. The cause is in reva 2.52.4, which OpenCloud 9.1.1 ships:
  the share store (`pkg/ocm/share/repository/json`, `getByToken`) returns
  "not found" as `errtypes.NotFound(token)`, the share provider
  (`ocmshareprovider.GetOCMShareByToken`) only recognises its own
  `share.ErrShareNotFound`, so the miss becomes an internal error, and
  the door (`ocdav/dav.go`) turns any error from authentication into
  `500`. OxiNimbus therefore reads a `500` to a read as "withdrawn"
  (`PartnerFailure::from_read_status` in
  `src/application/services/partner_share_service.rs`). The removal
  itself is not announced: OpenCloud sends no notification.
- **It offers "delete" on an editor share** (`oc:permissions` `DNVCK`)
  and passes it on. OxiNimbus's door answers `405` as designed (audit
  `ocm.dav_rejected` / `method_not_allowed`), and OpenCloud shows its
  user `500` ("delete:Remove /seed.txt: 405"). Overwrite, rename
  (`MOVE`) and copy work. Seen by hand on this rig, not asserted by the
  script.
- **Its door says what a share allows, and it does not ask ours.** A
  `PROPFIND` that names the properties is answered with
  `oc:permissions` (empty for a viewer, `DNVCK` for an editor) and OCS's
  `share-permissions` (`1` and `15`); OxiNimbus reads both. OpenCloud's
  own `PROPFIND` at OxiNimbus's door asks for `allprop`, which does not
  include them, and goes on showing the role of the offer.
- **It reads property values as raw XML** and does not decode entities.
  File names are not affected (apostrophe, `&`, `<`, `>`, umlauts, `%`,
  `#` and `+` list and download byte-identical through OpenCloud). Seen
  by hand.
- `POST /ocm/shares` is answered **`200`** with the body `{}` and
  `Content-Type: text/plain; charset=utf-8`, not the `201` of the
  specification (reva writes the body before the status). OxiNimbus
  takes it as a yes.
- `POST /sciencemesh/generate-invite` returns `{token, description,
  expiration}` and no code; the single code a person copies is built by
  OpenCloud's web app as `base64("token@host")`.
  `POST /sciencemesh/accept-invite` answers `200` with an empty body.
- To `POST /ocm/invite-accepted` OpenCloud sends `{userID, email, name,
  recipientProvider, token}` with `userID` in the form
  `{uuid}@https://opencloud.test`, and it answers that call `200` with
  `{userID, email, name}`. In the shares it sends, `owner` and `sender`
  are `{uuid}@https://opencloud.test@opencloud.test`, `ownerDisplayName`
  is empty and `protocol.options` is `{}`.
- A share's secret opens `https://opencloud.test/dav/ocm/{share id}` as
  `Authorization: Bearer`. OxiNimbus's proof (`PROPFIND`, `Depth: 0`,
  about one second after the offer) was answered `207` at the first try
  every time; the offer went `unverified` to `pending` in a little over
  a second. Tried by hand, the secret already opened the door some
  twenty milliseconds after the offer was answered: reva stores the
  share before it sends the offer.
- For a single-file share from OxiNimbus, OpenCloud asks
  `{uri}/{file name}` (`PROPFIND`, then `GET`), never `{uri}` alone. Its
  own single-file share is served at `{uri}` itself, and under any name
  below it.
- For an editor share OpenCloud sends `PROPFIND` on the target (expects
  `404`), then `PUT`; and `MKCOL` twice for a new folder, tolerating
  `405` on the second.
- After OxiNimbus removes a grant, its door answers OpenCloud `403`;
  OpenCloud then drops the share from the recipient's `sharedWithMe`
  list and answers the recipient's own WebDAV requests `500`
  (`stat:PROPFIND /: 403`). OxiNimbus sends no notification. OpenCloud
  goes on asking for the share each time its user lists what is shared
  with them, and each knock is an audit line. OxiNimbus forgets the
  share's record in the first housekeeping pass after the share is five
  minutes old; from then on the door answers `401` (`unknown_share`).
- Seen by hand on this rig, not asserted by the script: an OpenCloud
  invitation token can be redeemed more than once and by different
  people until it expires (OxiNimbus's is single use); a write through
  OpenCloud to a view-only share from OxiNimbus is passed on, refused by
  OxiNimbus with `403`, and shown to OpenCloud's user as `500`;
  OpenCloud's proxy logs `failed to authenticate the request` for every
  call OxiNimbus makes with a share's secret, and serves it.

## What it does not show

- Podman (see "What it needs").
- The web app on either side: invitations are created and accepted
  through the two servers' APIs, the way their web apps call them. The
  link and the code are checked for their form only.
- The door's slowing down of failed secrets (`429`). All callers reach
  OxiNimbus from Caddy's address, and an address that has just
  succeeded is exempt.
- Housekeeping (it runs once a minute and the run is hardly longer; the
  forged offer of 7f is still there when it ends), expiry
  of invitations and shares, suspended or removed partners, and more
  than one organization on the OxiNimbus side.
