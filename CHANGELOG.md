# Changelog

What changed in each OxiNimbus release. How the numbers work and how a
release is cut: [versions and releases](docs/architecture/versioning.md).

## 0.2.0 (in the works)

### Changed

- **OxiNimbus is now released under the Apache License 2.0.** The code it
  takes from OxiCloud stays under OxiCloud's MIT license, with its
  copyright notice (`NOTICE`, `licenses/OxiCloud-MIT.txt`). Version 0.1.0
  was released under MIT and stays MIT. The image and the release archive
  now carry the license files.
  [What this means](docs/architecture/licensing.md).
- **Accounts created by a unit administrator are confirmed by an
  organization administrator.** The unit administrator no longer sets the
  password: the person is emailed a sign-in link and can set their own.
  Until the account is confirmed, unit administrators cannot add it to a
  group, give it someone's files or make it a unit administrator. After
  upgrading, look through the accounts marked "Not confirmed" on the
  organization page.
  [How it works](docs/architecture/delegated-administration.md#confirming-new-accounts).
- **Sign-up closed in the admin panel stays closed.**
  `OXICLOUD_DISABLE_REGISTRATION=false` now only sets what applies until an
  administrator uses the switch; `true` still closes sign-up for good.

### Added

- **A built-in AI assistant** (optional, off until an organization's
  administrator sets it up). People ask a question in the web app and get an
  answer from the files they can read, with the files it read listed under
  it. The administrator names the model: one on the organization's own
  machines (Ollama, LM Studio, llama.cpp, vLLM) or a hosted one (OpenAI,
  Claude and others). It only reads; files that data protection keeps
  inside are kept from the model unless the administrator says the model is
  the organization's own; files shared view-only and files in encrypted
  vaults are never read. Nothing of a conversation is stored on the server.
  [Setup](docs/config/ai-assistant.md),
  [design and known limits](docs/architecture/ai-assistant.md). Tried
  with one real local model; not yet with the hosted services.

## 0.1.0 (2026-12-30)

The first release of OxiNimbus under its own name and its own version
numbers. OxiNimbus is a fork of [OxiCloud](https://github.com/AtalayaLabs/OxiCloud):
it began from OxiCloud's `main` after 0.10.1 and includes OxiCloud's changes
up to 2026-12-13. 0.1.0 is not an OxiCloud version, and a lower number than
0.10.1 does not mean older code.

### Read this first

- **This is an early release.** The `0` means it can still change between
  releases, and that it has not yet run anywhere for long.
- **Nobody independent has reviewed its security.** The features below that
  protect data (organization isolation, data loss prevention, network rules,
  view-only sharing, vaults) are covered by the project's own tests and
  nothing else. Read each feature's "known limits" or "what this does not
  protect against" before relying on it.
- **Much of the code was written with AI assistance**, as the
  [README](README.md#ai-assisted-development) explains.
- **Several organizations on one server is experimental**, and off by
  default. Photos, music, calendars, contacts and a few other features stay
  off in that mode ([list](docs/architecture/multi-tenancy.md#requests-hostname--tenant)).
- **There is no image or binary to download.** Build it from this
  repository ([Quick Start](README.md#quick-start)). The Helm chart and the
  install pages under `docs/` are OxiCloud's and install OxiCloud.
- **Keep a backup you have restored at least once** before you put files
  you care about on it. The [backup guide](docs/guide/backup-and-restore.md)
  ends with a drill for that.

### Coming from OxiCloud

An OxiCloud install can move to OxiNimbus in place: its settings
(`OXICLOUD_*`), database and files carry over, and it becomes the default
organization ([how](docs/architecture/multi-tenancy.md#switching-it-on)).
Back up first. There is no tested way back to OxiCloud afterwards, because
OxiNimbus adds database migrations OxiCloud does not know.

### Added since OxiCloud

**Organizations**

- Several organizations on one server, each with its own users, files,
  shares, links, quotas, search and background jobs, kept apart in the
  application and by PostgreSQL row-level security
  ([multi-tenancy](docs/architecture/multi-tenancy.md)).
- Organization quotas, and handover of a departing user's drive to a
  successor instead of deleting it
  ([quotas](docs/architecture/storage-quotas.md),
  [owner departure](docs/architecture/owner-departure.md)).
- Organizational units with their own administrators, who manage the people
  and groups of their unit only
  ([delegated administration](docs/architecture/delegated-administration.md)).

**Files and sync**

- File versions, counted toward quota and pruned oldest first
  ([file versions](docs/architecture/file-versions.md)).
- Public links and upload-only drop folders per organization
  ([public links and drops](docs/architecture/public-links-and-drops.md)).
- Resumable (tus) uploads that survive a restart
  ([resumable uploads](docs/architecture/resumable-uploads.md)).
- WebDAV, app passwords and the Nextcloud client sign-in per organization.
- A move or copy that replaces something happens in one step, and the
  replaced item goes to the trash.
- Faster path lookups for downloads and WebDAV, and parallel uploads into
  one folder no longer wait on each other.

**Working together**

- Comments, mentions and suggested edits on files
  ([comments and suggestions](docs/architecture/comments-and-suggestions.md)).
- Sharing with named people at partner organizations on other servers, over
  Open Cloud Mesh, limited to partners an administrator has approved
  ([partner sharing](docs/architecture/partner-sharing.md)).
- Office editing with Collabora Online, ONLYOFFICE Docs or both, chosen per
  organization ([office editors](docs/architecture/office-editors.md)).
- A connector for AI apps that speak the Model Context Protocol (Claude,
  ChatGPT, apps with a local model): read only, with each person's own
  permissions ([AI apps](docs/config/ai-connector.md)).

**Protecting content**

- Optional OCR through Apache Tika, so pictures and scanned PDFs are
  searchable ([content extraction](docs/architecture/content-extraction.md)).
- Optional virus scanning of uploads through ClamAV or ICAP, with a
  quarantine for administrators ([virus scanning](docs/architecture/virus-scanning.md)).
- Data loss prevention rules and sensitivity labels that decide what may be
  shared outside the organization
  ([data loss prevention](docs/architecture/data-loss-prevention.md)).
- Trusted proxies and per-organization network rules
  ([network rules](docs/architecture/network-rules.md)).
- View-only sharing: watermarked pages, with no access to the original file
  ([secure view](docs/architecture/secure-view.md)).
- Vaults: drives whose file names and contents are encrypted in the browser,
  for one person or shared, so the server stores them without being able to
  read them ([vault keys](docs/architecture/vault-keys.md),
  [vault drives](docs/architecture/vault-drives.md),
  [vault sharing](docs/architecture/vault-sharing.md)). The server cannot
  search, preview, scan or open for editing what is inside a vault.

OCR, virus scanning, office editors, data loss prevention and the AI
connector are off until the server's operator or an organization's
administrator turns them on.

**Running it**

- Backup and restore from the command line: `oxicloud backup` copies the
  database and the stored files into one directory while the server keeps
  running, checks what it wrote, and restores the whole server or one
  organization. Configuration and keys are not in a backup and must be kept
  separately; vaults are copied still encrypted
  ([guide](docs/guide/backup-and-restore.md),
  [design and limits](docs/architecture/backup-and-restore.md)).
- Single sign-on can require a group or role: only people who hold one of
  the named groups are let in, and everyone else is refused before an
  account is created. Off by default. It is checked at sign-in and does not
  end sessions or app passwords a person already has
  ([OIDC setup](docs/config/oidc.md#required-groups)).
- One OCI image, built and run with Podman first (Compose, or rootless
  Quadlet under systemd) and Docker second
  ([containers](docs/architecture/containers.md)).
- The server reports its own version, 0.1.0, however it was built
  ([versions and releases](docs/architecture/versioning.md)).

### Fixed

- Permission checks now hold when the server is served under a sub-path,
  for uploads into external folders, and for property changes from
  Nextcloud clients.
- A drive's "no sharing" rule is applied wherever access is granted: a
  direct role change, removing a member and reopening an old link no longer
  get around it, and a drive can no longer be left without an active owner.
- A device sign-in limited to reading keeps all its limits when its token
  is renewed.
- The client's address is read from `X-Forwarded-For` from the right, so a
  client can no longer name its own address to get past the sign-in lockout
  and the per-address rate limits.
- Moving a file over WebDAV onto an existing item.
