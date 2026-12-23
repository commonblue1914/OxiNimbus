-- M3 phase E: network rules, per organization.
-- Design: docs/architecture/network-rules.md.
--
-- One new tenant-scoped table. Nothing existing is altered: the cost at any
-- scale is one CREATE TABLE.
--
-- No row = no rules (the default in every mode). `rules` holds the allowed
-- address ranges and the doors they guard; the application validates it
-- (`domain::entities::network_rules`). `enabled` sits beside it so an
-- administrator can switch the rules off and on again without retyping
-- them. Every change bumps `version`, which the audit line names.
CREATE TABLE auth.tenant_network_rules (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                PRIMARY KEY REFERENCES auth.tenants(id),
    enabled     boolean     NOT NULL DEFAULT false,
    rules       jsonb       NOT NULL,
    version     bigint      NOT NULL DEFAULT 1 CHECK (version > 0),
    -- The administrator who last changed it. A record, not a relationship.
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE auth.tenant_network_rules IS
    'A tenant''s network rules: the address ranges its people may connect '
    'from, and the doors (sign-in, web, sync, admin, guests) they guard. '
    'No row = no rules.';

ALTER TABLE auth.tenant_network_rules ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.tenant_network_rules
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
