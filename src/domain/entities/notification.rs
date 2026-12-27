//! In-app notification — one durable row per recipient per event.
//!
//! Backs the bell UI. The message bus poke on
//! `user:{user_id}:notifications` is a fast path; the row is truth.
//! See `docs/architecture/message-bus-and-notifications.md § Slice E` for the wire contract.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A stable kind slug. The FE routes on this string for icon / label /
/// action-button choice. New kinds are additive; **never repurpose an
/// existing value** — the FE reads it as an enum-like discriminant.
///
/// The initial set matches the plan's Slice-E ingester list. Additional
/// values are legal on the wire (an older FE ignores unknown kinds
/// gracefully by falling back to a generic bell row); we still keep the
/// canonical list here so the ingester callsites reach for symbolic
/// constants instead of literal strings.
///
/// The DB column is plain `TEXT` (see `migrations/20261026000000_notifications.sql`)
/// — no CHECK constraint. Adding a new kind is a code change only, no
/// migration, no downtime.
pub mod kind {
    /// A grant was created for the recipient user (they can now access
    /// a resource). Payload carries the resource id + role + granter.
    pub const SHARE_GRANTED: &str = "share_granted";

    /// A login succeeded from a device / IP fingerprint the user
    /// hasn't seen before. Payload carries the user-agent snippet
    /// and the coarsened location if available.
    pub const NEW_LOGIN_FROM_NEW_DEVICE: &str = "new_login_from_new_device";

    /// A background job triggered by the recipient user finished
    /// (success or failure). Payload carries the job name and
    /// `success: bool`. Clicking navigates to `/admin/jobs/<name>`.
    pub const JOB_COMPLETED_FOR_YOU: &str = "job_completed_for_you";

    /// The recipient's storage quota crossed a warning threshold
    /// (e.g. 80 %, 95 %). Payload carries `used_bytes` / `quota_bytes`
    /// and the crossed percentage.
    pub const STORAGE_QUOTA_THRESHOLD: &str = "storage_quota_threshold";

    /// Someone mentioned the recipient (`@username`) in a comment on a
    /// file they can read. Payload: [`super::FileDiscussionPayload`].
    pub const COMMENT_MENTIONED: &str = "comment_mentioned";

    /// Someone replied in a comment thread the recipient wrote in.
    /// Payload: [`super::FileDiscussionPayload`].
    pub const COMMENT_REPLIED: &str = "comment_replied";

    /// Someone suggested an edit to a file the recipient created or last
    /// changed, and may review. Payload: [`super::FileDiscussionPayload`].
    pub const SUGGESTION_CREATED: &str = "suggestion_created";

    /// A reviewer accepted or rejected the recipient's suggested edit.
    /// Payload: [`super::FileDiscussionPayload`] with `outcome`.
    pub const SUGGESTION_DECIDED: &str = "suggestion_decided";

    /// A contact at a partner organization shared a file or folder with
    /// the recipient, and it waits for their answer. Payload:
    /// [`super::PartnerSharePayload`].
    pub const PARTNER_SHARE_RECEIVED: &str = "partner_share_received";
}

/// One notification row.
///
/// `payload` is a per-kind opaque JSON blob; the DB stays schema-free
/// so a new field never requires a migration. Callers deserialize it
/// against a kind-specific struct on the FE.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
    /// `None` = unread; `Some(t)` = when the user explicitly marked it
    /// read via `POST /api/notifications/{id}/read` or
    /// `POST /api/notifications/read-all`.
    pub read_at: Option<DateTime<Utc>>,
}

/// The service-layer input for [`NotificationService::create`]. Split
/// from [`Notification`] because `id` / `created_at` are DB-generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewNotification {
    pub user_id: Uuid,
    pub kind: String,
    pub payload: serde_json::Value,
}

// ════════════════════════════════════════════════════════════════════════════
// Per-kind payload types (OpenAPI-owned)
//
// Each kind's payload shape lives here as a real Rust struct with
// `#[derive(ToSchema)]`. OpenAPI auto-derives the schema from Rust;
// AsyncAPI never sees these types (the bus event is a pure poke —
// see `docs/plan/templated-messages.md § Schema ownership`). Adding
// a new kind = new struct here + a Rust `kind::` const above + a
// template branch in `NotificationRow.svelte`.
// ════════════════════════════════════════════════════════════════════════════

