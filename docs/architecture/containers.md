# Containers: Podman First, Docker Second

OxiNimbus ships as a plain **OCI image** built from the repository's
`Dockerfile`. **Podman is the first engine**: the image is built, run and
documented with Podman before Docker. **Docker is second** and keeps working
with the same files. Decided by Coleman, 2026-12-22 ("OCI that is podman first
and docker second").

This page is for whoever changes the image, the Compose file or the Quadlet
units. Install steps are in the [README](../../README.md#quick-start) and in
[`deploy/podman/`](../../deploy/podman/README.md).

## What each engine reads

| File                          | Podman                                     | Docker                         |
| ----------------------------- | ------------------------------------------ | ------------------------------ |
| `Dockerfile`                  | `podman build` (reads `Containerfile` first, then `Dockerfile`) | `docker build`                 |
| `.dockerignore`               | read (after a `.containerignore`, which we don't have) | read                           |
| `docker-compose.yml`          | `podman compose`, with podman-compose or docker-compose as the provider | `docker compose`               |
| `deploy/podman/*.container`, `*.volume`, `*.network` | Quadlet (systemd), Podman 4.9+ | not used                       |

The file names stay as they are on purpose: both engines find them without
a `-f`. `docker build` does not look for a `Containerfile`, so renaming the
Dockerfile would cost every Docker user a flag, and a symlink between the two
names breaks on a Windows checkout. `compose.yaml` would work for both, but
scripts that pass `-f docker-compose.yml` would break, and keeping upstream
OxiCloud's names keeps its merges clean.

## Rules for the image

1. **Only instructions the OCI image format carries.** No `HEALTHCHECK`,
   `SHELL` or `ONBUILD`: Podman builds OCI images by default and drops them
   with a warning, so a Podman-built and a Docker-built image would behave
   differently. (`podman build --format docker` keeps them, but the result
   is then a Docker image, not an OCI one.) The health check is declared
   where the container is run:
   `healthcheck:` in `docker-compose.yml` and `HealthCmd=` in
   `deploy/podman/oxinimbus.container`, both on `/ready`. (Kubernetes never
   read the image's health check; the Helm chart declares no probes.)
2. **Fully qualified image names**, `docker.io/library/postgres:…` rather
   than `postgres:…`, in the Dockerfile, the Compose files and the units.
   Podman resolves a short name through `registries.conf`; with
   `short-name-mode = "enforcing"` (Fedora, RHEL and the Podman Desktop
   machine) an ambiguous name fails when there is no terminal to ask on, as in
   `podman compose up -d` or a systemd unit. Docker accepts the qualified
   form unchanged.
3. **The local image is `localhost/oxinimbus:local`.** Podman stores a local
   build under `localhost/` anyway, so naming it that way gives the same name
   in `podman images`, in Compose (`pull_policy: build`) and in Quadlet
   (`Pull=never`). Nothing pulls it from a registry: OxiNimbus publishes no
   image yet, and pulling upstream's image by mistake once ran OxiCloud in
   place of this fork.
4. **Every `ARG` the build reads has a default**, so `podman build` prints no
   "missing build argument" warning.
5. **Build features both builders support.** `RUN --mount=type=cache`,
   `COPY --chmod`, `ARG` in `FROM` and `TARGETARCH` work in Buildah (Podman)
   and BuildKit (Docker). Check a new BuildKit feature against
   `podman build` before using it.

## Users and volumes

The image starts as root, fixes the owner of `/app/storage` and drops to the
`oxicloud` user (UID 1001) with `su-exec` (`entrypoint.sh`). That path is the
same under both engines:

- **Rootless Podman** (the default in `deploy/podman/`): the container's root
  is the user who runs Podman, so the start-as-root step has no host
  privilege. UID 1001 maps into that user's `/etc/subuid` range.
- **Files in a host folder**: `UserNS=keep-id:uid=1001,gid=1001` makes the
  host user appear as UID 1001 inside. The container then starts as UID 1001,
  the entrypoint skips the ownership fix, and the files on the host belong to
  the host user.
- **Docker**: `PUID`/`PGID` or `user:` as before
  ([deployment guide](../config/deployment.md#matching-the-storage-volumes-uidgid)).

## Two run definitions

`docker-compose.yml` and the Quadlet units describe the same containers, in
two formats that no tool converts between reliably. They share what a
settings file depends on:

- the host names the server's settings use: `postgres`, `tika`, `clamav`,
  `collabora`, `onlyoffice` (Compose service names; Quadlet network
  aliases), and `oxicloud`, by which the Office editors call the server;
- the image tags of everything but the server;
- the health probe (`/ready`), the ClamAV `StreamMaxLength`, and the
  settings and start options of the Office editors.

Change one, change the other. Each file says so next to its image tags, and
`just check-containers` (`scripts/check-container-files.mjs`) fails when
they drift, when an image name is short, or when the Dockerfile uses an
instruction the OCI format drops.
Quadlet keeps the database password in a Podman secret instead of the
settings file; Compose has no equivalent that also works with Docker, so it
keeps `POSTGRES_PASSWORD` in `.env`.

## Build memory

A release build compiles the server as one unit with link-time optimisation
(`codegen-units = 1`): about an hour on 4 cores, with the compiler peaking at
about 7.4 GB of memory. Two builds at once do not fit in 16 GB.

The compiler (Alpine's musl toolchain) also maps memory in many small pieces:
it peaked at about 81,600 memory maps, more than the kernel's default limit of
65,530. A host that keeps that default can stop the build with
`rustc-LLVM ERROR: out of memory` while memory is free. Raising
`vm.max_map_count` (`sudo sysctl -w vm.max_map_count=1048576`, the value
Fedora and Arch ship) fixes it. The README says so next to the build step.

## Tested

2026-12-22, on Ubuntu 24.04 with 4 cores and 16 GB, Podman 4.9.3 (Buildah
1.33, netavark, runc), podman-compose 1.6.0, Docker 29.10.1 with Compose
5.8.1:

- `podman build` produces an OCI image (OCI manifest and config, no health
  check) with no warnings. That build passed at the default memory-map
  limit.
- Rootless, as an ordinary user, the commands the Quadlet units generate
  (`quadlet -dryrun`) start PostgreSQL with the password from a Podman
  secret, then the server, which turns healthy on `/ready`; the settings
  steps in `deploy/podman/README.md` were followed as written. A 3 MB WebDAV
  upload downloads unchanged. With both add-ons, Tika answers by its network
  alias and an EICAR test file is refused and kept in quarantine. The backup
  commands (`pg_dump`, `podman volume export`) work. systemd itself was not
  available, so health checks and restarts were run by hand.
- 2026-12-27, the Office editors, Podman 4.9.3 rootless (the units'
  generated commands) and `docker compose`: both editors open, save and sign
  their requests; stopping either with a document open stores it (Collabora
  in 3 s, ONLYOFFICE in 31 s, hence the two minutes it is given).
- `podman compose` with podman-compose and with docker-compose as the
  provider starts the stack, waits for a healthy database, and starts both
  add-on profiles. podman-compose rebuilds only with `--build`.
- `docker build` (through `docker compose build`) produces the image once
  `vm.max_map_count` is raised; it stopped twice at the default limit (see
  above). `docker compose up` runs both the Docker-built and the Podman-built
  image: healthy, and the upload test passes.
