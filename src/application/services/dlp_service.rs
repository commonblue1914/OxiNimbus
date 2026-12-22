//! Data protection (DLP) and sensitivity labels, per organization (M3
//! phase D).
//!
//! **What it decides.** Whether a file may leave the organization: be read
//! through a public link, or by an external user (a guest invited by
//! email). Members of the organization are never affected. The decision
//! itself is `domain::entities::dlp::decide_egress`; this service gathers
//! what it needs and audits every refusal (`dlp.denied`).
//!
//! **Fail closed.** With a policy on, a file whose content was not checked
//! under the current policy version, a policy that cannot be read, and a
//! server that cannot check content at all (content search off) all
//! refuse. Off (the default, and no stored policy) refuses nothing.
//!
//! **Who may call what.**
//! - The policy and the findings: any administrator of the organization
//!   (`AdminCallerPort::require_admin_caller`, as the other tenant settings).
//! - A file's label: reading needs `Read` on the file; setting needs
//!   `Update`, and lowering or removing one needs `Manage`. Recording a
//!   review (the label then decides alone for that content) needs an
//!   administrator.
//! - The [`EgressGuardPort`] methods have no caller of their own: the
//!   authorization engine asks them for the two outside audiences.
//!
//! A change is seen at once by the instance that made it and within
//! [`CACHE_TTL`] by every other one.
//!
//! Design: `docs/architecture/data-loss-prevention.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use uuid::Uuid;

