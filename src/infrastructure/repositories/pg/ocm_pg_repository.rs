//! PostgreSQL store for partner sharing (Open Cloud Mesh): the `ocm`
//! schema, under row-level security.
//!
//! Design: `docs/architecture/partner-sharing.md`.
//!
//! Every statement names `tenant_id = auth.current_tenant_id()` as well:
//! row-level security already confines the runtime role, and the explicit
//! predicate keeps a statement correct for a role that is not bound by it.
//!
//! Two rules a reader of this file should know:
//!
//! * **Statements about a member's own things name the member.** A
//!   received share, a contact or an invitation is never read or changed
//!   by its id alone from a request path: the caller's id is part of the
//!   `WHERE`, so another member of the same organization gets "not found".
//!   The by-id readers are marked as internal (the proof worker).
//! * **Times are the database's.** "Not expired", "older than five
//!   minutes" and "due" are compared with `now()` in SQL, so two server
//!   processes with different clocks agree.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::application::services::ocm_wire::PeerDiscovery;
use crate::common::errors::DomainError;
use crate::domain::entities::tenant::TenantId;
use crate::infrastructure::repositories::pg::pg_error;

/// How long an invitation can be redeemed. OpenCloud's default.
pub const INVITE_TTL_HOURS: i32 = 24;
/// A share the partner never acknowledged is taken back after this long.
pub const UNDELIVERED_REVERT_MINUTES: i32 = 5;
/// A received share whose sender never proved it is dropped after this long.
pub const UNVERIFIED_KEEP_MINUTES: i32 = 15;

/// A partner organization as this tenant recorded it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PartnerRow {
    pub id: Uuid,
    pub host: String,
    pub display_name: String,
    /// `active`, `suspended` or `removed`.
    pub status: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub end_point_path: String,
    pub webdav_path: Option<String>,
    pub api_version: String,
    pub provider: String,
    pub capabilities: Vec<String>,
    pub invite_accept_dialog: Option<String>,
    pub checked_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Active and not past `expires_at`, by the database clock. The one
    /// value every door decides on.
    pub usable: bool,
}

/// A partner with what hangs on it, as the administrator's page shows it.
///
/// Its own type, so that the three counts are read only where they are
/// shown. They used to be part of every read of a partner: each offer and
/// each invitation redemption (both unauthenticated), each send and each
/// member's list counted a partner's contacts and shares and threw the
/// numbers away.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CountedPartnerRow {
    #[sqlx(flatten)]
    pub partner: PartnerRow,
    /// People of this partner that members have as contacts.
    pub contact_count: i64,
    /// Files and folders shared with this partner's people right now: a
    /// share taken back stops counting at once, although its record stays
    /// until the housekeeping comes round.
    pub sent_count: i64,
    /// Shares received from this partner's people (proved ones).
    pub received_count: i64,
}

impl std::ops::Deref for CountedPartnerRow {
    type Target = PartnerRow;

    fn deref(&self) -> &PartnerRow {
        &self.partner
    }
}

const PARTNER_COLUMNS: &str = "p.id, p.host, p.display_name, p.status, p.expires_at,
       p.end_point_path, p.webdav_path, p.api_version, p.provider, p.capabilities,
       p.invite_accept_dialog, p.checked_at, p.last_ok_at, p.last_error, p.created_at,
       (p.status = 'active' AND (p.expires_at IS NULL OR p.expires_at > now())) AS usable";

/// [`CountedPartnerRow`]'s three numbers. Each is an index range over one
/// partner's rows; they belong on the administrator's page and nowhere
/// else.
///
/// What was sent counts while its grant is in force, which is what the
/// door asks too ([`OcmPgRepository::door_lookup`]). The record alone says
/// less: it stays for up to five minutes after the grant is gone.
const PARTNER_COUNTS: &str = "(SELECT count(*) FROM ocm.remote_users r
         WHERE r.partner_id = p.id AND r.tenant_id = p.tenant_id
           AND EXISTS (SELECT 1 FROM ocm.contacts c
                        WHERE c.remote_user_id = r.user_id)) AS contact_count,
       (SELECT count(*) FROM ocm.sent_shares s
         WHERE s.partner_id = p.id AND s.tenant_id = p.tenant_id
           AND EXISTS (SELECT 1 FROM storage.role_grants g
                        WHERE g.tenant_id = s.tenant_id
                          AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
                          AND g.resource_type = s.resource_type
                          AND g.resource_id = s.resource_id
                          AND (g.expires_at IS NULL OR g.expires_at > now()))) AS sent_count,
       (SELECT count(*) FROM ocm.received_shares v
         WHERE v.partner_id = p.id AND v.tenant_id = p.tenant_id
           AND v.state <> 'unverified') AS received_count";

/// The select-list column `is_partner` of any statement that reads
/// grants: whether the row that statement calls `grant` goes to a person
/// at a partner organization.
///
/// Written once, because every list of grants has to say the same about
/// the same row. A look at the users' primary key inside the statement,
/// also in a `RETURNING`, so a list of grants stays one query. It asks
/// about the account and not about contacts: the grant is a partner's
/// person's as long as it is there, whoever still knows them.
pub fn grant_to_partner(grant: &str) -> String {
    format!(
        "({grant}.subject_type = 'user'
          AND EXISTS (SELECT 1 FROM auth.users standin
                       WHERE standin.id = {grant}.subject_id
                         AND standin.federation_kind = 'ocm')) AS is_partner"
    )
}

/// A partner's person: the local stand-in account and what the partner
/// calls them.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RemoteUserRow {
    pub user_id: Uuid,
    pub partner_id: Uuid,
    pub remote_id: String,
    pub display_name: String,
    pub email: String,
    pub partner_host: String,
    pub partner_name: String,
    pub partner_usable: bool,
    /// The stand-in account is switched on (an administrator can switch
    /// one person off without suspending the whole partner).
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

const REMOTE_USER_SELECT: &str =
    "SELECT r.user_id, r.partner_id, r.remote_id, r.display_name, r.email,
       p.host AS partner_host, p.display_name AS partner_name,
       (p.status = 'active' AND (p.expires_at IS NULL OR p.expires_at > now())) AS partner_usable,
       u.active, r.created_at
  FROM ocm.remote_users r
  JOIN ocm.partners p ON p.id = r.partner_id AND p.tenant_id = r.tenant_id
  JOIN auth.users u ON u.id = r.user_id AND u.tenant_id = r.tenant_id";

/// An invitation a member issued and that is still open.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct InviteRow {
    pub id: Uuid,
    pub partner_id: Uuid,
    pub partner_host: String,
    pub partner_name: String,
    pub note: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

/// A share sent to a partner's person.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SentShareRow {
    pub id: Uuid,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub remote_user_id: Uuid,
    pub partner_id: Uuid,
    pub shared_by: Uuid,
    pub delivered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Everything the `/ocm/dav` door decides on, read in one statement on
/// every request.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DoorRow {
    pub secret_hash: Vec<u8>,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub remote_user_id: Uuid,
    pub partner_id: Uuid,
    pub partner_host: String,
    pub partner_usable: bool,
    /// The stand-in account is active and its membership is.
    pub user_active: bool,
    /// The grant for exactly this pair exists and has not expired.
    pub grant_live: bool,
    /// That grant's role (`viewer` or `editor`), when it exists.
    pub role: Option<String>,
}

/// A share received from a partner's person.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReceivedShareRow {
    pub id: Uuid,
    pub partner_id: Uuid,
    pub provider_id: String,
    pub recipient_id: Uuid,
    pub sender_user_id: Uuid,
    pub name: String,
    pub resource_type: String,
    pub can_write: bool,
    pub dav_path: String,
    pub secret_sealed: Vec<u8>,
    /// `unverified`, `pending` or `accepted`.
    pub state: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub probe_attempts: i32,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub last_error_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub partner_host: String,
    pub partner_name: String,
    pub partner_usable: bool,
    pub sender_name: String,
    pub sender_remote_id: String,
}

const RECEIVED_SELECT: &str =
    "SELECT v.id, v.partner_id, v.provider_id, v.recipient_id, v.sender_user_id,
       v.name, v.resource_type, v.can_write, v.dav_path, v.secret_sealed, v.state,
       v.expires_at, v.probe_attempts, v.last_ok_at, v.last_error, v.last_error_at,
       v.created_at,
       p.host AS partner_host, p.display_name AS partner_name,
       (p.status = 'active' AND (p.expires_at IS NULL OR p.expires_at > now())) AS partner_usable,
       r.display_name AS sender_name, r.remote_id AS sender_remote_id
  FROM ocm.received_shares v
  JOIN ocm.partners p ON p.id = v.partner_id AND p.tenant_id = v.tenant_id
  JOIN ocm.remote_users r ON r.user_id = v.sender_user_id AND r.tenant_id = v.tenant_id";

/// What storing an incoming share did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceivedInsert {
    /// A new row, waiting for the sender's proof.
    Stored(Uuid),
    /// The partner sent the same share again (same id, same secret).
    Repeat,
    /// The id is already taken by a share with another secret.
    Conflict,
    /// The secret already opens another share of this partner: the same
    /// secret offered again under a new id.
    SecretReused,
}

/// Offers still waiting for their proof, as
/// [`OcmPgRepository::count_unverified`] counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct UnprovedCounts {
    /// From one partner, for anyone here.
    pub from_partner: i64,
    /// Of those, the ones for one recipient.
    pub for_recipient: i64,
}

/// A new received share, before it is stored.
pub struct NewReceivedShare<'a> {
    pub partner_id: Uuid,
    pub provider_id: &'a str,
    pub recipient_id: Uuid,
    pub sender_user_id: Uuid,
    pub name: &'a str,
    pub resource_type: &'a str,
    pub can_write: bool,
    pub dav_path: &'a str,
    pub secret_sealed: &'a [u8],
    pub secret_hash: &'a [u8],
    pub expires_at: Option<DateTime<Utc>>,
}

/// A share about to be sent, as [`OcmPgRepository::insert_sent_share`]
/// records it. Only the hash of its secret is kept.
#[derive(Debug, Clone, Copy)]
pub struct NewSentShare<'a> {
    pub id: Uuid,
    /// `file` or `folder`.
    pub resource_type: &'a str,
    pub resource_id: Uuid,
    /// The stand-in account of the person at the partner.
    pub remote_user: Uuid,
    pub partner_id: Uuid,
    /// The member who shared.
    pub shared_by: Uuid,
    pub secret_hash: &'a [u8],
}

/// What the housekeeping pass removed, for its audit lines.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepCounts {
    pub undelivered_reverted: u64,
    pub share_records_without_grant: u64,
    pub grants_without_share_record: u64,
    pub expired_invites: u64,
}

/// An offer that never proved itself, as it was dropped
/// ([`OcmPgRepository::drop_unproved`]). The sender is whoever the offer
/// said it came from: its partner never confirmed it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DroppedOffer {
    pub id: Uuid,
    pub partner_id: Uuid,
    pub sender_user_id: Uuid,
    pub recipient_id: Uuid,
    /// How often the partner was asked for the item, and did not serve it.
    pub probe_attempts: i32,
}

pub struct OcmPgRepository {
    pool: Arc<PgPool>,
    maintenance_pool: Arc<PgPool>,
}

impl OcmPgRepository {
    pub fn new(pool: Arc<PgPool>, maintenance_pool: Arc<PgPool>) -> Self {
        Self {
            pool,
            maintenance_pool,
        }
    }

