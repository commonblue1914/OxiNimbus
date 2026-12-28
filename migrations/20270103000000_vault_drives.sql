-- Vaults: drives whose files are encrypted in the browser before they
-- are sent. Design: docs/architecture/vault-drives.md.
--
-- Four new tenant-scoped tables, one changed trigger function and two
-- widened CHECK constraints. No existing row changes.
--
-- A vault is an ordinary row in `storage.drives` with
-- `protection = 'client_encrypted'` (20270101000000). Its folders and
-- files are ordinary rows in `storage.folders` and `storage.files`, so
-- quotas, usage counters, blob reference counts and tree etags keep
-- working unchanged. What differs:
--
--   * `name` holds the row's own id, never a name a person typed;
--   * a file's blob is ciphertext, and its type is always
--     `application/octet-stream`;
--   * the real name, type, size and date are in `enc_meta`, an
--     AES-256-GCM box only a browser holding the vault's key can open.
--
-- The server can open nothing stored here.

-- ── One row per vault ──────────────────────────────────────────────────
CREATE TABLE storage.vault_drives (
    drive_id     uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    -- Which layout and algorithms the browser used. Unknown numbers are
    -- refused by the server and by the browser, never guessed at.
    format       smallint    NOT NULL CHECK (format = 1),
    -- Which vault key new items are written under. 1 until a key is
    -- replaced (shared vaults, after a member leaves).
    key_version  integer     NOT NULL DEFAULT 1 CHECK (key_version >= 1),
    -- The vault's own name, encrypted.
    enc_meta     bytea       NOT NULL
                 CHECK (octet_length(enc_meta) BETWEEN 29 AND 4096),
    created_by   uuid,
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_drives_pkey PRIMARY KEY (drive_id),
    CONSTRAINT vault_drives_drive_tenant_key UNIQUE (drive_id, tenant_id),
    CONSTRAINT vault_drives_drive_fkey FOREIGN KEY (drive_id, tenant_id)
        REFERENCES storage.drives (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT vault_drives_created_by_fkey FOREIGN KEY (created_by, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE SET NULL (created_by)
);

COMMENT ON TABLE storage.vault_drives IS
    'Drives whose content is encrypted in the browser: format, key version and the encrypted name.';

ALTER TABLE storage.vault_drives ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.vault_drives
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── The vault key, wrapped once per person who may open the vault ──────
CREATE TABLE storage.vault_drive_key_wraps (
    drive_id     uuid        NOT NULL,
    user_id      uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    key_version  integer     NOT NULL CHECK (key_version >= 1),
    -- Version byte, an X25519 public key (32), an ML-KEM ciphertext and
    -- the AES-256-GCM box of the 32-byte vault key (60). The ciphertext
    -- is 1568 bytes for a receiver with an ML-KEM-1024 key set and 1088
    -- for one with an ML-KEM-768 key set (see the end of this file).
    wrap         bytea       NOT NULL CHECK (octet_length(wrap) IN (1181, 1661)),
    -- Ed25519 signature of the person who made the wrap, so the receiver
    -- can tell who handed them the key.
    signature    bytea       NOT NULL CHECK (octet_length(signature) = 64),
    wrapped_by   uuid        NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_drive_key_wraps_pkey PRIMARY KEY (drive_id, user_id, key_version),
    CONSTRAINT vault_drive_key_wraps_drive_fkey FOREIGN KEY (drive_id, tenant_id)
        REFERENCES storage.vault_drives (drive_id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT vault_drive_key_wraps_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX vault_drive_key_wraps_user_idx
    ON storage.vault_drive_key_wraps (user_id);

COMMENT ON TABLE storage.vault_drive_key_wraps IS
    'A vault''s key wrapped to one person''s public key in the browser. Opaque to the server.';

ALTER TABLE storage.vault_drive_key_wraps ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.vault_drive_key_wraps
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Encrypted name and details of each folder and file in a vault ──────
CREATE TABLE storage.vault_folders (
    folder_id    uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    key_version  integer     NOT NULL CHECK (key_version >= 1),
    enc_meta     bytea       NOT NULL
                 CHECK (octet_length(enc_meta) BETWEEN 29 AND 4096),
    CONSTRAINT vault_folders_pkey PRIMARY KEY (folder_id),
    CONSTRAINT vault_folders_folder_fkey FOREIGN KEY (folder_id, tenant_id)
        REFERENCES storage.folders (id, tenant_id) ON DELETE CASCADE
);

CREATE TABLE storage.vault_files (
    file_id      uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    key_version  integer     NOT NULL CHECK (key_version >= 1),
    enc_meta     bytea       NOT NULL
                 CHECK (octet_length(enc_meta) BETWEEN 29 AND 4096),
    CONSTRAINT vault_files_pkey PRIMARY KEY (file_id),
    CONSTRAINT vault_files_file_fkey FOREIGN KEY (file_id, tenant_id)
        REFERENCES storage.files (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE storage.vault_folders IS
    'Encrypted name of a folder inside a vault. Opaque to the server.';
COMMENT ON TABLE storage.vault_files IS
    'Encrypted name, type, size and date of a file inside a vault. Opaque to the server.';

ALTER TABLE storage.vault_folders ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.vault_folders
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

ALTER TABLE storage.vault_files ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.vault_files
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Nothing in a vault is queued for the search index ──────────────────
-- A vault file's name is its id and its bytes are ciphertext: indexing
-- either is wasted work, and the index must never come to hold a row for
-- a drive it cannot describe. Same functions as 20261217000000, with one
-- more condition on the rows that would be queued as 'upsert'. A 'delete'
-- for a file that was never indexed is a no-op, so that arm is unchanged.
CREATE OR REPLACE FUNCTION storage.enqueue_search_from_files_stmt()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
        SELECT c.id, 'upsert', c.tenant_id
          FROM changed_rows c
         WHERE NOT c.is_trashed
           AND NOT EXISTS (SELECT 1 FROM storage.drives d
                            WHERE d.id = c.drive_id AND d.protection <> 'plain');
    ELSE
        INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
        SELECT id, 'delete', tenant_id FROM changed_rows;
    END IF;

    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION storage.enqueue_search_from_files_stmt_upd()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO storage.search_index_dirty (file_id, op, tenant_id)
    SELECT n.id,
           CASE WHEN n.is_trashed THEN 'delete' ELSE 'upsert' END,
           n.tenant_id
      FROM old_rows o
      JOIN new_rows n USING (id)
     WHERE (o.name, o.blob_hash, o.is_trashed)
           IS DISTINCT FROM
           (n.name, n.blob_hash, n.is_trashed)
       AND (n.is_trashed
            OR NOT EXISTS (SELECT 1 FROM storage.drives d
                            WHERE d.id = n.drive_id AND d.protection <> 'plain'));

    RETURN NULL;
END;
$$;

-- ── Key sets with ML-KEM-1024 ──────────────────────────────────────────
-- New key sets use X25519 with ML-KEM-1024 (format 2), the level of the
-- CNSA 2.0 suite; format 1 (ML-KEM-768, 20270102000000) stays valid so a
-- key set made under it keeps opening. Only the two constraints change:
-- a CHECK swap validates existing rows against the wider rule, which
-- they pass by construction, and `auth.vault_keys` holds one small row
-- per person, so this is a short scan at any size.
ALTER TABLE auth.vault_keys
    DROP CONSTRAINT vault_keys_format_check,
    DROP CONSTRAINT vault_keys_kem_public_check,
    ADD CONSTRAINT vault_keys_format_check CHECK (format IN (1, 2)),
    ADD CONSTRAINT vault_keys_kem_public_check CHECK (
        (format = 1 AND octet_length(kem_public) = 1216)
        OR (format = 2 AND octet_length(kem_public) = 1600)
    );

COMMENT ON COLUMN auth.vault_keys.kem_public IS
    'X25519 public key (32 bytes) then ML-KEM: 1184 bytes (format 1, ML-KEM-768) or 1568 (format 2, ML-KEM-1024).';
