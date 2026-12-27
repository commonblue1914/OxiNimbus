# Office Editing (WOPI)

People open documents, spreadsheets and presentations in the browser and
work on them together. OxiNimbus keeps the files, the rights and the
versions; the editor is a separate server you add, **Collabora Online** or
**ONLYOFFICE Docs**, or both. They talk over WOPI, so another editor that
speaks it can work too.

What happens to a document while it is open, and what was tested, is in
[Office Editors](/architecture/office-editors).

## Which editor

| | Collabora Online (CODE) | ONLYOFFICE Docs |
|---|---|---|
| Best with | OpenDocument (`.odt`, `.ods`, `.odp`) | Microsoft formats (`.docx`, `.xlsx`, `.pptx`) |
| Old formats (`.doc`, `.ppt`) | edits them | shows them, edits a converted copy |
| Comments in the file | kept in every format | kept in Microsoft formats and `.ods`; **lost in `.odt`, `.odp` and `.xls`** |
| Reaches OxiNimbus | on every save, and on its own while people type | when the last person has closed the document, and every five minutes until then ([below](#updates-and-restarts)) |
| Needed for [view-only Office files](/architecture/secure-view) | yes | does not help |
| Memory with nothing open | about 0.5 GB | about 0.7 GB |
| Licence | MPL-2.0 | AGPL-3.0; its makers recommend the free edition for up to 20 people at a time |

If in doubt, take Collabora. With both, people get the other one under
"Open with".

## Set up with Compose

Works the same with `podman compose` and `docker compose`. On a Linux server
with Quadlet, follow [deploy/podman](https://github.com/commonblue1914/OxiNimbus/tree/main/deploy/podman#add-ons)
instead; the settings are the same.

### Collabora Online

1. Make the key it signs its requests with, next to `docker-compose.yml`:

   ```bash
   openssl genrsa -traditional -out collabora_proof_key 2048
   chmod 644 collabora_proof_key     # the container reads it as another user
   ```

2. Add to `.env`:

   ```bash
   # The address people open OxiNimbus at. The editor sends them back to it.
   OXICLOUD_BASE_URL=http://localhost:8086
   OXICLOUD_WOPI_ENABLED=true
   OXICLOUD_WOPI_EDITORS=collabora
   # Where OxiNimbus finds the editor.
   OXICLOUD_WOPI_EDITOR_collabora_DISCOVERY_URL=http://collabora:9980/hosting/discovery
   # Where people's browsers find it.
   OXICLOUD_WOPI_EDITOR_collabora_PUBLIC_URL=http://localhost:9980
   # Where the editor finds OxiNimbus.
   OXICLOUD_WOPI_EDITOR_collabora_CALLBACK_URL=http://oxicloud:8086
   ```

3. Start it:

   ```bash
   podman compose --profile collabora up -d
   ```

### ONLYOFFICE Docs

It makes its signing key itself. Add to `.env`:

```bash
OXICLOUD_BASE_URL=http://localhost:8086
OXICLOUD_WOPI_ENABLED=true
OXICLOUD_WOPI_EDITORS=onlyoffice
OXICLOUD_WOPI_EDITOR_onlyoffice_DISCOVERY_URL=http://onlyoffice/hosting/discovery
OXICLOUD_WOPI_EDITOR_onlyoffice_PUBLIC_URL=http://localhost:9981
OXICLOUD_WOPI_EDITOR_onlyoffice_CALLBACK_URL=http://oxicloud:8086
```

```bash
podman compose --profile onlyoffice up -d
```

For both editors, set `OXICLOUD_WOPI_EDITORS=collabora,onlyoffice`, keep both
groups of lines and start both profiles. The first in the list is the
default until an organization picks another.

### Turn it on for the organization

Open **Admin › Drive Policies › Office editing**. The card shows each editor
and whether it answers. There an administrator switches Office editing on or
off, picks which editors people may use, the default one, and whether "New
document" makes OpenDocument or Microsoft files.

On a server with one organization it is on as soon as an editor is set up.
On a [server shared by several](/architecture/multi-tenancy) it starts off,
and each organization's administrators switch it on for themselves. Tell
Collabora every address OxiNimbus is opened at there: browsers show it
nowhere else, and leave the frame empty. For the Compose file, in `.env`:

```bash
# Besides OXICLOUD_BASE_URL. Spaces between several.
COLLABORA_FRAME_ANCESTORS=https://b.example.com https://*.example.org
```

In the Quadlet unit they go behind the first one in the `Exec=` line, in the
Helm chart into `wopi.collabora.frameAncestors`. ONLYOFFICE needs nothing.

## On a server with a domain

People's browsers load the editor directly, so it needs a host name and
HTTPS like OxiNimbus itself. With OxiNimbus at `cloud.example.com`:

```caddy
cloud.example.com {
	reverse_proxy 127.0.0.1:8086
}
office.example.com {
	reverse_proxy 127.0.0.1:9980
}
```

```bash
# .env
OXICLOUD_BASE_URL=https://cloud.example.com
OXICLOUD_WOPI_EDITOR_collabora_PUBLIC_URL=https://office.example.com
COLLABORA_BEHIND_HTTPS=true
```

- Publish the editor's port on this machine only: in a
  `docker-compose.override.yml`, `ports: !override ["127.0.0.1:9980:9980"]`.
- The proxy has to pass WebSockets and `X-Forwarded-Proto` and
  `X-Forwarded-Host`. Caddy and Traefik do by themselves; for nginx see the
  [deployment guide](/config/deployment#reverse-proxy-subpath-deployments).
- `COLLABORA_BEHIND_HTTPS` and `OXICLOUD_BASE_URL` are also read by the
  `collabora` service: they tell it to answer with `https` addresses and
  which page it may be shown in. In the Quadlet unit they are written in the
  `Exec=` line.
- `CALLBACK_URL` stays `http://oxicloud:8086`: the editor calls OxiNimbus on
  the internal network. If the editor runs elsewhere, leave it out; the
  editor then uses the address people use, and Collabora's `aliasgroup1` or
  ONLYOFFICE's `IP_FILTER_RULES` has to name that address.
- With `OXICLOUD_BASE_PATH`, every address of OxiNimbus here ends in that
  path, `CALLBACK_URL` too: `http://oxicloud:8086/files`. Collabora also
  needs the one people use without it, or browsers leave the frame empty:
  `COLLABORA_FRAME_ANCESTORS=https://cloud.example.com`.

## Settings

| Variable | Default | What it is |
|---|---|---|
| `OXICLOUD_WOPI_ENABLED` | `false` | Office editing on this server |
| `OXICLOUD_WOPI_EDITORS` | — | Names for the editors you approve, separated by commas: lowercase letters, digits, `_` |
| `OXICLOUD_WOPI_EDITOR_<name>_DISCOVERY_URL` | — | Required for each: its discovery document, as OxiNimbus reaches it |
| `OXICLOUD_WOPI_EDITOR_<name>_PUBLIC_URL` | what the discovery document says | The editor as browsers reach it |
| `OXICLOUD_WOPI_EDITOR_<name>_CALLBACK_URL` | `OXICLOUD_WOPI_BASE_URL` | OxiNimbus as this editor reaches it |
| `OXICLOUD_WOPI_EDITOR_<name>_NAME` | the product's name | What people see under "Open with" |
| `OXICLOUD_WOPI_EDITOR_<name>_TYPE` | recognised by itself | `collabora`, `onlyoffice` or `other` |
| `OXICLOUD_WOPI_EDITOR_<name>_PROOF` | `auto` | [Signatures](#signatures): `auto`, `required` or `off` |
| `OXICLOUD_WOPI_DISCOVERY_URL` | — | One editor, without a name. Instead of `OXICLOUD_WOPI_EDITORS`, not with it |
| `OXICLOUD_WOPI_BASE_URL` | the address people use | OxiNimbus as editors reach it |
| `OXICLOUD_WOPI_PUBLIC_BASE_URL` | `OXICLOUD_BASE_URL` | OxiNimbus as browsers reach it, if that differs |
| `OXICLOUD_WOPI_SECRET` | the JWT secret | Key the access tokens are signed with |
| `OXICLOUD_WOPI_TOKEN_TTL_SECS` | `86400` | How long an editor may work on a document it was given |
| `OXICLOUD_WOPI_LOCK_TTL_SECS` | `1800` | How long a document stays reserved after the editor's last sign of life |

A mistake in the editors' settings stops the server at start-up and says
which line to correct. In the [TOML file](/config/toml) an editor is a table:

```toml
[integrations.wopi]
enabled = true
editors = ["collabora", "onlyoffice"]

[integrations.wopi.editor.collabora]
discovery_url = "http://collabora:9980/hosting/discovery"
public_url = "https://office.example.com"
callback_url = "http://oxicloud:8086"
```

### Upgrading from one editor

`OXICLOUD_WOPI_DISCOVERY_URL` keeps working as it was. To know:

- Documents that are open during the upgrade can still be saved. Without
  `OXICLOUD_BASE_URL` the server log now asks for it.
- Give Collabora a signing key (above) when you can. Without one it keeps
  working, and the server log and the admin card say that it does not sign.
- To add a second editor, move the address to
  `OXICLOUD_WOPI_EDITOR_<name>_DISCOVERY_URL` and remove the old line. Close
  open documents first: they belong to the editor called `default` until
  they are closed.
- Helm: `wopi.collabora.extraParams` is now `extraArgs`, a list with one
  option per entry. The chart stops when the old one is still set.

## Signatures

An editor proves with a signature that a request is its own (WOPI proof
keys). Without it, a token copied out of someone's browser would do for 24
hours what that person may do with that one document.

- `auto` checks every request once the editor publishes a key, and warns
  when it publishes none.
- `required` refuses an editor that does not sign. Use it once yours does.
- `off` never checks. Only for an editor whose signatures are wrong.

After a change of the key, OxiNimbus reads the new one by itself.

## Updates and restarts

Stop an editor normally and nothing is lost: both hand in every open
document first, and the Compose file and the units give them two minutes for
it. Don't kill the container, and stop an editor before the server, which has
to be there to take the documents. systemd does that by itself, and Compose
when it is told the profile, as with `up`:

```bash
podman compose --profile collabora down
```

If an editor crashes, what it had not handed in yet is gone: the last five
minutes at most.

ONLYOFFICE is safe in that way only when it is started as the Compose file
and the units do it, with `deploy/onlyoffice/start.sh`. **If you run it
another way, mount that folder as `/oxinimbus` and start it with the script
too** (entry point `/bin/bash`, argument `/oxinimbus/start.sh`). Started by
its image alone, version 10.0.0.1 loses work twice over:

- It lets people in within seconds and restarts its document service a
  minute or two later, once its fonts are ready. What they typed by then is
  gone. With the script the fonts come first, so it answers only after that
  minute or two.
- It hands a document in only after everybody has left. A crash before that
  loses all they did since opening it.

## When it does not work

| What you see | Usual reason |
|---|---|
| No "Edit" on Office files | Office editing is off for the organization, or the admin card says the editor does not answer |
| "The editor hasn't started yet" over every document, although it works | `OXICLOUD_BASE_URL` is missing or not the address you opened OxiNimbus at. Renaming, "Save as" and closing from inside the editor don't work then either |
| "The editor hasn't started yet", and "Try Again" helps | ONLYOFFICE 10.0.0 does that now and then ([known](/architecture/office-editors#known-limits)) |
| "Refused to connect" or an empty frame | `PUBLIC_URL` is not an address the browser reaches, or the editor may not be shown in this page (Collabora: `OXICLOUD_BASE_URL` and `COLLABORA_FRAME_ANCESTORS` when it was started) |
| Mixed-content error in the browser | OxiNimbus on HTTPS and `PUBLIC_URL` on `http://` |
| Collabora: "Unauthorized WOPI host" | `aliasgroup1` does not name the address in `CALLBACK_URL` |
| Collabora: the document never appears, WebSocket error | `COLLABORA_BEHIND_HTTPS` is not `true` behind HTTPS, or the proxy does not pass WebSockets |
| ONLYOFFICE: "Download failed" or a blank page | `IP_FILTER_RULES` does not name the host in `CALLBACK_URL`, or `ALLOW_PRIVATE_IP_ADDRESS` is missing |
| Error 500 in the editor and `wopi.request_refused` in the audit log | The signature does not match: a proxy between the editor and OxiNimbus changes the address |
| `423 Locked` on an upload or over WebDAV | Someone has the document open in an editor |
| View-only Office files: "can't be shown" | No Collabora, or it does not answer |

The server log names each editor at start-up (`Office editor approved`), says
when it answered for the first time (`Office editor answered`), and why its
discovery document could not be read.

## The protocol

For writing or testing an editor. The editor passes its token as
`?access_token=`; no other sign-in is involved.

| Method | Path | Operation |
|---|---|---|
| `GET` | `/wopi/files/{id}` | CheckFileInfo |
| `GET` | `/wopi/files/{id}/contents` | GetFile |
| `POST` | `/wopi/files/{id}/contents` | PutFile |
| `POST` | `/wopi/files/{id}` | by `X-WOPI-Override`: `LOCK`, `UNLOCK`, `REFRESH_LOCK`, `GET_LOCK`, `PUT_RELATIVE`, `RENAME_FILE` |

`{id}` ends in `-view` for someone who may only read. Other operations,
`DELETE` among them, answer 501.
