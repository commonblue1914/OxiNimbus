#!/usr/bin/env bash
# Backup and restore, practised end to end.
#
#   tests/backup/run.sh
#
# Two servers' worth of made-up data, backed up with `oxicloud backup` and
# brought back, with the checks between the steps that prove the result:
#
#   Part 1, one organization (with a vault):
#     snapshot while the server runs → change things → second snapshot
#     (only new blobs copied) → restore the FIRST snapshot into an empty
#     database and an empty storage directory → a second server serves it:
#     every file byte for byte, the vault's ciphertext and wrapped keys
#     byte for byte, old sessions ended. Then the refusals: a database that
#     is not empty, a damaged repository, a blob the storage has lost.
#
#   Part 2, two organizations:
#     snapshot → both organizations change → organization A alone is put
#     back. A is as it was in the snapshot; every row and every blob of B
#     is byte for byte what it was a moment before.
#
# Synthetic data only; everything it creates is dropped on the next run.
#
# Needs: a built `target/debug/oxicloud` (cargo build --features dev --bin
# oxicloud), curl, jq, psql, sha256sum, and a PostgreSQL 15+ superuser
# connection to create roles and databases:
#   OXI_BACKUP_PG_ADMIN_URL  default postgres://oxicloud_test:oxicloud_test@127.0.0.1:5433/postgres
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
ADMIN_URL="${OXI_BACKUP_PG_ADMIN_URL:-postgres://oxicloud_test:oxicloud_test@127.0.0.1:5433/postgres}"
PG_HOSTPORT="$(echo "$ADMIN_URL" | sed -E 's#^postgres(ql)?://[^@]*@([^/]+)/.*#\2#')"
WORK="${OXI_BACKUP_WORK:-/var/tmp/oxi-backup-test}"
BIN="$ROOT/target/debug/oxicloud"
PORT1="${OXI_BACKUP_PORT:-8194}"
PORT2=$((PORT1 + 1))
PORT3=$((PORT1 + 2))
J=(-H "Content-Type: application/json")

