-- M4, last part: Office editors (Collabora Online, ONLYOFFICE).
-- Design: docs/architecture/office-editors.md.
--
-- Two new tenant-scoped tables and one function. No existing row changes.

-- ── Which editor holds which file open ──────────────────────────────────
-- One row per file, whoever edits it: an editor takes ONE lock for all the
-- people in a document. It lived in process memory before, so a restart
-- dropped it and two editors could each believe they held the file.
CREATE TABLE storage.editor_locks (
    file_id      uuid        NOT NULL PRIMARY KEY,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    -- The editor's own opaque value, given back to it on a conflict.
    lock_id      text        NOT NULL,
    -- The editor profile (server configuration) that took it. A second
    -- editor cannot take, renew or release it.
    editor       text        NOT NULL,
    -- Who opened the document first. A record, not a relationship: the
    -- lock belongs to the editor and outlives that person's own session.
    user_id      uuid        NOT NULL,
    acquired_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    refreshed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Judged on read. A row past this no longer binds anyone, and is kept
    -- so the editor that let it run out can still finish its save.
    expires_at   timestamptz NOT NULL,
    CONSTRAINT editor_locks_lock_id_check
        CHECK (char_length(lock_id) BETWEEN 1 AND 1024),
    CONSTRAINT editor_locks_file_fkey FOREIGN KEY (file_id, tenant_id)
        REFERENCES storage.files (id, tenant_id) ON DELETE CASCADE
);

COMMENT ON TABLE storage.editor_locks IS
    'The Office editor that has a file open (WOPI lock). While one is '
    'live, no other door may replace the file''s content.';

-- The sweep that removes rows left by an editor that never came back.
CREATE INDEX editor_locks_expires_at_idx ON storage.editor_locks (expires_at);

ALTER TABLE storage.editor_locks ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.editor_locks
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- The lock that binds a file now, or NULL.
--
-- A function, and VOLATILE, on purpose. The one statement that replaces a
-- file's content calls it AFTER locking the file's row. That statement may
-- have waited for the row while an editor was taking its lock, and its own
-- snapshot predates that lock; each query inside a volatile function gets
-- a fresh snapshot (READ COMMITTED), so the new lock is seen.
CREATE FUNCTION storage.live_editor_lock(p_file_id uuid)
RETURNS text
LANGUAGE plpgsql
VOLATILE
AS $$
DECLARE
    held text;
BEGIN
    SELECT l.lock_id INTO held
      FROM storage.editor_locks l
     WHERE l.file_id = p_file_id
       AND l.expires_at > clock_timestamp();
    RETURN held;
END;
$$;

COMMENT ON FUNCTION storage.live_editor_lock(uuid) IS
    'The lock id of the Office editor holding this file open, or NULL.';

-- ── Which editors an organization uses ─────────────────────────────────
-- No row = the mode's default: on with every editor the operator set up on
-- a server for one organization, off on a server shared by several.
CREATE TABLE storage.tenant_office_settings (
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    PRIMARY KEY REFERENCES auth.tenants(id),
    enabled         boolean     NOT NULL,
    -- Editor profile ids. NULL = every editor the operator set up, also
    -- ones added later.
    allowed_editors text[],
    -- NULL = the first allowed one, in the operator's order.
    default_editor  text,
    -- What "New document" makes: OpenDocument or Microsoft files.
    new_documents   text        NOT NULL DEFAULT 'opendocument',
    -- The administrator who last changed it. A record, not a relationship.
    updated_by      uuid,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT tenant_office_settings_new_documents_check
        CHECK (new_documents IN ('opendocument', 'microsoft'))
);

COMMENT ON TABLE storage.tenant_office_settings IS
    'Whether a tenant uses Office editing, which of the server''s editors '
    'it allows, and which one opens documents by default.';

ALTER TABLE storage.tenant_office_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_office_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
