//! Network rules: which addresses an organization's people may connect
//! from (M3 phase E).
//!
//! An organization lists the address ranges it trusts and the kinds of
//! access ("doors") those ranges guard. A request on a guarded door from
//! an address outside every range is refused. Off by default; no stored
//! rules is off.
//!
//! This module is the pure part: address ranges, the stored document, its
//! validation and the decision. Where a door is checked and how the
//! client's address is found are in `interfaces::middleware::network_rules`
//! and `interfaces::middleware::trusted_proxy`.
//!
//! Design: `docs/architecture/network-rules.md`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

// ─── Address ranges ──────────────────────────────────────────────────────────

/// A block of addresses in CIDR form: `203.0.113.0/24`, `2001:db8::/32`.
///
/// IPv4-mapped IPv6 addresses (`::ffff:203.0.113.7`) are compared as the
/// IPv4 address they carry, on both sides, so a dual-stack listener does
/// not make an IPv4 range miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpRange {
    network: IpAddr,
    prefix: u8,
}

/// Why a range was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeError {
    /// Not an address, or a prefix that is not a number.
    NotARange,
    /// A prefix longer than the address (`/33` for IPv4, `/129` for IPv6).
    PrefixTooLong,
    /// Bits set past the prefix: `10.0.0.5/8`. Almost always a typo for
    /// `10.0.0.5/32` or `10.0.0.0/8`, and the two allow very different
    /// sets of addresses, so it is refused rather than guessed.
    HostBitsSet { network: String },
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RangeError::NotARange => f.write_str("not an address range"),
            RangeError::PrefixTooLong => f.write_str("prefix longer than the address"),
            RangeError::HostBitsSet { network } => {
                write!(f, "bits set past the prefix (the network is {network})")
            }
        }
    }
}

/// An IPv4-mapped IPv6 address as the IPv4 address it carries.
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    if let IpAddr::V6(v6) = ip
        && let Some(v4) = v6.to_ipv4_mapped()
    {
        return IpAddr::V4(v4);
    }
    ip
}

fn mask_v4(ip: Ipv4Addr, prefix: u8) -> Ipv4Addr {
    if prefix == 0 {
        return Ipv4Addr::UNSPECIFIED;
    }
    Ipv4Addr::from(u32::from(ip) & (!0u32 << (32 - u32::from(prefix))))
}

fn mask_v6(ip: Ipv6Addr, prefix: u8) -> Ipv6Addr {
    if prefix == 0 {
        return Ipv6Addr::UNSPECIFIED;
    }
    Ipv6Addr::from(u128::from(ip) & (!0u128 << (128 - u32::from(prefix))))
}

