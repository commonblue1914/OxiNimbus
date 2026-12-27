//! Shares with people at partner organizations: sending one, receiving
//! one, and the two places they are used (the `/ocm/dav` door for what we
//! sent, the `/api/partner-shares` proxy for what we received).
//!
//! What holds, and where it is enforced:
//!
//! * **A share we send is an ordinary grant** to the contact's stand-in
//!   account, plus one `ocm.sent_shares` row that holds the hash of the
//!   secret the partner will present. [`PartnerShareService::send`] is
//!   the one place every door to such a grant reaches (`POST /api/grants`
//!   and `PUT /api/grants/role`), so it is where the caller's Share
//!   permission and the drive's sharing policies are decided for it,
//!   next to the partner rules. Data protection is the engine's
//!   `require_egress`, which both handlers run before they get here. A
//!   database trigger refuses a grant to a stand-in account that has no
//!   such row, so no other writer of grants can create a partner share
//!   by accident.
//! * **Nothing waits on the partner.** The record and the grant are
//!   committed before the partner is told, with no transaction or
//!   connection held across the call. If the partner says no, or does not
//!   answer, both are taken back and the member sees the reason.
//! * **The door decides on every request** from the database
//!   ([`PartnerShareService::open_door`]): suspending a partner, removing
//!   a grant, letting it expire or switching the person off is in force
//!   on the next request, whatever the authorization cache holds.
//! * **A share we receive proves itself before anyone sees it.**
//!   `POST /ocm/shares` is unauthenticated; anyone can claim to be a
//!   partner. The claim is checked against the member's own contacts and
//!   stored out of sight, and then this server calls the approved
//!   partner, at the address the administrator approved, with the secret
//!   from the message. Only an answer from there makes the share appear.
//!   The proof waits until this server has answered the offer: a sender
//!   may arm the secret only once its own request has returned (OxiNimbus
//!   and OpenCloud arm it before), and nobody waits for it.
//! * **Partners are told nothing they did not send.** Every well-formed
//!   offer gets the same answer whether or not the recipient exists, and
//!   a notification from a partner is read and changes nothing.
//!
//! See `docs/architecture/partner-sharing.md`.

use std::collections::HashSet;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use futures::StreamExt;
use uuid::Uuid;

use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::services::notification_application_service::NotificationApplicationService;
use crate::application::services::ocm_address::{FederatedAddress, OcmHost};
use crate::application::services::ocm_dav_xml::{RemoteListing, is_safe_name, parse_multistatus};
use crate::application::services::ocm_wire::{self, OutgoingShare, WireError};
use crate::application::services::partner_service::{
    PartnerService, not_approved_by_partner, unreachable_partner,
};
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::drive::ItemGrantGateContext;
use crate::domain::entities::notification::{NewNotification, PartnerSharePayload, kind};
use crate::domain::repositories::drive_repository::DriveRepository;
use crate::domain::repositories::user_repository::UserRepository;
use crate::domain::services::authorization::{Grant, Permission, Resource, Role, Subject};
use crate::infrastructure::repositories::pg::UserPgRepository;
use crate::infrastructure::repositories::pg::ocm_pg_repository::{
    NewReceivedShare, NewSentShare, OcmPgRepository, ReceivedInsert, ReceivedShareRow,
    RemoteUserRow, SweepCounts, UnprovedCounts,
};
use crate::infrastructure::services::ocm_http::{Download, OcmHttp, OcmHttpError, child_path};
use crate::infrastructure::services::ocm_secrets::{
    OcmSecrets, hash_secret, hashes_equal, new_token,
};
use crate::infrastructure::services::pg_acl_engine::PgAclEngine;

const ENTITY: &str = "PartnerShare";

/// Offers for one member that may wait for proof at a time. Anyone who
/// can reach the server can make such an offer in a partner's name for a
/// member and a contact it knows of; it cannot make more than this for
/// that member, and so cannot use up what everyone else may have waiting.
pub const MAX_UNVERIFIED_PER_RECIPIENT: i64 = 10;
/// Offers from one partner that may wait for proof at a time, whoever
/// they are for: the ceiling over [`MAX_UNVERIFIED_PER_RECIPIENT`].
pub const MAX_UNVERIFIED_PER_PARTNER: i64 = 50;
/// Proved shares from one sender that one member may have waiting for an
/// answer. Each is a line in the member's list and a notification.
pub const MAX_WAITING_PER_SENDER: i64 = 50;
/// The most entries of one remote folder that are listed.
pub const MAX_LISTING_ENTRIES: usize = 5_000;
/// How long a send that has not finished blocks another for the same
/// person and item.
const SEND_IN_FLIGHT_SECS: i64 = 60;
/// How many unproved offers one housekeeping pass retries per
/// organization.
const PROOFS_PER_PASS: i64 = 20;
/// How many of them are asked about at the same time.
const PROOFS_AT_ONCE: usize = 5;
/// How long one pass goes on starting calls to partners. One that is
/// under way then is finished (a call has a limit of its own); one that
/// was not started stays due.
const PROOF_BUDGET: Duration = Duration::from_secs(30);
/// How many organizations' passes run side by side.
const PASSES_AT_ONCE: usize = 8;
/// How long the round waits for one organization's pass before it gives
/// the place to the next. The pass itself is not cut short.
const PASS_BUDGET: Duration = Duration::from_secs(50);
/// How long to wait before each attempt to record that a partner took a
/// share.
const DELIVERY_RECORD_WAITS_MS: [u64; 3] = [0, 200, 1_000];

/// A share to create or change. Nothing about it has been decided yet as
/// far as [`PartnerShareService::send`] is concerned: it checks the
/// caller's Share permission and the drive's policies itself.
pub struct ShareToSend<'a> {
    pub caller: Uuid,
    pub contact: &'a RemoteUserRow,
    pub role: Role,
    pub resource: Resource,
    pub expires_at: Option<DateTime<Utc>>,
    /// The item's name, as the recipient will see it.
    pub name: &'a str,
}

/// A request the `/ocm/dav` door let in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorPass {
    pub share_id: Uuid,
    /// The stand-in account the request acts as.
    pub user_id: Uuid,
    pub resource: Resource,
    pub can_write: bool,
}

/// Why the door stays shut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorRefusal {
    /// No such share, or not its secret: the same answer for both.
    Unknown,
    /// The right secret for a share that may not be used now.
    Forbidden,
    /// The database could not answer. Never "let in".
    Unavailable,
}

/// What `POST /ocm/shares` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferAnswer {
    /// Not a share this server can read.
    Malformed(WireError),
    /// Read. Whether it was kept is not said.
    Taken,
}

pub struct PartnerShareService {
    partners: Arc<PartnerService>,
    repo: Arc<OcmPgRepository>,
    http: Arc<OcmHttp>,
    secrets: Arc<OcmSecrets>,
    authz: Arc<PgAclEngine>,
    drives: Arc<dyn DriveRepository>,
    users: Arc<UserPgRepository>,
    notifications: Option<Arc<NotificationApplicationService>>,
}

impl PartnerShareService {
    pub fn new(
        partners: Arc<PartnerService>,
        secrets: Arc<OcmSecrets>,
        authz: Arc<PgAclEngine>,
        drives: Arc<dyn DriveRepository>,
        users: Arc<UserPgRepository>,
        notifications: Option<Arc<NotificationApplicationService>>,
    ) -> Self {
        Self {
            repo: partners.repo().clone(),
            http: partners.http().clone(),
            partners,
            secrets,
            authz,
            drives,
            users,
            notifications,
        }
    }

    pub fn partners(&self) -> &Arc<PartnerService> {
        &self.partners
    }

    fn tenant() -> Result<Uuid, DomainError> {
        tenant_context::current()
            .map(|t| t.as_uuid())
            .ok_or_else(|| DomainError::internal_error(ENTITY, "no organization in scope"))
    }

    // ── Sending ─────────────────────────────────────────────────────────

    /// The stand-in account `user_id` is, when it is one. `create_grant`
    /// asks this for a user subject to decide whether the grant is a
    /// partner share.
    pub async fn contact_account(
        &self,
        user_id: Uuid,
    ) -> Result<Option<RemoteUserRow>, DomainError> {
        self.repo.remote_user(user_id).await
    }

