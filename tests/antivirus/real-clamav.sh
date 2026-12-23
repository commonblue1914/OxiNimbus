#!/usr/bin/env bash
# Virus-scan proof against the real ClamAV image (M3 phase C).
#
#   tests/antivirus/real-clamav.sh
#
# OPT-IN. Not part of `just api-test` or any default suite: it pulls the
# official ClamAV image (about 400 MB, signatures inside), and clamd
# needs about 1.5 GB of memory and a minute or two to load them. The API
# suite and the multi-tenant gate cover every upload door, the quarantine
# and outages against a stand-in (`fake-clamd`); this script proves the
# client speaks to the real clamd, with the settings the Compose
# `antivirus` profile uses.
#
#   1. clamd from CLAMAV_IMAGE with StreamMaxLength 100M, as the profile;
#   2. a single-tenant server with OXICLOUD_ANTIVIRUS_SCANNER=clamav, so
#      scanning is on by default (GET /api/admin/tenant/antivirus);
#   3. a clean file is stored; the EICAR test file is refused (403) on the
#      REST and WebDAV doors, named by ClamAV, held in quarantine and
#      absent from the folder;
#   4. a 120 MB file with the EICAR string past the first 100 MB is
#      stored and listed as partly scanned (100,000,000 bytes), so the
#      default OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE fits the profile's
#      StreamMaxLength;
#   5. with OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE=0 (whole files) the same
#      size goes past StreamMaxLength: refused (503, Retry-After), nothing
#      stored, audited as `scanner_stream_limit`.
#
# The EICAR string is built here at run time, never stored in the repo.
#
# Settings (environment):
#   CLAMAV_IMAGE  (default: docker.io/clamav/clamav:1.5, as docker-compose.yml)
#   CONTAINER_ENGINE  (default: podman when installed, else docker)
#   CLAMD_PORT    host port for clamd (default 13311)
#   OXICLOUD_BIN  server binary (default target/debug/oxicloud)
#
# Needs: podman or docker, curl, jq, psql, hurl, and the debug server:
# cargo build --features dev --bin oxicloud. Uses the API suite's port
# and database, so it cannot run at the same time as tests/api/run.sh.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$HERE/../.." && pwd)"
COMMON="$REPO_ROOT/tests/common"
# shellcheck source=../api/test.env
source "$REPO_ROOT/tests/api/test.env"
BIN="${OXICLOUD_BIN:-$REPO_ROOT/target/debug/oxicloud}"
[[ -x "$BIN" ]] || { echo "missing $BIN: cargo build --features dev --bin oxicloud"; exit 1; }
ENGINE="${CONTAINER_ENGINE:-$(command -v podman >/dev/null 2>&1 && echo podman || echo docker)}"
for tool in "$ENGINE" curl jq psql hurl; do
  command -v "$tool" >/dev/null 2>&1 || { echo "missing tool: $tool"; exit 1; }
done
IMAGE="${CLAMAV_IMAGE:-docker.io/clamav/clamav:1.5}"
CLAMD_PORT="${CLAMD_PORT:-13311}"
CLAMD_NAME="oxicloud-av-proof-clamd"

