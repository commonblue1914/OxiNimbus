//! Organizational units and delegated administration (M4).
//!
//! A tenant's people can be arranged in a tree of organizational units. A
//! unit administrator manages the people, groups and sub-units of their
//! unit and of every unit below it — and nothing else. The tenant's own
//! administrators (role `admin` or `owner`) manage every unit.
//!
//! This service is where every one of those decisions is made (the grant
//! layer): handlers authenticate the caller and pass `caller_id`; the
//! service works out the caller's authority from the database on every
//! call — no cache, so removing an assignment takes effect on the next
//! request — and refuses with an `audit` line otherwise. The rules
//! themselves are pure functions in `org_unit_rules`, tested without a
//! database.
//!
//! Administration is separate from file access: nothing here grants
//! anyone a file. A unit administrator who deactivates someone must name
//! a successor other than themselves, and a person a unit administrator
//! creates has no administrator-chosen password at all: they sign in from
//! an emailed invitation and set their own. Such an account also waits for
//! an organization administrator's confirmation before a unit administrator
//! can give it any standing that carries file access
//! ([`OrgUnitService::require_confirmed`]).
//!
//! Design: `docs/architecture/delegated-administration.md`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use uuid::Uuid;

use crate::application::dtos::org_unit_dto::{
    AccountInvitationDto, CreateOrgUnitDto, CreateOrgUnitUserDto, CreatedOrgUnitUserDto,
    ListOrgUnitUsersQuery, OrgAccessDto, OrgUnitAdminDto, OrgUnitDto, OrgUnitTreeDto,
    OrgUnitUserDto, OrgUnitUserPageDto, UpdateOrgUnitDto,
};
use crate::application::dtos::settings_dto::AdminCreateUserDto;
use crate::application::ports::org_unit_ports::{
    MAX_UNIT_DEPTH, MoveRefusal, OrgUnitRepository, StoredOrgUnit, UnitPatch, UnitUserRow,
    UserPlacement, UserScope,
};
use crate::application::services::auth_application_service::AuthApplicationService;
use crate::application::services::magic_link_invite_service::MagicLinkInviteService;
use crate::application::services::org_unit_rules::{
    UserRefusal, check_delegated_quota, decide_user_action, effective_limits, is_strictly_below,
    is_within, validate_unit_description, validate_unit_name,
};
use crate::application::services::subject_group_service::SubjectGroupService;
use crate::common::errors::{DomainError, ErrorKind};
use crate::domain::entities::subject_group::{GroupMember, INTERNAL_GROUP_ID, SubjectGroup};
use crate::domain::entities::user::UserRole;

/// Proof that `OrgUnitService` checked a unit administrator's authority
/// over one person. The fields are private, so only this module can make
/// one; `AuthApplicationService`'s `*_delegated` methods take it instead
/// of running their rank gate, which a unit administrator (a plain user)
/// never passes.
#[derive(Debug)]
pub struct DelegatedUserGrant {
    caller_id: Uuid,
    target_id: Uuid,
}

impl DelegatedUserGrant {
    pub fn caller_id(&self) -> Uuid {
        self.caller_id
    }

    pub fn target_id(&self) -> Uuid {
        self.target_id
    }
}

/// Proof that `OrgUnitService` checked a unit administrator may create a
/// person in `unit_id`. Only this module can make one.
#[derive(Debug)]
pub struct DelegatedCreateGrant {
    caller_id: Uuid,
    unit_id: Uuid,
}

impl DelegatedCreateGrant {
    pub fn caller_id(&self) -> Uuid {
        self.caller_id
    }

    pub fn unit_id(&self) -> Uuid {
        self.unit_id
    }
}

/// What a caller may administer, worked out per request.
#[derive(Debug, Clone)]
enum Authority {
    /// A tenant administrator or the owner: every unit, and the people in
    /// none.
    Tenant { caller_id: Uuid },
    /// A unit administrator: the units they are assigned to (`roots`)
    /// and everything below them.
    Unit {
        caller_id: Uuid,
        roots: HashSet<Uuid>,
    },
}

impl Authority {
    fn caller_id(&self) -> Uuid {
        match self {
            Authority::Tenant { caller_id } | Authority::Unit { caller_id, .. } => *caller_id,
        }
    }

    /// The `acting_as` field of every audit line.
    fn acting_as(&self) -> &'static str {
        match self {
            Authority::Tenant { .. } => "tenant_admin",
            Authority::Unit { .. } => "unit_admin",
        }
    }

    fn is_tenant(&self) -> bool {
        matches!(self, Authority::Tenant { .. })
    }

    /// The unit with this path (self first) is within reach.
    fn reaches(&self, path: &[Uuid]) -> bool {
        match self {
            Authority::Tenant { .. } => true,
            Authority::Unit { roots, .. } => is_within(path, roots),
        }
    }

    /// The unit with this path is managed from above: by a tenant
    /// administrator, or by an administrator of one of its ancestors.
    fn manages_from_above(&self, path: &[Uuid]) -> bool {
        match self {
            Authority::Tenant { .. } => true,
            Authority::Unit { roots, .. } => is_strictly_below(path, roots),
        }
    }
}

/// Which door a request came through. Group management already had an
/// admin gate with its own audit event (`authz.admin_denied`); a caller
/// who administers nothing keeps getting that event there, so log
/// aggregators keyed on it see no change.
#[derive(Debug, Clone, Copy)]
enum Door {
    OrgUnits,
    Groups,
}

/// A group as the management screens show it.
#[derive(Debug, Clone)]
pub struct ManagedGroup {
    pub group: SubjectGroup,
    pub member_count: i64,
    /// The unit the group belongs to; `None` for a tenant-wide group.
    pub org_unit_id: Option<Uuid>,
    /// May the caller rename it, delete it and change its members?
    pub can_manage: bool,
}

const DEFAULT_PAGE: i64 = 50;
const MAX_PAGE: i64 = 200;

pub struct OrgUnitService {
    repo: Arc<dyn OrgUnitRepository>,
    auth: Arc<AuthApplicationService>,
    groups: Arc<SubjectGroupService>,
    /// `None` on a server that sends no email.
    invites: Option<Arc<MagicLinkInviteService>>,
}

impl OrgUnitService {
    pub fn new(
        repo: Arc<dyn OrgUnitRepository>,
        auth: Arc<AuthApplicationService>,
        groups: Arc<SubjectGroupService>,
        invites: Option<Arc<MagicLinkInviteService>>,
    ) -> Self {
        Self {
            repo,
            auth,
            groups,
            invites,
        }
    }

    // ── Authority ──────────────────────────────────────────────────────

