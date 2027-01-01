#!/usr/bin/env bash
# Multi-tenant M1 gate: two tenants on one server, end to end.
#
#   tests/multitenant/run.sh
#
# Creates a FRESH database owned by a migration role, connects the server
# as a separate runtime role (non-owner, no BYPASSRLS, not superuser),
# starts it in multi-tenant mode on a temporary storage directory, and
# runs the Hurl scenarios in order, with the database and on-disk checks
# that Hurl cannot express between them. Synthetic data only; everything
# it creates is dropped or deleted on the next run.
#
# Needs: a built `target/debug/oxicloud`, `target/debug/fake-tika` and
# `target/debug/fake-clamd` (cargo build --features dev --bin oxicloud
# --bin fake-tika --bin fake-clamd), hurl, psql,
# b3sum, and a PostgreSQL 15+ superuser connection to create the
# roles and the database:
#   OXI_MT_PG_ADMIN_URL   default postgres://oxicloud_test:oxicloud_test@127.0.0.1:5433/postgres
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
ADMIN_URL="${OXI_MT_PG_ADMIN_URL:-postgres://oxicloud_test:oxicloud_test@127.0.0.1:5433/postgres}"
PG_HOSTPORT="$(echo "$ADMIN_URL" | sed -E 's#^postgres(ql)?://[^@]*@([^/]+)/.*#\2#')"
DB=oxi_mt_gate
PORT="${OXI_MT_PORT:-8193}"
WORK="${OXI_MT_WORK:-/var/tmp/oxi-mt-gate}"
BIN="$ROOT/target/debug/oxicloud"
BASE="http://127.0.0.1:$PORT"
VARS=(--variable "base_url=$BASE" --variable platform_host=platform.test
      --variable a_host=a.test --variable b_host=b.test --variable q_host=q.test
      --variable l_host=l.test)

admin_sql() { psql "$ADMIN_URL" -v ON_ERROR_STOP=1 -qAt "$@"; }
db_sql() { psql "${ADMIN_URL%/*}/$DB" -v ON_ERROR_STOP=1 -qAt "$@"; }

echo "── fresh database, roles and storage"
admin_sql <<SQL
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$DB';
DROP DATABASE IF EXISTS $DB;
DO \$\$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'oxi_mt_owner') THEN
    CREATE ROLE oxi_mt_owner LOGIN PASSWORD 'oxi_mt_owner';
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'oxi_mt_app') THEN
    CREATE ROLE oxi_mt_app LOGIN PASSWORD 'oxi_mt_app';
  END IF;
END \$\$;
CREATE DATABASE $DB OWNER oxi_mt_owner;
SQL
rm -rf "$WORK" && mkdir -p "$WORK/storage"

# start_server [NAME=value …]: the server under test, with extra settings.
# SERVER_PREFIX=/path if one of them is OXICLOUD_BASE_PATH.
SERVER_PID=
TIKA_PID=
LLM_PID=
CLAMD_PID=
WOPI_MOCK_PID=
trap 'kill $SERVER_PID $TIKA_PID $CLAMD_PID $WOPI_MOCK_PID $LLM_PID 2>/dev/null || true' EXIT
# It finds its locales relative to the repository root.
start_server() {
cd "$ROOT"
env -i PATH="$PATH" HOME="$HOME" \
  OXICLOUD_MULTI_TENANT=true \
  OXICLOUD_DEFAULT_TENANT_HOSTNAMES=platform.test \
  OXICLOUD_DB_CONNECTION_STRING="postgres://oxi_mt_app:oxi_mt_app@$PG_HOSTPORT/$DB" \
  OXICLOUD_DB_MIGRATION_CONNECTION_STRING="postgres://oxi_mt_owner:oxi_mt_owner@$PG_HOSTPORT/$DB" \
  OXICLOUD_STORAGE_PATH="$WORK/storage" \
  OXICLOUD_JWT_SECRET=test-secret-do-not-use-in-prod-minimum-32-chars \
  OXICLOUD_SERVER_PORT="$PORT" \
  OXICLOUD_ENABLE_AUTH=true OXICLOUD_ENABLE_TRASH=true \
  OXICLOUD_ENABLE_NEXTCLOUD=true \
  OXICLOUD_RATE_LIMIT_LOGIN_MAX=1000 OXICLOUD_RATE_LIMIT_REFRESH_MAX=1000 \
  RUST_LOG="warn,audit=info" "$@" \
  "$BIN" >>"${SERVER_LOG:-$WORK/server.log}" 2>&1 &
SERVER_PID=$!
for _ in $(seq 1 90); do
  curl -sf -o /dev/null -H "Host: platform.test" "$BASE${SERVER_PREFIX:-}/api/config" && break
  if ! kill -0 $SERVER_PID 2>/dev/null; then
    # MUST_REFUSE=1: the settings are ones the server has to refuse. It
    # says why as it stops, into SERVER_LOG (a refused start ends in the
    # panic every fatal start-up error ends in, which the last check of
    # this script must not find in the server's own log).
    if [ -n "${MUST_REFUSE:-}" ]; then cd "$HERE"; return 0; fi
    echo "server exited:"; tail -40 "$WORK/server.log"; exit 1
  fi
  sleep 1
done
if [ -n "${MUST_REFUSE:-}" ]; then echo "the server started with settings it has to refuse"; exit 1; fi
cd "$HERE"
}

echo "── start server (multi-tenant, runtime role oxi_mt_app)"
start_server

echo "── 10 two tenants: upload, list, share, download, isolation, disabled surfaces"
hurl --test "${VARS[@]}" 10_two_tenants.hurl

echo "── 12 file versions stay inside their tenant (M2)"
hurl --test "${VARS[@]}" 12_versions.hurl
V1_HASH=$(b3sum --no-names "$HERE/fixtures/versioned-1.txt")
# Every version row carries its file's tenant (the composite FK makes any
# other value impossible; this checks the write path set it at all).
db_sql -c "SELECT count(*) FROM storage.file_versions v JOIN storage.files f ON f.id = v.file_id
           WHERE v.tenant_id <> f.tenant_id" | grep -qx 0
# After A deleted its version and B restored its own, B holds the v2
# content as history (restore turned it into a version) and A holds none.
db_sql -c "SELECT count(*) FROM storage.file_versions v JOIN auth.tenants t ON t.id = v.tenant_id
           WHERE t.slug = 'tenant-a'" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.file_versions v JOIN auth.tenants t ON t.id = v.tenant_id
           WHERE t.slug = 'tenant-b'" | grep -qx 2
# B's restored v1 is referenced by its file AND its version: one manifest
# in B's tenant with ref_count 2. A's v1 manifest is unreferenced (A's
# version was deleted) and waits for GC: ref_count 0, still B-independent.
db_sql -c "SELECT m.ref_count FROM storage.chunk_manifests m JOIN auth.tenants t ON t.id = m.tenant_id
           WHERE t.slug = 'tenant-b' AND m.file_hash = '$V1_HASH'" | grep -qx 2
db_sql -c "SELECT m.ref_count FROM storage.chunk_manifests m JOIN auth.tenants t ON t.id = m.tenant_id
           WHERE t.slug = 'tenant-a' AND m.file_hash = '$V1_HASH'" | grep -qx 0
echo "   ok: version rows and references are per tenant"

echo "── cookie door: A's session cookie on B's hostname"
A_COOKIE=$(curl -sf -o /dev/null -c - -X POST "$BASE/api/auth/login" -H "Host: a.test" \
  -H 'Content-Type: application/json' -d '{"username":"owner","password":"OwnerPasswordA1!"}' \
  | awk '$6 == "oxicloud_access" {print $7}')
test -n "$A_COOKIE"
code_on() { curl -s -o /dev/null -w '%{http_code}' -H "Host: $1" -H "Cookie: oxicloud_access=$A_COOKIE" "$BASE/api/auth/me"; }
test "$(code_on a.test)" = 200   # control: the cookie works where it was issued
test "$(code_on b.test)" = 401
test "$(code_on platform.test)" = 401
echo "   ok: 200 on a.test, 401 on b.test and platform.test"

TENANT_A=$(db_sql -c "SELECT id FROM auth.tenants WHERE slug = 'tenant-a'")
TENANT_B=$(db_sql -c "SELECT id FROM auth.tenants WHERE slug = 'tenant-b'")
VARS+=(--variable "tenant_a_id=$TENANT_A" --variable "tenant_b_id=$TENANT_B")
SAME_HASH=$(b3sum --no-names "$HERE/fixtures/same.txt")

echo "── storage: identical content is one blob per tenant, in separate namespaces"
db_sql -c "SELECT count(*) FROM storage.blobs WHERE hash = '$SAME_HASH'" | grep -qx 2
for t in "$TENANT_A" "$TENANT_B"; do
  test -f "$WORK/storage/.tenants/$t/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob"
done
test ! -e "$WORK/storage/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob"
echo "   ok: $SAME_HASH stored once in each tenant namespace, not in the default one"

echo "── 15 A's cleanup leaves B intact"
hurl --test "${VARS[@]}" 15_cleanup.hurl
# The blob GC keeps unreferenced content for a 1 h grace (TOCTOU guard
# against a concurrent upload of the same bytes), and it works in two
# passes: the first reaps the unreferenced manifest, which orphans the
# blob; the second reaps the orphaned blob. Age only tenant A's rows for
# this hash past the grace before each pass, then run the real job.
A_BLOB="$WORK/storage/.tenants/$TENANT_A/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob"
for pass in 1 2; do
  db_sql <<SQL
UPDATE storage.chunk_manifests SET referenced_at = now() - interval '2 hours'
 WHERE tenant_id = '$TENANT_A' AND file_hash = '$SAME_HASH' AND ref_count = 0;
UPDATE storage.blobs SET orphaned_at = now() - interval '2 hours'
 WHERE tenant_id = '$TENANT_A' AND hash = '$SAME_HASH' AND ref_count = 0;
SQL
  hurl --test "${VARS[@]}" 16_gc.hurl
  for _ in $(seq 1 20); do   # the trigger returns before the run ends
    if [ "$pass" = 1 ]; then
      [ "$(db_sql -c "SELECT count(*) FROM storage.chunk_manifests
                      WHERE tenant_id = '$TENANT_A' AND file_hash = '$SAME_HASH'")" = 0 ] && break
    else
      [ "$(db_sql -c "SELECT count(*) FROM storage.blobs
                      WHERE tenant_id = '$TENANT_A' AND hash = '$SAME_HASH'")" = 0 ] && break
    fi
    sleep 0.5
  done
done
# GC only records the unlink intent (storage.pending_actions, per tenant);
# backend_reclaim performs it.
db_sql -c "SELECT count(*) FROM storage.pending_actions
           WHERE tenant_id = '$TENANT_A' AND hash = '$SAME_HASH'" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.pending_actions WHERE tenant_id = '$TENANT_B'" | grep -qx 0
