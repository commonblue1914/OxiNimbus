//! Partner organizations: the list an administrator approves, and the
//! people in them a member can share with.
//!
//! Sharing between organizations (Open Cloud Mesh) rests on two decisions
//! made by two different people:
//!
//! * **An administrator approves an organization.** The partner list is
//!   the only source of hosts this server will talk to: nothing is sent to
//!   and nothing is taken from a host that is not on it, active and
//!   unexpired. Approval is per organization, so on a shared server one
//!   tenant's partners mean nothing to another.
//! * **A member invites a person.** Inside an approved organization a
//!   member can share only with their own contacts, and a contact exists
//!   only after an invitation that one side created and the other
//!   accepted. This is OpenCloud's model. It is why there is no "type a
//!   name@host" field: without it, the list of who can reach whom is the
//!   list of invitations people actually exchanged, and an unsolicited
//!   share from a stranger at a partner has nowhere to land.
//!
//! A contact is a person at a partner, known here by a stand-in account:
//! an external `auth.users` row with `federation_kind = 'ocm'`, the
//! partner's host as issuer and the person's id there as subject. It has
//! no password and no way to sign in; it exists so a share to that person
//! is an ordinary grant that every existing rule (drive policies, data
//! protection, audit) already understands. Its only door is `/ocm/dav`.
//!
//! The share itself (sending, receiving, the door) is in
//! `partner_share_service`. The design, with the alternatives that were
//! turned down, is `docs/architecture/partner-sharing.md`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::application::ports::tenant_ports::{TenantDirectoryPort, normalize_hostname};
use crate::application::services::ocm_address::{Invite, OcmHost, is_valid_invite_token};
use crate::application::services::ocm_wire::{self, InvitePerson, PeerDiscovery};
use crate::application::services::user_lifecycle_service::UserLifecycleService;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::user::{FederationKind, User, UserRole};
use crate::domain::repositories::user_repository::{UserRepository, UserRepositoryError};
use crate::infrastructure::repositories::pg::UserPgRepository;
use crate::infrastructure::repositories::pg::ocm_pg_repository::{
    CountedPartnerRow, INVITE_TTL_HOURS, InviteRow, OcmPgRepository, PartnerRow, RemoteUserRow,
};
use crate::infrastructure::services::ocm_http::{OcmHttp, OcmHttpError};
use crate::infrastructure::services::ocm_secrets::{hash_secret, new_token};

/// The most partners one organization may list. Each is a host the server
/// will call; the number is far above any real list and far below what a
/// compromised admin account could use to turn the server into a scanner.
pub const MAX_PARTNERS: usize = 200;
/// The most unanswered invitations one member may hold.
pub const MAX_OPEN_INVITES: i64 = 20;
/// The longest person id a partner may give (`auth.users.federation_subject`).
const MAX_REMOTE_ID: usize = 255;

const ENTITY: &str = "Partner";

/// An invitation as shown once to the member who created it. The token is
/// stored only as a hash, so this is the one moment it can be read.
#[derive(Debug, Clone)]
pub struct NewInvite {
    pub id: Uuid,
    pub partner_host: String,
    /// What the member sends to the person: `base64(token@host)`, the form
    /// OpenCloud's "Accept invitation" box takes.
    pub invite_string: String,
    /// A link that opens the partner's acceptance page with the token
    /// filled in, when the partner published one.
    pub accept_link: Option<String>,
    pub expires_at: DateTime<Utc>,
}

/// How this organization names itself to partners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnIdentity {
    pub host: OcmHost,
    /// `scheme://host[:port][/base]`, no trailing slash.
    pub origin: String,
}

pub struct PartnerService {
    repo: Arc<OcmPgRepository>,
    http: Arc<OcmHttp>,
    users: Arc<UserPgRepository>,
    lifecycle: Arc<UserLifecycleService>,
    /// The tenant directory on a multi-tenant server.
    directory: Option<Arc<dyn TenantDirectoryPort>>,
}

/// Why `POST /ocm/invite-accepted` was refused: deliberately nothing.
/// The reason goes to the audit log; the caller is an unauthenticated
/// server and learns only that it was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InviteRefused;

impl PartnerService {
    pub fn new(
        repo: Arc<OcmPgRepository>,
        http: Arc<OcmHttp>,
        users: Arc<UserPgRepository>,
        lifecycle: Arc<UserLifecycleService>,
        directory: Option<Arc<dyn TenantDirectoryPort>>,
    ) -> Self {
        Self {
            repo,
            http,
            users,
            lifecycle,
            directory,
        }
    }

    pub fn repo(&self) -> &Arc<OcmPgRepository> {
        &self.repo
    }

    pub fn http(&self) -> &Arc<OcmHttp> {
        &self.http
    }

    // ── Who we are ──────────────────────────────────────────────────────

    /// This organization's name towards partners, or `None` when it has
    /// none yet.
    ///
    /// On a server for one organization it is the public address
    /// (`OXICLOUD_BASE_URL`). On a shared server each organization has
    /// several hostnames and the server cannot guess which one its
    /// partners should use, so it is the one recorded when an
    /// administrator first opened the partner list
    /// ([`Self::claim_identity`]). It is never taken from the request at
    /// hand: an address minted from a `Host` header is an address an
    /// attacker can choose.
    pub async fn identity(&self) -> Result<Option<OwnIdentity>, DomainError> {
        let own = self.http.own();
        let host = if self.directory.is_some() {
            self.repo
                .public_host()
                .await?
                .and_then(|name| own.host_named(&name))
        } else {
            Some(own.host.clone())
        };
        Ok(host.map(|host| OwnIdentity {
            origin: own.origin_of(&host),
            host,
        }))
    }