    /// Share `resource` with a contact at a partner: record, grant, tell
    /// the partner; take the first two back if the third fails, or if
    /// the partner's yes cannot be recorded. A second call for the same
    /// person and item, while that share is in force, changes the role or
    /// end date here and sends nothing; once the share was removed or ran
    /// out, the next call is a new share and the partner is told again.
    ///
    /// Who may, is decided here and nowhere else: the caller holds Share
    /// on the item, and the item's drive allows sharing one item with
    /// someone outside the organization. Both doors to a grant end up in
    /// this function, and `grant_handler`'s `write_role` leaves the
    /// drive's policies to it (`create_grant` only refuses
    /// `forbid_sharing` earlier, before it resolves the subject);
    /// `PUT /api/grants/role` used to reach the partner's server without
    /// them.
    pub async fn send(&self, share: ShareToSend<'_>) -> Result<Grant, DomainError> {
        let ShareToSend {
            caller,
            contact,
            role,
            resource,
            expires_at,
            name,
        } = share;
        let refuse = |reason: &'static str, message: &str| {
            tracing::info!(
                target: "audit",
                event = "grant.rejected",
                reason,
                caller_id = %caller,
                subject_id = %contact.user_id,
                partner_id = %contact.partner_id,
                resource_type = resource.type_str(),
                resource_id = %resource.id(),
                "👮🏻‍♂️ share with a person at a partner refused: {reason}",
            );
            DomainError::new(ErrorKind::AccessDenied, ENTITY, message.to_string())
        };
        let is_folder = match resource {
            Resource::File(_) => false,
            Resource::Folder(_) => true,
            _ => {
                return Err(refuse(
                    "partner_resource_kind",
                    "Only files and folders can be shared with a partner organization.",
                ));
            }
        };
        // Viewer and Editor are the two things the protocol can say
        // ("read", "read and write"). Editor carries no Delete here, so a
        // partner can add and change but never remove.
        let write = match role {
            Role::Viewer => false,
            Role::Editor => true,
            _ => {
                return Err(refuse(
                    "partner_role",
                    "A person at a partner organization can be a viewer or an editor.",
                ));
            }
        };
        // The same two rules every grant on a file or folder passes,
        // through the same functions (`authz.require` writes
        // `authz.denied`, the policy gate `grant.rejected`). A stand-in
        // account is external by construction (`users_ocm_shape`).
        self.authz
            .require(Subject::User(caller), Permission::Share, resource)
            .await?;
        self.drives
            .policies_for_resource(resource)
            .await
            .map_err(|e| {
                DomainError::internal_error(ENTITY, format!("drive policy lookup: {e:?}"))
            })?
            .refuse_item_grant(ItemGrantGateContext {
                caller_id: caller,
                subject: Subject::User(contact.user_id),
                subject_is_external: true,
                stage: "partner_share",
                resource_type: resource.type_str(),
                resource_id: resource.id(),
            })?;
        if !contact.partner_usable || !contact.active {
            return Err(refuse(
                "partner_not_active",
                "Sharing with that organization is switched off at the moment.",
            ));
        }
        if !self.repo.is_contact(caller, contact.user_id).await? {
            return Err(refuse(
                "partner_not_a_contact",
                "You can share with people at a partner organization once they are one of \
                 your contacts. Invite them first.",
            ));
        }
        let Some(identity) = self.partners.identity().await? else {
            return Err(refuse(
                "partner_no_identity",
                "Sharing with partner organizations has not been set up for this organization yet.",
            ));
        };
        let partner = self
            .repo
            .partner(contact.partner_id)
            .await?
            .filter(|p| p.usable)
            .ok_or_else(|| {
                refuse(
                    "partner_not_active",
                    "Sharing with that organization is switched off at the moment.",
                )
            })?;
        let partner_host = OcmHost::parse(&partner.host)
            .map_err(|_| DomainError::internal_error(ENTITY, "stored partner host unreadable"))?;
        let subject = Subject::User(contact.user_id);

        if let Some(existing) = self
            .repo
            .sent_share_for_pair(resource.type_str(), resource.id(), contact.user_id)
            .await?
        {
            if existing.delivered_at.is_some() {
                // Shared, and the share is in force: a role or end-date
                // change, here only. "In force" is what the door asks on
                // every request, read the same way.
                if self
                    .repo
                    .door_lookup(existing.id)
                    .await?
                    .is_some_and(|door| door.grant_live)
                {
                    return self
                        .authz
                        .set_role(caller, subject, role, resource, expires_at)
                        .await;
                }
                // The record outlived its grant: the share was removed,
                // or ran out, and the pass has not cleared the record yet
                // (it leaves one alone for five minutes). The recipient
                // may have removed their side by now, and nobody told
                // them anything since. So this is a new share: the old
                // record goes and the partner is told afresh, below. It
                // used to be taken for a role change, which wrote a grant
                // and sent nothing; the member saw success and the
                // recipient never heard.
            } else if (Utc::now() - existing.created_at).num_seconds() < SEND_IN_FLIGHT_SECS {
                return Err(DomainError::new(
                    ErrorKind::Conflict,
                    ENTITY,
                    "This is already being shared with that person. Try again in a moment.",
                ));
            }
            // Either that, or a send that never finished (the process
            // stopped mid-way).
            self.take_back(existing.id).await;
        }