hurl --test "${VARS[@]}" 17_reclaim.hurl
for _ in $(seq 1 20); do [ -e "$A_BLOB" ] || break; sleep 0.5; done
test ! -e "$WORK/storage/.tenants/$TENANT_A/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob"
test -f "$WORK/storage/.tenants/$TENANT_B/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob"
test "$(b3sum --no-names "$WORK/storage/.tenants/$TENANT_B/.blobs/${SAME_HASH:0:2}/$SAME_HASH.blob")" = "$SAME_HASH"
echo "   ok: A's blob file is gone, B's is present and verifies"

echo "── 20 revocation of each credential type"
hurl --test "${VARS[@]}" 20_revocation.hurl

echo "── 30 suspended membership"
ALICE_ACCESS=$(curl -sf -X POST "$BASE/api/auth/login" -H "Host: a.test" \
  -H 'Content-Type: application/json' \
  -d '{"username":"alice","password":"AlicePassword1!"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["access_token"])')
curl -sf -o /dev/null -H "Host: a.test" -H "Authorization: Bearer $ALICE_ACCESS" "$BASE/api/auth/me"
db_sql -c "UPDATE auth.tenant_memberships SET state = 'suspended'
           WHERE tenant_id = '$TENANT_A'
             AND user_id = (SELECT id FROM auth.users WHERE username = 'alice' AND tenant_id = '$TENANT_A')"
hurl --test "${VARS[@]}" --variable "alice_access=$ALICE_ACCESS" 30_membership.hurl

echo "── 40 tenant quota and owner departure (M2 phase B)"
hurl --test "${VARS[@]}" 40_tenant_quota_and_departure.hurl
TENANT_Q=$(db_sql -c "SELECT id FROM auth.tenants WHERE slug = 'tenant-q'")
# qb was left deactivated with qs as custodian: one custody record (qb's
# personal root), in Q, and none anywhere else.
db_sql -c "SELECT count(*) FROM storage.owner_departure_grants WHERE tenant_id = '$TENANT_Q'" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.owner_departure_grants WHERE tenant_id <> '$TENANT_Q'" | grep -qx 0
# The custody grant itself is a row of Q's, on a folder of Q's.
db_sql -c "SELECT count(*) FROM storage.owner_departure_grants o
             JOIN storage.role_grants g ON g.id = o.grant_id
             JOIN storage.folders f ON f.id = o.resource_id
            WHERE o.tenant_id = '$TENANT_Q' AND g.tenant_id = '$TENANT_Q'
              AND f.tenant_id = '$TENANT_Q'" | grep -qx 1
# qa's drive survived qa's delete as an extra drive of qs, in Q.
db_sql -c "SELECT count(*) FROM storage.drives d JOIN storage.folders f ON f.id = d.root_folder_id
            WHERE f.name = 'qa''s files' AND d.default_for_user IS NULL
              AND d.tenant_id = '$TENANT_Q'" | grep -qx 1
# The quota was lifted: no tenant keeps quota counters.
db_sql -c "SELECT count(*) FROM storage.tenant_usage" | grep -qx 0
# Refusals are audited.
grep -q 'tenancy.quota_exceeded' "$WORK/server.log"
grep -q 'user.handover_rejected' "$WORK/server.log"
grep -q 'user.files_handed_over' "$WORK/server.log"
echo "   ok: quota and departure rows are Q's; refusals audited"

echo "── 45 last connection and SSO invitations stay inside the tenant (upstream sync)"
hurl --test "${VARS[@]}" 45_last_seen_and_sso.hurl
# B's invitation was B's row, and is gone again.
db_sql -c "SELECT count(*) FROM auth.users WHERE username = 'invited'" | grep -qx 0
# The last-connection rollup runs in platform scope, over every tenant's
# sessions, so it must reach B's owner's row, which row-level security
# keeps in B. It flushes every 30 s.
B_SEEN="SELECT count(*) FROM auth.users WHERE tenant_id = '$TENANT_B'
         AND username = 'owner' AND last_seen_at IS NOT NULL"
for _ in $(seq 1 80); do [ "$(db_sql -c "$B_SEEN")" = 1 ] && break; sleep 0.5; done
db_sql -c "$B_SEEN" | grep -qx 1
echo "   ok: the invitation stayed in B; B's owner has a last connection, written in B"

echo "── 50 public links and upload-only drops (M2 phase C)"
hurl --test "${VARS[@]}" 50_links_and_drops.hurl
TENANT_L=$(db_sql -c "SELECT id FROM auth.tenants WHERE slug = 'tenant-l'")
DROP_HASH=$(b3sum --no-names "$HERE/fixtures/drop-a.txt")
# Each tenant's links, limits and policy are rows of that tenant.
db_sql -c "SELECT count(*) FROM storage.shares WHERE tenant_id = '$TENANT_A'" | grep -qx 3
db_sql -c "SELECT count(*) FROM storage.shares WHERE tenant_id = '$TENANT_B'" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.share_drops d JOIN storage.shares s ON s.id = d.share_id
            WHERE d.tenant_id <> s.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.tenant_link_policies
            WHERE tenant_id IN ('$TENANT_A', '$TENANT_B', '$TENANT_L')" | grep -qx 3
# Provenance: the dropped file is recorded against A's drop, in A, and
# the file row, its recorded link and its blob are all A's.
db_sql -c "SELECT count(*) FROM storage.share_drop_uploads u
             JOIN storage.files f ON f.id = u.file_id
             JOIN storage.shares s ON s.id = u.share_id
            WHERE u.tenant_id = '$TENANT_A' AND f.tenant_id = '$TENANT_A'
              AND s.tenant_id = '$TENANT_A' AND s.permission = 'upload_only'
              AND f.name = 'drop-a.txt' AND u.size_bytes = 30" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.share_drop_uploads WHERE tenant_id = '$TENANT_B'" | grep -qx 0
# The file was written as the link's creator, into the tenant's own
# blob namespace: the same write path as a member's upload.
db_sql -c "SELECT count(*) FROM storage.files f JOIN auth.users u ON u.id = f.created_by
            WHERE f.name = 'drop-a.txt' AND u.username = 'owner'
              AND u.tenant_id = '$TENANT_A'" | grep -qx 1
test -f "$WORK/storage/.tenants/$TENANT_A/.blobs/${DROP_HASH:0:2}/$DROP_HASH.blob"
test ! -e "$WORK/storage/.tenants/$TENANT_B/.blobs/${DROP_HASH:0:2}/$DROP_HASH.blob"
test ! -e "$WORK/storage/.blobs/${DROP_HASH:0:2}/$DROP_HASH.blob"
# L's refused upload reserved nothing and stored nothing.
db_sql -c "SELECT files_received || ':' || bytes_received FROM storage.share_drops
            WHERE tenant_id = '$TENANT_L'" | grep -qx '1:60'
db_sql -c "SELECT count(*) FROM storage.share_drop_uploads WHERE tenant_id = '$TENANT_L'" | grep -qx 1
# Every refusal was audited with its real reason, though the visitor saw
# the same 404 for all of them.
for needle in   'share.rejected.*tenant_links_disabled'   'share.access_rejected.*token_of_other_tenant'   'share.access_rejected.*unknown_token'   'share.access_rejected.*tenant_links_disabled'   'tenancy.cross_tenant_rejected.*ring_of_other_tenant'   'share.drop_rejected.*quota_exceeded'   'share.drop_received'   'tenancy.link_policy_set'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
# The token is a capability: the log never carries a whole one.
A_TOKENS=$(db_sql -c "SELECT token FROM storage.shares WHERE tenant_id = '$TENANT_A'")
for t in $A_TOKENS; do
  if grep -q "$t" "$WORK/server.log"; then echo "a share token is in the server log"; exit 1; fi
done
echo "   ok: links, limits, provenance and blobs are per tenant; refusals audited"

echo "── 60 resumable uploads (M2 phase D)"
hurl --test "${VARS[@]}" 60_resumable_uploads.hurl
TUS_A_HASH=$(printf 'tus-part-one-tus-part-two-' | b3sum --no-names)
TUS_B_HASH=$(printf 'tus-b-content' | b3sum --no-names)
# Each upload is a row of the tenant it was created in: A has one
# completed and one unfinished, B the same, L (refused) none, and no
# row sits in the platform's own tenant.
db_sql -c "SELECT string_agg(state || ':' || upload_offset, ',' ORDER BY state)
             FROM storage.resumable_uploads WHERE tenant_id = '$TENANT_A'" | grep -qx 'active:13,completed:26'
db_sql -c "SELECT string_agg(state || ':' || upload_offset, ',' ORDER BY state)
             FROM storage.resumable_uploads WHERE tenant_id = '$TENANT_B'" | grep -qx 'active:13,completed:13'
db_sql -c "SELECT count(*) FROM storage.resumable_uploads
            WHERE tenant_id NOT IN ('$TENANT_A', '$TENANT_B')" | grep -qx 0
# The creator is a user of the same tenant (the composite key makes any
# other value impossible; this checks the write path set it at all).
db_sql -c "SELECT count(*) FROM storage.resumable_uploads r JOIN auth.users u ON u.id = r.user_id
            WHERE r.tenant_id <> u.tenant_id" | grep -qx 0
# Unfinished bytes sit inside the tenant's own storage root, never in
# the shared upload directory and never in another tenant's.
A_UNFINISHED=$(db_sql -c "SELECT id FROM storage.resumable_uploads WHERE tenant_id = '$TENANT_A' AND state = 'active'")
B_UNFINISHED=$(db_sql -c "SELECT id FROM storage.resumable_uploads WHERE tenant_id = '$TENANT_B' AND state = 'active'")
test -d "$WORK/storage/.tenants/$TENANT_A/.uploads/tus/$A_UNFINISHED"
test -d "$WORK/storage/.tenants/$TENANT_B/.uploads/tus/$B_UNFINISHED"
test ! -e "$WORK/storage/.tenants/$TENANT_B/.uploads/tus/$A_UNFINISHED"
test ! -e "$WORK/storage/.tenants/$TENANT_A/.uploads/tus/$B_UNFINISHED"
test ! -e "$WORK/storage/.uploads/tus"
# A completed upload leaves no bytes behind in the upload directory.
test "$(ls "$WORK/storage/.tenants/$TENANT_A/.uploads/tus" | wc -l)" = 1
test "$(ls "$WORK/storage/.tenants/$TENANT_B/.uploads/tus" | wc -l)" = 1
# The finished files went through the ordinary write path: each blob is
# in its tenant's namespace only.
test -f "$WORK/storage/.tenants/$TENANT_A/.blobs/${TUS_A_HASH:0:2}/$TUS_A_HASH.blob"
test -f "$WORK/storage/.tenants/$TENANT_B/.blobs/${TUS_B_HASH:0:2}/$TUS_B_HASH.blob"
test ! -e "$WORK/storage/.tenants/$TENANT_B/.blobs/${TUS_A_HASH:0:2}/$TUS_A_HASH.blob"
test ! -e "$WORK/storage/.tenants/$TENANT_A/.blobs/${TUS_B_HASH:0:2}/$TUS_B_HASH.blob"
test ! -e "$WORK/storage/.blobs/${TUS_A_HASH:0:2}/$TUS_A_HASH.blob"
db_sql -c "SELECT count(*) FROM storage.files f
            WHERE f.name = 'tus-mt.txt' AND f.tenant_id IN ('$TENANT_A', '$TENANT_B')" | grep -qx 2
