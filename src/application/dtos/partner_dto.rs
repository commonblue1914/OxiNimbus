//! Wire shapes for sharing with partner organizations (M4).
//! Design: `docs/architecture/partner-sharing.md`.
//!
//! Optional fields are scalars only (text, time, id): the OpenAPI document
//! has a ceiling on nullable references (`docs/architecture/api-contract.md`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::application::services::ocm_dav_xml::RemoteEntry;
use crate::application::services::partner_service::{MAX_OPEN_INVITES, MAX_PARTNERS, NewInvite};
use crate::infrastructure::repositories::pg::ocm_pg_repository::{
    CountedPartnerRow, InviteRow, PartnerRow, ReceivedShareRow, RemoteUserRow,
};

// ── Administrators: the partner list ─────────────────────────────────────

/// An organization an administrator approved for sharing.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerDto {
    pub id: Uuid,
    /// The partner server's address, `host` or `host:port`. People there
    /// are addressed as `id@host`.
    pub host: String,
    pub display_name: String,
    /// `active` or `suspended`.
    pub status: String,
    /// Active and not past `expires_at`: sharing works in both directions.
    pub usable: bool,
    /// When the approval ends on its own (`null`: it does not).
    pub expires_at: Option<DateTime<Utc>>,
    /// What the partner's server calls itself (for example `OpenCloud`).
    pub software: String,
    pub api_version: String,
    /// People there can be invited by a link (all supported servers).
    pub supports_invites: bool,
    /// When the partner's server was last asked to describe itself.
    pub checked_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    /// Why the last check failed: `unreachable`, `not_ocm`,
    /// `old_protocol` or `no_invites` (`null`: it did not).
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    /// People of this partner that members have as contacts.
    pub contact_count: i64,
    /// Files and folders shared with this partner's people right now. A
    /// share that was taken back or has run out is not counted.
    pub sent_count: i64,
    /// Shares received from this partner's people.
    pub received_count: i64,
}

impl From<CountedPartnerRow> for PartnerDto {
    fn from(counted: CountedPartnerRow) -> Self {
        let CountedPartnerRow {
            partner: row,
            contact_count,
            sent_count,
            received_count,
        } = counted;
        Self {
            // The rule the partner was admitted by, not a second one.
            supports_invites: crate::application::services::ocm_wire::capabilities_support_invites(
                &row.capabilities,
            ),
            id: row.id,
            host: row.host,
            display_name: row.display_name,
            status: row.status,
            usable: row.usable,
            expires_at: row.expires_at,
            software: row.provider,
            api_version: row.api_version,
            checked_at: row.checked_at,
            last_ok_at: row.last_ok_at,
            last_error: row.last_error,
            created_at: row.created_at,
            contact_count,
            sent_count,
            received_count,
        }
    }
}

/// The partner list with this organization's own address.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerListDto {
    /// The address partners know this organization by (`null`: not chosen
    /// yet; nothing can be shared until it is). A partner's administrator
    /// enters exactly this.
    pub own_host: Option<String>,
    /// The hostnames the address can be chosen from. Empty where it is not
    /// a choice: one organization per server, address from the server's
    /// base URL.
    pub own_host_choices: Vec<String>,
    /// The entry an OpenCloud administrator adds to `ocmproviders.json` to
    /// approve this organization, as JSON text (`null` until `own_host` is
    /// set).
    pub opencloud_entry: Option<String>,
    pub max_partners: u32,
    pub partners: Vec<PartnerDto>,
}