        let share_id = Uuid::new_v4();
        let secret = new_token();
        if !self
            .repo
            .insert_sent_share(NewSentShare {
                id: share_id,
                resource_type: resource.type_str(),
                resource_id: resource.id(),
                remote_user: contact.user_id,
                partner_id: partner.id,
                shared_by: caller,
                secret_hash: &hash_secret(&secret),
            })
            .await?
        {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                ENTITY,
                "This is already being shared with that person. Try again in a moment.",
            ));
        }
        let grant = match self
            .authz
            .set_role(caller, subject, role, resource, expires_at)
            .await
        {
            Ok(grant) => grant,
            Err(error) => {
                self.take_back(share_id).await;
                return Err(error);
            }
        };

        let me = UserRepository::get_user_by_id(self.users.as_ref(), caller)
            .await
            .map_err(DomainError::from);
        let my_name = me
            .as_ref()
            .map(|u| u.display_full(false))
            .unwrap_or_default();
        let my_address = format!("{caller}@{}", identity.host);
        let provider_id = share_id.to_string();
        let webdav_uri = format!("{}/ocm/dav/{share_id}", identity.origin);
        let body = ocm_wire::share_body(&OutgoingShare {
            share_with: &FederatedAddress::new(contact.remote_id.clone(), partner_host.clone()),
            name,
            provider_id: &provider_id,
            owner: &my_address,
            sender: &my_address,
            owner_display_name: &my_name,
            sender_display_name: &my_name,
            is_folder,
            write,
            expiration: expires_at.map(|at| at.timestamp()),
            secret: &secret,
            webdav_uri: &webdav_uri,
        });
        let path = format!("{}/shares", partner.end_point_path);
        let failure = match self.http.post_json(&partner_host, &path, &body).await {
            Ok(answer) if answer.is_success() => None,
            Ok(answer) => Some((
                "refused_by_partner",
                Some(answer.status),
                match answer.status {
                    401 | 403 => not_approved_by_partner(&partner.display_name),
                    _ => DomainError::new(
                        ErrorKind::Conflict,
                        ENTITY,
                        format!("{} did not accept the share.", partner.display_name),
                    ),
                },
            )),
            Err(error) => Some((
                error.reason(),
                None,
                unreachable_partner(&partner.display_name),
            )),
        };
        // Every way a send ends without a share: taken back at once, and
        // said in the audit log with why.
        let not_sent = |reason: &'static str, status: Option<u16>, why: &str| {
            tracing::info!(
                target: "audit",
                event = "ocm.share_not_sent",
                reason,
                status = ?status,
                caller_id = %caller,
                share_id = %share_id,
                subject_id = %contact.user_id,
                partner_id = %partner.id,
                resource_type = resource.type_str(),
                resource_id = %resource.id(),
                "🤝 share with a person at a partner taken back: {why}",
            );
        };
        if let Some((reason, status, error)) = failure {
            self.take_back(share_id).await;
            not_sent(reason, status, "the partner did not accept it");
            return Err(error);
        }
        // The partner has the share; what is left is to record that here.
        // A failure of that used to be returned as it was: the member saw
        // an error, the record stayed unacknowledged, and five minutes
        // later the pass removed record and grant without a word, for a
        // share the partner had accepted. Now it is tried again, and if
        // it cannot be recorded the share is taken back here and now,
        // with its line. So is one that was removed here while the
        // partner was being told: the partner holds an offer that opens
        // nothing, and nobody is told that it was shared.
        if let Err(error) = self.record_delivery(share_id).await {
            self.take_back(share_id).await;
            if error.kind == ErrorKind::Conflict {
                not_sent(
                    "removed_while_sending",
                    None,
                    "the partner accepted it, and it had been removed here meanwhile",
                );
            } else {
                not_sent(
                    "not_recorded",
                    None,
                    "the partner accepted it, and that could not be recorded here",
                );
            }
            return Err(error);
        }
        tracing::info!(
            target: "audit",
            event = "ocm.share_sent",
            caller_id = %caller,
            share_id = %share_id,
            subject_id = %contact.user_id,
            partner_id = %partner.id,
            resource_type = resource.type_str(),
            resource_id = %resource.id(),
            role = role.as_str(),
            expires_at = ?expires_at,
            "🤝 shared with a person at a partner",
        );
        Ok(grant)
    }

    /// Record that the partner acknowledged share `share_id`, trying a
    /// few times over about a second: a database that is briefly away
    /// should not undo a share the partner already has. An error when it
    /// cannot be recorded; `Conflict` when there is no share left to
    /// record (its grant was removed, or the partner, meanwhile). The
    /// caller takes the share back.
    async fn record_delivery(&self, share_id: Uuid) -> Result<(), DomainError> {
        recorded_within(&DELIVERY_RECORD_WAITS_MS, || {
            self.repo.mark_sent_delivered(share_id)
        })
        .await
    }

    /// Undo the share `share_id`: its grant and its record together, and
    /// with the grant the engine's cached answers. By the share's id and
    /// never by the pair: when somebody else took it back first, the
    /// grant the pair has now is a newer share's, and it stays. (It used
    /// to be cleared by the pair, so two requests at once to share an
    /// item again ended with the second removing the first one's grant.)
    ///
    /// Best effort by design: whatever is left is unusable (the door
    /// needs both) and the housekeeping pass removes it.
    async fn take_back(&self, share_id: Uuid) {
        match self.repo.revert_sent_share(share_id).await {
            Ok(true) => self.authz.invalidate_cascade_grant_cache_all().await,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!("partner share {share_id}: not taken back: {error}")
            }
        }
    }

    // ── The door for what we sent ───────────────────────────────────────

    /// Decide a request to `/ocm/dav/{share_id}` that presents `secret`.
    /// One statement against the database, on every request.
    pub async fn open_door(&self, share_id: Uuid, secret: &str) -> Result<DoorPass, DoorRefusal> {
        let refuse = |reason: &'static str, refusal: DoorRefusal| {
            tracing::info!(
                target: "audit",
                event = "ocm.dav_rejected",
                reason,
                share_id = %share_id,
                "👮🏻‍♂️ partner request for a shared item refused",
            );
            refusal
        };
        let row = match self.repo.door_lookup(share_id).await {
            Ok(Some(row)) => row,
            Ok(None) => return Err(refuse("unknown_share", DoorRefusal::Unknown)),
            Err(_) => return Err(refuse("lookup_failed", DoorRefusal::Unavailable)),
        };
        if !hashes_equal(&row.secret_hash, &hash_secret(secret)) {
            return Err(refuse("bad_secret", DoorRefusal::Unknown));
        }
        if !row.partner_usable {
            return Err(refuse("partner_not_active", DoorRefusal::Forbidden));
        }
        if !row.user_active {
            return Err(refuse("account_not_active", DoorRefusal::Forbidden));
        }
        if !row.grant_live {
            return Err(refuse("no_live_grant", DoorRefusal::Forbidden));
        }
        let resource = match row.resource_type.as_str() {
            "file" => Resource::File(row.resource_id),
            "folder" => Resource::Folder(row.resource_id),
            _ => return Err(refuse("resource_kind", DoorRefusal::Forbidden)),
        };
        Ok(DoorPass {
            share_id,
            user_id: row.remote_user_id,
            resource,
            can_write: row.role.as_deref() == Some("editor"),
        })
    }

    // ── Receiving ───────────────────────────────────────────────────────

    /// `POST /ocm/shares`. Every offer that can be read is answered the
    /// same way; what happened to it is in the audit log.
    pub async fn receive(self: &Arc<Self>, body: &[u8]) -> OfferAnswer {
        let offer = match ocm_wire::parse_share(body) {
            Ok(offer) => offer,
            Err(error) => {
                tracing::info!(
                    target: "audit",
                    event = "ocm.share_rejected",
                    reason = if matches!(error, WireError::Unsupported(_)) { "old_protocol" } else { "malformed" },
                    detail = %error,
                    "👮🏻‍♂️ share offer from outside refused",
                );
                return OfferAnswer::Malformed(error);
            }
        };
        let sender_host = offer.sender.host.clone();
        match self.keep_offer(offer).await {
            Ok(Some(id)) => {
                let service = Arc::clone(self);
                tenant_context::spawn(async move { service.first_proofs(id).await });
            }
            Ok(None) => {}
            Err(reason) => tracing::info!(
                target: "audit",
                event = "ocm.share_rejected",
                reason,
                sender_host = %sender_host,
                "👮🏻‍♂️ share offer from outside not kept",
            ),
        }
        OfferAnswer::Taken
    }

    /// Store an offer out of sight if everything it claims fits what this
    /// organization already decided. `Ok(None)`: a repeat of one we have.
    async fn keep_offer(
        &self,
        offer: ocm_wire::IncomingShare,
    ) -> Result<Option<Uuid>, &'static str> {
        let identity = self
            .partners
            .identity()
            .await
            .map_err(|_| "lookup_failed")?
            .ok_or("no_identity")?;
        if offer.share_with.host != identity.host {
            return Err("not_for_this_organization");
        }
        let partner = self
            .partners
            .usable_partner(&offer.sender.host)
            .await
            .map_err(|_| "lookup_failed")?
            .ok_or("unknown_partner")?;
        // People here are named by their account id, as the invitation
        // exchange gave it out. Anything else is not one of ours.
        let recipient_id =
            Uuid::parse_str(&offer.share_with.identifier).map_err(|_| "unknown_recipient")?;
        let recipient = UserRepository::get_user_by_id(self.users.as_ref(), recipient_id)
            .await
            .map_err(|_| "unknown_recipient")?;
        if recipient.is_external() || !recipient.is_active() {
            return Err("unknown_recipient");
        }
        // The sender must be someone this member exchanged an invitation
        // with. A stranger at a partner, or anyone using a partner's
        // name, has no contact to point to.
        let sender = self
            .repo
            .remote_user_by_identity(partner.id, &offer.sender.identifier)
            .await
            .map_err(|_| "lookup_failed")?
            .filter(|sender| sender.active)
            .ok_or("sender_not_a_contact")?;
        if !self
            .repo
            .is_contact(recipient_id, sender.user_id)
            .await
            .map_err(|_| "lookup_failed")?
        {
            return Err("sender_not_a_contact");
        }
        let plain_http = self.http.plain_http_allowed(&offer.sender.host).await;
        let dav_path = offer
            .access
            .path_on(
                &offer.sender.host,
                partner.webdav_path.as_deref(),
                plain_http,
            )
            .map_err(|_| "address_not_on_partner")?;
        let unproved = self
            .repo
            .count_unverified(partner.id, recipient_id)
            .await
            .map_err(|_| "lookup_failed")?;
        let waiting = self
            .repo
            .count_waiting(recipient_id, sender.user_id)
            .await
            .map_err(|_| "lookup_failed")?;
        if let Some(reason) = over_the_limits(unproved, waiting) {
            return Err(reason);
        }
        let tenant = Self::tenant().map_err(|_| "lookup_failed")?;
        let sealed = self.secrets.seal(tenant, &offer.access.secret);
        let expires_at = offer
            .expiration
            .and_then(|secs| Utc.timestamp_opt(secs, 0).single());
        if expires_at.is_some_and(|at| at <= Utc::now()) {
            return Err("already_expired");
        }
        let stored = self
            .repo
            .insert_received(&NewReceivedShare {
                partner_id: partner.id,
                provider_id: &offer.provider_id,
                recipient_id,
                sender_user_id: sender.user_id,
                name: &offer.name,
                resource_type: if offer.says_folder { "folder" } else { "file" },
                can_write: offer.access.write,
                dav_path: &dav_path,
                secret_sealed: &sealed,
                secret_hash: &hash_secret(&offer.access.secret),
                expires_at,
            })
            .await
            .map_err(|_| "lookup_failed")?;
        match stored {
            ReceivedInsert::Stored(id) => Ok(Some(id)),
            ReceivedInsert::Repeat => Ok(None),
            ReceivedInsert::Conflict => Err("id_already_used"),
            // The proof would succeed for this one too: it shows that
            // the partner serves the secret, not that the partner sent
            // this offer. One secret is one share.
            ReceivedInsert::SecretReused => Err("secret_already_used"),
        }
    }

    /// The two quick proof attempts after an offer arrives: at about one
    /// second, so that a sender that arms the secret only when its own
    /// request returns has had time to, and again four seconds later.
    /// After that the housekeeping pass retries, and drops the offer if it
    /// never proves itself.
    async fn first_proofs(&self, id: Uuid) {
        for wait in [1, 4] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            if self.prove(id).await {
                return;
            }
        }
    }

    /// Ask the partner for the offered item with the offered secret.
    /// `true` when there is nothing more to try (proved, or gone).
    async fn prove(&self, id: Uuid) -> bool {
        let row = match self.repo.received_by_id(id).await {
            Ok(Some(row)) if row.state == "unverified" => row,
            Ok(_) => return true,
            Err(_) => return false,
        };
        // A suspended or expired partner is not called, and nothing of
        // its becomes visible: no request, no retry booked, no share
        // shown. The offer waits as it is; the pass picks it up again
        // once the partner is usable (`due_for_proof` skips it until
        // then). An offer that arrived just before the suspension used
        // to be proved, and announced to its recipient, after it.
        if !row.partner_usable {
            return false;
        }
        let proved = match self.item_of(&row, &[], 0).await {
            Ok(listing) => {
                // A file offered as a folder, or the reverse, is the
                // partner's word against its own server: believe the server.
                let says_folder = row.resource_type == "folder";
                if listing.item.is_folder != says_folder {
                    tracing::debug!(
                        target: "oxicloud::ocm",
                        share_id = %id,
                        "received share kind differs from its offer"
                    );
                }
                true
            }
            Err(_) => false,
        };
        if !proved {
            // 5 s, 10 s, 20 s … capped at five minutes; the pass that
            // removes unproved offers ends the series.
            let retry_in = (5_i32 << row.probe_attempts.clamp(0, 6)).min(300);
            let _ = self.repo.defer_proof(id, retry_in).await;
            return false;
        }
        match self.repo.promote_verified(id).await {
            Ok(true) => {}
            Ok(false) => return true,
            Err(_) => return false,
        }
        tracing::info!(
            target: "audit",
            event = "ocm.share_received",
            share_id = %id,
            recipient_id = %row.recipient_id,
            sender_id = %row.sender_user_id,
            partner_id = %row.partner_id,
            "🤝 share from a person at a partner received",
        );
        if let Some(notifications) = &self.notifications {
            let payload = PartnerSharePayload {
                share_id: id,
                name: row.name.clone(),
                resource_type: row.resource_type.clone(),
                sender_name: row.sender_name.clone(),
                partner_name: row.partner_name.clone(),
            };
            if let Ok(payload) = serde_json::to_value(&payload)
                && let Err(error) = notifications
                    .create(NewNotification {
                        user_id: row.recipient_id,
                        kind: kind::PARTNER_SHARE_RECEIVED.to_string(),
                        payload,
                    })
                    .await
            {
                tracing::warn!("partner share {id}: bell notification not written: {error}");
            }
        }
        true
    }

    // ── What a member received ──────────────────────────────────────────

    pub async fn list_received(&self, caller: Uuid) -> Result<Vec<ReceivedShareRow>, DomainError> {
        self.repo.list_received(caller).await
    }

    /// One of the caller's own shares, or 404. An id that exists for
    /// someone else is the same 404.
    async fn own_share(&self, caller: Uuid, id: Uuid) -> Result<ReceivedShareRow, DomainError> {
        match self.repo.received_for(id, caller).await? {
            Some(row) => Ok(row),
            None => {
                tracing::info!(
                    target: "audit",
                    event = "partner_share.rejected",
                    reason = "not_found_for_caller",
                    caller_id = %caller,
                    share_id = %id,
                    "👮🏻‍♂️ share from a partner not found for this person",
                );
                Err(DomainError::not_found(ENTITY, id.to_string()))
            }
        }
    }

    pub async fn accept(&self, caller: Uuid, id: Uuid) -> Result<ReceivedShareRow, DomainError> {
        self.own_share(caller, id).await?;
        self.repo.accept_received(id, caller).await?;
        tracing::info!(
            target: "audit",
            event = "ocm.share_accepted",
            caller_id = %caller,
            share_id = %id,
            "🤝 share from a person at a partner accepted",
        );
        self.own_share(caller, id).await
    }

    /// Decline a waiting share, or remove an accepted one. Either way it
    /// is gone from this organization; the partner is not told (OpenCloud
    /// does not tell either), and its own copy of the share stays theirs
    /// to remove.
    pub async fn remove(&self, caller: Uuid, id: Uuid) -> Result<(), DomainError> {
        self.own_share(caller, id).await?;
        self.repo.delete_received(id, caller).await?;
        tracing::info!(
            target: "audit",
            event = "ocm.share_declined",
            caller_id = %caller,
            share_id = %id,
            "🤝 share from a person at a partner declined or removed",
        );
        Ok(())
    }

    /// A share the caller accepted and this organization lets them use
    /// right now.
    ///
    /// Two things are decided here, and both are this organization's
    /// own: the member accepted the share, and the partner may be used.
    /// What the SHARE allows (whether it still stands, until when, read
    /// or write) is the sender's server's decision on every request, and
    /// nothing stored here stands in for it. The end date and `can_write`
    /// of the stored row are what the offer said when it arrived: the
    /// sender can move the date or change the role without telling
    /// anyone, so a request is never refused on them without asking. Both
    /// used to be refused here, for ever, on the first offer's word.
    async fn usable_share(&self, caller: Uuid, id: Uuid) -> Result<ReceivedShareRow, DomainError> {
        let row = self.own_share(caller, id).await?;
        if row.state != "accepted" {
            return Err(DomainError::new(
                ErrorKind::PreconditionFailed,
                ENTITY,
                "Accept the share first.",
            ));
        }
        if !row.partner_usable {
            // The member's own share, refused for a reason that is not
            // theirs to change: said in the audit log like every other
            // refusal here.
            tracing::info!(
                target: "audit",
                event = "partner_share.rejected",
                reason = "partner_not_active",
                caller_id = %caller,
                share_id = %row.id,
                partner_id = %row.partner_id,
                "👮🏻‍♂️ use of a share from a partner refused",
            );
            return Err(DomainError::new(
                ErrorKind::AccessDenied,
                ENTITY,
                "Sharing with that organization is switched off at the moment.",
            ));
        }
        Ok(row)
    }

    fn secret_of(&self, row: &ReceivedShareRow) -> Result<String, DomainError> {
        self.secrets
            .open(Self::tenant()?, &row.secret_sealed)
            .map_err(|error| {
                // The key was changed or lost, or the value damaged; the
                // line says which (`other_key` names the key that would
                // open it, the same fingerprint the start logs). Never a
                // reason to try without the secret, or with another
                // organization's.
                tracing::error!(
                    target: "audit",
                    event = "ocm.secret_unreadable",
                    reason = error.reason(),
                    share_id = %row.id,
                    key_fingerprint = %self.secrets.fingerprint_text(),
                    "🔐 a received share's secret cannot be read with the configured key: {error}",
                );
                DomainError::internal_error(ENTITY, "the share's secret cannot be read")
            })
    }

    /// The address of an item inside a share. `segments` are names a
    /// member's request gave; each must be a plain name.
    fn item_path(row: &ReceivedShareRow, segments: &[&str]) -> Result<String, DomainError> {
        if segments.len() > 64 || !segments.iter().all(|name| is_safe_name(name)) {
            return Err(DomainError::validation_error(
                "That is not a path inside the share.",
            ));
        }
        Ok(child_path(&row.dav_path, segments))
    }

    /// Note how a use of the share went, and turn a failure into what the
    /// member is told. A failure never removes or disables the share:
    /// the next attempt starts fresh.
    async fn outcome<T>(
        &self,
        row: &ReceivedShareRow,
        result: Result<T, PartnerFailure>,
    ) -> Result<T, DomainError> {
        match result {
            Ok(value) => {
                let _ = self.repo.record_received_use(row.id, Ok(())).await;
                Ok(value)
            }
            Err(failure) => {
                if failure.is_about_the_share() {
                    let _ = self
                        .repo
                        .record_received_use(row.id, Err(failure.key()))
                        .await;
                }
                Err(failure.into_error(&row.partner_name))
            }
        }
    }

    /// What the partner says about the item at `segments`: with depth 0
    /// about the item alone, with depth 1 also what is directly in it.
    async fn item_of(
        &self,
        row: &ReceivedShareRow,
        segments: &[&str],
        depth: u8,
    ) -> Result<RemoteListing, PartnerFailure> {
        let host = OcmHost::parse(&row.partner_host).map_err(|_| PartnerFailure::Unreachable)?;
        let path = Self::item_path(row, segments).map_err(|_| PartnerFailure::BadPath)?;
        let secret = self.secret_of(row).map_err(|_| PartnerFailure::Secret)?;
        let answer = self
            .http
            .propfind(&host, &path, &secret, depth)
            .await
            .map_err(PartnerFailure::from)?;
        if answer.status != 207 {
            return Err(PartnerFailure::from_read_status(answer.status));
        }
        parse_multistatus(&answer.body, &path, MAX_LISTING_ENTRIES)
            .map_err(|_| PartnerFailure::Unreadable)
    }

    /// The item at `segments` inside the share, and for a folder what is
    /// directly in it.
    pub async fn browse(
        &self,
        caller: Uuid,
        id: Uuid,
        segments: &[&str],
    ) -> Result<(ReceivedShareRow, RemoteListing), DomainError> {
        let mut row = self.usable_share(caller, id).await?;
        let listing = self.item_of(&row, segments, 1).await;
        let listing = self.outcome(&row, listing).await?;
        // The partner said what the share's top item allows (OxiNimbus
        // and OpenCloud both do, in `oc:permissions`): that is what is
        // shown from now on. A partner that says nothing leaves the hint
        // as it is.
        if segments.is_empty()
            && let Some(can_write) = listing.item.can_write
        {
            self.note_can_write(&row, can_write).await;
            row.can_write = can_write;
        }
        Ok((row, listing))
    }

    /// Correct what is shown about writing to a share, when the partner's
    /// answer shows it to be different. Display only: no request is
    /// decided on the stored value.
    async fn note_can_write(&self, row: &ReceivedShareRow, can_write: bool) {
        if row.can_write != can_write
            && let Err(error) = self.repo.set_received_can_write(row.id, can_write).await
        {
            tracing::warn!(
                "partner share {}: write hint not corrected: {error}",
                row.id
            );
        }
    }

    /// How a write through the share went, for the member and for what
    /// is shown: a write the partner took shows the share takes changes,
    /// and its "no" to one shows it does not, whatever the offer said.
    ///
    /// The "no" to a write is a 403, and so is the "no" to everything on
    /// a share that cannot be used at the moment. Which of the two it was
    /// is asked, with one read of the share ([`refused_write`]). It used
    /// to be taken for view-only each time: a partner that had only
    /// paused left the member with a share marked view-only, and an audit
    /// line about a role change nobody had made.
    ///
    /// The partner's "no" is passed on, with its line in the audit log.
    /// This server used to say it itself, without asking, from the copy
    /// of the offer it had stored.
    async fn write_outcome(
        &self,
        caller: Uuid,
        row: &ReceivedShareRow,
        mut result: Result<(), PartnerFailure>,
    ) -> Result<(), DomainError> {
        let mut can_write = result.is_ok().then_some(true);
        if result == Err(PartnerFailure::ReadOnly) {
            let share = self.item_of(row, &[], 0).await;
            let (failure, shown) = refused_write(share.map(|listing| listing.item.can_write));
            result = Err(failure);
            can_write = shown;
        }
        if let Err(failure @ (PartnerFailure::ReadOnly | PartnerFailure::Withdrawn)) = result {
            tracing::info!(
                target: "audit",
                event = "partner_share.rejected",
                reason = failure.key(),
                caller_id = %caller,
                share_id = %row.id,
                partner_id = %row.partner_id,
                "👮🏻‍♂️ change to a share from a partner refused by the partner",
            );
        }
        if let Some(can_write) = can_write {
            self.note_can_write(row, can_write).await;
        }
        self.outcome(row, result).await
    }

    /// Start reading a file inside the share (the shared file itself when
    /// `segments` is empty). The name returned is for the download; it is
    /// ours, never a header the partner sent.
    pub async fn download(
        &self,
        caller: Uuid,
        id: Uuid,
        segments: &[&str],
        range: Option<&str>,
    ) -> Result<(Download, String), DomainError> {
        let row = self.usable_share(caller, id).await?;
        let name = segments
            .last()
            .map(|name| (*name).to_string())
            .unwrap_or_else(|| row.name.clone());
        let opened = async {
            let host =
                OcmHost::parse(&row.partner_host).map_err(|_| PartnerFailure::Unreachable)?;
            let path = Self::item_path(&row, segments).map_err(|_| PartnerFailure::BadPath)?;
            let secret = self.secret_of(&row).map_err(|_| PartnerFailure::Secret)?;
            let download = self
                .http
                .open(&host, &path, &secret, range)
                .await
                .map_err(PartnerFailure::from)?;
            match download.status {
                200 | 206 => Ok(download),
                status => Err(PartnerFailure::from_download_status(status)),
            }
        }
        .await;
        Ok((self.outcome(&row, opened).await?, name))
    }

    /// Write a file of `length` bytes into a folder of the share. Whether
    /// the share takes it is the partner's answer, not the stored hint.
    pub async fn upload(
        &self,
        caller: Uuid,
        id: Uuid,
        segments: &[&str],
        body: reqwest::Body,
        length: u64,
    ) -> Result<(), DomainError> {
        let row = self.usable_share(caller, id).await?;
        if segments.is_empty() {
            return Err(DomainError::validation_error("Name the file to write."));
        }
        let written = async {
            let host =
                OcmHost::parse(&row.partner_host).map_err(|_| PartnerFailure::Unreachable)?;
            let path = Self::item_path(&row, segments).map_err(|_| PartnerFailure::BadPath)?;
            let secret = self.secret_of(&row).map_err(|_| PartnerFailure::Secret)?;
            match self
                .http
                .put(&host, &path, &secret, body, length)
                .await
                .map_err(PartnerFailure::from)?
            {
                200 | 201 | 204 => Ok(()),
                403 => Err(PartnerFailure::ReadOnly),
                status => Err(PartnerFailure::from_status(status)),
            }
        }
        .await;
        self.write_outcome(caller, &row, written).await
    }

    /// Create a folder inside the share.
    pub async fn create_folder(
        &self,
        caller: Uuid,
        id: Uuid,
        segments: &[&str],
    ) -> Result<(), DomainError> {
        let row = self.usable_share(caller, id).await?;
        if segments.is_empty() {
            return Err(DomainError::validation_error("Name the folder to create."));
        }
        let created = async {
            let host =
                OcmHost::parse(&row.partner_host).map_err(|_| PartnerFailure::Unreachable)?;
            let path = Self::item_path(&row, segments).map_err(|_| PartnerFailure::BadPath)?;
            let secret = self.secret_of(&row).map_err(|_| PartnerFailure::Secret)?;
            match self
                .http
                .mkcol(&host, &path, &secret)
                .await
                .map_err(PartnerFailure::from)?
            {
                200 | 201 | 204 => Ok(()),
                403 => Err(PartnerFailure::ReadOnly),
                // RFC 4918: MKCOL on something that exists.
                405 => Err(PartnerFailure::Exists),
                status => Err(PartnerFailure::from_status(status)),
            }
        }
        .await;
        self.write_outcome(caller, &row, created).await
    }

    // ── Housekeeping ────────────────────────────────────────────────────

    /// One pass for the organization in scope: retry the proofs that are
    /// due, then remove what has run out or lost its other half.
    ///
    /// The proofs are the only part that calls another server, and the
    /// only part with a clock on it ([`PROOF_BUDGET`]): a few at a time,
    /// and none is started when the time is up. One that was not started
    /// keeps its place (`next_probe_at` is untouched) and is first in
    /// line next time; one that failed says when to come back. One that
    /// is under way is never cut short: between the partner's answer and
    /// the recipient's notification there is more than one step, and a
    /// share could otherwise appear without the notification. Only offers
    /// of partners that may be used right now are on the list at all
    /// ([`OcmPgRepository::due_for_proof`]), and [`Self::prove`] asks
    /// again before it calls.
    ///
    /// They come before the clearing up, so that an offer gets the try
    /// that is due before the ones that never proved themselves are
    /// dropped.
    pub async fn housekeeping_pass(&self) {
        match self.repo.due_for_proof(PROOFS_PER_PASS).await {
            Ok(due) => {
                let left = started_within(due, PROOFS_AT_ONCE, PROOF_BUDGET, |id| async move {
                    self.prove(id).await;
                })
                .await;
                if left > 0 {
                    tracing::debug!(
                        target: "oxicloud::ocm",
                        left,
                        "partner sharing housekeeping: proofs left for the next pass"
                    );
                }
            }
            Err(error) => {
                tracing::warn!("partner sharing housekeeping: proof list failed: {error}")
            }
        }
        // An offer the partner never honoured: somebody used a contact's
        // name, or the partner does not serve what it offers. One line
        // for each, when it is given up and not for every failed try;
        // it used to leave nothing but a number in the line below.
        let unproved = match self.repo.drop_unproved().await {
            Ok(dropped) => {
                for offer in &dropped {
                    tracing::info!(
                        target: "audit",
                        event = "ocm.share_rejected",
                        reason = "not_served_by_partner",
                        share_id = %offer.id,
                        partner_id = %offer.partner_id,
                        sender_id = %offer.sender_user_id,
                        recipient_id = %offer.recipient_id,
                        attempts = offer.probe_attempts,
                        "👮🏻‍♂️ share offer dropped: the partner never served what was offered in its name",
                    );
                }
                Some(dropped.len())
            }
            Err(error) => {
                tracing::warn!(
                    "partner sharing housekeeping: unproved offers not dropped: {error}"
                );
                None
            }
        };
        // What was removed is said whenever anything was, also when one
        // of the statements failed: a pass that removed grants and then
        // hit an error used to leave no line at all.
        let (counts, error) = self.repo.sweep().await;
        if let Some((unproved_received, complete)) = pass_line(unproved, counts, error.is_some()) {
            tracing::info!(
                target: "audit",
                event = "ocm.housekeeping",
                undelivered_reverted = counts.undelivered_reverted,
                share_records_without_grant = counts.share_records_without_grant,
                grants_without_share_record = counts.grants_without_share_record,
                unproved_received,
                expired_invites = counts.expired_invites,
                complete,
                "🧹 partner sharing housekeeping removed stale rows",
            );
        }
        if let Some(error) = error {
            tracing::warn!("partner sharing housekeeping: sweep not finished: {error}");
        }
    }

    /// The loop that runs [`Self::housekeeping_pass`] for every
    /// organization that has a partner, about once a minute.
    ///
    /// The organizations are handled side by side, [`PASSES_AT_ONCE`] at
    /// a time, each waited for [`PASS_BUDGET`] at most: one organization
    /// whose partner answers slowly, or not at all, does not hold up the
    /// others' housekeeping by more than that. They used to be walked one
    /// after another with no clock, so every organization on the server
    /// waited behind the slowest partner of any of them.
    ///
    /// Each pass is a task of its own ([`in_own_task`]), which goes on
    /// when it is no longer waited for. A pass that was dropped when its
    /// time was up could have removed grants and never have said so. The
    /// organization in scope is a task-local set around the pass's own
    /// future ([`tenant_context::scope`]).
    pub fn spawn_housekeeping(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let under_way = UnderWay::default();
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let tenants =
                    tenant_context::platform_scope(self.repo.tenants_with_partners()).await;
                match tenants {
                    Ok(tenants) => {
                        let late = each_within(tenants, PASSES_AT_ONCE, PASS_BUDGET, |tenant| {
                            let service = Arc::clone(&self);
                            in_own_task(&under_way, tenant, async move {
                                tenant_context::scope(tenant, service.housekeeping_pass()).await;
                            })
                        })
                        .await;
                        for tenant in late {
                            tracing::warn!(
                                tenant_id = %tenant.as_uuid(),
                                "partner sharing housekeeping: a pass is still running after its \
                                 time limit; it goes on by itself, and no other is started for \
                                 that organization until it has ended"
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            "partner sharing housekeeping: organizations not listed: {error}"
                        );
                    }
                }
            }
        })
    }
}