    async fn require_identity(&self) -> Result<OwnIdentity, DomainError> {
        self.identity().await?.ok_or_else(|| {
            DomainError::new(
                ErrorKind::PreconditionFailed,
                ENTITY,
                "Sharing with partner organizations has not been set up for this organization yet.",
            )
        })
    }

    /// The hostnames an administrator may pick this organization's address
    /// for partners from: the ones registered for it. Empty where the
    /// address is not a choice (one organization per server: it is the
    /// host of `OXICLOUD_BASE_URL`).
    pub async fn address_choices(&self) -> Result<Vec<String>, DomainError> {
        let Some(directory) = &self.directory else {
            return Ok(Vec::new());
        };
        let tenant = tenant_context::current()
            .ok_or_else(|| DomainError::internal_error(ENTITY, "no organization in scope"))?;
        Ok(directory
            .get(tenant)
            .await?
            .map(|record| record.hostnames)
            .unwrap_or_default())
    }

    /// Record the hostname this organization is known by, the first time
    /// an administrator approves a partner without having chosen one
    /// ([`Self::set_identity`]): the hostname they are using right now,
    /// which the tenant layer has already matched to this organization.
    /// Later calls keep the recorded one.
    pub async fn claim_identity(&self, caller: Uuid) -> Result<OwnIdentity, DomainError> {
        if self.directory.is_some() && self.repo.public_host().await?.is_none() {
            let hostname = tenant_context::request_authority()
                .and_then(|authority| normalize_hostname(&authority))
                .ok_or_else(|| {
                    DomainError::internal_error(ENTITY, "no request hostname to record")
                })?;
            self.repo.public_host_or_set(&hostname, caller).await?;
            tracing::info!(
                target: "audit",
                event = "tenancy.partner_address_set",
                caller_id = %caller,
                hostname = %hostname,
                "🤝 organization's address for partners recorded",
            );
        }
        self.require_identity().await
    }

    /// Change the hostname partners know this organization by. It must be
    /// one of the organization's registered hostnames. Partners address
    /// people here as `id@host`, so shares sent to the old name stop
    /// arriving until partners use the new one.
    pub async fn set_identity(
        &self,
        caller: Uuid,
        hostname: &str,
    ) -> Result<OwnIdentity, DomainError> {
        let Some(directory) = &self.directory else {
            return Err(DomainError::operation_not_supported(
                ENTITY,
                "On this server the address comes from OXICLOUD_BASE_URL.",
            ));
        };
        let hostname = normalize_hostname(hostname)
            .ok_or_else(|| DomainError::validation_error("That is not a hostname."))?;
        let tenant = tenant_context::current()
            .ok_or_else(|| DomainError::internal_error(ENTITY, "no organization in scope"))?;
        let registered = directory
            .get(tenant)
            .await?
            .is_some_and(|record| record.hostnames.iter().any(|h| h == &hostname));
        if !registered {
            reject_partner(caller, &hostname, "address_not_registered");
            return Err(DomainError::validation_error(
                "That hostname is not registered for this organization.",
            ));
        }
        self.repo.set_public_host(&hostname, caller).await?;
        tracing::info!(
            target: "audit",
            event = "tenancy.partner_address_set",
            caller_id = %caller,
            hostname = %hostname,
            "🤝 organization's address for partners changed",
        );
        self.require_identity().await
    }

    // ── The partner list (administrators) ───────────────────────────────

    pub async fn list_partners(&self) -> Result<Vec<CountedPartnerRow>, DomainError> {
        self.repo.list_partners().await
    }