impl PartnerListDto {
    pub fn new(
        own: Option<(String, String)>,
        own_host_choices: Vec<String>,
        partners: Vec<CountedPartnerRow>,
    ) -> Self {
        let (own_host, opencloud_entry) = match own {
            Some((host, entry)) => (Some(host), Some(entry)),
            None => (None, None),
        };
        Self {
            own_host,
            own_host_choices,
            opencloud_entry,
            max_partners: MAX_PARTNERS as u32,
            partners: partners.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetPartnerAddressDto {
    /// One of `own_host_choices`.
    pub hostname: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddPartnerDto {
    /// `host` or `host:port` of the partner's server. A pasted
    /// `https://host/` is accepted.
    pub host: String,
    /// What members see. Defaults to what the server calls itself.
    #[serde(default)]
    pub display_name: Option<String>,
    /// When the approval ends on its own. In the future, if given.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// Replaces both fields: an absent `expires_at` removes the end date, and
/// one in the past ends the approval now.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdatePartnerDto {
    pub display_name: String,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SuspendPartnerDto {
    pub suspended: bool,
}

// ── Members: partners, invitations, contacts ─────────────────────────────

/// A partner a member can invite people of.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerChoiceDto {
    pub id: Uuid,
    pub host: String,
    pub display_name: String,
}

impl From<PartnerRow> for PartnerChoiceDto {
    fn from(row: PartnerRow) -> Self {
        Self {
            id: row.id,
            host: row.host,
            display_name: row.display_name,
        }
    }
}

/// A person at a partner the caller can share with.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerContactDto {
    /// The id to share with: the subject of a grant, like a user id.
    pub id: Uuid,
    pub name: String,
    /// As the partner gave it; may be empty.
    pub email: String,
    pub partner_id: Uuid,
    pub partner_host: String,
    pub partner_name: String,
    /// Sharing with this person works now: the partner is approved and the
    /// person has not been switched off.
    pub usable: bool,
    pub created_at: DateTime<Utc>,
}

impl From<RemoteUserRow> for PartnerContactDto {
    fn from(row: RemoteUserRow) -> Self {
        Self {
            id: row.user_id,
            usable: row.partner_usable && row.active,
            name: row.display_name,
            email: row.email,
            partner_id: row.partner_id,
            partner_host: row.partner_host,
            partner_name: row.partner_name,
            created_at: row.created_at,
        }
    }
}

/// An invitation the caller made and nobody has accepted yet.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerInviteDto {
    pub id: Uuid,
    pub partner_id: Uuid,
    pub partner_host: String,
    pub partner_name: String,
    /// The caller's own note on who it is for.
    pub note: String,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

impl From<InviteRow> for PartnerInviteDto {
    fn from(row: InviteRow) -> Self {
        Self {
            id: row.id,
            partner_id: row.partner_id,
            partner_host: row.partner_host,
            partner_name: row.partner_name,
            note: row.note,
            expires_at: row.expires_at,
            created_at: row.created_at,
        }
    }
}

/// The caller's open invitations, with the limit.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerInviteListDto {
    pub max_open: u32,
    pub invites: Vec<PartnerInviteDto>,
}

impl PartnerInviteListDto {
    pub fn new(rows: Vec<InviteRow>) -> Self {
        Self {
            max_open: MAX_OPEN_INVITES as u32,
            invites: rows.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreatePartnerInviteDto {
    pub partner_id: Uuid,
    /// Who it is for, for the caller's own list. Not sent anywhere. Cut at
    /// 200 characters.
    #[serde(default)]
    pub note: Option<String>,
}

/// A new invitation. The code is shown once: only its fingerprint is kept.
#[derive(Debug, Serialize, ToSchema)]
pub struct NewPartnerInviteDto {
    pub id: Uuid,
    pub partner_host: String,
    /// What the caller sends to the person, who pastes it into their own
    /// server's "accept invitation" box.
    pub invite_code: String,
    /// A link that opens the partner's acceptance page with the code
    /// filled in (`null`: the partner published none).
    pub accept_link: Option<String>,
    pub expires_at: DateTime<Utc>,
}

impl From<NewInvite> for NewPartnerInviteDto {
    fn from(invite: NewInvite) -> Self {
        Self {
            id: invite.id,
            partner_host: invite.partner_host,
            invite_code: invite.invite_string,
            accept_link: invite.accept_link,
            expires_at: invite.expires_at,
        }
    }
}

/// An invitation received from a person at a partner: either the code as
/// they sent it, or the two parts of an acceptance link.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AcceptPartnerInviteDto {
    #[serde(default)]
    pub invite_code: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub provider_domain: Option<String>,
}

// ── Members: shares received from partners ───────────────────────────────

/// A file or folder a person at a partner shared with the caller. It stays
/// on the partner's server and is read from there.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerShareDto {
    pub id: Uuid,
    pub name: String,
    pub is_folder: bool,
    /// Whether the share takes changes, as the partner's server last said.
    /// For display: the partner decides on every write.
    pub can_write: bool,
    /// `pending` (not accepted yet) or `accepted`.
    pub state: String,
    pub sender_name: String,
    pub partner_id: Uuid,
    pub partner_host: String,
    pub partner_name: String,
    /// The partner is approved now. When not, the share is listed and
    /// cannot be opened.
    pub usable: bool,
    /// The end date the sender gave when it was first shared (`null`:
    /// none). For display: the sender may have moved it since, and only
    /// the partner's server ends the share.
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// What the partner's server last said about the share as a whole
    /// (`null`: nothing wrong): `withdrawn` (it no longer gives access),
    /// `unreachable` (no answer, or an error) or `unreadable` (a listing
    /// this server could not use). Cleared by the next successful use.
    pub last_error: Option<String>,
}

impl From<ReceivedShareRow> for PartnerShareDto {
    fn from(row: ReceivedShareRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            is_folder: row.resource_type == "folder",
            can_write: row.can_write,
            state: row.state,
            sender_name: row.sender_name,
            partner_id: row.partner_id,
            partner_host: row.partner_host,
            partner_name: row.partner_name,
            usable: row.partner_usable,
            expires_at: row.expires_at,
            created_at: row.created_at,
            last_error: row.last_error,
        }
    }
}

/// One item on the partner's server.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerShareItemDto {
    /// Empty for the listed item itself when it is the share's top.
    pub name: String,
    pub is_folder: bool,
    pub size: Option<u64>,
    pub modified_at: Option<DateTime<Utc>>,
    /// As the partner's server says. Never used to decide how a download
    /// is shown.
    pub content_type: Option<String>,
}

impl From<RemoteEntry> for PartnerShareItemDto {
    fn from(entry: RemoteEntry) -> Self {
        Self {
            name: entry.name,
            is_folder: entry.is_folder,
            size: entry.size,
            modified_at: entry.modified,
            content_type: entry.content_type,
        }
    }
}

/// What is at a path inside a share, read from the partner just now.
#[derive(Debug, Serialize, ToSchema)]
pub struct PartnerShareListingDto {
    pub share: PartnerShareDto,
    /// The path that was asked for, `/`-separated, empty for the top.
    pub path: String,
    pub item: PartnerShareItemDto,
    /// What is directly inside `item` when it is a folder.
    pub children: Vec<PartnerShareItemDto>,
}

/// A path inside a share: names separated by `/`, empty for the top.
#[derive(Debug, Deserialize, IntoParams)]
pub struct PartnerSharePathQuery {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreatePartnerShareFolderDto {
    /// Where to create it, the new name last.
    pub path: String,
}
