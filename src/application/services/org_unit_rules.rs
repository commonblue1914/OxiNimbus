//! The rules of delegated administration, as pure functions.
//!
//! Kept apart from `OrgUnitService` so every rule is tested without a
//! database: the service gathers facts (the caller's assignments, a
//! target's unit and the units it administers, each as a path to the top)
//! and asks these functions what follows. Design and the reasoning behind
//! each rule: `docs/architecture/delegated-administration.md`.
//!
//! Vocabulary:
//!
//! - a **path** is a unit followed by its parent, its parent's parent, …
//!   up to a top-level unit (self first);
//! - the caller's **roots** are the units they are assigned to;
//! - a unit is **within** the caller's reach when its path meets a root
//!   (the root itself counts);
//! - a unit is **strictly below** when a root appears in its path AFTER
//!   the unit itself — the caller administers one of its ancestors. A
//!   unit that is both a root and below another root is strictly below.

use std::collections::HashSet;

use uuid::Uuid;

use crate::application::ports::org_unit_ports::{StoredOrgUnit, UserPlacement};

/// Whether `path` (self first) lies within the caller's reach.
pub fn is_within(path: &[Uuid], roots: &HashSet<Uuid>) -> bool {
    path.iter().any(|u| roots.contains(u))
}

/// Whether `path` (self first) lies strictly below one of the caller's
/// roots: the caller administers an ancestor of the unit.
pub fn is_strictly_below(path: &[Uuid], roots: &HashSet<Uuid>) -> bool {
    path.iter().skip(1).any(|u| roots.contains(u))
}

/// Why a unit administrator may not act on a person. Each value is the
/// stable `reason` of the audit line the refusal writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRefusal {
    /// Acting on your own account through delegated administration —
    /// raising your own storage, moving yourself, turning yourself off.
    SelfTarget,
    /// The person is in no unit, or in a unit outside the caller's reach.
    /// Answered as "not found": the caller cannot see them at all.
    OutsideSubtree,
    /// A tenant administrator or the owner. Administration flows down,
    /// never up.
    TargetIsAdmin,
    /// The person administers a unit that is not strictly below the
    /// caller's — a peer (same unit) or someone above. Acting on them
    /// would let one unit administrator lock out another.
    TargetIsPeerAdmin,
    /// External (guest) accounts are managed by the tenant's
    /// administrators.
    TargetIsExternal,
}

impl UserRefusal {
    pub fn reason(self) -> &'static str {
        match self {
            UserRefusal::SelfTarget => "self_target",
            UserRefusal::OutsideSubtree => "outside_subtree",
            UserRefusal::TargetIsAdmin => "target_is_admin",
            UserRefusal::TargetIsPeerAdmin => "target_is_peer_admin",
            UserRefusal::TargetIsExternal => "target_is_external",
        }
    }

    /// Refusals answered as "not found" rather than "forbidden", so a
    /// unit administrator learns nothing about accounts outside their
    /// reach.
    pub fn hides_target(self) -> bool {
        matches!(self, UserRefusal::OutsideSubtree)
    }
}

fn is_privileged_role(role: &str) -> bool {
    matches!(role, "admin" | "owner")
}

/// May a unit administrator with these `roots` act on the person
/// described by `target`?
///
/// The order matters only for which reason is logged; every branch
/// refuses. Visibility is checked before rank so that someone outside the
/// caller's reach always reads as unknown, whatever their role.
pub fn decide_user_action(
    caller_id: Uuid,
    roots: &HashSet<Uuid>,
    target_id: Uuid,
    target: &UserPlacement,
) -> Result<(), UserRefusal> {
    if caller_id == target_id {
        return Err(UserRefusal::SelfTarget);
    }
    match &target.unit_path {
        Some(path) if is_within(path, roots) => {}
        _ => return Err(UserRefusal::OutsideSubtree),
    }
    if is_privileged_role(&target.role) {
        return Err(UserRefusal::TargetIsAdmin);
    }
    if target.is_external {
        return Err(UserRefusal::TargetIsExternal);
    }
    if target
        .admin_paths
        .iter()
        .any(|p| !is_strictly_below(p, roots))
    {
        return Err(UserRefusal::TargetIsPeerAdmin);
    }
    Ok(())
}

/// Storage limits in force for a unit, after inheritance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveLimits {
    /// Storage given to a new person here when the creator names none.
    pub default_quota_bytes: Option<i64>,
    /// The most a unit administrator may give anyone here.
    pub max_quota_bytes: Option<i64>,
}

/// Inherit limits down `path_units` (self first): the default is the
/// nearest one set, the cap the smallest set anywhere on the path. A
/// default above the cap is lowered to it, so a unit administrator is
/// never offered a value they would be refused.
pub fn effective_limits(path_units: &[StoredOrgUnit]) -> EffectiveLimits {
    let max = path_units.iter().filter_map(|u| u.max_quota_bytes).min();
    let default = path_units
        .iter()
        .find_map(|u| u.default_quota_bytes)
        .map(|d| match max {
            Some(m) => d.min(m),
            None => d,
        });
    EffectiveLimits {
        default_quota_bytes: default,
        max_quota_bytes: max,
    }
}

