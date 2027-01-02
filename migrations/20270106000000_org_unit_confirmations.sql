-- Accounts that wait for an organization administrator's confirmation.
-- Design: docs/architecture/delegated-administration.md § Confirming new
-- accounts.
--
-- A unit administrator may create accounts. Until an administrator of the
-- whole organization confirms one, no unit administrator may give it
-- standing that carries access to other people's files: group membership,
-- custody of a switched-off account's files, or a unit to administer.
--
-- A table of its own, not a column on auth.org_unit_users: taking someone
-- out of their unit deletes that row, and must not count as confirming
-- them. A row here means "waiting"; confirming deletes it.
CREATE TABLE auth.org_unit_unconfirmed_users (
    user_id     uuid        NOT NULL PRIMARY KEY,
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                REFERENCES auth.tenants(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    -- The unit administrator who created the account. A record, not a
    -- relationship: NULL for rows this migration added.
    created_by  uuid,
    CONSTRAINT org_unit_unconfirmed_users_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE
);

ALTER TABLE auth.org_unit_unconfirmed_users ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON auth.org_unit_unconfirmed_users
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- Accounts that exist already: who created them was never stored, but who
-- last placed them in a unit was. Everyone whose placement came from
-- someone who is not an organization administrator waits for confirmation.
-- That can include a person a unit administrator only moved, which costs
-- one extra click; the other way round would leave accounts unchecked.
INSERT INTO auth.org_unit_unconfirmed_users (user_id, tenant_id)
SELECT p.user_id, p.tenant_id
  FROM auth.org_unit_users p
  JOIN auth.users u ON u.id = p.user_id
  LEFT JOIN auth.users by_user ON by_user.id = p.assigned_by
 WHERE p.assigned_by IS NOT NULL
   AND u.role::text = 'user'
   AND (by_user.id IS NULL OR by_user.role::text = 'user');