# Every refusal was audited with its real reason, though the caller saw
# the same 404 for the first three.
for needle in \
  'tus.access_rejected.*upload_of_other_tenant' \
  'tus.access_rejected.*unknown_upload' \
  'tus.access_rejected.*not_creator' \
  'tus.create_rejected.*name_taken' \
  'tus.admin_upload_removed' \
  'tus.create_rejected.*base_version_changed' \
  'tus.append_rejected.*checksum_mismatch'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
# The upload A's administrator removed left no row; with the directory
# counts above (one per tenant) that also says its bytes are gone.
db_sql -c "SELECT count(*) FROM storage.resumable_uploads WHERE filename = 'tus-mate.txt'" | grep -qx 0
echo "   ok: upload rows, unfinished bytes and finished blobs are per tenant; refusals audited"

echo "── 61 expiry: A's unfinished upload expires, B's does not"
db_sql -c "UPDATE storage.resumable_uploads SET expires_at = now() - interval '1 hour' WHERE id = '$A_UNFINISHED'"
hurl --test "${VARS[@]}" --variable "a_expired=$A_UNFINISHED" 61_resumable_expiry.hurl
for _ in $(seq 1 40); do   # the trigger may return before every tenant's run ends
  [ "$(db_sql -c "SELECT count(*) FROM storage.resumable_uploads WHERE id = '$A_UNFINISHED'")" = 0 ] \
    && [ ! -e "$WORK/storage/.tenants/$TENANT_A/.uploads/tus/$A_UNFINISHED" ] && break
  sleep 0.5
done
db_sql -c "SELECT count(*) FROM storage.resumable_uploads WHERE id = '$A_UNFINISHED'" | grep -qx 0
test ! -e "$WORK/storage/.tenants/$TENANT_A/.uploads/tus/$A_UNFINISHED"
# B's unfinished upload and A's completed one were not touched.
db_sql -c "SELECT count(*) FROM storage.resumable_uploads WHERE id = '$B_UNFINISHED' AND state = 'active'" | grep -qx 1
test -d "$WORK/storage/.tenants/$TENANT_B/.uploads/tus/$B_UNFINISHED"
db_sql -c "SELECT count(*) FROM storage.resumable_uploads
            WHERE tenant_id = '$TENANT_A' AND state = 'completed'" | grep -qx 1
for needle in 'tus.access_rejected.*expired' "tus.upload_expired.*$A_UNFINISHED"; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
if grep -E "tus.upload_expired.*$B_UNFINISHED" "$WORK/server.log"; then echo "B's unexpired upload was removed"; exit 1; fi
echo "   ok: 410 at once; the job removed A's row and bytes and nothing of B's"

echo "── 70 WebDAV and the Nextcloud API (M2 phase E)"
hurl --test "${VARS[@]}" 70_webdav_and_nextcloud.hurl
# App passwords are rows of their user's tenant.
db_sql -c "SELECT count(*) FROM auth.app_passwords p JOIN auth.users u ON u.id = p.user_id
            WHERE p.tenant_id <> u.tenant_id" | grep -qx 0
db_sql -c "SELECT count(DISTINCT tenant_id) FROM auth.app_passwords
            WHERE tenant_id IN ('$TENANT_A', '$TENANT_B', '$TENANT_L')" | grep -qx 3
# The numeric ids clients see were handed out per tenant.
db_sql -c "SELECT count(*) FROM storage.nextcloud_object_ids n JOIN storage.files f ON f.id = n.object_id
            WHERE n.tenant_id <> f.tenant_id" | grep -qx 0
# One content, two tenants: each has its own checksum row, with only what
# was declared or asked for there.
db_sql -c "SELECT count(*) FROM storage.content_checksums WHERE tenant_id = '$TENANT_A'
            AND sha1 = '34cb79360ffff11d79eb5911714413b143e20e94' AND md5 IS NULL" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.content_checksums c JOIN storage.files f
            ON f.tenant_id = c.tenant_id AND f.blob_hash = c.source_hash
            WHERE f.name = 'checksum-mt.txt' AND c.tenant_id = '$TENANT_B'
              AND c.sha1 IS NULL AND c.md5 IS NOT NULL" | grep -qx 1
# Chunks of an unfinished upload sit in the tenant's own storage root.
test "$(cat "$WORK/storage/.tenants/$TENANT_A/.uploads/nextcloud/owner/mt-left/1")" = unfinished
test ! -e "$WORK/storage/.tenants/$TENANT_B/.uploads/nextcloud/owner/mt-left"
test ! -e "$WORK/storage/.uploads/nextcloud"
# Nothing of L's refused uploads was stored.
db_sql -c "SELECT count(*) FROM storage.files WHERE name LIKE 'too-big%'" | grep -qx 0
# A password no app password matches is most likely the user's account
# password, typed into a client: no part of it may reach the log.
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: b.test' -u 'owner:Hunter2Typo!zzz' "$BASE/webdav/")" = 401
for _ in $(seq 1 20); do   # the line is written after the answer
  grep -q 'auth.login_rejected.*unknown_app_password' "$WORK/server.log" && break; sleep 0.1
done
if grep -q 'Hunter2' "$WORK/server.log"; then echo "part of a typed password is in the server log"; exit 1; fi
# Credentials that cannot be read are refusals like any other: logged.
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: b.test' -H 'Authorization: Basic !!' "$BASE/remote.php/dav/files/owner/")" = 401
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: b.test' -u 'owner~:x' "$BASE/remote.php/dav/files/owner/")" = 401
# Whoever holds a pairing's poll token can collect its app password. A poll
# the server could not read had its whole body logged.
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: b.test' -X POST -d 'tokn=PollSecretZZZ' "$BASE/login/v2/poll")" = 400
sleep 0.5
if grep -q 'PollSecretZZZ' "$WORK/server.log"; then echo "a poll token is in the server log"; exit 1; fi
for needle in \
  'auth.login_rejected.*credential_of_other_tenant' \
  'auth.login_rejected.*unknown_app_password' \
  'auth.login_rejected.*account_deactivated' \
  'app_password.access_rejected.*credential_of_other_tenant' \
  'nc_login_flow.rejected.*flow_of_other_tenant' \
  'nc.object_rejected.*object_of_other_tenant.*versions' \
  'nc.object_rejected.*unknown_object.*versions' \
  'nc.object_rejected.*object_of_other_tenant.*preview' \
  'nc.object_rejected.*object_of_other_tenant.*trashbin' \
  'nc.object_rejected.*unknown_object.*trashbin' \
  'nc.object_rejected.*object_of_other_tenant.*drive_marker' \
  'auth.nc_basic_rejected.*drive_not_accessible' \
  'upload.assembly_rejected.*unknown_session' \
  'upload.assembly_rejected.*size_mismatch' \
  'storage.quota_exceeded.*_quota|tenancy.quota_exceeded.*tenant_quota' \
  'nc.object_rejected.*url_user_mismatch' \
  'auth.nc_basic_rejected.*malformed_header' \
  'auth.nc_basic_rejected.*malformed_username' \
  'tenancy.request_rejected.*destination_on_other_host' \
  'webdav.write_refused.*locked' \
  'upload.checksum_rejected.*checksum_mismatch'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: credentials, ids and chunks are per tenant; refusals audited"

echo "── 71 WebDAV with every drive at the root, after a restart"
A_APP=$(curl -sf -X POST "$BASE/api/auth/login" -H "Host: a.test" -H 'Content-Type: application/json' \
    -d '{"username":"owner","password":"OwnerPasswordA1!"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["access_token"])' \
  | xargs -I{} curl -sf -X POST "$BASE/api/auth/app-passwords" -H "Host: a.test" \
    -H "Authorization: Bearer {}" -H 'Content-Type: application/json' -d '{"label":"drive root"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["password"])')
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_WEBDAV_DRIVE_LISTING_PREFIX=
hurl --test "${VARS[@]}" --variable "a_app=$A_APP" 71_webdav_drive_root.hurl

echo "── 72 abandoned chunked uploads: A's is two days old, B's is fresh"
A_LEFT="$WORK/storage/.tenants/$TENANT_A/.uploads/nextcloud/owner/mt-left"
touch -d '2 days ago' "$A_LEFT/1" && touch -d '2 days ago' "$A_LEFT"
hurl --test "${VARS[@]}" 72_chunk_session_expiry.hurl
for _ in $(seq 1 40); do [ ! -e "$A_LEFT" ] && break; sleep 0.5; done
test ! -e "$A_LEFT"
test "$(cat "$WORK/storage/.tenants/$TENANT_B/.uploads/nextcloud/owner/mt-live/1")" = 'still going'
grep -Eq 'upload.session_expired.*mt-left' "$WORK/server.log" || { echo "missing audit line: upload.session_expired"; exit 1; }
echo "   ok: the job removed A's chunks and nothing of B's"

echo "── 80 search per tenant (M3 phase A)"
hurl --test "${VARS[@]}" 80_search.hurl
TWIN_HASH=$(b3sum --no-names "$HERE/fixtures/search-twin.txt")
# The identical content was extracted once per tenant, each row its own.
db_sql -c "SELECT string_agg(t.slug || ':' || e.status, ',' ORDER BY t.slug)
             FROM storage.blob_extracted_text e JOIN auth.tenants t ON t.id = e.tenant_id
            WHERE e.blob_hash = '$TWIN_HASH'" | grep -qx 'tenant-a:ok,tenant-b:ok'
# Both tenants' queues were drained by the worker (inside their scopes).
db_sql -c "SELECT count(*) FROM storage.search_index_dirty
            WHERE tenant_id IN ('$TENANT_A', '$TENANT_B')" | grep -qx 0
# The on-disk index is the tenant-aware schema.
test "$(cat "$WORK/storage/.search-index/oxicloud-index.version")" = 4
for needle in 'content search outside a tenant scope' 'Content-index drain failed' \
              'Content-index drain: listing tenants failed'; do
  if grep -q "$needle" "$WORK/server.log"; then echo "server log: $needle"; exit 1; fi
done
echo "   ok: each tenant found only its own files; text cached per tenant"

