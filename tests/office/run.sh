#!/usr/bin/env bash
# Office editing against the editors it is meant to work with: one
# OxiNimbus, one Collabora Online and one ONLYOFFICE Docs, and Chromium
# doing what people do with them.
#
#   tests/office/run.sh            run every step, stop everything
#   KEEP=1 tests/office/run.sh     leave the rig up afterwards
#   tests/office/run.sh up         build the rig, run no step, leave it up
#   tests/office/run.sh walk [..]  run the steps (or the named ones) on a
#                                  rig that is up
#   tests/office/run.sh down       stop what was left up
#
# Prints one line per step: ok, or FAILED with the reason. Exit status: 0
# when every step passed, 1 when one failed, 2 when the rig could not be
# built. What it needs, and what the steps are: README.md.
#
# Everything it starts is named office-interop-* and is stopped on exit,
# also after a failure or Ctrl-C. Logs and saved files stay under
# /var/tmp/office-interop; the next run deletes them. Made-up data only.
set -uo pipefail
export LC_ALL=C

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
export WORK="${OFFICE_WORK:-/var/tmp/office-interop}"
ENGINE="${CONTAINER_ENGINE:-$(command -v podman || command -v docker || true)}"
BIN="${OFFICE_BIN:-$ROOT/target/debug/oxicloud}"

COLLABORA_IMAGE="${OFFICE_COLLABORA_IMAGE:-docker.io/collabora/code:latest}"
ONLYOFFICE_IMAGE="${OFFICE_ONLYOFFICE_IMAGE:-docker.io/onlyoffice/documentserver:latest}"
PG_IMAGE="${OFFICE_PG_IMAGE:-docker.io/library/postgres:18.2-alpine3.23}"

PG_PORT="${OFFICE_PG_PORT:-5545}"
NIMBUS_PORT="${OFFICE_NIMBUS_PORT:-8186}"
COLLABORA_PORT="${OFFICE_COLLABORA_PORT:-9981}"
ONLYOFFICE_PORT="${OFFICE_ONLYOFFICE_PORT:-9982}"

# People use `localhost`, the editors live on `127.0.0.1` (for a browser
# another site, as in production), and the editors call the server back by
# the name containers have for this machine.
export NIMBUS="http://localhost:$NIMBUS_PORT"
export COLLABORA="http://127.0.0.1:$COLLABORA_PORT"
export ONLYOFFICE="http://127.0.0.1:$ONLYOFFICE_PORT"
CALLBACK="http://host.docker.internal:$NIMBUS_PORT"
export NIMBUS_LOG="$WORK/oxinimbus.log"
export CONTAINER_ENGINE="$ENGINE" PASSWORD='Made-up-pass-2026!'

# The work directory is deleted and rebuilt by every run. Refuse a setting
# that points anywhere this script did not make.
case "$(basename "$WORK")" in
  office-interop*) ;;
  *) echo "rig: OFFICE_WORK must name a directory called office-interop…, not $WORK" >&2; exit 2 ;;
esac

die() { echo "rig: $*" >&2; exit 2; }

wait_for() { # seconds, what, command …
  local limit=$1 what=$2 n=0; shift 2
  until "$@" >/dev/null 2>&1; do
    n=$((n + 1))
    [ "$n" -le "$limit" ] || die "$what did not come up within ${limit}s"
    sleep 1
  done
}

stop_nimbus() {
  local pid
  pid="$(cat "$WORK/oxinimbus.pid" 2>/dev/null)" || return 0
  if tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q office-interop; then
    kill "$pid" 2>/dev/null
    while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
  fi
  rm -f "$WORK/oxinimbus.pid"
}

stop_rig() {
  stop_nimbus
  "$ENGINE" rm -f -v office-interop-collabora office-interop-onlyoffice office-interop-pg >/dev/null 2>&1
  return 0
}

start_nimbus() {
  # Its own name, so that `down` stops this process and no other.
  cp "$BIN" "$WORK/office-interop-oxinimbus" || die "no server binary at $BIN (cargo build --features dev --bin oxicloud)"
  (
    cd "$ROOT" || exit 1
    exec env -i PATH="$PATH" HOME="$HOME" \
      OXICLOUD_DB_CONNECTION_STRING="postgres://postgres:postgres@127.0.0.1:$PG_PORT/oxi_office" \
      OXICLOUD_STORAGE_PATH="$WORK/storage" OXICLOUD_STATIC_PATH="$ROOT/static-dist" \
      OXICLOUD_SERVER_HOST=0.0.0.0 OXICLOUD_SERVER_PORT="$NIMBUS_PORT" OXICLOUD_BASE_URL="$NIMBUS" \
      OXICLOUD_COOKIE_SECURE=false OXICLOUD_JWT_SECRET=office-interop-only-secret-0123456789 \
      OXICLOUD_ENABLE_AUTH=true OXICLOUD_ENABLE_TRASH=true OXICLOUD_ENABLE_FILE_SHARING=true \
      OXICLOUD_AUTH_OPAQUE_MODE=off OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 \
      OXICLOUD_WOPI_ENABLED=true OXICLOUD_WOPI_EDITORS=collabora,onlyoffice \
      OXICLOUD_WOPI_BASE_URL="$CALLBACK" \
      OXICLOUD_WOPI_EDITOR_collabora_DISCOVERY_URL="$COLLABORA/hosting/discovery" \
      OXICLOUD_WOPI_EDITOR_collabora_PROOF=required \
      OXICLOUD_WOPI_EDITOR_onlyoffice_DISCOVERY_URL="$ONLYOFFICE/hosting/discovery" \
      OXICLOUD_WOPI_EDITOR_onlyoffice_PROOF=required \
      RUST_LOG="info,audit=info,oxicloud::wopi=debug,sqlx=warn" \
      "$WORK/office-interop-oxinimbus" >>"$NIMBUS_LOG" 2>&1
  ) &
  echo $! >"$WORK/oxinimbus.pid"
  wait_for 90 OxiNimbus curl -sf "$NIMBUS/api/config"
}

