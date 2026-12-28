-- Shared vaults: more than one person holds a vault's key.
--
-- A member is a drive grant AND a copy of the vault key wrapped to that
-- person's public key (`storage.vault_drive_key_wraps`, there since
-- 20270103000000). This file adds what sharing needs on top:
--
--   * `vault_drives.rotation_due`: somebody who held the key no longer
--     should. An owner's browser makes a new key (the server cannot);
--   * `vault_drive_key_history`: each replaced key, sealed under the key
--     that replaced it, so a member who holds the newest key can still
--     open what was written before. A removed member never gets a newer
--     key, so nothing written after they left opens for them;
--   * `auth.vault_key_pins`: which public key a person has seen for
--     another person, signed by the one who saw it, so a swapped key is
--     noticed on the next use.
--
-- Cost: one metadata-only ADD COLUMN with a constant default on a small
-- table (PG 11+ does not rewrite), two new empty tables, one row trigger
-- on a table with a few rows per vault. Nothing scans `storage.files`.
-- Design: docs/architecture/vault-sharing.md.

ALTER TABLE storage.vault_drives
    ADD COLUMN rotation_due boolean NOT NULL DEFAULT false;

COMMENT ON COLUMN storage.vault_drives.rotation_due IS
    'A person who held this vault''s key lost access. An owner''s browser must replace the key.';

CREATE TABLE storage.vault_drive_key_history (
    drive_id     uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    -- The version of the key inside the box. It is sealed under the key
    -- of version `key_version + 1`.
    key_version  integer     NOT NULL CHECK (key_version >= 1),
    -- Version byte, nonce (12) and the AES-256-GCM box of a 32-byte key.
    box          bytea       NOT NULL CHECK (octet_length(box) = 61),
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_drive_key_history_pkey PRIMARY KEY (drive_id, key_version),
    CONSTRAINT vault_drive_key_history_drive_fkey FOREIGN KEY (drive_id, tenant_id)
        REFERENCES storage.vault_drives (drive_id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE storage.vault_drive_key_history IS
    'A vault''s earlier keys, each sealed under the key that replaced it. Opaque to the server.';

ALTER TABLE storage.vault_drive_key_history ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.vault_drive_key_history
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

CREATE TABLE auth.vault_key_pins (
    user_id      uuid        NOT NULL,
    subject_id   uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    -- SHA-256 over the subject's public halves, as the browser computes it.
    key_hash     bytea       NOT NULL CHECK (octet_length(key_hash) = 32),
    -- Ed25519 signature of `user_id` over (user, subject, key_hash). The
    -- server cannot make one, so it cannot plant a pin; it can only lose
    -- one, which the browser shows as a first meeting.
    signature    bytea       NOT NULL CHECK (octet_length(signature) = 64),
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_key_pins_pkey PRIMARY KEY (user_id, subject_id),
    CONSTRAINT vault_key_pins_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT vault_key_pins_subject_fkey FOREIGN KEY (subject_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE auth.vault_key_pins IS
    'The public key one person has seen for another, signed by the one who saw it.';

ALTER TABLE auth.vault_key_pins ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.vault_key_pins
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- A wrap that goes away means its holder may still know the key: the
-- account was deleted (the foreign key removes the row), or a member was
-- taken out. The vault row is told, whoever did the delete, so no code
-- path has to remember. A key replacement deletes the old wraps too and
-- clears the mark as its last step, in the same transaction. When the
-- vault itself is being deleted its row is already gone and the UPDATE
-- finds nothing.
CREATE FUNCTION storage.vault_mark_rotation_due()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    UPDATE storage.vault_drives
       SET rotation_due = true
     WHERE drive_id = OLD.drive_id AND NOT rotation_due;
    RETURN NULL;
END;
$$;

CREATE TRIGGER vault_drive_key_wraps_mark_rotation
    AFTER DELETE ON storage.vault_drive_key_wraps
    FOR EACH ROW EXECUTE FUNCTION storage.vault_mark_rotation_due();
