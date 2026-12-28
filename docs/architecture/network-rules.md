# Network Rules

An organization can limit where its people connect from. Its
administrators list the address ranges they trust (an office, a VPN) and
choose which doors those ranges guard: signing in, the web app and API,
sync clients, the admin API, and public-link visitors and guests. A
request on a guarded door from anywhere else is refused before it does
anything.

It is off until an organization turns it on. Once on, it fails closed: an
address the server cannot read, a server that cannot tell clients apart,
and rules that cannot be loaded all refuse.

The decision is `CompiledNetworkRules::admit`
(`src/domain/entities/network_rules.rs`), loaded, cached and audited by
`NetworkRulesService` (`src/application/services/network_rules_service.rs`,
module doc), and asked by the request gates in
`src/interfaces/middleware/network_rules.rs` (module doc). The plan is
`docs/plan/m3-content-protection.md` § E.

OpenCloud v9.1.1 has no address rules of its own, so there are no upstream
defaults to match; the defaults below are ours.

## The client's address

Everything here depends on knowing who is calling, and behind a reverse
proxy the connection comes from the proxy. The server reads the client's
address in `trusted_proxy::client_addr`
(`src/interfaces/middleware/trusted_proxy.rs`, module doc), and the login
lockout, rate limits, audit lines and session records all use the same
function.

- With no trusted proxy configured (`OXICLOUD_TRUST_PROXY_CIDR` unset), the
  client is the connection. Headers are ignored.
- When the connection comes from a trusted proxy, `X-Forwarded-For` is
  read **from the right**: each proxy appends the address it saw, so the
  last entries are written by the proxies and only the first ones by the
  client. The client is the rightmost entry that is not itself a trusted
  proxy. If every entry is a trusted proxy, the leftmost is taken.
- `X-Real-IP` is read only when there is no `X-Forwarded-For`. Several
  `X-Forwarded-For` lines are read as one list. Ports and IPv6 brackets
  are accepted; IPv4-mapped IPv6 addresses are read as IPv4.
- An entry that is not an address (`unknown`, a host name, non-ASCII
  bytes) makes the address unreadable. On a guarded door that refuses.

