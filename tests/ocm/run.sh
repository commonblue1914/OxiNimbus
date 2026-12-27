#!/usr/bin/env bash
# Partner sharing against the server it is meant to work with: one
# OxiNimbus and one OpenCloud 9.1.1, each behind TLS under its own name,
# exchanging invitations and shares over Open Cloud Mesh in both
# directions.
#
#   tests/ocm/run.sh            run everything, stop everything
#   KEEP=1 tests/ocm/run.sh     leave both servers up afterwards
#   tests/ocm/run.sh down       stop what a KEEP=1 run left up
#
# From a clean state it starts a PostgreSQL, the existing
# `target/debug/oxicloud` as https://nimbus.test (one organization), an
# OpenCloud 9.1.1 as https://opencloud.test, a Caddy that terminates TLS
# for both with its own throwaway authority, and a recording pass-through
# (tap.mjs) between Caddy and each server. Then it walks the steps of
# README.md and prints one line per step: ok, FAILED with the reason, or
# "not run" when an earlier step it needs failed. Exit status is 0 when
# every step passed, 1 when any step failed or was not run, 2 when the rig
# itself could not be built.
#
# Step 1d starts the same binary a second time for a few seconds, with a
# trust store that lacks the rig's authority, to show that the first one
# verifies certificates.
#
# Everything it starts is named ocm-interop-* and is stopped on exit,
# also after a failure or Ctrl-C. Bodies, logs and the recorded exchanges
# stay under /var/tmp/ocm-interop for reading; the next run deletes them.
# Synthetic data only: made-up people, made-up files, throwaway secrets.
#
# Needs: Docker, curl, jq, node 18+, a built `target/debug/oxicloud`
# (cargo build --features dev --bin oxicloud), and the right to add two
# names to /etc/hosts when they are missing (it prints what it added).
# It builds nothing and touches no container but its own three.
set -uo pipefail
export LC_ALL=C

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
WORK="${OCM_INTEROP_WORK:-/var/tmp/ocm-interop}"
OUT="$WORK/out"
FIX="$WORK/fixtures"
BIN="${OCM_INTEROP_BIN:-$ROOT/target/debug/oxicloud}"
NODE="${OCM_INTEROP_NODE:-node}"
KEEP="${KEEP:-0}"

OPENCLOUD_IMAGE="${OCM_INTEROP_OPENCLOUD_IMAGE:-mirror.gcr.io/opencloudeu/opencloud:9.1.1}"
CADDY_IMAGE="${OCM_INTEROP_CADDY_IMAGE:-mirror.gcr.io/library/caddy:2-alpine}"
PG_IMAGE="${OCM_INTEROP_PG_IMAGE:-mirror.gcr.io/library/postgres:18.2-alpine3.23}"

# Names, and where each thing listens. Caddy answers each name on its own
# loopback address for this script and on the Docker bridge gateway for
# OpenCloud, which runs in the bridge network (README.md, "Layout").
NIMBUS_HOST=nimbus.test
OPENCLOUD_HOST=opencloud.test
NIMBUS_IP=127.0.0.3
OPENCLOUD_IP=127.0.0.2
PG_PORT="${OCM_INTEROP_PG_PORT:-5544}"
NIMBUS_PORT="${OCM_INTEROP_NIMBUS_PORT:-8196}"
NIMBUS_TAP_PORT="${OCM_INTEROP_NIMBUS_TAP_PORT:-8197}"
OPENCLOUD_TAP_PORT="${OCM_INTEROP_OPENCLOUD_TAP_PORT:-8198}"
OPENCLOUD_PORT="${OCM_INTEROP_OPENCLOUD_PORT:-8199}"
# Step 1d only: the second OxiNimbus, and the trust store it gets (the
# system's roots, which do not hold the rig's authority).
UNTRUSTING_PORT="${OCM_INTEROP_UNTRUSTING_PORT:-8200}"
SYSTEM_ROOTS="${OCM_INTEROP_SYSTEM_ROOTS:-/etc/ssl/certs/ca-certificates.crt}"

NIMBUS="https://$NIMBUS_HOST"
OPENCLOUD="https://$OPENCLOUD_HOST"
CA="$WORK/caddy-root.crt"
TAP="$WORK/tap.jsonl"
NIMBUS_LOG="$WORK/logs/oxinimbus.log"
UNTRUSTING_LOG="$WORK/logs/oxinimbus-untrusting.log"
EVIDENCE="$WORK/evidence.txt"

# The work directory is deleted and rebuilt by every run. Refuse a
# setting that points anywhere this script did not make.
case "$(basename "$WORK")" in
  ocm-interop*) ;;
  *)
    echo "rig: OCM_INTEROP_WORK must name a directory called ocm-interop… (every run deletes it), not $WORK" >&2
    exit 2
    ;;
esac

C_PG=ocm-interop-pg
C_CADDY=ocm-interop-caddy
C_OPENCLOUD=ocm-interop-opencloud

# OpenCloud's built-in sharing roles (unifiedRoleDefinition ids).
ROLE_VIEWER=b1e2218d-eef8-4d4c-b82d-0f1a1b48f3b5
ROLE_EDITOR=fb6c3e19-e378-47e5-b277-9732f9de6e21

# ── stopping ────────────────────────────────────────────────────────────

# Stops only what this script starts: the processes whose pid files it
# wrote (and only while they still carry its name), and its three
# containers by their exact names.
stop_pid() { # pid file
  local pid n
  [ -f "$1" ] || return 0
  pid="$(cat "$1" 2>/dev/null)"
  if [ -n "$pid" ] && [ -r "/proc/$pid/cmdline" ] && tr '\0' ' ' <"/proc/$pid/cmdline" | grep -q 'ocm-interop'; then
    kill "$pid" 2>/dev/null
    n=0
    while kill -0 "$pid" 2>/dev/null && [ "$n" -lt 50 ]; do
      sleep 0.2
      n=$((n + 1))
    done
    kill -9 "$pid" 2>/dev/null
  fi
  rm -f "$1"
}
stop_rig() {
  stop_pid "$WORK/oxinimbus-untrusting.pid"
  stop_pid "$WORK/oxinimbus.pid"
  stop_pid "$WORK/tap.pid"
  docker rm -f -v "$C_OPENCLOUD" "$C_CADDY" "$C_PG" >/dev/null 2>&1
  return 0
}

if [ "${1:-}" = down ]; then
  stop_rig
  echo "stopped: $C_OPENCLOUD, $C_CADDY, $C_PG, the tap and OxiNimbus (whichever were up)"
  exit 0
fi

RIG_STARTED=0
RIG_BROKEN=0
on_exit() {
  local status=$?
  trap - EXIT INT TERM
  if [ "$RIG_STARTED" = 1 ] && [ "$RIG_BROKEN" = 0 ] && [ "$KEEP" = 1 ]; then
    echo
    echo "KEEP=1: both servers are still running."
    echo "  OxiNimbus  $NIMBUS   admin / AdminExamplePass1!   ada / AdaExamplePass1!   grace / GraceSamplePass1!"
    echo "  OpenCloud  $OPENCLOUD   admin / admin, and the demo users alan, mary, lynn (password demo)"
    echo "  curl needs: --noproxy '*' --cacert $CA"
    echo "  recorded exchanges: $TAP   OxiNimbus log: $NIMBUS_LOG"
    echo "Stop them with: $0 down"
  elif [ "$RIG_STARTED" = 1 ]; then
    stop_rig
  fi
  exit "$status"
}
trap on_exit EXIT
trap 'exit 130' INT TERM

# ── small tools ─────────────────────────────────────────────────────────

die() {
  echo "rig: $*" >&2
  RIG_BROKEN=1
  exit 2
}
note() { printf '%s\n' "$*" >>"$EVIDENCE"; }
now_ms() {
  local t="${EPOCHREALTIME/[.,]/}"
  echo "$((t / 1000))"
}
enc() { jq -rn --arg v "$1" '$v|@uri'; }
db() { docker exec -i "$C_PG" psql -U oxinimbus -d oxinimbus -At -c "$1" 2>/dev/null; }
bare() { curl -sS --noproxy '*' --cacert "$CA" --max-time 120 "$@"; }
as() { printf 'Authorization: Bearer %s' "$1"; }
# For ok_if, which takes one command: a status that is a real refusal (an
# answer in the 400s or 500s; "000", no answer at all, is not one), the
# reverse of a command, and a log without its colour codes.
refusal() { case "$1" in 4[0-9][0-9] | 5[0-9][0-9]) return 0 ;; *) return 1 ;; esac }
not() { ! "$@"; }
same() { [ -n "$1" ] && [ "$1" = "$2" ]; }
plain() { sed 's/\x1b\[[0-9;]*m//g' "$1" 2>/dev/null; }

# call NAME curl-arguments…: one request. Status lands in $STATUS, the
# body in $BODY (= $OUT/NAME.body), the answer's headers beside it.
STATUS=000
BODY=/dev/null
call() {
  local name="${1//\//_}"
  shift
  BODY="$OUT/$name.body"
  STATUS="$(curl -sS --noproxy '*' --cacert "$CA" --max-time 120 -o "$BODY" \
    -D "$OUT/$name.headers" -w '%{http_code}' "$@" 2>"$OUT/$name.err")"
  [ -n "$STATUS" ] || STATUS=000
  [ -f "$BODY" ] || : >"$BODY"
  note "   $name: status $STATUS"
}

# The recording: everything that passed between Caddy and either server
# since the last `mark`, and OxiNimbus's audit lines since then.
TAPMARK=0
AUDITMARK=0
mark() {
  TAPMARK="$(wc -l <"$TAP" 2>/dev/null || echo 0)"
  AUDITMARK="$(wc -l <"$NIMBUS_LOG" 2>/dev/null || echo 0)"
}
tap_since() { tail -n +"$((TAPMARK + 1))" "$TAP" 2>/dev/null | jq -c "$@" 2>/dev/null; }
# tap_wait SECONDS FILTER: the first matching exchange, waiting for it.
tap_wait() {
  local tries=$(($1 * 5)) hit
  while :; do
    hit="$(tap_since "select($2)" | head -n 1)"
    if [ -n "$hit" ]; then
      printf '%s\n' "$hit"
      return 0
    fi
    tries=$((tries - 1))
    [ "$tries" -le 0 ] && return 1
    sleep 0.2
  done
}
audit_since() {
  tail -n +"$((AUDITMARK + 1))" "$NIMBUS_LOG" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' | grep -a ' audit: '
}
# header_sent EXCHANGE NAME: a request header of one recorded exchange.
header_sent() {
  jq -r --arg h "$2" '.request_headers | map(select((.[0]|ascii_downcase) == $h)) | .[0][1] // empty' <<<"$1" 2>/dev/null
}
# door_served PATH BYTES SECRET: did OxiNimbus's door answer a GET for
# that path, made with that share's secret, 200 with that many bytes?
door_served() {
  [ -n "$(tap_since --arg u "$1" --argjson n "$2" --arg a "Bearer $3" \
    'select(.to=="nimbus" and .method=="GET" and .url==$u and .status==200 and .response_body.bytes==$n
       and ((.request_headers | map(select((.[0]|ascii_downcase)=="authorization")) | .[0][1]) == $a))')" ]
}
# audit_wait SECONDS PATTERN: the first audit line that matches, waiting for it.
audit_wait() {
  local tries=$(($1 * 5)) hit
  while :; do
    hit="$(audit_since | grep -a -E -m 1 -- "$2")"
    if [ -n "$hit" ]; then
      printf '%s\n' "$hit"
      return 0
    fi
    tries=$((tries - 1))
    [ "$tries" -le 0 ] && return 1
    sleep 0.2
  done
}
event_of() { sed 's/^.*event=/event=/' <<<"$1"; }

# ── one line per step ───────────────────────────────────────────────────

FAILED=0
NOT_RUN=0
PASSED=0
STEP=""
TITLE=""
ERR=""
SEEN=""
begin() {
  STEP="$1"
  TITLE="$2"
  ERR=""
  SEEN=""
  note ""
  note "== $STEP $TITLE"
  mark
}
# ok_if "what was seen (and what was wanted)" command…
ok_if() {
  local what="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    note "   ok: $what"
  else
    ERR="${ERR:+$ERR; }$what"
    note "   NOT: $what"
  fi
  return 0
}
seen() {
  SEEN="${SEEN:+$SEEN; }$1"
  note "   seen: $1"
}
end() {
  if [ -z "$ERR" ]; then
    PASSED=$((PASSED + 1))
    printf 'ok       %-3s %s (%s)\n' "$STEP" "$TITLE" "$SEEN"
  else
    FAILED=$((FAILED + 1))
    printf 'FAILED   %-3s %s -- %s\n' "$STEP" "$TITLE" "$ERR"
  fi
}
not_run() {
  NOT_RUN=$((NOT_RUN + 1))
  note "   not run: $3"
  printf 'not run  %-3s %s -- %s\n' "$1" "$2" "$3"
}

# ── the rig ─────────────────────────────────────────────────────────────

port_busy() { (exec 3<>"/dev/tcp/$1/$2") 2>/dev/null; }

nimbus_login() {
  bare -X POST "$NIMBUS/api/auth/login" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg u "$1" --arg p "$2" '{username:$u,password:$p}')" 2>/dev/null
}

