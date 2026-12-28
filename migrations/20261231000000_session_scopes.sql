-- The scope set a session's access tokens carry.
--
-- A device sign-in is approved for a scope set (for example
-- `oxicloud:files:ro`). That set was written into the first access token
-- and nowhere else, so the token minted at the first refresh carried no
-- `scope` claim at all, and an absent claim means every scope. The row a
-- refresh mints from now holds the set.
--
-- NULL means every scope, the same rule as the claim: a browser session's
-- ceiling is everything and it stores nothing. No row is rewritten here.
-- Device sessions created before this column have NULL, and what their
-- users approved is no longer recorded anywhere (`auth.device_codes` rows
-- are deleted once the tokens are collected), so the server refuses to
-- renew those and the device signs in again:
-- `Session::renewal_scopes` in src/domain/entities/session.rs.
ALTER TABLE auth.sessions ADD COLUMN scopes text;

COMMENT ON COLUMN auth.sessions.scopes IS
    'Scope set of tokens minted from this session, wire form. NULL = every scope (browser sessions). Inherited on rotation.';