use crate::application::dtos::dlp_dto::{
    DlpFindingDto, DlpFindingsPageDto, DlpPolicyDto, FileLabelDto, SetDlpPolicyDto, SetFileLabelDto,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::dlp_ports::{DlpStorePort, EgressAudience, EgressGuardPort};
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::dlp::{
    DlpPolicyDocument, EgressRefusal, FileProtectionFacts, ManualLabel, decide_egress,
};
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::authorization::{Permission, Resource, Subject};
use crate::domain::services::dlp_detectors::{CompiledPolicy, Evaluation};

/// How stale a cached policy may be in a process that did not change it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// Largest page of findings.
const MAX_FINDINGS_PAGE: i64 = 200;

/// The policy in force for one tenant.
#[derive(Clone)]
enum InForce {
    Off,
    On(Arc<CompiledPolicy>),
}

pub struct DlpService {
    store: Arc<dyn DlpStorePort>,
    /// Whether this server produces verdicts at all (the content-index
    /// worker runs, i.e. content search is on).
    available: bool,
    in_force: moka::sync::Cache<TenantId, InForce>,
    /// Compiled policies by (tenant, version): recompiling the patterns
    /// every [`CACHE_TTL`] would be wasted work.
    compiled: moka::sync::Cache<(TenantId, i64), Arc<CompiledPolicy>>,
}

impl DlpService {
    pub fn new(store: Arc<dyn DlpStorePort>, available: bool) -> Self {
        Self {
            store,
            available,
            in_force: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
            compiled: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(Duration::from_secs(600))
                .build(),
        }
    }

    /// Whether this server can check content.
    pub fn available(&self) -> bool {
        self.available
    }

    /// The store, for the content-index worker's bookkeeping (re-scan
    /// cursor, verdicts, orphan sweep).
    pub fn store(&self) -> &Arc<dyn DlpStorePort> {
        &self.store
    }

    fn current_tenant(entity: &'static str) -> Result<TenantId, DomainError> {
        tenant_context::current()
            .ok_or_else(|| DomainError::internal_error(entity, "no tenant in scope"))
    }

    async fn load(&self, tenant: TenantId) -> Result<InForce, DomainError> {
        if let Some(hit) = self.in_force.get(&tenant) {
            return Ok(hit);
        }
        let loaded = match self.store.get_policy().await? {
            Some(stored) if stored.enabled => {
                let key = (tenant, stored.version);
                let compiled = match self.compiled.get(&key) {
                    Some(c) => c,
                    None => {
                        let c = Arc::new(
                            CompiledPolicy::compile(stored.document, stored.version).map_err(
                                |e| {
                                    DomainError::internal_error(
                                        "Dlp",
                                        format!("stored DLP policy no longer compiles: {}", e.0),
                                    )
                                },
                            )?,
                        );
                        self.compiled.insert(key, c.clone());
                        c
                    }
                };
                InForce::On(compiled)
            }
            _ => InForce::Off,
        };
        self.in_force.insert(tenant, loaded.clone());
        Ok(loaded)
    }

    /// The current tenant's policy if it is on; `None` when off or when no
    /// tenant is in scope. An error means it could not be read: callers
    /// refuse.
    pub async fn in_force(&self) -> Result<Option<Arc<CompiledPolicy>>, DomainError> {
        let Some(tenant) = tenant_context::current() else {
            return Ok(None);
        };
        Ok(match self.load(tenant).await? {
            InForce::Off => None,
            InForce::On(p) => Some(p),
        })
    }

    /// Record verdicts for the current tenant (the content-index worker).
    pub async fn record(
        &self,
        version: i64,
        verdicts: &[(String, Evaluation)],
    ) -> Result<(), DomainError> {
        self.store.record_verdicts(version, verdicts).await
    }

    // ── Administrators ────────────────────────────────────────────────

    async fn view(&self) -> Result<DlpPolicyDto, DomainError> {
        let stored = self.store.get_policy().await?;
        Ok(match stored {
            Some(s) => DlpPolicyDto {
                enabled: s.enabled,
                available: self.available,
                version: s.version,
                rescan_complete: !s.enabled || s.rescanned_version >= s.version,
                unreadable: s.document.unreadable,
                labels: s.document.labels,
                rules: s.document.rules,
                updated_at: Some(s.updated_at),
            },
            None => {
                let d = DlpPolicyDocument::default();
                DlpPolicyDto {
                    enabled: false,
                    available: self.available,
                    version: 0,
                    rescan_complete: true,
                    unreadable: d.unreadable,
                    labels: d.labels,
                    rules: d.rules,
                    updated_at: None,
                }
            }
        })
    }

    /// The caller's organization's policy.
    pub async fn get_policy_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
    ) -> Result<DlpPolicyDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        Self::current_tenant("DlpPolicy")?;
        self.view().await
    }

    /// Replace the caller's organization's policy.
    ///
    /// Refused: a policy that does not validate or compile (400); turning
    /// it on when this server cannot check content (409); removing a label
    /// that a person put on a file (409: remove it from the files first,
    /// or the files would silently lose their protection).
    pub async fn set_policy_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        dto: SetDlpPolicyDto,
    ) -> Result<DlpPolicyDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = Self::current_tenant("DlpPolicy")?;
        let document = DlpPolicyDocument {
            unreadable: dto.unreadable,
            labels: dto.labels,
            rules: dto.rules,
        };
        let refuse = |reason: &'static str, message: String, kind: ErrorKind| {
            tracing::info!(
                target: "audit",
                event = "tenancy.dlp_policy_rejected",
                reason,
                caller_id = %caller_id,
                tenant_id = %tenant,
                "👮🏻‍♂️ DLP policy change refused: {message}",
            );
            Err(DomainError::new(kind, "DlpPolicy", message))
        };
        if let Some(refusal) = policy_change_refusal(dto.enabled, &document, self.available, None) {
            return refuse(refusal.reason, refusal.message, refusal.kind);
        }
        let in_use = self.store.manual_label_counts().await?;
        if let Some(refusal) =
            policy_change_refusal(dto.enabled, &document, self.available, Some(&in_use))
        {
            return refuse(refusal.reason, refusal.message, refusal.kind);
        }

        let version = self
            .store
            .set_policy(dto.enabled, &document, caller_id)
            .await?;
        self.in_force.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = "tenancy.dlp_policy_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled = dto.enabled,
            version,
            unreadable = document.unreadable.as_str(),
            labels = document.labels.len(),
            rules = document.rules.len(),
            "DLP policy set",
        );
        self.view().await
    }

    /// Files with a label, for administrators.
    pub async fn findings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        label: Option<String>,
        after: Option<Uuid>,
        limit: Option<i64>,
    ) -> Result<DlpFindingsPageDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        Self::current_tenant("DlpPolicy")?;
        let limit = limit.unwrap_or(50);
        if !(1..=MAX_FINDINGS_PAGE).contains(&limit) {
            return Err(DomainError::validation_error(format!(
                "limit must be 1 to {MAX_FINDINGS_PAGE}"
            )));
        }
        let Some(stored) = self.store.get_policy().await? else {
            return Ok(DlpFindingsPageDto {
                items: vec![],
                next_after: None,
            });
        };
        let rows = self
            .store
            .findings(stored.version, label, after, limit)
            .await?;
        let next_after = (rows.len() as i64 == limit)
            .then(|| rows.last().map(|r| r.file_id))
            .flatten();
        let items = rows
            .into_iter()
            .map(|r| {
                let reviewed = r
                    .manual
                    .as_ref()
                    .and_then(|m| m.reviewed_blob_hash.as_deref())
                    == Some(r.blob_hash.as_str());
                let label = r.manual.map(|m| m.label);
                let effective_label = if reviewed {
                    label.clone()
                } else {
                    stored
                        .document
                        .higher(label.as_deref(), r.rule_label.as_deref())
                        .map(str::to_string)
                };
                DlpFindingDto {
                    file_id: r.file_id,
                    name: r.name,
                    folder_id: r.folder_id,
                    label,
                    reviewed,
                    rule_label: r.rule_label,
                    matches: r.matches.into_iter().collect::<BTreeMap<_, _>>(),
                    effective_label,
                }
            })
            .collect();
        Ok(DlpFindingsPageDto { items, next_after })
    }

    // ── A file's label ────────────────────────────────────────────────

    fn label_view(
        &self,
        policy: Option<&CompiledPolicy>,
        facts: Option<&FileProtectionFacts>,
    ) -> FileLabelDto {
        let (Some(policy), Some(facts)) = (policy, facts) else {
            return FileLabelDto {
                dlp_enabled: policy.is_some(),
                label: facts.and_then(|f| f.manual.as_ref().map(|m| m.label.clone())),
                reviewed: false,
                rule_label: None,
                effective_label: None,
                scanned: false,
                may_leave: policy.is_none(),
                reason: None,
            };
        };
        let current = facts
            .verdict
            .as_ref()
            .filter(|v| v.policy_version == policy.version);
        let reviewed = facts
            .manual
            .as_ref()
            .and_then(|m| m.reviewed_blob_hash.as_deref())
            == Some(facts.blob_hash.as_str());
        let label = facts.manual.as_ref().map(|m| m.label.clone());
        let rule_label = current.and_then(|v| v.label.clone());
        let effective_label = if reviewed {
            label.clone()
        } else {
            policy
                .document
                .higher(label.as_deref(), rule_label.as_deref())
                .map(str::to_string)
        };
        let decision = if self.available {
            decide_egress(&policy.document, policy.version, facts)
        } else {
            Err(EgressRefusal::DlpUnavailable)
        };
        FileLabelDto {
            dlp_enabled: true,
            label,
            reviewed,
            rule_label,
            effective_label,
            scanned: current.is_some(),
            may_leave: decision.is_ok(),
            reason: decision.err().map(|r| r.as_str().to_string()),
        }
    }

    /// A file's label and whether it may leave the organization. Needs
    /// `Read` on the file.
    pub async fn get_file_label_with_perms<A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        authorization: &A,
        file_id: Uuid,
    ) -> Result<FileLabelDto, DomainError> {
        authorization
            .require(
                Subject::User(caller_id),
                Permission::Read,
                Resource::File(file_id),
            )
            .await?;
        let policy = self.in_force().await?;
        let facts = self.store.file_facts(&[file_id]).await?;
        let Some(facts) = facts.get(&file_id) else {
            return Err(DomainError::not_found("File", file_id.to_string()));
        };
        Ok(self.label_view(policy.as_deref(), Some(facts)))
    }

    /// Set or remove a file's label.
    pub async fn set_file_label_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        file_id: Uuid,
        dto: SetFileLabelDto,
    ) -> Result<FileLabelDto, DomainError> {
        let caller = Subject::User(caller_id);
        let resource = Resource::File(file_id);
        if dto.review {
            // An administrator's review is a decision for the organization;
            // they need not have been given the file, as the findings list
            // that leads them there does not require it either.
            users.require_admin_caller(authorization, caller_id).await?;
        } else {
            authorization
                .require(caller, Permission::Update, resource)
                .await?;
        }
        let tenant = Self::current_tenant("FileLabel")?;
        let Some(policy) = self.in_force().await? else {
            return Err(DomainError::new(
                ErrorKind::Conflict,
                "FileLabel",
                "Data protection is off for this organization; labels come with its policy",
            ));
        };
        if let Some(key) = dto.label.as_deref()
            && policy.document.label(key).is_none()
        {
            return Err(DomainError::validation_error(format!(
                "'{key}' is not one of this organization's labels"
            )));
        }
        let Some((blob_hash, current)) = self.store.file_label(file_id).await? else {
            return Err(DomainError::not_found("File", file_id.to_string()));
        };

        // Lowering or removing a label a person set (not by review) needs
        // more than editing the file: whoever may edit it could otherwise
        // undo a colleague's "Confidential" and share it out.
        if lowers_label(&policy.document, current.as_ref(), dto.label.as_deref()) && !dto.review {
            authorization
                .require(caller, Permission::Manage, resource)
                .await?;
        }

        let new = dto.label.as_ref().map(|label| ManualLabel {
            label: label.clone(),
            reviewed_blob_hash: dto.review.then(|| blob_hash.clone()),
        });
        self.store.set_file_label(file_id, new, caller_id).await?;
        tracing::info!(
            target: "audit",
            event = "dlp.label_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            file_id = %file_id,
            from = current.as_ref().map(|m| m.label.as_str()).unwrap_or(""),
            to = dto.label.as_deref().unwrap_or(""),
            review = dto.review,
            "sensitivity label set",
        );
        let facts = self.store.file_facts(&[file_id]).await?;
        Ok(self.label_view(Some(&policy), facts.get(&file_id)))
    }

    // ── Refusals ──────────────────────────────────────────────────────

    fn audit_refusal(
        reason: EgressRefusal,
        audience: EgressAudience,
        subject: Subject,
        resource: Resource,
        file_id: Option<Uuid>,
    ) {
        tracing::info!(
            target: "audit",
            event = "dlp.denied",
            reason = reason.as_str(),
            audience = audience.as_str(),
            subject_type = subject.type_str(),
            subject_id = %subject.id(),
            resource_type = resource.type_str(),
            resource_id = %resource.id(),
            file_id = %file_id.map(|f| f.to_string()).unwrap_or_default(),
            "👮🏻‍♂️ data protection: '{}' may not go to {} ({})",
            resource,
            audience.as_str(),
            reason.as_str(),
        );
    }

    fn blocked(reason: EgressRefusal) -> DomainError {
        DomainError::data_protection_blocked("File", reason.message())
    }

    /// The policy to decide with, or the refusal when none can be had.
    /// `Ok(None)`: DLP off, everything may leave.
    async fn deciding_policy(&self) -> Result<Option<Arc<CompiledPolicy>>, EgressRefusal> {
        match self.in_force().await {
            Ok(None) => Ok(None),
            Ok(Some(p)) if self.available => Ok(Some(p)),
            Ok(Some(_)) => Err(EgressRefusal::DlpUnavailable),
            Err(e) => {
                tracing::error!("data protection policy unreadable, refusing egress: {e}");
                Err(EgressRefusal::DlpUnavailable)
            }
        }
    }
}