    /// Approve an organization. Its server is asked to describe itself
    /// first; one that cannot be reached, does not speak Open Cloud Mesh
    /// or only speaks the 1.0 form is not added.
    pub async fn add_partner(
        &self,
        caller: Uuid,
        raw_host: &str,
        display_name: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<CountedPartnerRow, DomainError> {
        let host = OcmHost::parse(raw_host).map_err(|_| {
            DomainError::validation_error(
                "Enter the partner's address as a host name, for example cloud.example.org.",
            )
        })?;
        if expires_at.is_some_and(|at| at <= Utc::now()) {
            return Err(DomainError::validation_error(
                "The end date is in the past.",
            ));
        }
        let identity = self.claim_identity(caller).await?;
        if host == identity.host {
            reject_partner(caller, host.as_str(), "own_organization");
            return Err(DomainError::validation_error(
                "That is this organization's own address.",
            ));
        }
        // A count, not the list: the list reads every partner's contacts
        // and shares to show them, and none of that is needed here.
        if self.repo.count_partners().await? >= MAX_PARTNERS as i64 {
            reject_partner(caller, host.as_str(), "too_many_partners");
            return Err(DomainError::new(
                ErrorKind::QuotaExceeded,
                ENTITY,
                format!("An organization can list at most {MAX_PARTNERS} partners."),
            ));
        }
        let discovery = self.discover(caller, &host).await?;
        let name = clean_name(display_name)
            .or_else(|| discovery.provider.clone())
            .unwrap_or_else(|| host.as_str().to_string());
        let Some(partner) = self
            .repo
            .add_partner(host.as_str(), &name, expires_at, &discovery, caller)
            .await?
        else {
            reject_partner(caller, host.as_str(), "already_listed");
            return Err(DomainError::new(
                ErrorKind::AlreadyExists,
                ENTITY,
                format!("{host} is already on the list of partner organizations."),
            ));
        };
        tracing::info!(
            target: "audit",
            event = "tenancy.partner_added",
            caller_id = %caller,
            partner_id = %partner.id,
            host = %host,
            expires_at = ?expires_at,
            "🤝 partner organization approved",
        );
        Ok(partner)
    }

    /// Ask `host` to describe itself, and turn every way that can fail
    /// into one of a few answers an administrator can act on. A refusal by
    /// this server's own network rules reads exactly like an unreachable
    /// host: the form must not tell its user what the server's network
    /// looks like from the inside.
    async fn discover(&self, caller: Uuid, host: &OcmHost) -> Result<PeerDiscovery, DomainError> {
        let discovery = match self.http.discover(host).await {
            Ok(discovery) => discovery,
            Err(error) => {
                reject_partner(caller, host.as_str(), error.reason());
                return Err(match error {
                    OcmHttpError::Discovery(ocm_wire::WireError::Disabled) => {
                        DomainError::validation_error(
                            "Sharing with other organizations is switched off on that server.",
                        )
                    }
                    // Another organization on this server that has no
                    // address for partners yet. Saying so tells its
                    // neighbour nothing new: that the hostname is served
                    // here is public.
                    OcmHttpError::Status(404) if self.http.is_same_server(host).await => {
                        DomainError::validation_error(
                            "That organization has not turned on sharing with partners yet. Its \
                             administrator has to open Partner organizations and save its \
                             address first.",
                        )
                    }
                    OcmHttpError::Discovery(_) | OcmHttpError::Status(_) => {
                        DomainError::validation_error(
                            "That address does not answer as a server that shares with other \
                             organizations (Open Cloud Mesh).",
                        )
                    }
                    // Something answers there, so this is neither a typing
                    // mistake nor a server that is down, and only the
                    // people who run one of the two servers can mend it.
                    OcmHttpError::Certificate => DomainError::validation_error(
                        "The server's certificate could not be verified.",
                    ),
                    _ => {
                        DomainError::validation_error("No server could be reached at that address.")
                    }
                });
            }
        };
        if let Err(reason) = check_outcome(&discovery) {
            reject_partner(caller, host.as_str(), reason);
            return Err(DomainError::validation_error(if reason == "old_protocol" {
                "That server uses an older form of sharing between organizations that \
                 OxiNimbus does not support (Nextcloud servers do, for example)."
            } else {
                // Nobody can be shared with before an invitation was
                // exchanged, so a partner without invitations would sit
                // on the list as approved and never be of any use.
                "That server does not offer invitations between organizations, which \
                 OxiNimbus needs."
            }));
        }
        Ok(discovery)
    }

    /// The administrator's view of one partner, counts included: what a
    /// change to it answers with.
    async fn partner_or_404(&self, id: Uuid) -> Result<CountedPartnerRow, DomainError> {
        self.repo
            .counted_partner(id)
            .await?
            .ok_or_else(|| DomainError::not_found(ENTITY, id.to_string()))
    }

    pub async fn update_partner(
        &self,
        caller: Uuid,
        id: Uuid,
        display_name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<CountedPartnerRow, DomainError> {
        let name = clean_name(Some(display_name))
            .ok_or_else(|| DomainError::validation_error("The name is empty."))?;
        if !self.repo.update_partner(id, &name, expires_at).await? {
            return Err(DomainError::not_found(ENTITY, id.to_string()));
        }
        tracing::info!(
            target: "audit",
            event = "tenancy.partner_updated",
            caller_id = %caller,
            partner_id = %id,
            expires_at = ?expires_at,
            "🤝 partner organization changed",
        );
        self.partner_or_404(id).await
    }

    /// Suspend or resume. A suspended partner keeps its contacts and
    /// shares, and none of them work: the door checks the partner on every
    /// request, so this takes effect on the next one.
    pub async fn set_suspended(
        &self,
        caller: Uuid,
        id: Uuid,
        suspended: bool,
    ) -> Result<CountedPartnerRow, DomainError> {
        if !self.repo.set_partner_suspended(id, suspended).await? {
            return Err(DomainError::not_found(ENTITY, id.to_string()));
        }
        tracing::info!(
            target: "audit",
            event = if suspended { "tenancy.partner_suspended" } else { "tenancy.partner_resumed" },
            caller_id = %caller,
            partner_id = %id,
            "🤝 partner organization {}", if suspended { "suspended" } else { "resumed" },
        );
        self.partner_or_404(id).await
    }

    /// Ask the partner to describe itself again and record the outcome.
    ///
    /// A removed partner is not on the list any more (its row stays so
    /// its people's stand-in accounts keep pointing at something): it
    /// answers 404 like any id that is not there, and its server is not
    /// called.
    pub async fn check_partner(
        &self,
        caller: Uuid,
        id: Uuid,
    ) -> Result<CountedPartnerRow, DomainError> {
        let partner = self.partner_or_404(id).await?;
        if partner.status == "removed" {
            return Err(DomainError::not_found(ENTITY, id.to_string()));
        }
        let host = OcmHost::parse(&partner.host)
            .map_err(|_| DomainError::internal_error(ENTITY, "stored partner host unreadable"))?;
        // What is stored (and shown to the administrator as
        // `last_error`) is coarse, like the answer to the form; the
        // detail is the audit line's `reason`.
        let failed = |reason: &'static str| {
            tracing::info!(
                target: "audit",
                event = "tenancy.partner_check_failed",
                reason,
                caller_id = %caller,
                partner_id = %id,
                host = %partner.host,
                "🤝 partner organization did not pass the check",
            );
        };
        match self.http.discover(&host).await {
            Ok(discovery) => match check_outcome(&discovery) {
                Ok(()) => self.repo.record_partner_check(id, Ok(&discovery)).await?,
                Err(stored) => {
                    failed(stored);
                    self.repo.record_partner_check(id, Err(stored)).await?;
                }
            },
            Err(error) => {
                let stored = match error {
                    OcmHttpError::Discovery(_) | OcmHttpError::Status(_) => "not_ocm",
                    _ => "unreachable",
                };
                failed(error.reason());
                self.repo.record_partner_check(id, Err(stored)).await?;
            }
        }
        self.partner_or_404(id).await
    }

    /// Remove a partner: every share to and from it, its invitations and
    /// contacts go with it. One transaction; the door reads the result on
    /// its next request.
    ///
    /// Its people's stand-in accounts are left exactly as they are. The
    /// partner's status and the removed grants, records and contacts
    /// close every way in, so `auth.users.active` keeps one meaning for
    /// such an account: an administrator switched that person off.
    pub async fn remove_partner(&self, caller: Uuid, id: Uuid) -> Result<(), DomainError> {
        let Some(grants) = self.repo.remove_partner(id).await? else {
            return Err(DomainError::not_found(ENTITY, id.to_string()));
        };
        tracing::info!(
            target: "audit",
            event = "tenancy.partner_removed",
            caller_id = %caller,
            partner_id = %id,
            grants_removed = grants,
            "🤝 partner organization removed with its shares",
        );
        Ok(())
    }

    /// A partner that may be used right now, by host.
    pub async fn usable_partner(&self, host: &OcmHost) -> Result<Option<PartnerRow>, DomainError> {
        Ok(self
            .repo
            .partner_by_host(host.as_str())
            .await?
            .filter(|partner| partner.usable))
    }

    // ── Invitations and contacts (members) ──────────────────────────────

    /// Partners a member can invite people from: the ones that may be
    /// used right now.
    pub async fn partners_for_members(&self) -> Result<Vec<PartnerRow>, DomainError> {
        self.repo.list_usable_partners().await
    }

    /// Create an invitation for one person at `partner_id`. The member
    /// passes the returned text on themselves (mail, chat, phone): the
    /// server sends nothing.
    pub async fn create_invite(
        &self,
        caller: Uuid,
        partner_id: Uuid,
        note: &str,
    ) -> Result<NewInvite, DomainError> {
        let identity = self.require_identity().await?;
        let partner = self
            .repo
            .partner(partner_id)
            .await?
            .filter(|partner| partner.usable)
            .ok_or_else(|| {
                reject_invite(
                    caller,
                    "create",
                    "partner_not_active",
                    Some(partner_id),
                    None,
                );
                DomainError::not_found(ENTITY, partner_id.to_string())
            })?;
        if self.repo.count_open_invites(caller).await? >= MAX_OPEN_INVITES {
            reject_invite(
                caller,
                "create",
                "too_many_open",
                Some(partner.id),
                Some(&partner.host),
            );
            return Err(DomainError::new(
                ErrorKind::QuotaExceeded,
                "Invitation",
                format!(
                    "You have {MAX_OPEN_INVITES} invitations waiting. Remove one, or wait for one to be answered."
                ),
            ));
        }
        let token = new_token();
        let note: String = note
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        let id = self
            .repo
            .create_invite(caller, partner.id, &hash_secret(&token), &note)
            .await?;
        let invite_string = Invite {
            token: token.clone(),
            host: identity.host.clone(),
        }
        .encode();
        let accept_link = partner.invite_accept_dialog.as_deref().and_then(|dialog| {
            let mut url = url::Url::parse(dialog).ok()?;
            url.query_pairs_mut()
                .append_pair("token", &token)
                .append_pair("providerDomain", identity.host.as_str());
            Some(url.to_string())
        });
        tracing::info!(
            target: "audit",
            event = "ocm.invite_created",
            caller_id = %caller,
            partner_id = %partner.id,
            invite_id = %id,
            "🤝 invitation for a person at a partner created",
        );
        Ok(NewInvite {
            id,
            partner_host: partner.host,
            invite_string,
            accept_link,
            expires_at: Utc::now() + chrono::Duration::hours(i64::from(INVITE_TTL_HOURS)),
        })
    }

    pub async fn list_invites(&self, caller: Uuid) -> Result<Vec<InviteRow>, DomainError> {
        self.repo.list_invites(caller).await
    }

    /// Withdraw one of the caller's own open invitations. Somebody
    /// else's, a used one and one that never existed are the same 404.
    pub async fn delete_invite(&self, caller: Uuid, id: Uuid) -> Result<(), DomainError> {
        if self.repo.delete_invite(caller, id).await? {
            Ok(())
        } else {
            tracing::info!(
                target: "audit",
                event = "ocm.invite_rejected",
                reason = "not_found_for_caller",
                act = "delete",
                caller_id = %caller,
                invite_id = %id,
                "👮🏻‍♂️ invitation not withdrawn: not one of the caller's open invitations",
            );
            Err(DomainError::not_found("Invitation", id.to_string()))
        }
    }

    /// Accept an invitation a person at a partner gave this member: the
    /// invitation text, or the token and the partner's host from a link.
    ///
    /// The partner must already be on the administrator's list. The token
    /// is sent to that partner, with the member's name and address so the
    /// other person can see who accepted, and the answer names the person
    /// who invited, who becomes a contact.
    pub async fn accept_invite(
        &self,
        caller: Uuid,
        invite_text: Option<&str>,
        token_and_host: Option<(&str, &str)>,
    ) -> Result<RemoteUserRow, DomainError> {
        let bad = || {
            DomainError::validation_error(
                "That invitation could not be read. Paste it exactly as you received it.",
            )
        };
        let invite = match (invite_text, token_and_host) {
            (Some(text), _) if !text.trim().is_empty() => Invite::parse(text).map_err(|_| bad())?,
            (_, Some((token, host))) => {
                if !is_valid_invite_token(token) {
                    return Err(bad());
                }
                Invite {
                    token: token.to_string(),
                    host: OcmHost::parse(host).map_err(|_| bad())?,
                }
            }
            _ => return Err(bad()),
        };
        let identity = self.require_identity().await?;
        let Some(partner) = self.usable_partner(&invite.host).await? else {
            reject_invite(
                caller,
                "accept",
                "partner_not_listed",
                None,
                Some(invite.host.as_str()),
            );
            return Err(DomainError::new(
                ErrorKind::AccessDenied,
                ENTITY,
                format!(
                    "{} is not on this organization's list of partners. An administrator can add it.",
                    invite.host
                ),
            ));
        };
        let refused = |reason: &'static str| {
            reject_invite(
                caller,
                "accept",
                reason,
                Some(partner.id),
                Some(&partner.host),
            );
        };
        let me = UserRepository::get_user_by_id(self.users.as_ref(), caller)
            .await
            .map_err(DomainError::from)?;
        let body = ocm_wire::invite_accepted_body(
            &identity.host,
            &invite.token,
            &InvitePerson {
                user_id: caller.to_string(),
                email: me.email().to_string(),
                name: me.display_full(false),
            },
        );
        let path = format!("{}/invite-accepted", partner.end_point_path);
        let answer = match self.http.post_json(&invite.host, &path, &body).await {
            Ok(answer) => answer,
            Err(error) => {
                refused(error.reason());
                return Err(unreachable_partner(&partner.display_name));
            }
        };
        // OpenCloud answers exactly 200 with the inviting person. Any
        // other 2xx carries no person and cannot make a contact.
        if answer.status != 200 {
            refused("refused_by_partner");
            return Err(match answer.status {
                401 | 403 => not_approved_by_partner(&partner.display_name),
                _ => DomainError::validation_error(
                    "The invitation is not valid any more. Ask for a new one.",
                ),
            });
        }
        let person = ocm_wire::parse_invite_person(&answer.body).map_err(|_| {
            refused("unreadable_answer");
            unreachable_partner(&partner.display_name)
        })?;
        // The partner has used the code up by now; who invited is only
        // known from its answer. A person an administrator switched off
        // here does not become a contact all the same.
        let contact = match self.ensure_remote_user(&partner, &person).await? {
            Standin::Usable(contact) => contact,
            Standin::SwitchedOff(account) => {
                return Err(person_switched_off(
                    "accept",
                    Some(caller),
                    &partner,
                    account,
                ));
            }
        };
        self.repo.add_contact(caller, contact).await?;
        tracing::info!(
            target: "audit",
            event = "ocm.invite_accepted",
            caller_id = %caller,
            partner_id = %partner.id,
            contact_id = %contact,
            direction = "outgoing",
            "🤝 invitation from a person at a partner accepted",
        );
        self.repo
            .remote_user(contact)
            .await?
            .ok_or_else(|| DomainError::internal_error(ENTITY, "contact missing after create"))
    }

