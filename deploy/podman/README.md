# Running OxiNimbus with Podman

Podman is the first way OxiNimbus is built, run and tested; Docker is the
second and keeps working. There are two ways to run it with Podman:

- **Quadlet** (this folder): systemd units for a Linux server. Rootless,
  restarted when they fail, started at boot, logs in the journal. Use this
  for a server that stays up.
- **`podman compose`** with the repository's `docker-compose.yml`, on Linux,
  Windows or macOS (Podman Desktop). Use this to try OxiNimbus out or on a
  desktop. The steps are in the top-level [README](../../README.md#quick-start).

Both use the same image, the same container names for the database and the
add-ons (`postgres`, `tika`, `clamav`, `collabora`, `onlyoffice`) and the
same settings file, so you can move from one to the other.

Requires Podman 4.9 or later (Ubuntu 24.04, Debian 13, Fedora, RHEL 9 and
its rebuilds). Podman 4.3 on Debian 12 has no Quadlet.

## Install

The commands run as the user that will own OxiNimbus, not as root.

### 1. Build the image

OxiNimbus publishes no image yet, so build it from this repository. The first
build compiles the server: about an hour on 4 cores, with a peak of about
8 GB of memory.
If it stops with `rustc-LLVM ERROR: out of memory` while memory is free,
raise the kernel's memory-map limit with
`sudo sysctl -w vm.max_map_count=1048576` and build again
([why](../../docs/architecture/containers.md#build-memory)).

```bash
git clone https://github.com/commonblue1914/OxiNimbus.git oxinimbus
cd oxinimbus
podman build -t localhost/oxinimbus:local .
```

### 2. Database password and settings

The database password is a Podman secret, so it is not written to a file
that the database container can read. The server's settings file has to
carry it too, in the connection string.

```bash
DB_PASSWORD="$(openssl rand -hex 24)"
printf '%s' "$DB_PASSWORD" | podman secret create oxinimbus-db-password -

mkdir -p ~/.config/oxinimbus
cp example.env ~/.config/oxinimbus/oxinimbus.env
chmod 600 ~/.config/oxinimbus/oxinimbus.env
sed -i -e "s|^OXICLOUD_DB_CONNECTION_STRING=.*|OXICLOUD_DB_CONNECTION_STRING=postgres://postgres:${DB_PASSWORD}@postgres/oxicloud|" \
    -e '/^DATABASE_URL=/d' ~/.config/oxinimbus/oxinimbus.env
unset DB_PASSWORD
```

(`DATABASE_URL` is only needed to build from source; the running server
reads `OXICLOUD_DB_CONNECTION_STRING`.)

If users will reach OxiNimbus through a domain or a reverse proxy, set
`OXICLOUD_BASE_URL` in that file before the first login. Every other setting
is described in `example.env`.

### 3. Install the units and start

```bash
mkdir -p ~/.config/containers/systemd
cp deploy/podman/*.network deploy/podman/*.volume deploy/podman/*.container \
    ~/.config/containers/systemd/
systemctl --user daemon-reload
systemctl --user start oxinimbus

# Keep it running after you log out, and start it at boot.
loginctl enable-linger "$USER"
```

Starting `oxinimbus` starts the network, the volumes and PostgreSQL first.
Open `http://localhost:8086`.

### Check on it

```bash
systemctl --user status oxinimbus oxinimbus-postgres
podman ps                                  # the STATUS column shows (healthy)
journalctl --user -u oxinimbus -f          # server log
curl -fsS http://localhost:8086/ready      # answers once the database is up
```

## Add-ons

OCR, virus scanning and Office editing are optional. Each is one more unit
in `deploy/podman/add-ons/`, plus a few lines in the settings file. OCR and
virus scanning read file contents in plaintext and are only spoken to by the
server, so neither publishes a port. An Office editor is loaded by people's
browsers and does.

| Add-on         | Copy into `~/.config/containers/systemd/`                    | Add to `oxinimbus.env`                                                                    |
| -------------- | ------------------------------------------------------------ | ----------------------------------------------------------------------------------------- |
| OCR (Tika)     | `oxinimbus-tika.container`                                   | `OXICLOUD_CONTENT_EXTRACTOR=tika`<br>`OXICLOUD_TIKA_URL=http://tika:9998`                  |
| Virus scanning | `oxinimbus-clamav.container`<br>`oxinimbus-clamav.volume`    | `OXICLOUD_ANTIVIRUS_SCANNER=clamav`<br>`OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET=tcp://clamav:3310` |
| Office editing | `oxinimbus-collabora.container`, or<br>`oxinimbus-onlyoffice.container` and `.volume` | [below](#office-editing)                                                                  |

Then:

```bash
systemctl --user daemon-reload
systemctl --user start oxinimbus-tika        # or oxinimbus-clamav
systemctl --user restart oxinimbus           # reads the new settings
```

### Office editing

Collabora Online, ONLYOFFICE Docs, or both. The settings are the same as
with Compose; [Office editing](../../docs/config/wopi.md) explains them, how
to put an editor behind HTTPS, and what to check when it doesn't work.

```bash
# Collabora only: the key it signs its requests with.
openssl genrsa -traditional 2048 | podman secret create oxinimbus-collabora-proof-key -

cp deploy/podman/add-ons/oxinimbus-collabora.container ~/.config/containers/systemd/

# The first line is the address you open OxiNimbus at.
cat >> ~/.config/oxinimbus/oxinimbus.env <<'EOF'
OXICLOUD_BASE_URL=http://localhost:8086
OXICLOUD_WOPI_ENABLED=true
OXICLOUD_WOPI_EDITORS=collabora
OXICLOUD_WOPI_EDITOR_collabora_DISCOVERY_URL=http://collabora:9980/hosting/discovery
OXICLOUD_WOPI_EDITOR_collabora_PUBLIC_URL=http://localhost:9980
OXICLOUD_WOPI_EDITOR_collabora_CALLBACK_URL=http://oxicloud:8086
EOF

systemctl --user daemon-reload
systemctl --user start oxinimbus-collabora
systemctl --user restart oxinimbus
```

For ONLYOFFICE copy `oxinimbus-onlyoffice.container` and
`oxinimbus-onlyoffice.volume`; the folder to copy with them and the settings
to add are at the top of the unit. When people reach OxiNimbus at another
address than `http://localhost:8086`, put it into `OXICLOUD_BASE_URL` and
into the `Exec=` line of the Collabora unit.

If you installed the units before Office editing came, copy
`oxinimbus.container` again: the editors call the server by the name
`oxicloud`, which it did not answer to before.

### Good to know

ClamAV needs about 1.5 GB of memory and a few minutes to load its signatures
on the first start. Until it answers, uploads of the organizations that turned
scanning on are refused with a retry hint, never stored unscanned. Each
organization's administrators then decide whether to use an add-on; see
[content extraction](../../docs/architecture/content-extraction.md) and
[virus scanning](../../docs/architecture/virus-scanning.md).

## Update

```bash
git pull
podman build -t localhost/oxinimbus:local .
podman auto-update        # restarts oxinimbus on the new image
```

`podman auto-update --dry-run` shows what it would restart. Database
migrations run when the server starts.

The PostgreSQL image is pinned in `oxinimbus-postgres.container`. A new
patch release of the same major version is a tag change and a restart; a new
major version needs a dump and restore, as with any PostgreSQL upgrade.

## Back up

One command writes the database rows and the stored files together, while
the server runs:

```bash
mkdir -p ~/oxinimbus-backup
podman run --rm --user 1001:1001 \
  --network oxinimbus \
  --env-file ~/.config/oxinimbus/oxinimbus.env \
  -v oxinimbus-storage:/app/storage \
  -v ~/oxinimbus-backup:/backup:Z,U \
  localhost/oxinimbus:local oxicloud backup create --to /backup
```

Then send `~/oxinimbus-backup` to wherever your backups go. Your
`oxinimbus.env` and the database password secret are not in it: keep a copy
of those separately. Restoring, recovering a single organization and a
drill to practise are in the
[backup and restore guide](../../docs/guide/backup-and-restore.md).

## Variations

**Files in a host folder instead of a volume.** Replace the `Volume=` line in
`oxinimbus.container` and map your user to the image's `oxicloud` user, so
the files on the host belong to you:

```ini
Volume=/srv/oxinimbus/storage:/app/storage:Z
UserNS=keep-id:uid=1001,gid=1001
```

`:Z` relabels the folder for SELinux (Fedora, RHEL); it does nothing where
SELinux is off.

**Rootful.** Copy the units to `/etc/containers/systemd/` instead, and run
`systemctl` without `--user`. `%h` is then `/root`, so the settings file is
`/root/.config/oxinimbus/oxinimbus.env`. Rootless is the safer default: a
container escape lands in your user account, not in root.

**Ports below 1024.** Rootless Podman can't publish them. Put a reverse proxy
(Caddy, Traefik, nginx) in front on 443 and keep OxiNimbus on 8086; see the
[deployment guide](../../docs/config/deployment.md#reverse-proxy--subpath-deployments)
for the settings a proxy needs.

## Docker

These units are for Podman. With Docker, use `docker compose` and the
repository's `docker-compose.yml`, as in the top-level
[README](../../README.md#quick-start); the image and the settings file are the
same.
