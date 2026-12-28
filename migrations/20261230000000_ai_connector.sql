-- AI connector: AI apps reading a person's files over MCP.
-- Design: docs/architecture/ai-connector.md.
--
-- Four new tenant-scoped tables. No existing row changes.
--
-- Every secret here is stored as its SHA-256 only. They are 256 random
-- bits, not passwords, so a slow hash would protect nothing and would be
-- paid on every call of an AI app.

-- ── What a person has connected ────────────────────────────────────────
-- One row per AI app a person signed in from, and per connection key they
-- made. Disconnecting deletes the row and, with it, every token.
CREATE TABLE auth.ai_connections (
    id           uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    user_id      uuid        NOT NULL,
    -- 'app': signed in through the consent page. 'key': a key the person
    -- copied into an app themselves.
    kind         text        NOT NULL CHECK (kind IN ('app', 'key')),
    -- What the app calls itself, or what the person called the key.
    name         text        NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    -- The app's OAuth client id. An app's own claim; shown, never trusted.
    client_id    text        CHECK (char_length(client_id) <= 2048),
    -- Where the app takes its answers: the host of its redirect address,
    -- or 'localhost' for an app on the person's computer. This one is
    -- checked: the sign-in code went there and nowhere else.
    app_host     text        CHECK (char_length(app_host) <= 253),
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    -- A key can be made to end. An app's connection ends by disuse.
    expires_at   timestamptz,
    CONSTRAINT ai_connections_shape_check CHECK (
        (kind = 'app' AND client_id IS NOT NULL AND app_host IS NOT NULL)
     OR (kind = 'key' AND client_id IS NULL AND app_host IS NULL)),
    CONSTRAINT ai_connections_id_tenant_key UNIQUE (id, tenant_id),
    CONSTRAINT ai_connections_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE auth.ai_connections IS
    'AI apps and connection keys that may read a person''s files over MCP.';

CREATE INDEX ai_connections_user_idx ON auth.ai_connections (user_id, created_at DESC);

ALTER TABLE auth.ai_connections ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.ai_connections
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── The secrets that open a connection ─────────────────────────────────
CREATE TABLE auth.ai_connection_tokens (
    token_hash    bytea       NOT NULL PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    tenant_id     uuid        NOT NULL DEFAULT auth.current_tenant_id()
                  REFERENCES auth.tenants(id),
    connection_id uuid        NOT NULL,
    -- 'key' and 'access' open the door; 'refresh' only gets the next pair.
    kind          text        NOT NULL CHECK (kind IN ('key', 'access', 'refresh')),
    created_at    timestamptz NOT NULL DEFAULT now(),
    -- NULL for a key: it ends with its connection.
    expires_at    timestamptz,
    -- A refresh token works once. It is kept for a while after, so that a
    -- second use, the sign of a stolen token, is recognised.
    used_at       timestamptz,
    CONSTRAINT ai_connection_tokens_connection_fkey FOREIGN KEY (connection_id, tenant_id)
        REFERENCES auth.ai_connections (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE auth.ai_connection_tokens IS
    'SHA-256 of the tokens and keys of AI connections. Good for /mcp only.';

CREATE INDEX ai_connection_tokens_connection_idx ON auth.ai_connection_tokens (connection_id);
CREATE INDEX ai_connection_tokens_expires_at_idx ON auth.ai_connection_tokens (expires_at);

ALTER TABLE auth.ai_connection_tokens ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.ai_connection_tokens
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── The code between "Allow" and the app's first token ─────────────────
-- Lives for a minute, works once. The row is kept until it would have run
-- out, so a second use is recognised and ends what the first one started.
CREATE TABLE auth.ai_sign_in_codes (
    code_hash      bytea       NOT NULL PRIMARY KEY CHECK (octet_length(code_hash) = 32),
    tenant_id      uuid        NOT NULL DEFAULT auth.current_tenant_id()
                   REFERENCES auth.tenants(id),
    user_id        uuid        NOT NULL,
    client_id      text        NOT NULL,
    client_name    text        NOT NULL,
    app_host       text        NOT NULL,
    -- As the app sent it; the exchange must repeat it exactly.
    redirect_uri   text        NOT NULL,
    -- PKCE, S256: base64url(SHA-256(verifier)).
    code_challenge text        NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    expires_at     timestamptz NOT NULL,
    used_at        timestamptz,
    connection_id  uuid,
    CONSTRAINT ai_sign_in_codes_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT ai_sign_in_codes_connection_fkey FOREIGN KEY (connection_id, tenant_id)
        REFERENCES auth.ai_connections (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE auth.ai_sign_in_codes IS
    'One-time codes an AI app exchanges for its first tokens (OAuth 2.1).';

CREATE INDEX ai_sign_in_codes_expires_at_idx ON auth.ai_sign_in_codes (expires_at);
CREATE INDEX ai_sign_in_codes_connection_idx ON auth.ai_sign_in_codes (connection_id)
    WHERE connection_id IS NOT NULL;

ALTER TABLE auth.ai_sign_in_codes ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.ai_sign_in_codes
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── What an organization allows ────────────────────────────────────────
-- No row = off, in both server modes: what is read through the connector
-- leaves the server for an AI service the person picked.
CREATE TABLE storage.tenant_ai_connector_settings (
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    PRIMARY KEY REFERENCES auth.tenants(id),
    enabled         boolean     NOT NULL,
    -- Whether people may make connection keys. Off also stops the ones
    -- they have.
    personal_keys   boolean     NOT NULL,
    -- Files data protection keeps inside: 'block' keeps them from AI apps
    -- too, 'allow' is for organizations that run their own AI.
    protected_files text        NOT NULL CHECK (protected_files IN ('block', 'allow')),
    -- 'follow': an AI app must satisfy the network rules for the web app
    -- and for sync clients. 'anywhere': it need not (Claude and ChatGPT
    -- call from their own data centres).
    network         text        NOT NULL CHECK (network IN ('follow', 'anywhere')),
    -- Hosts of the apps people may connect ('localhost' = apps on their
    -- own computer). Empty = any.
    allowed_apps    text[]      NOT NULL DEFAULT '{}',
    -- The administrator who last changed it. A record, not a relationship.
    updated_by      uuid,
    updated_at      timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE storage.tenant_ai_connector_settings IS
    'Whether AI apps may read a tenant''s files over MCP, and which ones.';

ALTER TABLE storage.tenant_ai_connector_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_ai_connector_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
