#!/usr/bin/env bash
# The AI connector against the programs it is meant for: one OxiNimbus,
# and Claude Code, Codex, the official SDKs, the MCP Inspector, the
# official conformance suite and a local model, doing what people do with
# them.
#
#   tests/ai-connector/run.sh            run every step, stop everything
#   KEEP=1 tests/ai-connector/run.sh     leave the rig up afterwards
#   tests/ai-connector/run.sh up         build the rig, run no step
#   tests/ai-connector/run.sh walk [..]  run the steps (or the named ones)
#                                        on a rig that is up
#   tests/ai-connector/run.sh down       stop what was left up
#
# Prints one line per step: ok, skipped or FAILED with the reason. Exit
# status: 0 when no step failed, 1 when one did, 2 when the rig could not
# be built. What it needs, and what the steps are: README.md.
#
# Everything it starts is named ai-interop-* and is stopped on exit. The
# programs keep their settings under the work directory, never in the home
# directory of whoever runs this. Made-up data only.
set -uo pipefail
export LC_ALL=C

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
export WORK="${AI_WORK:-/var/tmp/ai-interop}"
ENGINE="${CONTAINER_ENGINE:-$(command -v podman || command -v docker || true)}"
BIN="${AI_BIN:-$ROOT/target/debug/oxicloud}"
PG_IMAGE="${AI_PG_IMAGE:-docker.io/library/postgres:18.2-alpine3.23}"
LLAMA_IMAGE="${AI_LLAMA_IMAGE:-ghcr.io/ggml-org/llama.cpp:server}"
# Apache-2.0, about 1.3 GB. Small enough for a laptop, and it asks for
# tools the way larger ones do.
MODEL_URL="${AI_MODEL_URL:-https://huggingface.co/ggml-org/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf}"

PG_PORT="${AI_PG_PORT:-5546}"
NIMBUS_PORT="${AI_NIMBUS_PORT:-8187}"
export MODEL_PORT="${AI_MODEL_PORT:-8188}"

# The versions the results in docs/architecture/ai-connector.md are from.
# AI_LATEST=1 takes the newest of each instead.
NODE_CLIENTS="@modelcontextprotocol/client@2.6.0 @modelcontextprotocol/sdk@1.32.3
  @modelcontextprotocol/inspector@2.21.0 @modelcontextprotocol/conformance@0.2.0
  mcp-remote@0.20.0 @openai/codex@0.180.0 @anthropic-ai/claude-code@2.1.358"
PYTHON_CLIENTS="mcp==2.4.1"
if [ "${AI_LATEST:-0}" = 1 ]; then
  NODE_CLIENTS="$(sed -E 's/(.)@[0-9.]+/\1@latest/g' <<<"$NODE_CLIENTS")"
  PYTHON_CLIENTS=mcp
fi

# `localhost`, because signing in needs HTTPS anywhere else.
export NIMBUS="http://localhost:$NIMBUS_PORT"
export NIMBUS_LOG="$WORK/oxinimbus.log" PASSWORD='Made-up-pass-2026!'
export CLIENTS="$WORK/clients"

# The work directory is deleted and rebuilt by every run (the downloaded
# model is kept). Refuse a setting that points anywhere this script did
# not make.
case "$(basename "$WORK")" in
  ai-interop*) ;;
  *) echo "rig: AI_WORK must name a directory called ai-interop…, not $WORK" >&2; exit 2 ;;
esac
export MODEL="$WORK/model/model.gguf"

die() { echo "rig: $*" >&2; exit 2; }

wait_for() { # seconds, what, command …
  local limit=$1 what=$2 n=0; shift 2
  until "$@" >/dev/null 2>&1; do
    n=$((n + 1))
    [ "$n" -le "$limit" ] || die "$what did not come up within ${limit}s"
    sleep 1
  done
}

stop_rig() {
  local pid
  if pid="$(cat "$WORK/oxinimbus.pid" 2>/dev/null)" &&
     tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | grep -q ai-interop; then
    kill "$pid" 2>/dev/null
    while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
  fi
  rm -f "$WORK/oxinimbus.pid"
  "$ENGINE" rm -f -v ai-interop-pg ai-interop-model >/dev/null 2>&1
  return 0
}

