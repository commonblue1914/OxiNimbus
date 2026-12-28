//! Ports of data protection (DLP) and sensitivity labels (M3 phase D).
//!
//! Two ports:
//!
//! - [`DlpStorePort`]: an organization's policy, the verdicts the rules
//!   reached on its content, and the labels people put on its files. Every
//!   method acts on the tenant the CALLING TASK runs for (row-level
//!   security), except the two the worker calls in platform scope, which
//!   say so. Who may change what is decided by `DlpService`, never here.
//! - [`EgressGuardPort`]: what the authorization engine asks before a file
//!   leaves the organization. Implemented by `DlpService`; the engine holds
//!   it so that every door that reads a file through the engine is covered
//!   without that door knowing DLP exists.
//!
//! Design: `docs/architecture/data-loss-prevention.md`.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::common::errors::DomainError;
use crate::domain::entities::dlp::{
    DlpPolicyDocument, EgressRefusal, FileProtectionFacts, ManualLabel,
};
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::authorization::Subject;
use crate::domain::services::dlp_detectors::Evaluation;

/// An organization's policy as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDlpPolicy {
    pub enabled: bool,
    pub document: DlpPolicyDocument,
    /// Bumped by every change.
    pub version: i64,
    /// The version whose re-scan of existing files reached the end.
    pub rescanned_version: i64,
    pub updated_at: DateTime<Utc>,
}

/// Where the re-scan of an organization's files stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescanState {
    pub version: i64,
    /// Content hash the walk continues after; `None` = from the start.
    pub cursor: Option<String>,
}

/// One file with a label, for administrators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DlpFinding {
    pub file_id: Uuid,
    pub name: String,
    pub folder_id: Option<Uuid>,
    /// Set by a person, if any.
    pub manual: Option<ManualLabel>,
    /// What the rules found in its current content (current version only).
    pub rule_label: Option<String>,
    /// Matches per rule key.
    pub matches: HashMap<String, u32>,
    pub blob_hash: String,
}

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait DlpStorePort: Send + Sync + 'static {
    /// The current tenant's policy; `None` if it never set one (DLP off).
    async fn get_policy(&self) -> Result<Option<StoredDlpPolicy>, DomainError>;

    /// Store the current tenant's policy, bump its version and restart the
    /// re-scan of its files. Returns the new version.
    async fn set_policy(
        &self,
        enabled: bool,
        document: &DlpPolicyDocument,
        updated_by: Uuid,
    ) -> Result<i64, DomainError>;

    /// How many of the current tenant's files carry each label a person
    /// set, by label key.
    async fn manual_label_counts(&self) -> Result<HashMap<String, i64>, DomainError>;

    /// What is known about these files (current tenant). Ids that are not
    /// live files of the tenant are absent.
    async fn file_facts(
        &self,
        file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, FileProtectionFacts>, DomainError>;

    /// Walk the live files under a folder (any depth) and return the first
    /// one that `decide_egress` under `policy` at `version` keeps in, with
    /// its reason; `None` if every one may go out. Rows are streamed: a
    /// refusal stops the walk.
    async fn first_refused_in_subtree(
        &self,
        folder_id: Uuid,
        policy: &DlpPolicyDocument,
        version: i64,
    ) -> Result<Option<(Uuid, EgressRefusal)>, DomainError>;

    /// The label a person set on a file, and its current content hash.
    /// `None` when the file is not a live file of the tenant.
    async fn file_label(
        &self,
        file_id: Uuid,
    ) -> Result<Option<(String, Option<ManualLabel>)>, DomainError>;

    /// Set (`Some`) or remove (`None`) the label on a file.
    async fn set_file_label(
        &self,
        file_id: Uuid,
        label: Option<ManualLabel>,
        set_by: Uuid,
    ) -> Result<(), DomainError>;

    /// Files with a label (by a person, or by the rules under `version`),
    /// optionally one label, in file-id order after `after`.
    async fn findings(
        &self,
        version: i64,
        label: Option<String>,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<DlpFinding>, DomainError>;

    /// Record what the rules found, per content hash, under `version`. A
    /// verdict never replaces one of a newer version.
    async fn record_verdicts(
        &self,
        version: i64,
        verdicts: &[(String, Evaluation)],
    ) -> Result<(), DomainError>;

    /// Where the current tenant's re-scan stands; `None` when DLP is off
    /// or the current version was already re-scanned.
    async fn rescan_state(&self) -> Result<Option<RescanState>, DomainError>;

    /// Move the current tenant's re-scan on, or (`done`) mark `version`
    /// re-scanned. Does nothing if the policy changed since `version`.
    async fn advance_rescan(
        &self,
        version: i64,
        cursor: Option<String>,
        done: bool,
    ) -> Result<(), DomainError>;

    /// PLATFORM SCOPE. Tenants whose files must be re-scanned.
    async fn tenants_to_rescan(&self) -> Result<Vec<TenantId>, DomainError>;

    /// PLATFORM SCOPE. Drop verdicts whose content no live file of the
    /// same tenant has any more. Returns how many.
    async fn sweep_orphaned_verdicts(&self) -> Result<u64, DomainError>;
}

/// Who a file would leave the organization to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressAudience {
    /// Anyone holding a public link.
    PublicLink,
    /// A user outside the organization (a guest invited by email).
    ExternalUser,
    /// An AI app a member connected. The member may read the file; the
    /// service the app sends it to is outside.
    AiApp,
}

impl EgressAudience {
    /// The `audience` field of the `dlp.denied` audit event. Stable.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PublicLink => "public_link",
            Self::ExternalUser => "external_user",
            Self::AiApp => "ai_app",
        }
    }
}

/// What the authorization engine asks before a file leaves the
/// organization. Only asked for the outside audiences; members are never
/// affected themselves. Every refusal is audited by the implementation
/// (`dlp.denied`).
#[async_trait]
pub trait EgressGuardPort: Send + Sync + 'static {
    /// Whether the current tenant has DLP on. When this cannot be read,
    /// `true`: unknown is treated as on, so the checks below refuse.
    async fn active(&self) -> bool;

    /// Of these files, the ones that may leave to `audience`. Never fails:
    /// anything that cannot be decided is refused (and audited).
    async fn files_allowed_out(
        &self,
        audience: EgressAudience,
        subject: Subject,
        file_ids: &[Uuid],
    ) -> HashSet<Uuid>;

    /// Refuse (`DataProtectionBlocked`) unless this file may leave.
    async fn require_file_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        file_id: Uuid,
    ) -> Result<(), DomainError>;

    /// Refuse (`DataProtectionBlocked`) unless every live file under this
    /// folder, at any depth, may leave.
    async fn require_subtree_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        folder_id: Uuid,
    ) -> Result<(), DomainError>;

    /// Refuse (`DataProtectionBlocked`) an earlier version of a file:
    /// versions carry no verdict of their own.
    async fn require_version_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        file_id: Uuid,
    ) -> Result<(), DomainError>;
}