    /// The caller's authority, or a refusal (with its audit line) when
    /// they administer nothing.
    async fn authority(
        &self,
        caller_id: Uuid,
        door: Door,
        action: &'static str,
    ) -> Result<Authority, DomainError> {
        let flags = self.auth.get_user_flags(caller_id).await?;
        let reason = if !flags.active {
            "inactive_caller"
        } else if flags.is_external {
            "external_caller"
        } else if flags.role.at_least(UserRole::Admin) {
            return Ok(Authority::Tenant { caller_id });
        } else {
            let roots = self.repo.admin_assignments(caller_id).await?;
            if !roots.is_empty() {
                return Ok(Authority::Unit {
                    caller_id,
                    roots: roots.into_iter().collect(),
                });
            }
            "not_unit_admin"
        };
        match door {
            Door::OrgUnits => tracing::info!(
                target: "audit",
                event = "org_unit.denied",
                reason,
                action,
                caller_id = %caller_id,
                "👮🏻‍♂️ organization administration refused: the caller administers no unit",
            ),
            Door::Groups => tracing::info!(
                target: "audit",
                event = "authz.admin_denied",
                reason = "not_admin",
                detail = reason,
                action,
                caller_id = %caller_id,
                "👮🏻‍♂️ group administration refused: the caller is neither an admin nor a unit admin",
            ),
        }
        Err(DomainError::new(
            ErrorKind::AccessDenied,
            "OrgUnit",
            "Admin access required",
        ))
    }

    /// Refuse, with the audit line every refusal writes. `hide` answers
    /// "not found", so a unit administrator learns nothing about what lies
    /// outside their reach.
    fn refuse(
        a: &Authority,
        action: &'static str,
        reason: &'static str,
        target_id: Option<Uuid>,
        kind: ErrorKind,
        message: &str,
    ) -> DomainError {
        tracing::info!(
            target: "audit",
            event = "org_unit.denied",
            reason,
            action,
            caller_id = %a.caller_id(),
            acting_as = a.acting_as(),
            target_id = %target_id.map(|t| t.to_string()).unwrap_or_default(),
            "👮🏻‍♂️ organization administration refused: {action} ({reason})",
        );
        DomainError::new(kind, "OrgUnit", message)
    }

    fn not_found(what: &'static str) -> DomainError {
        DomainError::new(ErrorKind::NotFound, what, format!("{what} not found"))
    }

    /// The path (self first) of a unit the caller may see. Outside their
    /// reach reads exactly like a unit that does not exist.
    async fn reach_unit(
        &self,
        a: &Authority,
        unit_id: Uuid,
        action: &'static str,
    ) -> Result<Vec<Uuid>, DomainError> {
        let path = self.repo.paths(&[unit_id]).await?.remove(&unit_id);
        match path {
            Some(p) if a.reaches(&p) => Ok(p),
            Some(_) => Err(Self::refuse(
                a,
                action,
                "unit_outside_subtree",
                Some(unit_id),
                ErrorKind::NotFound,
                "Unit not found",
            )),
            None => Err(Self::not_found("Unit")),
        }
    }

    /// The path of a unit the caller manages from above: its cap, its
    /// administrators, moving it and deleting it are decided one level up.
    async fn manage_unit_from_above(
        &self,
        a: &Authority,
        unit_id: Uuid,
        action: &'static str,
    ) -> Result<Vec<Uuid>, DomainError> {
        let path = self.reach_unit(a, unit_id, action).await?;
        if !a.manages_from_above(&path) {
            return Err(Self::refuse(
                a,
                action,
                "own_unit_managed_from_above",
                Some(unit_id),
                ErrorKind::AccessDenied,
                "Only an administrator above this unit can do that.",
            ));
        }
        Ok(path)
    }

    /// The placement of a person a unit administrator wants to act on, or
    /// the refusal `decide_user_action` gives. Tenant administrators get
    /// the placement unchecked (their own gates run in
    /// `AuthApplicationService`).
    async fn reach_user(
        &self,
        a: &Authority,
        target_id: Uuid,
        action: &'static str,
    ) -> Result<UserPlacement, DomainError> {
        let placement = self.repo.placement(target_id).await?;
        match a {
            Authority::Tenant { .. } => placement.ok_or_else(|| Self::not_found("User")),
            Authority::Unit { caller_id, roots } => {
                let refusal = match &placement {
                    None => Some(UserRefusal::OutsideSubtree),
                    Some(p) => decide_user_action(*caller_id, roots, target_id, p).err(),
                };
                match (refusal, placement) {
                    (None, Some(p)) => Ok(p),
                    (Some(r), _) => {
                        let (kind, message) = if r.hides_target() {
                            (ErrorKind::NotFound, "User not found")
                        } else {
                            (ErrorKind::AccessDenied, user_refusal_message(r))
                        };
                        Err(Self::refuse(
                            a,
                            action,
                            r.reason(),
                            Some(target_id),
                            kind,
                            message,
                        ))
                    }
                    (None, None) => Err(Self::not_found("User")),
                }
            }
        }
    }

    /// Refuse a unit administrator who wants to give an unconfirmed
    /// account standing that carries access to other people's files: group
    /// membership, custody of a switched-off account, or a unit to
    /// administer. A unit administrator vouches for nobody: an account one
    /// of them created waits until an organization administrator has
    /// confirmed it. Any new delegated action of that kind must call this.
    fn require_confirmed(
        a: &Authority,
        target_id: Uuid,
        target: &UserPlacement,
        action: &'static str,
    ) -> Result<(), DomainError> {
        if a.is_tenant() || !target.awaiting_confirmation {
            return Ok(());
        }
        Err(Self::refuse(
            a,
            action,
            "target_not_confirmed",
            Some(target_id),
            ErrorKind::AccessDenied,
            "An organization administrator has to confirm this account first.",
        ))
    }

    fn grant(a: &Authority, target_id: Uuid) -> DelegatedUserGrant {
        DelegatedUserGrant {
            caller_id: a.caller_id(),
            target_id,
        }
    }

    // ── Units ──────────────────────────────────────────────────────────

    /// What the caller may administer. Never refuses: the web app asks on
    /// every page load to decide whether to offer the organization page.
    pub async fn access(&self, caller_id: Uuid) -> Result<OrgAccessDto, DomainError> {
        let flags = self.auth.get_user_flags(caller_id).await?;
        if flags.is_external || !flags.active {
            return Ok(OrgAccessDto {
                is_tenant_admin: false,
                can_manage: false,
                administers: Vec::new(),
            });
        }
        let administers = self.repo.admin_assignments(caller_id).await?;
        let is_tenant_admin = flags.role.at_least(UserRole::Admin);
        Ok(OrgAccessDto {
            is_tenant_admin,
            can_manage: is_tenant_admin || !administers.is_empty(),
            administers,
        })
    }

