-- SHA-1 / MD5 of stored content, for sync clients that compare them
-- (multi-tenant fork, M2 phase E follow-up).
--
-- Content is stored under its BLAKE3. Nextcloud and ownCloud clients
-- compare SHA-1 or MD5 instead: they send one with an upload
-- (`OC-Checksum`), ask for one (`PATCH` + `X-Recalculate-Hash`) and expect
-- to read it back in a listing (`oc:checksums`). Either costs a full read
-- of the file to work out, so it is kept once known.
--
-- The third table of this shape, after audio.content_metadata and
-- storage.content_metadata (docs/architecture/derived-and-attached-blobs.md):
-- keyed by the content, so N copies of a file share one row and a copy
-- costs nothing; holds no ref_count and keeps no blob alive; removed with
-- its source (`BlobHandler::purge_content_facts`), and reported by
-- `satellites_consistency` if that ever misses.
--
-- Not columns of storage.content_metadata: `content_rescan` drops a row
-- there when the type of the content is not one the extractor reads, and a
-- checksum is right whatever the type.
--
-- Tenant-scoped like every other tenant-owned table
-- (20261206000000_tenants.sql § 8): the same bytes in two tenants are two
-- rows, so a listing cannot tell one tenant that another has the content.
--
-- Cost (src/AGENTS.md § Migrations): creates one empty table. No existing
-- table is touched; rows appear as clients send or ask for checksums.

CREATE TABLE storage.content_checksums (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                REFERENCES auth.tenants(id),
    -- BLAKE3 of the content these belong to.
    source_hash varchar(64) NOT NULL,
    -- Lowercase hex. Only ever written for bytes this server hashed
    -- itself, never copied from what a client claims.
    sha1        text        CHECK (sha1 ~ '^[0-9a-f]{40}$'),
    md5         text        CHECK (md5 ~ '^[0-9a-f]{32}$'),
    recorded_at timestamptz NOT NULL DEFAULT now(),

    PRIMARY KEY (tenant_id, source_hash),
    CONSTRAINT content_checksums_not_empty CHECK (sha1 IS NOT NULL OR md5 IS NOT NULL)
);

COMMENT ON TABLE storage.content_checksums IS
    'SHA-1 / MD5 of stored content, keyed by its BLAKE3, for Nextcloud and '
    'ownCloud sync clients. Dependent rows: hold no reference, removed with '
    'their source. See docs/architecture/derived-and-attached-blobs.md.';

ALTER TABLE storage.content_checksums ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.content_checksums
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
