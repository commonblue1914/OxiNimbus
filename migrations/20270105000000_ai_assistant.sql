-- The built-in AI assistant: a chat in the web app that answers from the
-- files the person asking can read, using a language model the
-- organization's administrator points it at.
-- Design: docs/architecture/ai-assistant.md.
--
-- One new tenant-scoped table. No existing row changes. Nothing a person
-- asks, and nothing the model answers, is stored.

-- ── What an organization chose ─────────────────────────────────────────
-- No row = off: what the assistant reads goes to the model at `base_url`.
CREATE TABLE storage.tenant_ai_assistant_settings (
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    PRIMARY KEY REFERENCES auth.tenants(id),
    enabled         boolean     NOT NULL,
    -- How the model is spoken to, not who makes it. 'openai': the chat
    -- completions exchange that nearly every server offers (Ollama,
    -- LM Studio, llama.cpp, vLLM, OpenAI and many hosted services).
    -- 'anthropic': the Messages exchange (Claude).
    api_style       text        NOT NULL CHECK (api_style IN ('openai', 'anthropic')),
    -- Where it is, as the administrator typed it, without a trailing '/'.
    base_url        text        NOT NULL CHECK (char_length(base_url) <= 2048),
    -- The model's name at that address.
    model           text        NOT NULL CHECK (char_length(model) <= 200),
    -- The key for that address, sealed with a key made from the server's
    -- secret and bound to this organization. NULL: none is sent (a model
    -- on the organization's own network usually wants none). Never read
    -- back out by any API.
    api_key_sealed  bytea,
    -- Files data protection keeps inside, and drives that forbid sharing
    -- outside: 'block' keeps them from the model too, 'allow' is for an
    -- organization whose model runs on its own machines.
    protected_files text        NOT NULL CHECK (protected_files IN ('block', 'allow')),
    -- The administrator who last changed it. A record, not a relationship.
    updated_by      uuid,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    -- Switched on, it has to say where the model is.
    CONSTRAINT tenant_ai_assistant_settings_complete_check
        CHECK (NOT enabled OR (base_url <> '' AND model <> ''))
);

COMMENT ON TABLE storage.tenant_ai_assistant_settings IS
    'Whether a tenant has the built-in AI assistant, and which language model answers for it.';

ALTER TABLE storage.tenant_ai_assistant_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_ai_assistant_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
