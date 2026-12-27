-- M4: sharing with partner organizations (Open Cloud Mesh).
-- Design: docs/architecture/partner-sharing.md.
--
-- A partner organization is another tenant of this server or another
-- server, named by its host. An administrator approves each partner; from
-- then on people of the two organizations can exchange invitations and
-- share files and folders over Open Cloud Mesh (OCM).
--
-- A new schema, `ocm`, with seven tenant-scoped tables, each under the
-- same row-level security as every other tenant-owned table
-- (20261206000000_tenants.sql § 8) and with composite foreign keys, so a
-- row can never name a user, a partner or a remote person of another
-- tenant. A partner that is another tenant of this server is still a row
-- in each tenant's own list: nothing here joins two tenants.
--
-- Cost: only new, empty tables, one CHECK on `auth.users` (validated in
-- one pass over the table, O(users)) and one more BEFORE trigger on
-- `storage.role_grants`. The trigger does one primary-key read of
-- `auth.users` per grant written; grants are written when somebody
-- shares, never on a listing, a download or a sign-in.

CREATE SCHEMA IF NOT EXISTS ocm;

-- ── This organization's own address ────────────────────────────────────
--
-- The host partners know this tenant by. A tenant may answer on several
-- hostnames; partners approve exactly one, so every address this tenant
-- hands out (its people's addresses, share links, invitations) is built
-- from this row and never from the host a request happened to arrive on.
-- Multi-tenant mode only: a single-tenant server uses the host of
-- OXICLOUD_BASE_URL. Stored like `auth.tenant_hostnames`: lowercase, no
-- port (the public port is the server's, from OXICLOUD_BASE_URL).
CREATE TABLE ocm.settings (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                PRIMARY KEY REFERENCES auth.tenants(id),
    public_host text        NOT NULL
                CHECK (public_host = lower(public_host)
                       AND public_host ~ '^[a-z0-9.-]+$'
                       AND char_length(public_host) <= 253),
    -- The administrator who last set it. A record, not a relationship.
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE ocm.settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Partner organizations ──────────────────────────────────────────────
--
-- `host` is the partner's normalised `host[:port]` (lowercase ASCII, the
-- default port dropped) and is compared for exact equality, never as a
-- pattern.
--
-- `status`:
--   active     exchanges are allowed (while `expires_at` has not passed);
--   suspended  everything is refused in both directions, nothing is
--              deleted, and resuming restores it;
--   removed    a tombstone: the partner's shares, contacts and
--              invitations are gone. The row stays because its people's
--              accounts still point at it (they keep the "created by"
--              history of files they uploaded); those accounts are left
--              as they are, since nothing can be done with one while
--              its partner is not active, and `auth.users.active` means
--              only "an administrator switched this person off".
--              Adding the same host again revives the row.
--
-- The remaining columns are what the partner published about itself when
-- it was added or last checked. Only paths are kept: every request goes
-- to `host`, whatever the partner's own document claimed.
CREATE TABLE ocm.partners (
    id                    uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id             uuid        NOT NULL DEFAULT auth.current_tenant_id()
                          REFERENCES auth.tenants(id),
    host                  text        NOT NULL
                          CHECK (host = lower(host) AND char_length(host) BETWEEN 1 AND 255),
    display_name          text        NOT NULL
                          CHECK (char_length(display_name) BETWEEN 1 AND 200),
    status                text        NOT NULL DEFAULT 'active'
                          CHECK (status IN ('active', 'suspended', 'removed')),
    expires_at            timestamptz,
    end_point_path        text        NOT NULL,
    webdav_path           text,
    api_version           text        NOT NULL DEFAULT '',
    provider              text        NOT NULL DEFAULT '',
    capabilities          text[]      NOT NULL DEFAULT '{}',
    invite_accept_dialog  text,
    checked_at            timestamptz,
    last_ok_at            timestamptz,
    last_error            text,
    created_by            uuid,
    created_at            timestamptz NOT NULL DEFAULT now(),
    -- When an administrator last changed the entry (added, renamed, end
    -- date, suspended, resumed). A check of the partner is no change.
    updated_at            timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT partners_tenant_host_key UNIQUE (tenant_id, host),
    CONSTRAINT partners_id_tenant_key UNIQUE (id, tenant_id)
);

ALTER TABLE ocm.partners ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.partners
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── People of a partner organization ───────────────────────────────────
--
-- Each is an `auth.users` row of THIS tenant (external, no password, no
-- username, `federation_kind = 'ocm'`), so a grant to them is an ordinary
-- grant and every existing rule about external people applies. This table
-- says which partner they belong to and what that partner calls them.
-- `remote_id` is kept exactly as the partner sent it.
--
-- ON DELETE RESTRICT towards the partner: a partner row cannot go while
-- accounts still point at it.
CREATE TABLE ocm.remote_users (
    user_id       uuid        NOT NULL PRIMARY KEY,
    tenant_id     uuid        NOT NULL DEFAULT auth.current_tenant_id()
                  REFERENCES auth.tenants(id),
    partner_id    uuid        NOT NULL,
    remote_id     text        NOT NULL
                  CHECK (octet_length(remote_id) BETWEEN 1 AND 255),
    display_name  text        NOT NULL DEFAULT ''
                  CHECK (char_length(display_name) <= 200),
    email         text        NOT NULL DEFAULT ''
                  CHECK (char_length(email) <= 320),
    created_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT remote_users_user_tenant_key UNIQUE (user_id, tenant_id),
    CONSTRAINT remote_users_identity_key UNIQUE (tenant_id, partner_id, remote_id),
    CONSTRAINT remote_users_user_fkey FOREIGN KEY (user_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT remote_users_partner_fkey FOREIGN KEY (partner_id, tenant_id)
        REFERENCES ocm.partners (id, tenant_id) ON DELETE RESTRICT
);

ALTER TABLE ocm.remote_users ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.remote_users
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- The shape of such an account, so no other code path can turn one into
-- an account that signs in.
ALTER TABLE auth.users
    ADD CONSTRAINT users_ocm_shape CHECK (
        federation_kind IS DISTINCT FROM 'ocm'
        OR (is_external AND password_hash IS NULL AND username IS NULL)
    );

-- ── Contacts: who a member has exchanged an invitation with ────────────
--
-- A member can share only with their own contacts, and a share from a
-- partner is accepted only from someone the recipient has as a contact.
CREATE TABLE ocm.contacts (
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    owner_id        uuid        NOT NULL,
    remote_user_id  uuid        NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, remote_user_id),
    CONSTRAINT contacts_owner_fkey FOREIGN KEY (owner_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT contacts_remote_user_fkey FOREIGN KEY (remote_user_id, tenant_id)
        REFERENCES ocm.remote_users (user_id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_ocm_contacts_remote_user ON ocm.contacts (remote_user_id);

ALTER TABLE ocm.contacts ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.contacts
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Invitations a member has issued ────────────────────────────────────
--
-- Only the SHA-256 of the token is kept. An invitation names the partner
-- it is for, lasts 24 hours and is used once: the row is deleted when the
-- partner reports it accepted.
CREATE TABLE ocm.invites (
    id          uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                REFERENCES auth.tenants(id),
    owner_id    uuid        NOT NULL,
    partner_id  uuid        NOT NULL,
    token_hash  bytea       NOT NULL CHECK (octet_length(token_hash) = 32),
    note        text        NOT NULL DEFAULT '' CHECK (char_length(note) <= 200),
    expires_at  timestamptz NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT invites_token_key UNIQUE (tenant_id, token_hash),
    CONSTRAINT invites_owner_fkey FOREIGN KEY (owner_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT invites_partner_fkey FOREIGN KEY (partner_id, tenant_id)
        REFERENCES ocm.partners (id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_ocm_invites_owner ON ocm.invites (owner_id, created_at);

ALTER TABLE ocm.invites ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.invites
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Shares sent to a partner ───────────────────────────────────────────
--
-- One row per (file or folder, remote person). The access itself is the
-- ordinary grant in `storage.role_grants`; this row is what lets the
-- partner's server in: its `id` is the share's public id and
-- `secret_hash` the SHA-256 of the secret handed to the partner once and
-- kept nowhere here. No row = no access, whatever grants exist.
--
-- `resource_id` names a file or a folder, so it carries no foreign key:
-- rows whose grant is gone are removed by the partner-sharing
-- housekeeping, and the door checks the live grant on every request.
CREATE TABLE ocm.sent_shares (
    id              uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    resource_type   text        NOT NULL CHECK (resource_type IN ('file', 'folder')),
    resource_id     uuid        NOT NULL,
    remote_user_id  uuid        NOT NULL,
    partner_id      uuid        NOT NULL,
    -- Who shared it. A record, not a relationship.
    shared_by       uuid        NOT NULL,
    secret_hash     bytea       NOT NULL CHECK (octet_length(secret_hash) = 32),
    -- NULL until the partner's server has acknowledged the share.
    delivered_at    timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT sent_shares_pair_key
        UNIQUE (tenant_id, resource_type, resource_id, remote_user_id),
    CONSTRAINT sent_shares_remote_user_fkey FOREIGN KEY (remote_user_id, tenant_id)
        REFERENCES ocm.remote_users (user_id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT sent_shares_partner_fkey FOREIGN KEY (partner_id, tenant_id)
        REFERENCES ocm.partners (id, tenant_id) ON DELETE CASCADE
);

CREATE INDEX idx_ocm_sent_shares_remote_user ON ocm.sent_shares (remote_user_id);
CREATE INDEX idx_ocm_sent_shares_partner ON ocm.sent_shares (partner_id);

ALTER TABLE ocm.sent_shares ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.sent_shares
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Shares received from a partner ─────────────────────────────────────
--
-- `state`:
--   unverified  stored, hidden: the partner's server has not yet proved
--               it issued the secret (it is asked back over its own
--               approved host). Removed if that never succeeds while the
--               partner may be asked;
--   pending     proved; waiting for the recipient to accept or decline;
--   accepted    the recipient can browse it.
-- Declining or removing deletes the row.
--
-- `secret_sealed` is the partner's secret encrypted with the server's
-- partner-sharing key (AES-256-GCM, the tenant id bound in); the server
-- needs the secret itself to read the share on the recipient's behalf.
-- `dav_path` is a path on the partner's host, never a full address.
CREATE TABLE ocm.received_shares (
    id              uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id       uuid        NOT NULL DEFAULT auth.current_tenant_id()
                    REFERENCES auth.tenants(id),
    partner_id      uuid        NOT NULL,
    provider_id     text        NOT NULL
                    CHECK (octet_length(provider_id) BETWEEN 1 AND 255),
    recipient_id    uuid        NOT NULL,
    -- The contact who shared it.
    sender_user_id  uuid        NOT NULL,
    name            text        NOT NULL CHECK (char_length(name) BETWEEN 1 AND 255),
    resource_type   text        NOT NULL CHECK (resource_type IN ('file', 'folder')),
    -- A hint for display, never a decision: the sender's server decides
    -- on every request whether a write is taken. Starts as what the offer
    -- said and is corrected from what the partner answers afterwards.
    can_write       boolean     NOT NULL DEFAULT false,
    dav_path        text        NOT NULL CHECK (octet_length(dav_path) BETWEEN 1 AND 2048),
    secret_sealed   bytea       NOT NULL,
    secret_hash     bytea       NOT NULL CHECK (octet_length(secret_hash) = 32),
    state           text        NOT NULL DEFAULT 'unverified'
                    CHECK (state IN ('unverified', 'pending', 'accepted')),
    -- The end date the sender declared when it first shared. A hint for
    -- display like `can_write`: the sender may move or remove it without
    -- telling anyone, so nothing here is refused because of it.
    expires_at      timestamptz,
    probe_attempts  integer     NOT NULL DEFAULT 0,
    next_probe_at   timestamptz,
    -- The last time the partner served it, and the last failure since.
    -- A failure never removes the share: the partner may only be paused.
    last_ok_at      timestamptz,
    last_error      text,
    last_error_at   timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT received_shares_provider_key UNIQUE (tenant_id, partner_id, provider_id),
    -- One secret opens one share. The proof call shows that the partner
    -- serves the offered secret, not who sent the offer; without this, one
    -- secret that proves once could be offered again under any number of
    -- ids, each of them a new share in someone's list.
    CONSTRAINT received_shares_secret_key UNIQUE (tenant_id, partner_id, secret_hash),
    CONSTRAINT received_shares_recipient_fkey FOREIGN KEY (recipient_id, tenant_id)
        REFERENCES auth.users (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT received_shares_sender_fkey FOREIGN KEY (sender_user_id, tenant_id)
        REFERENCES ocm.remote_users (user_id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT received_shares_partner_fkey FOREIGN KEY (partner_id, tenant_id)
        REFERENCES ocm.partners (id, tenant_id) ON DELETE CASCADE
);

-- A member's list, newest first.
CREATE INDEX idx_ocm_received_shares_recipient
    ON ocm.received_shares (recipient_id, created_at DESC);
-- The proof queue: only rows still waiting for it.
CREATE INDEX idx_ocm_received_shares_unverified
    ON ocm.received_shares (next_probe_at) WHERE state = 'unverified';
CREATE INDEX idx_ocm_received_shares_sender ON ocm.received_shares (sender_user_id);

ALTER TABLE ocm.received_shares ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON ocm.received_shares
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── A partner's person can only hold a grant that a share backs ────────
--
-- Whatever code path writes the grant (the share dialog, a role change,
-- drive membership, a shared drive's first owner, a future one): for a
-- subject that is a partner's person the grant must be on a file or a
-- folder, as viewer or editor, and a `ocm.sent_shares` row for that pair
-- must already exist. So such a person can never own a drive, hold a
-- calendar, or keep access after its share record is gone and a new grant
-- is attempted.
--
-- SECURITY DEFINER for the reason `storage.check_role_grant_tenant` gives:
-- run as the caller, another tenant's row would be invisible. Row-level
-- security does not bind the owner, so every lookup names the tenant.
CREATE FUNCTION storage.check_role_grant_partner() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.subject_type <> 'user' THEN
        RETURN NEW;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM auth.users u
         WHERE u.id = NEW.subject_id
           AND u.tenant_id = NEW.tenant_id
           AND u.federation_kind = 'ocm'
    ) THEN
        RETURN NEW;
    END IF;
    IF NEW.resource_type NOT IN ('file', 'folder')
       OR NEW.role::text NOT IN ('viewer', 'editor') THEN
        RAISE EXCEPTION 'a partner organization''s person can only be viewer or editor of a file or folder'
            USING ERRCODE = '23514', CONSTRAINT = 'role_grants_partner_shape';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM ocm.sent_shares s
         WHERE s.tenant_id = NEW.tenant_id
           AND s.resource_type = NEW.resource_type
           AND s.resource_id = NEW.resource_id
           AND s.remote_user_id = NEW.subject_id
    ) THEN
        RAISE EXCEPTION 'a grant to a partner organization''s person needs its share record'
            USING ERRCODE = '23514', CONSTRAINT = 'role_grants_partner_share';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_role_grants_partner
    BEFORE INSERT OR UPDATE OF subject_type, subject_id, resource_type, resource_id, tenant_id, role
    ON storage.role_grants
    FOR EACH ROW EXECUTE FUNCTION storage.check_role_grant_partner();
