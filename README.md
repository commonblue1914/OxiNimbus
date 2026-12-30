<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="frontend/static/logo/logo-full-dark.svg">
    <img src="frontend/static/logo/logo-full.svg" alt="OxiNimbus" width="320">
  </picture>
</p>

<h1 align="center">OxiNimbus</h1>

<p align="center">
  A fast self-hosted cloud for files, calendars, contacts and office editing, written in Rust.
  One server can host several organizations, each kept apart down to the database.
  OxiNimbus is a fork of <a href="https://github.com/AtalayaLabs/OxiCloud">OxiCloud</a> and keeps its Rust core, standard protocols and light footprint.
</p>

<p align="center">
  <a href="#what-oxinimbus-adds">What OxiNimbus Adds</a>
  ·
  <a href="#quick-start">Quick Start</a>
  ·
  <a href="#optional-add-ons">Optional Add-ons</a>
  ·
  <a href="#supported-clients">Supported Clients</a>
  ·
  <a href="#project-status">Project Status</a>
  ·
  <a href="#roadmap">Roadmap</a>
  ·
  <a href="#credits-and-license">Credits and License</a>
</p>

<p align="center">
  <a href="CHANGELOG.md"><img src="https://img.shields.io/badge/Version-0.1.0-3474bd?style=for-the-badge" alt="Version 0.1.0" /></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.93%2B-orange?style=for-the-badge&logo=rust" alt="Rust 1.93+" /></a>
  <a href="https://www.postgresql.org/"><img src="https://img.shields.io/badge/PostgreSQL-13%2B-336791?style=for-the-badge&logo=postgresql&logoColor=white" alt="PostgreSQL 13+" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache%202.0-blue.svg?style=for-the-badge" alt="Apache 2.0 license" /></a>
  <a href="https://github.com/AtalayaLabs/OxiCloud"><img src="https://img.shields.io/badge/Fork%20of-OxiCloud-3474bd?style=for-the-badge" alt="Fork of OxiCloud" /></a>
</p>

## What OxiNimbus Adds

Everything OxiCloud does, plus the following.

### Organizations