rig_up() {
  local tool gateway port ip added="" n newer

  for tool in docker curl jq cmp base64 "$NODE"; do
    command -v "$tool" >/dev/null 2>&1 || die "missing tool: $tool"
  done
  [ -x "$BIN" ] || die "no server binary at $BIN (cargo build --features dev --bin oxicloud)"
  docker info >/dev/null 2>&1 || die "Docker is not reachable"

  stop_rig # what an interrupted or KEEP=1 run of this script left behind
  rm -rf "$WORK" 2>/dev/null
  [ ! -e "$WORK" ] || die "cannot clear $WORK (files of an earlier run belong to another user?)"
  mkdir -p "$OUT" "$FIX" "$WORK/logs" "$WORK/caddy/data" "$WORK/caddy/config" \
    "$WORK/nimbus-storage" "$WORK/opencloud/config" "$WORK/opencloud/data" || die "cannot create $WORK"
  : >"$EVIDENCE"
  : >"$TAP"

  # The run proves the binary, not the tree. Say so when the tree has
  # moved on since the binary was built (this script builds nothing).
  newer="$(find "$ROOT/src" "$ROOT/migrations" -type f -newer "$BIN" 2>/dev/null | wc -l | tr -d ' ')"
  note "server binary: $BIN, built $(date -u -r "$BIN" '+%F %T UTC' 2>/dev/null); files under src/ and migrations/ changed since: $newer"
  if [ "$newer" != 0 ]; then
    echo "rig: note: $newer files under src/ and migrations/ are newer than the server binary; this run tests the binary as it was built, not those changes"
  fi

  gateway="$(docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}' 2>/dev/null)"
  [ -n "$gateway" ] || die "cannot read the Docker bridge gateway address"

  for port in "$PG_PORT" "$NIMBUS_PORT" "$NIMBUS_TAP_PORT" "$OPENCLOUD_TAP_PORT" "$OPENCLOUD_PORT" "$UNTRUSTING_PORT"; do
    port_busy 127.0.0.1 "$port" && die "port $port is in use (see the OCM_INTEROP_*_PORT settings)"
  done
  for ip in "$NIMBUS_IP" "$OPENCLOUD_IP" "$gateway"; do
    port_busy "$ip" 443 && die "$ip:443 is in use"
  done

  if ! grep -Eq "^[[:space:]]*$OPENCLOUD_IP[[:space:]]+$OPENCLOUD_HOST([[:space:]]|\$)" /etc/hosts; then
    echo "$OPENCLOUD_IP $OPENCLOUD_HOST" >>/etc/hosts 2>/dev/null ||
      die "cannot add '$OPENCLOUD_IP $OPENCLOUD_HOST' to /etc/hosts"
    added="$added '$OPENCLOUD_IP $OPENCLOUD_HOST'"
  fi
  if ! grep -Eq "^[[:space:]]*$NIMBUS_IP[[:space:]]+$NIMBUS_HOST([[:space:]]|\$)" /etc/hosts; then
    echo "$NIMBUS_IP $NIMBUS_HOST" >>/etc/hosts 2>/dev/null ||
      die "cannot add '$NIMBUS_IP $NIMBUS_HOST' to /etc/hosts"
    added="$added '$NIMBUS_IP $NIMBUS_HOST'"
  fi
  if [ -n "$added" ]; then
    echo "rig: added to /etc/hosts:$added (left in place; remove by hand if unwanted)"
  else
    echo "rig: /etc/hosts already names $NIMBUS_HOST and $OPENCLOUD_HOST; nothing added"
  fi

  RIG_STARTED=1
  echo "rig: starting PostgreSQL, Caddy, the tap and OxiNimbus"
  docker run -d --name "$C_PG" -e POSTGRES_USER=oxinimbus -e POSTGRES_PASSWORD=oxinimbus \
    -e POSTGRES_DB=oxinimbus -p "127.0.0.1:$PG_PORT:5432" "$PG_IMAGE" >/dev/null ||
    die "PostgreSQL did not start"
  docker run -d --name "$C_CADDY" --network host \
    -v "$HERE/Caddyfile:/etc/caddy/Caddyfile:ro" -v "$WORK/caddy/data:/data" -v "$WORK/caddy/config:/config" \
    -e "OCM_INTEROP_OPENCLOUD_IP=$OPENCLOUD_IP" -e "OCM_INTEROP_NIMBUS_IP=$NIMBUS_IP" \
    -e "OCM_INTEROP_GATEWAY_IP=$gateway" \
    -e "OCM_INTEROP_OPENCLOUD_UPSTREAM=127.0.0.1:$OPENCLOUD_TAP_PORT" \
    -e "OCM_INTEROP_NIMBUS_UPSTREAM=127.0.0.1:$NIMBUS_TAP_PORT" \
    "$CADDY_IMAGE" >/dev/null || die "Caddy did not start"

  # Caddy's own authority signs both names. Each server gets the system
  # roots plus this one, so each really verifies the other's certificate.
  n=0
  until [ -s "$WORK/caddy/data/caddy/pki/authorities/local/root.crt" ]; do
    n=$((n + 1))
    [ "$n" -gt 60 ] && die "Caddy made no certificate authority: $(docker logs --tail 5 "$C_CADDY" 2>&1)"
    sleep 0.5
  done
  cp "$WORK/caddy/data/caddy/pki/authorities/local/root.crt" "$CA"
  cat /etc/ssl/certs/ca-certificates.crt "$CA" >"$WORK/ca-bundle.crt" 2>/dev/null || cp "$CA" "$WORK/ca-bundle.crt"

  "$NODE" "$HERE/tap.mjs" "$TAP" \
    "nimbus=127.0.0.1:$NIMBUS_TAP_PORT=127.0.0.1:$NIMBUS_PORT" \
    "opencloud=127.0.0.1:$OPENCLOUD_TAP_PORT=127.0.0.1:$OPENCLOUD_PORT" >"$WORK/logs/tap.log" 2>&1 &
  echo $! >"$WORK/tap.pid"

  n=0
  until docker exec "$C_PG" pg_isready -U oxinimbus -d oxinimbus -h 127.0.0.1 >/dev/null 2>&1 &&
    db 'select 1' | grep -q 1; do
    n=$((n + 1))
    [ "$n" -gt 60 ] && die "PostgreSQL is not ready"
    sleep 1
  done

  # The server runs from the repository root (it finds its locales
  # there), with a clean environment: no proxy settings, no .env values.
  # The symlink only gives the process a name this script can recognise.
  # OXICLOUD_STATIC_PATH points at nothing on purpose: the run needs no
  # web app, and must not depend on what state ./static-dist is in (a
  # half-built or placeholder index.html there stops the server at boot).
  ln -sf "$BIN" "$WORK/ocm-interop-oxinimbus"
  (
    cd "$ROOT" && exec env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
      OXICLOUD_DB_CONNECTION_STRING="postgres://oxinimbus:oxinimbus@127.0.0.1:$PG_PORT/oxinimbus" \
      OXICLOUD_STORAGE_PATH="$WORK/nimbus-storage" \
      OXICLOUD_STATIC_PATH="$WORK/no-web-app/static" \
      OXICLOUD_JWT_SECRET=ocm-interop-secret-do-not-use-in-prod-32-chars-min \
      OXICLOUD_SERVER_PORT="$NIMBUS_PORT" \
      OXICLOUD_ENABLE_AUTH=true OXICLOUD_ENABLE_OCM=true \
      OXICLOUD_BASE_URL="$NIMBUS" \
      OXICLOUD_OCM_INTERNAL_HOSTS="$OPENCLOUD_HOST" \
      OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 OXICLOUD_RATE_LIMIT_REFRESH_MAX=1000 \
      SSL_CERT_FILE="$WORK/ca-bundle.crt" \
      RUST_LOG="warn,audit=info,oxicloud::ocm=debug" \
      "$WORK/ocm-interop-oxinimbus" >>"$NIMBUS_LOG" 2>&1
  ) &
  echo $! >"$WORK/oxinimbus.pid"
  n=0
  until curl -sf --noproxy '*' -o /dev/null "http://127.0.0.1:$NIMBUS_PORT/api/config"; do
    n=$((n + 1))
    kill -0 "$(cat "$WORK/oxinimbus.pid")" 2>/dev/null || die "OxiNimbus exited: $(tail -n 5 "$NIMBUS_LOG")"
    [ "$n" -gt 120 ] && die "OxiNimbus did not answer within 120 s"
    sleep 1
  done

  # OxiNimbus's first account, and the entry it prints for OpenCloud's
  # list of servers it will talk to. OpenCloud reads that file at start.
  call rig.setup -X POST "$NIMBUS/api/setup" -H 'Content-Type: application/json' \
    --data '{"username":"admin","email":"admin@nimbus.test","password":"AdminExamplePass1!"}'
  [ "$STATUS" = 201 ] || die "OxiNimbus setup answered $STATUS: $(head -c 300 "$BODY")"
  ADMIN_TOKEN="$(nimbus_login admin 'AdminExamplePass1!' | jq -r '.access_token // empty' 2>/dev/null)"
  [ -n "$ADMIN_TOKEN" ] || die "OxiNimbus admin cannot sign in"
  call rig.partners -H "$(as "$ADMIN_TOKEN")" "$NIMBUS/api/admin/tenant/partners"
  jq -e '.opencloud_entry | fromjson | .domain' "$BODY" >/dev/null 2>&1 ||
    die "OxiNimbus printed no entry for OpenCloud's server list (status $STATUS): $(head -c 300 "$BODY")"
  # The entry comes as text meant for pasting; the file is a list of them.
  jq '[.opencloud_entry | fromjson]' "$BODY" >"$WORK/opencloud/config/ocmproviders.json"
  note "ocmproviders.json given to OpenCloud (OxiNimbus's printed entry, wrapped in a list):"
  note "$(jq -c . "$WORK/opencloud/config/ocmproviders.json")"

  echo "rig: starting OpenCloud (the first start takes about half a minute)"
  chmod -R a+rwX "$WORK/opencloud"
  docker run -d --name "$C_OPENCLOUD" \
    --add-host "$NIMBUS_HOST:$gateway" --add-host "$OPENCLOUD_HOST:$gateway" \
    -p "127.0.0.1:$OPENCLOUD_PORT:9200" \
    -v "$WORK/opencloud/config:/etc/opencloud" -v "$WORK/opencloud/data:/var/lib/opencloud" \
    -v "$WORK/ca-bundle.crt:/ocm-interop/ca-bundle.crt:ro" -e SSL_CERT_FILE=/ocm-interop/ca-bundle.crt \
    -e "OC_URL=$OPENCLOUD" -e PROXY_TLS=false -e OC_INSECURE=true -e OC_ENABLE_OCM=true \
    -e IDM_ADMIN_PASSWORD=admin -e IDM_CREATE_DEMO_USERS=true -e PROXY_ENABLE_BASIC_AUTH=true \
    -e OC_LOG_LEVEL=info -e OC_LOG_COLOR=false -e OC_LOG_PRETTY=false \
    --entrypoint /bin/sh "$OPENCLOUD_IMAGE" \
    -c '[ -f /etc/opencloud/opencloud.yaml ] || opencloud init --insecure true; exec opencloud server' \
    >/dev/null || die "OpenCloud did not start"
  n=0
  until [ "$(bare -o /dev/null -w '%{http_code}' -u alan:demo "$OPENCLOUD/graph/v1.0/me" 2>/dev/null)" = 200 ] &&
    [ "$(bare -o /dev/null -w '%{http_code}' -u mary:demo "$OPENCLOUD/graph/v1.0/me" 2>/dev/null)" = 200 ] &&
    [ "$(bare -o /dev/null -w '%{http_code}' -u lynn:demo "$OPENCLOUD/graph/v1.0/me" 2>/dev/null)" = 200 ] &&
    [ "$(bare -o /dev/null -w '%{http_code}' "$OPENCLOUD/.well-known/ocm" 2>/dev/null)" = 200 ]; do
    n=$((n + 1))
    [ "$(docker inspect -f '{{.State.Running}}' "$C_OPENCLOUD" 2>/dev/null)" = true ] ||
      die "OpenCloud exited: $(docker logs --tail 5 "$C_OPENCLOUD" 2>&1)"
    [ "$n" -gt 180 ] && die "OpenCloud's demo users cannot sign in after 180 s"
    sleep 1
  done
  OPENCLOUD_VERSION="$(bare "$OPENCLOUD/status.php" 2>/dev/null | jq -r '.productversion // "?"' 2>/dev/null)"
  note "OpenCloud says it is version $OPENCLOUD_VERSION (image $OPENCLOUD_IMAGE)"
  echo "rig: up. OpenCloud $OPENCLOUD_VERSION at $OPENCLOUD, OxiNimbus at $NIMBUS"
}