echo "── 90 OCR through Tika, per tenant (M3 phase B)"
# A stand-in Tika that logs what it is sent (src/bin/fake-tika.rs);
# tests/ocr/real-tika.sh checks the same client against real Tika.
TIKA_BIN="$ROOT/target/debug/fake-tika"
test -x "$TIKA_BIN" || { echo "build it: cargo build --features dev --bin fake-tika"; exit 1; }
TIKA_PORT=${MT_TIKA_PORT:-8199}
TIKA_LOG="$WORK/fake-tika.log"
start_tika() {
  FAKE_TIKA_PORT=$TIKA_PORT FAKE_TIKA_LOG="$TIKA_LOG" "$TIKA_BIN" >>"$WORK/fake-tika.out" 2>&1 &
  TIKA_PID=$!
  for _ in $(seq 1 50); do curl -sf -o /dev/null "http://127.0.0.1:$TIKA_PORT/version" && return; sleep 0.2; done
  echo "fake-tika did not start"; exit 1
}
# wait_for SECONDS SQL EXPECTED: poll the database until the answer is EXPECTED.
wait_for() {
  for _ in $(seq 1 "$1"); do
    [ "$(db_sql -c "$2")" = "$3" ] && return
    sleep 1
  done
  echo "timed out waiting for: $2 = $3 (got $(db_sql -c "$2"))"; exit 1
}
start_tika
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_CONTENT_EXTRACTOR=tika OXICLOUD_TIKA_URL="http://127.0.0.1:$TIKA_PORT" \
  OXICLOUD_CONTENT_INDEX_FLUSH_MS=300
hurl --test "${VARS[@]}" 90_ocr_switch.hurl
OCR_A=$(b3sum --no-names "$HERE/fixtures/ocr-a.png")
OCR_TWIN=$(b3sum --no-names "$HERE/fixtures/ocr-twin.png")
OCR_LATE=$(b3sum --no-names "$HERE/fixtures/ocr-late.png")
ocr_row() { # tenant hash -> status/extractor, or nothing
  echo "SELECT coalesce((SELECT status || '/' || extractor FROM storage.blob_extracted_text
                         WHERE tenant_id = '$1' AND blob_hash = '$2'), 'none')"
}
wait_for 60 "$(ocr_row "$TENANT_A" "$OCR_A")" 'ok/tika-1'
wait_for 60 "$(ocr_row "$TENANT_A" "$OCR_TWIN")" 'ok/tika-1'
wait_for 30 "SELECT count(*) FROM storage.search_index_dirty WHERE tenant_id IN ('$TENANT_A', '$TENANT_B')" 0
# B has OCR off: its copy of the picture was never read, and never sent.
test "$(db_sql -c "$(ocr_row "$TENANT_B" "$OCR_TWIN")")" = none
test "$(wc -l < "$TIKA_LOG")" -eq 2
grep -q " $OCR_A\$" "$TIKA_LOG"
grep -q " $OCR_TWIN\$" "$TIKA_LOG"
echo "   ok: only tenant A's two pictures were sent to Tika"
hurl --test "${VARS[@]}" 91_ocr_found.hurl
echo "   ok: A finds text in its pictures; B finds none of it"

echo "── 92 Tika down: the scan is queued again, never recorded as text-less"
# A's OCR backfill runs on every 20th tick (6 s here). When steps 90 and
# 91 finish inside those 6 s, it ran after the upload below and queued the
# late picture a second time, so the count of one queue row read 2
# (seen 2026-12-24). Wait for it to have run first.
wait_for 30 "SELECT backfill_queued_at IS NOT NULL FROM storage.tenant_ocr_settings
             WHERE tenant_id = '$TENANT_A'" t
kill $TIKA_PID; wait $TIKA_PID 2>/dev/null || true
hurl --test "${VARS[@]}" 92_ocr_outage.hurl
wait_for 30 "SELECT count(*) FROM storage.search_index_dirty d JOIN storage.files f ON f.id = d.file_id
             WHERE f.tenant_id = '$TENANT_A' AND f.name = 'ocr-late.png'
               AND d.attempts >= 1 AND d.not_before > now() - interval '1 hour'" 1
test "$(db_sql -c "$(ocr_row "$TENANT_A" "$OCR_LATE")")" = none
grep -q 'OCR extractor (Tika) unavailable' "$WORK/server.log"
echo "   ok: queued for a retry, nothing recorded"
start_tika
wait_for 120 "$(ocr_row "$TENANT_A" "$OCR_LATE")" 'ok/tika-1'
wait_for 30 "SELECT count(*) FROM storage.search_index_dirty WHERE tenant_id = '$TENANT_A'" 0
hurl --test "${VARS[@]}" 93_ocr_recovered.hurl
echo "   ok: read after Tika came back; B turned OCR on"

echo "── 94 B opted in: its earlier picture is queued and read"
wait_for 60 "$(ocr_row "$TENANT_B" "$OCR_TWIN")" 'ok/tika-1'
db_sql -c "SELECT backfill_queued_at IS NOT NULL FROM storage.tenant_ocr_settings
            WHERE tenant_id = '$TENANT_B'" | grep -qx t
wait_for 30 "SELECT count(*) FROM storage.search_index_dirty WHERE tenant_id = '$TENANT_B'" 0
hurl --test "${VARS[@]}" 94_ocr_backfill.hurl
# Four sends in all: A's two, A's late one (once Tika was back), B's one.
test "$(wc -l < "$TIKA_LOG")" -eq 4
for needle in 'Content-index drain failed' 'OCR backfill failed' \
              'OCR backfill: listing tenants failed'; do
  if grep -q "$needle" "$WORK/server.log"; then echo "server log: $needle"; exit 1; fi
done
echo "   ok: backfill read B's picture; Tika saw 4 files in all"

echo "── 95 virus scan during the upload, per tenant (M3 phase C)"
# A stand-in clamd that logs each scan (src/bin/fake-clamd.rs);
# tests/antivirus/real-clamav.sh checks the same client against ClamAV.
CLAMD_BIN="$ROOT/target/debug/fake-clamd"
test -x "$CLAMD_BIN" || { echo "build it: cargo build --features dev --bin fake-clamd"; exit 1; }
CLAMD_PORT=${MT_CLAMD_PORT:-8198}
CLAMD_LOG="$WORK/fake-clamd.log"
start_clamd() {
  FAKE_CLAMD_PORT=$CLAMD_PORT FAKE_CLAMD_LOG="$CLAMD_LOG" "$CLAMD_BIN" >>"$WORK/fake-clamd.out" 2>&1 &
  CLAMD_PID=$!
  for _ in $(seq 1 50); do (exec 3<>"/dev/tcp/127.0.0.1/$CLAMD_PORT") 2>/dev/null && return; sleep 0.1; done
  echo "fake-clamd did not start"; exit 1
}
start_clamd
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_ANTIVIRUS_SCANNER=clamav OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET="tcp://127.0.0.1:$CLAMD_PORT"
hurl --test "${VARS[@]}" 95_antivirus.hurl
AV_HASH=$(b3sum --no-names "$HERE/fixtures/av-infected.txt")
# Held, released and deleted items are rows of the tenant they came in
# through: A's two, B's one (after B turned scanning on), none elsewhere.
db_sql -c "SELECT string_agg(door || ':' || state, ',' ORDER BY door)
             FROM storage.quarantined_uploads WHERE tenant_id = '$TENANT_A'" | grep -qx 'rest_upload:released,webdav:deleted'
db_sql -c "SELECT string_agg(file_name || ':' || state, ',')
             FROM storage.quarantined_uploads WHERE tenant_id = '$TENANT_B'" | grep -qx 'av-b.txt:held'
db_sql -c "SELECT count(*) FROM storage.quarantined_uploads
            WHERE tenant_id NOT IN ('$TENANT_A', '$TENANT_B')" | grep -qx 0
# B's held item keeps its content alive in B's namespace: one reference
# from the quarantine, one from the file B stored while scanning was off.
# (Per-reference counts live on the manifest; a blob row counts manifests.)
db_sql -c "SELECT ref_count FROM storage.chunk_manifests WHERE tenant_id = '$TENANT_B' AND file_hash = '$AV_HASH'" | grep -qx 2
test -f "$WORK/storage/.tenants/$TENANT_B/.blobs/${AV_HASH:0:2}/$AV_HASH.blob"
# A's released bytes back two files (the delivered one and av-again.txt)
# and no quarantine row any more.
db_sql -c "SELECT ref_count FROM storage.chunk_manifests WHERE tenant_id = '$TENANT_A' AND file_hash = '$AV_HASH'" | grep -qx 2
# The scanner saw A's three scanned uploads and B's one after it turned
# scanning on: B's upload while off was never sent, nor A's after the
# release (allowed bytes are not scanned again).
test "$(wc -l < "$CLAMD_LOG")" -eq 4
test "$(grep -c ' infected$' "$CLAMD_LOG")" -eq 3
for needle in 'tenancy.antivirus_setting_set' 'antivirus.upload_quarantined' \
              'antivirus.quarantine_released' 'antivirus.quarantine_deleted'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: quarantine rows, references and scans are per tenant; decisions audited"

echo "── 96 scanner down: A refuses (503), B (scanning off) is unaffected"
kill $CLAMD_PID; wait $CLAMD_PID 2>/dev/null || true
hurl --test "${VARS[@]}" 96_antivirus_outage.hurl
grep -Eq 'antivirus.upload_refused.*scanner_unreachable' "$WORK/server.log" \
  || { echo "missing audit line: antivirus.upload_refused scanner_unreachable"; exit 1; }
db_sql -c "SELECT count(*) FROM storage.files WHERE name = 'av-outage.txt' AND tenant_id = '$TENANT_A'" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.files WHERE name = 'av-outage.txt' AND tenant_id = '$TENANT_B'" | grep -qx 1
echo "   ok: nothing stored in A; B stored as usual"

echo "── 97 data protection: A's policy keeps A's copy in, B's copy is untouched"
# The scanner from step 96 is down and A has scanning on: a plain server.
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server
hurl --test "${VARS[@]}" 97_dlp.hurl
DLP_HASH=$(b3sum --no-names "$HERE/fixtures/dlp-card.txt")
# The verdict is a row of A's, for A's policy; B (off) has none.
db_sql -c "SELECT status || ':' || label_key FROM storage.dlp_content_verdicts
            WHERE tenant_id = '$TENANT_A' AND blob_hash = '$DLP_HASH'" | grep -qx 'matched:confidential'
db_sql -c "SELECT count(*) FROM storage.dlp_content_verdicts WHERE tenant_id = '$TENANT_B'" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.tenant_dlp_policies WHERE tenant_id = '$TENANT_B'" | grep -qx 0
for needle in 'tenancy.dlp_policy_set' 'dlp.denied.*matched_rule'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: verdict and policy rows in A only"