- **Several organizations on one server (multi-tenant mode).** Each organization has its own users, files, shares, links, quotas and background jobs, and is picked by hostname. PostgreSQL row-level security enforces the boundary as well as the application. Off by default, so a single install behaves like OxiCloud. See [multi-tenancy](docs/architecture/multi-tenancy.md).
- **Upgrade in place.** An existing OxiCloud install becomes the default organization, and its files stay where they are. See [the M1 results](docs/plan/multi-tenant-m1-results.md).
- **Search per organization.** File names, contents, snippets, counts and suggestions stay inside their organization, in the web app and through the Nextcloud search. See [search](docs/architecture/multi-tenancy.md#search-m3-phase-a).
- **Organization quotas and handover.** Deleting a user never deletes their files: a successor takes over their drive, with links and history intact. See [storage quotas](docs/architecture/storage-quotas.md) and [owner departure](docs/architecture/owner-departure.md).

### Files and sync

- **File versions.** Every write keeps the previous version, old versions count toward quota, and the oldest are pruned first. See [file versions](docs/architecture/file-versions.md).
- **Public links and upload-only drop folders per organization.** Off until an organization's admin turns them on. See [public links and drops](docs/architecture/public-links-and-drops.md).
- **Resumable uploads and large files.** tus uploads that survive restarts, with defaults that match OpenCloud. See [resumable uploads](docs/architecture/resumable-uploads.md).
- **WebDAV and the Nextcloud desktop client per organization.** App passwords and the Nextcloud login flow only work inside their own organization.
- **Safe moves and copies.** A move or copy that replaces an existing item happens in one step: if it fails, nothing changes, and the replaced item goes to the trash (when the trash is on) instead of disappearing.
- **Faster under load.** Downloads and WebDAV look up paths through the parent folder, which stays fast at 10,000 users, and parallel uploads into one folder no longer wait on each other.

### Content

- **Optional OCR.** Text in pictures and scanned PDFs becomes searchable through an [Apache Tika](https://tika.apache.org/) server that runs beside OxiNimbus. See [OCR](#ocr).
- **Optional virus scanning.** Uploads are scanned by ClamAV or any ICAP server while they arrive, before they are stored. An infected upload is refused and held in a quarantine that the organization's administrators release or delete. See [Virus scanning](#virus-scanning).
- **Office editing with Collabora Online, ONLYOFFICE Docs or both.** The operator approves the editors, each organization picks which it uses and the default. A document open in an editor can't be replaced from elsewhere, and view-only Office files are shown as watermarked pages. See [Office editing](#office-editing).

- **AI apps of your choice.** People can connect Claude, ChatGPT or an app with a local model, which then searches and reads their files with their own permissions, over the open [Model Context Protocol](https://modelcontextprotocol.io/). Read only; data protection, view-only sharing and network rules hold for it too. Off until an organization's administrator turns it on. See [AI apps](docs/config/ai-connector.md).

### Running it

- **Backup and restore.** `oxicloud backup` copies the database and the stored files into one directory while the server runs, checks what it wrote, and restores the whole server or one organization. Configuration and keys are kept separately. See the [backup guide](docs/guide/backup-and-restore.md).
- **Sign-in limited to a group or role.** With single sign-on, only people who hold one of the groups you name are let in. Off by default. See [OIDC setup](docs/config/oidc.md#required-groups).

### Working together

- **Comments and suggested edits on files**, with mentions and a review step for suggestions. See [comments and suggestions](docs/architecture/comments-and-suggestions.md).
- **Organizational units with their own administrators**, who manage the people and groups of their unit and nothing else. See [delegated administration](docs/architecture/delegated-administration.md).
- **Sharing with partner organizations.** Files and folders can be shared with named people on another server over Open Cloud Mesh, limited to the partners an administrator has approved. See [partner sharing](docs/architecture/partner-sharing.md).

### Protection

- **Data loss prevention and sensitivity labels.** Rules decide what may be shared outside the organization; by default, a file the rules can't read is kept inside. See [data loss prevention](docs/architecture/data-loss-prevention.md).
- **Network rules.** An organization can limit the addresses its people sign in, sync or administer from. See [network rules](docs/architecture/network-rules.md).
- **View-only sharing.** The recipient sees watermarked pages and never gets the original file. See [secure view](docs/architecture/secure-view.md).
- **Vaults (end-to-end encryption).** A vault is a drive whose file names and contents are encrypted in the browser, for one person or shared. The server stores it and can't read it, so it can't search, preview, scan or open for editing what is inside. See [vault keys](docs/architecture/vault-keys.md), [vault drives](docs/architecture/vault-drives.md) and [vault sharing](docs/architecture/vault-sharing.md).

The OCR, virus-scan and Office add-ons are off by default: the server operator turns one on, then each organization decides whether to use it.

Plans and results of this work: [M2 file platform](docs/plan/multi-tenant-m2.md) · [M3 content protection](docs/plan/m3-content-protection.md).

> **Internal names are unchanged.** Settings keep the `OXICLOUD_` prefix, and the program is still called `oxicloud`, as are its database and Helm chart. An existing OxiCloud install, its `.env` and its scripts carry over as they are, and upstream fixes keep merging cleanly.

## Quick Start

OxiNimbus doesn't publish container images or release binaries yet, so build it from this repository. The guides under [`docs/`](docs/) are inherited from OxiCloud: their Docker image and binary download steps install upstream OxiCloud, which doesn't include the changes above.

OxiNimbus is built and tested with Podman first and Docker second. Both build the same OCI image from the same files, so pick whichever you have. The first start compiles the server from source: about an hour on 4 cores, and the compiler needs about 8 GB of memory. On Windows and macOS, give the Podman machine (or Docker Desktop) that much: `podman machine stop`, `podman machine set --memory 8192`, `podman machine start`. If the build stops with `rustc-LLVM ERROR: out of memory` while memory is free, the kernel's limit on memory maps is too low: run `sudo sysctl -w vm.max_map_count=1048576` (inside the Podman machine: `podman machine ssh sudo sysctl -w vm.max_map_count=1048576`) and build again ([why](docs/architecture/containers.md#build-memory)).

### Podman (recommended)

Requires Podman 4.9 or later and a Compose provider for `podman compose`: Podman Desktop on Windows and macOS sets one up, and on Linux install `podman-compose` (or `docker-compose`).

```bash
git clone https://github.com/commonblue1914/OxiNimbus.git oxinimbus
cd oxinimbus
cp example.env .env

# If users will reach OxiNimbus through a domain or reverse proxy,
# set OXICLOUD_BASE_URL in .env before the first login.
podman compose up -d
```

Open `http://localhost:8086`. After pulling new code, rebuild with `podman compose up -d --build`.

**On a Linux server**, run it under systemd with [Quadlet](deploy/podman/README.md) instead: rootless, restarted if it fails, started at boot, with the database password kept in a Podman secret.

### Docker

Requires Docker with Compose v2. Same steps, with `docker compose up -d` in place of `podman compose up -d`.

### Run from source

Requires Rust 1.93+ and PostgreSQL (15+ for multi-tenant mode, 13+ otherwise).

```bash
git clone https://github.com/commonblue1914/OxiNimbus.git oxinimbus
cd oxinimbus
cp example.env .env

# If PostgreSQL runs on your host instead of in a container, update both
# OXICLOUD_DB_CONNECTION_STRING and DATABASE_URL to use localhost:5432.
cargo run
```

Deployment details: [deployment guide](docs/config/deployment.md) · [example.env](example.env) · [multi-tenant setup](docs/architecture/multi-tenancy.md#switching-it-on)

## Optional Add-ons

Add-ons run as their own services next to OxiNimbus; nothing of them is linked into the server. Each needs two yeses:

1. **The server operator** starts the service and points OxiNimbus at it in `.env`.
2. **Each organization's administrators** turn it on for their organization. On a single-organization install it is on as soon as the operator enables it; in multi-tenant mode each organization starts with it off.

OCR and virus scanning read file contents in plaintext and are only spoken to by the server, so the Compose file and the Quadlet units keep them on the internal network with no published port. An Office editor is loaded by people's browsers and does publish one. The commands below use `podman compose`; with Docker, use `docker compose`. With Quadlet, copy the add-on's unit instead of using a profile ([steps](deploy/podman/README.md#add-ons)).

### OCR

Content search always reads plain text, code, PDFs with a text layer, Word, Excel, PowerPoint and OpenDocument files. OCR adds pictures (PNG, JPEG, TIFF and others), scanned PDFs, legacy Office files, RTF, mail and EPUB through [Apache Tika](https://tika.apache.org/) (Apache-2.0).

```bash
# in .env
OXICLOUD_CONTENT_EXTRACTOR=tika
OXICLOUD_TIKA_URL=http://tika:9998

podman compose --profile ocr up -d
```

Details: [content extraction and OCR](docs/architecture/content-extraction.md).

### Virus scanning

Every way in (web uploads, WebDAV, the Nextcloud client, resumable uploads, office saves) passes new content through the scanner before any file points at it, so unscanned bytes are never stored as a file.

- **Clean:** stored as usual. Files over the scan size (100 MB by default, as in OpenCloud) are scanned up to that size and listed for the administrators as partly scanned.
- **Infected:** refused, and held in the organization's quarantine. An administrator can release it, which delivers it where it was going, or delete it. Both are recorded in the audit log.
- **Scanner unreachable or too slow:** refused with a retry hint, and nothing is stored. Scanning fails closed.

```bash
# in .env
OXICLOUD_ANTIVIRUS_SCANNER=clamav
OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET=tcp://clamav:3310

podman compose --profile antivirus up -d
```

The profile starts ClamAV (GPL-2.0, as a separate service) and keeps its signatures up to date; it needs about 1.5 GB of memory and a few minutes to load them on first start. For an existing ICAP server, set `OXICLOUD_ANTIVIRUS_SCANNER=icap` and `OXICLOUD_ANTIVIRUS_ICAP_URL` instead. Details: [virus scanning](docs/architecture/virus-scanning.md).

### Office editing

Documents, spreadsheets and presentations open in the browser and several people edit them at once, in [Collabora Online](https://www.collaboraonline.com/) (MPL-2.0), [ONLYOFFICE Docs](https://www.onlyoffice.com/) (AGPL-3.0), or both. OxiNimbus keeps the files, checks the rights on every request, and locks a document against other changes while it is open.

```bash
openssl genrsa -traditional -out collabora_proof_key 2048 && chmod 644 collabora_proof_key

# in .env; the first line is the address you open OxiNimbus at
OXICLOUD_BASE_URL=http://localhost:8086
OXICLOUD_WOPI_ENABLED=true
OXICLOUD_WOPI_EDITORS=collabora
OXICLOUD_WOPI_EDITOR_collabora_DISCOVERY_URL=http://collabora:9980/hosting/discovery
OXICLOUD_WOPI_EDITOR_collabora_PUBLIC_URL=http://localhost:9980
OXICLOUD_WOPI_EDITOR_collabora_CALLBACK_URL=http://oxicloud:8086

podman compose --profile collabora up -d
```

ONLYOFFICE, both together, HTTPS and what to check when it doesn't work: [Office editing](docs/config/wopi.md). What each editor keeps in which format: [office editors](docs/architecture/office-editors.md#what-was-tested).

## What You Get

| Area             | Included                                                                                                               |
| ---------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Files            | Multi-file upload, folders, inline previews, thumbnails, chunked and resumable uploads, deduplication, versions, trash |
| Search           | File names and contents, per organization, with optional OCR for pictures and scanned PDFs                             |
| Organizations    | Separate users, files, shares, quotas, links and search per organization on one server                                 |
| Sync and clients | WebDAV, CalDAV, CardDAV, Nextcloud desktop client, native OS clients, Thunderbird, DAVx5                               |
| Security         | JWT auth, Argon2id, OIDC/SSO, shared links, quotas, admin/user roles, audit log, optional virus scanning               |
| Integrations     | REST API, WOPI for Collabora Online or ONLYOFFICE, and MCP for AI apps                                                  |
| Operations       | OCI image for Podman (Compose or rootless Quadlet) and Docker Compose, env-driven config, PostgreSQL backend            |
| Project tooling  | Architecture docs, Helm chart, Nix module                                                                              |

## Supported Clients

OxiNimbus uses standard DAV protocols, so it works with native clients instead of requiring a custom sync stack for basic access.

| Use case                 | URL                          |
| ------------------------ | ---------------------------- |
| Files via WebDAV         | `https://your-host/webdav/`  |
| Calendars via CalDAV     | `https://your-host/caldav/`  |
| Contacts via CardDAV     | `https://your-host/carddav/` |
| Nextcloud desktop client | `https://your-host/`         |

Common clients that work well:

- Nextcloud desktop client
- macOS Finder
- Windows Explorer
- GNOME Files and KDE Dolphin
- Thunderbird
- Apple Calendar and Contacts
- DAVx5 on Android

Client setup guides: [DAV client setup](docs/guide/dav-client-setup.md) · [WebDAV guide](docs/guide/webdav.md) · [CalDAV & CardDAV guide](docs/guide/caldav-carddav.md)

## Project Status

The current version is **0.1.0**, the first release under the OxiNimbus name ([changelog](CHANGELOG.md), [how versions work](docs/architecture/versioning.md)). It is an early release: it can still change between versions, it has not run anywhere for long, and nobody independent has reviewed its security. Keep a backup you have restored at least once; the [backup guide](docs/guide/backup-and-restore.md) ends with a drill for that.

OxiNimbus covers the core self-hosted cloud workflow. Multi-tenant mode is new and experimental.

| Capability              | Status       | Notes                                                                                                                                                                                                                                  |
| ----------------------- | ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| File storage and web UI | Ready        | Uploads, previews, sharing, versions, trash, and search                                                                                                                                                                                |
| Multiple organizations  | Experimental | Off by default. Photos, music, calendars, contacts, ZIP downloads and a few other features stay off in this mode until they are proven isolated ([list](docs/architecture/multi-tenancy.md#requests-hostname--tenant)) |
| Search                  | Ready        | Per organization in multi-tenant mode                                                                                                                                                                                                  |
| OCR                     | New          | Optional add-on through Apache Tika, off by default                                                                                                                                                                                    |
| Virus scanning          | New          | Optional add-on through ClamAV or ICAP, off by default                                                                                                                                                                                 |
| WebDAV                  | Ready        | Standard file access for desktop and mobile clients                                                                                                                                                                                    |
| CalDAV and CardDAV      | Ready        | Single-organization mode only for now                                                                                                                                                                                                  |
| OIDC / SSO              | Ready        | Documentation and config examples included                                                                                                                                                                                             |
| WOPI office editing     | Ready        | Collabora Online and ONLYOFFICE Docs, one or both; each organization picks. Documents stay locked against other changes while open ([what was tested](docs/architecture/office-editors.md#what-was-tested))                            |
| AI apps (MCP)           | New          | Read only, for any app that speaks MCP; off until an organization turns it on ([setup](docs/config/ai-connector.md))                                                                                                       |
| DAVx5 Android support   | Partial      | File sync works well; calendar and contact behavior is still being refined                                                                                                                                                             |
| Comments, units, partner sharing | New | [Comments](docs/architecture/comments-and-suggestions.md), [delegated administration](docs/architecture/delegated-administration.md), [partner sharing](docs/architecture/partner-sharing.md) |
| Data protection         | New          | Data loss prevention, labels, network rules and view-only sharing; each off until an organization turns it on |
| End-to-end encryption   | New          | Vaults, personal and shared. Renaming a vault, uploads in pieces and an organization recovery key are not built ([limits](docs/architecture/vault-drives.md#not-built)) |

## Roadmap

Backup and restore, content protection (search per organization, OCR, virus scanning, data loss prevention and labels, network rules, view-only sharing) and vaults are done and part of 0.1.0. What each step decided, and the OpenCloud defaults it follows: [M3 content protection](docs/plan/m3-content-protection.md).

| Next                                                                                   | Status      |
| -------------------------------------------------------------------------------------- | ------- |
| A built-in AI assistant with a choice of a local model, OpenAI or Claude, off by default | Planned |
| Container images and binaries to download                                              | Planned |
| An independent security review, before any 1.0                                         | Planned |

## Testing & Quality

OxiNimbus inherits OxiCloud's **more than 4,500 automated tests**, covering every layer of the stack — Rust unit and integration tests, frontend unit tests, API wire tests, end-to-end browser flows, and WebDAV compliance — and adds its own isolation suite for organizations ([`tests/multitenant`](tests/multitenant)), which runs two organizations side by side and checks that nothing crosses between them. The fork has no CI yet: the full suites run locally before each change merges.

**One guiding principle**: every issue a user reports lands with a test once it is fixed. A bug that reached production is proof the test suite missed something; the pin for it ships in the same patch as the fix, in the lowest layer that would have caught it. The test is the deliverable, not the diagnosis.

For the per-layer breakdown, see the [guide overview](docs/guide/index.md#testing).

## Architecture and Deployment

OxiNimbus follows OxiCloud's clean, hexagonal architecture so protocol handlers, business logic, and infrastructure stay separated. Optional add-ons (OCR, virus scanning, Office editors) run as separate services that the server reaches over the network, so nothing of them is linked into it.

- Backend: Rust + Axum
- Frontend: SvelteKit (Svelte 5) + TypeScript
- Database: PostgreSQL
- Configuration: environment variables
- Default deployment: an OCI image run with Podman (Compose, or [Quadlet](deploy/podman/README.md) on a Linux server); Docker Compose works with the same files
- Additional packaging: [Helm chart](charts/oxicloud) and [Nix module](tools/nix/module.nix)

Architecture docs: [internal architecture](docs/architecture/index.md) · [multi-tenancy](docs/architecture/multi-tenancy.md) · [content extraction and OCR](docs/architecture/content-extraction.md) · [virus scanning](docs/architecture/virus-scanning.md) · [office editors](docs/architecture/office-editors.md) · [containers](docs/architecture/containers.md) · [caching architecture](docs/architecture/caching.md) · [database transactions](docs/architecture/database-transactions.md) · [storage safety](docs/architecture/file-system-safety.md)

## Configuration and Integrations

Start with [example.env](example.env). The most important settings are:

- `OXICLOUD_BASE_URL` for reverse proxies, domains, and external access
- `OXICLOUD_DB_CONNECTION_STRING` for PostgreSQL
- `OXICLOUD_MULTI_TENANT` and `OXICLOUD_DEFAULT_TENANT_HOSTNAMES` for multiple organizations
- `OXICLOUD_CONTENT_EXTRACTOR` and `OXICLOUD_TIKA_URL` for OCR
- `OXICLOUD_ANTIVIRUS_SCANNER` and its socket or ICAP URL for virus scanning
- `OXICLOUD_OIDC_ENABLED` and related settings for SSO
- `OXICLOUD_WOPI_ENABLED` and `OXICLOUD_WOPI_EDITORS` for office editing
- `MIMALLOC_PURGE_DELAY=0` for lower idle RSS in constrained environments

Integration docs: [OIDC setup](docs/config/oidc.md) · [OIDC config examples](docs/config/oidc-config-examples.md) · [Office editing](docs/config/wopi.md) · [AI apps](docs/config/ai-connector.md)

## Documentation

The documentation in [`docs/`](docs/) comes from OxiCloud and still uses that name. It describes the shared base accurately; the pages linked under [What OxiNimbus Adds](#what-oxinimbus-adds) cover the fork's own features.

- Deployment: [docs/config/deployment.md](docs/config/deployment.md)
- Batch operations: [docs/guide/batch-operations.md](docs/guide/batch-operations.md)
- Search: [docs/guide/search.md](docs/guide/search.md)
- Thumbnails and transcoding: [docs/guide/thumbnails-and-transcoding.md](docs/guide/thumbnails-and-transcoding.md)
- Deduplication: [docs/guide/deduplication.md](docs/guide/deduplication.md)

## Development

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets -- -D warnings
cargo test --features dev --lib --bins --tests
```

See [AGENTS.md](AGENTS.md) for the full checks and conventions.

## AI-Assisted Development

OxiNimbus, like OxiCloud, is **co-developed with large language models**. The project treats them as a productivity tool, not an authority: anything that touches **architecture, security, data integrity, or performance** is strictly challenged against first principles — reviewed against the hexagonal boundaries, measured against the 10k-user scale target, benchmarked where it matters, and often rewritten — before it lands. Code suggestions pass the same bar as any human contribution: tests, linters, benchmarks, and reviewer scrutiny.

The regression discipline from the [Testing & Quality](#testing--quality) section applies without exception here: an LLM-authored change that introduces a bug ships its own test the moment the bug is caught, in the same patch as the fix.

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) for community expectations. A fix that also applies to OxiCloud is best sent upstream first.

## Credits and License

OxiNimbus is built on [OxiCloud](https://github.com/AtalayaLabs/OxiCloud) and the work of its [contributors](https://github.com/AtalayaLabs/OxiCloud/graphs/contributors). OxiNimbus is released under the [Apache License 2.0](LICENSE). The code it takes from OxiCloud stays under OxiCloud's [MIT license](licenses/OxiCloud-MIT.txt), with its copyright notice; [NOTICE](NOTICE) says which is which. Version 0.1.0 was released under the MIT license and stays that way.

**OxiCloud** is a trademark of the OxiCloud project. OxiNimbus is an independent fork and is not affiliated with or endorsed by the OxiCloud project. All other trademarks are the property of their respective owners.