/// Why an offer is not kept although everything it claims fits: too many
/// are waiting already. `unproved` are the offers not yet proved (from
/// the partner, and of those the ones for this recipient), `waiting` the
/// proved ones from this sender that this recipient has not answered.
fn over_the_limits(unproved: UnprovedCounts, waiting: i64) -> Option<&'static str> {
    if unproved.for_recipient >= MAX_UNVERIFIED_PER_RECIPIENT
        || unproved.from_partner >= MAX_UNVERIFIED_PER_PARTNER
    {
        Some("too_many_unproved")
    } else if waiting >= MAX_WAITING_PER_SENDER {
        Some("too_many_pending")
    } else {
        None
    }
}

/// Call `mark` until it has recorded a delivery: once per entry of
/// `waits_ms`, after waiting that long. `Ok(true)` ends it well. An
/// error is tried again, and the last one is the answer when every try
/// failed. `Ok(false)` is not tried again: there is no record to mark,
/// and waiting does not bring one back.
///
/// Kept apart from the store so that the rule can be tested: a send the
/// partner accepted is not given up at the first write that fails.
async fn recorded_within<Fut>(
    waits_ms: &[u64],
    mut mark: impl FnMut() -> Fut,
) -> Result<(), DomainError>
where
    Fut: Future<Output = Result<bool, DomainError>>,
{
    let mut failed = None;
    for wait in waits_ms {
        if *wait > 0 {
            tokio::time::sleep(Duration::from_millis(*wait)).await;
        }
        match mark().await {
            Ok(true) => return Ok(()),
            Ok(false) => {
                return Err(DomainError::new(
                    ErrorKind::Conflict,
                    ENTITY,
                    "The share was withdrawn while it was being sent. Share it again.",
                ));
            }
            Err(error) => failed = Some(error),
        }
    }
    Err(failed
        .unwrap_or_else(|| DomainError::internal_error(ENTITY, "share delivery not recorded")))
}

