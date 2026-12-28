-- =============================================================
-- storage.drives.protection — who can read a drive's content
-- =============================================================
-- First step of client-encrypted drives ("vaults"): docs/plan/vault-e2ee.md
-- and docs/plan/vault-p0-acceptance.md. This migration only records the
-- property and keeps protected drives out of SQL-level enumeration; no
-- request can create a protected drive yet, and no encryption exists.
--
--   plain             the server can read the content (every drive today)
--   client_encrypted  the content is encrypted by the client; the server
--                     holds only ciphertext
--
-- Why a column and not a key in `policies`: the policy bag is editable
-- (PATCH /api/drives/{id}/policies), inherits per-kind defaults and
-- deliberately preserves unknown keys. The protection of a drive's content
-- must not be something a policy update, a default or an older binary can
-- change. It is fixed when the drive is created.
--
-- The column is not added to the `storage.drives_effective` view on
-- purpose. That view is `SELECT d.*` frozen at creation; replacing it would
-- reset its options, and multi-tenant mode depends on
-- `security_invoker = true` there (20261206000000_tenants.sql). Readers
-- take `protection` from `storage.drives` directly.
--
-- Rollback note: once a `client_encrypted` row exists, do not drop this
-- column or run an older binary against the database — that binary would
-- treat ciphertext as readable content.
-- =============================================================

ALTER TABLE storage.drives
    ADD COLUMN IF NOT EXISTS protection TEXT NOT NULL DEFAULT 'plain';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'drives_protection_check'
           AND conrelid = 'storage.drives'::regclass
    ) THEN
        ALTER TABLE storage.drives
            ADD CONSTRAINT drives_protection_check
            CHECK (protection IN ('plain', 'client_encrypted'));
    END IF;
END
$$;

COMMENT ON COLUMN storage.drives.protection IS
    'plain = server-readable content; client_encrypted = ciphertext only. '
    'Fixed at creation. Not part of the policy bag.';

-- A protected drive stays out of every "which drives does this caller see"
-- enumeration built on this function (the delta/dedup entitlement checks in
-- the blob read repository, the recent-changes feed). Those paths hand out
-- or match content by hash, which is meaningless — and for dedup probes
-- harmful — on ciphertext. Per-resource access goes through the
-- authorization engine, which applies the same rule.
CREATE OR REPLACE FUNCTION storage.caller_accessible_drives(
    p_caller_id   uuid,
    p_policy_flag text DEFAULT NULL
) RETURNS TABLE (drive_id uuid)
LANGUAGE sql STABLE AS $$
    SELECT d.id
      FROM storage.drives_effective d
     WHERE EXISTS (
             SELECT 1 FROM storage.role_grants g
              WHERE g.resource_type = 'drive'
                AND g.resource_id   = d.id
                AND ( (g.subject_type = 'user'  AND g.subject_id = p_caller_id)
                   OR (g.subject_type = 'group' AND g.subject_id IN
                           (SELECT storage.caller_group_ids(p_caller_id))) )
                AND (g.expires_at IS NULL OR g.expires_at > NOW())
           )
       AND (
            p_policy_flag IS NULL
         OR (d.effective_policies->>p_policy_flag)::boolean = true
       )
       AND EXISTS (
             SELECT 1 FROM storage.drives p
              WHERE p.id = d.id AND p.protection = 'plain'
           );
$$;
