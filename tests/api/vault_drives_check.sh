#!/usr/bin/env bash
# Personal vaults: drives whose names and files are encrypted in the browser
# (/api/vault/{drives,folders,files,items}).
#
# Design: docs/architecture/vault-drives.md. Phase C of docs/plan/vault-e2ee.md.
#
# The server is a locker for bytes it cannot open, so every key, name and file
# here is filler of the right SIZE and LAYOUT; no real key is involved. What is
# pinned is what the server alone can guarantee:
#
#   - only a member of the organization with a vault key set makes a vault;
#   - a person reaches their own vaults and never another's (404, no hint);
#   - bytes that are not in the vault file layout for THIS vault and THIS file
#     are refused, so nothing readable is stored in a vault by mistake;
#   - what was uploaded comes back byte for byte;
#   - a vault's doors refuse an ordinary drive, and the ordinary doors go on
#     refusing a vault (the phase A boundary);
#   - delete is for good: no trash row, no search queue row, usage given back.
#
# A shell scenario, not Hurl: the payloads are generated (a 1661-byte key wrap,
# a file header carrying this run's ids), and the stored rows are checked in
# the database.
#
# Usage:  tests/api/run.sh vault_drives_check   (server on :8087, DB on 5433)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
COMPOSE_FILE="$REPO_ROOT/tests/common/docker-compose.test.yml"
# shellcheck source=test.env
source "$SCRIPT_DIR/test.env"