# untrusting_up: a second OxiNimbus for step 1d. The same binary and the
# same settings as the first, but for one: its trust store is the
# system's roots alone, without the rig's authority. Its own database in
# the same PostgreSQL, its own port, nothing in front of it (only this
# script calls it). Step 1d stops it; stop_rig does when the run ends
# before that.
untrusting_up() {
  local n=0
  docker exec "$C_PG" createdb -U oxinimbus oxinimbus_untrusting >/dev/null 2>&1 || return 1
  mkdir -p "$WORK/untrusting-storage"
  ln -sf "$BIN" "$WORK/ocm-interop-oxinimbus-untrusting"
  (
    cd "$ROOT" && exec env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
      OXICLOUD_DB_CONNECTION_STRING="postgres://oxinimbus:oxinimbus@127.0.0.1:$PG_PORT/oxinimbus_untrusting" \
      OXICLOUD_STORAGE_PATH="$WORK/untrusting-storage" \
      OXICLOUD_STATIC_PATH="$WORK/no-web-app/static" \
      OXICLOUD_JWT_SECRET=ocm-interop-secret-do-not-use-in-prod-32-chars-min \
      OXICLOUD_SERVER_PORT="$UNTRUSTING_PORT" \
      OXICLOUD_ENABLE_AUTH=true OXICLOUD_ENABLE_OCM=true \
      OXICLOUD_BASE_URL="$NIMBUS" \
      OXICLOUD_OCM_INTERNAL_HOSTS="$OPENCLOUD_HOST" \
      OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 OXICLOUD_RATE_LIMIT_REFRESH_MAX=1000 \
      SSL_CERT_FILE="$SYSTEM_ROOTS" \
      RUST_LOG="warn,audit=info,oxicloud::ocm=debug" \
      "$WORK/ocm-interop-oxinimbus-untrusting" >>"$UNTRUSTING_LOG" 2>&1
  ) &
  echo $! >"$WORK/oxinimbus-untrusting.pid"
  until curl -sf --noproxy '*' -o /dev/null "http://127.0.0.1:$UNTRUSTING_PORT/api/config"; do
    n=$((n + 1))
    kill -0 "$(cat "$WORK/oxinimbus-untrusting.pid")" 2>/dev/null || return 1
    [ "$n" -gt 120 ] && return 1
    sleep 1
  done
  return 0
}

# nimbus_member USERNAME PASSWORD GIVEN FAMILY: prints "<token> <id>".
nimbus_member() {
  local login token id
  bare -o /dev/null -X POST "$NIMBUS/api/admin/users" -H "$(as "$ADMIN_TOKEN")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg u "$1" --arg p "$2" '{username:$u,password:$p,email:($u+"@nimbus.test"),role:"user"}')"
  login="$(nimbus_login "$1" "$2")"
  token="$(jq -r '.access_token // empty' <<<"$login" 2>/dev/null)"
  id="$(jq -r --arg u "$1" '[.. | objects | select(.username? == $u) | .id][0] // empty' <<<"$login" 2>/dev/null)"
  bare -o /dev/null -X PATCH "$NIMBUS/api/auth/me/profile" -H "$(as "$token")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg g "$3" --arg f "$4" '{given_name:$g,family_name:$f}')"
  echo "$token $id"
}
# nimbus_upload TOKEN FOLDER_ID FILE CONTENT_TYPE: prints the new file's id.
nimbus_upload() {
  bare -X POST "$NIMBUS/api/files/upload" -H "$(as "$1")" -F "folder_id=$2" -F "file=@$3;type=$4" | jq -r '.id // empty'
}
# nimbus_folder TOKEN PARENT_ID NAME: prints the new folder's id.
nimbus_folder() {
  bare -X POST "$NIMBUS/api/folders" -H "$(as "$1")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg n "$3" --arg p "$2" '{name:$n,parent_id:$p}')" | jq -r '.id // empty'
}

# oc_shared_item USER NAME: the address of something shared with an
# OpenCloud user (remoteItem.id), waiting up to 30 s for it to be listed.
oc_shared_item() {
  local n=0 rid
  while [ "$n" -lt 30 ]; do
    rid="$(bare -u "$1:demo" "$OPENCLOUD/graph/v1beta1/me/drive/sharedWithMe" 2>/dev/null |
      jq -r --arg n "$2" '[.value[]? | select(.name==$n) | .remoteItem.id][0] // empty' 2>/dev/null)"
    if [ -n "$rid" ]; then
      echo "$rid"
      return 0
    fi
    n=$((n + 1))
    sleep 1
  done
  return 1
}
# oc_fileid USER DAV_PATH: OpenCloud's id of a file or folder.
oc_fileid() {
  bare -u "$1:demo" -X PROPFIND -H 'Depth: 0' -H 'Content-Type: application/xml' \
    --data '<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns"><d:prop><oc:fileid/></d:prop></d:propfind>' \
    "$OPENCLOUD$2" | grep -o '<oc:fileid>[^<]*</oc:fileid>' | head -n 1 | sed 's/<[^>]*>//g'
}
# What one side asked at the other's WebDAV door since the mark, counted.
door_calls() { # to, path prefix
  tap_since --arg to "$1" --arg p "$2" \
    'select(.to==$to and (.url|startswith($p))) | "\(.method) \(.url) -> \(.status)"' |
    jq -r . | sort | uniq -c | sed 's/^ *//' | tr '\n' ',' | sed 's/,$//; s/,/, /g'
}

# What OpenCloud's door says a share's top item allows, asked with
# OxiNimbus's own PROPFIND: ownCloud's letters in quotes, then OCS's number.
door_permissions() { # share id
  tap_since --arg u "/dav/ocm/$1" 'select(.to=="opencloud" and .method=="PROPFIND" and .url==$u and .status==207) | .response_body.text' |
    head -n 1 | jq -r '(capture("<oc:permissions>(?<p>[^<]*)</oc:permissions>").p // "?") as $letters
      | (capture("<share-permissions xmlns=\"http://open-collaboration-services.org/ns\">(?<p>[^<]*)<").p // "?") as $number
      | "\u0027\($letters)\u0027 \($number)"' 2>/dev/null
}

# ── fixtures: made-up files ─────────────────────────────────────────────

make_fixtures() {
  printf 'Minutes of a meeting that never was.\n' >"$FIX/minutes.txt"
  head -c 300000 /dev/urandom >"$FIX/figures.bin"
  printf '# A draft note\nNothing real.\n' >"$FIX/note.md"
  printf 'A report about nothing in particular.\n' >"$FIX/report.txt"
  printf 'Seed file in the shared inbox.\n' >"$FIX/seed.txt"
  printf 'Written by Alan Turing (demo user) in OpenCloud.\n' >"$FIX/from-alan.txt"
  printf 'Agenda: one made-up item.\n' >"$FIX/agenda.txt"
  head -c 200000 /dev/urandom >"$FIX/dataset.bin"
  printf '# Nested\nStill nothing real.\n' >"$FIX/nested.md"
  printf 'A single file Mary shares.\n' >"$FIX/letter.txt"
  printf 'Seed file in the folder Grace may edit.\n' >"$FIX/mary-seed.txt"
  printf 'Written by Grace Sample in OxiNimbus.\n' >"$FIX/from-grace.txt"
}

# ════════════════════════════════════════════════════════════════════════

STARTED_AT=$(date +%s)
ADMIN_TOKEN=""
OPENCLOUD_VERSION=""
rig_up
make_fixtures

read -r ADA_TOKEN ADA_ID <<<"$(nimbus_member ada 'AdaExamplePass1!' Ada Example)"
read -r GRACE_TOKEN GRACE_ID <<<"$(nimbus_member grace 'GraceSamplePass1!' Grace Sample)"
[ -n "${ADA_ID:-}" ] && [ -n "${GRACE_ID:-}" ] || die "could not create the two OxiNimbus members"
note "OxiNimbus members: Ada Example $ADA_ID, Grace Sample $GRACE_ID"

PARTNER_ID=""
ALAN_CONTACT=""
INVITE_TOKEN_USED=""
MARY_OK=""
A_URI="" A_SECRET="" A_GRANT="" A_RID=""
B_URI="" B_SECRET=""
C_URI="" C_SECRET=""
S5A="" S5A_PERM=""
OC_ANSWER=""

echo
echo "── 1 discovery, and OpenCloud as a partner of OxiNimbus"

DESCRIBE='{provider,apiVersion,endPoint,capabilities,webdav:.resourceTypes[0].protocols.webdav}'

begin 1a "OxiNimbus describes itself"
call 1a "$NIMBUS/.well-known/ocm"
ok_if "GET $NIMBUS/.well-known/ocm answered $STATUS (want 200)" [ "$STATUS" = 200 ]
ok_if "enabled, endPoint $NIMBUS/ocm" jq -e --arg e "$NIMBUS/ocm" '.enabled == true and .endPoint == $e' "$BODY"
ok_if "offers file shares over webdav at /ocm/dav/" jq -e '.resourceTypes[0].protocols.webdav == "/ocm/dav/"' "$BODY"
ok_if "advertises invitations" jq -e '.capabilities | index("invites")' "$BODY"
note "   body: $(head -c 2000 "$BODY")"
seen "200 $(jq -c "$DESCRIBE" "$BODY" 2>/dev/null)"
end

begin 1b "OpenCloud describes itself"
call 1b "$OPENCLOUD/.well-known/ocm"
ok_if "GET $OPENCLOUD/.well-known/ocm answered $STATUS (want 200)" [ "$STATUS" = 200 ]
ok_if "enabled, endPoint $OPENCLOUD/ocm" jq -e --arg e "$OPENCLOUD/ocm" '.enabled == true and .endPoint == $e' "$BODY"
ok_if "advertises invitations" jq -e '.capabilities | index("invites")' "$BODY"
note "   body: $(head -c 2000 "$BODY")"
seen "200 $(jq -c "$DESCRIBE" "$BODY" 2>/dev/null)"
end

begin 1c "OxiNimbus admin adds opencloud.test as a partner and checks it"
call 1c.add -X POST "$NIMBUS/api/admin/tenant/partners" -H "$(as "$ADMIN_TOKEN")" -H 'Content-Type: application/json' \
  --data '{"host":"opencloud.test","display_name":"OpenCloud Example Org"}'
ok_if "adding the partner answered $STATUS (want 201): $(head -c 200 "$BODY")" [ "$STATUS" = 201 ]
PARTNER_ID="$(jq -r '.id // empty' "$BODY" 2>/dev/null)"
ADDED="$(jq -c '{status,usable,software,api_version,supports_invites,last_error}' "$BODY" 2>/dev/null)"
ok_if "the partner is active and usable: $ADDED" \
  jq -e '.status == "active" and .usable == true and .supports_invites == true and .last_error == null' "$BODY"
call 1c.check -X POST "$NIMBUS/api/admin/tenant/partners/$PARTNER_ID/check" -H "$(as "$ADMIN_TOKEN")"
ok_if "the check answered $STATUS (want 200) with last_error $(jq -c '.last_error' "$BODY" 2>/dev/null)" \
  jq -e '.last_error == null and .usable == true' "$BODY"
ASKED="$(tap_wait 5 '.to=="opencloud" and .url=="/.well-known/ocm"' |
  jq -r '"\(.method) \(.url) -> \(.status), User-Agent \(.request_headers|map(select(.[0]|ascii_downcase=="user-agent"))|.[0][1])"' 2>/dev/null)"
# That the certificate was verified is not visible here (the tap sits
# behind Caddy); step 1d shows it.
ok_if "OxiNimbus asked OpenCloud to describe itself ($ASKED)" grep -q 'OxiNimbus' <<<"$ASKED"
note "   audit: $(audit_since | grep -a 'tenancy.partner' | tail -n 1)"
[ -z "$ERR" ] || PARTNER_ID=""
seen "201 $ADDED; check 200, last_error null; OxiNimbus called: $ASKED"
end

begin 1d "an OxiNimbus without the rig's authority in its trust store refuses the same partner"
if [ -z "$PARTNER_ID" ]; then
  not_run 1d "$TITLE" "needs 1c (a refusal proves nothing while the trusting server cannot add the partner either)"
elif [ ! -s "$SYSTEM_ROOTS" ]; then
  not_run 1d "$TITLE" "no system trust store at $SYSTEM_ROOTS (set OCM_INTEROP_SYSTEM_ROOTS)"
elif grep -q -F -x -f <(grep -v -e '-----' "$CA" | head -n 3) "$SYSTEM_ROOTS"; then
  not_run 1d "$TITLE" "$SYSTEM_ROOTS already holds the rig's authority"
