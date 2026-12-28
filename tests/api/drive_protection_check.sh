#!/usr/bin/env bash
# The protection boundary: nothing in a drive whose content the server cannot
# read leaves through, or enters by, a door built for plain content.
#
# Design: docs/architecture/drive-protection.md. Phase A of
# docs/plan/vault-e2ee.md, the acceptance matrix of
# docs/plan/vault-p0-acceptance.md.
#
# A shell scenario, not Hurl, because no public request can make a protected
# drive: the fixture is one UPDATE on storage.drives, after the drive was
# filled through the ordinary API while it was still plain. That is also the
# hardest case to get right, since every row, link, favourite, grant and
# trashed file already exists.
#
# Every refusal is paired with the same request on a plain twin drive, made by
# the same people in the same way. A gate that refused everyone would pass the
# refusals alone.
#
# What the three answers mean:
#   409 ClientEncryptedUnsupported  a member, on a REST door: "this item is in
#                                   an encrypted vault"
#   404                             DAV and Nextcloud (the drive has no address
#                                   there), anonymous links, and the doors
#                                   that already answer 404 to every refusal
#   absent                          lists across drives never show the item
#
# Usage:  tests/api/run.sh drive_protection_check   (server on :8087, DB on 5433)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
COMPOSE_FILE="$REPO_ROOT/tests/common/docker-compose.test.yml"
# shellcheck source=test.env
source "$SCRIPT_DIR/test.env"