FAILS=0
log()  { echo "[vault-drives] $*"; }
bad()  { echo "[vault-drives] FAIL: $*" >&2; FAILS=$((FAILS + 1)); }
die()  { echo "[vault-drives] FAIL: $*" >&2; exit 1; }
sql() {
  docker compose -f "$COMPOSE_FILE" exec -T postgres-test \
    psql -U oxicloud_test -d oxicloud_test -tAqc "$1" \
    2> >(grep -v 'Executing external compose provider' >&2)
}
login() { # prints "token user_id"
  curl -sf -X POST "$base_url/api/auth/login" -H "Content-Type: application/json" \
    -d "{\"username\":\"$1\",\"password\":\"$2\"}" | jq -r '"\(.access_token) \(.user.full.user.id)"'
}
uuid() { cat /proc/sys/kernel/random/uuid; }
# N bytes of one value, base64. `filler 1661 2` starts with the byte 2.
filler() { head -c "$1" /dev/zero | tr '\0' "\\$(printf '%03o' "${2:-7}")" | base64 | tr -d '\n'; }
# Hex to bytes without xxd, which a minimal image does not have.
unhex() { local h=${1//-/}; while [[ -n "$h" ]]; do printf '%b' "\\x${h:0:2}"; h=${h:2}; done; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
J=(-H "Content-Type: application/json")

# status METHOD URL AUTH [curl args…] → prints the HTTP status
status() {
  local method=$1 url=$2 auth=$3; shift 3
  curl -s -o "$WORK/last.body" -w '%{http_code}' -X "$method" "$base_url$url" -H "$auth" "$@"
}
expect() { # label wanted got
  [[ "$3" == "$2" ]] || bad "$1: expected $2, got $3 ($(head -c 300 "$WORK/last.body" 2>/dev/null))"
}

# ── People ───────────────────────────────────────────────────────────────────
read -r TOKEN ADMIN_ID < <(login "$username" "$password")
[[ -n "${ADMIN_ID:-}" && "$ADMIN_ID" != "null" ]] || die "admin login failed"
AUTH="Authorization: Bearer $TOKEN"

make_user() { # name password → "token id"
  curl -s -o /dev/null -X POST "$base_url/api/admin/users" -H "$AUTH" "${J[@]}" \
    -d "{\"username\":\"$1\",\"password\":\"$2\",\"email\":\"$1@example.com\",\"role\":\"user\"}"
  login "$1" "$2"
}
# ann: makes vaults. ben: has a key set and no vault of ann's. cy: no key set.
read -r ANN_TOKEN ANN_ID < <(make_user vd_ann 'VaultAnnPassword1!')
read -r BEN_TOKEN BEN_ID < <(make_user vd_ben 'VaultBenPassword1!')
read -r CY_TOKEN  CY_ID  < <(make_user vd_cy  'VaultCyPassword1!')
[[ -n "${ANN_ID:-}" && -n "${BEN_ID:-}" && -n "${CY_ID:-}" ]] || die "could not create the test users"
ANN="Authorization: Bearer $ANN_TOKEN"
BEN="Authorization: Bearer $BEN_TOKEN"
CY="Authorization: Bearer $CY_TOKEN"

# Left behind by a run that failed before its cleanup: clear before seeding.
cleanup_rows() {
  sql "DELETE FROM storage.drives WHERE id IN (
         SELECT g.resource_id FROM storage.role_grants g
          WHERE g.resource_type = 'drive' AND g.subject_id IN ('$ANN_ID','$BEN_ID','$CY_ID')
            AND EXISTS (SELECT 1 FROM storage.vault_drives v WHERE v.drive_id = g.resource_id))" >/dev/null
  sql "DELETE FROM auth.vault_keys WHERE user_id IN ('$ANN_ID','$BEN_ID','$CY_ID')" >/dev/null
}
cleanup_rows

key_set() { # format kem_public_len → JSON body of a key set
  local wrap
  wrap="{\"kdf\":{\"name\":\"argon2id\",\"memory_kib\":65536,\"iterations\":3,\"parallelism\":1},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
  local rec="{\"kdf\":{\"name\":\"hkdf-sha256\"},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
  printf '{"format":%s,"kem_public":"%s","sig_public":"%s","key_proof":"%s","wrapped_private":"%s","verifier":"%s","wraps":{"passphrase":%s,"recovery":%s}}' \
    "$1" "$(filler "$2")" "$(filler 32)" "$(filler 64)" "$(filler 200)" "$(filler 32)" "$wrap" "$rec"
}

# ── Key sets: the current format (ML-KEM-1024) and the older one (768) ───────
key_set 2 1600 > "$WORK/keys2.json"
key_set 1 1216 > "$WORK/keys1.json"
expect "ann stores a format 2 key set" 201 "$(status POST /api/vault/keys "$ANN" "${J[@]}" -d @"$WORK/keys2.json")"
# The older format is still taken: key sets made before ML-KEM-1024 exist.
expect "ben stores a format 1 key set" 201 "$(status POST /api/vault/keys "$BEN" "${J[@]}" -d @"$WORK/keys1.json")"
# A format with the other format's key size is neither.
key_set 2 1216 > "$WORK/keys-mixed.json"
expect "format 2 with a 768 key is refused" 400 "$(status POST /api/vault/keys "$CY" "${J[@]}" -d @"$WORK/keys-mixed.json")"
key_set 1 1600 > "$WORK/keys-mixed.json"
expect "format 1 with a 1024 key is refused" 400 "$(status POST /api/vault/keys "$CY" "${J[@]}" -d @"$WORK/keys-mixed.json")"
key_set 3 1600 > "$WORK/keys-mixed.json"
expect "an unknown format is refused" 400 "$(status POST /api/vault/keys "$CY" "${J[@]}" -d @"$WORK/keys-mixed.json")"

# ── Making a vault ───────────────────────────────────────────────────────────
DRIVE=$(uuid)
drive_body() { # drive_id wrap_len wrap_first_byte [enc_meta_len]
  printf '{"drive_id":"%s","enc_meta":"%s","wrap":"%s","signature":"%s"}' \
    "$1" "$(filler "${4:-93}" 1)" "$(filler "$2" "$3")" "$(filler 64)"
}
expect "nobody signed in" 401 "$(curl -s -o "$WORK/last.body" -w '%{http_code}' "$base_url/api/vault/drives")"
expect "cy has no key set" 400 "$(status POST /api/vault/drives "$CY" "${J[@]}" -d "$(drive_body "$(uuid)" 1661 2)")"
expect "a wrap of the wrong size" 400 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$(uuid)" 1660 2)")"
# ann's key set is format 2: a wrap made for a format 1 key set is not hers to open.
expect "a wrap for another key-set format" 400 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$(uuid)" 1181 1)")"
expect "a name box that is too short" 400 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$(uuid)" 1661 2 28)")"
expect "a name box that is too long" 400 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$(uuid)" 1661 2 4097)")"
expect "the nil id" 400 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body 00000000-0000-0000-0000-000000000000 1661 2)")"