/// Why a unit administrator may not give someone this much storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaRefusal {
    /// "Unlimited" (zero) while a cap is in force.
    UnlimitedAboveCap,
    /// More than the cap.
    AboveCap,
    Negative,
}

impl QuotaRefusal {
    pub fn reason(self) -> &'static str {
        match self {
            QuotaRefusal::UnlimitedAboveCap => "unlimited_above_cap",
            QuotaRefusal::AboveCap => "quota_above_cap",
            QuotaRefusal::Negative => "quota_negative",
        }
    }
}

/// Check a quota a unit administrator asks for against the cap of the
/// unit it applies in. Zero means unlimited, as everywhere in the server.
pub fn check_delegated_quota(quota_bytes: i64, cap: Option<i64>) -> Result<(), QuotaRefusal> {
    if quota_bytes < 0 {
        return Err(QuotaRefusal::Negative);
    }
    match cap {
        None => Ok(()),
        Some(_) if quota_bytes == 0 => Err(QuotaRefusal::UnlimitedAboveCap),
        Some(cap) if quota_bytes > cap => Err(QuotaRefusal::AboveCap),
        Some(_) => Ok(()),
    }
}

/// Normalise and check a unit name: trimmed, 1 to 100 characters, no
/// control characters, no "/" (the web app shows paths as "A / B").
pub fn validate_unit_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("A unit needs a name.");
    }
    if name.chars().count() > 100 {
        return Err("A unit name can be at most 100 characters.");
    }
    if name.chars().any(|c| c.is_control() || c == '/') {
        return Err("A unit name cannot contain \"/\" or control characters.");
    }
    Ok(name.to_string())
}

