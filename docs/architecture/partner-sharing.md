# Sharing with Partner Organizations

People in one organization share files and folders with named people in
a **partner organization**: another organization on the same server, or
one on another OxiNimbus or OpenCloud server. Both cases use one
mechanism, [Open Cloud Mesh](https://github.com/cs3org/OCM-API) (OCM)
between the organizations' addresses, so two organizations on one server
are exactly as separate as two servers.

Two different people decide, and neither can decide for the other:

- an **administrator approves an organization**. The partner list is the
  only source of hosts this server talks to: nothing is sent to, and
  nothing is taken from, a host that is not on it, active and unexpired;
- a **member invites a person**. Inside an approved organization a
  member shares only with their own contacts, and a contact exists only
  after an invitation one side created and the other accepted.

The shared item never moves. A share we send is read from here by the
partner's server; a share we receive stays on the partner's server and
is read from there. There is no copy to keep in step and nothing to
clean up after a withdrawal.

Off unless the operator sets `OXICLOUD_ENABLE_OCM=true`, as in OpenCloud
(`OC_ENABLE_OCM`). See [Switching it on](#switching-it-on).

Where things live:

| What | Where |
|---|---|
| Tables, and the rule on grants to a partner's person | `migrations/20261228000000_partner_sharing.sql` |
| Addresses and invitation codes, as pure functions | `src/application/services/ocm_address.rs` |
| What is said on the wire, both directions | `src/application/services/ocm_wire.rs`, `ocm_dav_xml.rs` |
| The partner list, invitations, contacts (the grant layer) | `src/application/services/partner_service.rs` |
| Sending, receiving, the door's decision, housekeeping | `src/application/services/partner_share_service.rs` |
| Every outbound call, and which addresses it may reach | `src/infrastructure/services/ocm_http.rs`, `ocm_net_guard.rs` |
| Secrets | `src/infrastructure/services/ocm_secrets.rs` |
| Store | `src/infrastructure/repositories/pg/ocm_pg_repository.rs` |
| What a partner's server calls | `src/interfaces/api/handlers/ocm_handler.rs` (`/.well-known/ocm`, `/ocm/*`), `ocm_dav_handler.rs` (`/ocm/dav`) |
| What people call | `src/interfaces/api/handlers/partner_handler.rs` (`/api/admin/tenant/partners`, `/api/partners`, `/api/partner-shares`), and `POST /api/grants` |
| Start-up checks | `build_partner_services` in `src/common/di.rs` |
| Web | `frontend/src/lib/api/endpoints/partners.ts`, `routes/partners/`, `routes/partner-shares/`, `lib/components/admin/PartnerOrganizationsCard.svelte` |
| Pins | `tests/multitenant/83_partner_sharing.hurl`, `83b_partner_share_end_date.hurl`, `84_partner_door.hurl` (and their checks in `run.sh`), `tests/api/partners_off.hurl`, `tests/api/external_users.hurl` § 11n-ter, the `integration_tests` modules of the store, of `partner_service.rs` and of `partner_share_service.rs` (against a partner that is a few lines of code), `tests/ocm/` (a real OpenCloud 9.1.1; run by hand, not part of the automated suites; see its README). [What no test covers](#not-covered-by-a-test) |

## The model

```
ocm.settings          the address partners know this organization by
ocm.partners          an approved organization: address, name, status, end date,
                      what its server said about itself
ocm.remote_users      a person at a partner (beside their stand-in account)
ocm.contacts          which member knows which person
ocm.invites           an invitation not yet accepted (a fingerprint of its code)
ocm.sent_shares       a share we sent: item, person, fingerprint of its secret
ocm.received_shares   a share we received: where it is, its secret (sealed), state
```

Every table is one organization's, under row-level security with
composite foreign keys; see
[Multi-Tenancy](multi-tenancy.md#partner-organizations-m4).

### A person at a partner

A contact is known here by a **stand-in account**: an external
`auth.users` row with `federation_kind = 'ocm'`, the partner's address as
issuer and the person's id there as subject. It exists so that a share
with that person is an ordinary grant, which every existing rule already
understands: drive policies (`forbid_external_sharing`), data protection
(an external recipient), the audit log, the share dialog's list.

It is not a way in. It has no password and no user name, its mail
address is a made-up one under `partner.invalid`, and:

- it cannot sign in by any route (password, magic link, SSO, app
  password, a refreshed session). That is one rule in the one function
  every sign-in door calls, `check_account_admission`
  (`auth.login_rejected` / `ocm_user`); no door relies on the account
  merely lacking a password;
- it gets no mail and no bell notifications from this server, and no
  sign-in link is ever made for it: a password attempt on its address
  mints nothing (`passwordless_recovery`), and the sign-in-link form
  sends it no "your account signs in another way" note
  (`coaching_mail_for`);
- an administrator cannot give it a password or make it a member (both
  answer a plain refusal, `ocm_user`);
- it is not found by the people search and cannot be put in a group;
- the database lets it hold nothing but **view or edit on a file or a
  folder that a row in `ocm.sent_shares` backs**
  (`trg_role_grants_partner`). Whoever writes a grant, by whatever path,
  cannot give a partner's person access the partner never hears about.

Its only door is `/ocm/dav`.

**Switching one person off.** An administrator can switch a stand-in
account off like any other (`PUT /api/admin/users/{id}/active`). The
partner and its other people carry on; that person's shares stop at the
door (`ocm.dav_rejected` / `account_not_active`), nothing new can be
shared with them, and their offers are dropped. `auth.users.active`
means exactly this for a stand-in account and nothing else: removing a
partner does not touch it, and nothing but the administrator switches
it back on. An invitation exchanged with a switched-off person is
refused in both directions (`ocm.invite_rejected` /
`person_switched_off`): at our door before the member's code is used
up, and on the member's side after the partner named who invited them.

## Which servers

OxiNimbus and OpenCloud 9.x: servers that describe a share with the
`protocol.webdav` object (OCM 1.1 and later) and that advertise
invitations. Adding a partner asks its server to describe itself
(`/.well-known/ocm`, then `/ocm-provider`) and refuses one that does
neither (`old_protocol`) or only the first (`no_invites`: without
invitations nobody there could ever become a contact). An
administrator's later check of a listed partner asks for the same two
things and records the same two words as `last_error`. "Advertises
invitations" is one rule over the capability list
(`ocm_wire::capabilities_support_invites`), also behind the
`supports_invites` the list shows.

**Nextcloud is not supported yet.** Up to version 34 it reads only the
OCM 1.0 form (a `protocol.options.sharedSecret` and a WebDAV path under
`/public.php/webdav`, with the secret as a Basic user name), sends shares
to anyone by typed address, and expects `SHARE_ACCEPTED` /
`SHARE_UNSHARED` notifications that carry the secret back. Supporting it
means a second dialect in `ocm_wire.rs`, a second way through the door,
keeping issued secrets recoverable, and an answer to "who may share with
whom" other than invitations. It is a separate piece of work, not a flag.

OpenCloud's own rules are followed where they differ from the
specification, because that is what it interoperates on: an accepted
invitation is answered exactly `200` with `{userID, email, name}`,
`protocol.options` is left empty, and no notifications are sent
(OpenCloud sends none either). Two things differ by direction:

- **The answer to an offer.** Ours is `201`, the specification's.
  OpenCloud 9.1.1 answers `200` with the body `{}` as `text/plain`. Any
  `2xx` to an offer we send is a yes.
- **The address of a shared file.** OpenCloud asks us for a shared file
  as `{uri}/{file name}`, never as `{uri}` alone; our door answers both.
  A file OpenCloud shares with us is served at `{uri}` itself, and that
  is where we read it.

What a real OpenCloud 9.1.1 sends and answers is recorded in
`tests/ocm/README.md`.

### Setting up an OpenCloud partner

Approving a partner is each side's own step, and in OpenCloud it is a
file. Besides being on our list, **its operator must list this server in
its `ocmproviders.json`**, which OpenCloud reads when it starts; to
OpenCloud a server that is not in it is nobody it exchanges invitations
with. The administrator's partner page prints the entry to paste
(`opencloud_entry` of `GET /api/admin/tenant/partners`); the file is a
list of such entries.

Each side verifies the other's certificate. When a partner's is signed
by an authority of its own, **give that authority to OxiNimbus with
`SSL_CERT_FILE`** (a file with the authorities to trust; it replaces the
system's list, so it has to hold those too). Without it, adding the
partner is refused with "The server's certificate could not be
verified." (`tenancy.partner_rejected` / `certificate`), and the server's
log says what was wrong with it ([Outbound calls](#outbound-calls)).

## Switching it on

`OXICLOUD_ENABLE_OCM=true`, and the server refuses to start unless it
can actually work (`build_partner_services`):

- `OXICLOUD_BASE_URL` is set explicitly to the public address. A share
  tells the partner where to read it, and an address guessed from a bind
  address would be wrong for everyone outside;
- that address is `https`. Plain HTTP is accepted only when the operator
  lists the server's own host with `http://` in
  `OXICLOUD_OCM_INTERNAL_HOSTS` (a test rig, an intranet);
- sign-in is enabled;
- the key that seals partners' secrets can be read, or nothing is sealed
  yet and one can be made ([Secrets](#secrets)). A server whose database
  already holds partners' secrets never makes itself a new key: without
  the key it refuses to start and says which key it is missing.

Every start logs which key is in use, by its fingerprint
(`key_fingerprint`, `key_source`: `setting`, `file` or `created`), on the
line that says partner sharing is on.

The routes are mounted either way and answer 404 when the feature is
off, so what is published in the OpenAPI document does not depend on a
setting. `/api/config` says `features.partner_sharing`, and the web app
shows nothing of the feature without it.

On a server with several organizations each one first needs an
**address for partners**: one of its registered hostnames, chosen by its
administrator (or recorded from the hostname they are using when they
approve their first partner). It is never taken from the request at
hand afterwards: an address minted from a `Host` header is one an
attacker can choose. On a server for one organization the address is the
host of `OXICLOUD_BASE_URL`. Until an organization has an address its
discovery document is a 404 and nothing can be exchanged.

With a base path (`OXICLOUD_BASE_PATH=/cloud`) the server answers below
that path and nowhere else, while partners look at the root of the host.
The reverse proxy must therefore send a request for `/.well-known/ocm`
(and `/ocm-provider`) at the root to `/cloud/.well-known/ocm`. What the
document names is below the path already.

## The partner list

An organization's administrators (`/api/admin/tenant/partners`) add a
partner by address. The server asks it to describe itself and keeps the
answer (where its API and WebDAV are, which version, what it calls
itself). An organization cannot list itself, an IP address (unless the
operator listed that address in `OXICLOUD_OCM_INTERNAL_HOSTS`), or more
than 200 partners.

| State | What works |
|---|---|
| active, not past its end date | everything |
| suspended, or past its end date | nothing, in either direction, from the next request; everything is kept and works again on resume |
| removed | nothing; its people's grants, the share records, received shares, invitations and contacts are deleted in one transaction. The stand-in accounts are left as they are (nothing can be done with one while its partner is not usable). Not undoable; adding the partner again starts empty, and a person an administrator had switched off is still off. A removed partner is off the list: checking it answers `404` and its server is not called, and a list that is still open in another administrator's browser drops the row and says so |

"Usable" is one expression on the database clock
(`status = 'active' AND (expires_at IS NULL OR expires_at > now())`),
and every door reads it on every request. There is no cache to wait
out.

## Invitations and contacts

This is OpenCloud's model, and stricter in one point: **our codes work
once.** A code from OpenCloud 9.1.1 can be redeemed again, also by
somebody else, until it expires.

A member creates an invitation for one partner; the server shows a code
once and keeps only its SHA-256. The member sends the code themselves.
The other person enters it in their own server, which calls ours
(`POST /ocm/invite-accepted`). A code works once, for the partner it was
made for, within 24 hours. Each side then has the other as a contact. A
member may have 20 invitations open.

**A code is used up only when the contact exists.** Our door first reads
the code without touching it (`open_invite`), makes or finds the
person's stand-in account, and then deletes the code and writes the
contact in one transaction (`redeem_invite`). Whatever goes wrong before
that commit (the account cannot be made, the person is switched off, the
database fails, the process stops) leaves the code as it was, and the
other person can simply enter it again. Of two redemptions at the same
moment one deletes the code and gets the contact; the other finds no
code and is refused. The delete used to come first, so a failure after
it left a code that was spent with no contact on either side.

What two servers cannot settle between them is **an answer that is
lost**: our side has committed, and the other person's server never
hears it (or gives up waiting). The person who invited then has a
contact, the one who accepted has none and is told the partner could not
be reached; the code is used up, and shares sent to them are dropped as
coming from a stranger (`sender_not_a_contact`). A new invitation puts
it right on both sides; there is no way to undo ours from there.

There is deliberately no "type `name@host`" field. With invitations
only, the list of who can reach whom is the list of invitations people
actually exchanged, an unsolicited share from a stranger at a partner
has nowhere to land, and nobody can probe which accounts exist here.

Removing a contact takes it off the member's list. What was already
shared with that person stays shared until the share itself is removed;
the page says so. Such a share can still be removed, but its role and end
date can no longer be changed (`403`: invite them again first).

**The grant says that its subject is a partner's person** (`is_partner`
on `GrantDto` and `OutgoingResourceGrantDto`), and the web app goes by
that and by nothing else: the "Partner" mark, only view and edit on offer,
no email. The contact list gives the name and the organization's name. It
used to decide the mark as well, so a share whose contact was removed
turned into an ordinary guest's, with every role on offer. Without a
contact the name comes from the stand-in account
(`PartnerIdentity.svelte`), which whoever made the share may see; to
anyone else it is "Someone at a partner organization". The account's
made-up address is shown nowhere but in the administrator's dialog for
deleting it, which asks for it to be typed.

## Shares we send

Sharing with a contact is the ordinary `POST /api/grants` with the
contact's id as the subject; `PUT /api/grants/role` creates one just
the same (it is an upsert). Both write through the handler's one
grant-writing function, which sees that the subject is a stand-in
account and hands over to `PartnerShareService::send`. **`send` is
where such a share is decided**, because it is the one place both doors
reach and they do not check the same things on their own:

- the caller holds **Share** on the item (`authz.require`);
- the item's drive allows it: `forbid_sharing` and
  `forbid_external_sharing` both refuse (`405`, `grant.rejected` with
  the policy's name, `stage = partner_share`). The check is
  `DrivePolicies::refuse_item_grant`, the same function `create_grant`
  applies to any other subject, on policies loaded by the same
  `DriveRepository::policies_for_resource`. With a policy on, a role
  change of an existing partner share is refused too; the member
  removes the share instead;
- the person is the caller's own contact, and the partner is usable;
- the role is **view** or **edit** on a **file** or **folder**. Edit
  carries no delete: a partner's person can add and change, never
  remove. OpenCloud does not know that: it offers its user "delete" on
  such a share, passes it on, gets our `405` and shows its user an error
  (`500`);
- a `ocm.sent_shares` row is written with the SHA-256 of a fresh
  256-bit secret, then the grant, then the partner is told
  (`POST {endPoint}/shares`). No transaction or connection is held
  across that call. If the partner refuses or does not answer, the
  grant and the row are taken back and the member sees why. A share is
  either delivered or absent; there is no queue of undelivered shares
  to reason about;
- once the partner has said yes, the row is marked delivered, and that
  write is tried three times within about a second. A send the partner
  accepted is not given up on the first database hiccup. If it still
  cannot be recorded, the grant and the row are taken back, the member
  sees an error, and the audit log says `ocm.share_not_sent` /
  `not_recorded` with the share's id: the partner then holds an offer
  that opens nothing, and the line is how an operator learns of it.
  Before, the row stayed undelivered, the member saw an error, and five
  minutes later housekeeping removed the grant without a word;
- a share the member removes **while it is being sent** answers `409`,
  and the audit log says `ocm.share_not_sent` / `removed_while_sending`.
  Marking the row delivered asks for the live grant in the same
  statement: the record of a share outlives its grant by up to a pass
  of housekeeping, and by the record alone such a share was reported as
  sent (`201`) while the partner's person was refused at the door;
- what is taken back is **that share and no other**. It goes by the
  record's id: when the record is no longer there, the grant between
  this person and this item belongs to a share made since, and is left
  alone.

A second share of the same item with the same person, **while the first
is in force**, changes the role or the end date here and sends nothing.
"In force" is what the door asks: the record and a live grant
(`door_lookup`). No mail and no bell notification goes out: the person
hears of it from their own server.

The new role holds at our door at once, and the other side is not told.
An OxiNimbus partner shows it when the person next opens the share.
**OpenCloud keeps showing its user the first role** for as long as the
share exists (9.1.1, seen by hand on the `tests/ocm/` rig: its
`/ocm/notifications` only writes a log line, and it does not read what
our door reports). So a person who was given edit after view is not
offered an upload there, and one who went from edit to view is offered
one that fails. To have the right role on their screen, remove the share
and share again. The share dialog does not say this: a member's page does
not know which software a partner runs.

**Sharing again after removing is a new share, at once.** When the grant
is gone (removed, or past its end date) and only the record is left,
`send` takes the old record back and tells the partner afresh, with a
new id and a new secret. The record of a removed share stays until
housekeeping clears it: with the next pass, or once the record is five
minutes old if it is younger than that. A share in that window used
to be taken for a role change, so the member saw success, a grant was
written, and the recipient (who may have removed their side) never
heard of it.

**Taking it back is ours alone.** Changing the role, removing the
grant, letting it expire, suspending or removing the partner: each is
in force on the partner's next request, because the door decides from
the database every time. The partner is not asked and not told.

OpenCloud's user sees every refusal of ours as a server error. Our door
answers `403` to a write on a view-only share and to anything on a share
that was taken back, and OpenCloud 9.1.1 turns both into a `500` for its
own user. The `403` is right and stays; a partner who reports "error 500"
is most likely looking at one of these. Our audit log says which
(`ocm.dav_rejected`).

**Whose space it takes up.** What a partner's person adds is the owner's
file in the owner's drive, and counts toward the owner's used space at
once, like any upload by somebody who may edit there
([Storage Quotas](storage-quotas.md#usage-calculation)). The stand-in
account never uses any.

### The door

`/ocm/dav/{share id}[/path]` is where a partner's server reads what we
shared, presenting the secret as `Authorization: Bearer`. It is a
separate, small WebDAV surface that shares the file code with `/webdav`
and none of its sign-in.

| | |
|---|---|
| No or wrong secret, unknown share | `401`, identical in every case |
| Known share that cannot be used now (partner not usable, grant gone, account off) | `403` |
| `OPTIONS`, `PROPFIND` (depth 0 or 1), `GET`, `HEAD` | view |
| `PUT`, `MKCOL`, `MOVE` | edit. `MOVE` only inside the share and never onto something that exists |
| `DELETE`, `COPY`, `LOCK`, `PROPPATCH`, everything else | `405` |

**What the share allows, said by the door.** A `PROPFIND` that names
`oc:permissions` (namespace `http://owncloud.org/ns`) is answered, for
the share's top item only, with what the grant allows right now: `S` for
view, `SW` for edit on a file, `SCK` for edit on a folder (ownCloud's
letters: shared, write, create file, create folder; no `D`, because edit
carries no delete). View is `S` and not an empty value, so that a reader
can tell "view only" from "not said". It is what lets another OxiNimbus
follow a role change without being told
([what a received share allows](#what-a-received-share-allows)). Items
below the top one, and a `PROPFIND` that does not name the property
(`allprop` included), get the seven `DAV:` properties as before.

A path never leaves its share: `..` in any encoding is a `400`
(`bad_path`), and a `MOVE` destination must lie under the same share id. Everything written
through the door goes through the same upload path as a member's upload,
as the stand-in account: the storage limits (`507`), the virus scan,
versions of what is overwritten. The limits are those of whoever pays for
the space, not of the stand-in, which has none: **the owner's personal
limit** when the item is in a personal drive, a shared drive's own cap,
the organization's quota. A partner's server is told no figures. The
owner's limit counts current files only, as it does for the owner's own
uploads: a file that fits beside them is taken, and the owner's oldest
versions then give way to it
([Storage Quotas](storage-quotas.md#whose-limit-an-upload-must-fit)). Data
protection stands here as it does for any external person: a file the
policy keeps inside is not listed and not found, also when it was put
into a folder that was shared before.
Failed secrets are counted per organization and calling party (a client
address, or another organization of this server:
[Limits](#limits-and-housekeeping)). Past the limit the answer is `429`
with `Retry-After` instead of `401`, which is what makes a looping client
stop. That is all the counter does: every refusal is still looked up and
audited, because **a valid secret is never slowed down**. The secret is
checked first and the counter asked afterwards; the other order would
refuse a caller over the limit before reading its valid secret, and it
could never get back in while anything behind the same address kept
failing.

## Shares we receive

`POST /ocm/shares` has no sign-in, so anyone who can reach the server
can claim to be a partner. The offer is therefore not believed; it is
checked.

1. It must name an approved, usable partner as the sender's host, a
   member here as the recipient (by account id, as the invitation gave
   it out), and a sender who is that member's contact. Anything else is
   dropped. **Every well-formed offer is answered `201`**, whatever
   happened to it, so the answer tells an outsider nothing about who
   exists; the reason is in the audit log (`ocm.share_rejected`).
2. A plausible offer is stored out of sight (`unverified`), its secret
   sealed, within three limits. They exist because the offer itself is
   not authenticated, so anyone can send offers that name a real
   contact pair:
   - **10 unproved offers per recipient** from one partner
     (`too_many_unproved`). One member flooded with forged offers does
     not use up what the partner's other people need;
   - **50 unproved offers per partner** in all, the ceiling over the
     first (`too_many_unproved`);
   - **50 shares waiting for an answer** (`pending`) from one sender to
     one recipient (`too_many_pending`): a list nobody answers does not
     grow without end. The 51st is dropped, and because every offer is
     answered alike, **its sender is told it was delivered**. The way
     out: the recipient accepts or declines some of what is waiting, and
     the sender removes the share and makes it again.

   And **one secret opens one share** of a partner, as one id names one
   share (both unique in the table). A second offer with a secret this
   organization already holds from that partner is dropped
   (`secret_already_used`), whatever id it carries.
3. This server then calls **the partner, at the address the
   administrator approved**, with the secret from the offer. Only an
   answer from there makes the share appear to the member (`pending`),
   with a bell notification. The proof is tried after one second and
   again four seconds later, then by housekeeping with growing gaps.
   (The first wait is for a partner that makes the secret work only
   once its own request has returned. OpenCloud 9.1.1 stores the share
   before it sends the offer and has always answered the first try.) An
   offer unproved after 15 minutes is deleted, with one line in the
   audit log that names it (`ocm.share_rejected` /
   `not_served_by_partner`): somebody used a contact's name, or the
   partner does not serve what it offers. A partner that is suspended or past its
   end date is not called and nothing of its is made to appear: its
   unproved offers are not due (`due_for_proof`), and `prove` stops
   before the call when it finds the partner unusable. **Its offers wait
   and are not deleted**, since nobody asked for them: the 15 minutes
   count from the offer's arrival or from the administrator's last change
   of the partner, whichever is later, and only while the partner is
   usable. So after a resume every one of them is asked for again. They
   used to be deleted during a pause, with a line that said the partner
   did not serve them.

**What a proof shows, and what it does not.** It shows that the
approved partner's server serves something for this secret at the
address the offer named. It does not show who sent the offer, nor that
the name, the kind, the permissions or the end date in it are the
partner's: those fields are whatever the sender of the offer wrote. So
somebody who learned a real secret could have this server show a
share under a made-up name. Three things bound that: the offer must
still name a member here and a sender who is that member's contact, a
secret can be attached to one share only (a copy of an offer that is
already here is dropped, so it cannot be shown twice or under a second
name), and everything the member then sees inside the share comes from
the partner, on every request.

The member accepts or declines. An accepted share is browsed,
downloaded and, where the sender allows it, added to through
`/api/partner-shares/{id}/…`; this server makes each call to the partner
with the sealed secret and passes the answer on.

### What a received share allows

**The sender's server decides, on every request.** `can_write` and
`expires_at` on a received share are what the offer said, kept as hints
for display. This server refuses nothing on them: a write to a share
its copy calls view-only is sent to the partner, and so is every
request to a share whose stored end date has passed. The sender may
have changed the role or the end date since, in either direction, and
tells nobody ([Taking it back is ours alone](#shares-we-send)); a copy
that was enforced here kept members out of what they had been given.

The `can_write` hint is corrected from what the partner answers:

- a write the partner took: the share allows writing;
- a write the partner refused with `403`: this says "view-only" and "the
  share was taken back" alike, so the server reads the share's top item
  once before it answers the member. If that read works, the share is
  view-only (`partner_share.rejected` / `read_only`) and the hint
  follows. If the read is refused too, the share is withdrawn
  (`partner_share.rejected` / `withdrawn`), the member is told that, and
  the hint stays as it was. Both are the partner's refusal passed on and
  no decision made here;
- opening the share: when the partner reports permissions for the
  share's top item, the hint follows them. `oc:permissions` is read (a
  `W`, `C` or `K` means writing), and `share-permissions` in OCM's or
  OCS's form where a server sends that. OxiNimbus reports
  `oc:permissions` ([The door](#the-door)), so a role change at the
  sender shows at the recipient when they next open the share.

**A partner that reports nothing keeps working**: an answer without
either property leaves the hint as it is and is never read as
"view-only". OpenCloud 9.1.1 reports both on its `/dav/ocm` door: an empty
`oc:permissions` and OCS's `1` for a viewer, `DNVCK` and `15` for an
editor (`tests/ocm/`). In the other direction OpenCloud does not read
ours (it asks for `allprop`): it keeps the permissions of the offer, and
learns of a downgrade only when our door refuses its write.

The end date has no such correction, because nothing in the protocol
reports it. It stays the date of the offer, shown for what it is.

- Files are **always downloads** (`Content-Disposition: attachment`,
  `application/octet-stream`, `nosniff`, `no-store`). Content from
  another organization is never rendered under this server's address,
  whatever type the partner claims for it.
- An upload is **passed straight through**. It is not stored, scanned,
  versioned or counted against a quota here: it is the partner's file
  on the partner's server, and the partner's rules apply to it.
- Asking for a **folder as a download**, or for a part that is not in the
  file, is the member's mistake and not the share's: `400`, and nothing is
  recorded on the share.
- A refusal from the partner never deletes the share. It is recorded on
  it (`last_error`: `withdrawn`, `unreachable`, `unreadable`) and shown;
  the partner may only be paused. Only the member, or removing the
  partner, deletes a received share. A pause at the partner and a share
  taken back answer alike, so `withdrawn` is what was seen last, not a
  fact about the share: the next read that works clears it. The list on
  `/shared-with-me` therefore keeps "Open" on such a share
  (`PartnerSharesPanel.svelte`, `canOpen`); without it nothing on the
  page makes that read, and a share that works again says it is gone.
  `withdrawn` is a `401` or `403`, an OxiNimbus partner's answer, and
  **a `500` to a read, OpenCloud's**: it answers a secret it does not
  know with an empty `500` (its share store's "not found" becomes an
  internal error on the way out; seen in `tests/ocm/`), and it does so
  for nothing else we ask. `502`, `503`, `504` and no answer at all stay
  `unreachable`, and so does a `500` to a write, which can have any
  cause.

`POST /ocm/notifications` is read and answered `201`, and changes
nothing: what a partner says about a share is not an instruction.

## Outbound calls

A partner's address is a name an organization's administrator typed. On
a shared server that administrator is not the operator, so the name must
not be a way to make the server call its own network. Every outbound
request goes through `OcmHttp`, which picks one of three routes:

- **Another organization on this server.** The request goes to this
  process's own listener with the partner's name in `Host`, and comes in
  through the whole middleware stack like any other request for that
  organization. It never leaves the machine, so it works behind NAT.
  Nothing is handed across in memory: the two organizations meet only
  through the same protocol two servers would use.
- **Listed by the operator** (`OXICLOUD_OCM_INTERNAL_HOSTS`): reached as
  named, on a private address or another port, over plain HTTP if
  written with `http://`. On a shared server each entry names the
  organization it is for (`<organization id>=host`), so one
  organization's exception is not another's.
- **Everything else:** HTTPS on port 443, to a DNS name **every** address
  of which is globally routable. The name is resolved once and the
  connection uses exactly the addresses that were checked, so a name
  that answers differently the second time has nothing to exploit. An
  IP address as a partner is refused outright, in every spelling: an
  address is connected to without asking the resolver, so the check on
  resolved addresses would never see it. There are two locks. A host
  that a URL parser would read as a number (`2130706433`, `0x7f000001`,
  `127.1`, all of them 127.0.0.1) is not a host at all: it does not
  parse, as a partner or in the operator's list, where an address is
  written as a plain dotted quad. And before a public request is made,
  the URL parser the HTTP client uses is asked what it reads the host
  as; anything but that same DNS name is refused (`ip_literal`,
  `bad_host`).

No redirects are followed and no proxy is used. Answers are read up to a
fixed size (64 KiB for control calls, 4 MiB and 5,000 entries for a
folder listing). A refusal is audited as `ocm.egress_refused` and reaches
the organization only as "could not reach".

A call that was made and failed is a warning in the server's log (target
`oxicloud::ocm`) with the partner's host and what went wrong, down to the
cause: a name that does not resolve, a closed port, a certificate that
did not verify and why. It never says what was asked for (an address
holds a share's id and file names). A certificate is the one cause an
administrator who adds a partner is told as such, because it is the one
the operator can put right here
([Setting up an OpenCloud partner](#setting-up-an-opencloud-partner)); a
listed partner whose certificate stops verifying says `unreachable` like
any other that cannot be asked.

How long a call may take:

| Call | Limit |
|---|---|
| Connecting | 5 s |
| A control call (discovery, an offer, an invitation, a listing) | 10 s in all |
| A download | no limit on the whole; given up after 30 s without a byte |
| An upload | no limit on the whole; given up after 30 s in which no byte could be passed on (the partner stopped reading, or the member's browser stopped sending), and after 2 min without the partner's answer once the last byte is sent |

An upload is as long as the file and the line make it. The 2 minutes are
for what the partner does with a file before it answers (hash, scan,
store).

A server on plain HTTP and port 80 (`OXICLOUD_BASE_URL=http://cloud.lan`,
the exception above) is the host `cloud.lan`, without a port: that is
what its addresses read back as, what it calls itself in what it sends,
and how a partner lists it.

## Secrets

Open Cloud Mesh hands a share over with a secret: whoever holds it may
read the share.

- **Secrets we issue** are 256 bits from the system's random source. The
  door looks a caller up by SHA-256, so only the hash is stored. A
  database dump does not open a share.
- **Secrets we are given** must be presented, so they are stored sealed:
  AES-256-GCM under the partner key, with the organization's id bound
  in, so a sealed value copied into another organization's row does not
  open.
- **The partner key** is `OXICLOUD_OCM_SECRET_KEY` (32 bytes, base64) or,
  when unset, a file `.ocm_key` created beside the storage with mode
  600. It is its own key and not derived from the session signing
  secret, which is replaced freely. **Back it up with the database:**
  without it every share received from a partner has to be sent again.
  Each sealed value carries the key's fingerprint, so a changed key is a
  named error (`ocm.secret_unreadable`) and not an unexplained failure.
  The file is a convenience for one server with a kept disk. **With more
  than one instance, or a storage directory that does not survive a
  redeploy, set the key explicitly.** It is deliberately not kept in the
  blob backend or the database: the backend may be a third party's, and
  a key stored beside what it seals protects nothing.
- **A key is made only when nothing is sealed yet.** The file lives
  beside the storage, and that directory is not always kept (a container
  without a volume, a database restored on another host, blobs in S3).
  So before the key is loaded the server asks the database which keys
  the stored secrets were sealed with (their fingerprints are the first
  bytes of each value):
  - no key and nothing sealed, the first start: the file is created, and
    a warning says so and says to back it up;
  - no key and sealed secrets: **the server does not start.** The message
    names the missing file, the fingerprint of the key that is wanted and
    `OXICLOUD_OCM_SECRET_KEY`. Put the key back. If it is lost for good,
    set a new one explicitly; the shares received so far then stay
    unusable until each partner sends them again;
  - a key that is not the one stored secrets were sealed with: the server
    starts (everything else works, and so do shares sealed with this
    key) and writes `ocm.secret_unreadable` at error level, with both
    fingerprints, at every start until it is put right. The same event
    is written when a member opens such a share.

  Two instances starting at once on one directory end up with one key:
  the second takes the file the first made.

No secret, invitation code or sealed value is written to a log.

## Limits and housekeeping

The control routes read at most 64 KiB (`413` beyond) and share one
budget of 300 requests a minute for each **calling party** of each
organization; beyond it the answer is `429` (`ocm.rate_limited`). A
calling party is a client address, with one exception. Organizations of
the same server call each other through this machine's own listener and
so all arrive from one address; by address they would be one caller, and
one organization's traffic (or one member repeating a request) would
shut another organization's door to all its neighbours. Such a call
therefore carries the calling organization's id and a token that is made
when the process starts, kept in memory and sent only to its own
listener (`X-OxiCloud-Ocm-From`, `X-OxiCloud-Ocm-Loop`); with the right
token the caller is counted as that organization, at these routes and at
the door's failure counter. A request that only claims an organization
is counted by its address. The minute is a fixed window from a caller's
first request, so a partner that calls all day gets a fresh budget every
minute.

A member may accept 10 invitations a minute
(`POST /api/partners/invites/accept`, then `429`): each attempt is a call
to the partner's server and counts against the organization's budget
there.

About once a minute, for each organization that has partners, a pass:

- retries proofs that are due (20 a pass, the longest due first) and
  deletes offers unproved after 15 minutes, with a line for each
  (`ocm.share_rejected` / `not_served_by_partner`);
- takes back a send that never finished (the process stopped between
  writing the grant and hearing from the partner): after 5 minutes the
  grant and its record are removed;
- removes share records whose grant is gone (once they are five minutes
  old, to keep clear of a send in progress), and grants whose record is
  gone;
- deletes expired invitations.

Proofs are the only part that calls a partner, and a partner's server
may answer slowly or not at all (a control call gives up after 10 s).
So the pass is bounded on every side:

- **organizations side by side**, 8 at a time, and none waited for longer
  than 50 seconds. They used to be walked one after another with no
  clock, so every organization waited behind the slowest partner of any
  of them;
- **the limit ends the waiting, not the work.** Each organization's pass
  is a task of its own. One that is not back after 50 seconds is named
  in a warning and finishes on its own, and no second pass is started
  for that organization while it runs. It used to be stopped where it
  stood, which could be between deleting rows and writing the line that
  says so;
- **proofs first, 5 at a time, none started after 30 seconds**; then the
  deletions, which are local and quick. A proof that has started is
  finished (its call gives up after 10 seconds): one that was cut off
  between the partner's yes and the member's notification made a share
  appear without a word;
- **work that was not done stays due.** A proof that was not reached
  keeps its place and is picked up by the next pass; one that failed is
  booked again with a growing gap; the deletions pick up whatever is
  still there;
- **an unusable partner is never called.** Offers of a partner that is
  suspended or past its end date are not due (`due_for_proof`), and
  `prove` checks again before the call. A removed partner has no offers
  left.

It writes `ocm.housekeeping` **whenever it removed rows**, with a count
for each kind (`undelivered_reverted` counts share records) and
`complete`. The deletions (unproved offers, and the five of the sweep)
are separate statements; when one fails the others still run, the line
says what was removed with `complete = false`, and a warning carries the
error. A pass that removed
grants and then hit an error used to leave no line at all. Revocation
does not wait for housekeeping: the door needs both the grant and the
record, on every request.

## Audit

| Event | When |
|---|---|
| `tenancy.partner_address_set`, `partner_added`, `partner_updated`, `partner_suspended`, `partner_resumed`, `partner_removed` | an administrator changed the list. `partner_removed` carries `grants_removed`, the number of grants its people held |
| `tenancy.partner_rejected` | the organization's own address could not be set (`address_not_registered`) or a partner could not be added. Before asking its server: `own_organization`, `too_many_partners`. From its answer: `partner_disabled`, `discovery_unusable`, `unexpected_status`, `old_protocol`, `no_invites`; and `already_listed`. When it could not be asked: `ip_literal`, `bad_host`, `port_not_443`, `non_public_address`, `certificate`, `unreachable`, `timeout`, `answer_too_large`. (`not_ocm` is not among them: it is what the list shows as `last_error` when a check of a listed partner got an answer that was no description) |
| `tenancy.partner_check_failed` | an administrator's check of a listed partner failed (`old_protocol`, `no_invites`, or why its server could not be asked, `certificate` among them) |
| `ocm.invite_created`, `ocm.invite_accepted` (`incoming` / `outgoing`) | invitations |
| `ocm.invite_rejected` | a step of an invitation exchange was refused. `act` says which: `create` (`partner_not_active`, `too_many_open`), `accept` (`partner_not_listed`, `refused_by_partner`, `unreadable_answer`, `person_switched_off`, `rate_limited`, …), `delete` (`not_found_for_caller`) by a member, with `caller_id`; `redeem` at the public door (`unknown_partner`, `unknown_token`, `person_switched_off`, …). `partner_id` and `host` name the partner once it is known |
| `ocm.contact_rejected` (`not_found_for_caller`) | a member tried to remove a contact that is not theirs |
| `ocm.remote_user_created` | a stand-in account was made |
| `ocm.share_sent`, `ocm.share_not_sent` | a share reached the partner, or was taken back because it did not (`refused_by_partner`, why its server could not be reached, …), or because the partner accepted it and it could not be recorded here (`not_recorded`) or had been removed meanwhile (`removed_while_sending`). Carries `share_id` |
| `grant.rejected` (`forbid_sharing`, `forbid_external_sharing` with `stage = partner_share`, `partner_not_a_contact`, `partner_role`, `partner_resource_kind`, `partner_not_active`, `partner_no_identity`, `partner_grant_shape`, `partner_grant_without_share`) | a share with a partner's person was refused |
| `ocm.share_received`, `ocm.share_rejected`, `ocm.share_accepted`, `ocm.share_declined` | what came in, and what the member did. An offer that was dropped says why: `too_many_unproved` (per recipient or per partner), `too_many_pending`, `id_already_used`, `secret_already_used`, …; and `not_served_by_partner`, once, when it is given up unproved (`attempts`: how often the partner was asked) |
| `partner_share.rejected` (`not_found_for_caller`, `partner_not_active`, `read_only`, `withdrawn`) | a member's use of a received share was refused. `read_only` and `withdrawn` are the partner's refusal of a write, passed on ([which of the two](#what-a-received-share-allows)); nothing is refused on this server's own copy of the permissions or the end date |
| `ocm.housekeeping` | a pass removed rows: how many of each kind, and `complete` (`false` when a statement of the pass failed) |
| `ocm.dav_rejected` (`unknown_share`, `bad_secret`, `no_secret`, `partner_not_active`, `account_not_active`, `no_live_grant`, `read_only`, `method_not_allowed`, `bad_path`, `file_move`, `root_move`, `outside_share`, `bad_address`, `lookup_failed`) | the door said no. `bad_address` is a request that names no share, `lookup_failed` one that could not be decided (`503`). `method_not_allowed` is what no share allows (`405`; `method` says what, `DELETE` being OpenCloud's usual one), `bad_path` a path that leaves the share or is none (`400`). `file_move`, `root_move` and `outside_share` are a `MOVE` of a shared file, of the shared folder itself, and to a destination that is not in the share. **Repeated `no_live_grant` lines for a share that was taken back are expected:** OpenCloud asks for it again every time its user lists what is shared with them (`unknown_share` once housekeeping has removed the record) |
| `grant.notify_skipped` (`partner_account`) | a member asked to mail somebody about a share whose recipient is a person at a partner. Nothing is sent: they have no mailbox here |
| `auth.login_rejected` (`ocm_user`), `auth.magic_link_send` (`ocm_user`) | someone tried to sign in to, or get a sign-in link for, a stand-in account |
| `user.promote_rejected`, `user.admin_mutation_rejected` (`ocm_user`) | an administrator tried to make a stand-in account a member, or to give it a password |
| `ocm.rate_limited` (`over_budget`) | a caller of the control routes was over its budget; `party` is its address, or `org:<id>` for another organization of this server |
| `ocm.egress_refused` | an outbound call was not made (`ip_literal`, `bad_host`, `port_not_443`, `non_public_address`, `own_organization`, …) |
| `ocm.secret_unreadable` (`other_key`, `unreadable`) | a sealed secret could not be opened: at a member's use of a share (`share_id`), or at start when stored secrets were sealed with another key than the one in use (`key_fingerprint`, `sealed_with`). Error level |

## Not covered by a test

What this page says is pinned by the suites named under *Where things
live*, except:

- **Anything only a real OpenCloud can show.** `tests/ocm/` is run by
  hand. The automated suites have OxiNimbus on both ends, and recorded
  OpenCloud documents in the unit tests of `ocm_wire.rs`.
- **Virus scan and a shared drive's own cap at the door.** They are the
  same upload functions `/webdav` calls, tested there; at the door the
  owner's own limit, the organization's quota, data protection and
  versions are.
- **One moment that needs a race:** the answer to an accepted
  invitation that is lost on the way.
- **Clocks:** the limits for connecting, for a control call and for a
  download that falls silent (the upload's are tested), the once-a-minute
  rhythm, and the growing gaps between proofs. That a pass outlives its
  50 seconds, and that no proof starts after 30, is tested on the two
  functions that do it, with shorter times.
- **The refusal to start with sign-in turned off,** and that proxy
  settings in the environment are ignored for partner calls.

## What is not there

- **Nextcloud partners** ([Which servers](#which-servers)).
- **Signed requests** (RFC 9421) and token exchange. OpenCloud 9.1
  does neither; the allow-list, invitations and the proof call are what
  stands in for them.
- **Groups, resharing, calendars and contacts.** A share is one item to
  one person.
- **Deleting through a share**, in either direction.
- **The texts in other languages.** The pages, dialogs and notices of
  partner sharing are in English in every language of the web app; the
  other 15 locale files do not have these keys yet.
- **Received shares in the sync clients.** They are reached through the
  web app; they are not part of `/webdav` or the Nextcloud API.
- **Opening a partner's file in a viewer or editor.** It is downloaded.
- **Notifications to partners.** A withdrawal takes effect at the door;
  the other side learns of it when it next asks.
- **Network rules.** An organization's network rules
  ([Network Rules](network-rules.md)) apply to its people. The doors a
  partner's server calls are not gated by them: the caller is a server
  at an address this organization approved by name, not a person on a
  network.
