#!/usr/bin/env bash
# Shared vaults: who is in a vault, their copies of its key, replacing the
# key, leaving (/api/vault/{people,drives/{id}/{members,key,leave,own-key},pins}).
#
# Design: docs/architecture/vault-sharing.md. Phase D of docs/plan/vault-e2ee.md.
#
# As in vault_drives_check.sh, every key and signature here is filler of the
# right SIZE: the server cannot open or check them, and what it does not
# promise is not tested here (the web app's tests do that with real keys).
# What is pinned is what the server alone guarantees:
#
#   - a member is a person of the organization with a key set, added by an
#     owner who holds the current key, together with a copy of that key;
#   - what a role may do: a reader reads, an editor also adds and changes,
#     only an owner deletes or changes who is in the vault;
#   - taking somebody out and replacing the key is ONE step: afterwards the
#     old copies are gone, the removed person reaches nothing, and writes
#     under the old key version are refused;
#   - somebody leaving, or losing their account, marks the vault as needing
#     a new key;
#   - the ordinary member doors of a drive refuse a vault, so no one becomes
#     a member without a copy of the key and no one is removed without the
#     key being replaced.
#
# Usage:  tests/api/run.sh vault_sharing_check   (server on :8087, DB on 5433)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
COMPOSE_FILE="$REPO_ROOT/tests/common/docker-compose.test.yml"
# shellcheck source=test.env
source "$SCRIPT_DIR/test.env"

FAILS=0
log()  { echo "[vault-sharing] $*"; }
bad()  { echo "[vault-sharing] FAIL: $*" >&2; FAILS=$((FAILS + 1)); }
die()  { echo "[vault-sharing] FAIL: $*" >&2; exit 1; }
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
# The body of the last answer names this reason (refusals carry theirs).
because() { grep -q "$1" "$WORK/last.body" || bad "$2: the refusal does not say $1 ($(head -c 200 "$WORK/last.body"))"; }

# ── People ───────────────────────────────────────────────────────────────────
read -r TOKEN ADMIN_ID < <(login "$username" "$password")
[[ -n "${ADMIN_ID:-}" && "$ADMIN_ID" != "null" ]] || die "admin login failed"
AUTH="Authorization: Bearer $TOKEN"

make_user() { # name password → "token id"
  curl -s -o /dev/null -X POST "$base_url/api/admin/users" -H "$AUTH" "${J[@]}" \
    -d "{\"username\":\"$1\",\"password\":\"$2\",\"email\":\"$1@example.com\",\"role\":\"user\"}"
  login "$1" "$2"
}
# ann owns the vault. ben: an older (format 1) key set. cy: a current one.
# dee: no key set. gus: a key set, and then a guest from outside.
read -r ANN_TOKEN ANN_ID < <(make_user vs_ann 'VaultAnnPassword1!')
read -r BEN_TOKEN BEN_ID < <(make_user vs_ben 'VaultBenPassword1!')
read -r CY_TOKEN  CY_ID  < <(make_user vs_cy  'VaultCyPassword1!')
read -r DEE_TOKEN DEE_ID < <(make_user vs_dee 'VaultDeePassword1!')
read -r GUS_TOKEN GUS_ID < <(make_user vs_gus 'VaultGusPassword1!')
[[ -n "${ANN_ID:-}" && -n "${BEN_ID:-}" && -n "${CY_ID:-}" && -n "${DEE_ID:-}" && -n "${GUS_ID:-}" ]] \
  || die "could not create the test users"
ANN="Authorization: Bearer $ANN_TOKEN"
BEN="Authorization: Bearer $BEN_TOKEN"
CY="Authorization: Bearer $CY_TOKEN"
DEE="Authorization: Bearer $DEE_TOKEN"
GUS="Authorization: Bearer $GUS_TOKEN"
ALL="'$ANN_ID','$BEN_ID','$CY_ID','$DEE_ID','$GUS_ID'"