else
  U="http://127.0.0.1:$UNTRUSTING_PORT"
  ok_if "the second OxiNimbus started (log: $UNTRUSTING_LOG)" untrusting_up
  call 1d.setup -X POST "$U/api/setup" -H 'Content-Type: application/json' \
    --data '{"username":"admin","email":"admin@nimbus.test","password":"AdminExamplePass1!"}'
  ok_if "its setup answered $STATUS (want 201)" [ "$STATUS" = 201 ]
  U_TOKEN="$(bare -X POST "$U/api/auth/login" -H 'Content-Type: application/json' \
    --data '{"username":"admin","password":"AdminExamplePass1!"}' 2>/dev/null | jq -r '.access_token // empty' 2>/dev/null)"
  ok_if "its admin can sign in" [ -n "$U_TOKEN" ]
  mark
  call 1d.add -X POST "$U/api/admin/tenant/partners" -H "$(as "$U_TOKEN")" -H 'Content-Type: application/json' \
    --data '{"host":"opencloud.test","display_name":"OpenCloud Example Org"}'
  ANSWER="$STATUS $(jq -r '.message // empty' "$BODY" 2>/dev/null)"
  ok_if "the same request that 1c had answered 201 is answered $ANSWER (want 400, and that it is the certificate)" \
    same "$ANSWER" "400 The server's certificate could not be verified."
  LINE=""
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    LINE="$(plain "$UNTRUSTING_LOG" | grep -a -m 1 -E 'tenancy\.partner_rejected.*reason="certificate".*host=opencloud\.test')"
    [ -n "$LINE" ] && break
    sleep 0.5
  done
  ok_if "audit line tenancy.partner_rejected / certificate" [ -n "$LINE" ]
  WHY="$(plain "$UNTRUSTING_LOG" | grep -a -m 1 -E ' WARN oxicloud::ocm: .*host=opencloud\.test reason="certificate"' | sed 's/^.* WARN //')"
  ok_if "its log says what was wrong with the certificate: ${WHY:-nothing}" grep -q 'UnknownIssuer' <<<"$WHY"
  REACHED="$(tap_since 'select(.to=="opencloud" and .url=="/.well-known/ocm")' | wc -l | tr -d ' ')"
  ok_if "none of its requests got past the TLS handshake to OpenCloud ($REACHED recorded, want 0)" [ "$REACHED" = 0 ]
  call 1d.list -H "$(as "$U_TOKEN")" "$U/api/admin/tenant/partners"
  ok_if "it stored no partner (status $STATUS)" jq -e '[.. | objects | select(.host? == "opencloud.test")] | length == 0' "$BODY"
  note "   every line of its log that names the partner or a certificate: $(plain "$UNTRUSTING_LOG" | grep -a -i -E 'opencloud\.test|certificate|tls|x509' | sed 's/^.*audit: //' | tr '\n' ' ')"
  stop_pid "$WORK/oxinimbus-untrusting.pid"
  seen "trust store without the rig's authority: adding the partner answers $ANSWER; audit: $(event_of "$LINE"); log: $WHY; $REACHED requests reached OpenCloud; nothing stored"
  end
fi
stop_pid "$WORK/oxinimbus-untrusting.pid"

echo
echo "── 2 invitation from OxiNimbus, accepted in OpenCloud"

begin 2 "Ada invites, Alan accepts in OpenCloud, both list the contact"
if [ -z "$PARTNER_ID" ]; then
  not_run 2 "$TITLE" "needs 1c (no partner)"
else
  call 2.invite -X POST "$NIMBUS/api/partners/invites" -H "$(as "$ADA_TOKEN")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg p "$PARTNER_ID" '{partner_id:$p,note:"for Alan"}')"
  ok_if "creating the invitation answered $STATUS (want 201)" [ "$STATUS" = 201 ]
  LINK="$(jq -r '.accept_link // empty' "$BODY" 2>/dev/null)"
  TOKEN="$(sed -n 's/.*[?&]token=\([^&]*\).*/\1/p' <<<"$LINK")"
  ok_if "the invitation has a link for OpenCloud: ${LINK/$TOKEN/<token>}" [ -n "$TOKEN" ]
  CODE="$(jq -r '.invite_code // empty' "$BODY" 2>/dev/null | tr '_-' '/+')"
  DECODED=""
  for PAD in "" "=" "=="; do
    [ -n "$DECODED" ] || DECODED="$(printf '%s%s' "$CODE" "$PAD" | base64 -d 2>/dev/null)"
  done
  ok_if "the code is base64url(token@$NIMBUS_HOST)" [ "$DECODED" = "$TOKEN@$NIMBUS_HOST" ]
  call 2.accept -u alan:demo -X POST "$OPENCLOUD/sciencemesh/accept-invite" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg t "$TOKEN" --arg d "$NIMBUS_HOST" '{token:$t,providerDomain:$d}')"
  ACCEPT="$STATUS"
  ok_if "OpenCloud's accept-invite answered $STATUS (want 200): $(head -c 300 "$BODY")" [ "$STATUS" = 200 ]
  SENT="$(tap_wait 10 '.to=="nimbus" and .url=="/ocm/invite-accepted"')"
  ok_if "OpenCloud called POST $NIMBUS/ocm/invite-accepted" [ -n "$SENT" ]
  printf '%s\n' "$SENT" >"$OUT/2.invite-accepted.exchange.json"
  SENT_BODY="$(jq -c '.request_body.text | fromjson | .token="<token>"' <<<"$SENT" 2>/dev/null)"
  SENT_ANSWER="$(jq -r '"\(.status) \(.response_body.text)"' <<<"$SENT" 2>/dev/null)"
  note "   OpenCloud sent: $SENT_BODY"
  note "   OxiNimbus answered: $SENT_ANSWER"
  ok_if "OxiNimbus answered it $SENT_ANSWER (want exactly 200)" [ "${SENT_ANSWER%% *}" = 200 ]
  ok_if "the body has userID, email, name, recipientProvider, token" \
    jq -e '.request_body.text | fromjson | (.userID and .email and .name and .recipientProvider and .token)' <<<"$SENT"
  [ "$ACCEPT" = 200 ] && INVITE_TOKEN_USED="$TOKEN"
  call 2.contacts -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/partners/contacts"
  ALAN_CONTACT="$(jq -r '[.[] | select(.name=="Alan Turing")][0].id // empty' "$BODY" 2>/dev/null)"
  ok_if "Ada's contacts list Alan Turing: $(jq -c 'map({name,email,partner_host,usable})' "$BODY" 2>/dev/null)" [ -n "$ALAN_CONTACT" ]
  call 2.accepted-users -u alan:demo "$OPENCLOUD/sciencemesh/find-accepted-users"
  ok_if "Alan's accepted users list Ada: $(head -c 300 "$BODY")" \
    jq -e --arg h "$NIMBUS_HOST" 'map(select(.idp==$h and .display_name=="Ada Example")) | length == 1' "$BODY"
  STORED="$(db "select remote_id || ' | ' || display_name || ' | ' || coalesce(email,'') from ocm.remote_users" | tr '\n' ';')"
  note "   ocm.remote_users (remote_id | display_name | email): $STORED"
  note "   ocm.contacts rows: $(db 'select count(*) from ocm.contacts')"
  note "   stand-in account (email | external | has password): $(db "select email || ' | ' || is_external || ' | ' || (password_hash is not null and password_hash <> '') from auth.users where email like 'ocm-%'" | tr '\n' ';')"
  # What OxiNimbus kept: one remote user under the id OpenCloud sent, one
  # contact (Ada's), and a stand-in account nobody can sign in to.
  SENT_ID="$(jq -r '.request_body.text | fromjson | .userID // empty' <<<"$SENT" 2>/dev/null)"
  ok_if "OxiNimbus stored Alan under the id OpenCloud sent ($SENT_ID), as Ada's contact, with an external stand-in account that has no password" \
    [ "$(db "select count(*) from ocm.contacts c join ocm.remote_users r on r.user_id = c.remote_user_id join auth.users u on u.id = r.user_id
              where c.owner_id = '$ADA_ID' and r.remote_id = '$SENT_ID' and r.display_name = 'Alan Turing' and r.email = 'alan@example.org'
                and u.is_external and u.federation_kind = 'ocm' and u.email like 'ocm-%@partner.invalid' and coalesce(u.password_hash, '') = ''")" = 1 ]
  ok_if "and nothing else: 1 remote user, 1 contact, 1 stand-in account" \
    [ "$(db "select (select count(*) from ocm.remote_users) || ' ' || (select count(*) from ocm.contacts) || ' ' || (select count(*) from auth.users where federation_kind = 'ocm')")" = "1 1 1" ]
  note "   audit: $(audit_since | grep -a -E 'ocm\.(invite|remote_user)' | sed 's/^.*event=/event=/' | tr '\n' ' ')"
  seen "accept-invite $ACCEPT; OpenCloud sent $SENT_BODY; OxiNimbus answered $SENT_ANSWER; ocm.remote_users: $STORED both list the contact"
  end
fi

echo
echo "── 3 invitation from OpenCloud, accepted in OxiNimbus by another member"

# oc_invite USER: a new invitation token from OpenCloud, in $OC_TOKEN.
OC_TOKEN=""
oc_invite() {
  call "$STEP.generate" -u "$1:demo" -X POST "$OPENCLOUD/sciencemesh/generate-invite" -H 'Content-Type: application/json' \
    --data '{"description":"for Grace Sample"}'
  ok_if "OpenCloud's generate-invite answered $STATUS (want 200)" [ "$STATUS" = 200 ]
  note "   generate-invite answered with the keys $(jq -c 'keys' "$BODY" 2>/dev/null)"
  OC_TOKEN="$(jq -r '.token // empty' "$BODY" 2>/dev/null)"
}

begin 3a "Mary invites, Grace accepts with token + provider domain"
if [ -z "$PARTNER_ID" ]; then
  not_run 3a "$TITLE" "needs 1c (no partner)"
else
  oc_invite mary
  call 3a.accept -X POST "$NIMBUS/api/partners/invites/accept" -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg t "$OC_TOKEN" --arg d "$OPENCLOUD_HOST" '{token:$t,provider_domain:$d}')"
  ok_if "OxiNimbus's accept answered $STATUS (want 200): $(head -c 300 "$BODY")" [ "$STATUS" = 200 ]
  SENT="$(tap_wait 10 '.to=="opencloud" and .url=="/ocm/invite-accepted"')"
  printf '%s\n' "$SENT" >"$OUT/3a.invite-accepted.exchange.json"
  SENT_ANSWER="$(jq -r '"\(.status) \(.response_body.text)"' <<<"$SENT" 2>/dev/null | tr -d '\n')"
  note "   OxiNimbus sent: $(jq -c '.request_body.text | fromjson | .token="<token>"' <<<"$SENT" 2>/dev/null)"
  note "   OpenCloud answered: $SENT_ANSWER"
  ok_if "OpenCloud answered POST /ocm/invite-accepted $SENT_ANSWER (want 200)" [ "${SENT_ANSWER%% *}" = 200 ]
  call 3a.contacts -H "$(as "$GRACE_TOKEN")" "$NIMBUS/api/partners/contacts"
  ok_if "Grace's contacts list Mary: $(jq -c 'map(.name)' "$BODY" 2>/dev/null)" \
    jq -e 'map(select(.name=="Mary Kenneth Keller")) | length == 1' "$BODY"
  call 3a.accepted-users -u mary:demo "$OPENCLOUD/sciencemesh/find-accepted-users"
  ok_if "Mary's accepted users list Grace: $(head -c 300 "$BODY")" \
    jq -e --arg h "$NIMBUS_HOST" 'map(select(.idp==$h and .display_name=="Grace Sample")) | length == 1' "$BODY"
  [ -z "$ERR" ] && MARY_OK=1
  seen "accept 200; OpenCloud answered $SENT_ANSWER; both list the contact"
  end
fi

begin 3b "Lynn invites, Grace accepts with the single code base64(token@host)"
if [ -z "$PARTNER_ID" ]; then
  not_run 3b "$TITLE" "needs 1c (no partner)"
else
  oc_invite lynn
  # OpenCloud's API returns only the token; its web app builds the code a
  # person copies, as base64("token@host"). Built the same way here.
  CODE="$(printf '%s@%s' "$OC_TOKEN" "$OPENCLOUD_HOST" | base64 | tr -d '\n')"
  call 3b.accept -X POST "$NIMBUS/api/partners/invites/accept" -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg c "$CODE" '{invite_code:$c}')"
  ok_if "OxiNimbus's accept answered $STATUS (want 200): $(head -c 300 "$BODY")" [ "$STATUS" = 200 ]
  call 3b.contacts -H "$(as "$GRACE_TOKEN")" "$NIMBUS/api/partners/contacts"
  ok_if "Grace's contacts list Lynn: $(jq -c 'map(.name)' "$BODY" 2>/dev/null)" \
    jq -e 'map(select(.name=="Lynn Conway")) | length == 1' "$BODY"
  call 3b.accepted-users -u lynn:demo "$OPENCLOUD/sciencemesh/find-accepted-users"
  ok_if "Lynn's accepted users list Grace: $(head -c 300 "$BODY")" \
    jq -e --arg h "$NIMBUS_HOST" 'map(select(.idp==$h and .display_name=="Grace Sample")) | length == 1' "$BODY"
  seen "accept 200 with a padded standard-base64 code; OpenCloud's generate-invite returns only a token, no code; both list the contact"
  end
fi

echo
echo "── 4 OxiNimbus shares with the OpenCloud contact"

# What Ada owns: a folder with two files and a subfolder, a single file,
# and a folder the partner may add to.
HOME_ID="$(bare -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/folders" | jq -r '.[0].id // empty' 2>/dev/null)"
FA="$(nimbus_folder "$ADA_TOKEN" "$HOME_ID" 'Joint project')"
FA_SUB="$(nimbus_folder "$ADA_TOKEN" "$FA" 'Drafts')"
nimbus_upload "$ADA_TOKEN" "$FA" "$FIX/minutes.txt" text/plain >/dev/null
nimbus_upload "$ADA_TOKEN" "$FA" "$FIX/figures.bin" application/octet-stream >/dev/null
nimbus_upload "$ADA_TOKEN" "$FA_SUB" "$FIX/note.md" text/markdown >/dev/null
FB="$(nimbus_upload "$ADA_TOKEN" "$HOME_ID" "$FIX/report.txt" text/plain)"
FC="$(nimbus_folder "$ADA_TOKEN" "$HOME_ID" 'Inbox from partners')"
nimbus_upload "$ADA_TOKEN" "$FC" "$FIX/seed.txt" text/plain >/dev/null
note ""
note "Ada's items: folder 'Joint project' $FA (Drafts $FA_SUB), file report.txt $FB, folder 'Inbox from partners' $FC"