/// Normalise a description: trimmed, empty becomes none, at most 1000
/// characters.
pub fn validate_unit_description(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(d) if d.chars().count() > 1000 => {
            Err("A unit description can be at most 1000 characters.")
        }
        Some(d) => Ok(Some(d.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn roots(ids: &[u128]) -> HashSet<Uuid> {
        ids.iter().map(|n| id(*n)).collect()
    }

    fn path(ids: &[u128]) -> Vec<Uuid> {
        ids.iter().map(|n| id(*n)).collect()
    }

    fn placement(role: &str, unit: Option<&[u128]>, admin_of: &[&[u128]]) -> UserPlacement {
        UserPlacement {
            role: role.to_string(),
            is_external: false,
            active: true,
            unit_path: unit.map(path),
            admin_paths: admin_of.iter().map(|p| path(p)).collect(),
            awaiting_confirmation: false,
        }
    }

    // Tree used below:  1 Sales ─┬─ 2 East ── 4 Boston
    //                            └─ 3 West
    //                   9 Engineering
    const CALLER: u128 = 100;
    const TARGET: u128 = 200;

    #[test]
    fn within_counts_the_root_itself_and_everything_below() {
        let r = roots(&[1]);
        assert!(is_within(&path(&[1]), &r));
        assert!(is_within(&path(&[2, 1]), &r));
        assert!(is_within(&path(&[4, 2, 1]), &r));
        assert!(!is_within(&path(&[9]), &r));
    }

    #[test]
    fn strictly_below_excludes_the_root_itself() {
        let r = roots(&[1]);
        assert!(!is_strictly_below(&path(&[1]), &r));
        assert!(is_strictly_below(&path(&[2, 1]), &r));
        assert!(is_strictly_below(&path(&[4, 2, 1]), &r));
        assert!(!is_strictly_below(&path(&[9]), &r));
    }

    #[test]
    fn a_root_that_is_also_below_another_root_is_strictly_below() {
        // Assigned to Sales AND to East: East is still below Sales, so the
        // caller may manage East's own administrators.
        let r = roots(&[1, 2]);
        assert!(is_strictly_below(&path(&[2, 1]), &r));
    }

    #[test]
    fn a_person_in_the_subtree_can_be_managed() {
        let t = placement("user", Some(&[4, 2, 1]), &[]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t),
            Ok(())
        );
    }

    #[test]
    fn your_own_account_is_refused_whatever_else_holds() {
        let t = placement("user", Some(&[2, 1]), &[]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(CALLER), &t),
            Err(UserRefusal::SelfTarget)
        );
    }

    #[test]
    fn people_outside_the_subtree_or_in_no_unit_read_as_unknown() {
        for t in [
            placement("user", Some(&[9]), &[]),
            placement("user", None, &[]),
            // Visibility first: an admin elsewhere is "unknown", not
            // "an admin" — the caller learns nothing about them.
            placement("admin", Some(&[9]), &[]),
        ] {
            let got = decide_user_action(id(CALLER), &roots(&[2]), id(TARGET), &t);
            assert_eq!(got, Err(UserRefusal::OutsideSubtree));
            assert!(got.unwrap_err().hides_target());
        }
        // A sibling unit is outside too: East's administrator cannot
        // reach West.
        let west = placement("user", Some(&[3, 1]), &[]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[2]), id(TARGET), &west),
            Err(UserRefusal::OutsideSubtree)
        );
    }

    #[test]
    fn tenant_admins_and_the_owner_are_never_reachable_by_delegation() {
        for role in ["admin", "owner"] {
            let t = placement(role, Some(&[2, 1]), &[]);
            let got = decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t);
            assert_eq!(got, Err(UserRefusal::TargetIsAdmin));
            assert!(!got.unwrap_err().hides_target());
        }
    }

    #[test]
    fn external_accounts_stay_with_the_tenant_admins() {
        let mut t = placement("user", Some(&[2, 1]), &[]);
        t.is_external = true;
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t),
            Err(UserRefusal::TargetIsExternal)
        );
    }

    #[test]
    fn a_peer_administrator_of_the_same_unit_is_refused() {
        // Both administer Sales: neither may turn the other off.
        let t = placement("user", Some(&[1]), &[&[1]]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t),
            Err(UserRefusal::TargetIsPeerAdmin)
        );
    }

    #[test]
    fn an_administrator_above_or_beside_is_refused_even_when_placed_below() {
        // Sits in Boston but administers Engineering: outside the
        // caller's reach, so the caller may not act on them.
        let t = placement("user", Some(&[4, 2, 1]), &[&[9]]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t),
            Err(UserRefusal::TargetIsPeerAdmin)
        );
        // Administers Sales while the caller administers only East.
        let t = placement("user", Some(&[2, 1]), &[&[1]]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[2]), id(TARGET), &t),
            Err(UserRefusal::TargetIsPeerAdmin)
        );
    }

    #[test]
    fn an_administrator_strictly_below_can_be_managed() {
        // East's administrator, managed by Sales's.
        let t = placement("user", Some(&[2, 1]), &[&[2, 1], &[4, 2, 1]]);
        assert_eq!(
            decide_user_action(id(CALLER), &roots(&[1]), id(TARGET), &t),
            Ok(())
        );
    }

    fn unit(n: u128, default: Option<i64>, max: Option<i64>) -> StoredOrgUnit {
        StoredOrgUnit {
            id: id(n),
            parent_id: None,
            name: format!("u{n}"),
            description: None,
            default_quota_bytes: default,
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
    fn limits_inherit_the_nearest_default_and_the_smallest_cap() {
        // Boston sets nothing; East a default; Sales a cap.
        let path = [
            unit(4, None, None),
            unit(2, Some(5_000), None),
            unit(1, Some(1_000), Some(10_000)),
        ];
        assert_eq!(
            effective_limits(&path),
            EffectiveLimits {
                default_quota_bytes: Some(5_000),
                max_quota_bytes: Some(10_000),
            }
        );
        // A child may not loosen its parent's cap: the smallest wins.
        let path = [unit(2, None, Some(50_000)), unit(1, None, Some(10_000))];
        assert_eq!(effective_limits(&path).max_quota_bytes, Some(10_000));
        // A default above the cap is lowered to it.
        let path = [unit(2, Some(20_000), None), unit(1, None, Some(10_000))];
        assert_eq!(effective_limits(&path).default_quota_bytes, Some(10_000));
        assert_eq!(effective_limits(&[]), EffectiveLimits::default());
    }

    #[test]
    fn delegated_quota_respects_the_cap_and_unlimited_needs_no_cap() {
        assert_eq!(check_delegated_quota(5, Some(10)), Ok(()));
        assert_eq!(check_delegated_quota(10, Some(10)), Ok(()));
        assert_eq!(
            check_delegated_quota(11, Some(10)),
            Err(QuotaRefusal::AboveCap)
        );
        // Zero is "unlimited" everywhere in the server, so it is above any
        // cap.
        assert_eq!(
            check_delegated_quota(0, Some(10)),
            Err(QuotaRefusal::UnlimitedAboveCap)
        );
        assert_eq!(check_delegated_quota(0, None), Ok(()));
        assert_eq!(check_delegated_quota(-1, None), Err(QuotaRefusal::Negative));
    }

    #[test]
    fn unit_names_are_trimmed_and_bounded() {
        assert_eq!(validate_unit_name("  Sales "), Ok("Sales".to_string()));
        assert!(validate_unit_name("   ").is_err());
        assert!(validate_unit_name("A/B").is_err());
        assert!(validate_unit_name("tab\there").is_err());
        assert!(validate_unit_name(&"x".repeat(101)).is_err());
        assert!(validate_unit_name(&"é".repeat(100)).is_ok());
        assert_eq!(validate_unit_description(Some("  ")), Ok(None));
        assert_eq!(
            validate_unit_description(Some(" note ")),
            Ok(Some("note".to_string()))
        );
        assert!(validate_unit_description(Some(&"x".repeat(1001))).is_err());
    }
}
