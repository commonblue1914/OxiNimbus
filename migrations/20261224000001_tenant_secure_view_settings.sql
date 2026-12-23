-- M3 phase F: secure view, per organization.
-- Design: docs/architecture/secure-view.md.
--
-- One new tenant-scoped table. No row = off (the default in every mode):
-- nobody in the organization can be given the secure viewer role until an
-- administrator turns it on. Turning it off again stops new grants; the
-- grants already made keep showing watermarked pictures and never bytes.
CREATE TABLE storage.tenant_secure_view_settings (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                PRIMARY KEY REFERENCES auth.tenants(id),
    enabled     boolean     NOT NULL DEFAULT false,
    -- The administrator who last changed it. A record, not a relationship.
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE storage.tenant_secure_view_settings IS
    'Whether a tenant lets its people share files with the secure viewer '
    'role (a watermarked picture, never the bytes). No row = off.';

ALTER TABLE storage.tenant_secure_view_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON storage.tenant_secure_view_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