# nimbus_share KIND ID ROLE: Ada grants the item to Alan's contact. Leaves
# the grant id in $GRANT, and in $SHARE_URI / $SHARE_SECRET what
# OxiNimbus sent to OpenCloud, read from the recording: the secret as
# OpenCloud holds it.
GRANT="" SHARE_URI="" SHARE_SECRET=""
nimbus_share() {
  local sent
  GRANT="" SHARE_URI="" SHARE_SECRET="" OC_ANSWER=""
  call "$STEP.grant" -X POST "$NIMBUS/api/grants" -H "$(as "$ADA_TOKEN")" -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg s "$ALAN_CONTACT" --arg k "$1" --arg r "$2" --arg role "$3" \
      '{subject:{type:"user",id:$s},resource:{type:$k,id:$r},role:$role}')"
  ok_if "the grant answered $STATUS (want 201): $(head -c 300 "$BODY")" [ "$STATUS" = 201 ]
  GRANT="$(jq -r '.grants[0].id // .id // empty' "$BODY" 2>/dev/null)"
  sent="$(tap_wait 10 '.to=="opencloud" and .method=="POST" and .url=="/ocm/shares"')"
  printf '%s\n' "$sent" >"$OUT/$STEP.shares.exchange.json"
  SHARE_URI="$(jq -r '.request_body.text | fromjson | .protocol.webdav.uri // empty' <<<"$sent" 2>/dev/null)"
  SHARE_SECRET="$(jq -r '.request_body.text | fromjson | .protocol.webdav.sharedSecret // empty' <<<"$sent" 2>/dev/null)"
  OC_ANSWER="$(jq -r '"\(.status) \(.response_body.text // "" | gsub("\n";"")) as \(.response_headers|map(select(.[0]|ascii_downcase=="content-type"))|.[0][1] // "no content type")"' <<<"$sent" 2>/dev/null)"
  note "   OxiNimbus sent to $OPENCLOUD/ocm/shares: $(jq -c '.request_body.text | fromjson | .protocol.webdav.sharedSecret="<secret>"' <<<"$sent" 2>/dev/null)"
  note "   OpenCloud answered: $OC_ANSWER"
  # The specification says 201; OpenCloud 9.1.1 says 200. Either is a yes.
  ok_if "OpenCloud took POST /ocm/shares: $OC_ANSWER (want 201 or 200)" jq -e '.status == 201 or .status == 200' <<<"$sent"
  ok_if "OxiNimbus recorded the share as delivered" \
    [ "$(db "select count(*) from ocm.sent_shares where id::text = '${SHARE_URI##*/}' and delivered_at is not null")" = 1 ]
}
# through_opencloud NAME LOCAL_FILE DAV_URL DOOR_PATH: Alan downloads,
# bytes compared; and the bytes came from OxiNimbus's door just now, asked
# for with this share's secret (not from something OpenCloud had kept).
through_opencloud() {
  local size
  size="$(wc -c <"$2" | tr -d ' ')"
  call "$STEP.get.$1" -u alan:demo "$3"
  ok_if "GET $1 through OpenCloud answered $STATUS (want 200)" [ "$STATUS" = 200 ]
  ok_if "$1 through OpenCloud is byte-identical ($(wc -c <"$BODY" | tr -d ' ') bytes)" cmp -s "$BODY" "$2"
  ok_if "OpenCloud fetched $1 at OxiNimbus's door with the share's secret (GET $4 -> 200, $size bytes)" \
    door_served "$4" "$size" "$SHARE_SECRET"
}

begin 4a "folder with two files and a subfolder, viewer: Alan lists and downloads through OpenCloud"
if [ -z "$ALAN_CONTACT" ]; then
  not_run 4a "$TITLE" "needs 2 (Alan is not a contact)"
else
  nimbus_share folder "$FA" viewer
  A_URI="$SHARE_URI" A_SECRET="$SHARE_SECRET" A_GRANT="$GRANT"
  A_RID="$(oc_shared_item alan 'Joint project')"
  ok_if "Alan sees 'Joint project' in sharedWithMe" [ -n "$A_RID" ]
  DAV="$OPENCLOUD/dav/spaces/$(enc "$A_RID")"
  call 4a.list -u alan:demo -X PROPFIND -H 'Depth: 1' "$DAV"
  ok_if "PROPFIND through OpenCloud answered $STATUS (want 207)" [ "$STATUS" = 207 ]
  ok_if "the listing shows minutes.txt" grep -q 'minutes.txt' "$BODY"
  ok_if "the listing shows figures.bin" grep -q 'figures.bin' "$BODY"
  ok_if "the listing shows Drafts" grep -q 'Drafts' "$BODY"
  # OpenCloud passes our etags on without decoding them, so what its user
  # sees is what was written on the wire: it used to be `&quot;…&quot;`.
  ok_if "Alan sees plain quotes around the etags" grep -q '<d:getetag>"[^<&]*"</d:getetag>' "$BODY"
  ok_if "and no entities in them" not grep -q '<d:getetag>[^<]*&' "$BODY"
  A_PATH="${A_URI#"$NIMBUS"}"
  through_opencloud minutes.txt "$FIX/minutes.txt" "$DAV/minutes.txt" "$A_PATH/minutes.txt"
  through_opencloud figures.bin "$FIX/figures.bin" "$DAV/figures.bin" "$A_PATH/figures.bin"
  through_opencloud Drafts/note.md "$FIX/note.md" "$DAV/Drafts/note.md" "$A_PATH/Drafts/note.md"
  note "   OpenCloud's calls at OxiNimbus's door: $(door_calls nimbus "$A_PATH")"
  [ -z "$ERR" ] || A_RID=""
  seen "OpenCloud answered POST /ocm/shares $OC_ANSWER; Alan lists it; 3 files byte-identical (text, 300000 B binary, one in the subfolder), each fetched at OxiNimbus's door with the share's secret"
  end
fi

begin 4b "single file, viewer: Alan downloads through OpenCloud"
if [ -z "$ALAN_CONTACT" ]; then
  not_run 4b "$TITLE" "needs 2 (Alan is not a contact)"
else
  nimbus_share file "$FB" viewer
  B_URI="$SHARE_URI" B_SECRET="$SHARE_SECRET"
  B_RID="$(oc_shared_item alan 'report.txt')"
  ok_if "Alan sees 'report.txt' in sharedWithMe" [ -n "$B_RID" ]
  B_PATH="${B_URI#"$NIMBUS"}"
  # The door check inside is the one this step is about: the file was
  # fetched at {uri}/{file name}.
  through_opencloud report.txt "$FIX/report.txt" "$OPENCLOUD/dav/spaces/$(enc "$B_RID")" "$B_PATH/report.txt"
  ASKED="$(door_calls nimbus "$B_PATH" | sed "s#${B_URI##*/}#<share id>#g")"
  note "   for a single-file share OpenCloud requested: $ASKED"
  ALONE="$(tap_since --arg u "$B_PATH" 'select(.to=="nimbus" and (.url==$u or .url==($u+"/")))' | wc -l | tr -d ' ')"
  ok_if "OpenCloud never asked {uri} alone ($ALONE requests there)" [ "$ALONE" = 0 ]
  seen "OpenCloud answered POST /ocm/shares $OC_ANSWER; byte-identical; OpenCloud requested: $ASKED; {uri} alone: $ALONE times"
  end
fi

begin 4c "folder, editor: Alan uploads a file and creates a folder through OpenCloud"
if [ -z "$ALAN_CONTACT" ]; then
  not_run 4c "$TITLE" "needs 2 (Alan is not a contact)"