# Left behind by a run that failed before its cleanup: clear before seeding.
cleanup_rows() {
  sql "DELETE FROM storage.drives WHERE id IN (
         SELECT g.resource_id FROM storage.role_grants g
          WHERE g.resource_type = 'drive' AND g.subject_id IN ($ALL)
            AND EXISTS (SELECT 1 FROM storage.vault_drives v WHERE v.drive_id = g.resource_id))" >/dev/null
  sql "DELETE FROM auth.vault_key_pins WHERE user_id IN ($ALL) OR subject_id IN ($ALL)" >/dev/null
  sql "DELETE FROM auth.vault_keys WHERE user_id IN ($ALL)" >/dev/null
}
cleanup_rows

key_set() { # format kem_public_len → JSON body of a key set
  local wrap
  wrap="{\"kdf\":{\"name\":\"argon2id\",\"memory_kib\":65536,\"iterations\":3,\"parallelism\":1},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
  local rec="{\"kdf\":{\"name\":\"hkdf-sha256\"},\"salt\":\"$(filler 16)\",\"wrapped_master\":\"$(filler 60)\"}"
  printf '{"format":%s,"kem_public":"%s","sig_public":"%s","key_proof":"%s","wrapped_private":"%s","verifier":"%s","wraps":{"passphrase":%s,"recovery":%s}}' \
    "$1" "$(filler "$2")" "$(filler 32)" "$(filler 64)" "$(filler 200)" "$(filler 32)" "$wrap" "$rec"
}
key_set 2 1600 > "$WORK/keys2.json"
key_set 1 1216 > "$WORK/keys1.json"
expect "ann stores a key set" 201 "$(status POST /api/vault/keys "$ANN" "${J[@]}" -d @"$WORK/keys2.json")"
expect "ben stores a format 1 key set" 201 "$(status POST /api/vault/keys "$BEN" "${J[@]}" -d @"$WORK/keys1.json")"
expect "cy stores a key set" 201 "$(status POST /api/vault/keys "$CY" "${J[@]}" -d @"$WORK/keys2.json")"
expect "gus stores a key set" 201 "$(status POST /api/vault/keys "$GUS" "${J[@]}" -d @"$WORK/keys2.json")"
sql "UPDATE auth.users SET is_external = true WHERE id = '$GUS_ID'" >/dev/null

DRIVE=$(uuid)
expect "ann makes a vault" 201 "$(status POST /api/vault/drives "$ANN" "${J[@]}" \
  -d "{\"drive_id\":\"$DRIVE\",\"enc_meta\":\"$(filler 93 1)\",\"wrap\":\"$(filler 1661 2)\",\"signature\":\"$(filler 64)\"}")"