expect "ann makes a vault" 201 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$DRIVE" 1661 2)")"
ROOT=$(jq -r '.root_folder_id' "$WORK/last.body")
[[ "$(jq -r '.drive_id' "$WORK/last.body")" == "$DRIVE" ]] || bad "the vault did not get the id the browser chose"
[[ "$(jq -r '.key_version' "$WORK/last.body")" == 1 ]] || bad "a new vault is not at key version 1"
[[ "$(jq -r '.wrapped_by' "$WORK/last.body")" == "$ANN_ID" ]] || bad "the first wrap is not recorded as ann's own"
[[ ${#ROOT} -eq 36 ]] || die "no root folder for the vault"
# Stored once: the same id again changes nothing and says so.
expect "the id is taken" 409 "$(status POST /api/vault/drives "$ANN" "${J[@]}" -d "$(drive_body "$DRIVE" 1661 2)")"
expect "the id is taken, for someone else too" 409 "$(status POST /api/vault/drives "$BEN" "${J[@]}" -d "$(drive_body "$DRIVE" 1181 1)")"
# ben's format 1 key set makes vaults as before.
BEN_DRIVE=$(uuid)
expect "ben makes a vault with a format 1 wrap" 201 "$(status POST /api/vault/drives "$BEN" "${J[@]}" -d "$(drive_body "$BEN_DRIVE" 1181 1)")"
BEN_ROOT=$(jq -r '.root_folder_id' "$WORK/last.body")

[[ "$(sql "SELECT kind || ' ' || protection FROM storage.drives WHERE id = '$DRIVE'")" == "shared client_encrypted" ]] \
  || bad "the vault is not a client-encrypted drive"
# The server holds no name for it: the drive's folder is named by an id.
[[ "$(sql "SELECT name FROM storage.folders WHERE id = '$ROOT'")" == "$DRIVE" ]] || bad "the vault's top folder is not named by the vault id"

# ── Lists: a person's own vaults only ────────────────────────────────────────
expect "ann lists" 200 "$(status GET /api/vault/drives "$ANN")"
[[ "$(jq -r '[.[].drive_id] | join(",")' "$WORK/last.body")" == "$DRIVE" ]] || bad "ann's list is not exactly her vault"
[[ "$(jq -r '.[0].wrap | length' "$WORK/last.body")" == 2216 ]] || bad "ann's list does not carry her wrapped key"
expect "ben lists" 200 "$(status GET /api/vault/drives "$BEN")"
[[ "$(jq -r '[.[].drive_id] | join(",")' "$WORK/last.body")" == "$BEN_DRIVE" ]] || bad "ben's list shows something that is not his"
expect "cy lists" 200 "$(status GET /api/vault/drives "$CY")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "cy's list is not empty"

# ── Folders ──────────────────────────────────────────────────────────────────
FOLDER=$(uuid)
folder_body() { # id parent [key_version]
  printf '{"id":"%s","parent_id":"%s","key_version":%s,"enc_meta":"%s"}' "$1" "$2" "${3:-1}" "$(filler 93 1)"
}
expect "ann makes a folder" 201 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$FOLDER" "$ROOT")")"
expect "the folder id is taken" 409 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$FOLDER" "$ROOT")")"
expect "a key version the vault does not have" 400 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$(uuid)" "$ROOT" 2)")"
expect "ben cannot make a folder in ann's vault" 404 "$(status POST /api/vault/folders "$BEN" "${J[@]}" -d "$(folder_body "$(uuid)" "$ROOT")")"
expect "a parent that does not exist" 404 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$(uuid)" "$(uuid)")")"
[[ "$(sql "SELECT name FROM storage.folders WHERE id = '$FOLDER'")" == "$FOLDER" ]] || bad "a vault folder is not named by its own id"

