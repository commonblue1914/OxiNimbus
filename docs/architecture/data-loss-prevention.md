# Data Loss Prevention and Sensitivity Labels

An organization can keep sensitive files inside itself. Its administrators
write a policy: labels (least to most sensitive), rules that find
sensitive content and apply a label, and what to do with files whose text
cannot be read. A file the policy keeps inside cannot be shared by public
link or with an external user, and neither can read it. Members of the
organization are never affected.

It is an add-on, off until an organization turns it on. Once on, it fails
closed: a file whose content was not checked under the current policy
stays inside, and so does everything when the policy cannot be read.

The decision is `decide_egress` (`src/domain/entities/dlp.rs`), gathered
and audited by `DlpService` (`src/application/services/dlp_service.rs`,
module doc). The plan and its decisions are in
`docs/plan/m3-content-protection.md` § D.

OpenCloud v9.1.1 has no DLP of its own (an ICAP hook and policies only),
so there are no upstream defaults to match; the defaults below are ours.

## Who is outside

| Caller | Outside? |
|---|---|
| A member of the organization (any role) | no, never checked |
| An external user (a guest invited by email: outside the Internal group) | yes |
| A public-link visitor (`Subject::Token`) | yes |
| A member's [AI app](ai-connector.md) | yes, unless the organization says that its AI apps count as inside |

