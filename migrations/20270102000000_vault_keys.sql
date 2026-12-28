-- Vault keys: what each person's browser needs to open end-to-end
-- encrypted drives. Design: docs/architecture/vault-keys.md.
--
-- Two new tenant-scoped tables. No existing row changes.
--
-- The server can open nothing stored here. `wrapped_private` and
-- `wrapped_master` are AES-256-GCM boxes made in the browser; the secrets
-- that open them (a passphrase, a recovery phrase) are never sent. The
-- public halves are public by nature.

-- ── One key set per person ─────────────────────────────────────────────
CREATE TABLE auth.vault_keys (
    user_id         uuid        NOT NULL,
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    -- Which layout and algorithms the browser used. Unknown numbers are
    -- refused by the server and by the browser, never guessed at.
    format          smallint    NOT NULL CHECK (format = 1),
    -- Public half for receiving keys: X25519 (32 bytes) followed by
    -- ML-KEM-768 (1184 bytes).
    kem_public      bytea       NOT NULL CHECK (octet_length(kem_public) = 1216),
    -- Public half for signing: Ed25519.
    sig_public      bytea       NOT NULL CHECK (octet_length(sig_public) = 32),
    -- The signing key's signature over format, owner and both public
    -- halves, so a browser can tell a set that was put together by its
    -- owner from one assembled on the server.
    key_proof       bytea       NOT NULL CHECK (octet_length(key_proof) = 64),
    -- The private halves, wrapped by the person's master key.
    wrapped_private bytea       NOT NULL
                    CHECK (octet_length(wrapped_private) BETWEEN 28 AND 8192),
    -- SHA-256 of a value only an unlocked browser can derive from the
    -- master key. Asked for before a wrap is replaced, so a stolen
    -- session cannot swap in a wrap of its own.
    verifier_hash   bytea       NOT NULL CHECK (octet_length(verifier_hash) = 32),
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_keys_pkey PRIMARY KEY (user_id),
    CONSTRAINT vault_keys_user_tenant_key UNIQUE (user_id, tenant_id),
    CONSTRAINT vault_keys_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE auth.vault_keys IS
    'Each person''s vault key set: public halves in the clear, private halves wrapped in the browser.';

ALTER TABLE auth.vault_keys ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.vault_keys
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── One wrapped copy of the master key per way of unlocking ────────────
CREATE TABLE auth.vault_key_wraps (
    user_id         uuid        NOT NULL,
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    -- 'passphrase': stretched with Argon2id in the browser.
    -- 'recovery': a random 256-bit phrase, which needs no stretching.
    method          text        NOT NULL CHECK (method IN ('passphrase', 'recovery')),
    kdf             text        NOT NULL CHECK (kdf IN ('argon2id', 'hkdf-sha256')),
    -- Argon2id cost, recorded per wrap so a later change of the default
    -- does not lock anybody out. NULL for 'hkdf-sha256'.
    kdf_memory_kib  integer     CHECK (kdf_memory_kib BETWEEN 65536 AND 4194304),
    kdf_iterations  integer     CHECK (kdf_iterations BETWEEN 3 AND 64),
    kdf_parallelism integer     CHECK (kdf_parallelism BETWEEN 1 AND 16),
    salt            bytea       NOT NULL CHECK (octet_length(salt) BETWEEN 16 AND 64),
    -- Nonce (12), the 32-byte master key encrypted, tag (16).
    wrapped_master  bytea       NOT NULL CHECK (octet_length(wrapped_master) = 60),
    created_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT vault_key_wraps_pkey PRIMARY KEY (user_id, method),
    CONSTRAINT vault_key_wraps_keys_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.vault_keys (user_id, tenant_id) ON DELETE CASCADE,
    -- A passphrase is always stretched; a recovery phrase never needs it.
    CONSTRAINT vault_key_wraps_method_kdf_check CHECK (
        (method = 'passphrase' AND kdf = 'argon2id'
            AND kdf_memory_kib IS NOT NULL AND kdf_iterations IS NOT NULL
            AND kdf_parallelism IS NOT NULL)
     OR (method = 'recovery' AND kdf = 'hkdf-sha256'
            AND kdf_memory_kib IS NULL AND kdf_iterations IS NULL
            AND kdf_parallelism IS NULL))
);

COMMENT ON TABLE auth.vault_key_wraps IS
    'A person''s vault master key, wrapped once per unlock method. The server holds no secret that opens a row.';

ALTER TABLE auth.vault_key_wraps ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.vault_key_wraps
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