    /// `POST /ocm/invite-accepted`: a person at a partner redeems an
    /// invitation one of our members created.
    ///
    /// Unauthenticated by nature; the token is the credential. It is
    /// matched as a hash, only against invitations made for the partner
    /// the request claims to come from, and used up in the transaction
    /// that makes the contact, never before. Every refusal is the same
    /// [`InviteRefused`], so the door cannot be asked which partners
    /// exist or which tokens are close.
    pub async fn invite_accepted(&self, body: &[u8]) -> Result<InvitePerson, InviteRefused> {
        // `partner` is the approved partner the request claims to come
        // from, once it is known to be one.
        let refuse = |reason: &'static str, partner: Option<&PartnerRow>| {
            tracing::info!(
                target: "audit",
                event = "ocm.invite_rejected",
                reason,
                act = "redeem",
                partner_id = ?partner.map(|p| p.id),
                host = ?partner.map(|p| p.host.as_str()),
                "👮🏻‍♂️ invitation redemption refused",
            );
        };
        let Ok(accepted) = ocm_wire::parse_invite_accepted(body) else {
            refuse("malformed", None);
            return Err(InviteRefused);
        };
        if accepted.person.user_id.len() > MAX_REMOTE_ID {
            refuse("person_id_too_long", None);
            return Err(InviteRefused);
        }
        let partner = match self.usable_partner(&accepted.recipient_provider).await {
            Ok(Some(partner)) => partner,
            Ok(None) => {
                refuse("unknown_partner", None);
                return Err(InviteRefused);
            }
            Err(_) => {
                refuse("lookup_failed", None);
                return Err(InviteRefused);
            }
        };
        // The code is looked at first and used up last. Looking tells who
        // made the invitation and that the request holds a valid code, so
        // only such a request has an account made for its person.
        let token_hash = hash_secret(&accepted.token);
        let owner = match self.repo.open_invite(&token_hash, partner.id).await {
            Ok(Some(owner)) => owner,
            Ok(None) => {
                refuse("unknown_token", Some(&partner));
                return Err(InviteRefused);
            }
            Err(_) => {
                refuse("lookup_failed", Some(&partner));
                return Err(InviteRefused);
            }
        };
        // Everything that can fail, while the code is still good: the
        // person's stand-in account and the member's own name for the
        // answer. A person an administrator switched off stays off, and
        // the member's invitation stays theirs to give to someone else.
        let contact = match self.ensure_remote_user(&partner, &accepted.person).await {
            Ok(Standin::Usable(contact)) => contact,
            Ok(Standin::SwitchedOff(account)) => {
                let _ = person_switched_off("redeem", None, &partner, account);
                return Err(InviteRefused);
            }
            Err(_) => {
                refuse("contact_not_created", Some(&partner));
                return Err(InviteRefused);
            }
        };
        let Ok(me) = UserRepository::get_user_by_id(self.users.as_ref(), owner).await else {
            refuse("contact_not_created", Some(&partner));
            return Err(InviteRefused);
        };
        // One transaction uses the code up and makes the contact: both or
        // neither. The code used to be deleted before any of the above,
        // and a failure after that left it spent with no contact on
        // either side. Of two requests with the same code one gets it;
        // the other is told what any used code is told.
        match self
            .repo
            .redeem_invite(&token_hash, partner.id, contact)
            .await
        {
            // The same member `open_invite` named: a token is one
            // invitation (`invites_token_key`).
            Ok(Some(_)) => {}
            Ok(None) => {
                refuse("unknown_token", Some(&partner));
                return Err(InviteRefused);
            }
            Err(_) => {
                refuse("contact_not_created", Some(&partner));
                return Err(InviteRefused);
            }
        }
        tracing::info!(
            target: "audit",
            event = "ocm.invite_accepted",
            caller_id = %owner,
            partner_id = %partner.id,
            contact_id = %contact,
            direction = "incoming",
            "🤝 invitation redeemed by a person at a partner",
        );
        Ok(InvitePerson {
            user_id: owner.to_string(),
            email: me.email().to_string(),
            name: me.display_full(false),
        })
    }

    pub async fn list_contacts(&self, caller: Uuid) -> Result<Vec<RemoteUserRow>, DomainError> {
        self.repo.list_contacts(caller).await
    }

    /// Forget a contact. Shares already made with them stay until they are
    /// removed in the usual way; new ones need a new invitation.
    pub async fn remove_contact(&self, caller: Uuid, contact: Uuid) -> Result<(), DomainError> {
        if self.repo.remove_contact(caller, contact).await? {
            Ok(())
        } else {
            tracing::info!(
                target: "audit",
                event = "ocm.contact_rejected",
                reason = "not_found_for_caller",
                caller_id = %caller,
                contact_id = %contact,
                "👮🏻‍♂️ contact not removed: not one of the caller's contacts",
            );
            Err(DomainError::not_found("Contact", contact.to_string()))
        }
    }

    // ── Stand-in accounts ───────────────────────────────────────────────

    /// The stand-in account for `person` at `partner`, created on first
    /// sight. Idempotent, and safe against two invitations for the same
    /// person landing at once: the loser of the race finds the winner's
    /// row.
    ///
    /// An account that is switched off is handed back as
    /// [`Standin::SwitchedOff`] and left alone. Only an administrator
    /// switches such an account off (`PUT /api/admin/users/{id}/active`;
    /// removing a partner does not), so only an administrator switches it
    /// back on. This function used to do it for whoever exchanged a new
    /// invitation with that person, with no line in the audit log.
    async fn ensure_remote_user(
        &self,
        partner: &PartnerRow,
        person: &InvitePerson,
    ) -> Result<Standin, DomainError> {
        let remote_id = person.user_id.as_str();
        if remote_id.is_empty() || remote_id.len() > MAX_REMOTE_ID {
            return Err(DomainError::validation_error("unusable person id"));
        }
        if let Some(known) = self
            .repo
            .remote_user_by_identity(partner.id, remote_id)
            .await?
        {
            return Ok(if known.active {
                Standin::Usable(known.user_id)
            } else {
                Standin::SwitchedOff(known.user_id)
            });
        }
        let name = clean_name(Some(&person.name)).unwrap_or_else(|| short(remote_id, 80));
        // An account whose own row is missing (a crash between the two
        // writes below) is finished here rather than duplicated.
        let user_id = match self.repo.ocm_account_id(&partner.host, remote_id).await? {
            Some(id) => id,
            None => self.create_account(partner, remote_id, &name).await?,
        };
        self.repo
            .insert_remote_user(
                user_id,
                partner.id,
                remote_id,
                &name,
                &short(&person.email, 254),
            )
            .await?;
        Ok(Standin::Usable(user_id))
    }

    async fn create_account(
        &self,
        partner: &PartnerRow,
        remote_id: &str,
        name: &str,
    ) -> Result<Uuid, DomainError> {
        let mut user = User::new(
            standin_email(&partner.host, remote_id),
            None,
            None,
            Some(FederationKind::Ocm),
            Some(partner.host.clone()),
            Some(remote_id.to_string()),
            UserRole::User,
            0,
            true,
        )
        .map_err(|e| DomainError::validation_error(format!("stand-in account: {e}")))?;
        // Shown wherever a person is named: "Ada Lovelace (cloud.example)".
        user.set_given_name(Some(name.to_string()));
        user.set_family_name(Some(format!("({})", partner.host)));
        match UserRepository::create_user(self.users.as_ref(), user).await {
            Ok(saved) => {
                self.lifecycle.dispatch_created(&saved).await;
                tracing::info!(
                    target: "audit",
                    event = "ocm.remote_user_created",
                    user_id = %saved.id(),
                    partner_id = %partner.id,
                    host = %partner.host,
                    "🤝 stand-in account for a person at a partner created",
                );
                Ok(saved.id())
            }
            // Lost the race: the other request's row is the account.
            Err(UserRepositoryError::AlreadyExists(_)) => self
                .repo
                .ocm_account_id(&partner.host, remote_id)
                .await?
                .ok_or_else(|| DomainError::internal_error(ENTITY, "stand-in account vanished")),
            Err(e) => Err(DomainError::from(e)),
        }
    }
}