ROOT=$(jq -r '.root_folder_id' "$WORK/last.body")
[[ ${#ROOT} -eq 36 ]] || die "no root folder for the vault"
[[ "$(jq -r '.role + " " + (.rotation_due|tostring) + " " + (.key_history|length|tostring)' "$WORK/last.body")" == "owner false 0" ]] \
  || bad "a new vault does not say its maker is the owner, with no key to replace and no earlier key"

M="/api/vault/drives/$DRIVE/members"
member() { # user role [key_version] [wrap_len] [wrap_first_byte]
  printf '{"user_id":"%s","role":"%s","key_version":%s,"wrap":"%s","signature":"%s"}' \
    "$1" "$2" "${3:-1}" "$(filler "${4:-1661}" "${5:-2}")" "$(filler 64)"
}
folder() { # id [key_version]
  printf '{"id":"%s","parent_id":"%s","key_version":%s,"enc_meta":"%s"}' "$1" "$ROOT" "${2:-1}" "$(filler 93 1)"
}
grant_of() { sql "SELECT role FROM storage.role_grants WHERE resource_type = 'drive' AND resource_id = '$DRIVE' AND subject_id = '$1'"; }
wrap_of()  { sql "SELECT key_version || ' ' || wrapped_by FROM storage.vault_drive_key_wraps WHERE drive_id = '$DRIVE' AND user_id = '$1'"; }

# ── Another person's public keys ─────────────────────────────────────────────
expect "nobody signed in" 401 "$(curl -s -o "$WORK/last.body" -w '%{http_code}' "$base_url/api/vault/people/$BEN_ID/keys")"
expect "ann asks for ben's keys" 200 "$(status GET "/api/vault/people/$BEN_ID/keys" "$ANN")"
[[ "$(jq -r '.user_id + " " + .username + " " + (.format|tostring)' "$WORK/last.body")" == "$BEN_ID vs_ben 1" ]] \
  || bad "ben's keys do not come with his id, name and format"
jq -e 'has("wrapped_private") or has("wraps") or has("verifier")' "$WORK/last.body" >/dev/null \
  && bad "another person's keys come with more than the public halves"
expect "dee has no key set" 404 "$(status GET "/api/vault/people/$DEE_ID/keys" "$ANN")"
expect "nobody by that id" 404 "$(status GET "/api/vault/people/$(uuid)/keys" "$ANN")"
# A guest holds no vault and has nobody's key to check: the same 404.
expect "a guest asks for keys" 404 "$(status GET "/api/vault/people/$BEN_ID/keys" "$GUS")"

# ── Who is in the vault ──────────────────────────────────────────────────────
expect "ann lists the people" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -c '[.members[] | [.user_id, .role, .has_key]], .rotation_due' "$WORK/last.body" | tr -d '\n')" == "[[\"$ANN_ID\",\"owner\",true]]false" ]] \
  || bad "a new vault's people are not exactly its maker"
expect "ben is not in it" 404 "$(status GET "$M" "$BEN")"

# ── Adding a person ──────────────────────────────────────────────────────────
expect "a role a vault does not have" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" secure_viewer 1 1181 1)")"
because role "a role a vault does not have"
expect "adding oneself" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$ANN_ID" owner)")"
expect "a person without a key set" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$DEE_ID" viewer)")"
because no_key_set "a person without a key set"
expect "a guest" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$GUS_ID" viewer)")"
because not_an_internal_user "a guest"
# ben's key set is format 1: a copy made for a format 2 key set is not his to open.
expect "a copy for another key-set format" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" editor 1 1661 2)")"
expect "a copy of the wrong size" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" editor 1 1180 1)")"
expect "a copy of a key the vault does not have" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" editor 2 1181 1)")"
because key_version_mismatch "a copy of a key the vault does not have"
expect "somebody outside adds a person" 404 "$(status POST "$M" "$BEN" "${J[@]}" -d "$(member "$CY_ID" viewer)")"
[[ -z "$(grant_of "$BEN_ID")$(grant_of "$DEE_ID")$(grant_of "$GUS_ID")$(grant_of "$CY_ID")" ]] || bad "a refused add left a grant"

expect "ann adds ben to add and change" 204 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" editor 1 1181 1)")"
expect "ann adds cy to read" 204 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$CY_ID" viewer)")"
[[ "$(grant_of "$BEN_ID") $(grant_of "$CY_ID")" == "editor viewer" ]] || bad "the added people do not hold their roles"
[[ "$(wrap_of "$BEN_ID")" == "1 $ANN_ID" ]] || bad "ben's copy is not stored as made by ann"

expect "ben lists his vaults" 200 "$(status GET /api/vault/drives "$BEN")"
[[ "$(jq -r --arg d "$DRIVE" '.[] | select(.drive_id == $d) | .role + " " + .wrapped_by + " " + (.wrap|length|tostring)' "$WORK/last.body")" == "editor $ANN_ID 1576" ]] \
  || bad "ben's list does not carry the vault with his role and the copy ann made"
expect "everybody in it sees who is in it" 200 "$(status GET "$M" "$CY")"
[[ "$(jq -r '.members | length' "$WORK/last.body")" == 3 ]] || bad "the vault does not list three people"

# ── What a role may do ───────────────────────────────────────────────────────
F_BEN=$(uuid); F_CY=$(uuid)
expect "an editor makes a folder" 201 "$(status POST /api/vault/folders "$BEN" "${J[@]}" -d "$(folder "$F_BEN")")"
expect "a reader lists" 200 "$(status GET "/api/vault/folders/$ROOT/children" "$CY")"
code=$(status POST /api/vault/folders "$CY" "${J[@]}" -d "$(folder "$F_CY")")
[[ "$code" == 403 || "$code" == 404 ]] || bad "a reader made a folder ($code)"
code=$(status PATCH "/api/vault/items/folder/$F_BEN" "$CY" "${J[@]}" -d "{\"key_version\":1,\"enc_meta\":\"$(filler 93 1)\"}")
[[ "$code" == 403 || "$code" == 404 ]] || bad "a reader renamed a folder ($code)"
# There is no trash: only an owner deletes.
for who in "$CY" "$BEN"; do
  code=$(status DELETE "/api/vault/items/folder/$F_BEN" "$who")
  [[ "$code" == 403 || "$code" == 404 ]] || bad "somebody who is not an owner deleted a folder ($code)"