/// What a refused write through a share was, from what the partner says
/// about the share itself when asked right after (`share`: whether it
/// takes changes, where the partner reports that). The failure to pass
/// on, and what to show about writing from now on (`None`: leave it).
///
/// The share cannot be read either: it was withdrawn, or is paused, and
/// that says nothing about its role. It can be read: this was a "no" to
/// changes, and what the partner reports about them is shown; a partner
/// that reports nothing has just said no. The question got no answer:
/// the refusal stands, and nothing is concluded from it.
fn refused_write(share: Result<Option<bool>, PartnerFailure>) -> (PartnerFailure, Option<bool>) {
    match share {
        Err(PartnerFailure::Withdrawn) => (PartnerFailure::Withdrawn, None),
        Err(_) => (PartnerFailure::ReadOnly, None),
        Ok(reported) => (PartnerFailure::ReadOnly, Some(reported.unwrap_or(false))),
    }
}

/// What a housekeeping pass's audit line says about the pass: how many
/// unproved offers went, and whether every statement ran. `None`: nothing
/// was removed, and there is no line.
///
/// `unproved` is `None` when that statement failed, `sweep_failed` when
/// one of the sweep's did. The first used to be left out, so a pass in
/// which it failed said `complete = true`.
fn pass_line(
    unproved: Option<usize>,
    counts: SweepCounts,
    sweep_failed: bool,
) -> Option<(usize, bool)> {
    let dropped = unproved.unwrap_or(0);
    (dropped > 0 || counts != SweepCounts::default())
        .then_some((dropped, unproved.is_some() && !sweep_failed))
}