WORK=$(mktemp -d /var/tmp/oxicloud-av-proof.XXXXXX)
SERVER_PID=""
cleanup() {
  [[ -n "$SERVER_PID" ]] && kill "$SERVER_PID" 2>/dev/null || true
  "$ENGINE" rm -f "$CLAMD_NAME" >/dev/null 2>&1 || true
  bash "$COMMON/stop-db.sh" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT
log() { echo "[av-proof] $*"; }
fail() { echo "[av-proof] FAIL: $*" >&2; [[ -f "$WORK/server.log" ]] && tail -5 "$WORK/server.log" | cut -c1-300 >&2; exit 1; }
db() { PGPASSWORD=oxicloud_test psql -h 127.0.0.1 -p 5433 -U oxicloud_test -d oxicloud_test -tAq "$@"; }

clamd_ping() {
  local reply=""
  exec 3<>"/dev/tcp/127.0.0.1/$CLAMD_PORT" || return 1
  printf 'zPING\0' >&3
  IFS= read -r -d '' -t 5 reply <&3 || true
  exec 3>&-
  [[ "$reply" == PONG ]]
}

start_server() {
  (
    set -a
    # shellcheck source=../common/server.env
    source "$COMMON/server.env"
    OXICLOUD_SERVER_PORT="${base_url##*:}"
    OXICLOUD_STORAGE_PATH="$WORK/storage"
    OXICLOUD_ANTIVIRUS_SCANNER=clamav
    OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET="tcp://127.0.0.1:$CLAMD_PORT"
    for kv in "$@"; do export "${kv?}"; done
    set +a
    exec "$BIN" --config "$COMMON/server.env"
  ) >>"$WORK/server.log" 2>&1 &
  SERVER_PID=$!
  for _ in $(seq 1 180); do
    curl -sf "$base_url/ready" >/dev/null 2>&1 && return
    kill -0 "$SERVER_PID" 2>/dev/null || fail "server exited"
    sleep 1
  done
  fail "server did not become ready"
}

# The EICAR test file: 68 bytes, no newline (ClamAV matches it exactly).
# Split so the repo never holds it whole.
eicar() { printf '%s%s' 'X5O!P%@AP[4\PZX54(P^)7CC)7}$EICAR' '-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*'; }
eicar >"$WORK/eicar.com"
[[ "$(wc -c <"$WORK/eicar.com")" -eq 68 ]] || fail "EICAR string is not 68 bytes"
printf 'An ordinary text file for the ClamAV proof.\n' >"$WORK/clean.txt"
# The EICAR string past the first 100 MB, then the same size with another
# tail (a different hash, so nothing is taken as already scanned).
{ head -c 120000000 /dev/zero; eicar; } >"$WORK/big-tail.bin"
{ head -c 120000000 /dev/zero; printf 'whole'; } >"$WORK/big-whole.bin"

log "── $IMAGE"
"$ENGINE" rm -f "$CLAMD_NAME" >/dev/null 2>&1 || true
# As the Compose profile, without freshclam: the image's own signatures
# are enough for EICAR and keep the run off the network.
"$ENGINE" run -d --name "$CLAMD_NAME" -p "127.0.0.1:$CLAMD_PORT:3310" \
  -e CLAMD_CONF_StreamMaxLength=100M -e CLAMAV_NO_FRESHCLAMD=true "$IMAGE" >/dev/null
for _ in $(seq 1 600); do
  clamd_ping 2>/dev/null && break
  "$ENGINE" inspect -f '{{.State.Running}}' "$CLAMD_NAME" 2>/dev/null | grep -q true \
    || { "$ENGINE" logs "$CLAMD_NAME" 2>&1 | tail -20; fail "clamd container stopped"; }
  sleep 1
done
clamd_ping || fail "clamd did not answer PING"
log "$("$ENGINE" exec "$CLAMD_NAME" clamd --version)"

bash "$COMMON/stop-db.sh" >/dev/null 2>&1 || true
bash "$COMMON/spawn-db.sh" >"$WORK/db.log" 2>&1 || { tail -20 "$WORK/db.log"; exit 1; }
rm -rf "$WORK/storage" && mkdir -p "$WORK/storage"
start_server
hurl --variables-file "$REPO_ROOT/tests/api/test.env" --test "$REPO_ROOT/tests/api/setup.hurl" \
  >"$WORK/setup.log" 2>&1 || { cat "$WORK/setup.log"; exit 1; }
TOKEN=$(curl -sf -X POST "$base_url/api/auth/login" -H "Content-Type: application/json" \
  -d "{\"username\":\"$username\",\"password\":\"$password\"}" | jq -r '.access_token')
AUTH="Authorization: Bearer $TOKEN"
HOME_ID=$(curl -sf -H "$AUTH" "$base_url/api/folders" | jq -r '.[0].id')

# upload <file> <name>: prints the HTTP status; the body goes to $WORK/body.
upload() {
  curl -s -o "$WORK/body" -D "$WORK/headers" -w '%{http_code}' -H "$AUTH" \
    -F "folder_id=$HOME_ID" -F "file=@$1;filename=$2" "$base_url/api/files/upload"
}
in_folder() {
  curl -sf -H "$AUTH" "$base_url/api/files?folder_id=$HOME_ID" \
    | jq -r --arg n "$1" '[.. | objects | select(.name? == $n)] | length'
}

# 1. A single-tenant install follows the server setting: on.
setting=$(curl -sf -H "$AUTH" "$base_url/api/admin/tenant/antivirus")
[[ "$(jq -c . <<<"$setting")" == '{"enabled":true,"available":true}' ]] || fail "setting: $setting"

# 2. Clean in, EICAR out (REST and WebDAV), held and named by ClamAV.
[[ "$(upload "$WORK/clean.txt" clean.txt)" == 201 ]] || fail "clean upload: $(cat "$WORK/body")"
[[ "$(upload "$WORK/eicar.com" eicar-rest.com)" == 403 ]] || fail "EICAR over REST: $(cat "$WORK/body")"
jq -e '.error_type == "ContentQuarantined" and (.message | test("eicar"; "i"))' "$WORK/body" >/dev/null \
  || fail "EICAR refusal body: $(cat "$WORK/body")"
log "   REST refused: $(jq -r .message "$WORK/body")"
code=$(curl -s -o "$WORK/body" -w '%{http_code}' -H "$AUTH" -H "Content-Type: application/octet-stream" \
  -T "$WORK/eicar.com" "$base_url/webdav/eicar-dav.com")
[[ "$code" == 403 ]] || fail "EICAR over WebDAV: $code $(cat "$WORK/body")"
[[ "$(in_folder eicar-rest.com)" == 0 && "$(in_folder eicar-dav.com)" == 0 ]] || fail "EICAR stored"
held=$(curl -sf -H "$AUTH" "$base_url/api/admin/tenant/quarantine")
[[ "$(jq '[.[] | select(.state == "held" and (.threat | test("eicar"; "i")))] | length' <<<"$held")" == 2 ]] \
  || fail "quarantine: $held"
log "   held: $(jq -r '[.[] | .file_name + " (" + .threat + ")"] | join(", ")' <<<"$held")"

# 3. The default scan size against the profile's StreamMaxLength.
[[ "$(upload "$WORK/big-tail.bin" big-tail.bin)" == 201 ]] || fail "120 MB upload: $(cat "$WORK/body")"
partial=$(curl -sf -H "$AUTH" "$base_url/api/admin/tenant/antivirus/partly-scanned")
[[ "$(jq -c '[.[] | select(.name == "big-tail.bin") | .scanned_bytes]' <<<"$partial")" == '[100000000]' ]] \
  || fail "partly scanned: $partial"
log "   120 MB file stored after its first 100,000,000 bytes passed"

# 4. Whole-file scanning past StreamMaxLength fails closed.
kill "$SERVER_PID"; wait "$SERVER_PID" 2>/dev/null || true; SERVER_PID=""
start_server OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE=0
[[ "$(upload "$WORK/big-whole.bin" big-whole.bin)" == 503 ]] || fail "past StreamMaxLength: $(cat "$WORK/body")"
grep -qi '^retry-after: 30' "$WORK/headers" || fail "no Retry-After"
[[ "$(in_folder big-whole.bin)" == 0 ]] || fail "big-whole.bin stored"
grep -Eq 'antivirus.upload_refused.*scanner_stream_limit' "$WORK/server.log" \
  || fail "missing audit line: antivirus.upload_refused scanner_stream_limit"
[[ "$(db -c "SELECT count(*) FROM storage.files WHERE name LIKE 'eicar-%' OR name = 'big-whole.bin'")" == 0 ]] \
  || fail "refused content has a file row"
log "   whole-file scan past StreamMaxLength refused (503), nothing stored"

kill "$SERVER_PID"; wait "$SERVER_PID" 2>/dev/null || true; SERVER_PID=""
log "PASS: real ClamAV ($IMAGE) checked uploads as the Compose profile sets it up"