# ── Files ────────────────────────────────────────────────────────────────────
# header DRIVE FILE [key_version] [magic] → a file in the vault layout: the
# 41 bytes the server checks, filler up to the 112-byte header, then "chunks".
vault_file() { # out drive file [kv_hex] [magic]
  { printf '%s' "${5:-OXNV}"; printf '\001'; unhex "${4:-00000001}"; unhex "$2"; unhex "$3"
    head -c 71 /dev/zero | tr '\0' 'h'; head -c 5000 /dev/urandom; } > "$1"
}
META=$(filler 157 1)
upload() { # auth file_id parent path [key_version] → status
  status POST "/api/vault/files?id=$2&parent_id=$3&key_version=${5:-1}" "$1" \
    -H "Content-Type: application/octet-stream" -H "X-OxiCloud-Vault-Meta: $META" --data-binary @"$4"
}
FILE=$(uuid)
vault_file "$WORK/good.bin" "$DRIVE" "$FILE"
USED_BEFORE=$(sql "SELECT COALESCE((SELECT used_bytes FROM storage.drives WHERE id = '$DRIVE'), 0)")
expect "ann uploads a file" 201 "$(upload "$ANN" "$FILE" "$FOLDER" "$WORK/good.bin")"
[[ "$(jq -r '.size' "$WORK/last.body")" == "$(stat -c %s "$WORK/good.bin")" ]] || bad "the stored size is not the size sent"
[[ "$(sql "SELECT name || ' ' || mime_type FROM storage.files WHERE id = '$FILE'")" == "$FILE application/octet-stream" ]] \
  || bad "a vault file row carries a name or a type"
expect "the file id is taken" 409 "$(upload "$ANN" "$FILE" "$FOLDER" "$WORK/good.bin")"

# Not the vault layout at all: this is how a plain file would arrive.
F2=$(uuid)
printf 'quarterly figures, not encrypted\n%.0s' {1..20} > "$WORK/plain.bin"
expect "plain bytes are refused" 400 "$(upload "$ANN" "$F2" "$FOLDER" "$WORK/plain.bin")"
# The right layout for ANOTHER file id, another vault, another key version.
vault_file "$WORK/other-file.bin" "$DRIVE" "$(uuid)"
expect "a header naming another file" 400 "$(upload "$ANN" "$F2" "$FOLDER" "$WORK/other-file.bin")"
vault_file "$WORK/other-drive.bin" "$BEN_DRIVE" "$F2"
expect "a header naming another vault" 400 "$(upload "$ANN" "$F2" "$FOLDER" "$WORK/other-drive.bin")"
vault_file "$WORK/other-kv.bin" "$DRIVE" "$F2" 00000002
expect "a header with another key version" 400 "$(upload "$ANN" "$F2" "$FOLDER" "$WORK/other-kv.bin")"
head -c 100 "$WORK/good.bin" > "$WORK/short.bin"
expect "shorter than a header and one chunk" 400 "$(upload "$ANN" "$F2" "$FOLDER" "$WORK/short.bin")"
vault_file "$WORK/f2.bin" "$DRIVE" "$F2"
expect "no name box" 400 "$(status POST "/api/vault/files?id=$F2&parent_id=$FOLDER&key_version=1" "$ANN" \
  -H "Content-Type: application/octet-stream" --data-binary @"$WORK/f2.bin")"