impl IpRange {
    fn split(s: &str) -> Result<(IpAddr, u8), RangeError> {
        let s = s.trim();
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => {
                let p: u8 = p.trim().parse().map_err(|_| RangeError::NotARange)?;
                (a.trim(), Some(p))
            }
            None => (s, None),
        };
        let addr: IpAddr = addr.parse().map_err(|_| RangeError::NotARange)?;
        let addr = normalize_ip(addr);
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        if prefix > max {
            return Err(RangeError::PrefixTooLong);
        }
        Ok((addr, prefix))
    }

    fn masked(addr: IpAddr, prefix: u8) -> IpAddr {
        match addr {
            IpAddr::V4(v4) => IpAddr::V4(mask_v4(v4, prefix)),
            IpAddr::V6(v6) => IpAddr::V6(mask_v6(v6, prefix)),
        }
    }

    /// A range as an administrator writes it. A bare address is that one
    /// address (`/32` or `/128`). Bits past the prefix are refused
    /// ([`RangeError::HostBitsSet`]).
    pub fn parse(s: &str) -> Result<Self, RangeError> {
        let (addr, prefix) = Self::split(s)?;
        let network = Self::masked(addr, prefix);
        if network != addr {
            return Err(RangeError::HostBitsSet {
                network: format!("{network}/{prefix}"),
            });
        }
        Ok(Self { network, prefix })
    }

    /// A range as the operator's proxy setting has always accepted it:
    /// bits past the prefix are dropped (`10.0.0.5/8` is `10.0.0.0/8`), and
    /// a prefix is required. Kept lenient so an existing
    /// `OXICLOUD_TRUST_PROXY_CIDR` keeps meaning what it meant.
    pub fn parse_masking(s: &str) -> Option<Self> {
        if !s.contains('/') {
            return None;
        }
        let (addr, prefix) = Self::split(s).ok()?;
        Some(Self {
            network: Self::masked(addr, prefix),
            prefix,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.network, normalize_ip(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => mask_v4(ip, self.prefix) == net,
            (IpAddr::V6(net), IpAddr::V6(ip)) => mask_v6(ip, self.prefix) == net,
            _ => false,
        }
    }

    /// `0.0.0.0/0` or `::/0`: every address of its family.
    pub fn is_everything(&self) -> bool {
        self.prefix == 0
    }
}

impl fmt::Display for IpRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

// ─── Doors ───────────────────────────────────────────────────────────────────

/// A kind of access an organization can limit to its ranges.
///
/// A request belongs to the doors it uses, sometimes more than one: an
/// administrator's call to the admin API is both `web` and `admin`. It is
/// admitted only if every guarded door it uses admits its address.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NetworkDoor {
    /// Getting a session or an app password: password, OIDC, magic link,
    /// device and Nextcloud login flows. Applies to everyone who signs in,
    /// guests too, because nobody is known yet at that point.
    SignIn,
    /// The web app and the REST API, for the organization's own members.
    /// A session that was started elsewhere is refused too.
    Web,
    /// File, calendar and contact sync: WebDAV, the Nextcloud API, CalDAV
    /// and CardDAV. These doors admit members only.
    Sync,
    /// Administration: the admin API, for members who are administrators.
    Admin,
    /// Guests: external users invited by email, and visitors of public
    /// links. Usually left open, since guests come from outside.
    Guests,
}

impl NetworkDoor {
    pub const ALL: [NetworkDoor; 5] = [
        NetworkDoor::SignIn,
        NetworkDoor::Web,
        NetworkDoor::Sync,
        NetworkDoor::Admin,
        NetworkDoor::Guests,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NetworkDoor::SignIn => "sign_in",
            NetworkDoor::Web => "web",
            NetworkDoor::Sync => "sync",
            NetworkDoor::Admin => "admin",
            NetworkDoor::Guests => "guests",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            NetworkDoor::SignIn => 1,
            NetworkDoor::Web => 2,
            NetworkDoor::Sync => 4,
            NetworkDoor::Admin => 8,
            NetworkDoor::Guests => 16,
        }
    }
}

/// A set of doors, one bit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DoorSet(u8);

impl DoorSet {
    pub const EMPTY: DoorSet = DoorSet(0);

    pub const fn of(door: NetworkDoor) -> Self {
        DoorSet(door.bit())
    }

    pub const fn with(self, door: NetworkDoor) -> Self {
        DoorSet(self.0 | door.bit())
    }

    pub fn contains(self, door: NetworkDoor) -> bool {
        self.0 & door.bit() != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn intersects(self, other: DoorSet) -> bool {
        self.0 & other.0 != 0
    }

    pub fn iter(self) -> impl Iterator<Item = NetworkDoor> {
        NetworkDoor::ALL
            .into_iter()
            .filter(move |d| self.contains(*d))
    }
}

impl FromIterator<NetworkDoor> for DoorSet {
    fn from_iter<I: IntoIterator<Item = NetworkDoor>>(iter: I) -> Self {
        iter.into_iter().fold(DoorSet::EMPTY, DoorSet::with)
    }
}

// ─── The stored document ─────────────────────────────────────────────────────

/// One allowed range, as the administrator wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AllowedRange {
    /// `203.0.113.0/24`, `2001:db8::/32`, or one address.
    pub cidr: String,
    /// What the range is, for people: "Head office", "VPN".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// An organization's network rules as stored. `enabled` is stored beside
/// it, so an administrator can switch the rules off and back on without
/// retyping them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkRulesDocument {
    pub allowed: Vec<AllowedRange>,
    /// The doors the ranges guard. A door not listed is open from
    /// anywhere.
    pub restrict: Vec<NetworkDoor>,
}