echo "── 98 network rules: A guards its sync door, B is untouched (M3 phase E)"
# Loopback plays the reverse proxy, so X-Forwarded-For carries the
# client's address; read right to left.
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_TRUST_PROXY_CIDR=127.0.0.0/8
hurl --test "${VARS[@]}" 98_network_rules.hurl
# Rules rows: A's only (B's switch-off wrote an empty row of B's own).
db_sql -c "SELECT count(*) FROM auth.tenant_network_rules
           WHERE tenant_id = '$TENANT_A' AND NOT enabled" | grep -qx 1
db_sql -c "SELECT count(*) FROM auth.tenant_network_rules
           WHERE tenant_id NOT IN ('$TENANT_A', '$TENANT_B')" | grep -qx 0
for needle in 'tenancy.network_rules_set' 'network.denied.*address_not_allowed.*doors.*sync'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: A's rules refused A's sync clients only"

echo "── 99 secure view: A's switch draws A's pages only, B stays off (M3 phase F)"
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server
hurl --test "${VARS[@]}" 99_secure_view.hurl
# A's switch is a row of A's (off again at the end); B never wrote one.
db_sql -c "SELECT count(*) FROM storage.tenant_secure_view_settings
           WHERE tenant_id = '$TENANT_A' AND NOT enabled" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.tenant_secure_view_settings
           WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
for needle in 'tenancy.secure_view_set' 'secure_view.page_viewed' \
              'grant.rejected.*secure_view_off' 'secure_view.rejected.*secure_view_off'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: A's switch drew A's pages only; B could not grant the role"

echo "── 81 comments: each organization's discussion, switch and mentions stay its own (M4)"
hurl --test "${VARS[@]}" 81_comments.hurl
# A's switch is a row of A's (on again at the end); B never wrote one.
db_sql -c "SELECT count(*) FROM collab.tenant_comment_settings
           WHERE tenant_id = '$TENANT_A' AND enabled" | grep -qx 1
db_sql -c "SELECT count(*) FROM collab.tenant_comment_settings
           WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
# Every comment and suggestion carries its file's organization.
db_sql -c "SELECT count(*) FROM collab.comments c JOIN storage.files f ON f.id = c.file_id
           WHERE c.tenant_id <> f.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM collab.comments WHERE tenant_id = '$TENANT_B'" | grep -qx 1
db_sql -c "SELECT count(*) FROM collab.suggestions WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
for needle in 'tenancy.comments_set' 'comment.rejected.*comments_off'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: A's discussion, mentions and switch stayed A's"

echo "── 82 units, unit administrators and groups: each organization's own (M4)"
hurl --test "${VARS[@]}" 82_org_units.hurl
db_sql -c "SELECT count(*) FROM auth.org_units WHERE tenant_id = '$TENANT_A'" | grep -qx 2
db_sql -c "SELECT count(*) FROM auth.org_units WHERE tenant_id = '$TENANT_B'" | grep -qx 1
# Every placement, appointment and group attachment carries the
# organization of its unit and of its person or group.
db_sql -c "SELECT count(*) FROM auth.org_unit_users p
             JOIN auth.users u ON u.id = p.user_id
             JOIN auth.org_units o ON o.id = p.org_unit_id
            WHERE p.tenant_id <> u.tenant_id OR p.tenant_id <> o.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.org_unit_admins a
             JOIN auth.users u ON u.id = a.user_id
             JOIN auth.org_units o ON o.id = a.org_unit_id
            WHERE a.tenant_id <> u.tenant_id OR a.tenant_id <> o.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.org_unit_admins WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.org_unit_groups g
             JOIN auth.subject_groups s ON s.id = g.group_id
             JOIN auth.org_units o ON o.id = g.org_unit_id
            WHERE g.tenant_id <> s.tenant_id OR g.tenant_id <> o.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.subject_group_members m
             JOIN auth.subject_groups s ON s.id = m.group_id
            WHERE m.tenant_id <> s.tenant_id" | grep -qx 0
# The person A's unit administrator created is A's alone, has no password
# from them, and waits in A for confirmation.
db_sql -c "SELECT count(*) FROM auth.users
            WHERE username = 'ou-hire' AND tenant_id = '$TENANT_A'
              AND password_hash IS NULL" | grep -qx 1
db_sql -c "SELECT count(*) FROM auth.org_unit_unconfirmed_users w
             JOIN auth.users u ON u.id = w.user_id
            WHERE u.username = 'ou-hire' AND w.tenant_id = '$TENANT_A'
              AND u.tenant_id = w.tenant_id" | grep -qx 1
db_sql -c "SELECT count(*) FROM auth.users
            WHERE username = 'ou-hire' AND tenant_id <> '$TENANT_A'" | grep -qx 0
for needle in 'org_unit.created' 'org_unit.admin_added' \
              'org_unit.user_created.*unit_admin' 'org_unit.denied.*outside_subtree'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: each organization's units, administrators and groups stayed its own"

echo "── 85 Office editing: each organization's switch, default and locks are its own (M4)"
# Two mock editors (tests/common/wopi_mock_discovery.js). One is called
# back on each organization's own hostname, the other on editors.test,
# which no organization has.
WOPI_MOCK_PORT=${MT_WOPI_MOCK_PORT:-8196}
WOPI_MOCK_PORT=$WOPI_MOCK_PORT node "$ROOT/tests/common/wopi_mock_discovery.js" >"$WORK/wopi-mock.out" 2>&1 &
WOPI_MOCK_PID=$!
for _ in $(seq 1 50); do
  curl -sf -o /dev/null "http://127.0.0.1:$WOPI_MOCK_PORT/discovery.xml" && break
  sleep 0.1
done
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_WOPI_ENABLED=true OXICLOUD_WOPI_EDITORS=plain,signed \
  OXICLOUD_WOPI_EDITOR_plain_DISCOVERY_URL="http://127.0.0.1:$WOPI_MOCK_PORT/discovery.xml" \
  OXICLOUD_WOPI_EDITOR_signed_DISCOVERY_URL="http://127.0.0.1:$WOPI_MOCK_PORT/signed/hosting/discovery" \
  OXICLOUD_WOPI_EDITOR_signed_CALLBACK_URL="http://editors.test"
hurl --test "${VARS[@]}" --variable editors_host=editors.test \
  --variable "wopi_mock_url=http://127.0.0.1:$WOPI_MOCK_PORT" 85_office_editing.hurl
kill $WOPI_MOCK_PID; wait $WOPI_MOCK_PID 2>/dev/null || true
# One settings row for each of the two that chose, A's lock still held,
# and B's save in B alone.
db_sql -c "SELECT string_agg(t.slug || ':' || s.enabled || ':' || coalesce(s.default_editor, '-'), ',' ORDER BY t.slug)
             FROM storage.tenant_office_settings s JOIN auth.tenants t ON t.id = s.tenant_id" \
  | grep -qx 'tenant-a:true:-,tenant-b:false:-'
db_sql -c "SELECT string_agg(tenant_id || ':' || editor, ',') FROM storage.editor_locks
            WHERE expires_at > now()" | grep -qx "$TENANT_A:plain"
db_sql -c "SELECT count(*) FROM storage.editor_locks l JOIN storage.files f ON f.id = l.file_id
            WHERE l.tenant_id <> f.tenant_id" | grep -qx 0
db_sql -c "SELECT string_agg(f.name, ',') FROM storage.file_versions v JOIN storage.files f ON f.id = v.file_id
            WHERE f.name LIKE 'office-%'" | grep -qx 'office-b.txt'
for needle in 'tenancy.office_editing_set' 'wopi.request_refused.*token_of_another_organization' \
              'wopi.request_refused.*editor_not_allowed' 'file.write_refused.*open_in_office_editor'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: B's editor, lock and save stayed B's; A's were untouched"

echo "── 86 AI apps: each organization's switch, keys and sign-ins are its own (M4)"
# Behind an https address, or signing in would not be offered.
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_BASE_URL=https://platform.test
hurl --test "${VARS[@]}" 86_ai_connector.hurl
# One settings row each; A's key and app, B's key; every token and code
# is of its connection's organization.
db_sql -c "SELECT string_agg(t.slug || ':' || s.enabled, ',' ORDER BY t.slug)
             FROM storage.tenant_ai_connector_settings s JOIN auth.tenants t ON t.id = s.tenant_id" \
  | grep -qx 'tenant-a:false,tenant-b:true'
db_sql -c "SELECT string_agg(t.slug || ':' || c.kind, ',' ORDER BY t.slug, c.kind)
             FROM auth.ai_connections c JOIN auth.tenants t ON t.id = c.tenant_id" \
  | grep -qx 'tenant-a:app,tenant-a:key,tenant-b:key'
db_sql -c "SELECT count(*) FROM auth.ai_connection_tokens k JOIN auth.ai_connections c ON c.id = k.connection_id
            WHERE k.tenant_id <> c.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.ai_sign_in_codes WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
# Nothing an app was given can be read back from the database.
db_sql -c "SELECT count(*) FROM auth.ai_connection_tokens WHERE octet_length(token_hash) <> 32" | grep -qx 0
for needle in 'tenancy.ai_connector_set' 'ai_connector.connected' 'ai_connector.file_read' \
              'ai_connector.rejected.*token_unknown' 'ai_connector.sign_in_rejected.*grant_unknown'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
echo "   ok: nothing an AI app was given at A opened anything at B"

echo "── 87 AI assistant: each organization's model, key and answers are its own"
# A stand-in model that logs what it is sent (src/bin/fake-llm.rs). The
# operator lists its address for A alone.
LLM_BIN="$ROOT/target/debug/fake-llm"
test -x "$LLM_BIN" || { echo "build it: cargo build --features dev --bin fake-llm"; exit 1; }
LLM_PORT=${MT_LLM_PORT:-8198}
LLM_LOG="$WORK/fake-llm.log"
FAKE_LLM_PORT=$LLM_PORT FAKE_LLM_LOG="$LLM_LOG" FAKE_LLM_KEY=key-of-tenant-a "$LLM_BIN" >>"$WORK/fake-llm.out" 2>&1 &
LLM_PID=$!
for _ in $(seq 1 50); do
  curl -s -o /dev/null --noproxy 127.0.0.1 "http://127.0.0.1:$LLM_PORT/" && break; sleep 0.2
done
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES="$TENANT_A=http://127.0.0.1:$LLM_PORT"
hurl --test "${VARS[@]}" --variable "llm_url=http://127.0.0.1:$LLM_PORT" 87_ai_assistant.hurl
# One row, A's; its key is sealed, not stored as typed.
db_sql -c "SELECT string_agg(t.slug || ':' || s.enabled, ',' ORDER BY t.slug)
             FROM storage.tenant_ai_assistant_settings s JOIN auth.tenants t ON t.id = s.tenant_id" \
  | grep -qx 'tenant-a:true'
db_sql -c "SELECT count(*) FROM storage.tenant_ai_assistant_settings
            WHERE api_key_sealed IS NULL OR position('key-of-tenant-a'::bytea in api_key_sealed) > 0" | grep -qx 0