    fn err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend(
                "PartnerSharing",
                format!("Database unavailable: {e}"),
            );
        }
        DomainError::database_error(format!("partner sharing {what}: {e}"))
    }

    // ── This organization's own address ────────────────────────────────

    pub async fn public_host(&self) -> Result<Option<String>, DomainError> {
        sqlx::query_scalar(
            "SELECT public_host FROM ocm.settings WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read own address", e))
    }

    pub async fn set_public_host(&self, host: &str, by: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO ocm.settings (public_host, updated_by) VALUES ($1, $2)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    public_host = EXCLUDED.public_host,
                    updated_by  = EXCLUDED.updated_by,
                    updated_at  = now()",
        )
        .bind(host)
        .bind(by)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| Self::err("write own address", e))
    }

    /// Store the address only if none is stored yet, and return the one
    /// that stands. Two administrators adding their first partner at the
    /// same moment then agree on one address.
    pub async fn public_host_or_set(&self, host: &str, by: Uuid) -> Result<String, DomainError> {
        sqlx::query(
            "INSERT INTO ocm.settings (public_host, updated_by) VALUES ($1, $2)
             ON CONFLICT (tenant_id) DO NOTHING",
        )
        .bind(host)
        .bind(by)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("write own address", e))?;
        self.public_host().await?.ok_or_else(|| {
            DomainError::internal_error("PartnerSharing", "own address missing after write")
        })
    }

    // ── Partners ───────────────────────────────────────────────────────

    /// Every partner that was not removed, by name, with its counts: the
    /// administrator's page.
    pub async fn list_partners(&self) -> Result<Vec<CountedPartnerRow>, DomainError> {
        sqlx::query_as(&format!(
            "SELECT {PARTNER_COLUMNS}, {PARTNER_COUNTS} FROM ocm.partners p
              WHERE p.tenant_id = auth.current_tenant_id() AND p.status <> 'removed'
              ORDER BY lower(p.display_name), p.host"
        ))
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list partners", e))
    }

    /// One partner by id with its counts, removed ones included: what an
    /// administrator's change answers with.
    pub async fn counted_partner(
        &self,
        id: Uuid,
    ) -> Result<Option<CountedPartnerRow>, DomainError> {
        sqlx::query_as(&format!(
            "SELECT {PARTNER_COLUMNS}, {PARTNER_COUNTS} FROM ocm.partners p
              WHERE p.tenant_id = auth.current_tenant_id() AND p.id = $1"
        ))
        .bind(id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner", e))
    }

    /// The partners that may be used right now, by name: what a member
    /// chooses from.
    pub async fn list_usable_partners(&self) -> Result<Vec<PartnerRow>, DomainError> {
        sqlx::query_as(&format!(
            "SELECT {PARTNER_COLUMNS} FROM ocm.partners p
              WHERE p.tenant_id = auth.current_tenant_id() AND p.status = 'active'
                AND (p.expires_at IS NULL OR p.expires_at > now())
              ORDER BY lower(p.display_name), p.host"
        ))
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list partners", e))
    }

    /// How many partners are on the list (removed ones are not), for the
    /// cap on it.
    pub async fn count_partners(&self) -> Result<i64, DomainError> {
        sqlx::query_scalar(
            "SELECT count(*) FROM ocm.partners
              WHERE tenant_id = auth.current_tenant_id() AND status <> 'removed'",
        )
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("count partners", e))
    }

    /// One partner by id, removed ones included.
    pub async fn partner(&self, id: Uuid) -> Result<Option<PartnerRow>, DomainError> {
        sqlx::query_as(&format!(
            "SELECT {PARTNER_COLUMNS} FROM ocm.partners p
              WHERE p.tenant_id = auth.current_tenant_id() AND p.id = $1"
        ))
        .bind(id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner", e))
    }

    /// One partner by its exact host, removed ones included.
    pub async fn partner_by_host(&self, host: &str) -> Result<Option<PartnerRow>, DomainError> {
        sqlx::query_as(&format!(
            "SELECT {PARTNER_COLUMNS} FROM ocm.partners p
              WHERE p.tenant_id = auth.current_tenant_id() AND p.host = $1"
        ))
        .bind(host)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner", e))
    }

    /// Add a partner, or revive one that was removed. `None` when the host
    /// is already a partner (active or suspended).
    pub async fn add_partner(
        &self,
        host: &str,
        display_name: &str,
        expires_at: Option<DateTime<Utc>>,
        discovery: &PeerDiscovery,
        by: Uuid,
    ) -> Result<Option<CountedPartnerRow>, DomainError> {
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO ocm.partners
                    (host, display_name, expires_at, end_point_path, webdav_path,
                     api_version, provider, capabilities, invite_accept_dialog,
                     checked_at, last_ok_at, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now(), now(), $10)
             ON CONFLICT (tenant_id, host) DO UPDATE SET
                    display_name         = EXCLUDED.display_name,
                    status               = 'active',
                    expires_at           = EXCLUDED.expires_at,
                    end_point_path       = EXCLUDED.end_point_path,
                    webdav_path          = EXCLUDED.webdav_path,
                    api_version          = EXCLUDED.api_version,
                    provider             = EXCLUDED.provider,
                    capabilities         = EXCLUDED.capabilities,
                    invite_accept_dialog = EXCLUDED.invite_accept_dialog,
                    checked_at           = now(),
                    last_ok_at           = now(),
                    last_error           = NULL,
                    created_by           = EXCLUDED.created_by,
                    created_at           = now(),
                    updated_at           = now()
              WHERE ocm.partners.status = 'removed'
             RETURNING id",
        )
        .bind(host)
        .bind(display_name)
        .bind(expires_at)
        .bind(&discovery.end_point_path)
        .bind(&discovery.webdav_path)
        .bind(&discovery.api_version)
        .bind(discovery.provider.as_deref().unwrap_or(""))
        .bind(&discovery.capabilities)
        .bind(&discovery.invite_accept_dialog)
        .bind(by)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("add partner", e))?;
        match id {
            Some(id) => self.counted_partner(id).await,
            None => Ok(None),
        }
    }

    /// Change the name and the end of trust. `false` when there is no such
    /// partner (or it was removed).
    pub async fn update_partner(
        &self,
        id: Uuid,
        display_name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.partners
                SET display_name = $2, expires_at = $3, updated_at = now()
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND status <> 'removed'",
        )
        .bind(id)
        .bind(display_name)
        .bind(expires_at)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("update partner", e))
    }

    /// Suspend (`suspended`) or resume (`active`). One committed UPDATE is
    /// the whole revocation: every door reads the status on each request.
    pub async fn set_partner_suspended(
        &self,
        id: Uuid,
        suspended: bool,
    ) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.partners
                SET status = CASE WHEN $2 THEN 'suspended' ELSE 'active' END,
                    updated_at = now()
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND status <> 'removed'",
        )
        .bind(id)
        .bind(suspended)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("suspend partner", e))
    }

    /// Record what the last look at the partner's own description found.
    /// A removed partner is not written to: it is off the list, and a
    /// check that was under way when it was removed must not make it look
    /// looked-after. `updated_at` stays as it is: it says when an
    /// administrator last changed the entry, and [`Self::drop_unproved`]
    /// counts from it.
    pub async fn record_partner_check(
        &self,
        id: Uuid,
        outcome: Result<&PeerDiscovery, &str>,
    ) -> Result<(), DomainError> {
        let query = match outcome {
            Ok(d) => sqlx::query(
                "UPDATE ocm.partners
                    SET end_point_path = $2, webdav_path = $3, api_version = $4,
                        provider = $5, capabilities = $6, invite_accept_dialog = $7,
                        checked_at = now(), last_ok_at = now(), last_error = NULL
                  WHERE tenant_id = auth.current_tenant_id() AND id = $1
                    AND status <> 'removed'",
            )
            .bind(id)
            .bind(&d.end_point_path)
            .bind(&d.webdav_path)
            .bind(&d.api_version)
            .bind(d.provider.as_deref().unwrap_or(""))
            .bind(&d.capabilities)
            .bind(&d.invite_accept_dialog),
            Err(message) => sqlx::query(
                "UPDATE ocm.partners
                    SET checked_at = now(), last_error = left($2, 300)
                  WHERE tenant_id = auth.current_tenant_id() AND id = $1
                    AND status <> 'removed'",
            )
            .bind(id)
            .bind(message),
        };
        query
            .execute(self.pool.as_ref())
            .await
            .map(|_| ())
            .map_err(|e| Self::err("record partner check", e))
    }

    /// Remove a partner: one transaction that ends all access and deletes
    /// what was exchanged.
    ///
    /// The first statement alone ends access (every door refuses a partner
    /// that is not `active`); the rest is cleanup that must not be left
    /// half done, hence the transaction.
    ///
    /// The stand-in accounts are neither deleted (files their people
    /// uploaded keep their "created by") nor switched off. Nothing needs
    /// them off: the door, a new share and an incoming offer each ask
    /// whether the partner is usable before they look at the account, and
    /// the grants, records and contacts are gone. And `auth.users.active`
    /// has to keep one meaning for such an account, "an administrator
    /// switched this person off": when removal set it too, adding the
    /// partner again could not tell the two apart and switched everyone
    /// back on.
    ///
    /// Returns the number of grants removed, or `None` when there is no
    /// such partner.
    pub async fn remove_partner(&self, id: Uuid) -> Result<Option<u64>, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| Self::err("remove partner", e))?;
        let marked = sqlx::query(
            "UPDATE ocm.partners SET status = 'removed', updated_at = now()
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND status <> 'removed'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Self::err("remove partner", e))?;
        if marked.rows_affected() == 0 {
            return Ok(None);
        }
        // Grants first, then the share records that back them: the other
        // order would leave, for a moment, grants the trigger would refuse.
        let grants_removed = sqlx::query(
            "DELETE FROM storage.role_grants g
              WHERE g.tenant_id = auth.current_tenant_id()
                AND g.subject_type = 'user'
                AND g.subject_id IN (SELECT user_id FROM ocm.remote_users
                                      WHERE tenant_id = auth.current_tenant_id()
                                        AND partner_id = $1)",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Self::err("remove partner", e))?
        .rows_affected();
        for statement in [
            "DELETE FROM ocm.sent_shares
              WHERE tenant_id = auth.current_tenant_id() AND partner_id = $1",
            "DELETE FROM ocm.received_shares
              WHERE tenant_id = auth.current_tenant_id() AND partner_id = $1",
            "DELETE FROM ocm.invites
              WHERE tenant_id = auth.current_tenant_id() AND partner_id = $1",
            "DELETE FROM ocm.contacts c
              WHERE c.tenant_id = auth.current_tenant_id()
                AND c.remote_user_id IN (SELECT user_id FROM ocm.remote_users
                                          WHERE tenant_id = auth.current_tenant_id()
                                            AND partner_id = $1)",
        ] {
            sqlx::query(statement)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Self::err("remove partner", e))?;
        }
        tx.commit()
            .await
            .map_err(|e| Self::err("remove partner", e))?;
        Ok(Some(grants_removed))
    }

    // ── People of a partner ────────────────────────────────────────────

    pub async fn remote_user(&self, user_id: Uuid) -> Result<Option<RemoteUserRow>, DomainError> {
        sqlx::query_as(&format!(
            "{REMOTE_USER_SELECT}
              WHERE r.tenant_id = auth.current_tenant_id() AND r.user_id = $1"
        ))
        .bind(user_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner person", e))
    }

    pub async fn remote_user_by_identity(
        &self,
        partner_id: Uuid,
        remote_id: &str,
    ) -> Result<Option<RemoteUserRow>, DomainError> {
        sqlx::query_as(&format!(
            "{REMOTE_USER_SELECT}
              WHERE r.tenant_id = auth.current_tenant_id()
                AND r.partner_id = $1 AND r.remote_id = $2"
        ))
        .bind(partner_id)
        .bind(remote_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner person", e))
    }

    /// The stand-in account for a partner's person, by the identity it
    /// was created with. Finds an account whose satellite row was never
    /// written (a failure between the two inserts).
    pub async fn ocm_account_id(
        &self,
        partner_host: &str,
        remote_id: &str,
    ) -> Result<Option<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT id FROM auth.users
              WHERE tenant_id = auth.current_tenant_id()
                AND federation_kind = 'ocm'
                AND federation_issuer = $1 AND federation_subject = $2",
        )
        .bind(partner_host)
        .bind(remote_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read partner person", e))
    }

    /// Write the satellite row. A second writer for the same person
    /// changes nothing: the name the partner first gave stands, so a later
    /// caller cannot rename someone other members already know.
    pub async fn insert_remote_user(
        &self,
        user_id: Uuid,
        partner_id: Uuid,
        remote_id: &str,
        display_name: &str,
        email: &str,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO ocm.remote_users (user_id, partner_id, remote_id, display_name, email)
             VALUES ($1, $2, $3, left($4, 200), left($5, 320))
             ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(partner_id)
        .bind(remote_id)
        .bind(display_name)
        .bind(email)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| Self::err("write partner person", e))
    }

    // ── Contacts ───────────────────────────────────────────────────────

    pub async fn add_contact(&self, owner: Uuid, remote_user: Uuid) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO ocm.contacts (owner_id, remote_user_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(owner)
        .bind(remote_user)
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| Self::err("add contact", e))
    }

    pub async fn is_contact(&self, owner: Uuid, remote_user: Uuid) -> Result<bool, DomainError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ocm.contacts
                             WHERE tenant_id = auth.current_tenant_id()
                               AND owner_id = $1 AND remote_user_id = $2)",
        )
        .bind(owner)
        .bind(remote_user)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read contact", e))
    }

    /// A member's contacts, by name.
    pub async fn list_contacts(&self, owner: Uuid) -> Result<Vec<RemoteUserRow>, DomainError> {
        sqlx::query_as(&format!(
            "{REMOTE_USER_SELECT}
              JOIN ocm.contacts c ON c.remote_user_id = r.user_id AND c.tenant_id = r.tenant_id
              WHERE r.tenant_id = auth.current_tenant_id() AND c.owner_id = $1
                AND p.status <> 'removed'
              ORDER BY lower(r.display_name), r.remote_id"
        ))
        .bind(owner)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list contacts", e))
    }

    pub async fn remove_contact(
        &self,
        owner: Uuid,
        remote_user: Uuid,
    ) -> Result<bool, DomainError> {
        sqlx::query(
            "DELETE FROM ocm.contacts
              WHERE tenant_id = auth.current_tenant_id()
                AND owner_id = $1 AND remote_user_id = $2",
        )
        .bind(owner)
        .bind(remote_user)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("remove contact", e))
    }

    // ── Invitations ────────────────────────────────────────────────────

    pub async fn create_invite(
        &self,
        owner: Uuid,
        partner_id: Uuid,
        token_hash: &[u8],
        note: &str,
    ) -> Result<Uuid, DomainError> {
        sqlx::query_scalar(
            "INSERT INTO ocm.invites (owner_id, partner_id, token_hash, note, expires_at)
             VALUES ($1, $2, $3, left($4, 200), now() + make_interval(hours => $5))
             RETURNING id",
        )
        .bind(owner)
        .bind(partner_id)
        .bind(token_hash)
        .bind(note)
        .bind(INVITE_TTL_HOURS)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("create invitation", e))
    }

    /// A member's open invitations, newest first.
    pub async fn list_invites(&self, owner: Uuid) -> Result<Vec<InviteRow>, DomainError> {
        sqlx::query_as(
            "SELECT i.id, i.partner_id, p.host AS partner_host, p.display_name AS partner_name,
                    i.note, i.expires_at, i.created_at
               FROM ocm.invites i
               JOIN ocm.partners p ON p.id = i.partner_id AND p.tenant_id = i.tenant_id
              WHERE i.tenant_id = auth.current_tenant_id()
                AND i.owner_id = $1 AND i.expires_at > now()
              ORDER BY i.created_at DESC",
        )
        .bind(owner)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list invitations", e))
    }

    /// How many invitations a member has open (a cap against filling the
    /// table).
    pub async fn count_open_invites(&self, owner: Uuid) -> Result<i64, DomainError> {
        sqlx::query_scalar(
            "SELECT count(*) FROM ocm.invites
              WHERE tenant_id = auth.current_tenant_id()
                AND owner_id = $1 AND expires_at > now()",
        )
        .bind(owner)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("count invitations", e))
    }

    pub async fn delete_invite(&self, owner: Uuid, id: Uuid) -> Result<bool, DomainError> {
        sqlx::query(
            "DELETE FROM ocm.invites
              WHERE tenant_id = auth.current_tenant_id() AND owner_id = $1 AND id = $2",
        )
        .bind(owner)
        .bind(id)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("delete invitation", e))
    }

    /// Who issued the open invitation with this token for this partner.
    /// A read: nothing is used up. It lets the caller prepare what a
    /// redemption needs (the person's stand-in account) for a request
    /// that has shown a valid code, before [`Self::redeem_invite`].
    pub async fn open_invite(
        &self,
        token_hash: &[u8],
        partner_id: Uuid,
    ) -> Result<Option<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT owner_id FROM ocm.invites
              WHERE tenant_id = auth.current_tenant_id()
                AND token_hash = $1 AND partner_id = $2 AND expires_at > now()",
        )
        .bind(token_hash)
        .bind(partner_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read invitation", e))
    }

    /// Redeem an invitation: delete the open invitation with this token
    /// that was issued for this partner, and make `remote_user` a contact
    /// of whoever issued it. One transaction, so the two happen together
    /// or not at all.
    ///
    /// The delete decides: of any number of servers asking at once exactly
    /// one gets the row, so a token makes one contact. And the invitation
    /// is used up only when the contact exists: when the contact cannot be
    /// written, or the request is dropped on the way, the transaction
    /// rolls back and the code is still good. It used to be deleted first,
    /// in a statement of its own, and a failure after that left a spent
    /// code and no contact on either side.
    ///
    /// `None`: no such open invitation (never made, used, run out, or made
    /// for another partner).
    pub async fn redeem_invite(
        &self,
        token_hash: &[u8],
        partner_id: Uuid,
        remote_user: Uuid,
    ) -> Result<Option<Uuid>, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| Self::err("redeem invitation", e))?;
        let owner: Option<Uuid> = sqlx::query_scalar(
            "DELETE FROM ocm.invites
              WHERE tenant_id = auth.current_tenant_id()
                AND token_hash = $1 AND partner_id = $2 AND expires_at > now()
             RETURNING owner_id",
        )
        .bind(token_hash)
        .bind(partner_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Self::err("redeem invitation", e))?;
        let Some(owner) = owner else {
            return Ok(None);
        };
        sqlx::query(
            "INSERT INTO ocm.contacts (owner_id, remote_user_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(owner)
        .bind(remote_user)
        .execute(&mut *tx)
        .await
        .map_err(|e| Self::err("redeem invitation", e))?;
        tx.commit()
            .await
            .map_err(|e| Self::err("redeem invitation", e))?;
        Ok(Some(owner))
    }

    // ── Shares sent ────────────────────────────────────────────────────

    pub async fn sent_share_for_pair(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        remote_user: Uuid,
    ) -> Result<Option<SentShareRow>, DomainError> {
        sqlx::query_as(
            "SELECT id, resource_type, resource_id, remote_user_id, partner_id, shared_by,
                    delivered_at, created_at
               FROM ocm.sent_shares
              WHERE tenant_id = auth.current_tenant_id()
                AND resource_type = $1 AND resource_id = $2 AND remote_user_id = $3",
        )
        .bind(resource_type)
        .bind(resource_id)
        .bind(remote_user)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read sent share", e))
    }

    /// Record a share about to be sent. `false` when the pair already has
    /// a record, which a caller that has just looked and found none reads
    /// as another send of the same share at this very moment: it answers
    /// "already being shared" (409) and changes nothing. (A share that is
    /// already in force is a role change, decided before this is called.)
    pub async fn insert_sent_share(&self, share: NewSentShare<'_>) -> Result<bool, DomainError> {
        let NewSentShare {
            id,
            resource_type,
            resource_id,
            remote_user,
            partner_id,
            shared_by,
            secret_hash,
        } = share;
        sqlx::query(
            "INSERT INTO ocm.sent_shares
                    (id, resource_type, resource_id, remote_user_id, partner_id,
                     shared_by, secret_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (tenant_id, resource_type, resource_id, remote_user_id) DO NOTHING",
        )
        .bind(id)
        .bind(resource_type)
        .bind(resource_id)
        .bind(remote_user)
        .bind(partner_id)
        .bind(shared_by)
        .bind(secret_hash)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("record sent share", e))
    }

    /// The partner acknowledged the share. `false` when there is no share
    /// left to acknowledge: its record is gone (the partner was removed,
    /// or the pass took an old unacknowledged record back), or its grant
    /// is (whoever shared it removed the person again) while the partner
    /// was being told. Both halves are asked for, as at the door
    /// ([`Self::door_lookup`]): a share whose grant is gone opens nothing,
    /// and the caller must not report it as sent.
    pub async fn mark_sent_delivered(&self, id: Uuid) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.sent_shares s SET delivered_at = now()
              WHERE s.tenant_id = auth.current_tenant_id() AND s.id = $1
                AND EXISTS (
                    SELECT 1 FROM storage.role_grants g
                     WHERE g.tenant_id = s.tenant_id
                       AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
                       AND g.resource_type = s.resource_type
                       AND g.resource_id = s.resource_id
                       AND (g.expires_at IS NULL OR g.expires_at > now()))",
        )
        .bind(id)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("mark sent share delivered", e))
    }

    /// Take back the share `id`: the grant for its pair, then its record,
    /// in one transaction. `false`, and nothing touched, when there is no
    /// such record any more: somebody else took it back first, and a
    /// grant the pair has by now belongs to a newer share.
    ///
    /// The record is locked first, so that of two callers at the same
    /// moment one takes the share back and the other finds it gone.
    pub async fn revert_sent_share(&self, id: Uuid) -> Result<bool, DomainError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| Self::err("take back sent share", e))?;
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM ocm.sent_shares
              WHERE tenant_id = auth.current_tenant_id() AND id = $1
                FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Self::err("take back sent share", e))?;
        if found.is_none() {
            return Ok(false);
        }
        sqlx::query(
            "DELETE FROM storage.role_grants g
              USING ocm.sent_shares s
              WHERE s.tenant_id = auth.current_tenant_id() AND s.id = $1
                AND g.tenant_id = s.tenant_id
                AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
                AND g.resource_type = s.resource_type AND g.resource_id = s.resource_id",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Self::err("take back sent share", e))?;
        sqlx::query(
            "DELETE FROM ocm.sent_shares
              WHERE tenant_id = auth.current_tenant_id() AND id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Self::err("take back sent share", e))?;
        tx.commit()
            .await
            .map(|()| true)
            .map_err(|e| Self::err("take back sent share", e))
    }

    /// Everything the `/ocm/dav` door needs to decide, in one statement,
    /// uncached, on every request: the share record, its partner, the
    /// stand-in account and the live grant for exactly this pair.
    ///
    /// This statement, not the authorization engine's cache, is what makes
    /// suspending a partner, switching a person off, removing the grant or
    /// letting it expire take effect on the very next request.
    pub async fn door_lookup(&self, share_id: Uuid) -> Result<Option<DoorRow>, DomainError> {
        sqlx::query_as(
            "SELECT s.secret_hash, s.resource_type, s.resource_id, s.remote_user_id,
                    s.partner_id, p.host AS partner_host,
                    (p.status = 'active'
                     AND (p.expires_at IS NULL OR p.expires_at > now())) AS partner_usable,
                    (u.active AND COALESCE(m.state = 'active', false)) AS user_active,
                    (g.id IS NOT NULL
                     AND (g.expires_at IS NULL OR g.expires_at > now())) AS grant_live,
                    g.role::text AS role
               FROM ocm.sent_shares s
               JOIN ocm.partners p ON p.id = s.partner_id AND p.tenant_id = s.tenant_id
               JOIN auth.users u ON u.id = s.remote_user_id AND u.tenant_id = s.tenant_id
               LEFT JOIN auth.tenant_memberships m
                      ON m.user_id = u.id AND m.tenant_id = u.tenant_id
               LEFT JOIN storage.role_grants g
                      ON g.tenant_id = s.tenant_id
                     AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
                     AND g.resource_type = s.resource_type AND g.resource_id = s.resource_id
              WHERE s.tenant_id = auth.current_tenant_id() AND s.id = $1",
        )
        .bind(share_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read share for the partner door", e))
    }

    // ── Shares received ────────────────────────────────────────────────

    /// Store an incoming share as `unverified`, due for its first proof
    /// attempt at once.
    pub async fn insert_received(
        &self,
        share: &NewReceivedShare<'_>,
    ) -> Result<ReceivedInsert, DomainError> {
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO ocm.received_shares
                    (partner_id, provider_id, recipient_id, sender_user_id, name,
                     resource_type, can_write, dav_path, secret_sealed, secret_hash,
                     expires_at, next_probe_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now())
             ON CONFLICT DO NOTHING
             RETURNING id",
        )
        .bind(share.partner_id)
        .bind(share.provider_id)
        .bind(share.recipient_id)
        .bind(share.sender_user_id)
        .bind(share.name)
        .bind(share.resource_type)
        .bind(share.can_write)
        .bind(share.dav_path)
        .bind(share.secret_sealed)
        .bind(share.secret_hash)
        .bind(share.expires_at)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("store received share", e))?;
        if let Some(id) = id {
            return Ok(ReceivedInsert::Stored(id));
        }
        // Kept out by one of the two rules (one id, one secret, per
        // partner): say which. At most two rows can stand in the way.
        let existing: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT provider_id, secret_hash FROM ocm.received_shares
              WHERE tenant_id = auth.current_tenant_id() AND partner_id = $1
                AND (provider_id = $2 OR secret_hash = $3)",
        )
        .bind(share.partner_id)
        .bind(share.provider_id)
        .bind(share.secret_hash)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("store received share", e))?;
        let same_id = existing.iter().find(|(id, _)| id == share.provider_id);
        Ok(match same_id {
            Some((_, hash)) if hash == share.secret_hash => ReceivedInsert::Repeat,
            Some(_) => ReceivedInsert::Conflict,
            None if !existing.is_empty() => ReceivedInsert::SecretReused,
            // Gone again between the two statements: the sender may repeat.
            None => ReceivedInsert::Repeat,
        })
    }

    /// Offers from this partner still waiting for proof, and how many of
    /// them are for `recipient`. Anyone who can reach the server can make
    /// such a row in a partner's name for a pair it knows, so both are
    /// capped: the recipient's count, so that one known pair cannot use up
    /// what the whole partner may have waiting, and the partner's, so that
    /// many known pairs cannot fill the table.
    pub async fn count_unverified(
        &self,
        partner_id: Uuid,
        recipient: Uuid,
    ) -> Result<UnprovedCounts, DomainError> {
        sqlx::query_as(
            "SELECT count(*) AS from_partner,
                    count(*) FILTER (WHERE recipient_id = $2) AS for_recipient
               FROM ocm.received_shares
              WHERE tenant_id = auth.current_tenant_id()
                AND partner_id = $1 AND state = 'unverified'",
        )
        .bind(partner_id)
        .bind(recipient)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("count received shares", e))
    }

    /// Proved shares from one sender that `recipient` has not answered
    /// yet. Each one is a line in the recipient's list and a notification,
    /// so a sender gets a limited number of them.
    pub async fn count_waiting(&self, recipient: Uuid, sender: Uuid) -> Result<i64, DomainError> {
        sqlx::query_scalar(
            "SELECT count(*) FROM ocm.received_shares
              WHERE tenant_id = auth.current_tenant_id()
                AND recipient_id = $1 AND sender_user_id = $2 AND state = 'pending'",
        )
        .bind(recipient)
        .bind(sender)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("count received shares", e))
    }

    /// Correct what is shown about a received share: whether the sender's
    /// server takes changes through it. `true` when the stored value
    /// changed. A hint only; see `ocm.received_shares.can_write`.
    pub async fn set_received_can_write(
        &self,
        id: Uuid,
        can_write: bool,
    ) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.received_shares SET can_write = $2
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND can_write <> $2",
        )
        .bind(id)
        .bind(can_write)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("correct received share", e))
    }

    /// INTERNAL (the proof step): a received share by id alone. Never
    /// reachable from a request that names an id.
    pub async fn received_by_id(&self, id: Uuid) -> Result<Option<ReceivedShareRow>, DomainError> {
        sqlx::query_as(&format!(
            "{RECEIVED_SELECT}
              WHERE v.tenant_id = auth.current_tenant_id() AND v.id = $1"
        ))
        .bind(id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read received share", e))
    }

    /// One of the caller's own received shares, proved ones only.
    pub async fn received_for(
        &self,
        id: Uuid,
        recipient: Uuid,
    ) -> Result<Option<ReceivedShareRow>, DomainError> {
        sqlx::query_as(&format!(
            "{RECEIVED_SELECT}
              WHERE v.tenant_id = auth.current_tenant_id()
                AND v.id = $1 AND v.recipient_id = $2 AND v.state <> 'unverified'"
        ))
        .bind(id)
        .bind(recipient)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("read received share", e))
    }

    /// The caller's received shares (proved ones), newest first. Shares of
    /// a suspended partner are listed and marked, not hidden: the member
    /// should see why they stopped working.
    pub async fn list_received(
        &self,
        recipient: Uuid,
    ) -> Result<Vec<ReceivedShareRow>, DomainError> {
        sqlx::query_as(&format!(
            "{RECEIVED_SELECT}
              WHERE v.tenant_id = auth.current_tenant_id()
                AND v.recipient_id = $1 AND v.state <> 'unverified'
                AND p.status <> 'removed'
              ORDER BY v.created_at DESC, v.id"
        ))
        .bind(recipient)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list received shares", e))
    }

    /// The sender proved it issued the secret: show the share to its
    /// recipient. `false` when it was not waiting any more.
    pub async fn promote_verified(&self, id: Uuid) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.received_shares
                SET state = 'pending', next_probe_at = NULL, last_ok_at = now(),
                    last_error = NULL, last_error_at = NULL
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND state = 'unverified'",
        )
        .bind(id)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("show received share", e))
    }

    /// A proof attempt failed: count it and say when to try again.
    pub async fn defer_proof(&self, id: Uuid, retry_in_secs: i32) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE ocm.received_shares
                SET probe_attempts = probe_attempts + 1,
                    next_probe_at = now() + make_interval(secs => $2)
              WHERE tenant_id = auth.current_tenant_id() AND id = $1 AND state = 'unverified'",
        )
        .bind(id)
        .bind(f64::from(retry_in_secs))
        .execute(self.pool.as_ref())
        .await
        .map(|_| ())
        .map_err(|e| Self::err("defer proof", e))
    }

    /// INTERNAL (housekeeping): unproved shares whose next attempt is due,
    /// of partners that may be used right now. A proof is a call to the
    /// partner's server, and a suspended or expired partner gets none:
    /// its offers wait where they are until it is resumed.
    pub async fn due_for_proof(&self, limit: i64) -> Result<Vec<Uuid>, DomainError> {
        sqlx::query_scalar(
            "SELECT v.id FROM ocm.received_shares v
               JOIN ocm.partners p ON p.id = v.partner_id AND p.tenant_id = v.tenant_id
              WHERE v.tenant_id = auth.current_tenant_id()
                AND v.state = 'unverified' AND v.next_probe_at <= now()
                AND p.status = 'active'
                AND (p.expires_at IS NULL OR p.expires_at > now())
              ORDER BY v.next_probe_at
              LIMIT $1",
        )
        .bind(limit)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::err("list unproved shares", e))
    }

    pub async fn accept_received(&self, id: Uuid, recipient: Uuid) -> Result<bool, DomainError> {
        sqlx::query(
            "UPDATE ocm.received_shares SET state = 'accepted'
              WHERE tenant_id = auth.current_tenant_id()
                AND id = $1 AND recipient_id = $2 AND state IN ('pending', 'accepted')",
        )
        .bind(id)
        .bind(recipient)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("accept received share", e))
    }

    /// Decline or remove: the row goes. Only the recipient's own act (or
    /// removing the partner) deletes a received share; a refusal from the
    /// partner's server never does.
    pub async fn delete_received(&self, id: Uuid, recipient: Uuid) -> Result<bool, DomainError> {
        sqlx::query(
            "DELETE FROM ocm.received_shares
              WHERE tenant_id = auth.current_tenant_id()
                AND id = $1 AND recipient_id = $2 AND state <> 'unverified'",
        )
        .bind(id)
        .bind(recipient)
        .execute(self.pool.as_ref())
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| Self::err("remove received share", e))
    }

    /// Remember how the last use of a received share went. A failure is
    /// shown to the member and changes nothing else.
    pub async fn record_received_use(
        &self,
        id: Uuid,
        outcome: Result<(), &str>,
    ) -> Result<(), DomainError> {
        let query = match outcome {
            Ok(()) => sqlx::query(
                "UPDATE ocm.received_shares
                    SET last_ok_at = now(), last_error = NULL, last_error_at = NULL
                  WHERE tenant_id = auth.current_tenant_id() AND id = $1
                    AND (last_error IS NOT NULL
                         OR last_ok_at IS NULL
                         OR last_ok_at < now() - interval '5 minutes')",
            )
            .bind(id),
            Err(message) => sqlx::query(
                "UPDATE ocm.received_shares
                    SET last_error = left($2, 300), last_error_at = now()
                  WHERE tenant_id = auth.current_tenant_id() AND id = $1",
            )
            .bind(id)
            .bind(message),
        };
        query
            .execute(self.pool.as_ref())
            .await
            .map(|_| ())
            .map_err(|e| Self::err("record received share use", e))
    }

    // ── Housekeeping ───────────────────────────────────────────────────

    /// Active tenants that have a partner. Platform scope: it names
    /// tenants, nothing more.
    pub async fn tenants_with_partners(&self) -> Result<Vec<TenantId>, DomainError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT t.id FROM auth.tenants t
              WHERE t.state = 'active'
                AND EXISTS (SELECT 1 FROM ocm.partners p WHERE p.tenant_id = t.id)
              ORDER BY t.id",
        )
        .fetch_all(self.maintenance_pool.as_ref())
        .await
        .map_err(|e| Self::err("list tenants with partners", e))?;
        Ok(ids.into_iter().map(TenantId).collect())
    }

    /// The fingerprints of the keys that sealed the secrets stored here:
    /// the first 8 bytes of every `secret_sealed`, each once
    /// (`ocm_secrets`). Platform scope: the key is the server's, so the
    /// question is about every tenant's rows at once. Asked once, at
    /// start, before the key is loaded: a server that holds sealed
    /// secrets must not make itself a new key.
    pub async fn sealed_key_fingerprints(&self) -> Result<Vec<Vec<u8>>, DomainError> {
        sqlx::query_scalar(
            "SELECT DISTINCT substring(secret_sealed FROM 1 FOR 8)
               FROM ocm.received_shares
              ORDER BY 1",
        )
        .fetch_all(self.maintenance_pool.as_ref())
        .await
        .map_err(|e| Self::err("read the keys of sealed secrets", e))
    }

    /// One tenant's housekeeping, SQL only. No access decision waits for
    /// it: the door and the proxy decide from live rows on every request.
    ///
    /// * a sent share the partner never acknowledged within
    ///   [`UNDELIVERED_REVERT_MINUTES`] (the process stopped between
    ///   recording it and hearing back) is taken back, grant and record;
    /// * a share record whose grant is gone (revoked, expired and purged,
    ///   file deleted) is removed, so the pair can be shared again;
    /// * a grant to a partner's person with no share record is removed;
    /// * expired invitations are deleted.
    ///
    /// Offers that never proved themselves go in a statement of their
    /// own, [`Self::drop_unproved`].
    ///
    /// The age conditions keep it clear of a send in progress, which
    /// records the share a moment before it writes the grant.
    ///
    /// Each statement commits on its own, and one that fails does not
    /// keep the others from running: the answer is what WAS removed, and
    /// the first failure next to it. They used to be chained so that
    /// a failure in a later one threw the earlier ones' numbers away, and
    /// grants were removed with no line in the audit log. What a failed
    /// statement left is still there for the next pass.
    pub async fn sweep(&self) -> (SweepCounts, Option<DomainError>) {
        self.sweep_with(&SWEEP_STATEMENTS).await
    }

    /// [`Self::sweep`] over the statements given (a test puts one that
    /// fails among them). Each answers one number: the rows it removed.
    async fn sweep_with(&self, statements: &[&str; 4]) -> (SweepCounts, Option<DomainError>) {
        let pool = self.maintenance_pool.as_ref();
        let mut removed = [0_u64; 4];
        let mut first_error = None;
        for (slot, sql) in removed.iter_mut().zip(statements) {
            match sqlx::query_scalar::<_, i64>(sql).fetch_one(pool).await {
                Ok(rows) => *slot = u64::try_from(rows).unwrap_or(0),
                Err(e) => {
                    first_error.get_or_insert_with(|| Self::err("housekeeping", e));
                }
            }
        }
        let [
            undelivered_reverted,
            share_records_without_grant,
            grants_without_share_record,
            expired_invites,
        ] = removed;
        (
            SweepCounts {
                undelivered_reverted,
                share_records_without_grant,
                grants_without_share_record,
                expired_invites,
            },
            first_error,
        )
    }

    /// Drop the offers that did not prove themselves within
    /// [`UNVERIFIED_KEEP_MINUTES`], and say which. The other half of
    /// housekeeping, next to [`Self::sweep`]: here each row is named,
    /// because each is somebody using a contact's name (or a partner that
    /// does not serve what it offers), and the audit log has to say whose
    /// and to whom.
    ///
    /// Only offers of partners that may be used right now. A suspended or
    /// expired partner is not asked for its proof ([`Self::due_for_proof`]),
    /// so running out of time says nothing about it: its offers wait.
    /// Their time starts again when the administrator changes the partner
    /// (`updated_at`: resumed, or given a later end date), or a pause
    /// longer than the limit would end with every one of them dropped on
    /// the first pass, after one try at best.
    pub async fn drop_unproved(&self) -> Result<Vec<DroppedOffer>, DomainError> {
        sqlx::query_as::<_, DroppedOffer>(
            "DELETE FROM ocm.received_shares v
              USING ocm.partners p
              WHERE v.tenant_id = auth.current_tenant_id()
                AND p.id = v.partner_id AND p.tenant_id = v.tenant_id
                AND p.status = 'active'
                AND (p.expires_at IS NULL OR p.expires_at > now())
                AND v.state = 'unverified'
                AND GREATEST(v.created_at, p.updated_at) < now() - make_interval(mins => $1)
             RETURNING v.id, v.partner_id, v.sender_user_id, v.recipient_id, v.probe_attempts",
        )
        .bind(UNVERIFIED_KEEP_MINUTES)
        .fetch_all(self.maintenance_pool.as_ref())
        .await
        .map_err(|e| Self::err("drop unproved offers", e))
    }
}