/// The address a stand-in account carries: unique per person, and under
/// `.invalid` (RFC 2606), so nothing can ever be mailed to it and it
/// cannot collide with a real person's address.
fn standin_email(partner_host: &str, remote_id: &str) -> String {
    // The host's length goes first, so no pair of (host, id) can be
    // spelled as another pair by moving the separator.
    let digest =
        blake3::hash(format!("{}\n{partner_host}\n{remote_id}", partner_host.len()).as_bytes());
    format!("ocm-{}@partner.invalid", &digest.to_hex()[..32])
}

fn clean_name(raw: Option<&str>) -> Option<String> {
    let name: String = raw?
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    (!name.is_empty()).then_some(name)
}

fn short(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

fn reject_partner(caller: Uuid, host: &str, reason: &'static str) {
    tracing::info!(
        target: "audit",
        event = "tenancy.partner_rejected",
        reason,
        caller_id = %caller,
        host = %host,
        "👮🏻‍♂️ partner organization not accepted",
    );
}

/// A member's step in an invitation exchange was refused. `act` says
/// which step (`create`, `accept`; the public door logs `redeem`, a
/// withdrawal `delete`), and the partner is named as far as it is known:
/// by id once it is one on the list, by host when the invitation named a
/// server that is not.
fn reject_invite(
    caller: Uuid,
    act: &'static str,
    reason: &'static str,
    partner_id: Option<Uuid>,
    host: Option<&str>,
) {
    tracing::info!(
        target: "audit",
        event = "ocm.invite_rejected",
        reason,
        act,
        caller_id = %caller,
        partner_id = ?partner_id,
        host = ?host,
        "👮🏻‍♂️ invitation step refused",
    );
}

/// A member accepted invitations faster than a person does. The limit
/// itself is kept where the request arrives
/// (`partner_handler::accept_invite`); the line is written here so that
/// every refused invitation step is the same event.
pub fn accept_rate_limited(caller: Uuid) {
    reject_invite(caller, "accept", "rate_limited", None, None);
}

/// What [`PartnerService::ensure_remote_user`] found or made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standin {
    /// The account, ready to be a contact.
    Usable(Uuid),
    /// The account exists and an administrator switched it off.
    SwitchedOff(Uuid),
}