start_rig() {
  [ -n "$ENGINE" ] || die "needs podman or docker"
  [ -s "$ROOT/static-dist/index.html" ] || die "no web app in static-dist/ (cd frontend && npm run build)"
  stop_rig
  rm -rf "$WORK"
  mkdir -p "$WORK/keys" "$WORK/storage" "$WORK/saved"

  # Collabora makes no signing key by itself in a container; without one it
  # does not sign, and PROOF=required refuses it.
  openssl genrsa -traditional -out "$WORK/keys/proof_key" 2048 2>/dev/null || die "openssl"
  ssh-keygen -y -f "$WORK/keys/proof_key" >"$WORK/keys/proof_key.pub" 2>/dev/null || true
  chmod 644 "$WORK/keys/"*
  # As we ship it, but not waiting five minutes for it to save.
  cp -r "$ROOT/deploy/onlyoffice" "$WORK/onlyoffice"
  sed -i 's/"5m"/"30s"/; s/"1m"/"5s"/' "$WORK/onlyoffice/autosave.json"

  "$ENGINE" run -d --name office-interop-pg -p "127.0.0.1:$PG_PORT:5432" \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=oxi_office "$PG_IMAGE" >/dev/null || die "PostgreSQL"
  "$ENGINE" run -d --name office-interop-collabora -p "127.0.0.1:$COLLABORA_PORT:9980" \
    --add-host host.docker.internal:host-gateway \
    -v "$WORK/keys/proof_key:/etc/coolwsd/proof_key:ro" \
    -v "$WORK/keys/proof_key.pub:/etc/coolwsd/proof_key.pub:ro" \
    -e "aliasgroup1=$CALLBACK" -e DONT_GEN_SSL_CERT=1 \
    "$COLLABORA_IMAGE" \
    --o:ssl.enable=false --o:ssl.termination=false --o:net.proto=IPv4 \
    --o:net.content_security_policy="frame-ancestors $NIMBUS" --o:welcome.enable=false \
    ${OFFICE_COLLABORA_PARAMS:---o:security.seccomp=false --o:mount_jail_tree=false} \
    >/dev/null || die "Collabora Online"
  "$ENGINE" run -d --name office-interop-onlyoffice -p "127.0.0.1:$ONLYOFFICE_PORT:80" \
    --add-host host.docker.internal:host-gateway \
    -e WOPI_ENABLED=true -e JWT_SECRET=office-interop-only -e ALLOW_PRIVATE_IP_ADDRESS=true \
    -e "IP_FILTER_RULES=allow host.docker.internal" \
    -v "$WORK/onlyoffice:/oxinimbus:ro" --entrypoint /bin/bash \
    "$ONLYOFFICE_IMAGE" /oxinimbus/start.sh >/dev/null || die "ONLYOFFICE Docs"

  wait_for 60 PostgreSQL "$ENGINE" exec office-interop-pg pg_isready -U postgres -d oxi_office -h 127.0.0.1
  wait_for 120 "Collabora Online" curl -sf "$COLLABORA/hosting/discovery"
  wait_for 240 "ONLYOFFICE Docs" curl -sf "$ONLYOFFICE/hosting/discovery"
  start_nimbus
  curl -sf -o /dev/null -X POST "$NIMBUS/api/setup" -H 'Content-Type: application/json' \
    -d "{\"username\":\"alex\",\"email\":\"alex@example.com\",\"password\":\"$PASSWORD\"}" || die "the first account"
}

walk() { NODE_PATH="${NODE_PATH:-$(npm root -g 2>/dev/null)}" node "$HERE/walk.mjs" "$@"; }

case "${1:-run}" in
  down) stop_rig; echo "stopped" ;;
  up) start_rig; echo "up: $NIMBUS  $COLLABORA  $ONLYOFFICE" ;;
  restart) stop_nimbus; start_nimbus; echo "OxiNimbus restarted" ;;
  walk) shift; walk "$@" ;;
  run)
    trap '[ "${KEEP:-0}" = 1 ] || stop_rig' EXIT
    trap 'exit 130' INT TERM
    start_rig
    walk
    ;;
  *) die "unknown command $1" ;;
esac