/// Run `work` for every item, at most `at_once` of them side by side,
/// and start none once `budget` is over. What was started is finished.
/// Answers how many items were not started.
async fn started_within<T, Fut>(
    items: Vec<T>,
    at_once: usize,
    budget: Duration,
    work: impl Fn(T) -> Fut,
) -> usize
where
    Fut: Future<Output = ()>,
{
    let since = std::time::Instant::now();
    let left = std::sync::atomic::AtomicUsize::new(0);
    futures::stream::iter(items)
        .for_each_concurrent(at_once, |item| {
            let (work, left) = (&work, &left);
            async move {
                if since.elapsed() < budget {
                    work(item).await;
                } else {
                    left.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        })
        .await;
    left.into_inner()
}

/// The keys [`in_own_task`] has work running for.
type UnderWay<K> = Arc<Mutex<HashSet<K>>>;

/// Run `work` for `key` in a task of its own, and wait for it. Whoever
/// stops waiting does not stop the work, and a panic in it ends that task
/// and not the caller's. Nothing is started for a key whose last work is
/// still under way: that one goes first.
async fn in_own_task<K, Fut>(under_way: &UnderWay<K>, key: K, work: Fut)
where
    K: Copy + Eq + Hash + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    /// Gives the key back when the work ends, however it ends.
    struct Done<K: Eq + Hash>(UnderWay<K>, K);
    impl<K: Eq + Hash> Drop for Done<K> {
        fn drop(&mut self) {
            if let Ok(mut keys) = self.0.lock() {
                keys.remove(&self.1);
            }
        }
    }
    if !under_way.lock().is_ok_and(|mut keys| keys.insert(key)) {
        return;
    }
    let done = Done(Arc::clone(under_way), key);
    let task = tokio::spawn(async move {
        let _done = done;
        work.await;
    });
    if let Err(error) = task.await {
        tracing::error!("partner sharing housekeeping: a pass ended abnormally: {error}");
    }
}

/// Run `work` for every item, at most `at_once` of them side by side,
/// and give each at most `budget`. Work that is not done by then is
/// dropped where it stands, and its item is in the answer. (What the
/// housekeeping loop gives it to do is to wait for a task, so what it
/// drops is the waiting: [`in_own_task`].)
///
/// The shape of the housekeeping loop, kept apart from what it does so
/// that it can be tested: no item waits for another's work longer than
/// its turn among `at_once`, and none holds its place longer than
/// `budget`.
async fn each_within<T, Fut>(
    items: Vec<T>,
    at_once: usize,
    budget: Duration,
    work: impl Fn(T) -> Fut,
) -> Vec<T>
where
    T: Clone,
    Fut: Future<Output = ()>,
{
    let late = std::sync::Mutex::new(Vec::new());
    futures::stream::iter(items)
        .for_each_concurrent(at_once, |item| {
            let run = work(item.clone());
            let late = &late;
            async move {
                if tokio::time::timeout(budget, run).await.is_err()
                    && let Ok(mut late) = late.lock()
                {
                    late.push(item);
                }
            }
        })
        .await;
    late.into_inner().unwrap_or_default()
}

/// How a call to a partner about a received share went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartnerFailure {
    /// 401 or 403, or 500 to a read
    /// ([`PartnerFailure::from_read_status`]): the secret no longer opens
    /// the share.
    Withdrawn,
    NotFound,
    Exists,
    /// 507, or 413 from a size limit.
    NoSpace,
    /// 423, or 412 from a lock.
    Locked,
    /// 403 to a write: the partner knows the share and will not take
    /// changes through it (the sender made it view-only since). Whether
    /// it was that is asked before the member is told
    /// ([`refused_write`]): a share that cannot be used at all answers a
    /// write the same way.
    ReadOnly,
    /// The partner answered, and says that what was asked for is no file
    /// to send: a folder, or a range the file does not have.
    NotAFile,
    Unreachable,
    Unreadable,
    BadPath,
    Secret,
}

impl PartnerFailure {
    /// What a partner's answer to a GET means, where that differs from
    /// the other calls: 400, 405 or 501 for a folder (this server says
    /// 400; OpenCloud sends an empty file instead), 416 for a range
    /// outside the file. Each is about one request. They used to be read
    /// as "could not be reached" and noted on the whole share.
    fn from_download_status(status: u16) -> Self {
        match status {
            400 | 405 | 416 | 501 => Self::NotAFile,
            _ => Self::from_read_status(status),
        }
    }

    /// What a partner's answer to a read (PROPFIND, GET) means.
    ///
    /// OpenCloud answers a secret it no longer knows, which is every share
    /// its user took back, with 500 and an empty body: its share manager
    /// says "not found", its gateway makes an internal error of that, and
    /// its WebDAV door answers any failed sign-in it has no number for
    /// with 500. Whatever else can go wrong with a read there has a number
    /// of its own (401, 403, 404, or 502 to 504 from what stands before
    /// it). Only for reads: a write answered 500 may have reached the item
    /// and failed on it.
    ///
    /// A partner that answers 500 for a fault of its own is misread until
    /// it answers again: the note on the share goes with the next read
    /// that works, and nothing is removed on the strength of it.
    fn from_read_status(status: u16) -> Self {
        match status {
            500 => Self::Withdrawn,
            _ => Self::from_status(status),
        }
    }

    fn from_status(status: u16) -> Self {
        match status {
            401 | 403 => Self::Withdrawn,
            404 | 410 => Self::NotFound,
            409 => Self::NotFound,
            413 | 507 => Self::NoSpace,
            412 | 423 => Self::Locked,
            _ => Self::Unreachable,
        }
    }

    /// Whether the failure says something about the share (shown on it)
    /// rather than about one request.
    fn is_about_the_share(self) -> bool {
        matches!(self, Self::Withdrawn | Self::Unreachable | Self::Unreadable)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Withdrawn => "withdrawn",
            Self::NotFound => "not_found",
            Self::Exists => "exists",
            Self::NoSpace => "no_space",
            Self::Locked => "locked",
            Self::ReadOnly => "read_only",
            Self::NotAFile => "not_a_file",
            Self::Unreachable => "unreachable",
            Self::Unreadable => "unreadable",
            Self::BadPath => "bad_path",
            Self::Secret => "secret_unreadable",
        }
    }

    fn into_error(self, partner: &str) -> DomainError {
        match self {
            Self::Withdrawn => DomainError::new(
                ErrorKind::AccessDenied,
                ENTITY,
                format!(
                    "{partner} no longer gives access to this share. It may have been withdrawn."
                ),
            ),
            Self::NotFound => DomainError::not_found(ENTITY, "that item"),
            Self::Exists => DomainError::new(
                ErrorKind::AlreadyExists,
                ENTITY,
                "There is already an item with that name.",
            ),
            Self::NoSpace => DomainError::quota_exceeded(format!(
                "{partner} has no room for this file, or does not take files this large."
            )),
            Self::Locked => DomainError::new(
                ErrorKind::Conflict,
                ENTITY,
                "The item is in use at the partner. Try again later.",
            ),
            Self::ReadOnly => DomainError::new(
                ErrorKind::AccessDenied,
                ENTITY,
                format!("{partner} does not take changes to this share. It may be view-only now."),
            ),
            Self::NotAFile => DomainError::validation_error(
                "That cannot be downloaded: it is a folder, or the part asked for is not in the file.",
            ),
            Self::Unreachable | Self::Unreadable => unreachable_partner(partner),
            Self::BadPath => DomainError::validation_error("That is not a path inside the share."),
            Self::Secret => {
                DomainError::internal_error(ENTITY, "the share's secret cannot be read")
            }
        }
    }
}

