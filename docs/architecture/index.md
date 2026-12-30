# Internal Architecture

OxiCloud follows a **hexagonal (ports & adapters) architecture** with four layers:

```
┌───────────────────────────────────────────────────────────────┐
│  Interfaces    │ REST API, WebDAV, CalDAV, CardDAV, WOPI      │
├───────────────────────────────────────────────────────────────┤
│  Application   │ Use cases, DTOs, port definitions            │
├───────────────────────────────────────────────────────────────┤
│  Domain        │ Entities, business rules, repository traits  │
├───────────────────────────────────────────────────────────────┤
│  Infrastructure│ PostgreSQL, filesystem, caching, auth        │
└───────────────────────────────────────────────────────────────┘
```

All cross-layer dependencies point **inward** via trait-based ports. The DI container (`AppServiceFactory`) wires concrete implementations at startup.

## Storage Model: 100% Blob Storage

- **File metadata** (name, folder, size, user, timestamps, trash status) → PostgreSQL (`storage.files`)
- **File content** → content-addressed blobs via `BlobHandler` at `.blobs/{prefix}/{hash}.blob`
- **Folder structure** → purely virtual, rows in `storage.folders` (no filesystem directories per user)
- **Trash** → soft-delete flags on files/folders, exposed via `storage.trash_items` VIEW

## Dependency Injection

`AppServiceFactory` in `src/common/di.rs` builds all services in a defined order:

1. **Core services** — paths, content cache, thumbnails, chunked upload, transcode, dedup, compression
2. **Repositories** — `FolderDbRepository`, `FileBlobReadRepository`, `FileBlobWriteRepository`, `TrashDbRepository`
3. **Trash service** (if enabled)
4. **Application services** — folder, file upload/retrieval/management, search, i18n
5. **Share service** (if enabled)
6. **DB services** — favorites, recent, storage usage, auth
7. **CalDAV/CardDAV services**
8. **ZIP service** (last, depends on file & folder services)
9. **Assemble `AppState`**

## AppState Shape

The assembled `AppState` groups the application into a few stable buckets:

- `core` for cross-cutting runtime services such as path resolution, caching, chunked uploads, deduplication, compression, thumbnails, and ZIP handling
- `repositories` for PostgreSQL-backed folder, file, trash, and i18n persistence
- `applications` for the use-case layer exposed to handlers
- optional auth, admin, trash, share, favorites, recent, storage usage, calendar, and contact services when those features are enabled

This lets handlers depend on stable interfaces while the concrete implementation details stay inside the DI container.

## Project Structure

```
src/
├── common/          # Config, DI container, errors
├── domain/          # Entities, repository traits
├── application/     # Use cases, DTOs, port traits
├── infrastructure/  # PostgreSQL repos, filesystem, caching
└── interfaces/      # HTTP handlers, WebDAV, CalDAV, CardDAV
```

## Key Metrics

| Metric | Value |
|--------|-------|
| Rust source files | ~170 |
| Lines of code | ~50 000 |
| Automated tests | 222+ |
| Docker image | ~40 MB |

## Further Reading

