//! DTOs for data protection (DLP) and sensitivity labels: an
//! organization's policy (`GET/PUT /api/admin/tenant/dlp`), its findings
//! (`GET /api/admin/tenant/dlp/findings`) and a file's label
//! (`GET/PUT /api/files/{id}/label`).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::domain::entities::dlp::{DlpLabel, DlpRule, UnreadablePolicy};

/// An organization's data protection policy.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct DlpPolicyDto {
    /// Whether the policy is on. Off by default: nothing is checked and
    /// nothing is refused.
    pub enabled: bool,
    /// Whether the server can check content at all (content search on,
    /// `OXICLOUD_ENABLE_SEARCH`). A policy that is on while this is false
    /// refuses every file going outside the organization.
    pub available: bool,
    /// Bumped by every change. Content checked under an older version
    /// counts as not checked.
    pub version: i64,
    /// Whether the organization's existing files were all checked against
    /// this version. Until then, files not yet reached cannot leave the
    /// organization.
    pub rescan_complete: bool,
    /// What happens to files whose text cannot be read (pictures without
    /// OCR, video, archives, encrypted files, files over the extraction
    /// size limit): `block` (default) keeps them inside the organization.
    pub unreadable: UnreadablePolicy,
    /// Least to most sensitive.
    pub labels: Vec<DlpLabel>,
    pub rules: Vec<DlpRule>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Replace the caller's organization's policy. Every field is required, so
/// a request always says the whole policy.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetDlpPolicyDto {
    pub enabled: bool,
    pub unreadable: UnreadablePolicy,
    pub labels: Vec<DlpLabel>,
    pub rules: Vec<DlpRule>,
}

/// Paging and filter for `GET /api/admin/tenant/dlp/findings`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
pub struct DlpFindingsQuery {
    /// Only files with this label (set by a person or by a rule).
    pub label: Option<String>,
    /// Continue after this file id (`next_after` of the previous page).
    pub after: Option<Uuid>,
    /// At most this many files (1–200, default 50).
    pub limit: Option<i64>,
}

/// A file with a label.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct DlpFindingDto {
    pub file_id: Uuid,
    pub name: String,
    pub folder_id: Option<Uuid>,
    /// The label a person set, if any.
    pub label: Option<String>,
    /// An administrator reviewed the file's current content and their
    /// label decides alone.
    pub reviewed: bool,
    /// The label the rules applied to its current content, if any.
    pub rule_label: Option<String>,
    /// How many matches each rule found (by rule key; counted up to 1000).
    /// Never the matched text.
    pub matches: BTreeMap<String, u32>,
    /// The label that counts: the review's, else the more sensitive of the
    /// two.
    pub effective_label: Option<String>,
}

/// One page of findings, in file-id order.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct DlpFindingsPageDto {
    pub items: Vec<DlpFindingDto>,
    /// Pass as `after` for the next page; absent on the last page.
    pub next_after: Option<Uuid>,
}

/// A file's sensitivity label, and whether it may go outside the
/// organization.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct FileLabelDto {
    /// Whether the organization has data protection on. When off, every
    /// other field is empty and `may_leave` is true.
    pub dlp_enabled: bool,
    /// The label a person set, if any.
    pub label: Option<String>,
    /// An administrator reviewed this content and their label decides.
    pub reviewed: bool,
    /// The label the rules applied to the current content, if any.
    pub rule_label: Option<String>,
    /// The label that counts.
    pub effective_label: Option<String>,
    /// Whether the current content was checked under the current policy.
    pub scanned: bool,
    /// Whether it may be shared by public link or with external users.
    pub may_leave: bool,
    /// When it may not: `matched_rule`, `labelled`, `not_scanned`,
    /// `unreadable`, `partly_read` or `dlp_unavailable`.
    pub reason: Option<String>,
}

/// Set or remove a file's label.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SetFileLabelDto {
    /// A label key of the organization's policy, or null to remove the
    /// label.
    pub label: Option<String>,
    /// Organization administrators only: record a review of the file's
    /// current content, so this label decides alone whatever the rules
    /// found (clears a false positive, or keeps a file in). Any later edit
    /// of the file ends the review.
    #[serde(default)]
    pub review: bool,
}