start_nimbus() {
  # Its own name, so that `down` stops this process and no other.
  cp "$BIN" "$WORK/ai-interop-oxinimbus" || die "no server binary at $BIN (cargo build --features dev --bin oxicloud)"
  (
    cd "$ROOT" || exit 1
    exec env -i PATH="$PATH" HOME="$HOME" \
      OXICLOUD_DB_CONNECTION_STRING="postgres://postgres:postgres@127.0.0.1:$PG_PORT/oxi_ai" \
      OXICLOUD_STORAGE_PATH="$WORK/storage" OXICLOUD_STATIC_PATH="$ROOT/static-dist" \
      OXICLOUD_SERVER_PORT="$NIMBUS_PORT" OXICLOUD_BASE_URL="$NIMBUS" \
      OXICLOUD_COOKIE_SECURE=false OXICLOUD_JWT_SECRET=ai-interop-only-secret-0123456789abc \
      OXICLOUD_ENABLE_AUTH=true OXICLOUD_AUTH_OPAQUE_MODE=off OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 \
      OXICLOUD_AI_CONNECTOR_CLIENT_METADATA="${AI_CLIENT_METADATA:-true}" \
      RUST_LOG="info,audit=info,sqlx=warn" \
      "$WORK/ai-interop-oxinimbus" >>"$NIMBUS_LOG" 2>&1
  ) &
  echo $! >"$WORK/oxinimbus.pid"
  wait_for 90 OxiNimbus curl -sf "$NIMBUS/api/config"
}

start_model() {
  [ "${AI_MODEL:-1}" = 1 ] || return 0
  if [ ! -s "$MODEL" ]; then
    mkdir -p "$(dirname "$MODEL")"
    curl -fsSL -o "$MODEL.part" "$MODEL_URL" && mv "$MODEL.part" "$MODEL" || die "the model"
  fi
  # Reached on this machine only.
  "$ENGINE" run -d --name ai-interop-model -p "127.0.0.1:$MODEL_PORT:8080" \
    -v "$(dirname "$MODEL"):/model:ro" "$LLAMA_IMAGE" \
    -m /model/model.gguf --host 0.0.0.0 --port 8080 -c 16384 -np 1 --jinja >/dev/null || die "llama.cpp"
  wait_for 180 "the model" curl -sf "http://127.0.0.1:$MODEL_PORT/health"
}

start_rig() {
  [ -n "$ENGINE" ] || die "needs podman or docker"
  [ -s "$ROOT/static-dist/index.html" ] || die "no web app in static-dist/ (cd frontend && npm run build)"
  stop_rig
  mkdir -p "$WORK"
  find "$WORK" -mindepth 1 -maxdepth 1 ! -name model -exec rm -rf {} +
  mkdir -p "$WORK/storage" "$CLIENTS" "$WORK/home"

  "$ENGINE" run -d --name ai-interop-pg -p "127.0.0.1:$PG_PORT:5432" \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=oxi_ai "$PG_IMAGE" >/dev/null || die "PostgreSQL"
  # shellcheck disable=SC2086 # one word per package
  npm install --prefix "$CLIENTS" --no-audit --no-fund --loglevel=error $NODE_CLIENTS >"$WORK/npm.log" 2>&1 ||
    die "the Node programs (see $WORK/npm.log)"
  { python3 -m venv "$CLIENTS/python" && "$CLIENTS/python/bin/pip" install -q "$PYTHON_CLIENTS"; } \
    >"$WORK/pip.log" 2>&1 || die "the Python SDK (see $WORK/pip.log)"
  wait_for 60 PostgreSQL "$ENGINE" exec ai-interop-pg pg_isready -U postgres -d oxi_ai -h 127.0.0.1
  start_nimbus
  curl -sf -o /dev/null -X POST "$NIMBUS/api/setup" -H 'Content-Type: application/json' \
    -d "{\"username\":\"alex\",\"email\":\"alex@example.com\",\"password\":\"$PASSWORD\"}" || die "the first account"
  start_model
}

walk() { NODE_PATH="${NODE_PATH:-$(npm root -g 2>/dev/null)}" node "$HERE/walk.mjs" "$@"; }

case "${1:-run}" in
  down) stop_rig; echo "stopped" ;;
  up) start_rig; echo "up: $NIMBUS" ;;
  walk) shift; walk "$@" ;;
  run)
    trap '[ "${KEEP:-0}" = 1 ] || stop_rig' EXIT
    trap 'exit 130' INT TERM
    start_rig
    walk
    ;;
  *) die "unknown command $1" ;;
esac