/// Why a policy change is refused: the audit `reason`, the message, the
/// error kind.
#[derive(Debug, PartialEq, Eq)]
struct PolicyChangeRefusal {
    reason: &'static str,
    message: String,
    kind: ErrorKind,
}

/// Whether a policy change must be refused, and why. `in_use` (labels a
/// person put on files, with their counts) is checked only when given, so
/// the cheap checks run before the store is read.
fn policy_change_refusal(
    enabled: bool,
    document: &DlpPolicyDocument,
    available: bool,
    in_use: Option<&HashMap<String, i64>>,
) -> Option<PolicyChangeRefusal> {
    // Compiling validates first; the compiled form is discarded (the
    // stored version is not known yet).
    if let Err(e) = CompiledPolicy::compile(document.clone(), 0) {
        return Some(PolicyChangeRefusal {
            reason: "invalid",
            message: e.0,
            kind: ErrorKind::InvalidInput,
        });
    }
    if enabled && !available {
        return Some(PolicyChangeRefusal {
            reason: "unavailable",
            message: "Data protection reads the text content search extracts; turn content search on (OXICLOUD_ENABLE_SEARCH) first".to_string(),
            kind: ErrorKind::Conflict,
        });
    }
    let kept: HashSet<&str> = document.labels.iter().map(|l| l.key.as_str()).collect();
    let mut dropped: Vec<(&String, &i64)> = in_use?
        .iter()
        .filter(|(key, n)| **n > 0 && !kept.contains(key.as_str()))
        .collect();
    dropped.sort();
    dropped.first().map(|(key, n)| PolicyChangeRefusal {
        reason: "label_in_use",
        message: format!(
            "Label '{key}' is on {n} file(s); remove it from them before removing it from the policy"
        ),
        kind: ErrorKind::Conflict,
    })
}