/// [`OcmPgRepository::sweep`]'s statements, in the order of
/// [`SweepCounts`]' fields. Each removes rows and answers how many.
const SWEEP_STATEMENTS: [&str; 4] = [
    // Grant, then record, as one statement each way would race a
    // concurrent role change; a CTE keeps them one snapshot. The number
    // is the share records taken back: a record whose grant was never
    // written, or is already gone, is taken back too and counts.
    "WITH stale AS (
         DELETE FROM ocm.sent_shares
          WHERE tenant_id = auth.current_tenant_id()
            AND delivered_at IS NULL
            AND created_at < now() - interval '5 minutes'
         RETURNING tenant_id, resource_type, resource_id, remote_user_id
     ), gone AS (
         DELETE FROM storage.role_grants g
          USING stale s
          WHERE g.tenant_id = s.tenant_id
            AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
            AND g.resource_type = s.resource_type AND g.resource_id = s.resource_id
         RETURNING 1
     )
     SELECT count(*) FROM stale",
    "WITH gone AS (
         DELETE FROM ocm.sent_shares s
          WHERE s.tenant_id = auth.current_tenant_id()
            AND s.created_at < now() - interval '5 minutes'
            AND NOT EXISTS (
                SELECT 1 FROM storage.role_grants g
                 WHERE g.tenant_id = s.tenant_id
                   AND g.subject_type = 'user' AND g.subject_id = s.remote_user_id
                   AND g.resource_type = s.resource_type
                   AND g.resource_id = s.resource_id
                   AND (g.expires_at IS NULL OR g.expires_at > now()))
         RETURNING 1
     )
     SELECT count(*) FROM gone",
    "WITH gone AS (
         DELETE FROM storage.role_grants g
          USING auth.users u
          WHERE g.tenant_id = auth.current_tenant_id()
            AND g.subject_type = 'user' AND g.subject_id = u.id
            AND u.tenant_id = g.tenant_id AND u.federation_kind = 'ocm'
            AND NOT EXISTS (
                SELECT 1 FROM ocm.sent_shares s
                 WHERE s.tenant_id = g.tenant_id
                   AND s.remote_user_id = g.subject_id
                   AND s.resource_type = g.resource_type
                   AND s.resource_id = g.resource_id)
         RETURNING 1
     )
     SELECT count(*) FROM gone",
    "WITH gone AS (
         DELETE FROM ocm.invites
          WHERE tenant_id = auth.current_tenant_id() AND expires_at <= now()
         RETURNING 1
     )
     SELECT count(*) FROM gone",
];

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
pub(crate) mod integration_tests {
    //! The guarantees the services lean on and the scripted suites cannot
    //! race or reach from outside:
    //!
    //! - a partner's person holds nothing a share record does not back,
    //!   whoever writes the grant (the database refuses, not the service);
    //! - an invitation is redeemed once, by the partner it was made for,
    //!   within 24 hours, and is used up only together with the contact it
    //!   makes;
    //! - an offer shows up only once proved, and only its recipient can
    //!   answer it; one secret opens one share of a partner;
    //! - what a received share allows is a hint that can be corrected;
    //! - a sweep removes what has run out or lost its other half, leaves
    //!   everything else, and reports what it removed even when one
    //!   statement fails;
    //! - a grant's end date closes the partner door by itself;
    //! - removing a partner takes its people's access along in one step,
    //!   and leaves their accounts as an administrator set them;
    //! - an unproved offer of a partner that is suspended is not due.
    //!
    //! Outside any tenant scope the statements run as the default tenant.
    //! Each test seeds its own member, partner and person under its own
    //! tag, clearing what an earlier failed run left. The seeding helpers
    //! are `pub(crate)`: the partner service's own database test starts
    //! from the same rows.
    use super::*;
    use crate::integration_test_support::test_db_url;
    use sqlx::postgres::PgPoolOptions;