expect "ben cannot upload into ann's vault" 404 "$(upload "$BEN" "$F2" "$FOLDER" "$WORK/f2.bin")"
[[ "$(sql "SELECT count(*) FROM storage.files WHERE id = '$F2'")" == 0 ]] || bad "a refused upload left a file row"

# What went in comes out, byte for byte, and only for ann.
curl -s -o "$WORK/back.bin" -D "$WORK/back.headers" -H "$ANN" "$base_url/api/vault/files/$FILE/content"
cmp -s "$WORK/good.bin" "$WORK/back.bin" || bad "the download is not the bytes that were uploaded"
grep -qi '^content-type: application/octet-stream' "$WORK/back.headers" || bad "a vault file is not served as opaque bytes"
grep -qi '^cache-control: no-store' "$WORK/back.headers" || bad "a vault file may be cached"
expect "ben cannot download ann's file" 404 "$(status GET "/api/vault/files/$FILE/content" "$BEN")"
expect "cy cannot download ann's file" 404 "$(status GET "/api/vault/files/$FILE/content" "$CY")"

# ── Listing a folder ─────────────────────────────────────────────────────────
expect "ann lists the top folder" 200 "$(status GET "/api/vault/folders/$ROOT/children" "$ANN")"
[[ "$(jq -r '[.[] | .kind + ":" + .id] | join(",")' "$WORK/last.body")" == "folder:$FOLDER" ]] || bad "the top folder does not list exactly the new folder"
expect "ann lists the folder" 200 "$(status GET "/api/vault/folders/$FOLDER/children" "$ANN")"
[[ "$(jq -r '[.[] | .kind + ":" + .id] | join(",")' "$WORK/last.body")" == "file:$FILE" ]] || bad "the folder does not list exactly the new file"
[[ "$(jq -r '.[0].enc_meta' "$WORK/last.body")" == "$META" ]] || bad "the name box is not returned as stored"
expect "ben cannot list ann's folder" 404 "$(status GET "/api/vault/folders/$FOLDER/children" "$BEN")"

# ── Rename and move ──────────────────────────────────────────────────────────
F2_FOLDER=$(uuid)
expect "a second folder" 201 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$F2_FOLDER" "$FOLDER")")"
change() { printf '{"enc_meta":"%s","key_version":1%s}' "$(filler 221 1)" "${1:+,\"parent_id\":\"$1\"}"; }
# A name box that does not start with this format's byte is refused, never stored to be misread.
expect "a name box of an unknown format" 400 "$(status PATCH "/api/vault/items/file/$FILE" "$ANN" "${J[@]}" \
  -d "{\"enc_meta\":\"$(filler 93 2)\",\"key_version\":1}")"