impl From<OcmHttpError> for PartnerFailure {
    fn from(error: OcmHttpError) -> Self {
        match error {
            OcmHttpError::Status(status) => Self::from_status(status),
            _ => Self::Unreachable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What a member is told must not depend on reading a status code:
    // these are the answers OpenCloud and OxiNimbus give, mapped once.
    #[test]
    fn partner_answers_become_things_a_member_can_act_on() {
        assert_eq!(PartnerFailure::from_status(401), PartnerFailure::Withdrawn);
        assert_eq!(PartnerFailure::from_status(403), PartnerFailure::Withdrawn);
        assert_eq!(PartnerFailure::from_status(404), PartnerFailure::NotFound);
        assert_eq!(PartnerFailure::from_status(507), PartnerFailure::NoSpace);
        assert_eq!(PartnerFailure::from_status(423), PartnerFailure::Locked);
        assert_eq!(
            PartnerFailure::from_status(302),
            PartnerFailure::Unreachable
        );
        assert_eq!(
            PartnerFailure::from(OcmHttpError::Refused("non_public_address")),
            PartnerFailure::Unreachable
        );
    }

    // A download of a folder, or of a range past the end of a file, was
    // answered 503 "could not be reached" and marked the whole share
    // unreachable, while the published contract says 400: the partner's
    // 400 or 416 fell through to the answer for a server that is down.
    // Only the GET reads them this way, and what says something about the
    // share or the server still does.
    #[test]
    fn asking_for_a_folder_as_a_file_is_a_bad_request_not_a_dead_partner() {
        for status in [400, 405, 416, 501] {
            let failure = PartnerFailure::from_download_status(status);
            assert_eq!(failure, PartnerFailure::NotAFile, "{status}");
            assert!(!failure.is_about_the_share(), "{status}");
            assert_eq!(failure.into_error("Acme").kind, ErrorKind::InvalidInput);
        }
        for status in [401, 403, 404, 423, 500, 502, 503] {
            assert_eq!(
                PartnerFailure::from_download_status(status),
                PartnerFailure::from_read_status(status),
                "{status}"
            );
        }
    }

    // A share taken back at an OpenCloud was shown as "the partner could
    // not be reached": OpenCloud answers 500 for a secret it does not know
    // any more, and every 500 was read as a server that is down. A real
    // OpenCloud 9.1.1 was needed to see it. To a read, 500 now means the
    // share is gone; a server that is really down (502 to 504, or no
    // answer) still says so, and so does a write that ended in 500.
    #[test]
    fn a_share_taken_back_at_opencloud_is_withdrawn_not_unreachable() {
        for read in [
            PartnerFailure::from_read_status,
            PartnerFailure::from_download_status,
        ] {
            let failure = read(500);
            assert_eq!(failure, PartnerFailure::Withdrawn);
            assert_eq!(failure.key(), "withdrawn");
            assert_eq!(failure.into_error("Acme").kind, ErrorKind::AccessDenied);
            for status in [502, 503, 504] {
                assert_eq!(read(status), PartnerFailure::Unreachable, "{status}");
            }
        }
        assert_eq!(
            PartnerFailure::from_status(500),
            PartnerFailure::Unreachable,
            "a write"
        );
    }

    // A wrong name in one request says nothing about the share; only
    // "the partner turned us away" and "the partner is not there" are
    // shown on the share itself.
    #[test]
    fn only_failures_of_the_share_itself_are_recorded_on_it() {
        for failure in [
            PartnerFailure::Withdrawn,
            PartnerFailure::Unreachable,
            PartnerFailure::Unreadable,
        ] {
            assert!(failure.is_about_the_share(), "{failure:?}");
        }
        for failure in [
            PartnerFailure::NotFound,
            PartnerFailure::Exists,
            PartnerFailure::NoSpace,
            PartnerFailure::Locked,
            PartnerFailure::ReadOnly,
            PartnerFailure::NotAFile,
            PartnerFailure::BadPath,
            PartnerFailure::Secret,
        ] {
            assert!(!failure.is_about_the_share(), "{failure:?}");
        }
    }

    // An offer costs whoever sends it one request, and anyone can send
    // one in a partner's name for a member and a contact it knows of.
    // The cap used to be 50 per partner and nothing else: fifty forged
    // offers for one member kept every real offer of that partner out,
    // for everyone, for as long as they were renewed. Now one member's
    // share of the waiting room is small, the partner's ceiling is above
    // it, and a real sender cannot pile up unanswered shares either.
    #[test]
    fn offers_are_limited_per_recipient_below_the_partners_ceiling() {
        let unproved = |from_partner, for_recipient| UnprovedCounts {
            from_partner,
            for_recipient,
        };
        assert_eq!(over_the_limits(unproved(0, 0), 0), None);
        // One member at their limit is refused more…
        assert_eq!(
            over_the_limits(
                unproved(MAX_UNVERIFIED_PER_RECIPIENT, MAX_UNVERIFIED_PER_RECIPIENT),
                0
            ),
            Some("too_many_unproved")
        );
        // …and nobody else is: the same partner, another recipient.
        assert_eq!(
            over_the_limits(unproved(MAX_UNVERIFIED_PER_RECIPIENT, 0), 0),
            None
        );
        const { assert!(MAX_UNVERIFIED_PER_RECIPIENT < MAX_UNVERIFIED_PER_PARTNER) };
        // The partner's ceiling holds whoever the offers are for.
        assert_eq!(
            over_the_limits(unproved(MAX_UNVERIFIED_PER_PARTNER, 0), 0),
            Some("too_many_unproved")
        );
        // Proved and unanswered, from one sender to one member.
        assert_eq!(
            over_the_limits(unproved(0, 0), MAX_WAITING_PER_SENDER - 1),
            None
        );
        assert_eq!(
            over_the_limits(unproved(0, 0), MAX_WAITING_PER_SENDER),
            Some("too_many_pending")
        );
    }

    // The housekeeping loop walked the organizations one after another
    // and waited for each: one organization whose partner did not answer
    // held up the housekeeping of every other organization on the server.
    // The loop's shape, without what it does: a piece of work that never
    // ends costs the others its time limit at most, not for ever; no more
    // than the bound run at once; and what was cut short is named.
    #[tokio::test]
    async fn one_slow_item_does_not_hold_up_the_others() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Counts down when its work ends, or is dropped unfinished.
        struct Slot<'a>(&'a AtomicUsize);
        impl Drop for Slot<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let done = std::sync::Mutex::new(Vec::new());
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let started = std::time::Instant::now();

        let late = each_within(
            (0..7).collect::<Vec<u32>>(),
            2,
            Duration::from_millis(150),
            |item| {
                let (done, running, most) = (&done, &running, &most);
                async move {
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    let _slot = Slot(running);
                    most.fetch_max(now, Ordering::SeqCst);
                    if item == 1 {
                        // The partner that never answers.
                        std::future::pending::<()>().await;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    done.lock().unwrap().push(item);
                }
            },
        )
        .await;

        let mut done = done.into_inner().unwrap();
        done.sort_unstable();
        assert_eq!(done, vec![0, 2, 3, 4, 5, 6], "everyone else was served");
        assert_eq!(late, vec![1], "and the one cut short is named");
        assert!(
            most.load(Ordering::SeqCst) <= 2,
            "never more than the bound at once"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the round ends: {:?}",
            started.elapsed()
        );
    }

    // A pass was dropped where it stood when its time was up. Its removals
    // are statements that commit one by one and are written to the audit
    // log at the end, so grants could go without a line; and a proof
    // dropped between the partner's answer and the bell left a share in
    // the list that its recipient was never told of. Nobody waits longer
    // than before, and what was begun is finished: the work outlives the
    // waiting, a second round does not start the same work beside it, and
    // a pass that panics takes nobody else's down.
    #[tokio::test]
    async fn work_that_is_no_longer_waited_for_is_finished_all_the_same() {
        let finished = Arc::new(Mutex::new(Vec::new()));
        let under_way = UnderWay::default();
        let round = |budget_ms: u64| {
            let (finished, under_way) = (Arc::clone(&finished), &under_way);
            each_within(
                vec!["slow", "broken", "quick"],
                3,
                Duration::from_millis(budget_ms),
                move |item| {
                    let finished = Arc::clone(&finished);
                    in_own_task(under_way, item, async move {
                        match item {
                            "slow" => tokio::time::sleep(Duration::from_millis(400)).await,
                            "broken" => panic!("one organization's pass"),
                            _ => {}
                        }
                        finished.lock().unwrap().push(item);
                    })
                },
            )
        };

        let late = round(50).await;
        assert_eq!(late, vec!["slow"], "waited for no longer than its budget");
        assert_eq!(*finished.lock().unwrap(), vec!["quick"]);

        // The next round comes while the slow one is still at it.
        let late = round(50).await;
        assert_eq!(late, Vec::<&str>::new(), "not started a second time");

        let since = std::time::Instant::now();
        while finished.lock().unwrap().len() < 3 && since.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut done = finished.lock().unwrap().clone();
        done.sort_unstable();
        assert_eq!(done, vec!["quick", "quick", "slow"], "once, and to its end");
        assert!(
            under_way.lock().unwrap().is_empty(),
            "and every key is free for the next round, a panic's too"
        );
    }

    // The same rule for the proofs inside a pass: the time limit is on
    // starting them.
    #[tokio::test]
    async fn no_proof_is_started_after_the_time_is_up_and_none_is_cut_short() {
        let finished = Mutex::new(Vec::new());
        let left = started_within(
            (0..6).collect::<Vec<u32>>(),
            2,
            Duration::from_millis(30),
            |item| {
                let finished = &finished;
                async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    finished.lock().unwrap().push(item);
                }
            },
        )
        .await;
        let mut finished = finished.into_inner().unwrap();
        finished.sort_unstable();
        assert_eq!(finished, vec![0, 1], "what was started was finished");
        assert_eq!(left, 4, "the rest was not started");
    }

    // The line of a pass said `complete = true` when the unproved offers
    // could not be dropped: only the sweep's statements were asked.
    #[test]
    fn a_pass_is_complete_only_when_every_statement_ran() {
        let some = SweepCounts {
            expired_invites: 2,
            ..Default::default()
        };
        let none = SweepCounts::default();
        assert_eq!(pass_line(Some(0), none, false), None, "nothing to say");
        assert_eq!(pass_line(None, none, true), None, "nor anything removed");
        assert_eq!(pass_line(Some(3), none, false), Some((3, true)));
        assert_eq!(pass_line(Some(0), some, false), Some((0, true)));
        assert_eq!(pass_line(Some(0), some, true), Some((0, false)));
        assert_eq!(
            pass_line(None, some, false),
            Some((0, false)),
            "the unproved offers were not dropped"
        );
    }

    // Every 403 to a write was read as "view-only". A partner that had
    // paused, or switched the person off, answers a write with the same
    // 403: the member was told the share was view-only, the list went on
    // saying so after the partner was back, and the audit log named a
    // role change nobody had made. What the partner says about the share
    // itself tells the two apart.
    #[test]
    fn a_refused_write_means_view_only_only_when_the_share_can_be_read() {
        // Read, and the partner says view-only, or says nothing about it.
        for reported in [Some(false), None] {
            assert_eq!(
                refused_write(Ok(reported)),
                (PartnerFailure::ReadOnly, Some(false)),
                "{reported:?}"
            );
        }
        // Read, and the share does take changes: this one was refused,
        // and that is no reason to show the share as view-only.
        assert_eq!(
            refused_write(Ok(Some(true))),
            (PartnerFailure::ReadOnly, Some(true))
        );
        // Refused as a whole: withdrawn or paused, and the hint stays.
        assert_eq!(
            refused_write(Err(PartnerFailure::Withdrawn)),
            (PartnerFailure::Withdrawn, None)
        );
        // No answer to the question: nothing is concluded.
        for unknown in [PartnerFailure::Unreachable, PartnerFailure::Unreadable] {
            assert_eq!(
                refused_write(Err(unknown)),
                (PartnerFailure::ReadOnly, None),
                "{unknown:?}"
            );
        }
    }

    // The partner had said yes, the one write that records it failed, and
    // the member was told the share had failed; five minutes later the
    // housekeeping took the grant away without a line. The write is tried
    // again now. What must hold: a later try that works is a share that
    // was sent; every try failing is an error (the caller then takes the
    // share back and says so); and a record that is gone is not waited
    // for, because it does not come back.
    #[tokio::test]
    async fn an_accepted_send_is_not_given_up_at_the_first_failed_write() {
        let away = || DomainError::internal_error(ENTITY, "database away");

        let mut tries = 0;
        let third_time = recorded_within(&[0, 1, 1], || {
            tries += 1;
            let now = tries;
            async move { if now < 3 { Err(away()) } else { Ok(true) } }
        })
        .await;
        assert!(third_time.is_ok(), "recorded on the third try");
        assert_eq!(tries, 3);

        let mut tries = 0;
        let never = recorded_within(&[0, 1, 1], || {
            tries += 1;
            async move { Err(away()) }
        })
        .await;
        assert_eq!(tries, 3, "every try is used");
        assert_eq!(
            never.unwrap_err().message,
            away().message,
            "and the store's own error is the answer"
        );

        let mut tries = 0;
        let gone = recorded_within(&[0, 1, 1], || {
            tries += 1;
            async move { Ok(false) }
        })
        .await;
        assert_eq!(tries, 1, "no record to mark: not tried again");
        assert_eq!(gone.unwrap_err().kind, ErrorKind::Conflict);
    }