- [Authorization Axes →](/architecture/authorization-axes) — gate vs scope vs grant: which question each answers, where each is enforced, and what a classic API request actually checks
- [ReBAC Authorization →](/architecture/rebac-authorization)
- [Where Authentication State Lives →](/architecture/auth-state-storage) — in-process handshakes vs persisted credentials; why multi-instance needs sticky sessions
- [Caching Architecture →](/architecture/caching)
- [Resource Listing API →](/architecture/resource-listing)
- [Storage Quotas →](/architecture/storage-quotas) — user, drive and tenant quotas; what each counts, and why history never blocks a write
- [Owner Departure →](/architecture/owner-departure) — what happens to a user's files when an admin deactivates or deletes them: custody, whole-drive handover to a successor, and the quota rule that refuses rather than loses
- [Content Extraction and OCR →](/architecture/content-extraction) — what reads the text inside files for search, the optional Apache Tika add-on, the per-organization OCR switch, and why a Tika outage is never recorded as "no text"
- [Virus Scanning of Uploads →](/architecture/virus-scanning) — the optional ClamAV / ICAP add-on: every upload door scanned before its bytes become a file, infected uploads refused and quarantined for administrators, and why a scanner outage refuses (503) instead of storing unscanned bytes
- [Data Loss Prevention and Sensitivity Labels →](/architecture/data-loss-prevention) — the optional per-organization policy: labels, rules that find card numbers, IBANs, US SSNs, keywords and patterns in extracted text, what keeps a file from public links and external users, and why an unchecked file stays inside
- [Network Rules →](/architecture/network-rules) — each organization's allowed address ranges and the doors they guard (sign-in, web, sync, admin, guests), how the client's address is read behind a proxy (right to left), why an administrator cannot lock themselves out, and the operator's off-switch
- [Office Editors →](/architecture/office-editors) — Collabora Online and ONLYOFFICE Docs as separate servers: which one opens a document, whose request it is, why an open document can't be replaced from anywhere else, and what each editor was seen to keep per format
- [AI Connector →](/architecture/ai-connector) — AI apps of any vendor searching and reading a person's files over the Model Context Protocol: what every answer is checked against, why its tokens open no other door, how an app signs a person in and whose yes counts, and what ends a connection
- [AI Assistant →](/architecture/ai-assistant) — the built-in assistant that answers from a person's files with whichever model the organization names: the two exchanges it speaks, which addresses the server will call, what each read is checked against, why nothing of a conversation is stored, what leaves the server, and its limits
- [Drive Protection →](/architecture/drive-protection) — the `protection` property of a drive (`plain` or `client_encrypted`), the gate in the authorization engine that keeps every plain-content door out of a protected drive, what each kind of caller is told, the lists that carry the rule in their own query, and what this first step toward end-to-end encrypted drives does not yet do
- [Vault Keys →](/architecture/vault-keys) — a person's vault key set: the format (X25519 with ML-KEM-1024, Ed25519, Argon2id passphrase wrap, 24-word recovery phrase), what the browser's vault worker holds, what the server stores and refuses, the audit events, why everyone has a vault passphrase instead of unlocking by sign-in, and what a web-only client cannot protect against
- [Vault Drives →](/architecture/vault-drives) — a personal vault: a client-encrypted drive whose names and files are sealed in the browser, the byte layouts of key wraps, names and files (format 1, with vectors from a second implementation), the `/api/vault` doors and what the server checks on the way in, why there is no trash, search, preview or scan, what background work does and does not touch, and what a server that lies can still do
- [Vault Sharing →](/architecture/vault-sharing) — more than one person in a vault: a member is a grant and a copy of the key, how another person's public key is checked (proof, signed record of the key seen first, security number), replacing the key when somebody is taken out and what that does not undo, earlier keys kept sealed under later ones, leaving and ended accounts, the doors and audit events, and why the ordinary member doors refuse a vault
- [Secure View →](/architecture/secure-view) — sharing a file or folder to be looked at but never downloaded: the `View` permission below `Read`, the watermarked pages drawn in a separate, limited helper process, every door a secure viewer is refused, and the organization's switch
- [Comments and Suggestions →](/architecture/comments-and-suggestions) — threads, mentions, resolving and moderation on files, each anchored to the version it was written on; suggested edits to text files that a reviewer accepts or rejects, the three-way merge, and why an accept can never overwrite someone's save
- [Organizational Units and Delegated Administration →](/architecture/delegated-administration) — a tree of units inside an organization and unit administrators who manage the accounts, groups and sub-units below them: what they can and cannot do, why administering gives no file access, inherited storage limits, and the grant types that prove a check ran
- [Sharing with Partner Organizations →](/architecture/partner-sharing) — files and folders shared with named people in another organization, on this server or another OxiNimbus or OpenCloud server, over Open Cloud Mesh: the partner list an administrator approves, invitations and contacts, why a received share proves itself before anyone sees it, the door a partner reads through, which addresses the server will call, and where secrets are kept
- [Licensing →](/architecture/licensing) — Apache 2.0 for OxiNimbus from 0.2.0, MIT kept for the code taken from OxiCloud, which files say so and where they ship, what an upstream merge and a new dependency have to respect
- [Versions and Releases →](/architecture/versioning) — OxiNimbus's own version numbers from 0.1.0, why a number lower than OxiCloud's 0.10.1 breaks nothing, where the server gets its version (`Cargo.toml` for an image build), and the steps of a release
- [Containers →](/architecture/containers) — the OCI image and how it runs: Podman first (Compose or Quadlet, rootless), Docker second; why the image has no health check of its own and every image name is fully qualified
- [Public Links and Drops →](/architecture/public-links-and-drops) — tenant-bound link tokens, the per-tenant link policy, link controls, and upload-only drops: what an anonymous visitor can and cannot do, and how an anonymous upload is bounded
- [File Versions →](/architecture/file-versions) — every content change keeps the replaced bytes as an immutable, tenant-scoped version; restore, retention, and why history counts against quota but never blocks a save
- [Resumable Uploads and Conflict Handling →](/architecture/resumable-uploads) — tus 1.0.0 at `/api/uploads/tus`: durable offsets, creator-only access, quotas and budgets for unfinished uploads, expiry; and what every upload door does when a name is taken or a file changed (fail, rename, replace, conflicted copy)
- [Backend Storage →](/architecture/backend-storage)
- [Multi-Tenancy →](/architecture/multi-tenancy) — hostname-bound tenants on one server: task-scoped tenant context, row-level security with a non-owner runtime role, per-tenant blob namespaces and job runs; what is switched off in this mode
- [Backup and Restore →](/architecture/backup-and-restore) — the snapshot repository, why rows are exported before blobs, how a schema is rebuilt from migrations, and how one organization is replaced without touching the others
- [Derived and Attached Blobs →](/architecture/derived-and-attached-blobs) — thumbnails, transcodes and uploaded previews: why content-keyed and file-keyed artifacts need separate tables
- [Background Jobs →](/architecture/jobs)
- [Message Bus & Notifications →](/architecture/message-bus-and-notifications) — real-time WebSocket bus (topics, AuthZ scopes, tab-visibility grace-close), persistent notifications (bell), AsyncAPI vs OpenAPI schema ownership
- [Dates and Timestamps →](/architecture/dates) — which column means `btime`, `mtime`, `ctime` or capture time, which WebDAV / NextCloud slot each one feeds, and how far a client-supplied date is trusted
- [API Contract →](/architecture/api-contract) — every JSON payload declares its shape; `{}` is banned and the generator enforces it
- [Frontend Components →](/architecture/components) — every reusable component in the SvelteKit app, what it is and why it exists; read before building UI, so the next menu or gesture list is reused rather than written a second time
- [UI Conventions →](/architecture/ui-conventions) — the norms every surface follows: where action buttons sit, where a dialog's errors go
- [Responsive Design →](/architecture/responsive) — the three widths every surface reflows at, and what to do at each: merge, then drop, then stack
