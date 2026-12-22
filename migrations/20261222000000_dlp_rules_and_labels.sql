-- M3 phase D: DLP rules and sensitivity labels, per organization.
-- Design: docs/architecture/data-loss-prevention.md.
--
-- Three new tenant-scoped tables and one more arm in
-- `storage.copy_file_satellites`. Nothing existing is altered: the cost at
-- any scale is three CREATE TABLEs and a function replacement.
--
-- ── 1. An organization's DLP policy ───────────────────────────────────
--
-- No row = DLP off (the default in every mode). `policy` holds the
-- labels, the rules and what to do with files DLP cannot read; the
-- application validates it (`domain::entities::dlp`). Every change bumps
-- `version`: a verdict is current only for the version it was made under,
-- so a stale one counts as "not scanned" and refuses, never allows.
--
-- `rescanned_version` / `rescan_cursor` drive the re-scan of the
-- organization's existing files after a change: the content-index worker
-- walks the live files by content hash from the cursor, and records the
-- version once it reached the end.
CREATE TABLE storage.tenant_dlp_policies (
    tenant_id          uuid        NOT NULL DEFAULT auth.current_tenant_id()
                       PRIMARY KEY REFERENCES auth.tenants(id),
    enabled            boolean     NOT NULL DEFAULT false,
    policy             jsonb       NOT NULL,
    version            bigint      NOT NULL DEFAULT 1 CHECK (version > 0),
    rescanned_version  bigint      NOT NULL DEFAULT 0,
    rescan_cursor      varchar(64),
    -- The administrator who last changed it. A record, not a relationship.
    updated_by         uuid,
    updated_at         timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE storage.tenant_dlp_policies IS
    'A tenant''s DLP labels and rules. No row = DLP off. Each change bumps '
    'version; verdicts of an older version count as not scanned.';

ALTER TABLE storage.tenant_dlp_policies ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_dlp_policies
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── 2. What the rules found in a content ──────────────────────────────
--
-- Content-keyed like `storage.blob_extracted_text`, whose text it is
-- computed from: byte-identical files share a verdict. `matches` holds
-- how many times each rule matched, by rule key — NEVER the matched text:
-- this table must not become a second copy of the card numbers it found.
--
--   clean       text was read, no rule matched
--   matched     text was read, at least one rule matched (`label_key`
--               = the most sensitive label those rules apply)
--   unreadable  no text: a format nothing extracts, over the extraction
--               size limit, an empty or failed extraction
--
-- `partial`: the text stopped at the extraction cap, so the end of the
-- content was not checked. The policy treats it like `unreadable`.
CREATE TABLE storage.dlp_content_verdicts (
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    blob_hash       varchar(64) NOT NULL,
    policy_version  bigint      NOT NULL,
    status          text        NOT NULL
                    CHECK (status IN ('clean', 'matched', 'unreadable')),
    label_key       text,
    partial         boolean     NOT NULL DEFAULT false,
    matches         jsonb       NOT NULL DEFAULT '{}'::jsonb,
    scanned_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, blob_hash)
);

-- The administrators' findings list: labelled content, per tenant.
CREATE INDEX idx_dlp_content_verdicts_labelled
    ON storage.dlp_content_verdicts (tenant_id, label_key)
    WHERE label_key IS NOT NULL;

ALTER TABLE storage.dlp_content_verdicts ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.dlp_content_verdicts
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── 3. Labels people put on files ─────────────────────────────────────
--
-- One per file. File-keyed (a label stays when the file is edited, moved,
-- renamed or restored from trash) and copied with the file (arm 6 below).
--
-- `reviewed_blob_hash` is set only by an organization administrator's
-- review: while the file still has exactly that content, the
-- administrator's label decides alone and the automatic verdict is not
-- consulted (a false positive can be cleared). Any edit ends it.
CREATE TABLE storage.file_labels (
    file_id             uuid        NOT NULL PRIMARY KEY,
    tenant_id           uuid        NOT NULL DEFAULT auth.current_tenant_id(),
    label_key           text        NOT NULL,
    reviewed_blob_hash  varchar(64),
    -- Who set it. A record, not a relationship.
    set_by              uuid,
    set_at              timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (file_id, tenant_id)
        REFERENCES storage.files (id, tenant_id) ON DELETE CASCADE
);

-- "Is this label still on any file?" before a policy change removes it,
-- and the findings list.
CREATE INDEX idx_file_labels_tenant_label
    ON storage.file_labels (tenant_id, label_key);

ALTER TABLE storage.file_labels ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.file_labels
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── 4. A copy keeps its label ─────────────────────────────────────────
--
-- `storage.copy_file_satellites` is the one home of what follows a file
-- on copy (`20261019000000_copy_file_satellites.sql`); arm 6 is new, the
-- rest is unchanged from `20261111000000_copy_preserves_content_provenance.sql`.
CREATE OR REPLACE FUNCTION storage.copy_file_satellites(
    p_old_ids UUID[],
    p_new_ids UUID[]
) RETURNS void AS $$
DECLARE
    v_unmatched TEXT[];