FAILS=0
log()  { echo "[drive-protection] $*"; }
bad()  { echo "[drive-protection] FAIL: $*" >&2; FAILS=$((FAILS + 1)); }
die()  { echo "[drive-protection] FAIL: $*" >&2; exit 1; }
sql() {
  docker compose -f "$COMPOSE_FILE" exec -T postgres-test \
    psql -U oxicloud_test -d oxicloud_test -tAqc "$1" \
    2> >(grep -v 'Executing external compose provider' >&2)
}
login() { # prints "token user_id"
  curl -sf -X POST "$base_url/api/auth/login" -H "Content-Type: application/json" \
    -d "{\"username\":\"$1\",\"password\":\"$2\"}" | jq -r '"\(.access_token) \(.user.full.user.id)"'
}
b64() { printf '%s' "$1" | base64 | tr -d '\n'; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
J=(-H "Content-Type: application/json")
MARK="zqprot$RANDOM$RANDOM"

# ── People ───────────────────────────────────────────────────────────────────
read -r TOKEN ADMIN_ID < <(login "$username" "$password")
[[ -n "${ADMIN_ID:-}" && "$ADMIN_ID" != "null" ]] || die "admin login failed"
AUTH="Authorization: Bearer $TOKEN"

make_user() { # name password → "token id"
  curl -s -o /dev/null -X POST "$base_url/api/admin/users" -H "$AUTH" "${J[@]}" \
    -d "{\"username\":\"$1\",\"password\":\"$2\",\"email\":\"$1@example.com\",\"role\":\"user\"}"
  login "$1" "$2"
}
# bob: holds a grant on one file in each drive. carol: holds nothing.
# dana: her own personal drive is the protected one (the personal-drive case).
read -r BOB_TOKEN BOB_ID     < <(make_user prot_bob   'ProtBobPassword1!')
read -r CAROL_TOKEN CAROL_ID < <(make_user prot_carol 'ProtCarolPassword1!')
read -r DANA_TOKEN DANA_ID   < <(make_user prot_dana  'ProtDanaPassword1!')
[[ -n "${BOB_ID:-}" && -n "${CAROL_ID:-}" && -n "${DANA_ID:-}" ]] || die "could not create the test users"
BOB="Authorization: Bearer $BOB_TOKEN"
CAROL="Authorization: Bearer $CAROL_TOKEN"
DANA="Authorization: Bearer $DANA_TOKEN"

HOME_ID=$(curl -sf -H "$AUTH" "$base_url/api/folders" | jq -r '.[0].id')
printf 'body %s words inside\n' "$MARK" > "$WORK/note.txt"
printf 'second body %s\n' "$MARK" > "$WORK/note2.txt"
HASH=$(curl -sf -X POST "$base_url/api/files/upload" -H "$AUTH" --form-string "folder_id=$HOME_ID" \
  -F "file=@$WORK/note.txt;type=text/plain;filename=$MARK-home.txt" | jq -r '.content_hash')
[[ ${#HASH} -eq 64 ]] || die "could not upload the home copy"

# ── Two shared drives, filled the same way while both are plain ──────────────
upload_to() { # folder name → file id
  curl -sf -X POST "$base_url/api/files/upload" -H "$AUTH" --form-string "folder_id=$1" \
    -F "file=@$WORK/note.txt;type=text/plain;filename=$2" | jq -r '.id'
}
seed() { # label → "drive root file sub subfile linktoken droptoken trashed version"
  local d r f s sf tr tok drop ver
  read -r d r < <(curl -sf -X POST "$base_url/api/drives" -H "$AUTH" "${J[@]}" \
    -d "{\"kind\":\"shared\",\"name\":\"$MARK-$1\",\"owner\":{\"type\":\"user\",\"id\":\"$ADMIN_ID\"}}" \
    | jq -r '"\(.id) \(.root_folder_id)"')
  f=$(upload_to "$r" "$MARK-note.txt")
  s=$(curl -sf -X POST "$base_url/api/folders" -H "$AUTH" "${J[@]}" \
    -d "{\"name\":\"$MARK-sub\",\"parent_id\":\"$r\"}" | jq -r '.id')
  sf=$(upload_to "$s" "$MARK-inner.txt")
  tr=$(upload_to "$r" "$MARK-trashed.txt")
  curl -sf -o /dev/null -X DELETE "$base_url/api/files/$tr" -H "$AUTH"
  # A second version, so there is history to list and restore.
  curl -sf -o /dev/null -X PUT "$base_url/api/files/$f/content" -H "$AUTH" \
    -F "file=@$WORK/note2.txt;type=text/plain"
  ver=$(curl -sf -H "$AUTH" "$base_url/api/files/$f/versions" | jq -r '[.. | objects | select(has("id")) | .id][0] // empty')
  tok=$(curl -sf -X POST "$base_url/api/shares" -H "$AUTH" "${J[@]}" \
    -d "{\"item_id\":\"$f\",\"item_type\":\"file\"}" | jq -r '.token')
  drop=$(curl -sf -X POST "$base_url/api/shares" -H "$AUTH" "${J[@]}" \
    -d "{\"item_id\":\"$s\",\"item_type\":\"folder\",\"permission\":\"upload_only\"}" | jq -r '.token')
  curl -sf -o /dev/null -X POST "$base_url/api/favorites/file/$f" -H "$AUTH"
  curl -sf -o /dev/null -X POST "$base_url/api/recent/file/$f" -H "$AUTH"
  curl -sf -o /dev/null -X POST "$base_url/api/grants" -H "$AUTH" "${J[@]}" \
    -d "{\"subject\":{\"type\":\"user\",\"id\":\"$BOB_ID\"},\"resource\":{\"type\":\"file\",\"id\":\"$sf\"},\"role\":\"viewer\"}"
  curl -sf -o /dev/null -X POST "$base_url/api/files/$f/comments" -H "$AUTH" "${J[@]}" \
    -d "{\"body\":\"comment $MARK\"}"
  echo "$d $r $f $s $sf $tok $drop $tr $ver"
}
read -r VD VR VF VS VSF VTOK VDROP VTR VVER < <(seed vault)
read -r PD PR PF PS PSF PTOK PDROP PTR PVER < <(seed plain)
for v in VD VR VF VS VSF VTOK VDROP VTR VVER PD PR PF PS PSF PTOK PDROP PTR PVER; do
  [[ -n "${!v:-}" && "${!v}" != "null" ]] || die "fixture incomplete: $v is empty"
done
log "vault drive $VD, plain twin $PD"

# dana's personal drive gets a file, then becomes the protected personal drive.
DANA_HOME=$(curl -sf -H "$DANA" "$base_url/api/folders" | jq -r '.[0].id')
DANA_DRIVE=$(curl -sf -H "$DANA" "$base_url/api/drives" | jq -r '.[0].id')
DANA_FILE=$(curl -sf -X POST "$base_url/api/files/upload" -H "$DANA" --form-string "folder_id=$DANA_HOME" \
  -F "file=@$WORK/note.txt;type=text/plain;filename=$MARK-dana.txt" | jq -r '.id')
[[ -n "$DANA_FILE" && "$DANA_FILE" != "null" ]] || die "could not fill dana's drive"

# Nextcloud app password for the admin, with a drive selected per request.
read -r NC_USER NC_PASS < <(curl -sf -X POST "$base_url/api/auth/app-passwords" -H "$AUTH" "${J[@]}" \
  -d '{"label":"drive_protection_check"}' | jq -r '"\(.username) \(.password)"')
[[ -n "${NC_PASS:-}" && "$NC_PASS" != "null" ]] || die "could not create an app password"

sleep 2   # let the search index take the new names

# ── No public request can make, or unmake, a protected drive ─────────────────
# A `protection` field in a create or policy request is not part of either
# contract. Whatever the server does with it, the stored value must not move.
SNEAK=$(curl -s -X POST "$base_url/api/drives" -H "$AUTH" "${J[@]}" \
  -d "{\"kind\":\"shared\",\"name\":\"$MARK-sneak\",\"protection\":\"client_encrypted\",\"owner\":{\"type\":\"user\",\"id\":\"$ADMIN_ID\"}}" \
  | jq -r '.id // empty')
if [[ -n "$SNEAK" ]]; then
  [[ "$(sql "SELECT protection FROM storage.drives WHERE id = '$SNEAK'")" == "plain" ]] \
    || bad "a create request made a protected drive"
fi

# ── Flip ─────────────────────────────────────────────────────────────────────
sql "UPDATE storage.drives SET protection = 'client_encrypted' WHERE id IN ('$VD', '$DANA_DRIVE')"
# The database refuses a value it does not know: an unknown value must never
# be read as plain.
sql "UPDATE storage.drives SET protection = 'rot13' WHERE id = '$PD'" >/dev/null 2>&1
[[ "$(sql "SELECT protection FROM storage.drives WHERE id = '$PD'")" == "plain" ]] \
  || bad "the database accepted an unknown protection value"
log "protection set; waiting 31 s for the server's 30 s caches to run out"
sleep 31

# ── Assertion helpers ────────────────────────────────────────────────────────
# door LABEL WANT_VAULT WANT_PLAIN AUTH METHOD PATH [curl args…]
#   WANT is "code" or "code/error_type". %D %R %RB64 %F %S %SF %TOK %DROP %TR
#   %VER expand to the vault's or the twin's ids. AUTH "" sends no
#   credentials; AUTH "nc" uses the Nextcloud app password with the drive
#   selected.
expand() { # text, using the side's ids in D R F S SF TOK DROP TR VER
  local x="$1"
  x=${x//%DROP/$DROP}; x=${x//%RB64/$(b64 "$R")}; x=${x//%D/$D}; x=${x//%R/$R}
  x=${x//%F/$F}; x=${x//%SF/$SF}; x=${x//%S/$S}; x=${x//%TOK/$TOK}
  x=${x//%TR/$TR}; x=${x//%VER/$VER}
  printf '%s' "$x"
}
door() {
  local label="$1" want_v="$2" want_p="$3" auth="$4" method="$5" tmpl="$6"; shift 6
  local side want D R F S SF TOK DROP TR VER
  for side in vault plain; do
    if [[ $side == vault ]]; then
      want=$want_v D=$VD R=$VR F=$VF S=$VS SF=$VSF TOK=$VTOK DROP=$VDROP TR=$VTR VER=$VVER
    else
      want=$want_p D=$PD R=$PR F=$PF S=$PS SF=$PSF TOK=$PTOK DROP=$PDROP TR=$PTR VER=$PVER
    fi
    local path args=() a code body="$WORK/body" cred=() got
    path=$(expand "$tmpl")
    for a in "$@"; do args+=("$(expand "$a")"); done
    case "$auth" in
      "")  cred=() ;;
      nc)  cred=(-u "$NC_USER~$R:$NC_PASS") ;;
      *)   cred=(-H "$auth") ;;
    esac
    code=$(curl -s -o "$body" -D "$WORK/headers" -w '%{http_code}' -X "$method" "${cred[@]}" "${args[@]}" "$base_url$path")
    got="$code"
    if [[ "$want" == */* ]]; then
      got="$code/$(jq -r '.error_type // empty' "$body" 2>/dev/null | head -1)"
    fi
    [[ "$got" == "$want" ]] || bad "$label [$side]: want $want, got $got ($(head -c 160 "$body" | tr '\n' ' '))"
    # A refusal never carries a name from inside the drive.
    if [[ $side == vault ]] && grep -qa "$MARK-\(note\|inner\|trashed\|sub\)" "$body"; then
      bad "$label [vault]: the answer names something inside the drive"
    fi
  done
}
REFUSED="409/ClientEncryptedUnsupported"

log "REST doors, as a member with full rights"
door "download"            "$REFUSED" 200 "$AUTH" GET  "/api/files/%F"
door "metadata"            "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/metadata"
door "thumbnail"           "$REFUSED" 204 "$AUTH" GET  "/api/files/%F/thumbnail/preview"
door "versions list"       "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/versions"
door "comments list"       "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/comments"
door "comment create"      "$REFUSED" 201 "$AUTH" POST "/api/files/%F/comments" "${J[@]}" -d '{"body":"x"}'
door "suggestions"         "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/suggestions"
door "manifest"            "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/manifest"
door "label"               "$REFUSED" 200 "$AUTH" GET  "/api/files/%F/label"
door "grants on a file"    "$REFUSED" 200 "$AUTH" GET  "/api/grants?resource_type=file&resource_id=%F"
door "folder"              "$REFUSED" 200 "$AUTH" GET  "/api/folders/%R"
door "folder contents"     "$REFUSED" 200 "$AUTH" GET  "/api/folders/%R/resources"
door "folder ancestors"    "$REFUSED" 200 "$AUTH" GET  "/api/folders/%S/ancestors"
door "files in a folder"   "$REFUSED" 200 "$AUTH" GET  "/api/files?folder_id=%R"
door "folder as a zip"     "$REFUSED" 200 "$AUTH" GET  "/api/folders/%R/download"
door "batch read files"    409        200 "$AUTH" POST "/api/batch/files/get" "${J[@]}" -d '{"file_ids":["%F"]}'
door "batch read folders"  409        200 "$AUTH" POST "/api/batch/folders/get" "${J[@]}" -d '{"folder_ids":["%S"]}'
# These two answer 404 to everyone they refuse, protected or not.
door "batch download"      404        200 "$AUTH" POST "/api/batch/download" "${J[@]}" -d '{"file_ids":["%F"],"folder_ids":[]}'
door "office editor"       404        200 "$AUTH" GET  "/api/wopi/editor-url?file_id=%F&action=view"

log "writes into the drive"
door "upload"              "$REFUSED" 201 "$AUTH" POST "/api/files/upload" --form-string "folder_id=%R" \
     -F "file=@$WORK/note.txt;type=text/plain;filename=new-upload.txt"
door "upload preflight"    "$REFUSED" 200 "$AUTH" POST "/api/folders/%R/upload-preflight" "${J[@]}" -d '{"paths":["a.txt"]}'
door "upload by hash"      "$REFUSED" 201 "$AUTH" POST "/api/files/by-hash" "${J[@]}" \
     -d "{\"name\":\"byhash.txt\",\"folder_id\":\"%R\",\"hash\":\"$HASH\"}"
door "resumable upload"    "$REFUSED" 201 "$AUTH" POST "/api/uploads/tus" -H "Tus-Resumable: 1.0.0" -H "Upload-Length: 5" \
     -H "Upload-Metadata: filename $(b64 tus.txt),folder_id %RB64"
# The twin's unfinished upload is cancelled at once: the cleanup scenario that
# runs after this one wants no upload left open.
TUS_AT=$(grep -ai '^location:' "$WORK/headers" | tr -d '\r' | awk '{print $2}')
[[ -n "$TUS_AT" ]] && curl -s -o /dev/null -X DELETE -H "$AUTH" -H "Tus-Resumable: 1.0.0" "${TUS_AT/#\//$base_url/}"
door "chunked upload"      "$REFUSED" 201 "$AUTH" POST "/api/uploads" "${J[@]}" -d '{"filename":"chunk.txt","total_size":5,"folder_id":"%R"}'
CHUNKED=$(jq -r '.upload_id // empty' "$WORK/body")
[[ -n "$CHUNKED" ]] && curl -s -o /dev/null -X DELETE -H "$AUTH" "$base_url/api/uploads/$CHUNKED"
door "new folder"          "$REFUSED" 201 "$AUTH" POST "/api/folders" "${J[@]}" -d '{"name":"newsub","parent_id":"%R"}'
door "replace content"     "$REFUSED" 200 "$AUTH" PUT  "/api/files/%F/content" -F "file=@$WORK/note.txt;type=text/plain"
door "restore a version"   "$REFUSED" 200 "$AUTH" POST "/api/files/%F/versions/%VER/restore"
door "rename folder"       "$REFUSED" 200 "$AUTH" PUT  "/api/folders/%S/rename" "${J[@]}" -d "{\"name\":\"$MARK-sub2\"}"
door "new link"            "$REFUSED" 201 "$AUTH" POST "/api/shares" "${J[@]}" -d '{"item_id":"%SF","item_type":"file"}'
door "new grant"           "$REFUSED" 201 "$AUTH" POST "/api/grants" "${J[@]}" \
     -d "{\"subject\":{\"type\":\"user\",\"id\":\"$CAROL_ID\"},\"resource\":{\"type\":\"folder\",\"id\":\"%S\"},\"role\":\"viewer\"}"
door "favourite"           "$REFUSED" 201 "$AUTH" POST "/api/favorites/file/%SF"
door "recent"              "$REFUSED" 200 "$AUTH" POST "/api/recent/file/%SF"

log "across the boundary"
# Out of the protected drive, and from a plain place into it. A plain source
# does not make a protected target writable.
door "copy out"            409        200 "$AUTH" POST "/api/batch/files/copy" "${J[@]}" -d "{\"file_ids\":[\"%F\"],\"target_folder_id\":\"$HOME_ID\"}"
INTO=$(upload_to "$HOME_ID" "$MARK-into.txt")
INTO2=$(upload_to "$HOME_ID" "$MARK-into2.txt")
door "copy in"             409        200 "$AUTH" POST "/api/batch/files/copy" "${J[@]}" -d "{\"file_ids\":[\"$INTO\"],\"target_folder_id\":\"%S\"}"
door "move in"             "$REFUSED" 200 "$AUTH" PUT  "/api/files/$INTO2/move" "${J[@]}" -d '{"folder_id":"%S"}'
# The twin's "move in" succeeded, so that file now lives in the plain drive.
[[ "$(sql "SELECT drive_id FROM storage.files WHERE id = '$INTO2'")" == "$PD" ]] \
  || bad "the file moved toward the protected drive is not where the plain move left it"
door "move out"            "$REFUSED" 200 "$AUTH" PUT  "/api/files/%SF/move" "${J[@]}" -d "{\"folder_id\":\"$HOME_ID\"}"

log "trash"
door "restore from trash"  "$REFUSED" 200 "$AUTH" POST   "/api/trash/%TR/restore"
# Both twins' restored/trashed files are settled before the sweep below.
curl -s -o /dev/null -X DELETE "$base_url/api/trash/empty" -H "$AUTH"
[[ "$(sql "SELECT count(*) FROM storage.files WHERE id = '$VTR' AND is_trashed")" == "1" ]] \
  || bad "emptying the trash removed a file from the protected drive"
door "move to trash"       "$REFUSED" 204 "$AUTH" DELETE "/api/files/%F"
[[ "$(sql "SELECT count(*) FROM storage.files WHERE id = '$VF' AND NOT is_trashed")" == "1" ]] \
  || bad "a refused delete changed a file in the protected drive"

log "DAV and Nextcloud: the drive has no address"
door "webdav PROPFIND"     404 207 "$AUTH" PROPFIND "/webdav/@drive/%D/" -H "Depth: 1"
door "webdav PUT"          404 201 "$AUTH" PUT      "/webdav/@drive/%D/dav-new.txt" -d 'dav'
door "webdav GET"          404 200 "$AUTH" GET      "/webdav/@drive/%D/dav-new.txt"
door "webdav MKCOL"        404 201 "$AUTH" MKCOL    "/webdav/@drive/%D/dav-col"
door "webdav COPY out"     404 201 "$AUTH" COPY     "/webdav/@drive/%D/dav-new.txt" -H "Destination: $base_url/webdav/$MARK-davcopy.txt"
door "webdav MOVE out"     404 201 "$AUTH" MOVE     "/webdav/@drive/%D/dav-new.txt" -H "Destination: $base_url/webdav/$MARK-davmove.txt"
door "webdav DELETE"       404 204 "$AUTH" DELETE   "/webdav/@drive/%D/dav-col"
# Nextcloud picks the drive in the user name, so a drive that cannot be
# mounted fails the sign-in itself.
door "nextcloud PROPFIND"  401 207 nc PROPFIND "/remote.php/dav/files/$NC_USER~%R/" -H "Depth: 1"
door "nextcloud PUT"       401 201 nc PUT      "/remote.php/dav/files/$NC_USER~%R/nc-new.txt" -d 'nc'
door "nextcloud GET"       401 200 nc GET      "/remote.php/dav/files/$NC_USER~%R/nc-new.txt"

log "links made before the drive was protected"
door "open a link"         404 200 "" GET  "/api/s/%TOK"
door "upload to a drop"    404 201 "" POST "/api/s/%DROP/upload" -F "file=@$WORK/note.txt;type=text/plain;filename=dropped.txt"

log "other people"
# bob's grant from before still names the file: he is told why, like a member.
door "grantee downloads"   "$REFUSED"     200            "$BOB"   GET "/api/files/%SF"
# carol holds nothing: the same answer as for any file she cannot see.
door "stranger downloads"  "404/NotFound" "404/NotFound" "$CAROL" GET "/api/files/%SF"
door "stranger lists"      "404/NotFound" "404/NotFound" "$CAROL" GET "/api/folders/%R/resources"

log "the drive itself stays manageable"
door "members"             200 200 "$AUTH" GET   "/api/drives/%D/members"
door "policy change"       200 200 "$AUTH" PATCH "/api/drives/%D/policies" "${J[@]}" -d '{"forbid_public_links":false,"protection":"plain"}'
[[ "$(sql "SELECT protection FROM storage.drives WHERE id = '$VD'")" == "client_encrypted" ]] \
  || bad "a policy change altered the drive's protection"
DRIVES=$(curl -sf -H "$AUTH" "$base_url/api/drives")
[[ "$(jq -r --arg d "$VD" '.[] | select(.id == $d) | .protection' <<<"$DRIVES")" == "client_encrypted" ]] \
  || bad "GET /api/drives does not report the protected drive as client_encrypted"
[[ "$(jq -r --arg d "$PD" '.[] | select(.id == $d) | .protection' <<<"$DRIVES")" == "plain" ]] \
  || bad "GET /api/drives does not report the twin as plain"

log "lists across drives"
# listed LABEL AUTH PATH [yes|no]: the answer holds none of the protected
# drive's items and, unless "no", some of the twin's. Ids are matched, since
# every path starts with the drive's name.
listed() {
  local label="$1" auth="$2" path="$3" want_plain="${4:-yes}" body="$WORK/list" code
  code=$(curl -s -o "$body" -w '%{http_code}' -H "$auth" "$base_url$path")
  [[ "$code" == 200 ]] || { bad "$label: HTTP $code"; return; }
  local hit
  hit=$(grep -oaE "$VF|$VSF|$VTR|$VS|$VTOK|$VDROP" "$body" | head -1)
  [[ -z "$hit" ]] || bad "$label: shows $hit from the protected drive"
  if [[ "$want_plain" == yes ]] && ! grep -qaE "$PF|$PSF|$PTR|$PS|$PTOK" "$body"; then
    bad "$label: does not show the plain twin either, so the check proves nothing"
  fi
}
listed "name search"         "$AUTH" "/api/search?query=$MARK"
# Suggestions without a folder look at top-level names only.
SUGGEST=$(curl -sf -H "$AUTH" "$base_url/api/search/suggest?query=$MARK")
grep -qa "$VR" <<<"$SUGGEST" && bad "search suggestions: show the protected drive's folder"
grep -qa "$PR" <<<"$SUGGEST" || bad "search suggestions: do not show the plain twin's folder"
# The drive's own top folder is not offered as a place to browse.
ROOTS=$(curl -sf -H "$AUTH" "$base_url/api/folders")
grep -qa "$VR" <<<"$ROOTS" && bad "top-level folders: lists the protected drive's folder"
grep -qa "$PR" <<<"$ROOTS" || bad "top-level folders: does not list the plain twin's folder"
listed "recent"              "$AUTH" "/api/recent/resources"
listed "favourites"          "$AUTH" "/api/favorites/resources"
listed "trash"               "$AUTH" "/api/trash/resources" no   # emptied above
listed "shared by me"        "$AUTH" "/api/grants/outgoing/resources"
listed "shared by me (raw)"  "$AUTH" "/api/grants/outgoing"
listed "my links"            "$AUTH" "/api/shares"
listed "recent changes"      "$AUTH" "/api/files/recent-changes"
listed "shared with bob"     "$BOB"  "/api/grants/incoming/resources"
listed "shared with bob raw" "$BOB"  "/api/grants/incoming"

log "a protected personal drive"
# The same gate for the other kind of drive: dana's own files.
pcode() { curl -s -o "$WORK/p" -w '%{http_code}' "$@"; }
[[ "$(pcode -H "$DANA" "$base_url/api/files/$DANA_FILE")" == 409 ]] \
  || bad "personal: the owner downloaded a file from her protected drive"
[[ "$(pcode -H "$DANA" "$base_url/api/folders/$DANA_HOME/resources")" == 409 ]] \
  || bad "personal: the owner listed her protected drive"
[[ "$(pcode -X POST -H "$DANA" --form-string "folder_id=$DANA_HOME" -F "file=@$WORK/note.txt;type=text/plain;filename=more.txt" "$base_url/api/files/upload")" == 409 ]] \
  || bad "personal: plain content was uploaded into a protected drive"
pcode -X PROPFIND -H "$DANA" -H "Depth: 1" "$base_url/webdav/" >/dev/null
grep -qa "$MARK-dana" "$WORK/p" && bad "personal: WebDAV lists the protected drive"
[[ "$(pcode -H "$DANA" "$base_url/api/search?query=$MARK")" == 200 ]] || bad "personal: search failed"
grep -qa "$DANA_FILE" "$WORK/p" && bad "personal: search shows a file from the protected drive"
[[ "$(pcode -H "$DANA" "$base_url/api/drives")" == 200 ]] && grep -qa '"client_encrypted"' "$WORK/p" \
  || bad "personal: the owner cannot see that her drive is protected"

# ── Back to plain: nothing was lost or altered while it was closed ───────────
sql "UPDATE storage.drives SET protection = 'plain' WHERE id IN ('$VD', '$DANA_DRIVE')"
log "protection lifted; waiting 31 s for the caches again"
sleep 31
[[ "$(curl -s -H "$AUTH" "$base_url/api/files/$VF")" == "$(cat "$WORK/note2.txt")" ]] \
  || bad "after lifting protection the file's content is not what was stored"
[[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$AUTH" "$base_url/api/folders/$VS/resources")" == 200 ]] \
  || bad "after lifting protection the folder does not list"
[[ "$(curl -s -o /dev/null -w '%{http_code}' -H "$DANA" "$base_url/api/files/$DANA_FILE")" == 200 ]] \
  || bad "after lifting protection dana cannot read her file"
LEFT=$(sql "SELECT count(*) FROM storage.files WHERE drive_id = '$VD'")
[[ "$LEFT" == "3" ]] || bad "the drive holds $LEFT files after the refusals, not the 3 it was given"
# Both drives are plain again, so the cleanup scenario that follows can trash
# and remove everything this one made.

if (( FAILS > 0 )); then
  echo "[drive-protection] $FAILS check(s) failed" >&2
  exit 1
fi
log "PASS"