Until this phase the server took the **leftmost** entry. Behind a proxy
that appends (nginx's `$proxy_add_x_forwarded_for`, the usual setting and
the one in this repository's deployment guide), the leftmost entry is
whatever the client sent, so a client could name any address it liked:
past the login lockout and the per-address rate limits, into other
people's audit lines, and past any address rule. Proxies that replace the
header (Traefik, Caddy) were not affected. The regression pins are
`a_client_cannot_name_its_own_address_through_an_appending_proxy` in
`trusted_proxy.rs` and § 4 of `tests/api/network_rules_enforced.hurl`.

**Trusting everyone.** `OXICLOUD_TRUST_PROXY_CIDR=0.0.0.0/0` (or the
deprecated `OXICLOUD_TRUST_PROXY_HEADERS`) makes every hop a trusted proxy,
so the client can again name its own address. The server warns at startup
(`config.proxy_trusts_everyone`) and refuses to switch network rules on
(409); rules that are already on refuse every guarded request
(`network.denied`, reason `proxy_trusts_everyone`) rather than believe the
header. List only your proxies' own addresses.

## The rules

Per organization, `GET`/`PUT /api/admin/tenant/network`, any administrator
of the organization. The whole document is sent on every change and the
body is closed (an unknown field is refused):

```json
{
  "enabled": true,
  "allowed": [
    { "cidr": "203.0.113.0/24", "label": "Office" },
    { "cidr": "2001:db8:10::/48", "label": "VPN" }
  ],
  "restrict": ["sign_in", "sync", "admin"]
}
```

| Door | What it covers |
|---|---|
| `sign_in` | Every door that hands out a session or an app password: password, OPAQUE, OIDC, magic link, device flow, first-run setup, Nextcloud login flow v2 and `getapppassword` |
| `web` | A member's REST calls (`/api/...` with a session, app password or token) |
| `sync` | WebDAV, the Nextcloud API (`/remote.php`, `/ocs`, `/status.php`, `/index.php`), CalDAV, CardDAV and their `.well-known` addresses |
| `admin` | REST operations that need an administrator (`/api/admin/...` and the like), on top of `web` |
| `guests` | Public-link visitors (`/api/s/...`, `/public.php`) and external users' REST calls |

A door not listed is open from anywhere. The response adds what the
administrator needs before switching on: `enforced` (the server's
off-switch below), `client_addresses_verifiable` (false when the server
trusts every proxy) and `your_address` (the address this request came
from, as the server reads it).

A change is refused when:

| Refusal | Status |
|---|---|
| a range does not parse, or has bits set past the prefix (`10.0.0.5/8`: did you mean `/32` or `10.0.0.0/8`?) | 400 |
| a door is listed twice; more than 256 ranges; a label over 100 characters | 400 |
| switched on with no range, or no door | 400 |
| switched on while the server trusts every proxy | 409 |
| it would refuse the administrator's own address on `sign_in`, `web` or `admin` | 409 |

So an administrator can guard `sync` from home, but cannot guard the web
app from outside the office they are listing. Every change bumps
`version`.

## Where it is enforced

Two kinds of door are known at two different moments, so there are two
gates, both asking `NetworkRulesService::admit`:

1. **By path, before any credential is read** (`network_rules_layer`, in
   `main.rs` inside the tenant binding and the request span): `sign_in`,
   `sync` and the visitor half of `guests`. A refused sign-in never reaches
   the password check, so a guarded sign-in from outside learns nothing
   about the account; a wrong password and an unknown account get the same
   403.
2. **By caller, once the policy gate knows who is calling**
   (`check_caller`, from `policy_gate_layer`, REST operations only): a
   member's call is `web`, plus `admin` when the operation's policy needs
   an administrator; an external user's or a share visitor's call is
   `guests`. The same `/api/files/{id}` is a member's web call and a
   visitor's guest call, so this cannot be decided by path.

The live-updates socket (`/api/rt/ws`) authenticates itself outside the
policy gate, so it calls `check_socket_upgrade` after its own
authentication, with the caller's kind read live.

An [AI app](ai-connector.md) calls `/mcp` and, for its tokens,
`/oauth/token`, with a credential neither gate knows. `AiConnectorService`
asks for itself, on every call and with the app's own address: it has to
satisfy the rules for `web` and for `sync` both, unless the organization
chose that its AI apps may come from anywhere. `/oauth/authorize`, where the
person's browser starts, is `sign_in`.

Not gated, on purpose:

| Door | Why |
|---|---|
| The web app's static files | no data |
| `/oauth/register`, `/oauth/revoke`, `/.well-known/oauth-*` | hand out no access and no data; the first stores nothing, the second only ends a connection |
| `/wopi/*` | called by the office server, not the person; its token comes from the gated `/api/wopi/editor-url` |
| `/api/auth/refresh` | only renews a session; every call made with it is gated |
| The OIDC back-channel logout | called by the identity provider |
| `/.well-known/ocm`, `/ocm-provider`, `/ocm/*` | called by a partner organization's server, at an address this organization's administrator approved by name; the share's secret, the partner list and the proof call decide. See [partner sharing](partner-sharing.md) |
| Health, readiness, metrics | operators' probes |

Refusals: `403` with `error_type: NetworkNotAllowed` on `/api`, plain text
on the other doors (DAV clients show it). Rules that cannot be loaded:
`503 NetworkRulesUnavailable` with `Retry-After: 30`. Neither says which
ranges are allowed.

## Caching and several instances

The rules in force are cached per organization for 15 s in each process
(one map lookup per gated request; off costs the same). The process that
changed them sees the change at once; other instances within 15 s.

## Getting back in

A lockout the API cannot prevent: the administrator's address changes
after the rules are set. The operator starts the server with
`OXICLOUD_NETWORK_RULES_ENFORCE=false`: the rules are kept, nothing is
refused, startup logs `config.network_rules_not_enforced` loudly, and the
API reports `enforced: false`. An administrator fixes the rules and the
operator removes the setting.

## Audit

| Event | Reason / fields |
|---|---|
| `network.denied` | `address_not_allowed`, `address_unknown`, `proxy_trusts_everyone`, `rules_unavailable`, `no_tenant_in_scope`; `tenant_id`, `doors`, `caller_id` when known |
| `tenancy.network_rules_set` | `caller_id`, `tenant_id`, `enabled`, `version`, `ranges`, `restrict` |
| `tenancy.network_rules_rejected` | `invalid_range`, `duplicate_door`, `too_many_ranges`, `label_too_long`, `no_ranges`, `nothing_restricted`, `would_lock_out_caller`, `proxy_trusts_everyone` |
| `config.proxy_trusts_everyone` | startup warning |
| `config.network_rules_not_enforced` | startup warning |

The client's address is on every line through the request span.

## Multiple organizations

The rules are a row of the organization (`auth.tenant_network_rules`,
under row-level security), so one organization's rules never refuse
another's people. Both gates run inside the tenant binding, so a sign-in
on an organization's hostname is judged by that organization's rules.
Details: [Multi-Tenancy](/architecture/multi-tenancy) § Network rules.

## Known limits

- Addresses only. No countries, device checks or time windows.
- A request from inside a guarded range is trusted as far as the address
  goes; the rules add to sign-in, they do not replace it.
- A session made inside keeps working outside only on doors that are not
  guarded; on a guarded door it is refused like any other request.
- WOPI's protocol door is not gated (see above); the editor URL that
  starts a session is.
- Up to 15 s on other instances after a change.

## Tests

- Unit: ranges, doors and the decision (`network_rules.rs`); the
  right-to-left reading (`trusted_proxy.rs`); the service's refusals,
  lockout check and caching (`network_rules_service.rs`); door mapping
  (`middleware/network_rules.rs`). Integration: the store round trip and
  version (`network_rules_pg_repository.rs`).
- `tests/api/network_rules.hurl` (main pass, every address trusted): off
  by default, administrators only, switching on refused with the reason,
  validation.
- `tests/api/network_rules_enforced.hurl` (its own pass, loopback trusted):
  lockout protection, every door refused outside and admitted inside, the
  right-to-left pins, admin-only rules, off again.
- `tests/multitenant/98_network_rules.hurl`: one organization's rules
  refuse its own sync clients and nobody else's.
