-- M4: organizational units and delegated administrators.
-- Design: docs/architecture/delegated-administration.md.
--
-- An organizational unit (OU) is a node in a tree inside one tenant. A
-- user sits in at most one unit (or in none: the tenant's root, which
-- only the tenant's administrators manage). A unit administrator manages
-- the users, groups and sub-units of their unit and of every unit below
-- it — and nothing above or beside it.
--
-- Four tenant-scoped tables, each under the same row-level security as
-- every other tenant-owned table (20261206000000_tenants.sql § 8), with
-- composite foreign keys so a unit can never name a parent, a user or a
-- group of another tenant.
--
-- What a caller may do is not decided here: `OrgUnitService` computes the
-- caller's authority (tenant administrator, or the units they administer
-- and everything below them) on every request, so removing an assignment
-- takes effect on the next request.

-- ── Units ──────────────────────────────────────────────────────────────
CREATE TABLE auth.org_units (
    id                   uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id            uuid        NOT NULL DEFAULT auth.current_tenant_id()
                         REFERENCES auth.tenants(id),
    -- NULL: a top-level unit of the tenant. Only the tenant's
    -- administrators create, move or delete those.
    parent_id            uuid,
    name                 text        NOT NULL,
    description          text,
    -- Storage limits, inherited down the tree (NULL = take the parent's):
    --
    -- * `default_quota_bytes`: the storage a user created in this unit
    --   gets when the creator names none. Set by anyone who manages the
    --   unit, its own administrators included.
    -- * `max_quota_bytes`: the most storage a unit administrator may give
    --   anyone in this unit or below. The effective cap is the smallest
    --   along the path to the top. Set only from ABOVE the unit (its
    --   parent's administrators, or the tenant's), so nobody raises
    --   their own limit. Tenant administrators are not bound by it.
    --
    -- Both are checked by the service when a unit administrator acts;
    -- lowering a limit changes no existing user's storage.
    default_quota_bytes  bigint,
    max_quota_bytes      bigint,
    created_at           timestamptz NOT NULL DEFAULT now(),
    updated_at           timestamptz NOT NULL DEFAULT now(),
    -- A record of who, not a relationship: deleting the creator keeps
    -- the unit.
    created_by           uuid,
    CONSTRAINT org_units_id_tenant_key UNIQUE (id, tenant_id),
    -- RESTRICT: a unit with sub-units cannot be deleted (the service
    -- answers 409 before it gets here; this is the backstop).
    CONSTRAINT org_units_parent_fkey FOREIGN KEY (parent_id, tenant_id)
        REFERENCES auth.org_units (id, tenant_id) ON DELETE RESTRICT,
    CONSTRAINT org_units_not_own_parent CHECK (parent_id IS NULL OR parent_id <> id),
    CONSTRAINT org_units_name_shape CHECK (
        char_length(name) BETWEEN 1 AND 100 AND name = btrim(name)
    ),
    CONSTRAINT org_units_description_len CHECK (char_length(description) <= 1000),
    CONSTRAINT org_units_quota_positive CHECK (
        (default_quota_bytes IS NULL OR default_quota_bytes > 0)
        AND (max_quota_bytes IS NULL OR max_quota_bytes > 0)
    )
);

-- Two siblings may not share a name (case-insensitive), so a path such
-- as "Sales / East" names one unit. The all-zero UUID stands in for "no
-- parent" because NULLs never collide in a unique index.
CREATE UNIQUE INDEX idx_org_units_sibling_name
    ON auth.org_units (
        tenant_id,
        COALESCE(parent_id, '00000000-0000-0000-0000-000000000000'::uuid),
        lower(name)
    );
-- The tree walk: children of a unit.
CREATE INDEX idx_org_units_parent ON auth.org_units (parent_id);

ALTER TABLE auth.org_units ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.org_units
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Which unit a user is in ────────────────────────────────────────────
--
-- A table of its own rather than a column on auth.users: the user row is
-- read on every authenticated request through several projections, and
-- unit placement is read only by administration.
CREATE TABLE auth.org_unit_users (
    user_id      uuid        NOT NULL PRIMARY KEY,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    org_unit_id  uuid        NOT NULL,
    assigned_at  timestamptz NOT NULL DEFAULT now(),
    assigned_by  uuid,
    CONSTRAINT org_unit_users_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    -- RESTRICT: a unit that still holds people cannot be deleted.
    CONSTRAINT org_unit_users_unit_fkey FOREIGN KEY (org_unit_id, tenant_id)
        REFERENCES auth.org_units (id, tenant_id) ON DELETE RESTRICT
);

CREATE INDEX idx_org_unit_users_unit ON auth.org_unit_users (org_unit_id);

ALTER TABLE auth.org_unit_users ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.org_unit_users
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Which unit a group belongs to ──────────────────────────────────────
--
-- A group with no row here is a tenant-wide group: only the tenant's
-- administrators manage it, as before.
CREATE TABLE auth.org_unit_groups (
    group_id     uuid        NOT NULL PRIMARY KEY,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    org_unit_id  uuid        NOT NULL,
    assigned_at  timestamptz NOT NULL DEFAULT now(),
    assigned_by  uuid,
    CONSTRAINT org_unit_groups_group_fkey FOREIGN KEY (group_id, tenant_id)
        REFERENCES auth.subject_groups (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT org_unit_groups_unit_fkey FOREIGN KEY (org_unit_id, tenant_id)
        REFERENCES auth.org_units (id, tenant_id) ON DELETE RESTRICT
);

CREATE INDEX idx_org_unit_groups_unit ON auth.org_unit_groups (org_unit_id);

ALTER TABLE auth.org_unit_groups ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.org_unit_groups
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Unit administrators ────────────────────────────────────────────────
--
-- An assignment makes `user_id` an administrator of `org_unit_id` and of
-- every unit below it. It gives no access to anyone's files: the role is
-- administration only, and file access still comes only from a grant.
CREATE TABLE auth.org_unit_admins (
    org_unit_id  uuid        NOT NULL,
    user_id      uuid        NOT NULL,
    tenant_id    uuid        NOT NULL DEFAULT auth.current_tenant_id()
                 REFERENCES auth.tenants(id),
    granted_at   timestamptz NOT NULL DEFAULT now(),
    granted_by   uuid,
    PRIMARY KEY (org_unit_id, user_id),
    -- Deleting the unit (only possible once it is empty) or the user
    -- ends the assignment.
    CONSTRAINT org_unit_admins_unit_fkey FOREIGN KEY (org_unit_id, tenant_id)
        REFERENCES auth.org_units (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT org_unit_admins_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

-- The hot lookup: "which units does this caller administer?" — once per
-- delegated-administration request.
CREATE INDEX idx_org_unit_admins_user ON auth.org_unit_admins (user_id);

ALTER TABLE auth.org_unit_admins ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.org_unit_admins
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