WebDAV, CalDAV, CardDAV and the Nextcloud API admit internal users only
(the router's `require_internal_user_layer`), and there is no public-link
WebDAV door, so every outside caller comes through the REST API.

## The policy

`GET`/`PUT /api/admin/tenant/dlp`, administrators of the organization.
`PUT` takes the whole policy (every field required, unknown fields
refused):

```json
{
  "enabled": true,
  "unreadable": "block",
  "labels": [
    { "key": "internal", "name": "Internal", "blocks_external": false },
    { "key": "confidential", "name": "Confidential", "blocks_external": true }
  ],
  "rules": [
    { "key": "cards", "name": "Card numbers", "detector": "card_number", "label": "confidential" },
    { "key": "project", "name": "Project names", "detector": "keyword",
      "keywords": ["Bluebird"], "min_matches": 2, "label": "internal" }
  ]
}
```

- **Labels** are listed least to most sensitive. `blocks_external` keeps
  a file with that label inside.
- **Detectors** read the text content search extracts (OCR text too, when
  the organization has OCR on):

| `detector` | Finds |
|---|---|
| `card_number` | 13 to 19 digits, grouped by spaces or dashes or not, with a valid Luhn digit and a known network prefix (Visa, Mastercard, Amex, Discover, JCB, Diners, UnionPay) |
| `iban` | an IBAN with its country's length and a valid mod-97 check |
| `us_ssn` | `123-45-6789` or `123 45 6789`, minus numbers the SSA never issues; not 9 bare digits |
| `keyword` | any of `keywords`, whole words, ignoring case |
| `pattern` | a regular expression (Rust `regex`: linear time, no look-around or back-references; compiled size capped) |

  `min_matches` (default 1) is how many matches it takes. A file gets the
  most sensitive label among its matching rules.
- **`unreadable`** decides for a file with no text to check: a picture
  without OCR, video, an archive, an encrypted file, a file over the
  extraction size limit, or one with more text than the extraction cap
  (1 MiB).
  `block` (the default) keeps it inside; `allow` lets it out unless a
  label keeps it in. The default was chosen to fail closed; an
  organization that shares many photos by link will want `allow`.

Limits: 50 labels, 100 rules, 200 keywords per rule, 500 characters per
pattern. A policy that does not validate or compile is refused (`400`).
Turning a policy on where the server cannot check content (content search
off) is refused (`409`); so is removing a label that a person put on a
file (`409`: take it off the files first, or they would silently lose
their protection).

Every change bumps the policy's `version`. The response says whether the
organization's files have all been checked against it
(`rescan_complete`).

## Verdicts

The content-index worker
(`src/infrastructure/services/search_index/content_index_worker.rs`)
already reads every new content once, by content hash, to index it. With
a policy on, it evaluates the same text and records a verdict in
`storage.dlp_content_verdicts`, keyed by (organization, content hash,
policy version): `clean`, `matched` (with the label and the match count
per rule) or `unreadable`, and whether the file has more text than was
checked (`partial`: the reader says so, see
[Content Extraction](content-extraction.md#what-is-stored)). Matched text
is never stored, only counts.

The rules see the text on one line, so a keyword or a card number that is
broken over two lines is found. The number detectors (`card_number`,
`iban`, `us_ssn`) also look at each line and table cell by itself, because
a number next to other numbers in a table would otherwise run into them;
the higher count stands.

- A content whose blob could not be **read** gets no verdict (a read
  failure is not "no text") and is queued again with a backoff.
- After a **policy change**, a re-check walks the organization's live
  contents by hash from a stored cursor (`rescan_cursor`, 50 per batch, 4
  batches per tick): cached text is evaluated in place; content never
  extracted is queued for extraction, and its verdict follows.
- After an upgrade that **reads more** out of files, every file is read and
  checked again (the worker's startup, `EXTRACTOR_VERSION`). Until its turn
  a file keeps the verdict it has. AI apps wait for the new one: they get
  text only when the verdict is newer than the text.
- Until a content has a verdict for the current version it counts as not
  checked (`not_scanned`) and stays inside. A newly uploaded file is
  therefore held back from outsiders for the seconds it takes to index.
- Verdicts of contents no live file uses are swept hourly, with the
  extraction cache.

## Labels by hand

`GET`/`PUT /api/files/{id}/label`, `{"label": "confidential"}` or
`{"label": null}`:

| Change | Needs |
|---|---|
| read the label and whether the file may leave | `Read` on the file |
| set or raise a label | `Update` (edit rights) |
| lower or remove a label | `Manage` (owners) |
| record a review (`"review": true`) | the administrator role |

A person's label never lowers what a rule found: the stronger of the two
counts. A **review** is an administrator's decision about the file's
current content: their label then decides alone, whatever the rules found
(to clear a false positive, or to keep a file in). The review is tied to
the content hash, so any later edit ends it. Labels are on the file, so
they follow renames and moves, and a copy carries its source's label
(`copy_file_satellites`).

`GET /api/admin/tenant/dlp/findings?label=…&after=…&limit=…` lists the
organization's live files with a label (by hand, or by a rule of the
current version), in file-id order, with match counts.

## The decision

`decide_egress`, in order:

1. An administrator's review of the current content decides alone.
2. A label by hand that keeps files in: `labelled`.
3. No verdict for the current version: `not_scanned`.
4. A rule's label that keeps files in: `matched_rule`.
5. With `unreadable: block`: no text, `unreadable`; more text than was
   checked, `partly_read`.
6. Otherwise the file may leave.

With a policy on, an earlier **version** of a file never goes out
(`old_version`): versions carry no verdict, and the current content says
nothing about what was removed. A policy that cannot be read, or a policy
on where the server cannot check content, refuses everything
(`dlp_unavailable`).

## Where it is enforced

The authorization engine (`PgAclEngine`) is where every door reads a
file, so the check sits there once:

- `check` turns a granted `Read` on a `File` into a refusal for an
  outside caller when the file may not leave. Download, preview and
  thumbnail, metadata, WOPI, collaborative editing and search results all
  go through it. The refusal looks like any other missing grant: `404`.
- `check_files_read_batch` filters the same way, one query per page.
- Folder listings hide, from outside callers, the files they may not
  receive: a name can say as much as the content. In
  `FolderService::list_resources_paged_with_perms` a page may then be
  shorter than its limit; the cursor is unchanged. In
  `FileRetrievalService` (`GET /api/files?folder_id=` and the WebDAV
  listing, which people at a [partner organization](partner-sharing.md)
  read through `/ocm/dav`) a page is filled up instead, because its
  callers take a short one for the last.

Doors that hand out a whole folder at once check every live file under
it (one streamed `ltree` walk that stops at the first file kept in):

| Door | Outcome when something inside must stay in |
|---|---|
| `POST /api/shares` (public link, file or folder), and `PUT /api/shares/{id}` when it opens the link wider | `403 DataProtectionBlocked` |
| `POST /api/grants`, `PUT /api/grants/role` to an external user | `403 DataProtectionBlocked` |
| a file link's landing `GET /api/s/{token}` and its password check | `403 DataProtectionBlocked` |
| `GET /api/folders/{id}/download` (ZIP) for an outside caller | `403 DataProtectionBlocked` |
| batch ZIP (`/api/batch/download`) | the folder is left out of the ZIP |
| `GET /api/files/{id}/versions/{v}/content` for an outside caller | `403 DataProtectionBlocked` |

An [AI app](ai-connector.md) comes in as a member, whom the engine does
not hold up, so `AiFilesService` asks for itself, for every file in every
answer: a file kept inside is missing from search and folders, and
reading it is refused with the reason. The text is taken by the content hash
that was judged.

A folder link made before the policy still lands (its folder may hold
files that can leave); what it shows and serves is filtered as above.
Upload-only drop links hand nothing out and are not checked.

## Audit

| `event` | `reason` | When |
|---|---|---|
| `dlp.denied` | `matched_rule`, `labelled`, `not_scanned`, `unreadable`, `partly_read`, `old_version`, `dlp_unavailable` | a file or folder was kept from an outside caller; fields `audience` (`public_link`, `external_user`, `ai_app`), the subject, the resource and the file |
| `dlp.label_set` | | a label was set, changed or removed (`from`, `to`, `review`) |
| `tenancy.dlp_policy_set` | | an organization's policy changed (version, counts) |
| `tenancy.dlp_policy_rejected` | `invalid`, `unavailable`, `label_in_use` | a policy change was refused |

A listing that hides files logs one `dlp.denied` per hidden file.

## Multiple organizations

The policy, the verdicts and the labels are rows of the organization,
under row-level security; verdicts are keyed by organization as the
extraction cache is, so the same bytes in two organizations are judged
by each one's own policy. The policy is cached per organization for 15 s
in each process; the process that changed it sees the change at once.
Details: [Multi-Tenancy](/architecture/multi-tenancy) § Data protection.

## Known limits

- External mounts are outside DLP: their files have no content hash and
  are not indexed.
- "Shared with me" still lists, to an external user, the names of files
  granted to them before the policy; they cannot open them.
- Drive membership is not checked when it is given (a drive can hold any
  number of files); a guest member's reads are.
- An external user who uploads a file the policy keeps inside (into a
  folder shared with them) cannot read it back.
- A refused email grant may still have created the guest's account (the
  account is made before the grant is checked, as for the drive's
  external-sharing rule).
- `us_ssn` finds formatted numbers only.
- Only text up to the 1 MiB cap is checked; the rest counts as
  `partly_read`.
- A new file is held back from outsiders until its verdict is recorded
  (seconds, longer behind an OCR backlog).
- No quarantine action: a rule can label a file and keep it inside, but
  not take it away from members.

## Tests

- Unit: the detectors (`src/domain/services/dlp_detectors.rs`, synthetic
  test numbers only), the decision (`src/domain/entities/dlp.rs`), the
  service's refusals and caching (`dlp_service.rs`), the partial-text rule
  (`content_index_worker.rs`).
- `tests/api/dlp.hurl`: the policy endpoints, the re-check, verdicts for a
  card number, clean text and an unreadable file, every door above, a
  share visitor with no session, labels by hand, a review, the
  `unreadable` switch, and off again.
- `tests/multitenant/97_dlp.hurl`: one organization's policy refuses its
  own outsiders and nobody else's.
