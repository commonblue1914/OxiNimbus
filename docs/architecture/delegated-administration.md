# Organizational Units and Delegated Administration

An organization (a tenant) can arrange its people in a tree of
**organizational units**, and appoint **unit administrators**: people who
manage the accounts, groups and sub-units of their unit and of everything
below it, and nothing else. The organization's own administrators (role
`admin` or `owner`) manage every unit, as before.

A unit administrator is a plain user with an assignment. The assignment
gives them administration, never files: nothing in this feature grants
anyone access to a file.

OpenCloud has no equivalent (its roles are Admin, Space Admin, User and
User Light, all instance-wide); Nextcloud's group administrators are the
nearest relative. Where they differ from what is described here, see
[What a unit administrator cannot do](#what-a-unit-administrator-cannot-do).

Where things live:

| What | Where |
|---|---|
| Tables | `migrations/20261227000000_org_units.sql`, `20270106000000_org_unit_confirmations.sql` |
| The rules, as pure functions with tests | `src/application/services/org_unit_rules.rs` |
| Every decision (the grant layer) | `src/application/services/org_unit_service.rs` |
| Store | `src/infrastructure/repositories/pg/org_unit_pg_repository.rs` |
| REST | `src/interfaces/api/handlers/org_unit_handler.rs` (`/api/org-units`), `subject_group_handler.rs` (`/api/groups`) |
| Web | `frontend/src/routes/organization/` |
| Pins | `tests/api/org_units.hurl`, `tests/multitenant/82_org_units.hurl`, `tests/api/external_users.hurl` § 11n-bis |

## The model

```
auth.org_units          a unit: name, optional parent, storage default and cap
auth.org_unit_users     which unit a person is in        (at most one)
auth.org_unit_groups    which unit a group belongs to    (at most one)
auth.org_unit_admins    who administers which unit       (any number)
auth.org_unit_unconfirmed_users   accounts waiting for confirmation
```

- A person is in **at most one** unit; a person in none is *unassigned*
  and only the organization's administrators see them.
- A group belongs to at most one unit; a group in none is
  *organization-wide* and only the organization's administrators manage
  it.
- Being *in* a unit and *administering* one are separate rows. An
  administrator of Sales is usually placed in Sales, but need not be.
- Sibling names are unique without regard to case; a tree is at most 12
  levels deep (`MAX_UNIT_DEPTH`).
- Every table is tenant-scoped under row-level security, with composite
  foreign keys, so a unit, its people, its groups and its administrators
  are always one organization's. See
  [Multi-Tenancy](multi-tenancy.md#organizational-units-and-groups-m4).

Units are deliberately separate from groups and from shared drives.
A group is something files are shared *with*; a unit is something
accounts are administered *in*. Making one do both would turn every
administrative reshuffle into a change of file access. Likewise, a
shared drive's managers (its `Manage` grants) are not unit
administrators and unit administrators get no drive role.

## Authority

Worked out from the database on **every request**, with no cache, so
removing an assignment takes effect on the administrator's next request
(`OrgUnitService::authority`):

| Caller | Authority |
|---|---|
| Role `admin` or `owner`, internal | every unit, unassigned people, organization-wide groups |
| Internal user with at least one assignment | the assigned units (their *roots*) and everything below |
| Anyone else, and every external (guest) user | none: `403`, audit `org_unit.denied` |

Vocabulary used by the rules: a unit's **path** is the unit, then its
parent, up to a top-level unit. A unit is **within reach** when its path
meets one of the caller's roots. It is **strictly below** when a root is
one of its *ancestors*.

### Units

| A unit administrator may… | on |
|---|---|
| see, rename, describe, set the default storage | any unit within reach, their own included |
| create a sub-unit | under any unit within reach |
| set the storage cap, appoint and remove administrators, move, delete | units **strictly below** their own only |

Their own unit is managed from above. They cannot lift its cap, appoint
a peer, move it or delete it: nobody widens their own circle. A
top-level unit is created, and a unit made top-level, only by the
organization's administrators.

A unit can move only to a parent within the mover's reach, so a move
never takes anything out of, or brings anything into, an administrator's
reach. The cycle and depth checks run in the same transaction as the
write, under a per-organization lock (`OrgUnitPgRepository::move_unit`).
Only an empty unit can be deleted (`409` otherwise): no people, groups
or sub-units. Its administrator assignments go with it.

### People

`decide_user_action` refuses, in this order:

| Target | Answer | `reason` |
|---|---|---|
| the caller themselves | 403 | `self_target` |
| unassigned, or in a unit outside reach | **404** | `outside_subtree` |
| role `admin` or `owner` | 403 | `target_is_admin` |
| external (guest) | 403 | `target_is_external` |
| administers a unit that is not strictly below the caller's | 403 | `target_is_peer_admin` |

Outside reach reads exactly like an account that does not exist.
Visibility is checked before rank, so that holds whatever the account's
role. The last rule is what stops one unit administrator from switching
off, signing out or shrinking a peer.

On people they may manage, a unit administrator can:

- **move** them between units within reach (never to "no unit");
- **turn the account off and on** — see below;
- **set storage**, within the cap in force;
- **sign them out** of every browser and device (sessions revoked and the
  token cutoff stamped, so access tokens stop on the next request);
- **create** a regular, internal account in a unit within reach, which an
  organization administrator then [confirms](#confirming-new-accounts).

Organization administrators doing the same things through
`/api/org-units` go through the same gates as in the admin panel
(`AuthApplicationService::require_can_modify`, rank).

### How the account actions are gated

`AuthApplicationService` gates account changes on rank
(`caller.role.outranks(target.role)`), which a unit administrator — a
plain user — never passes. Rather than teach that gate about units,
`OrgUnitService` decides, then hands over a **grant**:
`DelegatedUserGrant` / `DelegatedCreateGrant`. Their fields are private
to `org_unit_service.rs`, so no other module can make one, and the
`*_delegated` methods on `AuthApplicationService` accept nothing else.
The proof that the check ran is a value the compiler tracks.

### What a unit administrator cannot do

- **Read anyone's files.** Administration and file access are separate;
  `tests/api/org_units.hurl` § 10 pins a unit administrator getting 404
  on a file of someone they manage.
- **Take custody of files.** Turning an account off hands its files to a
  successor ([Owner Departure](owner-departure.md)). In the admin panel
  the successor defaults to the acting administrator. A unit
  administrator must **name** one: someone else, within their reach.
  Never themselves, never by default.
- **Set the password of an account they create.** The delegated create
  refuses one and stores none (`create_user_gated`,
  `auth_application_service.rs`); see
  [Inviting the person](#inviting-the-person). A forced password change at
  next sign-in would not do, because the administrator would still know
  the first password.
- **Vouch for an account they created.** It waits for an organization
  administrator; see
  [Confirming new accounts](#confirming-new-accounts).
- **Reset passwords or delete accounts.** Organization administrators
  only. Both are a route to the person's files or an irreversible loss,
  and Nextcloud's group administrators having them is the part of that
  model not copied. The switch point, if this is revisited, is
  `OrgUnitService`: add a method that checks `reach_user` and mint a
  grant for a new `*_delegated` method, as the others do.
- **Act upward or sideways**: on themselves, on the organization's
  administrators, on guests, on a peer or superior unit administrator, on
  anything outside their units.
- **Add themselves to a group**, since membership can carry file access.

### Confirming new accounts

A unit administrator types the name and the address of an account they
create, and the server cannot tell whose address it is. So the account
starts *unconfirmed* (a row in `auth.org_unit_unconfirmed_users`), however
it will sign in, and only an organization administrator can confirm it
(`POST /api/org-units/users/{id}/confirm`, or **Confirm account** on the
organization page). They should check that the person and the address are
real: that check is the whole point.

Meanwhile the person can sign in and use their own files. What waits is
any standing a unit administrator could give them that carries access to
other people's files (`403`, audit reason `target_not_confirmed`):

- membership of a group;
- custody of the files of an account being turned off;
- a unit to administer.

An organization administrator is not held back by it. Every new delegated
action of that kind must call `OrgUnitService::require_confirmed`.

Moving someone, or taking them out of their unit, does not confirm them.
On upgrade, everyone whose unit was last set by someone who is not an
organization administrator starts unconfirmed, because who created an
account was not recorded before. Group memberships they already have are
left alone, so an organization administrator should look through the
unconfirmed accounts once after upgrading.

### Inviting the person

When a unit administrator creates an account, the person is emailed a
sign-in link (`MagicLinkInviteService::issue_account_invitation`). It
works once and lasts `OXICLOUD_MAGIC_LINK_INVITE_TTL_HOURS`; after that
they ask for a new link on the sign-in page. Signed in from such a link,
they can set a first password on their profile page: `change_password`
accepts an account without a password only from a session that an emailed
link opened (audit `auth.first_password_rejected` otherwise).

The answer to the create says what happened to the email (`invitation`:
`sent`, `failed`, `unavailable` or `not_needed`), and the page shows it.
It is `unavailable` without SMTP or without `magic_link` in
`OXICLOUD_AUTH_METHODS`; an organization administrator then sets the first
password. An account invited for single sign-on (`sso_pending`) gets no
email.

## Storage limits inherit

A unit may set a **default** (what a new person gets when the creator
names no amount) and a **cap** (the most a unit administrator may give
anyone in the unit). `effective_limits` walks the path:

- the default in force is the **nearest** one set;
- the cap in force is the **smallest** one set anywhere on the path;
- a default above the cap in force is lowered to it.

A unit administrator's amounts are checked against the cap in force for
the person's unit (`check_delegated_quota`); "unlimited" (`0`) is refused
while any cap is in force. A cap is set from above, and a unit
administrator cannot set one higher than the cap in force above the
unit. Organization administrators are not bound by unit caps; the
tenant's own quota ([Storage Quotas](storage-quotas.md)) binds everyone
as before.

Changing a cap does not shrink anyone's existing storage. It limits
what a unit administrator can set from then on.

## Groups

Group management (`/api/groups`) used to require the admin role. It now
goes through `OrgUnitService` too:

- an organization administrator manages every group, and may attach one
  to a unit or make it organization-wide (`PUT /api/groups/{id}/org-unit`);
- a unit administrator lists, creates, renames, deletes and changes the
  members of groups **attached to units within reach**. A group they
  create must name one of their units. Any other group is 404;
- they add only people they may manage (so never themselves) and only
  groups they manage; they remove the same, plus themselves.

`GET /api/groups/search`, the share picker's lookup, is unchanged.

The refusal for a caller who administers nothing keeps the audit event
the old gate wrote (`authz.admin_denied`, `reason = "not_admin"`), so
log filters keyed on it still match.

## Gate, scope, grant

Following [Authorization Axes](authorization-axes.md):

- **Gate and scope**, declared on the routes: `/api/org-units` and the
  group-management routes require an **internal** user
  (`MinRole::Internal`) and the `admin` area (`Scope::Admin`). Not the
  admin *role*: a unit administrator does not have it. The `admin` area
  is what keeps app passwords out, exactly as on `/api/admin`.
- **Grant**, in the service: which unit, which person, which group.

Creating a top-level unit has no parent to check a grant on; its rule
("organization administrators only") is in `OrgUnitService::create_unit`
and pinned, with an allowed caller succeeding, in
`tests/api/external_users.hurl`.

## Audit

Every refusal writes `org_unit.denied` with a stable `reason`, the
`action`, `caller_id`, `acting_as` (`tenant_admin` / `unit_admin`) and
the target. Changes write:

`org_unit.created`, `.updated`, `.moved`, `.deleted`, `.admin_added`,
`.admin_removed`, `.user_created`, `.user_moved`, `.user_deactivated`,
`.user_reactivated`, `.user_quota_changed`, `.user_signed_out`,
`.group_moved`, and `.user_placement_failed` (an account was created but
could not be placed; an organization administrator must place it).

Moves carry both ends (`from_parent`/`to_parent`, `from_unit`/`to_unit`).
The account and group services keep writing their own events
(`user.created`, `group.member_added`, …) alongside.

## Not built

- Per-unit settings beyond storage (link policy, data-protection policy,
  network rules stay per organization).
- A person in several units, or a group in several.
- Unit administrators resetting passwords or deleting accounts (above).
- Bulk moves, and importing a tree from a directory (LDAP, SCIM).
