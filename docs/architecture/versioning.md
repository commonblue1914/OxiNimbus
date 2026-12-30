# Versions and Releases

OxiNimbus has its own version numbers, starting at **0.1.0**. They do not
continue OxiCloud's (0.10.1 when the fork began): a 0.11 from here would read
as one of OxiCloud's releases, and it isn't one.

This page is for whoever cuts a release or changes how the server learns its
version. What changed in each release is in the
[changelog](../../CHANGELOG.md).

## What the numbers mean

| Version        | Means                                                              |
| -------------- | ------------------------------------------------------------------ |
| `0.1.1`, `0.1.2` | fixes only                                                       |
| `0.2.0`, `0.3.0` | new features; may change settings or behaviour, said in the changelog |
| `1.0.0`        | not before OxiNimbus has run in production for a while, a restore from backup has been proven, and someone independent has reviewed its security |

A leading `0` says what it says everywhere: early, and still allowed to
change. Tags are `v0.1.0`; everything else writes the number without the `v`.

## 0.1.0 is lower than OxiCloud's 0.10.1, and nothing minds

Checked when 0.1.0 was chosen (2026-12-28), because an install that moves from
OxiCloud 0.10.1 to OxiNimbus 0.1.0 sees its version number go down:

- **Upgrades** are driven by sqlx migrations, which are ordered by their own
  timestamps and checksums. No code reads the application version to decide
  what to migrate.
- **Clients** never see it. The Nextcloud desktop and mobile clients compare
  versions, but they read the Nextcloud version OxiNimbus claims to be in
  `status.php` and the capabilities (`status_handler.rs`), which is a fixed
  number of its own.
- **The server** only displays it: the About dialog, the admin page,
  `/api/version`, `oxicloud --version`, the startup line, the MCP
  `serverInfo` and the `info.version` of the two API descriptions. Nothing
  compares two versions, and there is no update check that asks GitHub for a
  newer release.
- **Upstream's tags are not in this repository.** OxiNimbus has only its own
  tags. Keep it that way: fetch upstream with `--no-tags`
  (`git fetch --no-tags upstream main`). With upstream's tags present,
  `git describe` finds `v0.10.1` and a build from a checkout calls itself
  `0.10.1-…`.

## Where the server gets its version

`build.rs` works it out at compile time, from the first of these that
answers:

1. `OXICLOUD_VERSION` in the build's environment (a `--build-arg` of the
   same name for the image);
2. the tag name, on a CI build of a tag;
3. `git describe --tags --dirty=-dirty`: `0.1.0` on the tagged commit,
   `0.1.0-3-g4f12bd25` three commits later;
4. the `version` in `Cargo.toml`.

The image build has no `.git/` in its context, so `podman compose up` and
`podman build` end at step 4. **That makes `Cargo.toml` the version an
ordinary install reports**, and the one place the number is written down.

This is where OxiNimbus differs from OxiCloud, which pins `Cargo.toml` at
`0.0.0`, asks `git describe` for `--always`, and falls back to
`0.0.0-unknown`. That works upstream because its CI passes the version into
every image it publishes. OxiNimbus publishes no image, so every install
built the documented way reported `0.0.0-unknown`; and a checkout without
tags reported its commit hash, which the API description generators refuse
(`src/common/spec_tag.rs`), so `just gen-openapi` needed `OXICLOUD_VERSION`
set by hand. With the version in `Cargo.toml` and no `--always`, both work
without help. The commit is still stamped separately, as `GIT_HASH`.

`frontend/package.json` and `docs/package.json` stay at `0.0.0`. They are
private packages, nothing reads their version, and the web app shows the
server's.

The Helm chart (`charts/oxicloud`) is still upstream's: its `appVersion` and
image tag name an OxiCloud image. It is renamed and renumbered when
OxiNimbus publishes an image of its own.

## Cutting a release

1. `main` holds everything the release should have, and the full checks pass
   (`AGENTS.md` § Backend Pre-push checks, and the frontend's).
2. In one pull request: set `version` in `Cargo.toml`, let `cargo` update
   `Cargo.lock` (`cargo metadata > /dev/null`), run `just gen-openapi` and
   `just gen-asyncapi` so both API descriptions carry the number, and move
   the changelog's entries under a heading with the version and the date.
3. Tag the merge commit `vX.Y.Z` and publish the GitHub release with that
   changelog section as its text. `Cargo.toml` and the tag must agree on
   that commit: a checkout reports the tag, an image build reports
   `Cargo.toml`.
   A person publishes it, in GitHub's release form: the cloud sessions
   that prepare a release may not create tags or releases. Choose the
   commit as the tag's target by hand when `main` has moved on, as it had
   for 0.1.0, which is tagged on the merge of #36.
4. Afterwards, set `Cargo.toml` to the next version with `-dev`
   (`0.2.0-dev`), so an image built from `main` between releases does not
   call itself the release.

**Before pushing a tag, look at the repository's Actions tab.** The
workflows inherited from OxiCloud start on any `v*` tag: `release.yml`
publishes a GitHub release with generated notes, `docker-publish.yml` builds
and pushes an image named `oxicloud` to the owner's GitHub container
registry (and to Docker Hub when a token is set), and
`release-binaries.yml` attaches binaries named `oxicloud-…`. No commit of
this repository had a workflow run when 0.1.0 was prepared, and the README
says OxiNimbus publishes no image or binaries. If Actions has been turned on
since, a tag publishes all three under OxiCloud's name.