pub const MAX_RANGES: usize = 256;
pub const MAX_LABEL_CHARS: usize = 100;

/// Why a document was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesRejection {
    /// Stable audit key.
    pub reason: &'static str,
    pub message: String,
}

impl RulesRejection {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// The rules in force for one organization, ready to check addresses
/// against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledNetworkRules {
    ranges: Vec<IpRange>,
    restrict: DoorSet,
}

/// Why a request was refused at a door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkRefusal {
    /// The address is in none of the organization's ranges.
    AddressNotAllowed,
    /// The client's address could not be read: the forwarding header a
    /// trusted proxy passed on held no address.
    AddressUnknown,
    /// Every address is a trusted proxy (`OXICLOUD_TRUST_PROXY_CIDR`
    /// covers `0.0.0.0/0` or `::/0`, or the deprecated
    /// `OXICLOUD_TRUST_PROXY_HEADERS=true`), so any client can name its own
    /// address and no range would mean anything.
    ProxyTrustsEveryone,
}

impl NetworkRefusal {
    /// Stable audit key.
    pub fn reason(self) -> &'static str {
        match self {
            NetworkRefusal::AddressNotAllowed => "address_not_allowed",
            NetworkRefusal::AddressUnknown => "address_unknown",
            NetworkRefusal::ProxyTrustsEveryone => "proxy_trusts_everyone",
        }
    }
}

impl CompiledNetworkRules {
    /// Validate a document and build the rules from it.
    pub fn compile(document: &NetworkRulesDocument) -> Result<Self, RulesRejection> {
        if document.allowed.len() > MAX_RANGES {
            return Err(RulesRejection::new(
                "too_many_ranges",
                format!("at most {MAX_RANGES} ranges"),
            ));
        }
        let mut ranges = Vec::with_capacity(document.allowed.len());
        for entry in &document.allowed {
            let range = IpRange::parse(&entry.cidr).map_err(|e| {
                RulesRejection::new("invalid_range", format!("range {:?}: {e}", entry.cidr))
            })?;
            if let Some(label) = &entry.label
                && label.chars().count() > MAX_LABEL_CHARS
            {
                return Err(RulesRejection::new(
                    "label_too_long",
                    format!(
                        "label of {:?} is over {MAX_LABEL_CHARS} characters",
                        entry.cidr
                    ),
                ));
            }
            ranges.push(range);
        }
        let restrict: DoorSet = document.restrict.iter().copied().collect();
        if restrict.iter().count() != document.restrict.len() {
            return Err(RulesRejection::new(
                "duplicate_door",
                "a door is listed twice in restrict",
            ));
        }
        Ok(Self { ranges, restrict })
    }

    pub fn restricted(&self) -> DoorSet {
        self.restrict
    }

    pub fn allows(&self, ip: IpAddr) -> bool {
        self.ranges.iter().any(|r| r.contains(ip))
    }

    /// Whether a request on `doors` from `client` may go on.
    ///
    /// `client` is `None` when the address could not be read.
    /// `proxy_trusts_everyone` is the server's proxy setting
    /// ([`NetworkRefusal::ProxyTrustsEveryone`]).
    pub fn admit(
        &self,
        doors: DoorSet,
        client: Option<IpAddr>,
        proxy_trusts_everyone: bool,
    ) -> Result<(), NetworkRefusal> {
        if !self.restrict.intersects(doors) {
            return Ok(());
        }
        if proxy_trusts_everyone {
            return Err(NetworkRefusal::ProxyTrustsEveryone);
        }
        let Some(ip) = client else {
            return Err(NetworkRefusal::AddressUnknown);
        };
        if self.allows(ip) {
            Ok(())
        } else {
            Err(NetworkRefusal::AddressNotAllowed)
        }
    }
}