else
  nimbus_share folder "$FC" editor
  C_URI="$SHARE_URI" C_SECRET="$SHARE_SECRET"
  C_RID="$(oc_shared_item alan 'Inbox from partners')"
  ok_if "Alan sees 'Inbox from partners' in sharedWithMe" [ -n "$C_RID" ]
  DAV="$OPENCLOUD/dav/spaces/$(enc "$C_RID")"
  call 4c.put -u alan:demo -X PUT -H 'Content-Type: text/plain' --data-binary "@$FIX/from-alan.txt" "$DAV/from-alan.txt"
  ok_if "PUT through OpenCloud answered $STATUS (want 201)" [ "$STATUS" = 201 ]
  call 4c.mkcol -u alan:demo -X MKCOL "$DAV/Made%20by%20Alan"
  ok_if "MKCOL through OpenCloud answered $STATUS (want 201)" [ "$STATUS" = 201 ]
  call 4c.put-inner -u alan:demo -X PUT -H 'Content-Type: text/plain' --data-binary "@$FIX/from-alan.txt" "$DAV/Made%20by%20Alan/inner.txt"
  ok_if "PUT into the new folder answered $STATUS (want 201)" [ "$STATUS" = 201 ]
  call 4c.resources -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/folders/$FC/resources"
  NEW_FILE="$(jq -r '[.items[] | select(.resource_type=="file" and .resource.name=="from-alan.txt")][0].resource.id // empty' "$BODY" 2>/dev/null)"
  NEW_DIR="$(jq -r '[.items[] | select(.resource_type=="folder" and .resource.name=="Made by Alan")][0].resource.id // empty' "$BODY" 2>/dev/null)"
  NAMES="$(jq -c '[.items[] | .resource.name]' "$BODY" 2>/dev/null)"
  ok_if "Ada's folder in OxiNimbus holds from-alan.txt: $NAMES" [ -n "$NEW_FILE" ]
  ok_if "Ada's folder in OxiNimbus holds the folder 'Made by Alan': $NAMES" [ -n "$NEW_DIR" ]
  call 4c.back -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/files/$NEW_FILE"
  ok_if "the uploaded file read back from OxiNimbus is byte-identical (status $STATUS)" cmp -s "$BODY" "$FIX/from-alan.txt"
  call 4c.inner -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/folders/$NEW_DIR/resources"
  ok_if "inner.txt is in the new folder: $(jq -c '[.items[] | .resource.name]' "$BODY" 2>/dev/null)" \
    jq -e '[.items[] | select(.resource.name=="inner.txt")] | length == 1' "$BODY"
  INNER_FILE="$(jq -r '[.items[] | select(.resource_type=="file" and .resource.name=="inner.txt")][0].resource.id // empty' "$BODY" 2>/dev/null)"
  call 4c.back-inner -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/files/$INNER_FILE"
  ok_if "inner.txt read back from OxiNimbus is byte-identical (status $STATUS)" cmp -s "$BODY" "$FIX/from-alan.txt"
  # Where the new files are, and who is named as having made them: they
  # sit in the drive of the shared folder, made by Alan's stand-in account.
  WHOSE="$(db "select count(*) from storage.files f where f.id in ('$NEW_FILE', '$INNER_FILE')
                 and f.drive_id = (select drive_id from storage.folders where id = '$FC') and f.created_by = '$ALAN_CONTACT'")"
  ok_if "both uploaded files are in the shared folder's drive, recorded as made by Alan's stand-in ($WHOSE of 2)" [ "$WHOSE" = 2 ]
  note "   OpenCloud's calls at OxiNimbus's door: $(door_calls nimbus "${SHARE_URI#"$NIMBUS"}")"
  seen "OpenCloud answered POST /ocm/shares $OC_ANSWER; PUT 201, MKCOL 201, PUT in the new folder 201; all three exist in OxiNimbus, both files byte-identical"
  end
fi

echo
echo "── 5 OpenCloud shares with the OxiNimbus contact"

# What Mary owns in her personal space.
MARY_DRIVE="$(bare -u mary:demo "$OPENCLOUD/graph/v1.0/me/drives" | jq -r '[.value[] | select(.driveType=="personal")][0].id // empty' 2>/dev/null)"
MDAV="/dav/spaces/$MARY_DRIVE"
mary_put() { bare -o /dev/null -u mary:demo -X PUT --data-binary "@$1" "$OPENCLOUD$MDAV/$2"; }
mary_mkcol() { bare -o /dev/null -u mary:demo -X MKCOL "$OPENCLOUD$MDAV/$1"; }
mary_mkcol 'Shared%20by%20Mary'
mary_mkcol 'Shared%20by%20Mary/Sub'
mary_put "$FIX/agenda.txt" 'Shared%20by%20Mary/agenda.txt'
mary_put "$FIX/dataset.bin" 'Shared%20by%20Mary/dataset.bin'
mary_put "$FIX/nested.md" 'Shared%20by%20Mary/Sub/nested.md'
mary_put "$FIX/letter.txt" 'letter.txt'
mary_mkcol 'Editable%20by%20Grace'
mary_put "$FIX/mary-seed.txt" 'Editable%20by%20Grace/mary-seed.txt'
M_FOLDER="$(oc_fileid mary "$MDAV/Shared%20by%20Mary")"
M_FILE="$(oc_fileid mary "$MDAV/letter.txt")"
M_EDIT="$(oc_fileid mary "$MDAV/Editable%20by%20Grace")"
# How OpenCloud names Grace: found by search among its federated users.
GRACE_FED="$(bare -u mary:demo -G "$OPENCLOUD/graph/v1.0/users" --data-urlencode '$search="Grace"' \
  --data-urlencode "\$filter=userType eq 'Federated'" | jq -r '.value[0].id // empty' 2>/dev/null)"
note ""
note "Mary's drive $MARY_DRIVE; folder $M_FOLDER, file $M_FILE, editable folder $M_EDIT; to OpenCloud, Grace is $GRACE_FED"

# oc_share ITEM ROLE NAME: Mary shares with Grace. Leaves OpenCloud's
# permission id in $OFFER_PERM, OxiNimbus's id of the received share in
# $OFFER_SHARE, and in $OFFER_STATES every state on the way with the time
# since Mary's request ("what Grace's list says / what the table says").
OFFER_PERM="" OFFER_SHARE="" OFFER_STATES=""
PS="$NIMBUS/api/partner-shares"
oc_share() {
  local t0 now row state dbstate both last="" sent answer proof secret
  OFFER_PERM="" OFFER_SHARE="" OFFER_STATES=""
  t0="$(now_ms)"
  call "$STEP.invite" -u mary:demo -X POST "$OPENCLOUD/graph/v1beta1/drives/$MARY_DRIVE/items/$1/invite" \
    -H 'Content-Type: application/json' \
    --data "$(jq -cn --arg to "$GRACE_FED" --arg role "$2" \
      '{recipients:[{objectId:$to,"@libre.graph.recipient.type":"user"}],roles:[$role]}')"
  ok_if "OpenCloud took Mary's share request: $STATUS (want 200): $(head -c 200 "$BODY")" [ "$STATUS" = 200 ]
  OFFER_PERM="$(jq -r '.value[0].id // empty' "$BODY" 2>/dev/null)"
  sent="$(tap_wait 15 '.to=="nimbus" and .method=="POST" and .url=="/ocm/shares"')"
  printf '%s\n' "$sent" >"$OUT/$STEP.shares.exchange.json"
  answer="$(jq -r '"\(.status) \(.response_body.text)"' <<<"$sent" 2>/dev/null)"
  note "   OpenCloud sent to $NIMBUS/ocm/shares: $(jq -c '.request_body.text | fromjson | .protocol.webdav.sharedSecret="<secret>"' <<<"$sent" 2>/dev/null)"
  note "   OxiNimbus answered: $answer"
  ok_if "OxiNimbus answered OpenCloud's POST /ocm/shares $answer (want 201)" [ "${answer%% *}" = 201 ]
  # Up to 90 s for the offer to show: OxiNimbus first calls OpenCloud
  # back with the secret, and only an answer from there makes it visible.
  # Grace's list is read before the table, so a change between the two
  # reads can only make the table look further on than the list, never
  # the list ahead of the table.
  while :; do
    row="$(bare -H "$(as "$GRACE_TOKEN")" "$PS" 2>/dev/null |
      jq -r --arg n "$3" '[.[] | select(.name==$n)][0] | if . then "\(.state) \(.id)" else "absent -" end' 2>/dev/null)"
    dbstate="$(db "select state from ocm.received_shares where provider_id = '$OFFER_PERM'")"
    state="${row%% *}"
    both="${state:-?}/${dbstate:-no row}"
    now=$(($(now_ms) - t0))
    if [ "$both" != "$last" ]; then
      OFFER_STATES="${OFFER_STATES:+$OFFER_STATES, }$both at $now ms"
      last="$both"
    fi
    if [ "$state" = pending ] || [ "$state" = accepted ]; then
      OFFER_SHARE="${row#* }"
      break
    fi
    [ "$now" -ge 90000 ] && break
    sleep 0.2
  done
  note "   states (Grace's list / ocm.received_shares): $OFFER_STATES"
  note "   OxiNimbus's proof at OpenCloud: $(tap_since 'select(.to=="opencloud" and (.url|startswith("/dav/ocm/"))) | "\(.method) \(.url) Depth \(.request_headers|map(select(.[0]|ascii_downcase=="depth"))|.[0][1]) -> \(.status)"' | jq -r . | tr '\n' ',')"
  ok_if "the offer became visible to Grace within 90 s ($OFFER_STATES)" [ -n "$OFFER_SHARE" ]
  # Proof before show. Nothing but the proof asks OpenCloud for this item
  # before Grace has accepted it, so a PROPFIND there now, made with the
  # secret of the offer and answered 207, is the proof; and Grace's list
  # must not have named the offer while the table still said unverified.
  proof="$(tap_wait 5 ".to==\"opencloud\" and .method==\"PROPFIND\" and .url==\"/dav/ocm/$OFFER_PERM\" and .status==207")"
  secret="$(jq -r '.request_body.text | fromjson | .protocol.webdav.sharedSecret // empty' <<<"$sent" 2>/dev/null)"
  ok_if "OxiNimbus first asked OpenCloud for the item and was answered 207" [ -n "$proof" ]
  ok_if "it asked with the secret of the offer" same "$(header_sent "$proof" authorization)" "Bearer ${secret:-(no secret recorded)}"
  ok_if "Grace's list never named the offer while it was unverified ($OFFER_STATES)" \
    not grep -q '/unverified' <<<"${OFFER_STATES//absent\/unverified/}"
}
# from_partner NAME LOCAL_FILE PATH: Grace downloads through OxiNimbus.
from_partner() {
  call "$STEP.get.$1" -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/content?path=$(enc "$3")"
  ok_if "GET $1 through OxiNimbus answered $STATUS (want 200)" [ "$STATUS" = 200 ]
  ok_if "$1 through OxiNimbus is byte-identical ($(wc -c <"$BODY" | tr -d ' ') bytes)" cmp -s "$BODY" "$2"
}
accept_offer() {
  call "$STEP.early" -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/items?path="
  ok_if "browsing before accepting is refused: $STATUS (want 412)" [ "$STATUS" = 412 ]
  call "$STEP.accept" -X POST -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/accept"
  ok_if "accepting answered $STATUS (want 200)" [ "$STATUS" = 200 ]
  ok_if "and says the state is $(jq -r '.state' "$BODY" 2>/dev/null) (want accepted)" jq -e '.state == "accepted"' "$BODY"
}

begin 5a "folder, viewer: offer shows, Grace accepts, browses and downloads through OxiNimbus"
if [ -z "$MARY_OK" ] || [ -z "$GRACE_FED" ] || [ -z "$M_FOLDER" ]; then
  not_run 5a "$TITLE" "needs 3a (Grace is not Mary's contact)"
else
  oc_share "$M_FOLDER" "$ROLE_VIEWER" 'Shared by Mary'
  if [ -n "$OFFER_SHARE" ]; then
    accept_offer
    call 5a.items -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/items?path="
    ok_if "the root lists agenda.txt, dataset.bin and Sub: $(jq -c '[.children[].name]' "$BODY" 2>/dev/null)" \
      jq -e '[.children[].name] | (index("agenda.txt") != null and index("dataset.bin") != null and index("Sub") != null and length == 3)' "$BODY"
    call 5a.items-sub -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/items?path=Sub"
    ok_if "Sub lists nested.md: $(jq -c '[.children[].name]' "$BODY" 2>/dev/null)" jq -e '[.children[].name] == ["nested.md"]' "$BODY"
    from_partner agenda.txt "$FIX/agenda.txt" agenda.txt
    from_partner dataset.bin "$FIX/dataset.bin" dataset.bin
    from_partner Sub/nested.md "$FIX/nested.md" Sub/nested.md
    call 5a.put -X PUT -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: text/plain' --data-binary 'not allowed' "$PS/$OFFER_SHARE/content?path=nope.txt"
    REFUSED="$STATUS $(jq -r '.message // empty' "$BODY" 2>/dev/null)"
    ok_if "an upload to the view-only share is refused, and Grace told why: $REFUSED (want 403, view-only)" \
      grep -q '^403 .*view-only' <<<"$REFUSED"
    # The sender decides, so it is asked: OxiNimbus passes the upload on.
    PASSED_ON="$(tap_since 'select(.to=="opencloud" and .method=="PUT" and (.url|endswith("/nope.txt"))) | .status' | jq -r . | tr '\n' ' ' | sed 's/ $//')"
    ok_if "it was OpenCloud that refused it: it answered the PUT ${PASSED_ON:-nothing} (want 403, once)" [ "$PASSED_ON" = 403 ]
    call 5a.nope -u mary:demo "$OPENCLOUD$MDAV/Shared%20by%20Mary/nope.txt"
    ok_if "Mary's folder holds no nope.txt (GET $STATUS, want 404)" [ "$STATUS" = 404 ]
    SAID="$(door_permissions "$OFFER_PERM")"
    ok_if "OpenCloud's door says that the share is view-only: oc:permissions, share-permissions $SAID (want empty, 1)" [ "$SAID" = "'' 1" ]
    [ -z "$ERR" ] && S5A="$OFFER_SHARE" S5A_PERM="$OFFER_PERM"
  fi
  seen "OxiNimbus answered the offer 201; states (list/table): $OFFER_STATES; accepted; listed; 3 files byte-identical; Grace's upload passed on, refused by OpenCloud ${PASSED_ON:-} and shown to her as $REFUSED"
  end
fi

begin 5b "single file, viewer: offer shows, Grace accepts and downloads through OxiNimbus"
if [ -z "$MARY_OK" ] || [ -z "$GRACE_FED" ] || [ -z "$M_FILE" ]; then
  not_run 5b "$TITLE" "needs 3a (Grace is not Mary's contact)"
else
  oc_share "$M_FILE" "$ROLE_VIEWER" 'letter.txt'
  if [ -n "$OFFER_SHARE" ]; then
    accept_offer
    call 5b.items -H "$(as "$GRACE_TOKEN")" "$PS/$OFFER_SHARE/items?path="
    ok_if "the share is one file of $(wc -c <"$FIX/letter.txt" | tr -d ' ') bytes: $(jq -c '.item' "$BODY" 2>/dev/null)" \
      jq -e --argjson n "$(wc -c <"$FIX/letter.txt" | tr -d ' ')" '.item.is_folder == false and .item.size == $n and (.children | length) == 0' "$BODY"
    from_partner letter.txt "$FIX/letter.txt" ""
    ASKED="$(door_calls opencloud /dav/ocm/ | sed "s#$OFFER_PERM#<share id>#g")"
    note "   OxiNimbus's calls at OpenCloud's door: $ASKED"
  fi
  seen "OxiNimbus answered the offer 201; states (list/table): $OFFER_STATES; accepted; file byte-identical; OxiNimbus asked OpenCloud: ${ASKED:-}"
  end
fi

begin 5c "folder, editor: Grace uploads a file and creates a folder through OxiNimbus"
if [ -z "$MARY_OK" ] || [ -z "$GRACE_FED" ] || [ -z "$M_EDIT" ]; then
  not_run 5c "$TITLE" "needs 3a (Grace is not Mary's contact)"
else
  oc_share "$M_EDIT" "$ROLE_EDITOR" 'Editable by Grace'
  if [ -n "$OFFER_SHARE" ]; then
    accept_offer
    call 5c.put -X PUT -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: text/plain' --data-binary "@$FIX/from-grace.txt" \
      "$PS/$OFFER_SHARE/content?path=from-grace.txt"
    ok_if "upload through OxiNimbus answered $STATUS (want 204): $(head -c 200 "$BODY")" [ "$STATUS" = 204 ]
    call 5c.mkdir -X POST -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: application/json' --data '{"path":"Made by Grace"}' "$PS/$OFFER_SHARE/folders"
    ok_if "creating a folder through OxiNimbus answered $STATUS (want 201): $(head -c 200 "$BODY")" [ "$STATUS" = 201 ]
    call 5c.put-inner -X PUT -H "$(as "$GRACE_TOKEN")" -H 'Content-Type: text/plain' --data-binary "@$FIX/from-grace.txt" \
      "$PS/$OFFER_SHARE/content?path=$(enc 'Made by Grace/inner.txt')"
    ok_if "upload into the new folder answered $STATUS (want 204)" [ "$STATUS" = 204 ]
    call 5c.back -u mary:demo "$OPENCLOUD$MDAV/Editable%20by%20Grace/from-grace.txt"
    ok_if "Mary reads from-grace.txt in OpenCloud, byte-identical (status $STATUS)" cmp -s "$BODY" "$FIX/from-grace.txt"
    call 5c.back-inner -u mary:demo "$OPENCLOUD$MDAV/Editable%20by%20Grace/Made%20by%20Grace/inner.txt"
    ok_if "Mary reads Made by Grace/inner.txt in OpenCloud, byte-identical (status $STATUS)" cmp -s "$BODY" "$FIX/from-grace.txt"
    SAID="$(door_permissions "$OFFER_PERM")"
    ok_if "OpenCloud's door says that the share may be changed: oc:permissions, share-permissions $SAID (want DNVCK, 15)" [ "$SAID" = "'DNVCK' 15" ]
    note "   OxiNimbus's calls at OpenCloud's door: $(door_calls opencloud /dav/ocm/)"
  fi
  seen "OxiNimbus answered the offer 201; states (list/table): $OFFER_STATES; upload 204, folder 201, upload in it 204; all exist in OpenCloud, bytes identical"
  end
fi

echo
echo "── 6 taking a share back"