/// Whether replacing `current` with `new` lowers a file's protection: a
/// label removed, or replaced by a less sensitive one. Lowering needs more
/// than edit rights, or anyone who may edit a file could undo a
/// colleague's "Confidential" and share it out.
fn lowers_label(
    document: &DlpPolicyDocument,
    current: Option<&ManualLabel>,
    new: Option<&str>,
) -> bool {
    match (current, new) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(cur), Some(new)) => document.rank(new) < document.rank(&cur.label),
    }
}

#[async_trait]
impl EgressGuardPort for DlpService {
    async fn active(&self) -> bool {
        !matches!(self.in_force().await, Ok(None))
    }

    async fn files_allowed_out(
        &self,
        audience: EgressAudience,
        subject: Subject,
        file_ids: &[Uuid],
    ) -> HashSet<Uuid> {
        let policy = match self.deciding_policy().await {
            Ok(None) => return file_ids.iter().copied().collect(),
            Ok(Some(p)) => p,
            Err(reason) => {
                for id in file_ids {
                    Self::audit_refusal(reason, audience, subject, Resource::File(*id), Some(*id));
                }
                return HashSet::new();
            }
        };
        let facts = match self.store.file_facts(file_ids).await {
            Ok(f) => f,
            Err(e) => {
                tracing::error!("data protection facts unreadable, refusing egress: {e}");
                for id in file_ids {
                    Self::audit_refusal(
                        EgressRefusal::DlpUnavailable,
                        audience,
                        subject,
                        Resource::File(*id),
                        Some(*id),
                    );
                }
                return HashSet::new();
            }
        };
        let mut allowed = HashSet::with_capacity(file_ids.len());
        for id in file_ids {
            // Not a live file of this tenant: nothing to let out.
            let Some(f) = facts.get(id) else { continue };
            match decide_egress(&policy.document, policy.version, f) {
                Ok(()) => {
                    allowed.insert(*id);
                }
                Err(reason) => {
                    Self::audit_refusal(reason, audience, subject, Resource::File(*id), Some(*id))
                }
            }
        }
        allowed
    }