/// The audit line and the answer for an invitation exchange with a
/// person whose stand-in account an administrator switched off. `caller`
/// is the member accepting, or nobody at the public door.
fn person_switched_off(
    act: &'static str,
    caller: Option<Uuid>,
    partner: &PartnerRow,
    account: Uuid,
) -> DomainError {
    tracing::info!(
        target: "audit",
        event = "ocm.invite_rejected",
        reason = "person_switched_off",
        act,
        caller_id = ?caller,
        subject_id = %account,
        partner_id = %partner.id,
        host = %partner.host,
        "👮🏻‍♂️ invitation step refused: an administrator switched this person off",
    );
    DomainError::new(
        ErrorKind::AccessDenied,
        ENTITY,
        "An administrator has switched this person off, so they cannot become a contact.",
    )
}

/// What a partner's answer to "describe yourself" means for the list:
/// `Ok`, or the `last_error` to store. The same two requirements adding
/// a partner makes ([`PartnerService::discover`]).
fn check_outcome(discovery: &PeerDiscovery) -> Result<(), &'static str> {
    if !discovery.speaks_protocol_object() {
        Err("old_protocol")
    } else if !discovery.supports_invites() {
        Err("no_invites")
    } else {
        Ok(())
    }
}

/// The partner could not be reached, or this server's network rules
/// refused the call: the same words for both.
pub fn unreachable_partner(name: &str) -> DomainError {
    DomainError::transient_backend(
        ENTITY,
        format!("{name} could not be reached. Try again in a moment."),
    )
}