/// Refuse a change that would leave the administrator making it unable to
/// come back, or that cannot work on this server.
///
/// `caller_doors` are the doors the change's own request uses (the admin
/// API: `web` and `admin`); `sign_in` is added, so the administrator can
/// also sign in again from where they are. `caller_ip` is that request's
/// client address.
pub fn change_refusal(
    enabled: bool,
    rules: &CompiledNetworkRules,
    caller_doors: DoorSet,
    caller_ip: Option<IpAddr>,
    proxy_trusts_everyone: bool,
) -> Option<RulesRejection> {
    if !enabled {
        return None;
    }
    if rules.restrict.is_empty() {
        return Some(RulesRejection::new(
            "nothing_restricted",
            "rules that are on must restrict at least one door",
        ));
    }
    if rules.ranges.is_empty() {
        return Some(RulesRejection::new(
            "no_ranges",
            "rules that are on need at least one allowed range",
        ));
    }
    if proxy_trusts_everyone {
        return Some(RulesRejection::new(
            "proxy_trusts_everyone",
            "this server trusts every address as a proxy, so a client could \
             name any address; the operator must set OXICLOUD_TRUST_PROXY_CIDR \
             to the proxy's own addresses first",
        ));
    }
    let own = caller_doors.with(NetworkDoor::SignIn);
    if let Err(refusal) = rules.admit(own, caller_ip, false) {
        let address = caller_ip.map_or_else(|| "unknown".to_string(), |ip| ip.to_string());
        return Some(RulesRejection::new(
            "would_lock_out_caller",
            format!(
                "your own address ({address}) would be refused ({}); add a range that \
                 contains it, or leave sign_in, web and admin open",
                refusal.reason()
            ),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn doc(ranges: &[&str], restrict: &[NetworkDoor]) -> NetworkRulesDocument {
        NetworkRulesDocument {
            allowed: ranges
                .iter()
                .map(|c| AllowedRange {
                    cidr: (*c).to_string(),
                    label: None,
                })
                .collect(),
            restrict: restrict.to_vec(),
        }
    }

    #[test]
    fn ranges_hold_their_addresses_only() {
        let r = IpRange::parse("203.0.113.0/24").unwrap();
        assert!(r.contains(ip("203.0.113.0")));
        assert!(r.contains(ip("203.0.113.255")));
        assert!(!r.contains(ip("203.0.114.0")));
        assert!(!r.contains(ip("2001:db8::1")), "families never mix");

        let v6 = IpRange::parse("2001:db8::/32").unwrap();
        assert!(v6.contains(ip("2001:db8:ffff::1")));
        assert!(!v6.contains(ip("2001:db9::1")));
    }

    #[test]
    fn a_mapped_address_matches_its_ipv4_range_both_ways() {
        let r = IpRange::parse("203.0.113.0/24").unwrap();
        assert!(r.contains(ip("::ffff:203.0.113.9")));
        let mapped = IpRange::parse("::ffff:203.0.113.9").unwrap();
        assert!(mapped.contains(ip("203.0.113.9")));
        assert_eq!(mapped.to_string(), "203.0.113.9/32");
    }

    #[test]
    fn a_bare_address_is_one_address() {
        let r = IpRange::parse("198.51.100.7").unwrap();
        assert_eq!(r.to_string(), "198.51.100.7/32");
        assert!(r.contains(ip("198.51.100.7")));
        assert!(!r.contains(ip("198.51.100.8")));
        assert_eq!(
            IpRange::parse("2001:db8::7").unwrap().to_string(),
            "2001:db8::7/128"
        );
    }

    #[test]
    fn a_range_with_bits_past_its_prefix_is_refused_not_guessed() {
        assert_eq!(
            IpRange::parse("10.0.0.5/8"),
            Err(RangeError::HostBitsSet {
                network: "10.0.0.0/8".into()
            })
        );
        // The proxy setting keeps its old, lenient reading.
        assert_eq!(
            IpRange::parse_masking("10.0.0.5/8").unwrap().to_string(),
            "10.0.0.0/8"
        );
        assert!(IpRange::parse_masking("10.0.0.5").is_none());
    }

    #[test]
    fn malformed_ranges_are_refused() {
        assert_eq!(
            IpRange::parse("10.0.0.0/33"),
            Err(RangeError::PrefixTooLong)
        );
        assert_eq!(IpRange::parse("::/129"), Err(RangeError::PrefixTooLong));
        assert_eq!(IpRange::parse("office"), Err(RangeError::NotARange));
        assert_eq!(IpRange::parse("10.0.0.0/x"), Err(RangeError::NotARange));
        assert_eq!(IpRange::parse(""), Err(RangeError::NotARange));
    }

    #[test]
    fn zero_prefix_is_everything_of_its_family() {
        let all4 = IpRange::parse("0.0.0.0/0").unwrap();
        assert!(all4.is_everything());
        assert!(all4.contains(ip("1.2.3.4")));
        assert!(!all4.contains(ip("2001:db8::1")));
    }

    #[test]
    fn an_open_door_admits_anyone() {
        let rules =
            CompiledNetworkRules::compile(&doc(&["203.0.113.0/24"], &[NetworkDoor::Sync])).unwrap();
        assert_eq!(
            rules.admit(DoorSet::of(NetworkDoor::Web), Some(ip("192.0.2.1")), false),
            Ok(())
        );
        assert_eq!(
            rules.admit(DoorSet::of(NetworkDoor::Web), None, true),
            Ok(()),
            "an open door asks nothing, not even whether the address is known"
        );
    }

    #[test]
    fn a_guarded_door_admits_its_ranges_only() {
        let rules = CompiledNetworkRules::compile(&doc(
            &["203.0.113.0/24", "2001:db8::/32"],
            &[NetworkDoor::Web, NetworkDoor::Admin],
        ))
        .unwrap();
        let web = DoorSet::of(NetworkDoor::Web);
        assert_eq!(rules.admit(web, Some(ip("203.0.113.5")), false), Ok(()));
        assert_eq!(rules.admit(web, Some(ip("2001:db8::5")), false), Ok(()));
        assert_eq!(
            rules.admit(web, Some(ip("192.0.2.1")), false),
            Err(NetworkRefusal::AddressNotAllowed)
        );
        assert_eq!(
            rules.admit(web, None, false),
            Err(NetworkRefusal::AddressUnknown)
        );
    }

    #[test]
    fn a_request_on_two_doors_needs_both() {
        let rules = CompiledNetworkRules::compile(&doc(&["203.0.113.0/24"], &[NetworkDoor::Admin]))
            .unwrap();
        let admin_call = DoorSet::of(NetworkDoor::Web).with(NetworkDoor::Admin);
        assert_eq!(
            rules.admit(admin_call, Some(ip("192.0.2.1")), false),
            Err(NetworkRefusal::AddressNotAllowed),
            "web is open, but the admin door guards this call"
        );
        assert_eq!(
            rules.admit(DoorSet::of(NetworkDoor::Web), Some(ip("192.0.2.1")), false),
            Ok(())
        );
    }

    #[test]
    fn a_server_that_trusts_every_proxy_refuses_on_guarded_doors() {
        let rules =
            CompiledNetworkRules::compile(&doc(&["0.0.0.0/0"], &[NetworkDoor::Sync])).unwrap();
        assert_eq!(
            rules.admit(
                DoorSet::of(NetworkDoor::Sync),
                Some(ip("203.0.113.5")),
                true
            ),
            Err(NetworkRefusal::ProxyTrustsEveryone)
        );
    }

    #[test]
    fn documents_that_cannot_work_are_refused() {
        let bad = CompiledNetworkRules::compile(&doc(&["10.0.0.5/8"], &[NetworkDoor::Web]));
        assert_eq!(bad.unwrap_err().reason, "invalid_range");
        let twice = CompiledNetworkRules::compile(&doc(
            &["10.0.0.0/8"],
            &[NetworkDoor::Web, NetworkDoor::Web],
        ));
        assert_eq!(twice.unwrap_err().reason, "duplicate_door");
        let many: Vec<String> = (0..=MAX_RANGES)
            .map(|i| format!("10.0.{}.{}", i / 256, i % 256))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let too_many = CompiledNetworkRules::compile(&doc(&many, &[NetworkDoor::Web]));
        assert_eq!(too_many.unwrap_err().reason, "too_many_ranges");
        let long_label = NetworkRulesDocument {
            allowed: vec![AllowedRange {
                cidr: "10.0.0.0/8".into(),
                label: Some("x".repeat(MAX_LABEL_CHARS + 1)),
            }],
            restrict: vec![NetworkDoor::Web],
        };
        let long_label = CompiledNetworkRules::compile(&long_label);
        assert_eq!(long_label.unwrap_err().reason, "label_too_long");
    }

    #[test]
    fn turning_rules_on_is_refused_when_it_would_lock_the_caller_out() {
        let admin_call = DoorSet::of(NetworkDoor::Web).with(NetworkDoor::Admin);
        let office =
            CompiledNetworkRules::compile(&doc(&["203.0.113.0/24"], &[NetworkDoor::Web])).unwrap();
        let refusal =
            change_refusal(true, &office, admin_call, Some(ip("192.0.2.1")), false).unwrap();
        assert_eq!(refusal.reason, "would_lock_out_caller");
        assert!(
            change_refusal(true, &office, admin_call, Some(ip("203.0.113.9")), false).is_none()
        );

        // Sign-in counts too: an administrator who could not sign in again
        // from where they are is locked out at the next expiry.
        let sign_in =
            CompiledNetworkRules::compile(&doc(&["203.0.113.0/24"], &[NetworkDoor::SignIn]))
                .unwrap();
        assert_eq!(
            change_refusal(true, &sign_in, admin_call, Some(ip("192.0.2.1")), false)
                .unwrap()
                .reason,
            "would_lock_out_caller"
        );

        // A door the administrator does not use is theirs to close.
        let sync =
            CompiledNetworkRules::compile(&doc(&["203.0.113.0/24"], &[NetworkDoor::Sync])).unwrap();
        assert!(change_refusal(true, &sync, admin_call, Some(ip("192.0.2.1")), false).is_none());

        // Switching off is never refused.
        assert!(change_refusal(false, &office, admin_call, Some(ip("192.0.2.1")), true).is_none());
    }

    #[test]
    fn turning_rules_on_needs_ranges_doors_and_a_proxy_setting_that_names_clients() {
        let admin_call = DoorSet::of(NetworkDoor::Web).with(NetworkDoor::Admin);
        let empty = CompiledNetworkRules::compile(&doc(&[], &[NetworkDoor::Sync])).unwrap();
        assert_eq!(
            change_refusal(true, &empty, admin_call, Some(ip("192.0.2.1")), false)
                .unwrap()
                .reason,
            "no_ranges"
        );
        let nothing = CompiledNetworkRules::compile(&doc(&["192.0.2.0/24"], &[])).unwrap();
        assert_eq!(
            change_refusal(true, &nothing, admin_call, Some(ip("192.0.2.1")), false)
                .unwrap()
                .reason,
            "nothing_restricted"
        );
        let sync =
            CompiledNetworkRules::compile(&doc(&["192.0.2.0/24"], &[NetworkDoor::Sync])).unwrap();
        assert_eq!(
            change_refusal(true, &sync, admin_call, Some(ip("192.0.2.1")), true)
                .unwrap()
                .reason,
            "proxy_trusts_everyone"
        );
    }

    #[test]
    fn the_document_is_closed_and_doors_are_snake_case() {
        let parsed: NetworkRulesDocument = serde_json::from_str(
            r#"{"allowed":[{"cidr":"10.0.0.0/8","label":"VPN"}],"restrict":["sign_in","sync"]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.restrict,
            vec![NetworkDoor::SignIn, NetworkDoor::Sync]
        );
        assert!(
            serde_json::from_str::<NetworkRulesDocument>(
                r#"{"allowed":[],"restrict":[],"extra":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<NetworkRulesDocument>(r#"{"allowed":[],"restrict":["vpn"]}"#)
                .is_err()
        );
    }
}