say()  { echo "── $*"; }
ok()   { echo "   ok: $*"; }
die()  { echo "FAIL: $*" >&2; exit 1; }
admin_sql() { psql "$ADMIN_URL" -v ON_ERROR_STOP=1 -qAt "$@"; }
sql_in() { local db=$1; shift; psql "${ADMIN_URL%/*}/$db" -v ON_ERROR_STOP=1 -qAt "$@"; }
uuid() { cat /proc/sys/kernel/random/uuid; }
filler() { head -c "$1" /dev/zero | tr '\0' "\\$(printf '%03o' "${2:-7}")" | base64 | tr -d '\n'; }
unhex() { local h=${1//-/}; while [[ -n "$h" ]]; do printf '%b' "\\x${h:0:2}"; h=${h:2}; done; }
sha() { sha256sum "$1" | cut -d' ' -f1; }

fresh_db() { # name
  admin_sql <<SQL
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$1';
DROP DATABASE IF EXISTS $1;
CREATE DATABASE $1;
SQL
}

SERVER_PIDS=()
trap 'kill "${SERVER_PIDS[@]}" 2>/dev/null || true' EXIT

# Settings shared by a server and the backup command run against it.
# server_env DB STORAGE [NAME=value …]
server_env() {
  local db=$1 storage=$2; shift 2
  echo env -i PATH="$PATH" HOME="$HOME" \
    OXICLOUD_DB_CONNECTION_STRING="${OXI_DB_URL:-${ADMIN_URL%/*}/$db}" \
    OXICLOUD_STORAGE_PATH="$storage" \
    OXICLOUD_TEMP_DIR="$WORK/tmp" \
    OXICLOUD_JWT_SECRET=test-secret-do-not-use-in-prod-minimum-32-chars \
    OXICLOUD_ENABLE_AUTH=true OXICLOUD_ENABLE_TRASH=true OXICLOUD_ENABLE_VAULTS=true \
    OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 OXICLOUD_RATE_LIMIT_REFRESH_MAX=1000 \
    RUST_LOG="warn,audit=info" "$@"
}

# start_server PORT HOST LOG ENV… : start and wait until it answers.
start_server() {
  local port=$1 host=$2 log=$3; shift 3
  (cd "$ROOT" && exec "$@" OXICLOUD_SERVER_PORT="$port" "$BIN" >>"$log" 2>&1) &
  local pid=$!
  SERVER_PIDS+=("$pid")
  for _ in $(seq 1 120); do
    curl -sf -o /dev/null -H "Host: $host" "http://127.0.0.1:$port/api/config" && { LAST_PID=$pid; return 0; }
    kill -0 "$pid" 2>/dev/null || { echo "server exited:"; tail -40 "$log"; exit 1; }
    sleep 1
  done
  die "server on :$port did not answer"
}
stop_server() { kill "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; }

# backup ENV… -- ARGS… : run `oxicloud backup ARGS`, print its output, set RC.
backup() {
  local envs=()
  while [[ "$1" != "--" ]]; do envs+=("$1"); shift; done
  shift
  set +e
  (cd "$WORK" && "${envs[@]}" "$BIN" backup "$@") >"$WORK/last.out" 2>&1
  RC=$?
  set -e
  sed 's/^/   | /' "$WORK/last.out"
}
want_rc() { [[ "$RC" == "$1" ]] || die "expected exit status $1, got $RC ($2)"; }
want_out() { grep -q -- "$1" "$WORK/last.out" || die "expected output to mention: $1"; }

login() { # base host user password → token
  curl -sf -X POST "$1/api/auth/login" -H "Host: $2" "${J[@]}" \
    -d "{\"username\":\"$3\",\"password\":\"$4\"}" | jq -r .access_token
}
home_of() { curl -sf -H "Host: $2" -H "Authorization: Bearer $3" "$1/api/folders" | jq -r '.[0].id'; }
upload() { # base host token folder path → file id
  curl -sf -X POST "$1/api/files/upload" -H "Host: $2" -H "Authorization: Bearer $3" \
    -F "folder_id=$4" -F "file=@$5" | jq -r .id
}
download_sha() { # base host token file_id → sha256 or the HTTP status when not 200
  local code
  code=$(curl -s -o "$WORK/dl.bin" -w '%{http_code}' -H "Host: $2" -H "Authorization: Bearer $3" \
    "$1/api/files/$4")
  if [[ "$code" == 200 ]]; then sha "$WORK/dl.bin"; else echo "HTTP $code"; fi
}

rm -rf "$WORK" && mkdir -p "$WORK/tmp" "$WORK/fix"
[[ -x "$BIN" ]] || die "build the server first: cargo build --features dev --bin oxicloud"

# Made-up files: one small, one large enough to be stored in chunks.
printf 'quarterly figures (made up)\n' > "$WORK/fix/small.txt"
head -c 700000 /dev/urandom > "$WORK/fix/big.bin"
printf 'written after the first snapshot\n' > "$WORK/fix/later.txt"
printf 'the same words in two organizations\n' > "$WORK/fix/same.txt"
printf 'only organization a has this\n' > "$WORK/fix/only-a.txt"
printf 'organization b, after the snapshot\n' > "$WORK/fix/b-later.txt"

###############################################################################
say "PART 1: one organization, with a vault"
###############################################################################
fresh_db oxi_backup_src
S1="http://127.0.0.1:$PORT1"
ENV1=$(server_env oxi_backup_src "$WORK/s1")
# shellcheck disable=SC2086
start_server "$PORT1" localhost "$WORK/s1.log" $ENV1
S1_PID=$LAST_PID

curl -sf -o /dev/null -X POST "$S1/api/setup" "${J[@]}" \
  -d '{"username":"root","email":"root@example.test","password":"RootPassword1!"}'
ROOT_T=$(login "$S1" localhost root 'RootPassword1!')
curl -sf -o /dev/null -X POST "$S1/api/admin/users" -H "Authorization: Bearer $ROOT_T" "${J[@]}" \
  -d '{"username":"ann","password":"AnnPassword1234!","email":"ann@example.test","role":"user"}'
ANN_T=$(login "$S1" localhost ann 'AnnPassword1234!')
ANN_HOME=$(home_of "$S1" localhost "$ANN_T")
SMALL=$(upload "$S1" localhost "$ANN_T" "$ANN_HOME" "$WORK/fix/small.txt")
BIG=$(upload "$S1" localhost "$ANN_T" "$ANN_HOME" "$WORK/fix/big.bin")
[[ ${#SMALL} -eq 36 && ${#BIG} -eq 36 ]] || die "uploads failed"

# A vault. The server only ever sees ciphertext, so filler of the right
# layout stands in for it: what matters here is that it comes back unchanged.
A="Authorization: Bearer $ANN_T"
wrap="{\"kdf\":{\"name\":\"argon2id\",\"memory_kib\":65536,\"iterations\":3,\"parallelism\":1},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
rec="{\"kdf\":{\"name\":\"hkdf-sha256\"},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
printf '{"format":2,"kem_public":"%s","sig_public":"%s","key_proof":"%s","wrapped_private":"%s","verifier":"%s","wraps":{"passphrase":%s,"recovery":%s}}' \
  "$(filler 1600)" "$(filler 32)" "$(filler 64)" "$(filler 200)" "$(filler 32)" "$wrap" "$rec" > "$WORK/keys.json"
[[ "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$S1/api/vault/keys" -H "$A" "${J[@]}" -d @"$WORK/keys.json")" == 201 ]] \
  || die "could not store a vault key set"
VDRIVE=$(uuid)
VROOT=$(curl -sf -X POST "$S1/api/vault/drives" -H "$A" "${J[@]}" \
  -d "{\"drive_id\":\"$VDRIVE\",\"enc_meta\":\"$(filler 93 1)\",\"wrap\":\"$(filler 1661 2)\",\"signature\":\"$(filler 64)\"}" \
  | jq -r .root_folder_id)
VFILE=$(uuid)
{ printf 'OXNV\001'; unhex 00000001; unhex "$VDRIVE"; unhex "$VFILE"
  head -c 71 /dev/zero | tr '\0' 'h'; head -c 300000 /dev/urandom; } > "$WORK/fix/vault.bin"
[[ "$(curl -s -o /dev/null -w '%{http_code}' -X POST \
  "$S1/api/vault/files?id=$VFILE&parent_id=$VROOT&key_version=1" -H "$A" \
  -H "Content-Type: application/octet-stream" -H "X-OxiCloud-Vault-Meta: $(filler 157 1)" \
  --data-binary @"$WORK/fix/vault.bin")" == 201 ]] || die "could not upload a vault file"

# Everything the server holds about vaults, as one checksum.
vault_rows() { # db
  for t in auth.vault_keys auth.vault_key_wraps auth.vault_key_pins storage.vault_drives \
           storage.vault_drive_key_wraps storage.vault_drive_key_history storage.vault_folders \
           storage.vault_files; do
    sql_in "$1" -c "COPY (SELECT * FROM $t ORDER BY 1,2) TO STDOUT"
  done | sha256sum | cut -d' ' -f1
}
VAULT_BEFORE=$(vault_rows oxi_backup_src)
[[ "$(sql_in oxi_backup_src -c 'SELECT count(*) FROM storage.vault_files')" == 1 ]] || die "no vault file row"

say "snapshot 1, with the server running"
REPO="$WORK/repo"
# shellcheck disable=SC2086
backup $ENV1 -- create --to "$REPO"
want_rc 0 "first snapshot"
SNAP1=$(ls "$REPO/snapshots" | head -1)
BLOBS1=$(find "$REPO/blobs" -name '*.blob' | wc -l)
[[ "$BLOBS1" -ge 3 ]] || die "expected several blobs in the repository, found $BLOBS1"
[[ "$(jq -r .scope.kind "$REPO/snapshots/$SNAP1/manifest.json")" == server ]] || die "scope"
ok "snapshot $SNAP1: $BLOBS1 blobs"
# shellcheck disable=SC2086
backup $ENV1 -- verify --from "$REPO"
want_rc 0 "verify"
# shellcheck disable=SC2086
backup $ENV1 -- list --from "$REPO"
want_out "whole server"

# No key of any kind is in a backup, and no readable word of a file's content
# that was encrypted in the browser.
! grep -rqa 'test-secret-do-not-use' "$REPO" || die "the server's signing secret is in the backup"

say "things change after snapshot 1"
curl -sf -o /dev/null -X DELETE "$S1/api/files/$SMALL" -H "$A"
LATER=$(upload "$S1" localhost "$ANN_T" "$ANN_HOME" "$WORK/fix/later.txt")
sleep 1   # snapshot ids are to the second
# shellcheck disable=SC2086
backup $ENV1 -- create --to "$REPO"
want_rc 0 "second snapshot"
want_out "already in the repository"
COPIED=$(sed -n 's/.*(\([0-9]*\) copied.*/\1/p' "$WORK/last.out")
[[ "$COPIED" -ge 1 && "$COPIED" -le 2 ]] || die "second snapshot copied $COPIED blobs, expected only the new file's"
ok "second snapshot copied $COPIED new blob(s), reused the rest"

say "restore snapshot 1 into an empty database and an empty storage directory"
stop_server "$S1_PID"
fresh_db oxi_backup_dst
ENV2=$(server_env oxi_backup_dst "$WORK/s2")
# shellcheck disable=SC2086
backup $ENV2 -- restore --from "$REPO" --snapshot "$SNAP1"
want_rc 0 "restore"
want_out "session(s) ended"

say "refused: a database that already holds something"
# shellcheck disable=SC2086
backup $ENV2 -- restore --from "$REPO" --snapshot "$SNAP1"
want_rc 1 "restore over an existing database"
want_out "already holds tables"

say "a second server on the restored data"
S2="http://127.0.0.1:$PORT2"
# shellcheck disable=SC2086
start_server "$PORT2" localhost "$WORK/s2.log" $ENV2
S2_PID=$LAST_PID
# Sessions from before the snapshot do not come back.
[[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$A" "$S2/api/auth/me")" == 401 ]] \
  || die "a session from before the restore is still accepted"
ANN_T2=$(login "$S2" localhost ann 'AnnPassword1234!')
[[ -n "$ANN_T2" && "$ANN_T2" != null ]] || die "ann cannot sign in on the restored server"
[[ "$(download_sha "$S2" localhost "$ANN_T2" "$SMALL")" == "$(sha "$WORK/fix/small.txt")" ]] \
  || die "small.txt (deleted after the snapshot) did not come back intact"
[[ "$(download_sha "$S2" localhost "$ANN_T2" "$BIG")" == "$(sha "$WORK/fix/big.bin")" ]] \
  || die "big.bin did not come back intact"
[[ "$(download_sha "$S2" localhost "$ANN_T2" "$LATER")" == "HTTP 404" ]] \
  || die "a file uploaded after the snapshot is on the restored server"
ok "files are as they were at snapshot 1, byte for byte"

curl -sf -o "$WORK/vault.back" -H "Authorization: Bearer $ANN_T2" "$S2/api/vault/files/$VFILE/content"
cmp -s "$WORK/fix/vault.bin" "$WORK/vault.back" || die "the vault file is not the bytes that were uploaded"
[[ "$(vault_rows oxi_backup_dst)" == "$VAULT_BEFORE" ]] || die "vault key rows differ after the restore"
curl -sf -H "Authorization: Bearer $ANN_T2" "$S2/api/vault/drives" | jq -e ".[0].drive_id == \"$VDRIVE\"" >/dev/null \
  || die "ann's vault is not listed on the restored server"
# Every stored blob, the vault's ciphertext among them, is in the restored
# storage exactly as it is in the repository. (A file may be stored as
# several pieces, so this goes by blob and not by file.)
RESTORED_BLOBS=0
while IFS= read -r f; do
  cmp -s "$f" "$REPO/blobs/00000000-0000-4000-8000-000000000001/${f#"$WORK/s2/.blobs/"}" \
    || die "a blob was changed on its way through the backup: $f"
  RESTORED_BLOBS=$((RESTORED_BLOBS + 1))
done < <(find "$WORK/s2/.blobs" -name '*.blob')
[[ "$RESTORED_BLOBS" == "$BLOBS1" ]] || die "restored $RESTORED_BLOBS blobs, the snapshot holds $BLOBS1"
ok "the vault came back: same ciphertext, same wrapped keys, listed for its owner"
stop_server "$S2_PID"

say "refused: a damaged repository"
cp -r "$REPO" "$WORK/repo-damaged"
VICTIM=$(find "$WORK/repo-damaged/blobs" -name '*.blob' -size +1k | head -1)
printf 'X' | dd of="$VICTIM" bs=1 seek=100 conv=notrunc status=none
# shellcheck disable=SC2086
backup $ENV2 -- verify --from "$WORK/repo-damaged" --snapshot "$SNAP1"
want_rc 3 "verify of a damaged repository"
want_out "PROBLEM"
fresh_db oxi_backup_dst2
ENV3=$(server_env oxi_backup_dst2 "$WORK/s3")
# shellcheck disable=SC2086
backup $ENV3 -- restore --from "$WORK/repo-damaged" --snapshot "$SNAP1"
want_rc 1 "restore from a damaged repository"
want_out "Nothing was restored"
[[ "$(sql_in oxi_backup_dst2 -c "SELECT count(*) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog','information_schema')")" == 0 ]] \
  || die "a refused restore wrote to the database"
[[ ! -d "$WORK/s3/.blobs" || -z "$(find "$WORK/s3/.blobs" -name '*.blob' | head -1)" ]] \
  || die "a refused restore wrote blobs"
ok "nothing was written by the refused restore"

say "refused: a blob the storage has lost"
BHASH=$(sql_in oxi_backup_src -c "SELECT hash FROM storage.blobs ORDER BY hash LIMIT 1")
mv "$WORK/s1/.blobs/${BHASH:0:2}/$BHASH.blob" "$WORK/lost.blob"
rm -f "$REPO/blobs/00000000-0000-4000-8000-000000000001/${BHASH:0:2}/$BHASH.blob"
SNAPS_BEFORE=$(ls "$REPO/snapshots" | wc -l)
# shellcheck disable=SC2086
backup $ENV1 -- create --to "$REPO"
want_rc 1 "snapshot with a lost blob"
want_out "no snapshot was written"
[[ "$(ls "$REPO/snapshots" | wc -l)" == "$SNAPS_BEFORE" ]] || die "a short snapshot was left in the repository"
sleep 1
# shellcheck disable=SC2086
backup $ENV1 -- create --to "$REPO" --allow-missing
want_rc 3 "snapshot with --allow-missing"
SNAP3=$(ls "$REPO/snapshots" | tail -1)
[[ "$(jq -r .missing_blobs "$REPO/snapshots/$SNAP3/manifest.json")" == 1 ]] || die "the gap is not recorded"
# shellcheck disable=SC2086
backup $ENV1 -- list --from "$REPO"
want_out "INCOMPLETE"
ok "a lost blob fails the backup; with --allow-missing the gap is recorded and shown"

say "prune"
# shellcheck disable=SC2086
backup $ENV1 -- prune --from "$REPO" --keep 1
want_rc 0 "prune"
[[ "$(ls "$REPO/snapshots")" == "$SNAP3" ]] || die "prune did not keep exactly the newest snapshot"
# shellcheck disable=SC2086
backup $ENV1 -- verify --from "$REPO"
want_rc 3 "verify of the snapshot with a recorded gap"
! grep -q PROBLEM "$WORK/last.out" || die "prune removed a blob the kept snapshot needs"
ok "old snapshots removed, the kept one still has every blob it names"

###############################################################################
say "PART 2: two organizations, one put back"
###############################################################################
admin_sql <<SQL
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'oxi_backup_mt';
DROP DATABASE IF EXISTS oxi_backup_mt;
DO \$\$ BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'oxi_bk_owner') THEN
    EXECUTE 'REVOKE SET ON PARAMETER session_replication_role FROM oxi_bk_owner';
    ALTER ROLE oxi_bk_owner NOCREATEDB;
  ELSE
    CREATE ROLE oxi_bk_owner LOGIN PASSWORD 'oxi_bk_owner';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'oxi_bk_app') THEN
    CREATE ROLE oxi_bk_app LOGIN PASSWORD 'oxi_bk_app';
  END IF;
END \$\$;
CREATE DATABASE oxi_backup_mt OWNER oxi_bk_owner;
SQL
M="http://127.0.0.1:$PORT3"
ENVM=$(OXI_DB_URL="postgres://oxi_bk_app:oxi_bk_app@$PG_HOSTPORT/oxi_backup_mt" \
  server_env oxi_backup_mt "$WORK/mt" OXICLOUD_MULTI_TENANT=true \
  OXICLOUD_DEFAULT_TENANT_HOSTNAMES=platform.test \
  OXICLOUD_DB_MIGRATION_CONNECTION_STRING="postgres://oxi_bk_owner:oxi_bk_owner@$PG_HOSTPORT/oxi_backup_mt")
# shellcheck disable=SC2086
start_server "$PORT3" platform.test "$WORK/mt.log" $ENVM

curl -sf -o /dev/null -X POST "$M/api/setup" -H "Host: platform.test" "${J[@]}" \
  -d '{"username":"root","email":"root@platform.test","password":"RootPassword1!"}'
PT=$(login "$M" platform.test root 'RootPassword1!')
new_org() { # slug host password → id
  curl -sf -X POST "$M/api/platform/tenants" -H "Host: platform.test" -H "Authorization: Bearer $PT" "${J[@]}" \
    -d "{\"slug\":\"$1\",\"display_name\":\"$1\",\"hostnames\":[\"$2\"],\"owner_username\":\"owner\",\"owner_email\":\"owner@$2\",\"owner_password\":\"$3\"}" \
    | jq -r .tenant.id
}
ORG_A=$(new_org org-a a.test 'OwnerPasswordA1!')
ORG_B=$(new_org org-b b.test 'OwnerPasswordB1!')
AT=$(login "$M" a.test owner 'OwnerPasswordA1!')
BT=$(login "$M" b.test owner 'OwnerPasswordB1!')
A_HOME=$(home_of "$M" a.test "$AT")
B_HOME=$(home_of "$M" b.test "$BT")
A_SAME=$(upload "$M" a.test "$AT" "$A_HOME" "$WORK/fix/same.txt")
A_ONLY=$(upload "$M" a.test "$AT" "$A_HOME" "$WORK/fix/only-a.txt")
A_BIG=$(upload "$M" a.test "$AT" "$A_HOME" "$WORK/fix/big.bin")
B_SAME=$(upload "$M" b.test "$BT" "$B_HOME" "$WORK/fix/same.txt")
[[ ${#A_BIG} -eq 36 && ${#B_SAME} -eq 36 ]] || die "uploads failed"

say "snapshot of both organizations"
REPO2="$WORK/repo-mt"
# shellcheck disable=SC2086
backup $ENVM -- create --to "$REPO2"
want_rc 0 "snapshot"
SNAPM=$(ls "$REPO2/snapshots" | head -1)
[[ "$(jq '.organizations | length' "$REPO2/snapshots/$SNAPM/manifest.json")" == 3 ]] \
  || die "the snapshot does not hold all three organizations (the runtime role sees only one)"
[[ -n "$(find "$REPO2/blobs/$ORG_A" -name '*.blob' | head -1)" && -n "$(find "$REPO2/blobs/$ORG_B" -name '*.blob' | head -1)" ]] \
  || die "the repository does not hold each organization's blobs"
ok "snapshot $SNAPM holds 3 organizations, each with its own blobs"

say "both organizations change"
curl -sf -o /dev/null -X DELETE "$M/api/files/$A_ONLY" -H "Host: a.test" -H "Authorization: Bearer $AT"
A_LATER=$(upload "$M" a.test "$AT" "$A_HOME" "$WORK/fix/later.txt")
B_LATER=$(upload "$M" b.test "$BT" "$B_HOME" "$WORK/fix/b-later.txt")

# Every row of one organization, and every blob file of it, as checksums.
org_rows() { # org id
  sql_in oxi_backup_mt -c "SELECT format('%I.%I', table_schema, table_name) FROM information_schema.columns
                           WHERE column_name = 'tenant_id' AND table_schema NOT IN ('pg_catalog','information_schema')
                             AND format('%I.%I', table_schema, table_name) NOT IN ('auth.sessions','storage.tree_etag_dirty','storage.search_index_dirty')
                           ORDER BY 1" | while read -r t; do
    echo "$t"; sql_in oxi_backup_mt -c "COPY (SELECT * FROM $t WHERE tenant_id = '$1' ORDER BY 1,2) TO STDOUT"
  done | sha256sum | cut -d' ' -f1
}
org_blobs() { (cd "$WORK/mt/.tenants/$1/.blobs" && find . -name '*.blob' -exec sha256sum {} + | sort | sha256sum | cut -d' ' -f1); }

say "refused: restoring an organization that is active"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --organization org-a
want_rc 1 "restore of an active organization"
want_out "Suspend it first"

curl -sf -o /dev/null -X POST "$M/api/platform/tenants/$ORG_A/suspend" -H "Host: platform.test" -H "Authorization: Bearer $PT"
B_ROWS_BEFORE=$(org_rows "$ORG_B")
B_BLOBS_BEFORE=$(org_blobs "$ORG_B")
A_ROWS_CHANGED=$(org_rows "$ORG_A")

say "refused, with the way out: a role that may not create a scratch database"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --organization org-a
want_rc 1 "restore without CREATEDB"
want_out "CREATEDB"
admin_sql -c "ALTER ROLE oxi_bk_owner CREATEDB"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --organization org-a
want_rc 1 "restore without the loading grant"
want_out "GRANT SET ON PARAMETER session_replication_role"
[[ "$(org_rows "$ORG_A")" == "$A_ROWS_CHANGED" ]] || die "a refused restore changed organization A"
[[ "$(admin_sql -c "SELECT count(*) FROM pg_database WHERE datname LIKE 'oxinimbus_restore_%'")" == 0 ]] \
  || die "a scratch database was left behind"
admin_sql -c "GRANT SET ON PARAMETER session_replication_role TO oxi_bk_owner"

say "dry run"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --organization org-a --dry-run
want_rc 0 "dry run"
[[ "$(org_rows "$ORG_A")" == "$A_ROWS_CHANGED" ]] || die "a dry run changed organization A"

say "organization A is put back"
# A also lost a stored file since the snapshot (its largest one), so the
# restore has to write a blob and not only rows.
A_LOST=$(find "$WORK/mt/.tenants/$ORG_A/.blobs" -name '*.blob' -printf '%s %p\n' | sort -n | tail -1 | cut -d' ' -f2-)
[[ -f "$A_LOST" ]] || die "no blob of organization A to lose"
mv "$A_LOST" "$WORK/a-lost.blob"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --organization org-a
want_rc 0 "restore of organization A"
want_out "is suspended"
want_out "1 blobs written"
want_out "search index update(s) queued"
cmp -s "$A_LOST" "$WORK/a-lost.blob" || die "the blob A had lost did not come back byte for byte"
[[ "$(admin_sql -c "SELECT count(*) FROM pg_database WHERE datname LIKE 'oxinimbus_restore_%'")" == 0 ]] \
  || die "the scratch database was left behind"
[[ "$(org_rows "$ORG_B")" == "$B_ROWS_BEFORE" ]] || die "a row of organization B changed"
[[ "$(org_blobs "$ORG_B")" == "$B_BLOBS_BEFORE" ]] || die "a blob of organization B changed"
ok "organization B: every row and every blob byte for byte as before"

curl -sf -o /dev/null -X POST "$M/api/platform/tenants/$ORG_A/activate" -H "Host: platform.test" -H "Authorization: Bearer $PT"
sleep 16   # the hostname → organization answer is cached for 15 s
[[ "$(curl -s -o /dev/null -w '%{http_code}' -H "Host: a.test" -H "Authorization: Bearer $AT" "$M/api/auth/me")" == 401 ]] \
  || die "A's session from before the restore is still accepted"
AT2=$(login "$M" a.test owner 'OwnerPasswordA1!')
[[ "$(download_sha "$M" a.test "$AT2" "$A_ONLY")" == "$(sha "$WORK/fix/only-a.txt")" ]] || die "A's deleted file did not come back"
[[ "$(download_sha "$M" a.test "$AT2" "$A_BIG")" == "$(sha "$WORK/fix/big.bin")" ]] || die "A's large file is not intact"
[[ "$(download_sha "$M" a.test "$AT2" "$A_SAME")" == "$(sha "$WORK/fix/same.txt")" ]] || die "A's shared-content file is not intact"
[[ "$(download_sha "$M" a.test "$AT2" "$A_LATER")" == "HTTP 404" ]] || die "A still has the file uploaded after the snapshot"
# B never noticed: the same session, the file from after the snapshot.
[[ "$(download_sha "$M" b.test "$BT" "$B_LATER")" == "$(sha "$WORK/fix/b-later.txt")" ]] || die "B lost a file uploaded after the snapshot"
[[ "$(download_sha "$M" b.test "$BT" "$B_SAME")" == "$(sha "$WORK/fix/same.txt")" ]] || die "B's file is not intact"
# A can work again: new uploads get ids that were never used.
A_NEW=$(upload "$M" a.test "$AT2" "$A_HOME" "$WORK/fix/b-later.txt")
[[ ${#A_NEW} -eq 36 ]] || die "A cannot upload after the restore"
ok "A is as it was at the snapshot and works; B kept everything, including its session"

say "a snapshot of one organization"
sleep 1
# shellcheck disable=SC2086
backup $ENVM -- create --to "$REPO2" --organization org-b
want_rc 0 "organization snapshot"
SNAPB=$(ls "$REPO2/snapshots" | tail -1)
[[ "$(jq -r .scope.kind "$REPO2/snapshots/$SNAPB/manifest.json")" == organization ]] || die "scope"
[[ "$(jq '.organizations | length' "$REPO2/snapshots/$SNAPB/manifest.json")" == 1 ]] || die "more than one organization in it"
! grep -q "$ORG_A" "$REPO2/snapshots/$SNAPB/blobs.jsonl" || die "organization A's blobs are named in B's snapshot"
! grep -rq "$ORG_A" "$REPO2/snapshots/$SNAPB/db" || die "a row of organization A is in B's snapshot"
fresh_db oxi_backup_dst3
ENV4=$(server_env oxi_backup_dst3 "$WORK/s4")
# shellcheck disable=SC2086
backup $ENV4 -- restore --from "$REPO2" --snapshot "$SNAPB"
want_rc 1 "whole-server restore of a one-organization snapshot"
want_out "restore-organization"
# shellcheck disable=SC2086
backup $ENVM -- restore-organization --from "$REPO2" --snapshot "$SNAPB" --organization org-b --dry-run
want_rc 0 "dry run from a one-organization snapshot"
ok "a one-organization snapshot holds only that organization and restores only as one"

# No server in this run may have panicked.
! grep -l 'panicked at' "$WORK"/*.log 2>/dev/null || die "a server panicked (see the log above)"
echo
echo "backup and restore: ALL CHECKS PASSED"