done
[[ "$(sql "SELECT count(*) FROM storage.folders WHERE id = '$F_BEN'")" == 1 ]] || bad "the folder is gone after refused deletes"
# Nor do they change who is in the vault, or its key.
for who in "$CY" "$BEN"; do
  code=$(status POST "$M" "$who" "${J[@]}" -d "$(member "$DEE_ID" viewer)")
  [[ "$code" == 403 || "$code" == 404 ]] || bad "somebody who is not an owner added a person ($code)"
  code=$(status PATCH "$M/$CY_ID" "$who" "${J[@]}" -d '{"role":"owner"}')
  [[ "$code" == 403 || "$code" == 404 ]] || bad "somebody who is not an owner changed a role ($code)"
done
[[ "$(grant_of "$CY_ID")" == "viewer" ]] || bad "a refused role change went through"

# ── A member's own copy ──────────────────────────────────────────────────────
own() { printf '{"key_version":%s,"wrap":"%s","signature":"%s"}' "${1:-1}" "$(filler "${2:-1661}" "${3:-2}")" "$(filler 64)"; }
OK="/api/vault/drives/$DRIVE/own-key"
expect "ben stores a copy he made himself" 204 "$(status PUT "$OK" "$BEN" "${J[@]}" -d "$(own 1 1181 1)")"
[[ "$(wrap_of "$BEN_ID")" == "1 $BEN_ID" ]] || bad "ben's copy is not recorded as his own"
expect "a copy for another key-set format" 400 "$(status PUT "$OK" "$BEN" "${J[@]}" -d "$(own 1 1661 2)")"
expect "a copy of a key the vault does not have" 400 "$(status PUT "$OK" "$CY" "${J[@]}" -d "$(own 2)")"
expect "somebody outside stores a copy" 404 "$(status PUT "$OK" "$DEE" "${J[@]}" -d "$(own)")"
[[ "$(sql "SELECT count(*) FROM storage.vault_drive_key_wraps WHERE drive_id = '$DRIVE'")" == 3 ]] || bad "storing an own copy added or lost a copy"

# ── Roles ────────────────────────────────────────────────────────────────────
expect "a role a vault does not have" 400 "$(status PATCH "$M/$CY_ID" "$ANN" "${J[@]}" -d '{"role":"commenter"}')"
expect "somebody who is not in it" 404 "$(status PATCH "$M/$DEE_ID" "$ANN" "${J[@]}" -d '{"role":"viewer"}')"
# The vault would be left with nobody who can add, remove or delete.
expect "the only owner steps down" 400 "$(status PATCH "$M/$ANN_ID" "$ANN" "${J[@]}" -d '{"role":"editor"}')"
because last_owner "the only owner steps down"
expect "ann makes cy an editor" 204 "$(status PATCH "$M/$CY_ID" "$ANN" "${J[@]}" -d '{"role":"editor"}')"
expect "cy now makes a folder" 201 "$(status POST /api/vault/folders "$CY" "${J[@]}" -d "$(folder "$F_CY")")"
expect "ann makes ben an owner" 204 "$(status PATCH "$M/$BEN_ID" "$ANN" "${J[@]}" -d '{"role":"owner"}')"
expect "ben, an owner now, deletes" 204 "$(status DELETE "/api/vault/items/folder/$F_BEN" "$BEN")"