begin 6a "Ada removes the grant of 4a: Alan loses access in OpenCloud"
if [ -z "$A_GRANT" ] || [ -z "$A_RID" ]; then
  not_run 6a "$TITLE" "needs 4a"
else
  DAV="$OPENCLOUD/dav/spaces/$(enc "$A_RID")"
  call 6a.before -u alan:demo -X PROPFIND -H 'Depth: 1' "$DAV"
  ok_if "before: Alan can list it ($STATUS, want 207)" [ "$STATUS" = 207 ]
  mark
  call 6a.revoke -X DELETE -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/grants/$A_GRANT"
  ok_if "removing the grant answered $STATUS (want 204)" [ "$STATUS" = 204 ]
  call 6a.list -u alan:demo -X PROPFIND -H 'Depth: 1' "$DAV"
  LIST_AFTER="$STATUS $(tr -d '\n' <"$BODY" | sed -n 's/.*<s:message>\([^<]*\)<.*/\1/p' | head -c 120)"
  # "No longer works" means OpenCloud answered, and with a refusal: no
  # answer at all (curl's 000) would say nothing about access.
  ok_if "after: listing through OpenCloud is refused ($LIST_AFTER; want an answer in the 400s or 500s)" refusal "$STATUS"
  ok_if "after: the listing names none of the files" not grep -q -e 'minutes.txt' -e 'figures.bin' "$BODY"
  call 6a.get -u alan:demo "$DAV/minutes.txt"
  GET_AFTER="$STATUS"
  ok_if "after: download through OpenCloud is refused ($STATUS; want an answer in the 400s or 500s)" refusal "$STATUS"
  ok_if "after: no bytes of the file come back" not cmp -s "$BODY" "$FIX/minutes.txt"
  STILL="$(bare -u alan:demo "$OPENCLOUD/graph/v1beta1/me/drive/sharedWithMe" | jq -r '[.value[]? | select(.name=="Joint project")] | length' 2>/dev/null)"
  # And it is OxiNimbus that refused: since the grant went, its door gave
  # OpenCloud 403 for this share and served nothing of it.
  A_PATH="${A_URI#"$NIMBUS"}"
  DOOR_403="$(tap_since --arg p "$A_PATH" 'select(.to=="nimbus" and (.url|startswith($p)) and .status==403)' | wc -l | tr -d ' ')"
  DOOR_REST="$(tap_since --arg p "$A_PATH" 'select(.to=="nimbus" and (.url|startswith($p)) and .status!=403) | "\(.method) \(.status)"' | jq -r . | tr '\n' ' ')"
  ok_if "OxiNimbus's door answered OpenCloud 403 for this share ($DOOR_403 times, want at least once)" [ "$DOOR_403" -ge 1 ]
  ok_if "and gave it no other answer (${DOOR_REST:-none})" [ -z "$DOOR_REST" ]
  LINE="$(audit_wait 5 "ocm\\.dav_rejected.*no_live_grant.*share_id=${A_URI##*/}")"
  ok_if "audit line ocm.dav_rejected / no_live_grant for this share" [ -n "$LINE" ]
  DOOR="$(tap_since 'select(.to=="nimbus" and (.url|startswith("/ocm/dav/")) and .status>=400) | "\(.status) \(.response_body.text // "" | (fromjson? | .message) // .)"' | jq -r . | sort -u | head -n 2 | tr '\n' ',' | sed 's/,$//')"
  TOLD="$(tap_since 'select(.to=="opencloud" and (.url|startswith("/ocm/")))' | wc -l | tr -d ' ')"
  note "   OxiNimbus's door told OpenCloud: $DOOR"
  note "   audit: $(audit_since | grep -a -E 'role_grant.revoked|ocm.dav_rejected' | head -n 2 | sed 's/^.*event=/event=/' | tr '\n' ' ')"
  seen "grant removed 204; OxiNimbus sent OpenCloud $TOLD notifications; its door now answers OpenCloud \"$DOOR\"; OpenCloud shows Alan: PROPFIND $LIST_AFTER, GET $GET_AFTER, and lists the share $STILL times in sharedWithMe"
  end
fi

begin 6b "Mary removes the share of 5a: OxiNimbus's next read reports it withdrawn"
if [ -z "$S5A" ]; then
  not_run 6b "$TITLE" "needs 5a"
else
  call 6b.remove -u mary:demo -X DELETE "$OPENCLOUD/graph/v1beta1/drives/$MARY_DRIVE/items/$M_FOLDER/permissions/$S5A_PERM"
  ok_if "OpenCloud removed the share: $STATUS (want 204)" [ "$STATUS" = 204 ]
  sleep 2
  TOLD="$(tap_since 'select(.to=="nimbus" and (.url|startswith("/ocm/")))' | wc -l | tr -d ' ')"
  call 6b.items -H "$(as "$GRACE_TOKEN")" "$PS/$S5A/items?path="
  READ="$STATUS \"$(jq -r '.message // empty' "$BODY" 2>/dev/null)\""
  ok_if "the next listing is refused ($STATUS; want an answer in the 400s or 500s)" refusal "$STATUS"
  ok_if "and names none of the files" not grep -q -e 'agenda.txt' -e 'dataset.bin' "$BODY"
  call 6b.content -H "$(as "$GRACE_TOKEN")" "$PS/$S5A/content?path=agenda.txt"
  ok_if "the next download is refused ($STATUS; want an answer in the 400s or 500s)" refusal "$STATUS"
  ok_if "the next download gives no stale bytes" not cmp -s "$BODY" "$FIX/agenda.txt"
  call 6b.list -H "$(as "$GRACE_TOKEN")" "$PS"
  LAST_ERROR="$(jq -r --arg id "$S5A" '[.[] | select(.id==$id)][0].last_error // "null"' "$BODY" 2>/dev/null)"
  PEER="$(tap_since 'select(.to=="opencloud" and (.url|startswith("/dav/ocm/"))) | "\(.method) -> \(.status) with \(.response_body.bytes) bytes of body"' | jq -r . | sort -u | tr '\n' ',' | sed 's/,$//; s/,/, /g')"
  note "   OpenCloud sent OxiNimbus $TOLD notifications after removing the share"
  note "   OpenCloud's door answered OxiNimbus: $PEER"
  note "   Grace was told: $READ; last_error is $LAST_ERROR"
  seen "OpenCloud sent OxiNimbus $TOLD notifications; its door answers: $PEER; Grace is told: $READ; last_error $LAST_ERROR"
  # OpenCloud answers 500, not 401 or 403, when it no longer knows a
  # share's secret (README.md, "What OpenCloud 9.1.1 does").
  ok_if "Grace is told that it is over, not to try again: $READ (want 403)" grep -q '^403 .*no longer gives access' <<<"$READ"
  ok_if "last_error is \"$LAST_ERROR\" (want \"withdrawn\"; OpenCloud's door answers $PEER)" [ "$LAST_ERROR" = withdrawn ]
  end
fi

echo
echo "── 7 what OxiNimbus must refuse"

# These go to OxiNimbus's door the way a partner's server would, with the
# secrets OxiNimbus sent to OpenCloud in step 4, read from the recording.

begin 7a "one share's secret on another share's address"
if [ -z "$B_SECRET" ] || [ -z "$B_URI" ] || [ -z "$C_SECRET" ] || [ -z "$C_URI" ]; then
  not_run 7a "$TITLE" "needs 4b and 4c (two shares that are still live)"
else
  B_ID="${B_URI##*/}"
  C_ID="${C_URI##*/}"
  # First that the request itself is right: with its own secret it is served.
  call 7a.own -H "$(as "$B_SECRET")" "$B_URI/report.txt"
  ok_if "4b's own secret on 4b's address answers $STATUS (want 200)" [ "$STATUS" = 200 ]
  ok_if "and serves the file" cmp -s "$BODY" "$FIX/report.txt"
  # 4c's secret is live and belongs to the same partner and the same
  # contact; only the share differs.
  mark
  call 7a.c-on-b -H "$(as "$C_SECRET")" "$B_URI/report.txt"
  CROSS1="$STATUS"
  ok_if "4c's live secret on 4b's address answered $STATUS (want 401)" [ "$STATUS" = 401 ]
  ok_if "no bytes of the file come back" not cmp -s "$BODY" "$FIX/report.txt"
  LINE="$(audit_wait 5 "ocm\\.dav_rejected.*bad_secret.*share_id=$B_ID")"
  ok_if "audit line ocm.dav_rejected / bad_secret naming share 4b" [ -n "$LINE" ]
  mark
  call 7a.b-on-c -X PROPFIND -H 'Depth: 1' -H "$(as "$B_SECRET")" "$C_URI"
  CROSS2="$STATUS"
  ok_if "4b's live secret on 4c's address answered $STATUS (want 401)" [ "$STATUS" = 401 ]
  ok_if "the answer lists nothing of the folder" not grep -q -e 'seed.txt' -e 'from-alan.txt' "$BODY"
  ok_if "audit line ocm.dav_rejected / bad_secret naming share 4c" [ -n "$(audit_wait 5 "ocm\\.dav_rejected.*bad_secret.*share_id=$C_ID")" ]
  call 7a.b-put-c -X PUT -H "$(as "$B_SECRET")" --data-binary 'written with the wrong secret' "$C_URI/intruder.txt"
  ok_if "a PUT into 4c with 4b's secret answered $STATUS (want 401)" [ "$STATUS" = 401 ]
  call 7a.resources -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/folders/$FC/resources"
  ok_if "and wrote nothing: $(jq -c '[.items[] | .resource.name]' "$BODY" 2>/dev/null)" \
    jq -e '[.items[] | select(.resource.name=="intruder.txt")] | length == 0' "$BODY"
  # The secret of 4a, whose grant step 6a removed, opens 4b no more than a live one.
  DEAD="not tried"
  if [ -n "$A_SECRET" ]; then
    call 7a.a-on-b -H "$(as "$A_SECRET")" "$B_URI/report.txt"
    DEAD="$STATUS"
    ok_if "the secret of the removed share 4a on 4b's address answered $STATUS (want 401)" [ "$STATUS" = 401 ]
    ok_if "no bytes of the file come back" not cmp -s "$BODY" "$FIX/report.txt"
  fi
  seen "own secret 200; 4c's on 4b $CROSS1, 4b's on 4c $CROSS2 (PROPFIND and PUT, nothing written); removed 4a's on 4b $DEAD; audit: $(event_of "$LINE")"
  end
fi

begin 7b "the secret of share 4a after its grant was removed"
if [ -z "$A_SECRET" ] || [ -z "$A_GRANT" ]; then
  not_run 7b "$TITLE" "needs 4a and 6a"
else
  call 7b.list -X PROPFIND -H 'Depth: 1' -H "$(as "$A_SECRET")" "$A_URI"
  LISTED="$STATUS"
  # 403 while OxiNimbus still knows the share; 401 once its housekeeping
  # (every minute) has forgotten a share whose grant is gone.
  ok_if "PROPFIND answered $STATUS (want 403 or 401)" grep -qx -e 403 -e 401 <<<"$STATUS"
  call 7b.get -H "$(as "$A_SECRET")" "$A_URI/minutes.txt"
  ok_if "GET answered $STATUS (want 403 or 401)" grep -qx -e 403 -e 401 <<<"$STATUS"
  ok_if "no bytes of the file come back" not cmp -s "$BODY" "$FIX/minutes.txt"
  ok_if "the listing names none of the files" not grep -q -e 'minutes.txt' -e 'figures.bin' "$OUT/7b.list.body"
  LINE="$(audit_wait 5 "ocm\\.dav_rejected.*(no_live_grant|unknown_share).*share_id=${A_URI##*/}")"
  ok_if "audit line ocm.dav_rejected / no_live_grant (or unknown_share) naming share 4a" [ -n "$LINE" ]
  seen "PROPFIND $LISTED, GET $STATUS; audit: $(event_of "$LINE")"
  end
fi

begin 7c "PUT with a viewer secret"
if [ -z "$B_SECRET" ] || [ -z "$B_URI" ]; then
  not_run 7c "$TITLE" "needs 4b"
else
  call 7c.put -X PUT -H "$(as "$B_SECRET")" --data-binary 'overwrite attempt' "$B_URI/report.txt"
  PUT_STATUS="$STATUS"
  ok_if "PUT answered $STATUS (want 403): $(head -c 160 "$BODY")" [ "$STATUS" = 403 ]
  LINE="$(audit_wait 5 "ocm\\.dav_rejected.*read_only.*share_id=${B_URI##*/}.*method=PUT")"
  ok_if "audit line ocm.dav_rejected / read_only naming share 4b and PUT" [ -n "$LINE" ]
  call 7c.get -H "$(as "$B_SECRET")" "$B_URI/report.txt"
  ok_if "the file is unchanged (GET $STATUS, want 200)" [ "$STATUS" = 200 ]
  ok_if "and byte-identical" cmp -s "$BODY" "$FIX/report.txt"
  call 7c.owner -H "$(as "$ADA_TOKEN")" "$NIMBUS/api/files/$FB"
  ok_if "and unchanged for its owner too (GET $STATUS)" cmp -s "$BODY" "$FIX/report.txt"
  seen "$PUT_STATUS; file unchanged; audit: $(event_of "$LINE")"
  end
fi

begin 7d "an offer from a sender whose host is not a partner"
BEFORE="$(db 'select count(*) from ocm.received_shares')"
call 7d -X POST "$NIMBUS/ocm/shares" -H 'Content-Type: application/json' --data "$(jq -cn --arg to "$GRACE_ID@$NIMBUS_HOST" '{
  shareWith:$to, name:"Unsolicited", description:"", providerId:"11111111-2222-4333-8444-555555555555",
  owner:"mallory@https://stranger.test@stranger.test", sender:"mallory@https://stranger.test@stranger.test",
  ownerDisplayName:"", senderDisplayName:"Mallory Madeup", shareType:"user", expiration:0, resourceType:"folder",
  protocol:{name:"multi", options:{}, webdav:{sharedSecret:"notasecretnotasecretnotasecret12", permissions:["read"],
  uri:"https://stranger.test/dav/ocm/11111111-2222-4333-8444-555555555555"}}}')"
ANSWER="$STATUS $(head -c 80 "$BODY")"
# By design the answer is the same 201 a kept offer gets, so the reply
# tells an outsider nothing. "Refused" means: nothing kept, nothing shown.
ok_if "the answer is $ANSWER (want the uniform 201)" [ "$STATUS" = 201 ]
LINE="$(audit_wait 5 'ocm\.share_rejected.*unknown_partner')"
ok_if "audit line ocm.share_rejected / unknown_partner" [ -n "$LINE" ]
sleep 6 # past both proof attempts, had the offer been kept
AFTER="$(db 'select count(*) from ocm.received_shares')"
ok_if "ocm.received_shares could be counted" [ -n "$BEFORE" ]
ok_if "nothing was stored (ocm.received_shares: $BEFORE before, $AFTER after)" [ "$BEFORE" = "$AFTER" ]
call 7d.list -H "$(as "$GRACE_TOKEN")" "$PS"
ok_if "Grace's list has no 'Unsolicited'" jq -e 'map(select(.name=="Unsolicited")) | length == 0' "$BODY"
seen "$ANSWER (the uniform answer); nothing stored ($BEFORE rows before, $AFTER after), nothing shown; audit: $(event_of "$LINE")"
end

begin 7e "an invitation token that was already used"
if [ -z "$INVITE_TOKEN_USED" ]; then
  not_run 7e "$TITLE" "needs 2 (no redeemed invitation)"
else
  BEFORE="$(db 'select count(*) from ocm.contacts')"
  call 7e -X POST "$NIMBUS/ocm/invite-accepted" -H 'Content-Type: application/json' --data "$(jq -cn --arg t "$INVITE_TOKEN_USED" '{
    userID:"0c0ffee0-dd7e-11ef-a543-03775734d0f7@https://opencloud.test", email:"dennis@example.org",
    name:"Dennis Ritchie", recipientProvider:"opencloud.test", token:$t}')"
  ANSWER="$STATUS $(head -c 120 "$BODY" | tr -d '\n')"
  ok_if "the second redemption answered $ANSWER (want 400)" [ "$STATUS" = 400 ]
  LINE="$(audit_wait 5 'ocm\.invite_rejected.*unknown_token')"
  ok_if "audit line ocm.invite_rejected / unknown_token" [ -n "$LINE" ]
  AFTER="$(db 'select count(*) from ocm.contacts')"
  ok_if "ocm.contacts could be counted" [ -n "$BEFORE" ]
  ok_if "no contact was added (ocm.contacts: $BEFORE before, $AFTER after)" [ "$BEFORE" = "$AFTER" ]
  ok_if "no remote user named Dennis Ritchie was stored" [ "$(db "select count(*) from ocm.remote_users where display_name = 'Dennis Ritchie'")" = 0 ]
  seen "$ANSWER; no contact added; audit: $(event_of "$LINE")"
  end
fi

begin 7f "a made-up offer in the name of a real contact is kept unproved and never shown"
if [ -z "$MARY_OK" ] || ! jq -e '.request_body.text | fromjson | .sender' "$OUT/5a.shares.exchange.json" >/dev/null 2>&1; then
  not_run 7f "$TITLE" "needs 5a (an offer OpenCloud really sent, to copy the sender from)"
else
  # Everything as in the offer OpenCloud sent in 5a (partner, sender,
  # recipient, an address on the partner's own door), but for a share id
  # and a secret OpenCloud never issued. Only asking OpenCloud can tell.
  FORGED=0f0f0f0f-1111-4222-8333-444444444444
  call 7f -X POST "$NIMBUS/ocm/shares" -H 'Content-Type: application/json' --data "$(jq -c --arg id "$FORGED" --arg o "$OPENCLOUD" \
    '.request_body.text | fromjson | .providerId = $id | .name = "Forged offer"
     | .protocol.webdav.sharedSecret = "madeupmadeupmadeupmadeupmadeup12" | .protocol.webdav.uri = ($o + "/dav/ocm/" + $id)' \
    "$OUT/5a.shares.exchange.json")"
  ANSWER="$STATUS"
  ok_if "the answer is $STATUS (want the uniform 201)" [ "$STATUS" = 201 ]
  KEPT="$(db "select state from ocm.received_shares where provider_id = '$FORGED'")"
  ok_if "OxiNimbus kept it as \"$KEPT\" (want unverified)" [ "$KEPT" = unverified ]
  ASKED="$(tap_wait 10 ".to==\"opencloud\" and .method==\"PROPFIND\" and .url==\"/dav/ocm/$FORGED\"")"
  ok_if "OxiNimbus asked OpenCloud for the item" [ -n "$ASKED" ]
  sleep 7 # past both quick proofs (1 s and 4 s later)
  PROOFS="$(tap_since --arg u "/dav/ocm/$FORGED" 'select(.to=="opencloud" and .url==$u) | "\(.method) -> \(.status)"' | jq -r . | sort | uniq -c | sed 's/^ *//' | tr '\n' ',' | sed 's/,$//')"
  ok_if "OpenCloud never answered 207 for it ($PROOFS)" not grep -q -- '-> 20' <<<"$PROOFS"
  KEPT="$(db "select state from ocm.received_shares where provider_id = '$FORGED'")"
  ok_if "after both proofs it is still \"$KEPT\" (want unverified)" [ "$KEPT" = unverified ]
  call 7f.list -H "$(as "$GRACE_TOKEN")" "$PS"
  ok_if "Grace's list was read (status $STATUS)" jq -e 'type == "array" and length >= 1' "$BODY"
  ok_if "Grace's list has no 'Forged offer'" jq -e 'map(select(.name=="Forged offer")) | length == 0' "$BODY"
  FORGED_ROW="$(db "select id from ocm.received_shares where provider_id = '$FORGED'")"
  call 7f.items -H "$(as "$GRACE_TOKEN")" "$PS/$FORGED_ROW/items?path="
  ok_if "asking for it by its id answers $STATUS (want 404)" [ "$STATUS" = 404 ]
  call 7f.accept -X POST -H "$(as "$GRACE_TOKEN")" "$PS/$FORGED_ROW/accept"
  ok_if "accepting it by its id answers $STATUS (want 404)" [ "$STATUS" = 404 ]
  ok_if "it is still unverified after that" [ "$(db "select state from ocm.received_shares where provider_id = '$FORGED'")" = unverified ]
  LINE="$(audit_wait 5 "partner_share\\.rejected.*not_found_for_caller.*share_id=$FORGED_ROW")"
  ok_if "audit line partner_share.rejected / not_found_for_caller" [ -n "$LINE" ]
  seen "$ANSWER (the uniform answer); kept as $KEPT; OxiNimbus asked OpenCloud: $PROOFS; never in Grace's list; by its id: 404"
  end
fi

echo
echo "── 8 what OxiNimbus logged during all of the above"

# Lines the steps above explain. The rest is a finding or a failure.
#   - start: three old migrations open and close their own transaction
#     (PostgreSQL notices), the banner before the first admin exists, a
#     locale name, a legacy directory that a new storage folder lacks,
#     the key for partners' secrets that a first start makes;
#   - the door and the OCM endpoints log every answer in the 400s they
#     give: the refusals of 6a and 7, and what OpenCloud asks before it
#     writes (404 for the file it is about to PUT, 405 for the second
#     MKCOL).
EXPLAINED='sqlx::postgres::notice: there is (no|already a) transaction in progress'
EXPLAINED="$EXPLAINED|oxicloud::common::di: ([^ -~]|Failed to load translations for zh-tw)"
EXPLAINED="$EXPLAINED|oxicloud::dedup: legacy transcode directory neither removed nor moved aside"
EXPLAINED="$EXPLAINED|oxicloud::ocm: a key for partners' share secrets was created;"
EXPLAINED="$EXPLAINED|http::ocm: client_error status=4[0-9][0-9] "

begin 8a "OxiNimbus logged no warning or error that the steps do not explain"
LOUD="$(plain "$NIMBUS_LOG" | grep -a -E '^[^ ]+ +(WARN|ERROR) ')"
REST="$(grep -a -v -E " ($EXPLAINED)" <<<"$LOUD" | grep -a .)"
note "   warnings and errors in all: $(grep -a -c . <<<"$LOUD"); not explained by a step: $(grep -a -c . <<<"$REST")"
[ -z "$REST" ] || note "$(sed 's/^/   unexplained: /' <<<"$REST")"
ok_if "the log could be read ($(grep -a -c . <<<"$LOUD") warnings and errors, the start banner among them)" grep -a -q 'oxicloud::common::di' <<<"$LOUD"
ok_if "nothing unexplained (found: $(head -n 3 <<<"$REST" | cut -c 1-300 | tr '\n' ' '))" [ -z "$REST" ]
seen "$(grep -a -c . <<<"$LOUD") warnings and errors, each explained by a step"
end

begin 8b "every refusal in OxiNimbus's audit log is one a step provoked"
# event/reason of every audit line that says no, and the step that caused it.
WANTED='ocm.dav_rejected/no_live_grant'    # 6a (OpenCloud's knocks after the grant went), 7b
WANTED="$WANTED ocm.dav_rejected/unknown_share" # 7b, once housekeeping has forgotten the share
WANTED="$WANTED ocm.dav_rejected/bad_secret"    # 7a
WANTED="$WANTED ocm.dav_rejected/read_only"     # 7c
WANTED="$WANTED ocm.share_rejected/unknown_partner" # 7d
WANTED="$WANTED ocm.invite_rejected/unknown_token"  # 7e
WANTED="$WANTED partner_share.rejected/read_only"   # 5a, Grace's upload to a view-only share
WANTED="$WANTED partner_share.rejected/not_found_for_caller" # 7f, the unproved offer asked for by its id
REFUSALS="$(plain "$NIMBUS_LOG" | grep -a ' audit: ' | grep -a -E 'event="[^"]*(reject|denied|refus|fail|forbid|block|invalid)[^"]*"' |
  sed -E 's/^.*event="([^"]*)"( reason="?([^" ]*)"?)?.*/\1\/\3/' | sort | uniq -c | sed 's/^ *//')"