    // A refusal by this server's own network rules must read exactly like
    // an unreachable partner to the member.
    #[test]
    fn a_refused_call_reads_like_an_unreachable_partner() {
        let refused = PartnerFailure::from(OcmHttpError::Refused("ip_literal")).into_error("Acme");
        let down = PartnerFailure::from(OcmHttpError::Unreachable).into_error("Acme");
        assert_eq!(refused.kind, down.kind);
        assert_eq!(refused.message, down.message);
    }
}

// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[cfg(feature = "integration_tests")]
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! Two moments the scripted suites cannot reach, because both ends of
    //! theirs are whole servers that answer at once: what happens here
    //! WHILE a partner is being told about a share, and that a partner
    //! that may not be used is not called at all. The partner is a socket
    //! on this machine that does what the test says; everything on our
    //! side is real. Seeded by the store's helpers, under its own tags.
    use super::*;
    use crate::application::services::user_lifecycle_service::UserLifecycleService;
    use crate::infrastructure::repositories::pg::ocm_pg_repository::integration_tests::{
        Seed, pool, seed,
    };
    use crate::infrastructure::repositories::pg::{
        DrivePgRepository, FileBlobReadRepository, FolderDbRepository, SubjectGroupPgRepository,
    };
    use crate::infrastructure::services::ocm_http::{OwnServer, parse_internal_hosts};
    use sqlx::PgPool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// The service of an organization whose partner `s` is the server at
    /// `partner` on this machine.
    async fn service(pool: &Arc<PgPool>, s: &Seed, partner: &str) -> Arc<PartnerShareService> {
        sqlx::query("UPDATE ocm.partners SET host = $2 WHERE id = $1")
            .bind(s.partner)
            .bind(partner)
            .execute(pool.as_ref())
            .await
            .unwrap();
        let own = OwnServer::new(
            "https://files.example",
            "",
            "127.0.0.1:1".parse().expect("socket address"),
        )
        .expect("own server");
        let listed = parse_internal_hosts(&format!("http://{partner}"), false).unwrap();
        let users = Arc::new(UserPgRepository::new(pool.clone()));
        let partners = Arc::new(PartnerService::new(
            Arc::new(OcmPgRepository::new(pool.clone(), pool.clone())),
            Arc::new(OcmHttp::new(own, listed, None).expect("http client")),
            users.clone(),
            Arc::new(UserLifecycleService::new()),
            None,
        ));
        let authz = Arc::new(PgAclEngine::new(
            pool.clone(),
            Arc::new(FolderDbRepository::new(pool.clone())),
            Arc::new(FileBlobReadRepository::new_stub()),
            Arc::new(SubjectGroupPgRepository::new(pool.clone())),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ));
        Arc::new(PartnerShareService::new(
            partners,
            Arc::new(OcmSecrets::from_key([9; 32])),
            authz,
            Arc::new(DrivePgRepository::new(pool.clone())),
            users,
            None,
        ))
    }

    /// Take the partner's address off again, so that the next run's
    /// `seed` finds the partner by its seeded name and clears it.
    async fn put_back(pool: &PgPool, s: &Seed) {
        sqlx::query("UPDATE ocm.partners SET host = $2 WHERE id = $1")
            .bind(s.partner)
            .bind(&s.host)
            .execute(pool)
            .await
            .unwrap();
    }

    /// A drive of its own with its root folder, owned by `owner`.
    async fn folder_of(pool: &PgPool, owner: Uuid) -> (Uuid, Uuid) {
        // One transaction: a root folder is only accepted together with
        // the drive that points at it (checked at commit).
        let mut tx = pool.begin().await.unwrap();
        let drive: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.drives (kind, used_bytes) VALUES ('shared', 0) RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let root: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.folders (name, drive_id, created_by, updated_by)
             VALUES ($1, $2, $3, $3) RETURNING id",
        )
        .bind(format!("ocm-it-{drive}"))
        .bind(drive)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE storage.drives SET root_folder_id = $2 WHERE id = $1")
            .bind(drive)
            .bind(root)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO storage.role_grants
                 (subject_type, subject_id, resource_type, resource_id, role, granted_by)
             VALUES ('user', $1, 'drive', $2, 'owner', $1)",
        )
        .bind(owner)
        .bind(drive)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        (drive, root)
    }

    async fn drop_drive(pool: &PgPool, drive: Uuid) {
        for sql in [
            "DELETE FROM storage.role_grants WHERE resource_id = $1",
            "UPDATE storage.drives SET root_folder_id = NULL WHERE id = $1",
            "DELETE FROM storage.folders WHERE drive_id = $1",
            "DELETE FROM storage.drives WHERE id = $1",
        ] {
            let _ = sqlx::query(sql).bind(drive).execute(pool).await;
        }
    }

    /// What this thread writes to the audit log while the guard lives.
    fn audit_lines() -> (tracing::subscriber::DefaultGuard, Arc<Mutex<Vec<u8>>>) {
        struct Lines(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("audit=info"))
            .with_ansi(false)
            .with_writer(move || Lines(Arc::clone(&sink)))
            .finish();
        (tracing::subscriber::set_default(subscriber), lines)
    }

    // The member shares a folder with somebody at a partner and removes
    // the person again, in a second window, while the partner is still
    // being told. The partner then says yes. The share used to be
    // reported and audited as sent (only the record was asked for, and
    // removing the person deletes the grant): a share that opens nothing.
    // The member is told that it was withdrawn, nothing is left here, and
    // the log says that the partner holds an offer that opens nothing.
    #[tokio::test]
    async fn a_share_removed_while_the_partner_is_told_is_not_reported_as_sent() {
        let pool = pool().await;
        let s = seed(&pool, "whilesending").await;
        s.repo.add_contact(s.member, s.person).await.unwrap();
        let (drive, folder) = folder_of(&pool, s.member).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let partner = listener.local_addr().unwrap().to_string();
        let service = service(&pool, &s, &partner).await;
        let contact = s.repo.remote_user(s.person).await.unwrap().unwrap();

        // The partner: reads the offer, then the person is removed here
        // (what `DELETE /api/grants/{id}` does), then it says yes.
        let (person, db) = (s.person, pool.clone());
        let partner_says_yes = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut offer = Vec::new();
            let mut chunk = [0u8; 4096];
            while !offer.ends_with(b"}") {
                let read = socket.read(&mut chunk).await.unwrap();
                assert!(read > 0, "the offer arrives whole");
                offer.extend_from_slice(&chunk[..read]);
            }
            let removed = sqlx::query(
                "DELETE FROM storage.role_grants
                  WHERE subject_id = $1 AND resource_type = 'folder' AND resource_id = $2",
            )
            .bind(person)
            .bind(folder)
            .execute(db.as_ref())
            .await
            .unwrap()
            .rows_affected();
            socket
                .write_all(
                    b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            removed
        });
        let (guard, lines) = audit_lines();
        let sent = service
            .send(ShareToSend {
                caller: s.member,
                contact: &contact,
                role: Role::Viewer,
                resource: Resource::Folder(folder),
                expires_at: None,
                name: "Plan",
            })
            .await;
        drop(guard);
        put_back(&pool, &s).await;
        let left: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM ocm.sent_shares WHERE resource_id = $1),
                    (SELECT count(*) FROM storage.role_grants WHERE resource_id = $1)",
        )
        .bind(folder)
        .fetch_one(pool.as_ref())
        .await
        .unwrap();
        drop_drive(&pool, drive).await;

        assert_eq!(
            partner_says_yes.await.unwrap(),
            1,
            "the grant was there while the partner was being told"
        );
        assert_eq!(sent.unwrap_err().kind, ErrorKind::Conflict);
        assert_eq!(left, (0, 0), "neither the record nor a grant is left");
        let lines = String::from_utf8(lines.lock().unwrap().clone()).unwrap();
        assert!(lines.contains("ocm.share_not_sent"), "{lines}");
        assert!(lines.contains("removed_while_sending"), "{lines}");
        assert!(!lines.contains("ocm.share_sent"), "{lines}");
    }

    // An offer gets its first try a second after it arrived, and the
    // partner may have been suspended within that second. The list of due
    // proofs leaves such an offer out (the store's test); this is the try
    // that does not come from that list. It called the partner, and
    // showed the recipient what came back.
    #[tokio::test]
    async fn a_suspended_partner_is_not_called_for_a_proof() {
        let pool = pool().await;
        let s = seed(&pool, "nocall").await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let partner = listener.local_addr().unwrap().to_string();
        let service = service(&pool, &s, &partner).await;
        let tenant = PartnerShareService::tenant().unwrap();
        let stored = s
            .repo
            .insert_received(&NewReceivedShare {
                partner_id: s.partner,
                provider_id: "share-nocall",
                recipient_id: s.member,
                sender_user_id: s.person,
                name: "Plan",
                resource_type: "folder",
                can_write: false,
                dav_path: "/ocm/dav/0b9d6f0e-2a53-4a0e-9d51-6a8b0d9f3c11",
                secret_sealed: &service.secrets.seal(tenant, "the partner's secret"),
                secret_hash: &[5; 32],
                expires_at: None,
            })
            .await
            .unwrap();
        let ReceivedInsert::Stored(offer) = stored else {
            panic!("a new offer is stored: {stored:?}");
        };
        assert!(s.repo.set_partner_suspended(s.partner, true).await.unwrap());
        let suspended = service.prove(offer).await;
        let called = tokio::time::timeout(Duration::from_millis(200), listener.accept())
            .await
            .is_ok();
        let row = s.repo.received_by_id(offer).await.unwrap().unwrap();

        // Resumed, the same try does reach the partner (which hangs up).
        assert!(
            s.repo
                .set_partner_suspended(s.partner, false)
                .await
                .unwrap()
        );
        let (_, reached) = tokio::join!(service.prove(offer), async {
            tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .is_ok()
        });
        put_back(&pool, &s).await;

        assert!(!suspended, "there is still something to try");
        assert!(!called, "the partner was not called");
        assert_eq!(
            (row.state.as_str(), row.probe_attempts),
            ("unverified", 0),
            "the offer waits as it is"
        );
        assert!(reached, "and is tried once the partner is resumed");
    }
}