# ── The ordinary member doors refuse a vault ─────────────────────────────────
# Through them a person would be in the vault without a copy of the key, or
# out of it while the key they know stays in use.
refused() { # label got
  expect "$1" 409 "$2"; because ClientEncryptedUnsupported "$1"
}
SUBJ="{\"type\":\"user\",\"id\":\"$DEE_ID\"}"
refused "drive door: add"    "$(status POST "/api/drives/$DRIVE/members" "$ANN" "${J[@]}" -d "{\"subject\":$SUBJ,\"role\":\"viewer\"}")"
refused "drive door: change" "$(status PATCH "/api/drives/$DRIVE/members/user/$CY_ID" "$ANN" "${J[@]}" -d '{"role":"viewer"}')"
refused "drive door: remove" "$(status DELETE "/api/drives/$DRIVE/members/user/$CY_ID" "$ANN")"
refused "admin door: add"    "$(status POST "/api/admin/drives/$DRIVE/members" "$AUTH" "${J[@]}" -d "{\"subject\":$SUBJ,\"role\":\"viewer\"}")"
refused "admin door: change" "$(status PATCH "/api/admin/drives/$DRIVE/members/user/$CY_ID" "$AUTH" "${J[@]}" -d '{"role":"viewer"}')"
refused "admin door: remove" "$(status DELETE "/api/admin/drives/$DRIVE/members/user/$CY_ID" "$AUTH")"
code=$(status PUT /api/grants/role "$ANN" "${J[@]}" -d "{\"resource\":{\"type\":\"drive\",\"id\":\"$DRIVE\"},\"subject\":$SUBJ,\"role\":\"viewer\"}")
[[ "$code" == 409 || "$code" == 405 ]] || bad "grant door: role on a vault went through ($code)"
code=$(status POST /api/grants "$ANN" "${J[@]}" -d "{\"resource\":{\"type\":\"drive\",\"id\":\"$DRIVE\"},\"subject\":$SUBJ,\"role\":\"viewer\"}")
[[ "$code" == 409 || "$code" == 405 ]] || bad "grant door: a new grant on a vault went through ($code)"
CY_GRANT=$(sql "SELECT id FROM storage.role_grants WHERE resource_type = 'drive' AND resource_id = '$DRIVE' AND subject_id = '$CY_ID'")
code=$(status DELETE "/api/grants/$CY_GRANT" "$ANN")
[[ "$code" == 409 || "$code" == 405 ]] || bad "grant door: removing a vault member's grant went through ($code)"
[[ "$(grant_of "$CY_ID")" == "editor" && -z "$(grant_of "$DEE_ID")" ]] || bad "an ordinary member door changed who is in the vault"

# ── Replacing the key, and taking somebody out ───────────────────────────────
K="/api/vault/drives/$DRIVE/key"
copy() { printf '{"user_id":"%s","wrap":"%s","signature":"%s"}' "$1" "$(filler "${2:-1661}" "${3:-2}")" "$(filler 64)"; }
rotation() { # key_version remove|null previous_key_len copies…
  local kv=$1 remove=$2 prev=$3; shift 3
  local IFS=,
  printf '{"key_version":%s,"enc_meta":"%s","previous_key":"%s","wraps":[%s],"remove":%s}' \
    "$kv" "$(filler 93 1)" "$(filler "$prev" 1)" "$*" "$remove"
}
ANN_C=$(copy "$ANN_ID"); BEN_C=$(copy "$BEN_ID" 1181 1); CY_C=$(copy "$CY_ID"); DEE_C=$(copy "$DEE_ID")
code=$(status POST "$K" "$CY" "${J[@]}" -d "$(rotation 2 null 61 "$ANN_C" "$BEN_C" "$CY_C")")
[[ "$code" == 403 || "$code" == 404 ]] || bad "somebody who is not an owner replaced the key ($code)"
expect "not the next key version" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 3 null 61 "$ANN_C" "$BEN_C" "$CY_C")")"
because key_version_mismatch "not the next key version"
expect "no sealed previous key" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 null 60 "$ANN_C" "$BEN_C" "$CY_C")")"
# The one replacing the key must be able to open the vault afterwards.
expect "no copy for the caller" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 null 61 "$BEN_C" "$CY_C")")"
expect "a copy for somebody who is not in it" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 null 61 "$ANN_C" "$DEE_C")")"
because wraps_do_not_match_members "a copy for somebody who is not in it"
expect "a copy for the person being taken out" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 "\"$CY_ID\"" 61 "$ANN_C" "$BEN_C" "$CY_C")")"
expect "taking oneself out this way" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 "\"$ANN_ID\"" 61 "$ANN_C" "$BEN_C")")"
expect "a copy for another key-set format" 400 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 null 61 "$ANN_C" "$(copy "$BEN_ID")" "$CY_C")")"
[[ "$(sql "SELECT key_version || ' ' || (SELECT count(*) FROM storage.vault_drive_key_wraps w WHERE w.drive_id = v.drive_id AND w.key_version = 1)
             FROM storage.vault_drives v WHERE drive_id = '$DRIVE'")" == "1 3" ]] || bad "a refused key change changed the key or the copies"