note "   refusals in the audit log (count event/reason):"
note "$(sed 's/^/     /' <<<"$REFUSALS")"
STRAY=""
while read -r COUNT PAIR; do
  [ -n "$PAIR" ] || continue
  case " $WANTED " in
    *" $PAIR "*) ;;
    *) STRAY="${STRAY:+$STRAY, }$COUNT x $PAIR" ;;
  esac
done <<<"$REFUSALS"
ok_if "the audit log holds refusals at all ($(grep -c . <<<"$REFUSALS") kinds)" [ -n "$REFUSALS" ]
ok_if "none that no step provoked: ${STRAY:-none}" [ -z "$STRAY" ]
seen "$(tr '\n' ',' <<<"$REFUSALS" | sed 's/,$//; s/,/, /g')"
end

begin 8c "what Alan wrote in 4c counts toward Ada's used space, not toward his stand-in's"
if [ -z "$C_URI" ]; then
  not_run 8c "$TITLE" "needs 4c"
else
  USED="$(db "select u.storage_used_bytes from auth.users u where u.id = '$ADA_ID'")"
  HELD="$(db "select sum(d.used_bytes) from storage.drives d join storage.role_grants g on g.resource_type = 'drive' and g.resource_id = d.id and g.role = 'owner' and g.subject_type = 'user' and g.subject_id = '$ADA_ID' where d.kind = 'personal'")"
  ok_if "Ada's account says $USED B, her personal drive holds $HELD B (want the same)" same "$USED" "$HELD"
  THEIRS="$(db "select storage_used_bytes from auth.users where id = '$ALAN_CONTACT'")"
  ok_if "Alan's stand-in uses $THEIRS B (want 0)" [ "$THEIRS" = 0 ]
  seen "$USED B on her account and in her personal drive, Alan's two uploads of $(wc -c <"$FIX/from-alan.txt" | tr -d ' ') B among them; his stand-in 0 B"
  end
fi

# ── the end ─────────────────────────────────────────────────────────────

docker logs "$C_OPENCLOUD" >"$WORK/logs/opencloud.log" 2>&1
echo
echo "$PASSED ok, $FAILED failed, $NOT_RUN not run, in $(($(date +%s) - STARTED_AT)) s"
echo "evidence: $EVIDENCE   bodies: $OUT/   exchanges: $TAP   logs: $WORK/logs/"
[ "$FAILED" -eq 0 ] && [ "$NOT_RUN" -eq 0 ]