/// Payload written on the DB row when a `share_granted` notification
/// is created. Kind = [`kind::SHARE_GRANTED`].
///
/// The `resource_name` and `resource_path` fields are snapshotted at
/// grant time — even if the resource is later renamed or moved, the
/// notification still reflects what it was called when the share
/// happened. `resource_path` is populated for kinds addressable via
/// `/files/[...path]` (folders + files); `None` for calendars,
/// address books, playlists, drives.
///
/// Wire form matches the `payload` JSONB column exactly — Rust is
/// the source of truth, OpenAPI schema auto-derives via
/// `#[derive(ToSchema)]`. Adding a new field is additive on the
/// JSONB column; no migration needed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct SharegrantedPayload {
    /// The user who created the grant.
    pub granter_id: Uuid,
    /// Resource kind slug: `folder`, `file`, `drive`, `calendar`,
    /// `address_book`, `playlist`. Same string form as
    /// [`crate::domain::services::authorization::Resource::type_str`].
    pub resource_type: String,
    /// Resource UUID.
    pub resource_id: Uuid,
    /// Display name at grant time. `None` if the lookup failed at
    /// ingest (bell renders a generic fallback in that case).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    /// Storage path at grant time. Populated for
    /// `folder` / `file` kinds; `None` for other kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_path: Option<String>,
    /// FE-navigation hint — the folder id the notification link
    /// should route to. Populated when `resource_type` isn't itself
    /// a folder-shaped resource but the FE still wants to land in
    /// `/files/{id}` (concretely: **drives** — the recipient lands
    /// on the drive's root folder). For `resource_type == 'folder'`
    /// the FE uses `resource_id` directly and this field stays
    /// `None`; same for `file` (routes to `/shared-with-me?file=`
    /// via a different path). `None` for calendar / address_book /
    /// playlist — those aren't reachable via `/files/*` at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigate_folder_id: Option<Uuid>,
    /// Role granted (`viewer`, `editor`, `owner`, …). Same string
    /// form as [`crate::domain::services::authorization::Role::as_str`].
    pub role: String,
    /// Grant expiry, if bounded. `None` = never expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Payload of the comment and suggestion kinds (M4):
/// [`kind::COMMENT_MENTIONED`], [`kind::COMMENT_REPLIED`],
/// [`kind::SUGGESTION_CREATED`] and [`kind::SUGGESTION_DECIDED`].
///
/// Names are snapshotted when the notification is written, as for
/// [`SharegrantedPayload`]. The excerpt is the start of the comment or
/// the suggestion's summary: the recipient could read the file when it
/// was written. The link opens the file with its discussion
/// (`/discussion/{file_id}`, with `?thread=` or `?suggestion=`), which
/// checks access again.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct FileDiscussionPayload {
    pub file_id: Uuid,
    /// The file's name when this was written.
    pub file_name: String,
    /// Who commented, suggested or decided.
    pub actor_id: Uuid,
    /// Their name when this was written.
    pub actor_name: String,
    /// The thread (its first comment's id), for the comment kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<Uuid>,
    /// The comment, for the comment kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<Uuid>,
    /// The suggestion, for the suggestion kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion_id: Option<Uuid>,
    /// The first 140 characters of the comment or summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// For `suggestion_decided`: `accepted` or `rejected`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// Payload for `kind = partner_share_received`.
///
/// Names are snapshots from when the share arrived. The link opens the
/// member's list of shares from partners, which reads the share again
/// (it may have been withdrawn since).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct PartnerSharePayload {
    /// The received share, as `/api/partner-shares/{id}` names it.
    pub share_id: Uuid,
    /// The shared item's name, as the partner gave it.
    pub name: String,
    /// `file` or `folder`.
    pub resource_type: String,
    /// The contact who shared it.
    pub sender_name: String,
    /// Their organization, as this organization's administrator named it.
    pub partner_name: String,
}