[[ "$(grant_of "$CY_ID")" == "editor" ]] || bad "a refused key change took cy out"

expect "ann takes cy out with a new key" 204 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 2 "\"$CY_ID\"" 61 "$ANN_C" "$BEN_C")")"
[[ -z "$(grant_of "$CY_ID")" ]] || bad "cy still holds a grant"
[[ "$(sql "SELECT string_agg(user_id::text || ':' || key_version, ',' ORDER BY user_id::text) FROM storage.vault_drive_key_wraps WHERE drive_id = '$DRIVE'")" \
   == "$(printf '%s\n' "$ANN_ID:2" "$BEN_ID:2" | sort | paste -sd,)" ]] || bad "the copies after the change are not exactly ann's and ben's of key 2"
expect "cy lists the vault's folder" 404 "$(status GET "/api/vault/folders/$ROOT/children" "$CY")"
expect "cy lists the people" 404 "$(status GET "$M" "$CY")"
expect "cy lists his vaults" 200 "$(status GET /api/vault/drives "$CY")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "cy still sees the vault"
expect "ann lists her vaults" 200 "$(status GET /api/vault/drives "$ANN")"
[[ "$(jq -r '.[0] | (.key_version|tostring) + " " + (.rotation_due|tostring) + " " + ([.key_history[].key_version]|join(","))' "$WORK/last.body")" == "2 false 1" ]] \
  || bad "after the change the vault is not at key 2, settled, with key 1 kept sealed"
[[ "$(jq -r '.[0].key_history[0].sealed | length' "$WORK/last.body")" == 84 ]] || bad "the kept key is not the 61 bytes that were sent"
# Nothing more is written under the key the removed person knows.
expect "a folder under the old key" 400 "$(status POST /api/vault/folders "$ANN" "${J[@]}" -d "$(folder "$(uuid)" 1)")"
expect "a folder under the new key" 201 "$(status POST /api/vault/folders "$BEN" "${J[@]}" -d "$(folder "$(uuid)" 2)")"
expect "a copy of the old key for a new person" 400 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$CY_ID" viewer 1)")"

# An owner whose copy was left out is listed without the key, and cannot
# hand out or replace what they do not hold.
expect "ann replaces the key for herself alone" 204 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 3 null 61 "$ANN_C")")"
expect "the people after it" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -r --arg b "$BEN_ID" '.members[] | select(.user_id == $b) | .role + " " + (.has_key|tostring)' "$WORK/last.body")" == "owner false" ]] \
  || bad "ben is not listed as an owner without the key"
expect "ben lists his vaults" 200 "$(status GET /api/vault/drives "$BEN")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "a vault is listed to somebody with no copy of its key"
expect "an owner without the key adds a person" 400 "$(status POST "$M" "$BEN" "${J[@]}" -d "$(member "$CY_ID" viewer 3)")"
because caller_has_no_key "an owner without the key adds a person"
expect "an owner without the key replaces it" 400 "$(status POST "$K" "$BEN" "${J[@]}" -d "$(rotation 4 null 61 "$BEN_C")")"
expect "ann hands ben the key again" 204 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$BEN_ID" owner 3 1181 1)")"
[[ "$(wrap_of "$BEN_ID")" == "3 $ANN_ID" ]] || bad "ben did not get a copy of key 3"

