-- M3 phase C: virus scan of uploads, during the upload.
-- Design: docs/architecture/virus-scanning.md.
--
-- Three new tenant-scoped tables; nothing existing is altered, so the
-- cost at any scale is three CREATE TABLEs.
--
-- ── 1. An organization's scanning switch ──────────────────────────────
--
-- Whether this organization's uploads must pass the server's scanner
-- (`OXICLOUD_ANTIVIRUS_SCANNER`). `enabled` NULL = the mode's default
-- (application::ports::tenant_switch_ports): on for a single-tenant
-- install, as OpenCloud's antivirus service is server-wide; off in
-- multi-tenant mode until the organization's administrator turns it on
-- (PUT /api/admin/tenant/antivirus).
CREATE TABLE storage.tenant_antivirus_settings (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                PRIMARY KEY REFERENCES auth.tenants(id),
    enabled     boolean,
    -- The administrator who last set `enabled`. A record, not a relationship.
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE storage.tenant_antivirus_settings IS
    'Whether a tenant''s uploads must pass the server''s virus scanner. '
    'No row or enabled NULL = the default for the mode.';

ALTER TABLE storage.tenant_antivirus_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_antivirus_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── 2. Quarantined uploads ────────────────────────────────────────────
--
-- An upload the scanner found infected. It was refused (403) and its
-- content never became any file's: the row holds it for the
-- organization's administrators to release (deliver it where it was
-- going, and allow these bytes from then on) or delete.
--
-- A row in state `held` or `releasing` holds ONE reference on the
-- manifest (or legacy blob) `blob_hash` names, exactly like
-- `storage.files.blob_hash`: it is registered as a blob reference source
-- (`QuarantineReferenceSource`), so GC keeps the content while it is
-- held. The application gives the reference back when the row leaves
-- those states; the trigger below gives it back if a held row is deleted
-- outright (a tenant purge).
CREATE TABLE storage.quarantined_uploads (
    id                uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id         uuid        NOT NULL DEFAULT auth.current_tenant_id()
                      REFERENCES auth.tenants(id),
    blob_hash         varchar(64) NOT NULL,
    size              bigint      NOT NULL CHECK (size >= 0),
    file_name         text        NOT NULL,
    content_type      text        NOT NULL,
    -- The door the bytes came in through (`UploadDoor::as_str`).
    door              text        NOT NULL,
    -- The signed-in sender; NULL for an anonymous drop visitor. Records,
    -- not relationships: no foreign keys, so deleting a user keeps the
    -- evidence.
    uploader_id       uuid,
    -- Whose permissions a release delivers with (the uploader, or a drop
    -- link's creator).
    deliver_as        uuid,
    -- Where the content was going: a new file in a folder, a new version
    -- of a file, or nowhere a release can deliver to (an external folder).
    -- A `folder` row with `target_id` NULL named no folder; its release
    -- fails like the upload itself would have.
    target_kind       text        NOT NULL
                      CHECK (target_kind IN ('folder', 'file', 'elsewhere')),
    target_id         uuid,
    threat            text        NOT NULL,
    scanner           text        NOT NULL,
    -- Only the first OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE bytes were scanned.
    partial           boolean     NOT NULL DEFAULT false,
    -- The same content from the same sender to the same place again (a
    -- sync client retrying) counts here instead of adding a row.
    attempts          integer     NOT NULL DEFAULT 1,
    quarantined_at    timestamptz NOT NULL DEFAULT now(),
    last_seen_at      timestamptz NOT NULL DEFAULT now(),
    state             text        NOT NULL DEFAULT 'held'
                      CHECK (state IN ('held', 'releasing', 'released', 'deleted')),
    decided_by        uuid,
    decided_at        timestamptz,
    released_file_id  uuid
);

-- The administrators' list: newest first, optionally one state.
CREATE INDEX idx_quarantined_uploads_list
    ON storage.quarantined_uploads (tenant_id, quarantined_at DESC, id DESC);
-- The upload gate's allow list (a released hash passes) and the repeat
-- lookup (same hash held again), per tenant.
CREATE INDEX idx_quarantined_uploads_hash
    ON storage.quarantined_uploads (tenant_id, blob_hash, state);
-- Reference-registry lookups (GC reap predicate, consistency recompute)
-- name the hash alone.
CREATE INDEX idx_quarantined_uploads_held_hash
    ON storage.quarantined_uploads (blob_hash)
    WHERE state IN ('held', 'releasing');

-- The tenant-qualified, manifest-first decrement `storage.decrement_blob_ref`
-- does for a deleted file row, callable for any (hash, tenant).
CREATE FUNCTION storage.decrement_blob_ref_for(p_hash text, p_tenant uuid)
RETURNS void
LANGUAGE plpgsql
AS $function$
BEGIN
    IF EXISTS (
        SELECT 1 FROM storage.chunk_manifests
         WHERE file_hash = p_hash AND tenant_id = p_tenant
    ) THEN
        UPDATE storage.chunk_manifests
           SET ref_count = GREATEST(ref_count - 1, 0)
         WHERE file_hash = p_hash AND tenant_id = p_tenant;
    ELSE
        UPDATE storage.blobs
           SET ref_count   = GREATEST(ref_count - 1, 0),
               orphaned_at = CASE
                                WHEN GREATEST(ref_count - 1, 0) = 0
                                THEN now()
                                ELSE orphaned_at
                             END
         WHERE hash = p_hash AND tenant_id = p_tenant;
    END IF;
END;
$function$;

CREATE FUNCTION storage.quarantined_upload_release_ref()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
BEGIN
    IF OLD.state IN ('held', 'releasing') THEN
        PERFORM storage.decrement_blob_ref_for(OLD.blob_hash, OLD.tenant_id);
    END IF;
    RETURN OLD;
END;
$function$;

CREATE TRIGGER trg_quarantined_uploads_release_ref
    AFTER DELETE ON storage.quarantined_uploads
    FOR EACH ROW EXECUTE FUNCTION storage.quarantined_upload_release_ref();

ALTER TABLE storage.quarantined_uploads ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.quarantined_uploads
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

COMMENT ON TABLE storage.quarantined_uploads IS
    'Uploads the virus scanner refused, held for the tenant''s administrators. '
    'held/releasing rows hold one blob reference each.';

-- ── 3. Content published after a partial scan ─────────────────────────
--
-- Content larger than OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE is published once
-- its first part passed (OpenCloud's `partial` mode). This records that,
-- per content, so administrators can list the files it backs
-- (GET /api/admin/tenant/antivirus/partly-scanned). Holds no reference:
-- a row whose content no file uses any more simply lists nothing.
CREATE TABLE storage.partly_scanned_content (
    tenant_id      uuid        NOT NULL DEFAULT auth.current_tenant_id()
                   REFERENCES auth.tenants(id),
    blob_hash      varchar(64) NOT NULL,
    size           bigint      NOT NULL CHECK (size >= 0),
    scanned_bytes  bigint      NOT NULL CHECK (scanned_bytes >= 0),
    scanner        text        NOT NULL,
    scanned_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, blob_hash)
);

ALTER TABLE storage.partly_scanned_content ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.partly_scanned_content
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