expect "ann renames the file" 204 "$(status PATCH "/api/vault/items/file/$FILE" "$ANN" "${J[@]}" -d "$(change)")"
expect "ann moves the file" 204 "$(status PATCH "/api/vault/items/file/$FILE" "$ANN" "${J[@]}" -d "$(change "$ROOT")")"
[[ "$(sql "SELECT folder_id FROM storage.files WHERE id = '$FILE'")" == "$ROOT" ]] || bad "the file did not move"
[[ "$(sql "SELECT length(enc_meta) FROM storage.vault_files WHERE file_id = '$FILE'")" == 221 ]] || bad "the new name box was not stored with the move"
expect "a folder into itself" 400 "$(status PATCH "/api/vault/items/folder/$FOLDER" "$ANN" "${J[@]}" -d "$(change "$FOLDER")")"
expect "a folder into a folder below it" 400 "$(status PATCH "/api/vault/items/folder/$FOLDER" "$ANN" "${J[@]}" -d "$(change "$F2_FOLDER")")"
# A vault's top folder is not an item: it has no name box and cannot be moved or deleted.
expect "the vault's top folder is not renamed as an item" 404 "$(status PATCH "/api/vault/items/folder/$ROOT" "$ANN" "${J[@]}" -d "$(change)")"
expect "ben cannot rename ann's file" 404 "$(status PATCH "/api/vault/items/file/$FILE" "$BEN" "${J[@]}" -d "$(change)")"
# ben owns his own vault, and still cannot pull ann's file into it or push into hers.
expect "ben cannot move ann's file into his vault" 404 "$(status PATCH "/api/vault/items/file/$FILE" "$BEN" "${J[@]}" -d "$(change "$BEN_ROOT")")"
BEN_FILE=$(uuid)
vault_file "$WORK/ben.bin" "$BEN_DRIVE" "$BEN_FILE"
expect "ben uploads into his own vault" 201 "$(upload "$BEN" "$BEN_FILE" "$BEN_ROOT" "$WORK/ben.bin")"
expect "ben cannot move his file into ann's vault" 404 "$(status PATCH "/api/vault/items/file/$BEN_FILE" "$BEN" "${J[@]}" -d "$(change "$ROOT")")"
expect "an unknown kind" 400 "$(status PATCH "/api/vault/items/drive/$FILE" "$ANN" "${J[@]}" -d "$(change)")"

# ── The two boundaries ───────────────────────────────────────────────────────
# A vault door on an ordinary drive: refused, so nothing in a plain drive gets
# vault rows (and a plain file is never served as "encrypted").
HOME_ID=$(curl -sf -H "$ANN" "$base_url/api/folders" | jq -r '.[0].id')
printf 'an ordinary file\n' > "$WORK/note.txt"
PLAIN_FILE=$(curl -sf -X POST "$base_url/api/files/upload" -H "$ANN" --form-string "folder_id=$HOME_ID" \
  -F "file=@$WORK/note.txt;type=text/plain;filename=vd-note.txt" | jq -r '.id')