    /// Held by the tests that run a sweep. A sweep is the whole
    /// organization's, so one test's would take the rows another is about
    /// to sweep and count.
    static SWEEPING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    pub(crate) async fn pool() -> Arc<PgPool> {
        Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        )
    }

    pub(crate) struct Seed {
        pub(crate) repo: OcmPgRepository,
        pub(crate) member: Uuid,
        pub(crate) colleague: Uuid,
        pub(crate) partner: Uuid,
        /// The partner's `host[:port]`.
        pub(crate) host: String,
        pub(crate) person: Uuid,
        /// What the partner calls the person (`userID` on the wire).
        pub(crate) person_remote_id: String,
    }

    fn discovery() -> PeerDiscovery {
        PeerDiscovery {
            end_point_path: "/ocm".to_string(),
            webdav_path: None,
            api_version: "1.2.0".to_string(),
            provider: Some("OxiNimbus".to_string()),
            capabilities: vec!["protocol-object".to_string(), "invites".to_string()],
            invite_accept_dialog: None,
        }
    }

    async fn member(pool: &PgPool, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO auth.users (id, username, email, password_hash, role,
                                     storage_quota_bytes, storage_used_bytes)
             VALUES ($1, $2, $3, 'x', 'user', 0, 0)
             ON CONFLICT (tenant_id, username) DO UPDATE SET email = EXCLUDED.email
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(name)
        .bind(format!("{name}@test.local"))
        .fetch_one(pool)
        .await
        .expect("seed member")
    }

    /// Two members, a partner and one person there, all fresh for `tag`.
    pub(crate) async fn seed(pool: &Arc<PgPool>, tag: &str) -> Seed {
        let host = format!("ocm-it-{tag}.partner.example");
        let person_email = format!("ocm-it-{tag}@partner.invalid");
        let person_remote_id = format!("bo-{tag}");
        // Clear before seeding, in the order the keys allow: the grants
        // of this partner's people (no key ties them to the accounts),
        // the accounts (each takes its contact, share and offer rows
        // along), then the partner. By the partner's host, not by the
        // seeded address: a test may have let the service create further
        // people of this partner.
        for statement in [
            "DELETE FROM storage.role_grants WHERE subject_type = 'user'
               AND subject_id IN (SELECT id FROM auth.users
                                   WHERE federation_kind = 'ocm' AND federation_issuer = $1)",
            "DELETE FROM auth.users WHERE federation_kind = 'ocm' AND federation_issuer = $1",
        ] {
            sqlx::query(statement)
                .bind(&host)
                .execute(pool.as_ref())
                .await
                .expect("clear old person");
        }
        sqlx::query("DELETE FROM ocm.partners WHERE host = $1")
            .bind(&host)
            .execute(pool.as_ref())
            .await
            .expect("clear old partner");

        let repo = OcmPgRepository::new(pool.clone(), pool.clone());
        let member_id = member(pool, &format!("ocm-it-{tag}-a")).await;
        let colleague = member(pool, &format!("ocm-it-{tag}-b")).await;
        sqlx::query("DELETE FROM storage.role_grants WHERE granted_by = ANY($1)")
            .bind(vec![member_id, colleague])
            .execute(pool.as_ref())
            .await
            .expect("clear old grants");
        let partner = repo
            .add_partner(&host, "Borealis Ltd", None, &discovery(), member_id)
            .await
            .expect("add partner")
            .expect("the partner is new")
            .id;
        let person: Uuid = sqlx::query_scalar(
            "INSERT INTO auth.users (id, username, email, password_hash, role,
                                     storage_quota_bytes, storage_used_bytes, is_external,
                                     federation_kind, federation_issuer, federation_subject,
                                     given_name, family_name)
             VALUES ($1, NULL, $2, NULL, 'user', 0, 0, true, 'ocm', $3, $4, 'Bo Tanaka', $5)
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(&person_email)
        .bind(&host)
        .bind(&person_remote_id)
        .bind(format!("({host})"))
        .fetch_one(pool.as_ref())
        .await
        .expect("seed the partner's person");
        repo.insert_remote_user(person, partner, &person_remote_id, "Bo Tanaka", "")
            .await
            .expect("seed the person's record");
        Seed {
            repo,
            member: member_id,
            colleague,
            partner,
            host,
            person,
            person_remote_id,
        }
    }

    /// Write a grant the way any code path would, without the service.
    pub(crate) async fn grant(
        pool: &PgPool,
        subject: Uuid,
        resource_type: &str,
        resource: Uuid,
        role: &str,
        by: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO storage.role_grants
                    (subject_type, subject_id, resource_type, resource_id, role, granted_by)
             VALUES ('user', $1, $2, $3, $4::storage.grant_role, $5)
             ON CONFLICT (subject_type, subject_id, resource_type, resource_id)
             DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(subject)
        .bind(resource_type)
        .bind(resource)
        .bind(role)
        .bind(by)
        .execute(pool)
        .await
        .map(|_| ())
    }

    fn refused_by(result: Result<(), sqlx::Error>) -> String {
        match result {
            Err(sqlx::Error::Database(e)) => e.constraint().unwrap_or("(none)").to_string(),
            Err(other) => panic!("refused for another reason: {other}"),
            Ok(()) => panic!("the grant was written"),
        }
    }

    // A partner's person is an account, and a grant is a row: any path
    // that writes one (the share dialog, a batch, a group, a future door)
    // would give someone outside the organization access the partner
    // never learns about and the door never serves. The database refuses
    // what no share record backs, and anything but view or edit on a file
    // or a folder. An ordinary member is not affected.
    #[tokio::test]
    async fn a_partners_person_holds_only_what_a_share_record_backs() {
        let pool = pool().await;
        let s = seed(&pool, "grant").await;
        let file = Uuid::new_v4();

        assert_eq!(
            refused_by(grant(&pool, s.person, "file", file, "viewer", s.member).await),
            "role_grants_partner_share"
        );
        assert!(
            s.repo
                .insert_sent_share(NewSentShare {
                    id: Uuid::new_v4(),
                    resource_type: "file",
                    resource_id: file,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[7; 32]
                })
                .await
                .unwrap()
        );
        // One record per item and person: a second send finds the first.
        assert!(
            !s.repo
                .insert_sent_share(NewSentShare {
                    id: Uuid::new_v4(),
                    resource_type: "file",
                    resource_id: file,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[8; 32]
                })
                .await
                .unwrap()
        );
        grant(&pool, s.person, "file", file, "viewer", s.member)
            .await
            .expect("a backed view grant");
        grant(&pool, s.person, "file", file, "editor", s.member)
            .await
            .expect("a backed edit grant");

        // Raising the role past edit is refused even with the record.
        assert_eq!(
            refused_by(grant(&pool, s.person, "file", file, "owner", s.member).await),
            "role_grants_partner_shape"
        );
        // The record is for this file: it does not back the folder of the
        // same id, another file, or a drive.
        assert_eq!(
            refused_by(grant(&pool, s.person, "folder", file, "viewer", s.member).await),
            "role_grants_partner_share"
        );
        assert_eq!(
            refused_by(grant(&pool, s.person, "file", Uuid::new_v4(), "viewer", s.member).await),
            "role_grants_partner_share"
        );
        assert_eq!(
            refused_by(grant(&pool, s.person, "drive", Uuid::new_v4(), "viewer", s.member).await),
            "role_grants_partner_shape"
        );
        // Nor can an existing grant of someone else be pointed at them.
        let other = Uuid::new_v4();
        grant(&pool, s.colleague, "file", other, "owner", s.member)
            .await
            .expect("a member's grant is not this rule's business");
        let moved = sqlx::query(
            "UPDATE storage.role_grants SET subject_id = $1
              WHERE subject_id = $2 AND resource_id = $3",
        )
        .bind(s.person)
        .bind(s.colleague)
        .bind(other)
        .execute(pool.as_ref())
        .await
        .map(|_| ());
        assert_eq!(refused_by(moved), "role_grants_partner_shape");

        let held: i64 =
            sqlx::query_scalar("SELECT count(*) FROM storage.role_grants WHERE subject_id = $1")
                .bind(s.person)
                .fetch_one(pool.as_ref())
                .await
                .unwrap();
        assert_eq!(held, 1, "only the backed grant exists");
    }

    // An invitation is a bearer code. Redeeming it must be one atomic
    // step, or two servers asking at once would both become contacts of
    // the person who meant to invite one; and a code made for one partner
    // must be worthless to another, or approving a second partner would
    // let it use up the first one's invitations.
    //
    // And the code is used up only when the contact exists. It used to be
    // deleted in a statement of its own before the contact was written:
    // a failure between the two (the database, a dropped request) left
    // the member with a spent invitation and no contact, and the partner
    // with the answer "not valid any more" on its retry. A redemption
    // whose contact cannot be written is the stand-in for that here.
    #[tokio::test]
    async fn an_invitation_is_redeemed_once_and_only_by_its_partner() {
        let pool = pool().await;
        let s = seed(&pool, "invite").await;
        let other_partner = Uuid::new_v4();
        let code = [3u8; 32];

        s.repo
            .create_invite(s.member, s.partner, &code, "for Bo")
            .await
            .unwrap();
        assert_eq!(s.repo.count_open_invites(s.member).await.unwrap(), 1);
        assert_eq!(
            s.repo
                .redeem_invite(&code, other_partner, s.person)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            s.repo
                .redeem_invite(&[4u8; 32], s.partner, s.person)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            s.repo.open_invite(&code, other_partner).await.unwrap(),
            None
        );
        // Looking is not redeeming.
        assert_eq!(
            s.repo.open_invite(&code, s.partner).await.unwrap(),
            Some(s.member)
        );
        assert_eq!(s.repo.count_open_invites(s.member).await.unwrap(), 1);

        // A redemption that cannot make its contact (no such person here)
        // fails as a whole: the code is still open, nobody is a contact.
        let nobody = Uuid::new_v4();
        assert!(
            s.repo
                .redeem_invite(&code, s.partner, nobody)
                .await
                .is_err(),
            "a contact that cannot be written is an error, not a redemption"
        );
        assert_eq!(
            s.repo.open_invite(&code, s.partner).await.unwrap(),
            Some(s.member),
            "the invitation outlives a redemption that did not finish"
        );
        assert!(!s.repo.is_contact(s.member, s.person).await.unwrap());

        let (first, second) = tokio::join!(
            s.repo.redeem_invite(&code, s.partner, s.person),
            s.repo.redeem_invite(&code, s.partner, s.person)
        );
        let winners = [first.unwrap(), second.unwrap()];
        assert_eq!(
            winners.iter().filter(|w| **w == Some(s.member)).count(),
            1,
            "exactly one of two simultaneous redemptions succeeds: {winners:?}"
        );
        assert!(
            s.repo.is_contact(s.member, s.person).await.unwrap(),
            "and the contact is there with it"
        );
        assert_eq!(
            s.repo
                .redeem_invite(&code, s.partner, s.person)
                .await
                .unwrap(),
            None
        );
        assert_eq!(s.repo.count_open_invites(s.member).await.unwrap(), 0);

        // Past its time, 24 hours, it is as good as never made.
        let late = [5u8; 32];
        let id = s
            .repo
            .create_invite(s.member, s.partner, &late, "")
            .await
            .unwrap();
        let hours: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM expires_at - now())::float8 / 3600
               FROM ocm.invites WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
        assert!((23.9..=24.0).contains(&hours), "{hours} hours");
        sqlx::query(
            "UPDATE ocm.invites SET expires_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(id)
        .execute(pool.as_ref())
        .await
        .unwrap();
        assert_eq!(s.repo.open_invite(&late, s.partner).await.unwrap(), None);
        assert_eq!(
            s.repo
                .redeem_invite(&late, s.partner, s.person)
                .await
                .unwrap(),
            None
        );
        assert_eq!(s.repo.count_open_invites(s.member).await.unwrap(), 0);
    }

    // Anyone who can reach the server can POST an offer in a partner's
    // name. Until the sender has proved it holds the item, the offer must
    // be invisible (no row in the recipient's list, nothing to accept or
    // decline), and afterwards it is the recipient's alone to answer.
    #[tokio::test]
    async fn an_offer_shows_once_proved_and_only_its_recipient_answers_it() {
        let pool = pool().await;
        let s = seed(&pool, "offer").await;
        let offer = NewReceivedShare {
            partner_id: s.partner,
            provider_id: "share-1",
            recipient_id: s.member,
            sender_user_id: s.person,
            name: "Joint plan",
            resource_type: "folder",
            can_write: true,
            dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
            secret_sealed: &[1, 2, 3],
            secret_hash: &[9; 32],
            expires_at: None,
        };
        let ReceivedInsert::Stored(id) = s.repo.insert_received(&offer).await.unwrap() else {
            panic!("a new offer is stored");
        };
        // The same offer again is a repeat; the same id with another
        // secret is someone else's and must not replace the first.
        assert_eq!(
            s.repo.insert_received(&offer).await.unwrap(),
            ReceivedInsert::Repeat
        );
        let forged = NewReceivedShare {
            secret_hash: &[6; 32],
            ..offer
        };
        assert_eq!(
            s.repo.insert_received(&forged).await.unwrap(),
            ReceivedInsert::Conflict
        );

        let mine = |rows: Vec<ReceivedShareRow>| rows.into_iter().filter(|r| r.id == id).count();
        assert_eq!(mine(s.repo.list_received(s.member).await.unwrap()), 0);
        assert!(!s.repo.accept_received(id, s.member).await.unwrap());
        assert!(!s.repo.delete_received(id, s.member).await.unwrap());
        let (repo, partner) = (&s.repo, s.partner);
        let unproved = move |recipient: Uuid| async move {
            repo.count_unverified(partner, recipient).await.unwrap()
        };
        assert_eq!(
            unproved(s.member).await,
            UnprovedCounts {
                from_partner: 1,
                for_recipient: 1
            }
        );
        // The partner's count is everyone's; a colleague's own is not
        // used up by an offer for someone else.
        assert_eq!(
            unproved(s.colleague).await,
            UnprovedCounts {
                from_partner: 1,
                for_recipient: 0
            }
        );
        assert_eq!(s.repo.count_waiting(s.member, s.person).await.unwrap(), 0);

        assert!(s.repo.promote_verified(id).await.unwrap());
        assert!(!s.repo.promote_verified(id).await.unwrap(), "proved once");
        assert_eq!(unproved(s.member).await.from_partner, 0);
        assert_eq!(s.repo.count_waiting(s.member, s.person).await.unwrap(), 1);
        assert_eq!(
            s.repo.count_waiting(s.colleague, s.person).await.unwrap(),
            0
        );
        assert_eq!(mine(s.repo.list_received(s.member).await.unwrap()), 1);
        assert_eq!(mine(s.repo.list_received(s.colleague).await.unwrap()), 0);

        assert!(!s.repo.accept_received(id, s.colleague).await.unwrap());
        assert!(!s.repo.delete_received(id, s.colleague).await.unwrap());
        assert!(s.repo.accept_received(id, s.member).await.unwrap());
        assert_eq!(
            s.repo.count_waiting(s.member, s.person).await.unwrap(),
            0,
            "an answered share is not waiting"
        );
        let row = s
            .repo
            .received_by_id(id)
            .await
            .unwrap()
            .expect("still there");
        assert_eq!(row.state, "accepted");
        assert_eq!(
            (row.sender_name.as_str(), row.partner_name.as_str()),
            ("Bo Tanaka", "Borealis Ltd")
        );
        assert!(s.repo.delete_received(id, s.member).await.unwrap());
        assert!(s.repo.received_by_id(id).await.unwrap().is_none());
    }

    // The proof call shows one thing: the approved partner's server
    // serves the offered secret at the offered path. It does not show who
    // sent the offer. So a secret that proves once (one a third server
    // holds, for a share the partner really made) could be offered again
    // and again under new ids, to any member who has the sender as a
    // contact, and every copy proved and appeared. One secret opens one
    // share per partner: the database refuses the second, whoever it
    // names, and the first is left exactly as it was.
    #[tokio::test]
    async fn one_secret_opens_one_share_of_a_partner() {
        let pool = pool().await;
        let s = seed(&pool, "onesecret").await;
        let real = NewReceivedShare {
            partner_id: s.partner,
            provider_id: "share-real",
            recipient_id: s.member,
            sender_user_id: s.person,
            name: "Joint plan",
            resource_type: "folder",
            can_write: false,
            dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
            secret_sealed: &[1, 2, 3],
            secret_hash: &[9; 32],
            expires_at: None,
        };
        let ReceivedInsert::Stored(id) = s.repo.insert_received(&real).await.unwrap() else {
            panic!("a new offer is stored");
        };
        // The same secret under another id, for the same member and for
        // another one, with more than the real share gave.
        for (provider_id, recipient_id) in
            [("share-copy-1", s.member), ("share-copy-2", s.colleague)]
        {
            let replay = NewReceivedShare {
                provider_id,
                recipient_id,
                can_write: true,
                name: "Something else",
                ..real
            };
            assert_eq!(
                s.repo.insert_received(&replay).await.unwrap(),
                ReceivedInsert::SecretReused,
                "{provider_id}"
            );
        }
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ocm.received_shares WHERE partner_id = $1")
                .bind(s.partner)
                .fetch_one(pool.as_ref())
                .await
                .unwrap();
        assert_eq!(rows, 1, "only the first offer of that secret is kept");
        let kept = s.repo.received_by_id(id).await.unwrap().unwrap();
        assert_eq!(
            (kept.name.as_str(), kept.can_write, kept.recipient_id),
            ("Joint plan", false, s.member)
        );
        // The same id and secret again is still a repeat, and another
        // secret is another share.
        assert_eq!(
            s.repo.insert_received(&real).await.unwrap(),
            ReceivedInsert::Repeat
        );
        let other = NewReceivedShare {
            provider_id: "share-other",
            secret_hash: &[5; 32],
            ..real
        };
        assert!(matches!(
            s.repo.insert_received(&other).await.unwrap(),
            ReceivedInsert::Stored(_)
        ));
    }

    // What a recipient may do with a received share is the sender's
    // server's decision on every request; `can_write` here is what the
    // list shows. It used to be the offer's word for ever, and this
    // server refused a write on it without asking: a viewer the sender
    // made an editor could never write. The hint is corrected from what
    // the partner answers, and only when it differs.
    #[tokio::test]
    async fn what_a_received_share_allows_is_a_hint_that_can_be_corrected() {
        let pool = pool().await;
        let s = seed(&pool, "hint").await;
        let ReceivedInsert::Stored(id) = s
            .repo
            .insert_received(&NewReceivedShare {
                partner_id: s.partner,
                provider_id: "share-hint",
                recipient_id: s.member,
                sender_user_id: s.person,
                name: "report.txt",
                resource_type: "file",
                can_write: false,
                dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                secret_sealed: &[1],
                secret_hash: &[4; 32],
                expires_at: None,
            })
            .await
            .unwrap()
        else {
            panic!("a new offer is stored");
        };
        let shown = || async {
            s.repo
                .received_by_id(id)
                .await
                .unwrap()
                .expect("the share")
                .can_write
        };
        assert!(!shown().await);
        assert!(!s.repo.set_received_can_write(id, false).await.unwrap());
        assert!(s.repo.set_received_can_write(id, true).await.unwrap());
        assert!(shown().await, "the sender made it editable since");
        assert!(
            !s.repo.set_received_can_write(id, true).await.unwrap(),
            "nothing is written when the hint is already right"
        );
        assert!(s.repo.set_received_can_write(id, false).await.unwrap());
        assert!(!shown().await, "and view-only again");
    }

    // A send tells the partner and then records that the partner has the
    // share. When there is no share any more by then, the store used to
    // answer "done" all the same and the member was told the share was
    // sent: with the record gone (the partner was removed, or the pass
    // took an old unacknowledged record back), and, for longer, with the
    // grant gone, which is what removing the person in the share dialog
    // deletes. It says what happened.
    #[tokio::test]
    async fn marking_a_sent_share_delivered_says_whether_there_was_one() {
        let pool = pool().await;
        let s = seed(&pool, "delivered").await;
        let (share, item) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(
            s.repo
                .insert_sent_share(NewSentShare {
                    id: share,
                    resource_type: "file",
                    resource_id: item,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[7; 32],
                })
                .await
                .unwrap()
        );
        assert!(
            !s.repo.mark_sent_delivered(share).await.unwrap(),
            "a record without its grant opens nothing"
        );
        grant(&pool, s.person, "file", item, "viewer", s.member)
            .await
            .unwrap();
        assert!(s.repo.mark_sent_delivered(share).await.unwrap());
        // The person is removed again while the partner is being told.
        sqlx::query("DELETE FROM storage.role_grants WHERE subject_id = $1")
            .bind(s.person)
            .execute(pool.as_ref())
            .await
            .unwrap();
        assert!(!s.repo.mark_sent_delivered(share).await.unwrap());
        assert!(s.repo.revert_sent_share(share).await.unwrap());
        assert!(!s.repo.mark_sent_delivered(share).await.unwrap());
        assert!(
            !s.repo.mark_sent_delivered(Uuid::new_v4()).await.unwrap(),
            "nor for an id that never was a share"
        );
    }

    // Two requests to share the same item again after it was taken back (a
    // double click) both find the old record. The first takes it back and
    // sends a new share; the second then "took back" the same old record,
    // and with it the pair's grant, which by then was the new share's: the
    // first was reported as sent and opened nothing. Taking back goes by
    // the share's id, and touches nothing when that share is gone.
    #[tokio::test]
    async fn taking_back_an_old_share_leaves_a_newer_one_alone() {
        let pool = pool().await;
        let s = seed(&pool, "takeback").await;
        let item = Uuid::new_v4();
        let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
        let record = |id, byte: u8| {
            let repo = &s.repo;
            let (remote_user, partner_id, shared_by) = (s.person, s.partner, s.member);
            async move {
                repo.insert_sent_share(NewSentShare {
                    id,
                    resource_type: "file",
                    resource_id: item,
                    remote_user,
                    partner_id,
                    shared_by,
                    secret_hash: &[byte; 32],
                })
                .await
                .unwrap()
            }
        };
        assert!(record(old, 1).await);
        grant(&pool, s.person, "file", item, "viewer", s.member)
            .await
            .unwrap();
        assert!(s.repo.revert_sent_share(old).await.unwrap());
        assert!(record(new, 2).await, "the pair is free again");
        grant(&pool, s.person, "file", item, "viewer", s.member)
            .await
            .unwrap();

        // The second request, with the old record still in its hands.
        assert!(!s.repo.revert_sent_share(old).await.unwrap());
        let door = s.repo.door_lookup(new).await.unwrap().expect("its record");
        assert!(door.grant_live, "the newer share still opens");
    }

    // The pass removes grants, and a pass that removed any has to say so
    // in the audit log. Its five statements were chained, so a failure in
    // a later one threw away the numbers of the ones that had already
    // committed: grants gone, no line. And the first number counted
    // grants, not records, so a record whose grant was never written was
    // taken back unseen. Here the fourth statement fails: what the others
    // removed is still reported, next to the error.
    #[tokio::test]
    async fn a_sweep_reports_what_it_removed_even_when_a_statement_fails() {
        let _alone = SWEEPING.lock().await;
        let pool = pool().await;
        let s = seed(&pool, "sweep").await;
        // An unacknowledged send from ten minutes ago, with its grant…
        let with_grant = Uuid::new_v4();
        let file = Uuid::new_v4();
        // …and one whose grant was never written.
        let without_grant = Uuid::new_v4();
        for (id, item) in [(with_grant, file), (without_grant, Uuid::new_v4())] {
            s.repo
                .insert_sent_share(NewSentShare {
                    id,
                    resource_type: "file",
                    resource_id: item,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[7; 32],
                })
                .await
                .unwrap();
        }
        grant(&pool, s.person, "file", file, "viewer", s.member)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE ocm.sent_shares SET created_at = now() - interval '10 minutes'
              WHERE id = ANY($1)",
        )
        .bind(vec![with_grant, without_grant])
        .execute(pool.as_ref())
        .await
        .unwrap();
        // An invitation that ran out: the last statement's work, after
        // the one that fails.
        let invite = s
            .repo
            .create_invite(s.member, s.partner, &[6; 32], "")
            .await
            .unwrap();
        sqlx::query("UPDATE ocm.invites SET expires_at = now() - interval '1 hour' WHERE id = $1")
            .bind(invite)
            .execute(pool.as_ref())
            .await
            .unwrap();

        let mut statements = SWEEP_STATEMENTS;
        statements[2] = "SELECT count(*) FROM ocm.no_such_table";
        let (counts, error) = s.repo.sweep_with(&statements).await;

        assert!(error.is_some(), "the failure is reported");
        // The numbers are the whole organization's, and other tests' rows
        // are in it: at least this test's own.
        assert!(
            counts.undelivered_reverted >= 2,
            "both records count, with and without a grant: {counts:?}"
        );
        assert!(
            counts.expired_invites >= 1,
            "the statement after the failed one ran: {counts:?}"
        );
        assert_eq!(
            counts.grants_without_share_record, 0,
            "the failed one counted nothing"
        );
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ocm.sent_shares WHERE id = ANY($1)")
                .bind(vec![with_grant, without_grant])
                .fetch_one(pool.as_ref())
                .await
                .unwrap();
        assert_eq!(left, 0, "the records are gone");
        let held: i64 =
            sqlx::query_scalar("SELECT count(*) FROM storage.role_grants WHERE subject_id = $1")
                .bind(s.person)
                .fetch_one(pool.as_ref())
                .await
                .unwrap();
        assert_eq!(held, 0, "and the grant with them");

        // The real statements all run.
        let (_, error) = s.repo.sweep().await;
        assert!(error.is_none(), "{error:?}");
    }

    // The sweep deletes grants and share records, on its own, every
    // minute, for every organization, and nothing checked what: a wrong
    // comparison in any of its statements would have ended access
    // people still had, or kept access that was over. One row of each kind
    // the statements tell apart, looked up by its own id afterwards; the
    // counts are the whole organization's and prove nothing here.
    #[tokio::test]
    async fn a_sweep_removes_what_has_run_out_and_nothing_else() {
        let _alone = SWEEPING.lock().await;
        let pool = pool().await;
        let s = seed(&pool, "sweepall").await;

        // Shares we sent: (what it is, record's age in minutes, the
        // partner said yes, its grant, what is left of record and grant).
        #[derive(Clone, Copy, PartialEq)]
        enum Held {
            No,
            Live,
            Ended,
        }
        let cases = [
            ("never finished", 10, false, Held::Live, false),
            ("being sent now", 1, false, Held::Live, true),
            ("in force", 10, true, Held::Live, true),
            ("past its end date", 10, true, Held::Ended, false),
            ("taken back", 10, true, Held::No, false),
            // Left alone for five minutes: `send` writes the record first
            // and the grant after it.
            ("taken back just now", 1, true, Held::No, true),
        ];
        let mut sent = Vec::new();
        for (what, minutes, delivered, held, stays) in cases {
            let (id, item) = (Uuid::new_v4(), Uuid::new_v4());
            s.repo
                .insert_sent_share(NewSentShare {
                    id,
                    resource_type: "folder",
                    resource_id: item,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[3; 32],
                })
                .await
                .unwrap();
            if held != Held::No {
                grant(&pool, s.person, "folder", item, "viewer", s.member)
                    .await
                    .unwrap();
            }
            if held == Held::Ended {
                sqlx::query(
                    "UPDATE storage.role_grants SET expires_at = now() - interval '1 second'
                      WHERE subject_id = $1 AND resource_id = $2",
                )
                .bind(s.person)
                .bind(item)
                .execute(pool.as_ref())
                .await
                .unwrap();
            }
            sqlx::query(
                "UPDATE ocm.sent_shares
                    SET created_at = now() - make_interval(mins => $2),
                        delivered_at = CASE WHEN $3 THEN now() END
                  WHERE id = $1",
            )
            .bind(id)
            .bind(minutes)
            .bind(delivered)
            .execute(pool.as_ref())
            .await
            .unwrap();
            sent.push((what, id, item, held, stays));
        }
        // A partner's person's grant whose record went away under it, and
        // a colleague's, which never has a record and is no business of
        // this sweep.
        let (orphan, ordinary) = (Uuid::new_v4(), Uuid::new_v4());
        let record = Uuid::new_v4();
        s.repo
            .insert_sent_share(NewSentShare {
                id: record,
                resource_type: "folder",
                resource_id: orphan,
                remote_user: s.person,
                partner_id: s.partner,
                shared_by: s.member,
                secret_hash: &[4; 32],
            })
            .await
            .unwrap();
        grant(&pool, s.person, "folder", orphan, "editor", s.member)
            .await
            .unwrap();
        sqlx::query("DELETE FROM ocm.sent_shares WHERE id = $1")
            .bind(record)
            .execute(pool.as_ref())
            .await
            .unwrap();
        grant(&pool, s.colleague, "folder", ordinary, "editor", s.member)
            .await
            .unwrap();

        // Shares we received: only one that never proved itself goes, and
        // only after a quarter of an hour. It used to go as a number in
        // the housekeeping line: an offer forged in a contact's name left
        // nothing that said whose name, or to whom.
        let offers = [
            ("sweep-unproved-old", "unverified", 20, false),
            ("sweep-unproved-new", "unverified", 10, true),
            ("sweep-waiting", "pending", 20, true),
            ("sweep-accepted", "accepted", 20, true),
        ];
        let mut forged = None;
        for (n, (provider_id, state, minutes, stays)) in offers.into_iter().enumerate() {
            let stored = s
                .repo
                .insert_received(&NewReceivedShare {
                    partner_id: s.partner,
                    provider_id,
                    recipient_id: s.member,
                    sender_user_id: s.person,
                    name: provider_id,
                    resource_type: "folder",
                    can_write: false,
                    dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                    secret_sealed: &[1, 2, 3],
                    secret_hash: &[100 + n as u8; 32],
                    // An end date that has passed is the sender's to act
                    // on, not a reason to drop the row.
                    expires_at: Some(Utc::now() - chrono::Duration::days(1)),
                })
                .await
                .unwrap();
            let ReceivedInsert::Stored(id) = stored else {
                panic!("not stored: {stored:?}");
            };
            if !stays {
                forged = Some(id);
            }
            sqlx::query(
                "UPDATE ocm.received_shares
                    SET state = $3, created_at = now() - make_interval(mins => $4)
                  WHERE partner_id = $1 AND provider_id = $2",
            )
            .bind(s.partner)
            .bind(provider_id)
            .bind(state)
            .bind(minutes)
            .execute(pool.as_ref())
            .await
            .unwrap();
        }

        // Invitations: the one that ran out, not the one still open.
        let mut invites = Vec::new();
        for (byte, stays) in [(101_u8, false), (102, true)] {
            let id = s
                .repo
                .create_invite(s.member, s.partner, &[byte; 32], "")
                .await
                .unwrap();
            if !stays {
                sqlx::query(
                    "UPDATE ocm.invites SET expires_at = now() - interval '1 second' WHERE id = $1",
                )
                .bind(id)
                .execute(pool.as_ref())
                .await
                .unwrap();
            }
            invites.push((id, stays));
        }

        let (_, error) = s.repo.sweep().await;
        assert!(error.is_none(), "{error:?}");
        let dropped = || async {
            let mut dropped = s.repo.drop_unproved().await.unwrap();
            dropped.retain(|offer| offer.partner_id == s.partner);
            dropped
        };
        // An offer of a partner that is suspended, or past its end date,
        // has not run out: nobody asked that partner. It used to be
        // dropped all the same, with a line that said the partner had
        // never served it, and was gone when the partner was resumed. Nor
        // has it a moment after the resume, however long the pause was.
        let partner_is = |status: &'static str, ended: bool, changed_minutes_ago: i32| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "UPDATE ocm.partners
                        SET status = $2,
                            expires_at = CASE WHEN $3 THEN now() - interval '1 second' END,
                            updated_at = now() - make_interval(mins => $4)
                      WHERE id = $1",
                )
                .bind(s.partner)
                .bind(status)
                .bind(ended)
                .bind(changed_minutes_ago)
                .execute(pool.as_ref())
                .await
                .unwrap();
            }
        };
        partner_is("suspended", false, 60).await;
        assert_eq!(dropped().await, vec![], "the partner is suspended");
        partner_is("active", true, 60).await;
        assert_eq!(dropped().await, vec![], "the partner's end date has passed");
        assert!(s.repo.set_partner_suspended(s.partner, true).await.unwrap());
        assert!(
            s.repo
                .update_partner(s.partner, "Borealis Ltd", None)
                .await
                .unwrap()
        );
        assert!(
            s.repo
                .set_partner_suspended(s.partner, false)
                .await
                .unwrap()
        );
        assert_eq!(dropped().await, vec![], "resumed just now");
        // On the list for an hour, unchanged but for a check, which is no
        // change: now it is the offer that ran out.
        partner_is("active", false, 60).await;
        s.repo
            .record_partner_check(s.partner, Err("unreachable"))
            .await
            .unwrap();
        let mine = dropped().await;
        assert_eq!(mine.len(), 1, "one offer ran out, and is named: {mine:?}");
        assert_eq!(Some(mine[0].id), forged);
        assert_eq!(
            (mine[0].sender_user_id, mine[0].recipient_id),
            (s.person, s.member),
            "in whose name it came, and to whom"
        );

        let is_there = |sql: &'static str, id: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, bool>(sql)
                    .bind(id)
                    .fetch_one(pool.as_ref())
                    .await
                    .unwrap()
            }
        };
        const GRANT: &str =
            "SELECT EXISTS (SELECT 1 FROM storage.role_grants WHERE resource_id = $1)";
        for (what, id, item, held, stays) in sent {
            assert_eq!(
                is_there(
                    "SELECT EXISTS (SELECT 1 FROM ocm.sent_shares WHERE id = $1)",
                    id
                )
                .await,
                stays,
                "the record of a share {what}"
            );
            assert_eq!(
                is_there(GRANT, item).await,
                stays && held != Held::No,
                "the grant of a share {what}"
            );
        }
        assert!(!is_there(GRANT, orphan).await, "a grant without its record");
        assert!(is_there(GRANT, ordinary).await, "a colleague's own grant");
        for (provider_id, state, _, stays) in offers {
            let there: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM ocm.received_shares
                                 WHERE partner_id = $1 AND provider_id = $2)",
            )
            .bind(s.partner)
            .bind(provider_id)
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
            assert_eq!(there, stays, "{provider_id} ({state})");
        }
        for (id, stays) in invites {
            assert_eq!(
                is_there(
                    "SELECT EXISTS (SELECT 1 FROM ocm.invites WHERE id = $1)",
                    id
                )
                .await,
                stays,
                "an open invitation stays, one that ran out goes"
            );
        }
        // The ordinary grant is not a partner's, so nothing else in this
        // module clears it.
        sqlx::query("DELETE FROM storage.role_grants WHERE resource_id = $1")
            .bind(ordinary)
            .execute(pool.as_ref())
            .await
            .unwrap();
    }

    // "Letting it expire takes effect on the partner's next request" was
    // only ever said. The door reads the grant's end date itself, so it
    // closes at that moment and not when the sweep comes round, and it
    // opens again when the date is moved.
    #[tokio::test]
    async fn a_grants_end_date_closes_the_door_by_itself() {
        let pool = pool().await;
        let s = seed(&pool, "enddate").await;
        let (share, item) = (Uuid::new_v4(), Uuid::new_v4());
        s.repo
            .insert_sent_share(NewSentShare {
                id: share,
                resource_type: "file",
                resource_id: item,
                remote_user: s.person,
                partner_id: s.partner,
                shared_by: s.member,
                secret_hash: &[8; 32],
            })
            .await
            .unwrap();
        grant(&pool, s.person, "file", item, "editor", s.member)
            .await
            .unwrap();
        for (ends, live) in [
            (None, true),
            (Some("1 hour"), true),
            (Some("-1 second"), false),
            (Some("1 hour"), true),
        ] {
            sqlx::query(
                "UPDATE storage.role_grants SET expires_at = now() + $2::interval
                  WHERE subject_id = $1",
            )
            .bind(s.person)
            .bind(ends)
            .execute(pool.as_ref())
            .await
            .unwrap();
            let door = s.repo.door_lookup(share).await.unwrap().unwrap();
            assert_eq!(door.grant_live, live, "ends in {ends:?}");
            assert!(
                door.partner_usable && door.role.as_deref() == Some("editor"),
                "and nothing but the date decided it"
            );
        }
    }

    // What a member chooses from, and what the cap on the list counts,
    // without the three counts the administrator's page shows: a partner
    // that is suspended, past its end date or removed is not offered, and
    // only a removed one stops counting.
    #[tokio::test]
    async fn the_partners_a_member_chooses_from_are_the_usable_ones() {
        let pool = pool().await;
        let s = seed(&pool, "usable").await;
        let listed = || async {
            s.repo
                .list_usable_partners()
                .await
                .unwrap()
                .iter()
                .any(|p| p.id == s.partner)
        };
        let before = s.repo.count_partners().await.unwrap();
        assert!(before >= 1);
        assert!(listed().await);

        assert!(s.repo.set_partner_suspended(s.partner, true).await.unwrap());
        assert!(!listed().await, "not while suspended");
        assert!(
            s.repo
                .set_partner_suspended(s.partner, false)
                .await
                .unwrap()
        );
        sqlx::query(
            "UPDATE ocm.partners SET expires_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(s.partner)
        .execute(pool.as_ref())
        .await
        .unwrap();
        assert!(!listed().await, "nor past its end date");
        // The administrator's row carries the counts; the plain one is
        // the same partner.
        s.repo.add_contact(s.member, s.person).await.unwrap();
        let counted = s
            .repo
            .counted_partner(s.partner)
            .await
            .unwrap()
            .expect("the partner");
        assert_eq!(
            (
                counted.contact_count,
                counted.sent_count,
                counted.received_count
            ),
            (1, 0, 0)
        );
        let plain = s
            .repo
            .partner(s.partner)
            .await
            .unwrap()
            .expect("the partner");
        assert_eq!((plain.id, plain.usable), (counted.id, false));

        s.repo.remove_partner(s.partner).await.unwrap();
        assert!(!listed().await);
        // Other tests add and remove partners of their own meanwhile:
        // only this one's own row is asked about.
        let still_counted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ocm.partners WHERE id = $1 AND status <> 'removed')",
        )
        .bind(s.partner)
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
        assert!(
            !still_counted,
            "a removed partner does not count towards the cap"
        );
    }

    // The administrator's card said "2 shared with them" after one of the
    // two had been taken back: it counted the share records, and a record
    // outlives its grant by up to five minutes. What counts is what the
    // partner can still open: not a share taken back, not one past its
    // end date, whatever records are left of them.
    #[tokio::test]
    async fn a_share_taken_back_is_not_counted_as_shared() {
        let pool = pool().await;
        let s = seed(&pool, "sentcount").await;
        let items = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for item in items {
            s.repo
                .insert_sent_share(NewSentShare {
                    id: Uuid::new_v4(),
                    resource_type: "file",
                    resource_id: item,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[9; 32],
                })
                .await
                .unwrap();
            grant(&pool, s.person, "file", item, "viewer", s.member)
                .await
                .unwrap();
        }
        let shown = || async {
            let one = s.repo.counted_partner(s.partner).await.unwrap().unwrap();
            let listed = s.repo.list_partners().await.unwrap();
            let listed = listed.iter().find(|p| p.id == s.partner).unwrap();
            assert_eq!(one.sent_count, listed.sent_count);
            one.sent_count
        };
        assert_eq!(shown().await, 3);
        // One taken back…
        sqlx::query("DELETE FROM storage.role_grants WHERE subject_id = $1 AND resource_id = $2")
            .bind(s.person)
            .bind(items[0])
            .execute(pool.as_ref())
            .await
            .unwrap();
        assert_eq!(shown().await, 2);
        // …and one past its end date.
        sqlx::query(
            "UPDATE storage.role_grants SET expires_at = now() - interval '1 second'
              WHERE subject_id = $1 AND resource_id = $2",
        )
        .bind(s.person)
        .bind(items[1])
        .execute(pool.as_ref())
        .await
        .unwrap();
        assert_eq!(shown().await, 1);
    }

    // Removing a partner is the administrator's emergency stop. It must
    // leave nothing behind that still opens a door: no grant, no share
    // record, no offer, no invitation, no contact. All of it or none of
    // it.
    //
    // What it must NOT do is touch the people's accounts. It used to
    // switch them off, which gave `auth.users.active` two meanings for a
    // stand-in ("the partner is gone" and "an administrator switched
    // this person off"); the invitation path then switched accounts back
    // on without knowing which it was undoing. And the number it reports
    // (`grants_removed` in the audit line) used to be the number of
    // accounts: two grants for one person, below, tell them apart.
    #[tokio::test]
    async fn removing_a_partner_takes_its_peoples_access_along() {
        let pool = pool().await;
        let s = seed(&pool, "remove").await;
        let folder = Uuid::new_v4();
        let file = Uuid::new_v4();
        let folder_share = Uuid::new_v4();
        for (id, kind, item) in [
            (folder_share, "folder", folder),
            (Uuid::new_v4(), "file", file),
        ] {
            s.repo
                .insert_sent_share(NewSentShare {
                    id,
                    resource_type: kind,
                    resource_id: item,
                    remote_user: s.person,
                    partner_id: s.partner,
                    shared_by: s.member,
                    secret_hash: &[7; 32],
                })
                .await
                .unwrap();
            grant(&pool, s.person, kind, item, "editor", s.member)
                .await
                .unwrap();
        }
        s.repo.add_contact(s.member, s.person).await.unwrap();
        s.repo
            .create_invite(s.member, s.partner, &[2; 32], "")
            .await
            .unwrap();
        let ReceivedInsert::Stored(offer) = s
            .repo
            .insert_received(&NewReceivedShare {
                partner_id: s.partner,
                provider_id: "share-9",
                recipient_id: s.member,
                sender_user_id: s.person,
                name: "report.txt",
                resource_type: "file",
                can_write: false,
                dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                secret_sealed: &[1],
                secret_hash: &[9; 32],
                expires_at: None,
            })
            .await
            .unwrap()
        else {
            panic!("a new offer is stored");
        };
        s.repo.promote_verified(offer).await.unwrap();
        assert!(s.repo.is_contact(s.member, s.person).await.unwrap());
        let door = s
            .repo
            .door_lookup(folder_share)
            .await
            .unwrap()
            .expect("the share has a door before the removal");
        assert!(door.partner_usable && door.grant_live);

        assert_eq!(
            s.repo.remove_partner(s.partner).await.unwrap(),
            Some(2),
            "the number of GRANTS removed (two, for one person)"
        );
        // A second removal finds nothing to remove.
        assert_eq!(s.repo.remove_partner(s.partner).await.unwrap(), None);

        let count = |sql: &'static str, id: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sql)
                    .bind(id)
                    .fetch_one(pool.as_ref())
                    .await
                    .unwrap()
            }
        };
        assert_eq!(
            count(
                "SELECT count(*) FROM storage.role_grants WHERE subject_id = $1",
                s.person
            )
            .await,
            0
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM ocm.sent_shares WHERE partner_id = $1",
                s.partner
            )
            .await,
            0
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM ocm.received_shares WHERE partner_id = $1",
                s.partner
            )
            .await,
            0
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM ocm.invites WHERE partner_id = $1",
                s.partner
            )
            .await,
            0
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM ocm.contacts WHERE remote_user_id = $1",
                s.person
            )
            .await,
            0
        );
        assert!(!s.repo.is_contact(s.member, s.person).await.unwrap());
        assert!(s.repo.list_contacts(s.member).await.unwrap().is_empty());
        assert!(
            s.repo
                .list_received(s.member)
                .await
                .unwrap()
                .iter()
                .all(|r| r.id != offer),
            "nothing of a removed partner is listed"
        );
        // The door is gone with its share record, and what is known of
        // the person says the partner cannot be used: that, not the
        // account's switch, is what every use of the account asks first.
        assert!(s.repo.door_lookup(folder_share).await.unwrap().is_none());
        let known = s
            .repo
            .remote_user(s.person)
            .await
            .unwrap()
            .expect("the person's record stays");
        assert!(!known.partner_usable);
        assert!(
            known.active,
            "removing a partner leaves its people's accounts as they were"
        );
        // And nothing new can be hung on the account without a fresh
        // share record, which only a live partnership writes.
        assert_eq!(
            refused_by(grant(&pool, s.person, "folder", folder, "viewer", s.member).await),
            "role_grants_partner_share"
        );

        // A check that was under way when the partner was removed does
        // not write to the tombstone (it would read as a partner someone
        // still looks after).
        let removed = s.repo.partner(s.partner).await.unwrap().unwrap();
        s.repo
            .record_partner_check(s.partner, Ok(&discovery()))
            .await
            .unwrap();
        s.repo
            .record_partner_check(s.partner, Err("unreachable"))
            .await
            .unwrap();
        let tombstone = s.repo.partner(s.partner).await.unwrap().unwrap();
        assert_eq!(tombstone.status, "removed");
        assert_eq!(
            (
                tombstone.checked_at,
                tombstone.last_ok_at,
                tombstone.last_error
            ),
            (removed.checked_at, removed.last_ok_at, None),
            "neither outcome of a check is written to a removed partner"
        );

        // An administrator switches the person off while the partner is
        // away. Adding the partner again brings the partner back, not
        // the person: the same account, still off.
        sqlx::query("UPDATE auth.users SET active = false WHERE id = $1")
            .bind(s.person)
            .execute(pool.as_ref())
            .await
            .unwrap();
        let back = s
            .repo
            .add_partner(&s.host, "Borealis Ltd", None, &discovery(), s.member)
            .await
            .unwrap()
            .expect("a removed partner can be added again");
        assert_eq!(back.id, s.partner, "the same row, revived");
        let known = s.repo.remote_user(s.person).await.unwrap().unwrap();
        assert!(known.partner_usable);
        assert!(
            !known.active,
            "a person an administrator switched off stays off when the partner returns"
        );
    }

    // A proof is a call to the partner's server with the offered secret,
    // and proving an offer makes it appear in the recipient's list. A
    // suspended partner (or one past its end date) gets neither: the
    // housekeeping pass used to keep calling it and to promote what
    // answered, so "nothing, in either direction" was not true for an
    // offer that arrived just before the suspension.
    #[tokio::test]
    async fn an_unproved_offer_is_not_due_while_its_partner_cannot_be_used() {
        let pool = pool().await;
        let s = seed(&pool, "proof").await;
        let ReceivedInsert::Stored(offer) = s
            .repo
            .insert_received(&NewReceivedShare {
                partner_id: s.partner,
                provider_id: "share-proof",
                recipient_id: s.member,
                sender_user_id: s.person,
                name: "Plan",
                resource_type: "folder",
                can_write: false,
                dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                secret_sealed: &[1],
                secret_hash: &[8; 32],
                expires_at: None,
            })
            .await
            .unwrap()
        else {
            panic!("a new offer is stored");
        };
        // Only this test's own row is asked about: the list is the whole
        // organization's, and other tests leave rows in it.
        let due = || async {
            s.repo
                .due_for_proof(100_000)
                .await
                .unwrap()
                .contains(&offer)
        };
        assert!(due().await, "a fresh offer is due at once");

        assert!(s.repo.set_partner_suspended(s.partner, true).await.unwrap());
        assert!(!due().await, "not while the partner is suspended");
        let row = s.repo.received_by_id(offer).await.unwrap().unwrap();
        assert_eq!(row.state, "unverified", "and it is kept, not dropped");
        assert!(!row.partner_usable, "which is what `prove` reads");

        assert!(
            s.repo
                .set_partner_suspended(s.partner, false)
                .await
                .unwrap()
        );
        assert!(due().await, "due again once the partner is resumed");

        sqlx::query(
            "UPDATE ocm.partners SET expires_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(s.partner)
        .execute(pool.as_ref())
        .await
        .unwrap();
        assert!(!due().await, "nor past the partner's end date");
    }

    // What the start asks before it loads the key that seals partners'
    // secrets: a server whose database holds sealed secrets made itself a
    // fresh key when the key file was not there, and every received share
    // was unusable from then on. The answer has to name the key of a
    // stored secret, once however many rows it sealed, and has to be read
    // the way the start reads it (platform scope, no tenant).
    #[tokio::test]
    async fn the_keys_of_stored_secrets_are_named() {
        use crate::infrastructure::services::ocm_secrets::OcmSecrets;
        let pool = pool().await;
        let s = seed(&pool, "sealkey").await;
        // A key of this run's own: other tests' rows carry other bytes.
        let mut raw = [0u8; 32];
        raw[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        let key = OcmSecrets::from_key(raw);
        let tenant = Uuid::new_v4();
        // Two shares, so two secrets: one secret opens one share.
        for (provider_id, secret_hash) in [("sealed-1", [7u8; 32]), ("sealed-2", [6u8; 32])] {
            let sealed = key.seal(tenant, "the partner's secret");
            let stored = s
                .repo
                .insert_received(&NewReceivedShare {
                    partner_id: s.partner,
                    provider_id,
                    recipient_id: s.member,
                    sender_user_id: s.person,
                    name: "Plan",
                    resource_type: "file",
                    can_write: false,
                    dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                    secret_sealed: &sealed,
                    secret_hash: &secret_hash,
                    expires_at: None,
                })
                .await
                .unwrap();
            assert!(matches!(stored, ReceivedInsert::Stored(_)));
        }
        let found = crate::common::tenant_context::platform_scope(s.repo.sealed_key_fingerprints())
            .await
            .unwrap();
        let mine: Vec<&Vec<u8>> = found
            .iter()
            .filter(|fp| key.cannot_open(std::slice::from_ref(*fp)).is_empty())
            .collect();
        assert_eq!(mine.len(), 1, "this run's key, once for its two rows");
        // And that is the list the loader refuses to make a new key over.
        let empty_storage = tempfile::tempdir().unwrap();
        assert!(OcmSecrets::load(None, empty_storage.path(), &found).is_err());
        assert!(!empty_storage.path().join(".ocm_key").exists());
    }
}