    /// Every unit the caller may administer, with inherited limits.
    pub async fn tree(&self, caller_id: Uuid) -> Result<OrgUnitTreeDto, DomainError> {
        let a = self
            .authority(caller_id, Door::OrgUnits, "list_units")
            .await?;
        let assigned: HashSet<Uuid> = match &a {
            Authority::Unit { roots, .. } => roots.clone(),
            Authority::Tenant { .. } => self
                .repo
                .admin_assignments(caller_id)
                .await?
                .into_iter()
                .collect(),
        };
        let units = match &a {
            Authority::Tenant { .. } => self.repo.list_units().await?,
            Authority::Unit { roots, .. } => {
                let roots: Vec<Uuid> = roots.iter().copied().collect();
                self.repo.list_subtrees(&roots).await?
            }
        };
        let visible: HashSet<Uuid> = units.iter().map(|u| u.id).collect();

        // Limits are inherited from ABOVE the caller's reach too, so the
        // units above a unit administrator's roots join the lookup (and
        // only the lookup: they are not shown).
        let mut by_id: HashMap<Uuid, StoredOrgUnit> =
            units.iter().map(|u| (u.id, u.clone())).collect();
        if let Authority::Unit { roots, .. } = &a {
            for root in roots {
                for u in self.repo.path_units(*root).await? {
                    by_id.entry(u.id).or_insert(u);
                }
            }
        }

        let mut out: Vec<OrgUnitDto> = units
            .into_iter()
            .map(|unit| {
                let path_units = walk_up(&by_id, unit.id);
                let path: Vec<Uuid> = path_units.iter().map(|u| u.id).collect();
                let limits = effective_limits(&path_units);
                let visible_parent = unit.parent_id.filter(|p| visible.contains(p));
                let administered_by_you = assigned.contains(&unit.id);
                let from_above = a.manages_from_above(&path);
                OrgUnitDto::build(
                    unit,
                    visible_parent,
                    limits,
                    administered_by_you,
                    from_above,
                )
            })
            .collect();
        out.sort_by_key(|u| u.name.to_lowercase());

        let unassigned_user_count = if a.is_tenant() {
            let (_, total) = self
                .repo
                .list_users(&UserScope::Unassigned, None, 1, 0)
                .await?;
            Some(total)
        } else {
            None
        };

        Ok(OrgUnitTreeDto {
            is_tenant_admin: a.is_tenant(),
            units: out,
            unassigned_user_count,
        })
    }

    /// One unit as the caller sees it.
    async fn unit_dto(&self, a: &Authority, unit_id: Uuid) -> Result<OrgUnitDto, DomainError> {
        let path_units = self.repo.path_units(unit_id).await?;
        let Some(unit) = path_units.first().cloned() else {
            return Err(Self::not_found("Unit"));
        };
        let path: Vec<Uuid> = path_units.iter().map(|u| u.id).collect();
        let limits = effective_limits(&path_units);
        // The parent is shown only when the caller can see it too.
        let visible_parent = unit.parent_id.filter(|_| a.reaches(&path[1..]));
        let administered_by_you = self
            .repo
            .admin_assignments(a.caller_id())
            .await?
            .contains(&unit_id);
        let from_above = a.manages_from_above(&path);
        Ok(OrgUnitDto::build(
            unit,
            visible_parent,
            limits,
            administered_by_you,
            from_above,
        ))
    }

    pub async fn get_unit(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
    ) -> Result<OrgUnitDto, DomainError> {
        let a = self
            .authority(caller_id, Door::OrgUnits, "get_unit")
            .await?;
        self.reach_unit(&a, unit_id, "get_unit").await?;
        self.unit_dto(&a, unit_id).await
    }