[[ ${#PLAIN_FILE} -eq 36 ]] || die "could not upload an ordinary file"
expect "vault listing of an ordinary folder" 400 "$(status GET "/api/vault/folders/$HOME_ID/children" "$ANN")"
expect "vault folder in an ordinary folder" 400 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder_body "$(uuid)" "$HOME_ID")")"
PF=$(uuid); vault_file "$WORK/pf.bin" "$DRIVE" "$PF"
expect "vault upload into an ordinary folder" 400 "$(upload "$ANN" "$PF" "$HOME_ID" "$WORK/pf.bin")"
expect "vault download of an ordinary file" 400 "$(status GET "/api/vault/files/$PLAIN_FILE/content" "$ANN")"
expect "vault rename of an ordinary file" 400 "$(status PATCH "/api/vault/items/file/$PLAIN_FILE" "$ANN" "${J[@]}" -d "$(change)")"
expect "vault delete of an ordinary file" 400 "$(status DELETE "/api/vault/items/file/$PLAIN_FILE" "$ANN")"
expect "moving a vault file into an ordinary folder" 400 "$(status PATCH "/api/vault/items/file/$FILE" "$ANN" "${J[@]}" -d "$(change "$HOME_ID")")"
expect "the ordinary file is untouched" 200 "$(status GET "/api/files/$PLAIN_FILE" "$ANN")"

# The ordinary doors on a vault: the phase A answer, for its owner too.
expect "ordinary download of a vault file" 409 "$(status GET "/api/files/$FILE" "$ANN")"
expect "ordinary listing of a vault folder" 409 "$(status GET "/api/folders/$FOLDER/resources" "$ANN")"
expect "ordinary upload into a vault folder" 409 "$(status POST /api/files/upload "$ANN" --form-string "folder_id=$FOLDER" \
  -F "file=@$WORK/note.txt;type=text/plain;filename=leak.txt")"
expect "ordinary delete of a vault file" 409 "$(status DELETE "/api/files/$FILE" "$ANN")"
expect "ordinary move of a file into a vault" 409 "$(status PUT "/api/files/$PLAIN_FILE/move" "$ANN" "${J[@]}" -d "{\"folder_id\":\"$FOLDER\"}")"
[[ "$(sql "SELECT count(*) FROM storage.files WHERE folder_id IN ('$FOLDER','$ROOT','$F2_FOLDER') AND id <> '$FILE'")" == 0 ]] \
  || bad "an ordinary door put a file into the vault"
# The server cannot index what it cannot read.
[[ "$(sql "SELECT count(*) FROM storage.search_index_queue WHERE file_id IN ('$FILE','$BEN_FILE') AND op = 'upsert'" 2>/dev/null || echo 0)" == 0 ]] \
  || bad "a vault file was queued for the search index"

# ── Delete is for good ───────────────────────────────────────────────────────
USED_FULL=$(sql "SELECT COALESCE((SELECT used_bytes FROM storage.drives WHERE id = '$DRIVE'), 0)")
(( USED_FULL > USED_BEFORE )) || bad "the vault's usage did not grow with the upload ($USED_BEFORE -> $USED_FULL)"
expect "ben cannot delete ann's file" 404 "$(status DELETE "/api/vault/items/file/$FILE" "$BEN")"
expect "the vault's top folder is not deleted as an item" 404 "$(status DELETE "/api/vault/items/folder/$ROOT" "$ANN")"
# A file back under the folder, so the folder delete has something to take along.
F3=$(uuid); vault_file "$WORK/f3.bin" "$DRIVE" "$F3"
expect "a file two folders down" 201 "$(upload "$ANN" "$F3" "$F2_FOLDER" "$WORK/f3.bin")"
expect "ann deletes the file" 204 "$(status DELETE "/api/vault/items/file/$FILE" "$ANN")"
expect "it is gone" 404 "$(status GET "/api/vault/files/$FILE/content" "$ANN")"
expect "deleting it again" 404 "$(status DELETE "/api/vault/items/file/$FILE" "$ANN")"
expect "ann deletes the folder with what is in it" 204 "$(status DELETE "/api/vault/items/folder/$FOLDER" "$ANN")"
[[ "$(sql "SELECT (SELECT count(*) FROM storage.files WHERE id IN ('$FILE','$F3'))
                + (SELECT count(*) FROM storage.folders WHERE id IN ('$FOLDER','$F2_FOLDER'))
                + (SELECT count(*) FROM storage.vault_files WHERE file_id IN ('$FILE','$F3'))
                + (SELECT count(*) FROM storage.vault_folders WHERE folder_id IN ('$FOLDER','$F2_FOLDER'))")" == 0 ]] \
  || bad "a deleted item left a row behind (a vault has no trash)"
USED_AFTER=$(sql "SELECT COALESCE((SELECT used_bytes FROM storage.drives WHERE id = '$DRIVE'), 0)")
[[ "$USED_AFTER" == "$USED_BEFORE" ]] || bad "the vault's usage was not given back ($USED_BEFORE -> $USED_FULL -> $USED_AFTER)"
expect "the top folder is empty again" 200 "$(status GET "/api/vault/folders/$ROOT/children" "$ANN")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "the vault is not empty after its contents were deleted"
# ben's vault was never touched by any of it.
expect "ben's file is still there" 200 "$(status GET "/api/vault/files/$BEN_FILE/content" "$BEN")"

# ── Cleanup ──────────────────────────────────────────────────────────────────
curl -s -o /dev/null -X DELETE "$base_url/api/files/$PLAIN_FILE" -H "$ANN"
cleanup_rows
for id in "$ANN_ID" "$BEN_ID" "$CY_ID"; do
  curl -s -o /dev/null -X DELETE "$base_url/api/admin/users/$id" -H "$AUTH"
done

if (( FAILS > 0 )); then
  die "$FAILS check(s) failed"
fi
log "PASS"