# The model heard from A, with A's key, and nothing of B's.
grep -q '^/v1/chat/completions key=key-of-tenant-a ' "$LLM_LOG" || { echo "the model was not asked with A's key"; exit 1; }
if grep -Eq 'office-b|b\.test' "$LLM_LOG"; then echo "the model was sent something of B's"; exit 1; fi
for needle in 'tenancy.ai_assistant_set' 'ai_assistant.settings_rejected.*address_not_allowed' \
              'ai_assistant.rejected.*off' 'ai_assistant.asked'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
kill $LLM_PID; wait $LLM_PID 2>/dev/null || true; LLM_PID=
echo "   ok: A's model answered A; B had none and could not name A's"

echo "── 83 partner organizations: A and B share through Open Cloud Mesh, L gets nothing (M4)"
# An organization is known to its partners by `<hostname>:<public port>`,
# so the feature wants a public address. Plain HTTP only because this rig
# says so for that very address (the entry names the default organization,
# as every entry on a multi-tenant server names one).
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
start_server OXICLOUD_ENABLE_OCM=true OXICLOUD_BASE_URL="http://platform.test:$PORT" \
  OXICLOUD_OCM_INTERNAL_HOSTS="00000000-0000-4000-8000-000000000001=http://platform.test:$PORT"
VARS+=(--variable "ocm_port=$PORT")
hurl --test "${VARS[@]}" 83_partner_sharing.hurl
# Each organization's list is its own, and L's is empty.
db_sql -c "SELECT count(*) FROM ocm.partners WHERE tenant_id = '$TENANT_A' AND host = 'b.test:$PORT'" | grep -qx 1
db_sql -c "SELECT count(*) FROM ocm.partners WHERE tenant_id = '$TENANT_B' AND host = 'a.test:$PORT'" | grep -qx 1
db_sql -c "SELECT count(*) FROM ocm.partners WHERE tenant_id NOT IN ('$TENANT_A', '$TENANT_B')" | grep -qx 0
# A person at a partner is a stand-in account of the organization that
# knows them: external, without a password or a mailbox, one per person.
db_sql -c "SELECT count(*) FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_A'" | grep -qx 1
db_sql -c "SELECT count(*) FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_B'" | grep -qx 1
db_sql -c "SELECT count(*) FROM auth.users WHERE federation_kind = 'ocm'
            AND (NOT is_external OR password_hash IS NOT NULL OR email NOT LIKE 'ocm-%@partner.invalid'
                 OR tenant_id NOT IN ('$TENANT_A', '$TENANT_B'))" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.remote_users r JOIN auth.users u ON u.id = r.user_id
            WHERE r.tenant_id <> u.tenant_id" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.sessions s JOIN auth.users u ON u.id = s.user_id
            WHERE u.federation_kind = 'ocm'" | grep -qx 0
# What A sent is A's, what B received is B's: the three real shares on
# A's side (the folder was taken back, shared again at once and taken
# back again: one record, the second send's), and on B's the two Bo kept
# plus the forged offer that named a real contact, which never got past
# 'unverified'. The other forged offers left no row at all: two that no
# contact stood behind, one that offered the third's secret a second
# time under another id (one secret is one share; it would otherwise be
# a second row for the same secret, two lines below), and one that came
# while B had A suspended.
db_sql -c "SELECT count(*) FROM ocm.sent_shares WHERE tenant_id = '$TENANT_A'" | grep -qx 3
db_sql -c "SELECT count(*) FROM ocm.sent_shares WHERE tenant_id <> '$TENANT_A'" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE tenant_id = '$TENANT_B'
            AND state IN ('pending', 'accepted')" | grep -qx 2
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE tenant_id <> '$TENANT_B'" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE provider_id IN ('forged-1', 'forged-2', 'forged-4', 'forged-5')" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE provider_id = 'forged-3'
            AND state IN ('pending', 'accepted')" | grep -qx 0
# What Bo uploaded into the shared folder is A's file and was passed
# straight through: B keeps no file of it, nor a stray one.
db_sql -c "SELECT count(*) FROM storage.files WHERE tenant_id = '$TENANT_A' AND name = 'from-bo.txt'" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.files WHERE tenant_id <> '$TENANT_A'
            AND name IN ('from-bo.txt', 'late.txt', 'again.txt')" | grep -qx 0
# A partner's person holds nothing but what a share record backs: a
# viewer or editor grant on a file or a folder.
db_sql -c "SELECT count(*) FROM storage.role_grants g JOIN auth.users u ON u.id = g.subject_id
            WHERE g.subject_type = 'user' AND u.federation_kind = 'ocm'
              AND (g.resource_type NOT IN ('file', 'folder') OR g.role::text NOT IN ('viewer', 'editor')
                   OR NOT EXISTS (SELECT 1 FROM ocm.sent_shares s
                                   WHERE s.tenant_id = g.tenant_id AND s.remote_user_id = g.subject_id
                                     AND s.resource_type = g.resource_type AND s.resource_id = g.resource_id))" | grep -qx 0
# No secret in clear anywhere. A sent share keeps a hash; a received one
# keeps the secret sealed (the forged offer's secret is known here, so
# its absence can be checked) and a hash to recognise it; an invitation
# keeps a hash.
db_sql -c "SELECT count(*) FROM ocm.sent_shares WHERE octet_length(secret_hash) <> 32" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.received_shares
            WHERE position('s3cret-forged'::bytea in secret_sealed) > 0
               OR octet_length(secret_hash) <> 32" | grep -qx 0
db_sql -c "SELECT count(*) FROM ocm.received_shares
            WHERE secret_hash = sha256('s3cret-forged-000000000002'::bytea)" | grep -qx 1
if grep -aq 's3cret-forged' "$WORK/server.log"; then echo "a share secret reached the log"; exit 1; fi
test -f "$WORK/storage/.ocm_key" || { echo "no key file for sealing partners' secrets"; exit 1; }
test "$(stat -c %a "$WORK/storage/.ocm_key")" = 600
# What a partner's person writes takes up the owner's space, never their
# own: their account may use none, and charging it was refused by the
# database and logged with every upload.
if grep -aq 'users_external_no_storage' "$WORK/server.log"; then echo "a partner's upload was charged to their own account"; exit 1; fi
# The start that made that key said so, once, at a level an operator sees;
# and no start, then or since, found stored secrets it could not open.
test "$(grep -ac "a key for partners' share secrets was created" "$WORK/server.log")" = 1 \
  || { echo "the new partner key was not announced exactly once"; exit 1; }