    pub async fn create_unit(
        &self,
        caller_id: Uuid,
        dto: CreateOrgUnitDto,
    ) -> Result<OrgUnitDto, DomainError> {
        const ACTION: &str = "create_unit";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        let name = validate_unit_name(&dto.name).map_err(DomainError::validation_error)?;
        let description = validate_unit_description(dto.description.as_deref())
            .map_err(DomainError::validation_error)?;
        match dto.parent_id {
            None if !a.is_tenant() => {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "top_level_unit_tenant_admin_only",
                    None,
                    ErrorKind::AccessDenied,
                    "Only an organization administrator can create a top-level unit.",
                ));
            }
            None => {}
            Some(parent) => {
                self.reach_unit(&a, parent, ACTION).await?;
            }
        }
        let created = self
            .repo
            .create_unit(dto.parent_id, &name, description, caller_id)
            .await?;
        tracing::info!(
            target: "audit",
            event = "org_unit.created",
            unit_id = %created.id,
            parent_id = %dto.parent_id.map(|p| p.to_string()).unwrap_or_default(),
            name = %created.name,
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        self.unit_dto(&a, created.id).await
    }

    pub async fn update_unit(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
        dto: UpdateOrgUnitDto,
    ) -> Result<OrgUnitDto, DomainError> {
        const ACTION: &str = "update_unit";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        let path = self.reach_unit(&a, unit_id, ACTION).await?;

        let mut patch = UnitPatch::default();
        if let Some(name) = &dto.name {
            patch.name = Some(validate_unit_name(name).map_err(DomainError::validation_error)?);
        }
        if let Some(description) = &dto.description {
            patch.description = Some(
                validate_unit_description(description.as_deref())
                    .map_err(DomainError::validation_error)?,
            );
        }
        for value in [dto.default_quota_bytes, dto.max_quota_bytes]
            .into_iter()
            .flatten()
            .flatten()
        {
            if value <= 0 {
                return Err(DomainError::validation_error(
                    "A storage limit must be more than zero bytes; clear it to inherit instead.",
                ));
            }
        }

        // The cap is the unit's limit, so it is set from above; a unit's
        // own administrators live within it.
        if dto.max_quota_bytes.is_some() && !a.manages_from_above(&path) {
            return Err(Self::refuse(
                &a,
                ACTION,
                "cap_set_from_above_only",
                Some(unit_id),
                ErrorKind::AccessDenied,
                "Only an administrator above this unit can change its storage cap.",
            ));
        }

        let path_units = self.repo.path_units(unit_id).await?;
        let Some(current) = path_units.first() else {
            return Err(Self::not_found("Unit"));
        };
        let parent_cap = effective_limits(&path_units[1..]).max_quota_bytes;
        if let (Authority::Unit { .. }, Some(Some(cap)), Some(parent_cap)) =
            (&a, dto.max_quota_bytes, parent_cap)
            && cap > parent_cap
        {
            return Err(Self::refuse(
                &a,
                ACTION,
                "cap_above_parent_cap",
                Some(unit_id),
                ErrorKind::InvalidInput,
                "The cap can't be more than the cap in force above this unit.",
            ));
        }
        let own_cap = dto.max_quota_bytes.unwrap_or(current.max_quota_bytes);
        let new_cap = match (own_cap, parent_cap) {
            (Some(o), Some(p)) => Some(o.min(p)),
            (o, p) => o.or(p),
        };
        if let (Some(Some(default)), Some(cap)) = (dto.default_quota_bytes, new_cap)
            && default > cap
        {
            return Err(DomainError::validation_error(
                "The default storage can't be more than the cap in force for this unit.",
            ));
        }
        patch.default_quota_bytes = dto.default_quota_bytes;
        patch.max_quota_bytes = dto.max_quota_bytes;

        if !patch.is_empty() {
            self.repo.update_unit(unit_id, &patch).await?;
            tracing::info!(
                target: "audit",
                event = "org_unit.updated",
                unit_id = %unit_id,
                renamed = patch.name.is_some(),
                description_changed = patch.description.is_some(),
                default_quota_bytes = ?patch.default_quota_bytes,
                max_quota_bytes = ?patch.max_quota_bytes,
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        self.unit_dto(&a, unit_id).await
    }

    pub async fn move_unit(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
        new_parent: Option<Uuid>,
    ) -> Result<OrgUnitDto, DomainError> {
        const ACTION: &str = "move_unit";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.manage_unit_from_above(&a, unit_id, ACTION).await?;
        match new_parent {
            None if !a.is_tenant() => {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "top_level_unit_tenant_admin_only",
                    Some(unit_id),
                    ErrorKind::AccessDenied,
                    "Only an organization administrator can make a unit top-level.",
                ));
            }
            None => {}
            Some(parent) => {
                self.reach_unit(&a, parent, ACTION).await?;
            }
        }
        let old_parent = match self.repo.move_unit(unit_id, new_parent).await? {
            Ok(old) => old,
            Err(MoveRefusal::Cycle) => {
                return Err(DomainError::validation_error(
                    "A unit can't move into itself or into a unit below it.",
                ));
            }
            Err(MoveRefusal::TooDeep) => {
                return Err(DomainError::validation_error(format!(
                    "Units can be nested at most {MAX_UNIT_DEPTH} levels deep."
                )));
            }
            Err(MoveRefusal::NameTaken) => {
                return Err(DomainError::new(
                    ErrorKind::AlreadyExists,
                    "Unit",
                    "A unit with this name already exists there.",
                ));
            }
        };
        tracing::info!(
            target: "audit",
            event = "org_unit.moved",
            unit_id = %unit_id,
            from_parent = %old_parent.map(|p| p.to_string()).unwrap_or_default(),
            to_parent = %new_parent.map(|p| p.to_string()).unwrap_or_default(),
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        self.unit_dto(&a, unit_id).await
    }

    pub async fn delete_unit(&self, caller_id: Uuid, unit_id: Uuid) -> Result<(), DomainError> {
        const ACTION: &str = "delete_unit";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.manage_unit_from_above(&a, unit_id, ACTION).await?;
        let admins_removed = self.repo.delete_unit(unit_id).await?;
        tracing::info!(
            target: "audit",
            event = "org_unit.deleted",
            unit_id = %unit_id,
            admins_removed = admins_removed.len(),
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        Ok(())
    }

    // ── Unit administrators ────────────────────────────────────────────

    pub async fn list_admins(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
    ) -> Result<Vec<OrgUnitAdminDto>, DomainError> {
        let a = self
            .authority(caller_id, Door::OrgUnits, "list_admins")
            .await?;
        self.reach_unit(&a, unit_id, "list_admins").await?;
        Ok(self
            .repo
            .list_admins(unit_id)
            .await?
            .into_iter()
            .map(OrgUnitAdminDto::from)
            .collect())
    }

    /// Appoint an administrator. Decided one level up: a unit's own
    /// administrators cannot appoint peers, so nobody widens their own
    /// circle.
    pub async fn add_admin(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<OrgUnitAdminDto>, DomainError> {
        const ACTION: &str = "add_admin";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.manage_unit_from_above(&a, unit_id, ACTION).await?;
        let target = self.reach_user(&a, user_id, ACTION).await?;
        Self::require_confirmed(&a, user_id, &target, ACTION)?;
        // Externals are guests; they administer nothing. (A unit
        // administrator's `reach_user` already refused them.)
        if target.is_external {
            return Err(Self::refuse(
                &a,
                ACTION,
                "target_is_external",
                Some(user_id),
                ErrorKind::AccessDenied,
                "A guest account can't administer a unit.",
            ));
        }
        if self.repo.add_admin(unit_id, user_id, caller_id).await? {
            tracing::info!(
                target: "audit",
                event = "org_unit.admin_added",
                unit_id = %unit_id,
                user_id = %user_id,
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        self.list_admins(caller_id, unit_id).await
    }

    pub async fn remove_admin(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "remove_admin";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.manage_unit_from_above(&a, unit_id, ACTION).await?;
        if !self.repo.remove_admin(unit_id, user_id).await? {
            return Err(DomainError::new(
                ErrorKind::NotFound,
                "OrgUnitAdmin",
                "That person doesn't administer this unit.",
            ));
        }
        tracing::info!(
            target: "audit",
            event = "org_unit.admin_removed",
            unit_id = %unit_id,
            user_id = %user_id,
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        Ok(())
    }

    // ── People ─────────────────────────────────────────────────────────

    /// Units in the subtrees of `roots` (each root included).
    async fn subtree_ids(&self, roots: &[Uuid]) -> Result<Vec<Uuid>, DomainError> {
        Ok(self
            .repo
            .list_subtrees(roots)
            .await?
            .into_iter()
            .map(|u| u.id)
            .collect())
    }

    pub async fn list_users(
        &self,
        caller_id: Uuid,
        q: ListOrgUnitUsersQuery,
    ) -> Result<OrgUnitUserPageDto, DomainError> {
        const ACTION: &str = "list_users";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        let limit = q.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
        let offset = q.offset.unwrap_or(0).max(0);

        let scope = if q.unassigned {
            if !a.is_tenant() {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "unassigned_tenant_admin_only",
                    None,
                    ErrorKind::AccessDenied,
                    "Only an organization administrator can list people in no unit.",
                ));
            }
            UserScope::Unassigned
        } else if let Some(unit_id) = q.unit_id {
            self.reach_unit(&a, unit_id, ACTION).await?;
            if q.include_below {
                UserScope::Units(self.subtree_ids(&[unit_id]).await?)
            } else {
                UserScope::Units(vec![unit_id])
            }
        } else {
            match &a {
                Authority::Tenant { .. } => UserScope::All,
                Authority::Unit { roots, .. } => {
                    let roots: Vec<Uuid> = roots.iter().copied().collect();
                    UserScope::Units(self.subtree_ids(&roots).await?)
                }
            }
        };

        let query =
            q.q.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        let (rows, total) = self.repo.list_users(&scope, query, limit, offset).await?;
        let manageable = self.manageable_rows(&a, &rows).await?;
        let users = rows
            .into_iter()
            .map(|r| {
                let can = manageable.contains(&r.id);
                OrgUnitUserDto::build(r, can)
            })
            .collect();
        Ok(OrgUnitUserPageDto {
            users,
            total,
            limit,
            offset,
        })
    }

    /// Which of these people the caller may manage, in one round trip.
    async fn manageable_rows(
        &self,
        a: &Authority,
        rows: &[UnitUserRow],
    ) -> Result<HashSet<Uuid>, DomainError> {
        match a {
            Authority::Tenant { caller_id } => {
                let caller_role = self.auth.get_user_flags(*caller_id).await?.role;
                Ok(rows
                    .iter()
                    .filter(|r| r.id != *caller_id)
                    .filter(|r| {
                        UserRole::from_stored(&r.role)
                            .is_some_and(|target| caller_role.outranks(target))
                    })
                    .map(|r| r.id)
                    .collect())
            }
            Authority::Unit { caller_id, roots } => {
                let ids: Vec<Uuid> = rows
                    .iter()
                    .flat_map(|r| {
                        r.org_unit_id
                            .into_iter()
                            .chain(r.administers.iter().copied())
                    })
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                let paths = self.repo.paths(&ids).await?;
                Ok(rows
                    .iter()
                    .filter(|r| {
                        let placement = UserPlacement {
                            role: r.role.clone(),
                            is_external: r.is_external,
                            active: r.active,
                            unit_path: r.org_unit_id.and_then(|u| paths.get(&u).cloned()),
                            admin_paths: r
                                .administers
                                .iter()
                                .filter_map(|u| paths.get(u).cloned())
                                .collect(),
                            awaiting_confirmation: r.awaiting_confirmation,
                        };
                        decide_user_action(*caller_id, roots, r.id, &placement).is_ok()
                    })
                    .map(|r| r.id)
                    .collect())
            }
        }
    }

    /// A person as the organization page shows them, after an action the
    /// caller was allowed to take.
    async fn user_dto(&self, a: &Authority, user_id: Uuid) -> Result<OrgUnitUserDto, DomainError> {
        let row = self
            .repo
            .get_user_row(user_id)
            .await?
            .ok_or_else(|| Self::not_found("User"))?;
        let can = self
            .manageable_rows(a, std::slice::from_ref(&row))
            .await?
            .contains(&user_id);
        Ok(OrgUnitUserDto::build(row, can))
    }

    /// Create a regular account in a unit. A tenant administrator's
    /// creation goes through the admin panel's rank gate; a unit
    /// administrator's through a grant, which `AuthApplicationService`
    /// limits to regular internal accounts created with NO
    /// administrator-chosen password (`create_user_gated`, delegated
    /// gate). Such an account waits for confirmation
    /// ([`Self::require_confirmed`]), and its person is emailed a sign-in
    /// link.
    pub async fn create_user(
        &self,
        caller_id: Uuid,
        unit_id: Uuid,
        dto: CreateOrgUnitUserDto,
    ) -> Result<CreatedOrgUnitUserDto, DomainError> {
        const ACTION: &str = "create_user";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.reach_unit(&a, unit_id, ACTION).await?;
        let limits = effective_limits(&self.repo.path_units(unit_id).await?);

        let quota = match (&a, dto.quota_bytes) {
            (Authority::Tenant { .. }, explicit) => explicit.or(limits.default_quota_bytes),
            (Authority::Unit { .. }, Some(q)) => {
                check_delegated_quota(q, limits.max_quota_bytes).map_err(|r| {
                    Self::refuse(
                        &a,
                        ACTION,
                        r.reason(),
                        None,
                        ErrorKind::InvalidInput,
                        quota_refusal_message(r),
                    )
                })?;
                Some(q)
            }
            (Authority::Unit { .. }, None) => {
                Some(limits.default_quota_bytes.unwrap_or_else(|| {
                    clamp_to_cap(self.auth.default_user_quota(), limits.max_quota_bytes)
                }))
            }
        };
        let invite = !a.is_tenant() && !dto.sso_pending;
        let create = AdminCreateUserDto {
            username: dto.username,
            password: dto.password,
            sso_pending: dto.sso_pending,
            email: dto.email,
            role: None,
            quota_bytes: quota,
            active: Some(true),
            is_external: Some(false),
        };
        let created = match &a {
            Authority::Tenant { .. } => self.auth.admin_create_user(caller_id, create).await?,
            Authority::Unit { .. } => {
                let grant = DelegatedCreateGrant { caller_id, unit_id };
                self.auth.create_user_delegated(&grant, create).await?
            }
        };
        let user_id = Uuid::parse_str(&created.user.id).map_err(|e| {
            DomainError::internal_error("OrgUnit", format!("created user id unreadable: {e}"))
        })?;

        // Marked before it is placed: until it is in a unit, no unit
        // administrator can reach it, so a failure in between leaves
        // nothing open.
        let placed = async {
            if !a.is_tenant() {
                self.repo
                    .mark_awaiting_confirmation(user_id, caller_id)
                    .await?;
            }
            self.repo
                .set_user_unit(user_id, Some(unit_id), caller_id)
                .await
        }
        .await;
        if let Err(e) = placed {
            // The account exists but is in no unit, so a unit
            // administrator can no longer see it. Loud, for the operator
            // to place by hand.
            tracing::info!(
                target: "audit",
                event = "org_unit.user_placement_failed",
                reason = "store_error",
                user_id = %user_id,
                unit_id = %unit_id,
                caller_id = %caller_id,
                acting_as = a.acting_as(),
                error = %e,
                "👮🏻‍♂️ account created but not placed in its unit; an organization administrator must place it",
            );
            return Err(e);
        }
        tracing::info!(
            target: "audit",
            event = "org_unit.user_created",
            user_id = %user_id,
            unit_id = %unit_id,
            quota_bytes = ?quota,
            awaiting_confirmation = !a.is_tenant(),
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        let invitation = if invite {
            self.invite(caller_id, user_id).await
        } else {
            AccountInvitationDto::NotNeeded
        };
        Ok(CreatedOrgUnitUserDto {
            user: self.user_dto(&a, user_id).await?,
            invitation,
        })
    }

    /// Email a new account its sign-in link. Never fails the creation: the
    /// account exists by now, and the answer says what happened.
    async fn invite(&self, caller_id: Uuid, user_id: Uuid) -> AccountInvitationDto {
        let service = match &self.invites {
            Some(s) if self.auth.is_magic_link_login_allowed() => s,
            _ => {
                tracing::info!(
                    target: "audit",
                    event = "magic_link.invitation_suppressed",
                    reason = "sign_in_email_unavailable",
                    user_id = %user_id,
                    caller_id = %caller_id,
                    "📭 no account invitation: this server does not offer sign-in by email",
                );
                return AccountInvitationDto::Unavailable;
            }
        };
        match service.issue_account_invitation(user_id, caller_id).await {
            Ok(()) => AccountInvitationDto::Sent,
            Err(e) => {
                tracing::warn!(
                    target: "audit",
                    event = "magic_link.invitation_failed",
                    user_id = %user_id,
                    caller_id = %caller_id,
                    error = %e,
                    "📭 account created, but its invitation email could not be sent",
                );
                AccountInvitationDto::Failed
            }
        }
    }

    /// Confirm an account a unit administrator created: the person and the
    /// address are who they should be. Organization administrators only,
    /// for the reason [`Self::require_confirmed`] gives. Confirming twice
    /// changes nothing.
    pub async fn confirm_user(
        &self,
        caller_id: Uuid,
        user_id: Uuid,
    ) -> Result<OrgUnitUserDto, DomainError> {
        const ACTION: &str = "confirm_user";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.reach_user(&a, user_id, ACTION).await?;
        if !a.is_tenant() {
            return Err(Self::refuse(
                &a,
                ACTION,
                "confirm_tenant_admin_only",
                Some(user_id),
                ErrorKind::AccessDenied,
                "Only an organization administrator can confirm an account.",
            ));
        }
        if self.repo.confirm_user(user_id).await? {
            tracing::info!(
                target: "audit",
                event = "org_unit.user_confirmed",
                user_id = %user_id,
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        self.user_dto(&a, user_id).await
    }

    /// Put a person in a unit (`None`: in no unit, tenant administrators
    /// only). A unit administrator moves people only between units they
    /// manage, so nobody leaves or enters their reach through them.
    pub async fn move_user(
        &self,
        caller_id: Uuid,
        user_id: Uuid,
        unit_id: Option<Uuid>,
    ) -> Result<OrgUnitUserDto, DomainError> {
        const ACTION: &str = "move_user";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        self.reach_user(&a, user_id, ACTION).await?;
        match unit_id {
            None if !a.is_tenant() => {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "unassign_tenant_admin_only",
                    Some(user_id),
                    ErrorKind::AccessDenied,
                    "Only an organization administrator can take someone out of every unit.",
                ));
            }
            None => {}
            Some(unit) => {
                self.reach_unit(&a, unit, ACTION).await?;
            }
        }
        let from = self.repo.set_user_unit(user_id, unit_id, caller_id).await?;
        if from != unit_id {
            tracing::info!(
                target: "audit",
                event = "org_unit.user_moved",
                user_id = %user_id,
                from_unit = %from.map(|u| u.to_string()).unwrap_or_default(),
                to_unit = %unit_id.map(|u| u.to_string()).unwrap_or_default(),
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        self.user_dto(&a, user_id).await
    }

    /// Turn an account off or back on. A unit administrator must name who
    /// looks after the person's files while it is off — someone in their
    /// units other than themselves — and is never defaulted to custody.
    pub async fn set_user_active(
        &self,
        caller_id: Uuid,
        user_id: Uuid,
        active: bool,
        successor_id: Option<Uuid>,
    ) -> Result<OrgUnitUserDto, DomainError> {
        const ACTION: &str = "set_user_active";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        match &a {
            Authority::Tenant { .. } => {
                self.auth
                    .set_user_active_with_successor(caller_id, user_id, active, successor_id)
                    .await?;
            }
            Authority::Unit { roots, .. } => {
                self.reach_user(&a, user_id, ACTION).await?;
                if active && successor_id.is_some() {
                    return Err(DomainError::validation_error(
                        "successor_id applies only when deactivating a user",
                    ));
                }
                if !active {
                    let Some(successor) = successor_id else {
                        return Err(Self::refuse(
                            &a,
                            ACTION,
                            "successor_required",
                            Some(user_id),
                            ErrorKind::InvalidInput,
                            "Choose who looks after this person's files while the account is off.",
                        ));
                    };
                    if successor == caller_id {
                        return Err(Self::refuse(
                            &a,
                            ACTION,
                            "successor_is_caller",
                            Some(user_id),
                            ErrorKind::InvalidInput,
                            "Choose someone other than yourself to look after this person's files.",
                        ));
                    }
                    let reachable = self.repo.placement(successor).await?.filter(|p| {
                        p.unit_path
                            .as_ref()
                            .is_some_and(|path| is_within(path, roots))
                    });
                    let Some(placement) = reachable else {
                        return Err(Self::refuse(
                            &a,
                            ACTION,
                            "successor_outside_subtree",
                            Some(successor),
                            ErrorKind::NotFound,
                            "Successor not found",
                        ));
                    };
                    Self::require_confirmed(&a, successor, &placement, ACTION)?;
                }
                let grant = Self::grant(&a, user_id);
                self.auth
                    .set_user_active_delegated(&grant, active, successor_id)
                    .await?;
            }
        }
        tracing::info!(
            target: "audit",
            event = if active { "org_unit.user_reactivated" } else { "org_unit.user_deactivated" },
            user_id = %user_id,
            successor_id = %successor_id.map(|s| s.to_string()).unwrap_or_default(),
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        self.user_dto(&a, user_id).await
    }

    /// Set a person's storage. A unit administrator stays within the cap
    /// in force for the person's unit.
    pub async fn set_user_quota(
        &self,
        caller_id: Uuid,
        user_id: Uuid,
        quota_bytes: i64,
    ) -> Result<OrgUnitUserDto, DomainError> {
        const ACTION: &str = "set_user_quota";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        match &a {
            Authority::Tenant { .. } => {
                self.auth
                    .update_user_quota(caller_id, user_id, quota_bytes)
                    .await?;
            }
            Authority::Unit { .. } => {
                let placement = self.reach_user(&a, user_id, ACTION).await?;
                // `reach_user` admits only people placed within reach.
                let unit = placement
                    .unit_path
                    .as_ref()
                    .and_then(|p| p.first().copied())
                    .ok_or_else(|| Self::not_found("User"))?;
                let cap = effective_limits(&self.repo.path_units(unit).await?).max_quota_bytes;
                check_delegated_quota(quota_bytes, cap).map_err(|r| {
                    Self::refuse(
                        &a,
                        ACTION,
                        r.reason(),
                        Some(user_id),
                        ErrorKind::InvalidInput,
                        quota_refusal_message(r),
                    )
                })?;
                let grant = Self::grant(&a, user_id);
                self.auth
                    .update_user_quota_delegated(&grant, quota_bytes)
                    .await?;
            }
        }
        tracing::info!(
            target: "audit",
            event = "org_unit.user_quota_changed",
            user_id = %user_id,
            quota_bytes,
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        self.user_dto(&a, user_id).await
    }

    /// Sign a person out of every browser and device.
    pub async fn sign_out_user(&self, caller_id: Uuid, user_id: Uuid) -> Result<(), DomainError> {
        const ACTION: &str = "sign_out_user";
        let a = self.authority(caller_id, Door::OrgUnits, ACTION).await?;
        match &a {
            Authority::Tenant { .. } => {
                self.auth.admin_sign_out_user(caller_id, user_id).await?;
            }
            Authority::Unit { .. } => {
                self.reach_user(&a, user_id, ACTION).await?;
                let grant = Self::grant(&a, user_id);
                self.auth.sign_out_user_delegated(&grant).await?;
            }
        }
        tracing::info!(
            target: "audit",
            event = "org_unit.user_signed_out",
            user_id = %user_id,
            caller_id = %caller_id,
            acting_as = a.acting_as(),
        );
        Ok(())
    }

    // ── Groups ─────────────────────────────────────────────────────────

    /// The unit of a group the caller may manage. A unit administrator
    /// manages the groups attached to units within reach; a tenant-wide
    /// group, or one elsewhere, reads as not found.
    async fn reach_group(
        &self,
        a: &Authority,
        group_id: Uuid,
        action: &'static str,
    ) -> Result<Option<Uuid>, DomainError> {
        let unit = self.repo.unit_of_group(group_id).await?;
        if a.is_tenant() {
            return Ok(unit);
        }
        let path = match unit {
            Some(u) => self.repo.paths(&[u]).await?.remove(&u),
            None => None,
        };
        match path {
            Some(p) if a.reaches(&p) => Ok(unit),
            _ => Err(Self::refuse(
                a,
                action,
                "group_outside_subtree",
                Some(group_id),
                ErrorKind::NotFound,
                "Group not found",
            )),
        }
    }

    async fn managed_group(
        &self,
        group_id: Uuid,
        org_unit_id: Option<Uuid>,
    ) -> Result<ManagedGroup, DomainError> {
        let group = self.groups.get_by_id(group_id).await?;
        let member_count = self.groups.count_members(group_id).await?;
        Ok(ManagedGroup {
            group,
            member_count,
            org_unit_id,
            can_manage: true,
        })
    }

    /// One page of the groups the caller may manage, each with its unit.
    /// `unit` narrows it to the groups attached to that one unit, which
    /// must be within the caller's reach (404 otherwise).
    pub async fn list_groups(
        &self,
        caller_id: Uuid,
        limit: u32,
        offset: u32,
        name_query: Option<&str>,
        unit: Option<Uuid>,
    ) -> Result<(Vec<ManagedGroup>, u64), DomainError> {
        const ACTION: &str = "list_groups";
        let a = self.authority(caller_id, Door::Groups, ACTION).await?;
        let units = match (unit, &a) {
            (Some(unit_id), _) => {
                self.reach_unit(&a, unit_id, ACTION).await?;
                Some(vec![unit_id])
            }
            (None, Authority::Tenant { .. }) => None,
            (None, Authority::Unit { roots, .. }) => {
                let roots: Vec<Uuid> = roots.iter().copied().collect();
                Some(self.subtree_ids(&roots).await?)
            }
        };
        let (rows, total) = self
            .groups
            .list_page(limit, offset, name_query, units.as_deref())
            .await?;
        Ok((
            rows.into_iter()
                .map(|r| ManagedGroup {
                    group: r.group,
                    member_count: r.member_count,
                    org_unit_id: r.org_unit_id,
                    can_manage: true,
                })
                .collect(),
            total,
        ))
    }

    pub async fn get_group(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
    ) -> Result<ManagedGroup, DomainError> {
        let a = self.authority(caller_id, Door::Groups, "get_group").await?;
        let unit = self.reach_group(&a, group_id, "get_group").await?;
        self.managed_group(group_id, unit).await
    }

    /// Create a group. A unit administrator's group always belongs to a
    /// unit they manage; a tenant-wide group is a tenant decision.
    pub async fn create_group(
        &self,
        caller_id: Uuid,
        name: &str,
        description: Option<String>,
        org_unit_id: Option<Uuid>,
    ) -> Result<ManagedGroup, DomainError> {
        const ACTION: &str = "create_group";
        let a = self.authority(caller_id, Door::Groups, ACTION).await?;
        match org_unit_id {
            None if !a.is_tenant() => {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "tenant_wide_group_tenant_admin_only",
                    None,
                    ErrorKind::AccessDenied,
                    "Choose one of your units for the group.",
                ));
            }
            None => {}
            Some(unit) => {
                self.reach_unit(&a, unit, ACTION).await?;
            }
        }
        let group = self.groups.create(name, description, caller_id).await?;
        if let Some(unit) = org_unit_id {
            if let Err(e) = self
                .repo
                .set_group_unit(group.id, Some(unit), caller_id)
                .await
            {
                // Undo rather than leave a tenant-wide group behind that
                // a unit administrator could not see. A group created a
                // moment ago holds no grants, so the delete is clean.
                if let Err(undo) = self.groups.delete(group.id, caller_id).await {
                    tracing::warn!(
                        target: "oxicloud::org_units",
                        group_id = %group.id,
                        error = %undo,
                        "could not remove a group whose unit placement failed",
                    );
                }
                return Err(e);
            }
            tracing::info!(
                target: "audit",
                event = "org_unit.group_moved",
                group_id = %group.id,
                from_unit = "",
                to_unit = %unit,
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        Ok(ManagedGroup {
            group,
            member_count: 0,
            org_unit_id,
            can_manage: true,
        })
    }

    pub async fn rename_group(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
        new_name: Option<&str>,
    ) -> Result<ManagedGroup, DomainError> {
        let a = self
            .authority(caller_id, Door::Groups, "rename_group")
            .await?;
        let unit = self.reach_group(&a, group_id, "rename_group").await?;
        if let Some(name) = new_name {
            self.groups.rename(group_id, name, caller_id).await?;
        }
        self.managed_group(group_id, unit).await
    }

    pub async fn delete_group(&self, caller_id: Uuid, group_id: Uuid) -> Result<(), DomainError> {
        let a = self
            .authority(caller_id, Door::Groups, "delete_group")
            .await?;
        self.reach_group(&a, group_id, "delete_group").await?;
        self.groups.delete(group_id, caller_id).await
    }

    pub async fn list_group_members(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
    ) -> Result<Vec<GroupMember>, DomainError> {
        let a = self
            .authority(caller_id, Door::Groups, "list_group_members")
            .await?;
        self.reach_group(&a, group_id, "list_group_members").await?;
        self.groups.list_direct_members(group_id).await
    }

    pub async fn list_group_effective_members(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
    ) -> Result<Vec<Uuid>, DomainError> {
        let a = self
            .authority(caller_id, Door::Groups, "list_group_effective_members")
            .await?;
        self.reach_group(&a, group_id, "list_group_effective_members")
            .await?;
        self.groups.list_transitive_users(group_id).await
    }

    /// Add a member. A unit administrator adds only people they manage
    /// (never themselves: membership can carry file access) and groups
    /// they manage.
    pub async fn add_group_member(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
        member: GroupMember,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "add_group_member";
        let a = self.authority(caller_id, Door::Groups, ACTION).await?;
        self.reach_group(&a, group_id, ACTION).await?;
        match (&a, member) {
            (Authority::Unit { .. }, GroupMember::User(user_id)) => {
                let target = self.reach_user(&a, user_id, ACTION).await?;
                Self::require_confirmed(&a, user_id, &target, ACTION)?;
            }
            (Authority::Unit { .. }, GroupMember::Group(child)) => {
                self.reach_group(&a, child, ACTION).await?;
            }
            // The group service looks a user up itself (and answers "not
            // found" for one this tenant does not have); a nested group it
            // takes on trust, so look it up here. Without this an id from
            // another tenant fails on the foreign key — a 500, and a way
            // to tell that the id exists somewhere.
            (Authority::Tenant { .. }, GroupMember::Group(child)) => {
                self.groups.get_by_id(child).await?;
            }
            (Authority::Tenant { .. }, GroupMember::User(_)) => {}
        }
        self.groups.add_member(group_id, member, caller_id).await
    }

    /// Remove a member. A unit administrator may take themselves out, and
    /// anyone or any group they manage — not people or groups beyond
    /// their reach, whose access the removal would cut.
    pub async fn remove_group_member(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
        member: GroupMember,
    ) -> Result<(), DomainError> {
        const ACTION: &str = "remove_group_member";
        let a = self.authority(caller_id, Door::Groups, ACTION).await?;
        self.reach_group(&a, group_id, ACTION).await?;
        if !a.is_tenant() {
            match member {
                GroupMember::User(user_id) if user_id == caller_id => {}
                GroupMember::User(user_id) => {
                    self.reach_user(&a, user_id, ACTION).await?;
                }
                GroupMember::Group(child) => {
                    self.reach_group(&a, child, ACTION).await?;
                }
            }
        }
        self.groups.remove_member(group_id, member, caller_id).await
    }

    /// Attach a group to a unit (`None`: tenant-wide, tenant
    /// administrators only).
    pub async fn set_group_unit(
        &self,
        caller_id: Uuid,
        group_id: Uuid,
        org_unit_id: Option<Uuid>,
    ) -> Result<ManagedGroup, DomainError> {
        const ACTION: &str = "set_group_unit";
        let a = self.authority(caller_id, Door::Groups, ACTION).await?;
        self.reach_group(&a, group_id, ACTION).await?;
        let group = self.groups.get_by_id(group_id).await?;
        if group.is_virtual || group_id == INTERNAL_GROUP_ID {
            return Err(DomainError::validation_error(
                "A built-in group can't belong to a unit.",
            ));
        }
        match org_unit_id {
            None if !a.is_tenant() => {
                return Err(Self::refuse(
                    &a,
                    ACTION,
                    "tenant_wide_group_tenant_admin_only",
                    Some(group_id),
                    ErrorKind::AccessDenied,
                    "Only an organization administrator can make a group tenant-wide.",
                ));
            }
            None => {}
            Some(unit) => {
                self.reach_unit(&a, unit, ACTION).await?;
            }
        }
        let from = self
            .repo
            .set_group_unit(group_id, org_unit_id, caller_id)
            .await?;
        if from != org_unit_id {
            tracing::info!(
                target: "audit",
                event = "org_unit.group_moved",
                group_id = %group_id,
                from_unit = %from.map(|u| u.to_string()).unwrap_or_default(),
                to_unit = %org_unit_id.map(|u| u.to_string()).unwrap_or_default(),
                caller_id = %caller_id,
                acting_as = a.acting_as(),
            );
        }
        self.managed_group(group_id, org_unit_id).await
    }
}

/// A unit's path, self first, from a map of units. Stops at a unit the
/// map lacks, and never walks further than any tree can be deep.
fn walk_up(by_id: &HashMap<Uuid, StoredOrgUnit>, id: Uuid) -> Vec<StoredOrgUnit> {
    let mut out = Vec::new();
    let mut cur = Some(id);
    while let Some(c) = cur {
        if out.len() > MAX_UNIT_DEPTH * 2 {
            break;
        }
        match by_id.get(&c) {
            Some(u) => {
                cur = u.parent_id;
                out.push(u.clone());
            }
            None => break,
        }
    }
    out
}

/// The server default for a new account, lowered to a unit's cap. Zero is
/// "unlimited", which no cap admits.
fn clamp_to_cap(default: i64, cap: Option<i64>) -> i64 {
    match cap {
        Some(c) if default == 0 || default > c => c,
        _ => default,
    }
}

fn user_refusal_message(r: UserRefusal) -> &'static str {
    match r {
        UserRefusal::SelfTarget => "You can't manage your own account here.",
        UserRefusal::OutsideSubtree => "User not found",
        UserRefusal::TargetIsAdmin => {
            "Only another organization administrator can manage this account."
        }
        UserRefusal::TargetIsPeerAdmin => {
            "This person administers a unit you don't manage from above."
        }
        UserRefusal::TargetIsExternal => {
            "Guest accounts are managed by organization administrators."
        }
    }
}

fn quota_refusal_message(
    r: crate::application::services::org_unit_rules::QuotaRefusal,
) -> &'static str {
    use crate::application::services::org_unit_rules::QuotaRefusal;
    match r {
        QuotaRefusal::UnlimitedAboveCap => {
            "This unit has a storage cap, so storage can't be unlimited."
        }
        QuotaRefusal::AboveCap => "That's more storage than this unit's cap allows.",
        QuotaRefusal::Negative => "Storage can't be negative.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn unit(id: u128, parent: Option<u128>, max: Option<i64>) -> StoredOrgUnit {
        StoredOrgUnit {
            id: Uuid::from_u128(id),
            parent_id: parent.map(Uuid::from_u128),
            name: format!("u{id}"),
            description: None,
            default_quota_bytes: None,
            max_quota_bytes: max,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            user_count: 0,
            group_count: 0,
            admin_count: 0,
            child_count: 0,
        }
    }

    #[test]
    fn walk_up_follows_parents_to_the_top() {
        let map: HashMap<Uuid, StoredOrgUnit> = [unit(1, None, None), unit(2, Some(1), None)]
            .into_iter()
            .chain([unit(4, Some(2), None)])
            .map(|u| (u.id, u))
            .collect();
        let path: Vec<u128> = walk_up(&map, Uuid::from_u128(4))
            .iter()
            .map(|u| u.id.as_u128())
            .collect();
        assert_eq!(path, vec![4, 2, 1]);
    }

    /// A damaged tree (a loop the database should never hold) must not
    /// hang a listing.
    #[test]
    fn walk_up_stops_on_a_loop() {
        let map: HashMap<Uuid, StoredOrgUnit> = [unit(1, Some(2), None), unit(2, Some(1), None)]
            .into_iter()
            .map(|u| (u.id, u))
            .collect();
        assert!(walk_up(&map, Uuid::from_u128(1)).len() <= MAX_UNIT_DEPTH * 2 + 1);
    }

    #[test]
    fn server_default_is_lowered_to_the_cap() {
        assert_eq!(clamp_to_cap(0, Some(10)), 10, "unlimited is above any cap");
        assert_eq!(clamp_to_cap(20, Some(10)), 10);
        assert_eq!(clamp_to_cap(5, Some(10)), 5);
        assert_eq!(clamp_to_cap(0, None), 0);
    }

    /// REGRESSION (found in the 0.1.0 security review): an account a unit
    /// administrator created counted at once like one the organization
    /// knows. Group membership, custody and appointments all go through
    /// this check; `tests/api/org_units.hurl` § 6b pins each of the three
    /// doors calling it.
    #[test]
    fn only_an_organization_administrator_acts_on_an_unconfirmed_account() {
        let target = |awaiting_confirmation| UserPlacement {
            role: "user".to_string(),
            is_external: false,
            active: true,
            unit_path: Some(vec![Uuid::from_u128(1)]),
            admin_paths: Vec::new(),
            awaiting_confirmation,
        };
        let unit_admin = Authority::Unit {
            caller_id: Uuid::from_u128(9),
            roots: [Uuid::from_u128(1)].into_iter().collect(),
        };
        let tenant_admin = Authority::Tenant {
            caller_id: Uuid::from_u128(8),
        };
        let id = Uuid::from_u128(7);
        let check = |a: &Authority, waiting| {
            OrgUnitService::require_confirmed(a, id, &target(waiting), "test")
        };
        assert_eq!(
            check(&unit_admin, true).unwrap_err().kind,
            ErrorKind::AccessDenied
        );
        assert!(check(&unit_admin, false).is_ok());
        assert!(check(&tenant_admin, true).is_ok());
    }
}