    async fn require_file_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        file_id: Uuid,
    ) -> Result<(), DomainError> {
        let policy = match self.deciding_policy().await {
            Ok(None) => return Ok(()),
            Ok(Some(p)) => p,
            Err(reason) => {
                Self::audit_refusal(
                    reason,
                    audience,
                    actor,
                    Resource::File(file_id),
                    Some(file_id),
                );
                return Err(Self::blocked(reason));
            }
        };
        let facts = self.store.file_facts(&[file_id]).await.map_err(|e| {
            tracing::error!("data protection facts unreadable, refusing egress: {e}");
            Self::audit_refusal(
                EgressRefusal::DlpUnavailable,
                audience,
                actor,
                Resource::File(file_id),
                Some(file_id),
            );
            Self::blocked(EgressRefusal::DlpUnavailable)
        })?;
        let Some(f) = facts.get(&file_id) else {
            return Err(DomainError::not_found("File", file_id.to_string()));
        };
        decide_egress(&policy.document, policy.version, f).map_err(|reason| {
            Self::audit_refusal(
                reason,
                audience,
                actor,
                Resource::File(file_id),
                Some(file_id),
            );
            Self::blocked(reason)
        })
    }

    async fn require_subtree_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        folder_id: Uuid,
    ) -> Result<(), DomainError> {
        let resource = Resource::Folder(folder_id);
        let policy = match self.deciding_policy().await {
            Ok(None) => return Ok(()),
            Ok(Some(p)) => p,
            Err(reason) => {
                Self::audit_refusal(reason, audience, actor, resource, None);
                return Err(Self::blocked(reason));
            }
        };
        match self
            .store
            .first_refused_in_subtree(folder_id, &policy.document, policy.version)
            .await
        {
            Ok(None) => Ok(()),
            Ok(Some((file_id, reason))) => {
                Self::audit_refusal(reason, audience, actor, resource, Some(file_id));
                Err(DomainError::data_protection_blocked(
                    "Folder",
                    format!(
                        "This folder holds files that must stay inside your organization. {}",
                        reason.message()
                    ),
                ))
            }
            Err(e) => {
                tracing::error!("data protection folder walk failed, refusing egress: {e}");
                Self::audit_refusal(
                    EgressRefusal::DlpUnavailable,
                    audience,
                    actor,
                    resource,
                    None,
                );
                Err(Self::blocked(EgressRefusal::DlpUnavailable))
            }
        }
    }

    async fn require_version_out(
        &self,
        audience: EgressAudience,
        actor: Subject,
        file_id: Uuid,
    ) -> Result<(), DomainError> {
        match self.deciding_policy().await {
            Ok(None) => Ok(()),
            Ok(Some(_)) => {
                Self::audit_refusal(
                    EgressRefusal::OldVersion,
                    audience,
                    actor,
                    Resource::File(file_id),
                    Some(file_id),
                );
                Err(Self::blocked(EgressRefusal::OldVersion))
            }
            Err(reason) => {
                Self::audit_refusal(
                    reason,
                    audience,
                    actor,
                    Resource::File(file_id),
                    Some(file_id),
                );
                Err(Self::blocked(reason))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::dlp_ports::{MockDlpStorePort, StoredDlpPolicy};
    use crate::domain::entities::dlp::{
        ContentStatus, ContentVerdict, DlpDetector, DlpLabel, DlpRule, UnreadablePolicy,
    };
    use chrono::Utc;
    use std::collections::HashMap;

    const VERSION: i64 = 7;

    fn tenant() -> TenantId {
        TenantId(Uuid::from_u128(0xd1))
    }

    fn document(unreadable: UnreadablePolicy) -> DlpPolicyDocument {
        DlpPolicyDocument {
            unreadable,
            labels: vec![
                DlpLabel {
                    key: "internal".into(),
                    name: "Internal".into(),
                    blocks_external: false,
                },
                DlpLabel {
                    key: "confidential".into(),
                    name: "Confidential".into(),
                    blocks_external: true,
                },
            ],
            rules: vec![DlpRule {
                key: "cards".into(),
                name: "Card numbers".into(),
                detector: DlpDetector::CardNumber,
                keywords: vec![],
                pattern: None,
                min_matches: 1,
                label: "confidential".into(),
            }],
        }
    }

    fn stored(enabled: bool, unreadable: UnreadablePolicy) -> StoredDlpPolicy {
        StoredDlpPolicy {
            enabled,
            document: document(unreadable),
            version: VERSION,
            rescanned_version: VERSION,
            updated_at: Utc::now(),
        }
    }

    fn facts(status: Option<ContentStatus>, label: Option<&str>) -> FileProtectionFacts {
        FileProtectionFacts {
            blob_hash: "h".repeat(64),
            manual: None,
            verdict: status.map(|status| ContentVerdict {
                policy_version: VERSION,
                status,
                label: label.map(str::to_string),
                partial: false,
            }),
        }
    }

    fn service(store: MockDlpStorePort, available: bool) -> DlpService {
        DlpService::new(Arc::new(store), available)
    }

    fn with_policy(policy: Option<StoredDlpPolicy>) -> MockDlpStorePort {
        let mut store = MockDlpStorePort::new();
        store
            .expect_get_policy()
            .returning(move || Ok(policy.clone()));
        store
    }

    const VISITOR: Subject = Subject::Token(Uuid::from_u128(0x70));

    /// Off (no stored policy, the default) lets everything out without
    /// reading a single file's facts: the mock refuses any other call.
    #[tokio::test]
    async fn off_lets_everything_out_without_reading_files() {
        let svc = service(with_policy(None), true);
        let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
        tenant_context::scope(tenant(), async {
            assert!(!svc.active().await);
            let out = svc
                .files_allowed_out(EgressAudience::PublicLink, VISITOR, &ids)
                .await;
            assert_eq!(out.len(), 2);
            svc.require_file_out(EgressAudience::PublicLink, VISITOR, ids[0])
                .await
                .unwrap();
            svc.require_version_out(EgressAudience::ExternalUser, VISITOR, ids[0])
                .await
                .unwrap();
        })
        .await;
    }

    /// A policy that cannot be read refuses everything (fail closed), and
    /// the engine treats the tenant as protected.
    #[tokio::test]
    async fn an_unreadable_policy_refuses_everything() {
        let mut store = MockDlpStorePort::new();
        store
            .expect_get_policy()
            .returning(|| Err(DomainError::internal_error("Dlp", "database down")));
        let svc = service(store, true);
        let id = Uuid::from_u128(1);
        tenant_context::scope(tenant(), async {
            assert!(svc.active().await);
            assert!(
                svc.files_allowed_out(EgressAudience::PublicLink, VISITOR, &[id])
                    .await
                    .is_empty()
            );
            let err = svc
                .require_file_out(EgressAudience::PublicLink, VISITOR, id)
                .await
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::DataProtectionBlocked);
        })
        .await;
    }

    /// A policy left on while the server lost the means to check content
    /// (content search turned off) refuses: no verdict could be trusted.
    #[tokio::test]
    async fn on_without_a_content_checker_refuses() {
        let svc = service(
            with_policy(Some(stored(true, UnreadablePolicy::Block))),
            false,
        );
        let id = Uuid::from_u128(1);
        tenant_context::scope(tenant(), async {
            let err = svc
                .require_file_out(EgressAudience::ExternalUser, VISITOR, id)
                .await
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::DataProtectionBlocked);
        })
        .await;
    }

    /// Each file is decided on its own facts: clean goes out; a blocking
    /// rule match, a missing verdict and an unreadable content (default
    /// "block") stay in; an id that is no live file is not "allowed".
    #[tokio::test]
    async fn each_file_is_decided_on_its_own_facts() {
        let clean = Uuid::from_u128(1);
        let card = Uuid::from_u128(2);
        let unscanned = Uuid::from_u128(3);
        let unreadable = Uuid::from_u128(4);
        let gone = Uuid::from_u128(5);
        let mut store = with_policy(Some(stored(true, UnreadablePolicy::Block)));
        store.expect_file_facts().returning(move |_| {
            Ok(HashMap::from([
                (clean, facts(Some(ContentStatus::Clean), None)),
                (
                    card,
                    facts(Some(ContentStatus::Matched), Some("confidential")),
                ),
                (unscanned, facts(None, None)),
                (unreadable, facts(Some(ContentStatus::Unreadable), None)),
            ]))
        });
        let svc = service(store, true);
        tenant_context::scope(tenant(), async {
            let out = svc
                .files_allowed_out(
                    EgressAudience::PublicLink,
                    VISITOR,
                    &[clean, card, unscanned, unreadable, gone],
                )
                .await;
            assert_eq!(out, HashSet::from([clean]));
        })
        .await;
    }

    /// With the organization's switch at "allow", content the rules cannot
    /// read may go out; a rule match still may not.
    #[tokio::test]
    async fn unreadable_content_goes_out_when_the_organization_allows_it() {
        let card = Uuid::from_u128(2);
        let unreadable = Uuid::from_u128(4);
        let mut store = with_policy(Some(stored(true, UnreadablePolicy::Allow)));
        store.expect_file_facts().returning(move |_| {
            Ok(HashMap::from([
                (
                    card,
                    facts(Some(ContentStatus::Matched), Some("confidential")),
                ),
                (unreadable, facts(Some(ContentStatus::Unreadable), None)),
            ]))
        });
        let svc = service(store, true);
        tenant_context::scope(tenant(), async {
            let out = svc
                .files_allowed_out(EgressAudience::ExternalUser, VISITOR, &[card, unreadable])
                .await;
            assert_eq!(out, HashSet::from([unreadable]));
        })
        .await;
    }

    /// The folder walk is given the policy in force and its version; the
    /// first file it keeps in blocks the whole folder.
    #[tokio::test]
    async fn a_folder_is_refused_by_the_first_file_that_must_stay_in() {
        let folder = Uuid::from_u128(9);
        let card = Uuid::from_u128(2);
        let mut store = with_policy(Some(stored(true, UnreadablePolicy::Block)));
        store
            .expect_first_refused_in_subtree()
            .withf(|_, policy, version| *version == VERSION && policy.labels.len() == 2)
            .returning(move |_, policy, version| {
                let files = [
                    (Uuid::from_u128(1), facts(Some(ContentStatus::Clean), None)),
                    (
                        card,
                        facts(Some(ContentStatus::Matched), Some("confidential")),
                    ),
                ];
                Ok(files
                    .iter()
                    .find_map(|(id, f)| decide_egress(policy, version, f).err().map(|r| (*id, r))))
            });
        let svc = service(store, true);
        tenant_context::scope(tenant(), async {
            let err = svc
                .require_subtree_out(EgressAudience::PublicLink, VISITOR, folder)
                .await
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::DataProtectionBlocked);
            assert_eq!(err.entity_type, "Folder");
        })
        .await;
    }

    /// Earlier versions carry no verdict: refused outside while DLP is on.
    #[tokio::test]
    async fn earlier_versions_stay_in_while_the_policy_is_on() {
        let svc = service(
            with_policy(Some(stored(true, UnreadablePolicy::Allow))),
            true,
        );
        tenant_context::scope(tenant(), async {
            let err = svc
                .require_version_out(EgressAudience::ExternalUser, VISITOR, Uuid::from_u128(1))
                .await
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::DataProtectionBlocked);
        })
        .await;
    }

    /// The policy is cached per tenant: one store read per tenant, and one
    /// tenant's policy never answers for another (the mock allows exactly
    /// two reads).
    #[tokio::test]
    async fn the_policy_cache_is_keyed_by_tenant() {
        let mut store = MockDlpStorePort::new();
        store
            .expect_get_policy()
            .times(2)
            .returning(|| Ok(Some(stored(true, UnreadablePolicy::Block))));
        let svc = service(store, true);
        for n in [1u128, 2, 1, 2, 1] {
            let on = tenant_context::scope(TenantId(Uuid::from_u128(n)), svc.active()).await;
            assert!(on);
        }
    }

    #[test]
    fn a_policy_change_is_refused_for_the_right_reason() {
        let doc = document(UnreadablePolicy::Block);

        // Turning it on where no content is checked.
        let r = policy_change_refusal(true, &doc, false, None).unwrap();
        assert_eq!((r.reason, r.kind), ("unavailable", ErrorKind::Conflict));
        // ...but storing it off there is fine (prepare, then turn search on).
        assert!(policy_change_refusal(false, &doc, false, None).is_none());

        // A rule naming a label the policy does not have.
        let mut bad = doc.clone();
        bad.rules[0].label = "secret".into();
        let r = policy_change_refusal(false, &bad, true, None).unwrap();
        assert_eq!((r.reason, r.kind), ("invalid", ErrorKind::InvalidInput));

        // Removing a label people put on files.
        let mut fewer = doc.clone();
        fewer.labels.retain(|l| l.key != "internal");
        let in_use = HashMap::from([("internal".to_string(), 3_i64)]);
        let r = policy_change_refusal(true, &fewer, true, Some(&in_use)).unwrap();
        assert_eq!((r.reason, r.kind), ("label_in_use", ErrorKind::Conflict));
        assert!(r.message.contains("'internal'") && r.message.contains('3'));
        // Keeping it is fine, and so is removing one nobody uses.
        assert!(policy_change_refusal(true, &doc, true, Some(&in_use)).is_none());
        let unused = HashMap::from([("internal".to_string(), 0_i64)]);
        assert!(policy_change_refusal(true, &fewer, true, Some(&unused)).is_none());
    }

    #[test]
    fn lowering_a_label_is_told_apart_from_raising_it() {
        let doc = document(UnreadablePolicy::Block);
        let manual = |k: &str| ManualLabel {
            label: k.into(),
            reviewed_blob_hash: None,
        };
        // Raising, or setting one where there was none: edit rights do.
        assert!(!lowers_label(&doc, None, Some("confidential")));
        assert!(!lowers_label(
            &doc,
            Some(&manual("internal")),
            Some("confidential")
        ));
        assert!(!lowers_label(
            &doc,
            Some(&manual("internal")),
            Some("internal")
        ));
        // Removing or downgrading: needs manage rights.
        assert!(lowers_label(&doc, Some(&manual("confidential")), None));
        assert!(lowers_label(
            &doc,
            Some(&manual("confidential")),
            Some("internal")
        ));
    }
}