/// The partner answered 401 or 403. OpenCloud does that to a server its
/// administrator has not listed, which is the usual first-day cause.
pub fn not_approved_by_partner(name: &str) -> DomainError {
    DomainError::new(
        ErrorKind::AccessDenied,
        ENTITY,
        format!(
            "{name} did not accept the request. Its administrator may still need to add this \
             organization to their list of partners."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standin_address_is_stable_unique_and_unmailable() {
        let a = standin_email("cloud.example", "4c510ada@https://idp.example");
        assert_eq!(
            a,
            standin_email("cloud.example", "4c510ada@https://idp.example")
        );
        assert_ne!(
            a,
            standin_email("cloud.example", "4c510adb@https://idp.example")
        );
        // The same id at another organization is another person.
        assert_ne!(
            a,
            standin_email("other.example", "4c510ada@https://idp.example")
        );
        // The separator cannot be forged from either side.
        assert_ne!(standin_email("a", "b\nc"), standin_email("a\nb", "c"));
        assert!(a.ends_with("@partner.invalid"));
        assert_eq!(a.len(), "ocm-".len() + 32 + "@partner.invalid".len());
        // Whatever a partner put in the id, the account can be created.
        let user = User::new(
            standin_email("cloud.example", "weird <id>, \"quoted\"; (x)"),
            None,
            None,
            Some(FederationKind::Ocm),
            Some("cloud.example".into()),
            Some("weird".into()),
            UserRole::User,
            0,
            true,
        );
        assert!(user.is_ok());
    }

    fn discovery(capabilities: &[&str]) -> PeerDiscovery {
        PeerDiscovery {
            end_point_path: "/ocm".into(),
            webdav_path: None,
            api_version: "1.2.0".into(),
            provider: Some("Test".into()),
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
            invite_accept_dialog: Some("https://cloud.example/accept".into()),
        }
    }

    // What both adding a partner and checking one ask of its server. A
    // server without invitations used to be admitted (only the share
    // form was asked for) and could then never be shared with.
    #[test]
    fn a_partner_needs_the_share_form_and_invitations() {
        assert_eq!(
            check_outcome(&discovery(&["invites", "protocol-object"])),
            Ok(())
        );
        assert_eq!(
            check_outcome(&discovery(&["protocol-object", "webdav-uri"])),
            Err("no_invites")
        );
        // The older protocol is the first thing wrong with such a server.
        assert_eq!(check_outcome(&discovery(&["invites"])), Err("old_protocol"));
        assert_eq!(check_outcome(&discovery(&[])), Err("old_protocol"));
    }

    #[test]
    fn names_from_a_partner_are_cleaned() {
        assert_eq!(
            clean_name(Some("  Ada\u{0} Lovelace\n ")).as_deref(),
            Some("Ada Lovelace")
        );
        assert_eq!(clean_name(Some("   ")), None);
        assert_eq!(clean_name(None), None);
        assert_eq!(clean_name(Some(&"x".repeat(500))).unwrap().len(), 120);
    }
}

// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[cfg(feature = "integration_tests")]
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! What the invitation path does to a stand-in account, against the
    //! real tables: the store's own tests cannot see it (the decision is
    //! this service's) and the scripted suites reach it only through two
    //! whole servers. Seeded by the store's helpers, under its own tag.
    use super::*;
    use crate::infrastructure::repositories::pg::ocm_pg_repository::NewSentShare;
    use crate::infrastructure::repositories::pg::ocm_pg_repository::integration_tests::{
        grant, pool, seed,
    };
    use crate::infrastructure::services::ocm_http::OwnServer;

    // An administrator switches one person of a partner off
    // (`PUT /api/admin/users/{id}/active`): their shares stop working
    // while the partner and everyone else there carry on. Any member who
    // then exchanged a new invitation with that person switched the
    // account back on, without an audit line: `ensure_remote_user` took
    // every switched-off account for one that a partner's removal had
    // switched off. The exchange is refused instead, before the
    // invitation is used up, and the account and its shares stay off.
    #[tokio::test]
    async fn an_invitation_does_not_switch_a_person_back_on() {
        let pool = pool().await;
        let s = seed(&pool, "switchoff").await;
        let repo = Arc::new(OcmPgRepository::new(pool.clone(), pool.clone()));
        let own = OwnServer::new(
            "https://files.example",
            "",
            "127.0.0.1:1".parse().expect("socket address"),
        )
        .expect("own server");
        let service = PartnerService::new(
            repo.clone(),
            Arc::new(OcmHttp::new(own, Vec::new(), None).expect("http client")),
            Arc::new(UserPgRepository::new(pool.clone())),
            Arc::new(UserLifecycleService::new()),
            None,
        );

        // The person has a share, and is the member's contact.
        let file = Uuid::new_v4();
        let share = Uuid::new_v4();
        repo.insert_sent_share(NewSentShare {
            id: share,
            resource_type: "file",
            resource_id: file,
            remote_user: s.person,
            partner_id: s.partner,
            shared_by: s.member,
            secret_hash: &[7; 32],
        })
        .await
        .unwrap();
        grant(&pool, s.person, "file", file, "viewer", s.member)
            .await
            .unwrap();
        repo.add_contact(s.member, s.person).await.unwrap();

        // The administrator's switch.
        sqlx::query("UPDATE auth.users SET active = false WHERE id = $1")
            .bind(s.person)
            .execute(pool.as_ref())
            .await
            .unwrap();

        // A member makes an invitation, and the switched-off person's
        // server redeems it in their name.
        let code = "it-switchoff-0123456789abcdef";
        repo.create_invite(s.member, s.partner, &hash_secret(code), "")
            .await
            .unwrap();
        let body = serde_json::json!({
            "recipientProvider": s.host,
            "token": code,
            "userID": s.person_remote_id,
            "email": "bo@partner.example",
            "name": "Bo Tanaka",
        })
        .to_string();
        assert_eq!(
            service.invite_accepted(body.as_bytes()).await,
            Err(InviteRefused)
        );

        let active: bool = sqlx::query_scalar("SELECT active FROM auth.users WHERE id = $1")
            .bind(s.person)
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
        assert!(!active, "the account is still switched off");
        let door = repo
            .door_lookup(share)
            .await
            .unwrap()
            .expect("the share record stays");
        assert!(!door.user_active, "so the door for its share stays shut");
        // The code was not used up on the refusal: it is still the
        // member's to give to the person it was meant for.
        assert_eq!(repo.count_open_invites(s.member).await.unwrap(), 1);
        assert_eq!(
            repo.open_invite(&hash_secret(code), s.partner)
                .await
                .unwrap(),
            Some(s.member)
        );
    }

    // The other half of "used up only when the contact exists" (the test
    // above is the refusal that leaves the code alone): a redemption that
    // goes through spends the code and makes the contact in one step and
    // answers with the member who invited, and the same code a second
    // time is refused and makes nothing, not even an account. The code
    // used to be spent first, in a statement of its own, and whatever
    // failed after that left the member with neither an invitation nor a
    // contact.
    #[tokio::test]
    async fn a_redeemed_invitation_makes_its_contact_in_the_same_step() {
        let pool = pool().await;
        let s = seed(&pool, "redeem").await;
        let repo = Arc::new(OcmPgRepository::new(pool.clone(), pool.clone()));
        let own = OwnServer::new(
            "https://files.example",
            "",
            "127.0.0.1:1".parse().expect("socket address"),
        )
        .expect("own server");
        let service = PartnerService::new(
            repo.clone(),
            Arc::new(OcmHttp::new(own, Vec::new(), None).expect("http client")),
            Arc::new(UserPgRepository::new(pool.clone())),
            Arc::new(UserLifecycleService::new()),
            None,
        );
        let code = "it-redeem-0123456789abcdef";
        repo.create_invite(s.member, s.partner, &hash_secret(code), "")
            .await
            .unwrap();
        let body = |user_id: &str| {
            serde_json::json!({
                "recipientProvider": s.host,
                "token": code,
                "userID": user_id,
                "email": "bo@partner.example",
                "name": "Bo Tanaka",
            })
            .to_string()
        };

        let answer = service
            .invite_accepted(body(&s.person_remote_id).as_bytes())
            .await
            .expect("a valid code for a person of the partner");
        assert_eq!(answer.user_id, s.member.to_string());
        assert!(repo.is_contact(s.member, s.person).await.unwrap());
        assert_eq!(repo.count_open_invites(s.member).await.unwrap(), 0);

        // Used: a second redemption is refused, for anyone.
        assert_eq!(
            service
                .invite_accepted(body("someone-else").as_bytes())
                .await,
            Err(InviteRefused)
        );
        assert_eq!(
            repo.remote_user_by_identity(s.partner, "someone-else")
                .await
                .unwrap()
                .map(|r| r.user_id),
            None,
            "and no account is made for a request without a valid code"
        );
    }
}