# ── Leaving ──────────────────────────────────────────────────────────────────
L="/api/vault/drives/$DRIVE/leave"
expect "somebody outside leaves" 404 "$(status POST "$L" "$CY")"
expect "ann adds cy again" 204 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$CY_ID" editor 3)")"
expect "cy leaves" 204 "$(status POST "$L" "$CY")"
[[ -z "$(grant_of "$CY_ID")$(wrap_of "$CY_ID")" ]] || bad "cy left and still holds a grant or a copy"
# cy knows key 3 and no owner's browser was there to replace it.
expect "the people after cy left" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -r '.rotation_due' "$WORK/last.body")" == true ]] || bad "the vault is not marked as needing a new key after somebody left"
expect "ann replaces the key" 204 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 4 null 61 "$ANN_C" "$BEN_C")")"
expect "the people after the new key" 200 "$(status GET "$M" "$BEN")"
[[ "$(jq -r '.rotation_due' "$WORK/last.body")" == false ]] || bad "a new key did not settle the vault"
expect "ben, one of two owners, leaves" 204 "$(status POST "$L" "$BEN")"
expect "the last owner leaves" 400 "$(status POST "$L" "$ANN")"
because last_owner "the last owner leaves"
[[ "$(grant_of "$ANN_ID")" == "owner" ]] || bad "the last owner is gone"

# ── A member whose account ends ──────────────────────────────────────────────
expect "ann replaces the key again" 204 "$(status POST "$K" "$ANN" "${J[@]}" -d "$(rotation 5 null 61 "$ANN_C")")"
expect "ann adds cy" 204 "$(status POST "$M" "$ANN" "${J[@]}" -d "$(member "$CY_ID" viewer 5)")"
sql "UPDATE auth.users SET active = false WHERE id = '$CY_ID'" >/dev/null
expect "the people with cy deactivated" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -r '.rotation_due' "$WORK/last.body")" == true ]] || bad "a deactivated member who holds the key does not mark the vault"
sql "UPDATE auth.users SET active = true WHERE id = '$CY_ID'" >/dev/null
expect "the people with cy back" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -r '.rotation_due' "$WORK/last.body")" == false ]] || bad "the mark for a deactivated member outlived the deactivation"
curl -s -o /dev/null -X DELETE "$base_url/api/admin/users/$CY_ID" -H "$AUTH"
expect "the people with cy deleted" 200 "$(status GET "$M" "$ANN")"
[[ "$(jq -r '(.members|length|tostring) + " " + (.rotation_due|tostring)' "$WORK/last.body")" == "1 true" ]] \
  || bad "a deleted member who held the key does not leave the vault marked"

# ── What a person recorded about other people's keys ─────────────────────────
P="/api/vault/pins"
pin() { printf '{"key_hash":"%s","signature":"%s"}' "$(filler "${1:-32}" "${3:-5}")" "$(filler "${2:-64}")"; }
expect "ann has recorded nothing" 200 "$(status GET "$P" "$ANN")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "ann's records are not empty"
expect "a hash of the wrong size" 400 "$(status PUT "$P/$BEN_ID" "$ANN" "${J[@]}" -d "$(pin 31)")"
expect "a signature of the wrong size" 400 "$(status PUT "$P/$BEN_ID" "$ANN" "${J[@]}" -d "$(pin 32 63)")"
code=$(status PUT "$P/$(uuid)" "$ANN" "${J[@]}" -d "$(pin)")
[[ "$code" == 404 || "$code" == 400 ]] || bad "a record about nobody was stored ($code)"
expect "ann records ben's key" 204 "$(status PUT "$P/$BEN_ID" "$ANN" "${J[@]}" -d "$(pin)")"
expect "ann records it again, changed" 204 "$(status PUT "$P/$BEN_ID" "$ANN" "${J[@]}" -d "$(pin 32 64 6)")"
expect "ann reads her records" 200 "$(status GET "$P" "$ANN")"
[[ "$(jq -r '[.[] | .subject_id + " " + .key_hash] | join(",")' "$WORK/last.body")" == "$BEN_ID $(filler 32 6)" ]] \
  || bad "ann's records are not exactly the last one she stored for ben"
expect "ben reads his records" 200 "$(status GET "$P" "$BEN")"
[[ "$(jq -r 'length' "$WORK/last.body")" == 0 ]] || bad "ben sees a record that ann made"
expect "a guest reads records" 200 "$(status GET "$P" "$GUS")"

# ── Cleanup ──────────────────────────────────────────────────────────────────
cleanup_rows
for id in "$ANN_ID" "$BEN_ID" "$DEE_ID" "$GUS_ID"; do
  curl -s -o /dev/null -X DELETE "$base_url/api/admin/users/$id" -H "$AUTH"
done

if (( FAILS > 0 )); then
  die "$FAILS check(s) failed"
fi
log "PASS"