BEGIN
    IF p_old_ids IS NULL OR cardinality(p_old_ids) = 0 THEN
        RETURN;
    END IF;

    IF p_new_ids IS NULL OR cardinality(p_old_ids) <> cardinality(p_new_ids) THEN
        RAISE EXCEPTION
            'copy_file_satellites: id arrays must correspond positionally (% old vs % new)',
            cardinality(p_old_ids), COALESCE(cardinality(p_new_ids), 0);
    END IF;

    -- 1. WebDAV dead properties. RFC 4918 §8.8 requires COPY to duplicate
    --    them: properties describe the resource, and the copy is a resource.
    INSERT INTO storage.webdav_dead_properties
        (file_id, namespace, local_name, value)
    SELECT m.new_id, dp.namespace, dp.local_name, dp.value
      FROM unnest(p_old_ids, p_new_ids) AS m(old_id, new_id)
      JOIN storage.webdav_dead_properties dp ON dp.file_id = m.old_id;

    -- 2. A reference on the copied content, so deleting the original cannot
    --    reap bytes the copy still needs. Read from the NEW rows rather than
    --    the old ones: that is what makes an unreferenceable copy impossible
    --    to create, since a row that failed to insert contributes nothing.
    SELECT storage.add_blob_references(array_agg(f.blob_hash))
      INTO v_unmatched
      FROM unnest(p_new_ids) AS n(id)
      JOIN storage.files f ON f.id = n.id
     WHERE NOT f.is_trashed;

    IF v_unmatched IS NOT NULL AND cardinality(v_unmatched) > 0 THEN
        RAISE WARNING
            'copy_file_satellites: % copied file(s) reference a blob with no registry row (first: %); source was already broken',
            cardinality(v_unmatched), v_unmatched[1];
    END IF;

    -- 3. File-keyed attachments — client previews, subtitles, cover art.
    --    DUPLICATED rather than shared, because the key is `file_id` and the
    --    copy is a different file. `uploaded_by` carries over: the person
    --    who supplied the bytes did not change because someone copied the
    --    file, and rewriting it to the copier would forge provenance.
    WITH copied AS (
        INSERT INTO storage.file_attached_blobs
            (file_id, kind, variant, blob_hash, content_type, uploaded_by)
        SELECT m.new_id, a.kind, a.variant, a.blob_hash, a.content_type, a.uploaded_by
          FROM unnest(p_old_ids, p_new_ids) AS m(old_id, new_id)
          JOIN storage.file_attached_blobs a ON a.file_id = m.old_id
        RETURNING blob_hash
    )
    SELECT storage.add_blob_references(array_agg(blob_hash))
      INTO v_unmatched
      FROM copied;

    IF v_unmatched IS NOT NULL AND cardinality(v_unmatched) > 0 THEN
        RAISE WARNING
            'copy_file_satellites: % attached blob(s) reference no registry row (first: %); source was already broken',
            cardinality(v_unmatched), v_unmatched[1];
    END IF;

    -- 4. The content clock and its principal, same argument as arm 3: these
    --    bytes were last authored by that person at that time, and copying
    --    them changed neither. Both INSERT paths leave the clock to its
    --    DEFAULT NOW() and the principal to NULL, so this is where a copy
    --    gets its real answer.
    UPDATE storage.files nf
       SET content_modified_at = src.content_modified_at,
           content_modified_by = src.content_modified_by
      FROM unnest(p_old_ids, p_new_ids) AS m(old_id, new_id)
      JOIN storage.files src ON src.id = m.old_id
     WHERE nf.id = m.new_id;

    -- 5. The lanes. One row per (file, person), so the copy inherits the
    --    source's editors and shows up where their work shows up. Keyed on
    --    the NEW file id, so this duplicates the mapping rather than sharing
    --    it — the same distinction arm 3 draws for attachments.
    INSERT INTO storage.file_content_touches (file_id, user_id, touched_at)
    SELECT m.new_id, t.user_id, t.touched_at
      FROM unnest(p_old_ids, p_new_ids) AS m(old_id, new_id)
      JOIN storage.file_content_touches t ON t.file_id = m.old_id
    ON CONFLICT (file_id, user_id) DO UPDATE
        SET touched_at = GREATEST(
                storage.file_content_touches.touched_at, EXCLUDED.touched_at);

    -- 6. Sensitivity labels (M3 phase D). A label describes the bytes, and
    --    the copy has the same bytes: a copy that dropped the label would be
    --    a way to share a "Confidential" file outside the organization by
    --    copying it first. An administrator's review (`reviewed_blob_hash`)
    --    carries over too, for the same reason: it names the content, and
    --    stops applying the moment either file's content changes.
    INSERT INTO storage.file_labels
        (file_id, tenant_id, label_key, reviewed_blob_hash, set_by, set_at)
    SELECT m.new_id, nf.tenant_id, l.label_key, l.reviewed_blob_hash, l.set_by, l.set_at
      FROM unnest(p_old_ids, p_new_ids) AS m(old_id, new_id)
      JOIN storage.file_labels l ON l.file_id = m.old_id
      JOIN storage.files nf ON nf.id = m.new_id
    ON CONFLICT (file_id) DO NOTHING;

    -- ── Deliberately absent ──────────────────────────────────────────────
    --
    -- storage.comments (future): NOT copied. A copy is a new artifact; the
    --   discussion belongs to the original.
    --
    -- content_derived_blobs, blob_extracted_text, dlp_content_verdicts,
    --   faces.faces: content-keyed.
    --   The copy shares the source's hash, so it already sees them — copying
    --   would duplicate rows that are keyed on the very thing being shared.
    --
    -- storage.favorites, recent_items, shares: properties of the ORIGINAL's
    --   relationship to users, not of its content.
END;
$$ LANGUAGE plpgsql;

COMMENT ON FUNCTION storage.copy_file_satellites(UUID[], UUID[]) IS
    'Everything that follows a file on COPY, in one place for both copy paths: dead properties, a blob reference, file-keyed attachments, the content clock + principal, the content-touch lanes, and its sensitivity label. Provenance is PRESERVED throughout — copying bytes does not make the copier their author. Arrays correspond positionally; a length mismatch raises.';