if grep -aq 'ocm.secret_unreadable' "$WORK/server.log"; then echo "a stored secret could not be opened"; exit 1; fi
# Nobody signs in to a stand-in account. A password tried on its address
# gets the answer an address nobody has gets, is audited as what it is
# (`ocm_user`, where it used to read as a member without a password and
# got that member's recovery: a real sign-in link), and no sign-in token
# exists for such an account. This rig has no SMTP, so the mailing itself
# is pinned by the unit tests beside `passwordless_recovery` and
# `coaching_mail_for`.
STANDIN=$(db_sql -c "SELECT email FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_A'")
test -n "$STANDIN"
login_code() { curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/auth/login" -H "Host: a.test" \
  -H 'Content-Type: application/json' -d "{\"username\":\"$1\",\"password\":\"Not-A-Password-1!\"}"; }
REFUSED=$(login_code nobody-by-that-name@a.test)
test "$REFUSED" -ge 400 && test "$REFUSED" -lt 500
test "$(login_code "$STANDIN")" = "$REFUSED"
db_sql -c "SELECT count(*) FROM auth.magic_link_tokens t JOIN auth.users u ON u.id = t.user_id
            WHERE u.federation_kind = 'ocm'" | grep -qx 0
if grep -aq 'auth.login_magic_link_sent' "$WORK/server.log"; then echo "a sign-in link was mailed"; exit 1; fi
# The person an administrator switched off and on again is on, and was
# never switched by anything else (the scenario's own steps say so; this
# is the state 84 starts from).
db_sql -c "SELECT count(*) FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_A' AND active" | grep -qx 1
for needle in 'tenancy.partner_address_set' 'tenancy.partner_added' 'tenancy.partner_updated' \
              'tenancy.partner_suspended' 'tenancy.partner_resumed' 'tenancy.partner_rejected.*own_organization' \
              'ocm.invite_created' 'ocm.invite_accepted.*incoming' 'ocm.invite_accepted.*outgoing' \
              'ocm.invite_rejected' 'ocm.remote_user_created' 'ocm.share_sent' 'ocm.share_received' \
              'ocm.share_rejected' 'ocm.share_accepted' 'ocm.share_declined' \
              'ocm.share_rejected.*secret_already_used' 'partner_share.rejected.*read_only' \
              'grant.rejected.*partner_not_a_contact' 'grant.rejected.*partner_role' \
              'grant.rejected.*partner_not_active' 'ocm.dav_rejected.*no_live_grant' \
              'ocm.dav_rejected.*partner_not_active' 'ocm.dav_rejected.*read_only' \
              'grant.rejected.*forbid_external_sharing.*partner_share' 'grant.rejected.*forbid_sharing' \
              'ocm.invite_rejected.*person_switched_off.*redeem' \
              'ocm.invite_rejected.*person_switched_off.*accept' \
              'ocm.invite_rejected.*not_found_for_caller' 'ocm.dav_rejected.*account_not_active' \
              'partner_share.rejected.*partner_not_active' 'user.admin_mutation_rejected.*ocm_user' \
              'user.promote_rejected.*ocm_user' \
              'auth.login_rejected.*no_password.*ocm_user' \
              'tenancy.partner_rejected.*ip_literal' 'ocm.invite_rejected.*unknown_partner.*redeem' \
              'ocm.invite_rejected.*too_many_open.*create' 'ocm.invite_rejected.*partner_not_active.*create' \
              'ocm.contact_rejected.*not_found_for_caller'; do
  grep -Eaq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
# Once the partner is known, a refused invitation names it by id and host.
grep -Eaq 'ocm.invite_rejected.*refused_by_partner.*accept.*partner_id.*Some\([0-9a-f-]{36}\).*host.*Some\("a\.test' "$WORK/server.log" \
  || { echo "a refused invitation does not name the partner"; exit 1; }
# Every share that was sent was recorded as sent: none was taken back
# after the partner had said yes.
if grep -Eaq 'ocm.share_not_sent.*(not_recorded|removed_while_sending)' "$WORK/server.log"; then echo "an accepted share was taken back"; exit 1; fi
echo "   ok: partners, contacts and shares stayed with their organizations; taking back worked at once"

echo "── 83b a received share's end date is the sender's, not the copy B keeps"
# What B stored of a share's end date is the offer's word, and the sender
# can move the date without telling anyone. B's server used to refuse a
# share on its own stored date. With that date put into the past in B's
# row (as the database's owner; no request can do it), Bo still reads
# what A still serves.
db_sql -c "UPDATE ocm.received_shares SET expires_at = '2020-01-01T00:00:00Z'
            WHERE tenant_id = '$TENANT_B' AND name = 'partner-report.txt' AND state = 'accepted'" >/dev/null
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE tenant_id = '$TENANT_B' AND expires_at < now()" | grep -qx 1
hurl --test "${VARS[@]}" 83b_partner_share_end_date.hurl
if grep -Eaq 'partner_share.rejected.*share_expired' "$WORK/server.log"; then echo "B refused a share on its own copy of the end date"; exit 1; fi
echo "   ok: a share A still serves is read, whatever end date B's row carries"

echo "── 83c a share that does not reach the partner leaves nothing; how many partners, how long a request"
# The partner refuses, or cannot be reached: the member is told which,
# and neither the grant nor the record stays. B's server does neither by
# itself, so A's row for it is pointed elsewhere for a moment (as the
# database's owner; no request can): at a path B does not have, then at a
# host that is nowhere.
token_of() { curl -sf -X POST "$BASE/api/auth/login" -H "Host: $1" -H 'Content-Type: application/json' \
  -d "{\"username\":\"$2\",\"password\":\"$3\"}" | jq -r .access_token; }
A_ADA=$(token_of a.test ps-ada 'PartnerAdaPassA1!')
A_BO=$(db_sql -c "SELECT id FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_A'")
UNSENT=$(db_sql -c "SELECT f.id FROM storage.files f JOIN auth.users u ON u.id = f.created_by
                     WHERE f.tenant_id = '$TENANT_A' AND f.name = 'only-a.txt' AND u.username = 'ps-ada'")
test -n "$A_ADA" && test -n "$A_BO" && test -n "$UNSENT"
share_unsent() { curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/grants" -H "Host: a.test" \
  -H "Authorization: Bearer $A_ADA" -H 'Content-Type: application/json' \
  -d "{\"subject\":{\"type\":\"user\",\"id\":\"$A_BO\"},\"resource\":{\"type\":\"file\",\"id\":\"$UNSENT\"},\"role\":\"viewer\"}"; }
nothing_left() {
  db_sql -c "SELECT count(*) FROM storage.role_grants WHERE subject_id = '$A_BO' AND resource_id = '$UNSENT'" | grep -qx 0
  db_sql -c "SELECT count(*) FROM ocm.sent_shares WHERE resource_id = '$UNSENT'" | grep -qx 0
}
a_calls_b() { db_sql -c "UPDATE ocm.partners SET host = '$1', end_point_path = '$2' WHERE tenant_id = '$TENANT_A'" >/dev/null; }
a_calls_b "b.test:$PORT" /ocm-nowhere
test "$(share_unsent)" = 409; nothing_left
a_calls_b "gone.test:$PORT" /ocm
test "$(share_unsent)" = 503; nothing_left
a_calls_b "b.test:$PORT" /ocm
for needle in 'ocm.share_not_sent.*refused_by_partner' 'ocm.share_not_sent.*port_not_443' 'ocm.egress_refused.*port_not_443'; do
  grep -Eaq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
# An organization lists at most 200 partners. L, who has none, gets 200
# made-up ones, is refused the next, and loses them again.
db_sql -c "INSERT INTO ocm.partners (tenant_id, host, display_name, end_point_path)
           SELECT t.id, 'filler-' || n || '.test', 'Filler ' || n, '/ocm'
             FROM auth.tenants t, generate_series(1, 200) n WHERE t.slug = 'tenant-l'" >/dev/null
L_ADMIN=$(token_of l.test owner 'OwnerPasswordL1!')
test -n "$L_ADMIN"
l_adds_a() { curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/admin/tenant/partners" -H "Host: l.test" \
  -H "Authorization: Bearer $L_ADMIN" -H 'Content-Type: application/json' -d "{\"host\":\"a.test:$PORT\"}"; }
test "$(l_adds_a)" = 507 || { echo "a 201st partner was not refused"; exit 1; }
db_sql -c "DELETE FROM ocm.partners WHERE host LIKE 'filler-%.test'" >/dev/null
grep -Eaq 'tenancy.partner_rejected.*too_many_partners' "$WORK/server.log" || { echo "missing audit line: too_many_partners"; exit 1; }
# The control routes read 64 KiB and no more.
body_of() { head -c "$1" /dev/zero | tr '\0' 'x' | curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/ocm/shares" \
  -H 'Host: b.test' -H 'Content-Type: application/json' --data-binary @-; }
test "$(body_of 65536)" = 400 && test "$(body_of 65537)" = 413 || { echo "/ocm/shares does not stop at 64 KiB"; exit 1; }
echo "   ok: a failed send left no grant and no record; 200 partners and 64 KiB are the most"

echo "── 84 the door a partner's server reads through, called directly"
# The secrets that open A's two live shares exist only sealed in B's rows.
# Swap their hashes for those of two known strings (as the database's
# owner; the server could not) and knock the way B's server would.
FILE_SHARE=$(db_sql -c "SELECT s.id FROM ocm.sent_shares s JOIN storage.files f ON f.id = s.resource_id
                         WHERE s.tenant_id = '$TENANT_A' AND s.resource_type = 'file' AND f.name = 'partner-report.txt'")
FOLDER_SHARE=$(db_sql -c "SELECT s.id FROM ocm.sent_shares s JOIN storage.folders f ON f.id = s.resource_id
                           WHERE s.tenant_id = '$TENANT_A' AND s.resource_type = 'folder' AND f.name = 'ps-Door'")
DOOR_FOLDER=$(db_sql -c "SELECT id FROM storage.folders WHERE tenant_id = '$TENANT_A' AND name = 'ps-Door'")
A_PARTNER_B=$(db_sql -c "SELECT id FROM ocm.partners WHERE tenant_id = '$TENANT_A'")
test -n "$FILE_SHARE" && test -n "$FOLDER_SHARE" && test -n "$DOOR_FOLDER" && test -n "$A_PARTNER_B"
db_sql -c "UPDATE ocm.sent_shares SET secret_hash = sha256('gate-file-secret'::bytea) WHERE id = '$FILE_SHARE'" >/dev/null
db_sql -c "UPDATE ocm.sent_shares SET secret_hash = sha256('gate-folder-secret'::bytea) WHERE id = '$FOLDER_SHARE'" >/dev/null
# One caller with wrong secrets: 401 until its limit, then 429 with the
# time to wait. From an address of its own, so that only this caller is
# counted. The right secret from that very address still opens the share:
# the limit answers wrong secrets and never slows a right one.
door_from_2() { curl -s -o /dev/null -D "$WORK/door.headers" -w '%{http_code}' --interface 127.0.0.2 -X PROPFIND \
  "$BASE/ocm/dav/$FILE_SHARE" -H 'Host: a.test' -H "Authorization: Bearer $1" -H 'Depth: 0'; }
SHUT=
for _ in $(seq 1 100); do
  case "$(door_from_2 wrong)" in
    401) ;;
    429) SHUT=1; break ;;
    *) echo "the door gave a wrong secret another answer"; exit 1 ;;
  esac
done
test -n "$SHUT" || { echo "wrong secrets at the door were never answered 429"; exit 1; }
grep -Eiq '^retry-after: *[0-9]+' "$WORK/door.headers"
test "$(door_from_2 gate-file-secret)" = 207 || { echo "a right secret was slowed down by wrong ones"; exit 1; }
# (Step 83 wrote such lines too, into the same log: count, do not look.)
READ_ONLY_BEFORE=$(grep -Eac 'ocm.dav_rejected.*read_only' "$WORK/server.log" || true)
hurl --test "${VARS[@]}" --variable "file_share=$FILE_SHARE" --variable file_secret=gate-file-secret \
  --variable "folder_share=$FOLDER_SHARE" --variable folder_secret=gate-folder-secret \
  --variable "door_folder_id=$DOOR_FOLDER" --variable "a_partner_b=$A_PARTNER_B" 84_partner_door.hurl
# What the partner's server wrote is A's file, in A's organization, and
# nothing was removed through the door.
db_sql -c "SELECT count(*) FROM storage.files f JOIN storage.folders d ON d.id = f.folder_id
            WHERE d.tenant_id = '$TENANT_A' AND d.name = 'Made by partner' AND f.name = 'door.txt'
              AND f.tenant_id = '$TENANT_A' AND NOT f.is_trashed" | grep -qx 1
db_sql -c "SELECT count(*) FROM storage.files WHERE name IN ('escaped.txt', 'after-removal.txt', 'no-room.txt')" | grep -qx 0
# Removing the partner removed A's side of it: the share records and the
# grants (two of them, for one person: the audit line counts grants, it
# used to count accounts). The stand-in account itself is left as it was,
# switched on; the partner's status is what keeps it from being used. B's
# own list is B's business and still names A.
db_sql -c "SELECT count(*) FROM ocm.sent_shares WHERE tenant_id = '$TENANT_A'" | grep -qx 0
db_sql -c "SELECT count(*) FROM storage.role_grants g JOIN auth.users u ON u.id = g.subject_id
            WHERE g.subject_type = 'user' AND u.federation_kind = 'ocm' AND g.tenant_id = '$TENANT_A'" | grep -qx 0
db_sql -c "SELECT count(*) FROM auth.users WHERE federation_kind = 'ocm' AND tenant_id = '$TENANT_A' AND active" | grep -qx 1
db_sql -c "SELECT count(*) FROM ocm.partners WHERE tenant_id = '$TENANT_A' AND status = 'removed'
            AND last_error IS NULL" | grep -qx 1
db_sql -c "SELECT count(*) FROM ocm.partners WHERE tenant_id = '$TENANT_B'" | grep -qx 1
# (`[m=]`: the value follows `=`, or the colour reset the log wraps it in.)
for needle in 'tenancy.partner_removed.*grants_removed[^ ]*[m=]2( |$)' 'ocm.dav_rejected.*bad_secret' \
              'ocm.dav_rejected.*root_move' 'ocm.dav_rejected.*outside_share' 'ocm.dav_rejected.*file_move' \
              'ocm.dav_rejected.*bad_path' "ocm.dav_rejected.*no_secret.*$FOLDER_SHARE" \
              'storage.quota_exceeded.*owner_quota'; do
  grep -Eaq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done
# The four writes to the view-only file (§ 5), one line each.
test $(($(grep -Eac 'ocm.dav_rejected.*read_only' "$WORK/server.log") - READ_ONLY_BEFORE)) = 4 \
  || { echo "a refused write to a view-only share wrote no line"; exit 1; }
# The six requests for something no share allows (§ 3: delete, copy, lock
# and so on). The door answered them 405 and said nothing about it, so an
# administrator could not see that a partner's server kept trying.
test "$(grep -Eac 'ocm.dav_rejected.*method_not_allowed' "$WORK/server.log")" = 6 \
  || { echo "a refused method at the door wrote no line"; exit 1; }
echo "   ok: the door let a partner's server into its share and nowhere else"

echo "── 84b each organization of this server has its own budget at a neighbour's door"
# Organizations of one server reach each other through its own listener,
# so they all arrive from one address. Counted by address they were ONE
# caller: what B sent to A was taken from L's budget too, and one member
# could shut A's door to every neighbour. B now asks A to describe itself
# until A says no (300 a minute per caller), and L, who has asked nothing
# yet, is still answered; so is a caller from outside, here this script.
B_ADMIN=$(token_of b.test owner 'OwnerPasswordB1!')
ORG_L=$(db_sql -c "SELECT id FROM auth.tenants WHERE slug = 'tenant-l'")
B_PARTNER_A=$(db_sql -c "SELECT id FROM ocm.partners WHERE tenant_id = '$TENANT_B' AND status <> 'removed'")
test -n "$B_ADMIN" && test -n "$ORG_L" && test -n "$B_PARTNER_A"
b_checks_a() { curl -sf -X POST "$BASE/api/admin/tenant/partners/$B_PARTNER_A/check" -H "Host: b.test" \
  -H "Authorization: Bearer $B_ADMIN" | jq -r '.last_error // "ok"'; }
test "$(b_checks_a)" = ok
SHUT=
for _ in $(seq 1 700); do
  # `not_ocm` is what the list keeps when the partner answered with a
  # refusal; the audit line below says that it was the budget.
  case "$(b_checks_a)" in
    ok) ;;
    not_ocm) SHUT=1; break ;;
    *) echo "B's check of A failed for another reason"; exit 1 ;;
  esac
done
test -n "$SHUT" || { echo "B never used up its budget at A's door"; exit 1; }
# L approves A as a partner, which asks A the same question B was just
# refused; and A's description is still there for an outside caller.
test "$(l_adds_a)" = 201 || { echo "B's calls used up L's budget at A's door"; exit 1; }
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: a.test' "$BASE/.well-known/ocm")" = 200
# B itself is still refused: it was B's budget that ran out, not a pause.
test "$(b_checks_a)" = not_ocm
grep -Eaq "ocm.rate_limited.*org:$TENANT_B" "$WORK/server.log" || { echo "missing audit line: ocm.rate_limited for B"; exit 1; }
if grep -Ea 'ocm.rate_limited' "$WORK/server.log" | grep -Eaqv "org:$TENANT_B"; then
  echo "someone other than B was refused at a partner door"; exit 1
fi
grep -Eaq "tenancy.partner_check_failed.*unexpected_status.*$B_PARTNER_A" "$WORK/server.log" || { echo "missing audit line: tenancy.partner_check_failed"; exit 1; }
grep -Eaq 'ocm.invite_rejected.*rate_limited' "$WORK/server.log" || { echo "missing audit line: ocm.invite_rejected rate_limited"; exit 1; }
echo "   ok: B ran out of its own budget at A's door; L and an outside caller were still answered"

echo "── 84c the key that seals partners' secrets is never replaced once something is sealed"
# B holds secrets A gave it, sealed with the key in the storage directory.
# That directory is not always kept (a container without a volume, a
# database restored elsewhere). The server used to make itself a new key
# and start cleanly, and every share received so far was unusable from
# then on with the old key gone. Without the key it now refuses to start,
# names the key it wants, and makes nothing.
OCM_ON=(OXICLOUD_ENABLE_OCM=true OXICLOUD_BASE_URL="http://platform.test:$PORT"
        OXICLOUD_OCM_INTERNAL_HOSTS="00000000-0000-4000-8000-000000000001=http://platform.test:$PORT")
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
# (The other settings it refuses to start without: a public address that
# somebody chose, and one that is https unless the operator named it.)
MUST_REFUSE=1 SERVER_LOG="$WORK/refused.log" start_server OXICLOUD_ENABLE_OCM=true
grep -aq 'OXICLOUD_ENABLE_OCM needs OXICLOUD_BASE_URL: ' "$WORK/refused.log"
MUST_REFUSE=1 SERVER_LOG="$WORK/refused.log" start_server OXICLOUD_ENABLE_OCM=true OXICLOUD_BASE_URL="http://platform.test:$PORT"
grep -aq 'OXICLOUD_ENABLE_OCM needs OXICLOUD_BASE_URL to be https://' "$WORK/refused.log"
KEY_FP=$(grep -a "a key for partners' share secrets was created" "$WORK/server.log" \
          | sed -E 's/\x1b\[[0-9;]*m//g; s/.*fingerprint=([0-9a-f:]+).*/\1/')
test -n "$KEY_FP"
mv "$WORK/storage/.ocm_key" "$WORK/ocm_key.kept"
MUST_REFUSE=1 SERVER_LOG="$WORK/refused.log" start_server "${OCM_ON[@]}"
grep -aF "key fingerprint $KEY_FP" "$WORK/refused.log" | grep -aq 'OXICLOUD_OCM_SECRET_KEY' \
  || { echo "the refusal does not name the missing key"; tail -5 "$WORK/refused.log"; exit 1; }
test ! -e "$WORK/storage/.ocm_key" || { echo "a new key was made over sealed secrets"; exit 1; }
# With another key set by hand the server starts, and says at once, at
# error level, that what is stored was sealed with a key it does not have.
start_server "${OCM_ON[@]}" OXICLOUD_OCM_SECRET_KEY="$(head -c 32 /dev/zero | base64)"
grep -Ea 'ERROR.*ocm.secret_unreadable.*other_key' "$WORK/server.log" | grep -aqF "$KEY_FP" \
  || { echo "a start with another key was not loud"; exit 1; }
test ! -e "$WORK/storage/.ocm_key"
# So does a member who opens such a share: a plain failure for Bo, never
# a request to the partner without a secret, and a line that names the
# share.
B_SHARE=$(db_sql -c "SELECT id FROM ocm.received_shares WHERE tenant_id = '$TENANT_B' AND name = 'partner-report.txt'")
test -n "$B_SHARE"
bo_opens() { curl -s -o /dev/null -w '%{http_code}' "$BASE/api/partner-shares/$B_SHARE/items" -H 'Host: b.test' \
  -H "Authorization: Bearer $(token_of b.test ps-bo 'PartnerBoPassB1!')"; }
test "$(bo_opens)" = 500
grep -Ea 'ERROR.*ocm.secret_unreadable' "$WORK/server.log" | grep -aqF "$B_SHARE" \
  || { echo "opening a share sealed with another key was not logged with the share"; exit 1; }
# The key put back: a quiet start, and the rig is as it was for whatever
# comes next (its own key, fresh budgets).
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
UNREADABLE=$(grep -ac 'ocm.secret_unreadable' "$WORK/server.log")
mv "$WORK/ocm_key.kept" "$WORK/storage/.ocm_key"
# (And the forged offer that never proved itself, step 83's `forged-3`,
# has now had its time: the housekeeping's first round, at the start,
# gives it up. Its time counts from its arrival or from B's last change
# of the partner, whichever is later, so both are an hour ago.)
db_sql -c "UPDATE ocm.received_shares SET created_at = now() - interval '1 hour'
            WHERE tenant_id = '$TENANT_B' AND provider_id = 'forged-3'" >/dev/null
db_sql -c "UPDATE ocm.partners SET updated_at = now() - interval '1 hour' WHERE id = '$B_PARTNER_A'" >/dev/null
FORGED=$(db_sql -c "SELECT id FROM ocm.received_shares WHERE tenant_id = '$TENANT_B' AND provider_id = 'forged-3'")
test -n "$FORGED"
start_server "${OCM_ON[@]}"
# The old key opens what it sealed: Bo's request reaches A again, who has
# ended the partnership since (step 84) and says no.
test "$(bo_opens)" = 403
test "$(grep -ac 'ocm.secret_unreadable' "$WORK/server.log")" = "$UNREADABLE" \
  || { echo "with the right key back stored secrets still could not be opened"; exit 1; }
test "$(grep -ac "a key for partners' share secrets was created" "$WORK/server.log")" = 1
# Somebody offered a share in the name of a real contact and could not
# serve it: worth a line of its own that names the offer and the partner.
# It used to go with nothing but a number in `ocm.housekeeping`.
for _ in $(seq 1 60); do
  db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE id = '$FORGED'" | grep -qx 0 && break
  sleep 0.5
done
db_sql -c "SELECT count(*) FROM ocm.received_shares WHERE id = '$FORGED'" | grep -qx 0 \
  || { echo "an offer that never proved itself was kept"; exit 1; }
sleep 1
grep -Ea 'ocm.share_rejected.*not_served_by_partner' "$WORK/server.log" | grep -aF "$FORGED" | grep -acF "$B_PARTNER_A" | grep -qx 1 \
  || { echo "an offer that never proved itself went without a line of its own"; exit 1; }
echo "   ok: no key, no start; another key, a loud start; the old key was never replaced"

echo "── 84d under a base path the partner addresses move along"
# The whole application answers below the prefix and nowhere else, so
# that is where an organization's description is (a proxy sends the
# request for it at the root of the host there), what it names, and
# where its neighbours on this server look for it.
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
SERVER_PREFIX=/cloud start_server "${OCM_ON[@]}" OXICLOUD_BASE_PATH=/cloud OXICLOUD_BASE_URL="http://platform.test:$PORT/cloud"
test "$(curl -sf -H 'Host: a.test' "$BASE/cloud/.well-known/ocm" | jq -r '.endPoint + " " + .resourceTypes[0].protocols.webdav')" \
  = "http://a.test:$PORT/cloud/ocm /cloud/ocm/dav/"
test "$(curl -s -o /dev/null -w '%{http_code}' -H 'Host: a.test' "$BASE/.well-known/ocm")" = 404
test "$(BASE="$BASE/cloud" b_checks_a)" = ok
db_sql -c "SELECT end_point_path FROM ocm.partners WHERE tenant_id = '$TENANT_B' AND host = 'a.test:$PORT'" | grep -qx /cloud/ocm
echo "   ok: described, found and called below the prefix"

echo "── 73 served under a base path"
kill $SERVER_PID; wait $SERVER_PID 2>/dev/null || true
SERVER_PREFIX=/cloud start_server OXICLOUD_BASE_PATH=/cloud
hurl --test "${VARS[@]}" --variable "cloud_url=$BASE/cloud" 73_base_path.hurl
for needle in 'authz.*PUT /api/admin/settings/oidc' 'authz.*scope_not_granted.*files'; do
  grep -Eq "$needle" "$WORK/server.log" || { echo "missing audit line: $needle"; exit 1; }
done

echo "── server log: no panics, no blob access without a tenant"
# (`! grep` would never fail the script: `set -e` ignores a negated command.)
if grep -E "panicked|blob_access_without_tenant" "$WORK/server.log"; then exit 1; fi
echo "PASS: multi-tenant gate scenarios"
