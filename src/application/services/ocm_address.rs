//! Open Cloud Mesh addressing: the host that names an organization, the
//! `identifier@host` address that names a person there, and the
//! invitation string two people exchange.
//!
//! Everything here is pure parsing, shared by the partner list, the
//! inbound doors and the outbound client, so that all three agree on what
//! "the same host" means. See `docs/architecture/partner-sharing.md`.
//!
//! Three rules every caller relies on:
//!
//! * A host compares by exact, normalised text ([`OcmHost`]). No pattern,
//!   no suffix, no regular expression: OpenCloud 9.1.1 matches its
//!   provider list with an unanchored regex, which lets `evil-cloud.example`
//!   pass for `cloud.example`; we do not copy that.
//! * An address splits at its LAST `@` ([`FederatedAddress`]). OpenCloud
//!   names its users `<uuid>@https://idp.example@cloud.example`, so the
//!   identifier itself may contain `@` and a scheme.
//! * A host is a name plus an optional port and nothing else. A path,
//!   query, fragment or user-info part is refused when a host is expected
//!   and ignored when the host is read out of an address a peer sent.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};

/// Longest identifier (the part before the last `@`) we accept from a
/// peer. OpenCloud's are about 90 characters with the issuer embedded.
pub const MAX_IDENTIFIER_LEN: usize = 320;

/// Longest invitation token we accept from a peer. OpenCloud sends a
/// UUID; ours are 43 characters.
pub const MAX_INVITE_TOKEN_LEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcmAddressError {
    Empty,
    TooLong,
    /// Not a host name: bad characters, an empty label, a path, user-info.
    InvalidHost,
    InvalidPort,
    /// No `@`, or nothing on one side of it.
    NotAnAddress,
    InvalidInvite,
}

impl fmt::Display for OcmAddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "empty",
            Self::TooLong => "too long",
            Self::InvalidHost => "not a host name",
            Self::InvalidPort => "not a port",
            Self::NotAnAddress => "not an identifier@host address",
            Self::InvalidInvite => "not an invitation",
        })
    }
}

impl std::error::Error for OcmAddressError {}

/// An organization's Open Cloud Mesh identity: lower-case ASCII
/// `host[:port]`, IDNA-encoded, without a trailing dot and without the
/// default port 443.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OcmHost(String);

impl OcmHost {
    /// Parse what a person typed or a peer sent where a host is expected.
    /// A leading `https://` or `http://` and one trailing `/` are dropped;
    /// anything else beyond `host[:port]` is refused.
    pub fn parse(raw: &str) -> Result<Self, OcmAddressError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(OcmAddressError::Empty);
        }
        if raw.len() > 300 {
            return Err(OcmAddressError::TooLong);
        }
        let rest = strip_scheme(raw);
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        Self::from_authority(rest)
    }

    /// The host of an address a peer sent: scheme dropped, and a path
    /// after the authority ignored (Nextcloud installed under a
    /// sub-directory names itself `host/nextcloud`). The result is only
    /// ever compared with a host an administrator approved, and every
    /// call back goes to that approved host, so ignoring the path cannot
    /// widen anything.
    fn parse_lenient(raw: &str) -> Result<Self, OcmAddressError> {
        let rest = strip_scheme(raw.trim());
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        Self::from_authority(authority)
    }

    fn from_authority(authority: &str) -> Result<Self, OcmAddressError> {
        if authority.is_empty() {
            return Err(OcmAddressError::Empty);
        }
        let (name, port) = split_port(authority)?;
        let name = normalise_name(name)?;
        let port = match port {
            None | Some(443) => None,
            Some(p) => Some(p),
        };
        Ok(Self(match port {
            Some(p) => format!("{name}:{p}"),
            None => name,
        }))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name without the port. An IPv6 literal keeps its brackets.
    pub fn hostname(&self) -> &str {
        match split_port(&self.0) {
            Ok((name, _)) => name,
            Err(_) => &self.0,
        }
    }

    /// The explicit port, when the host names one other than 443.
    pub fn port(&self) -> Option<u16> {
        split_port(&self.0).ok().and_then(|(_, port)| port)
    }

    /// Whether the name is an IPv4 or IPv6 literal rather than a DNS name.
    pub fn is_ip_literal(&self) -> bool {
        let name = self.hostname();
        name.starts_with('[') || name.parse::<Ipv4Addr>().is_ok()
    }
}

impl fmt::Display for OcmHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `raw` without a leading `https://` or `http://`, in any case.
///
/// `raw` is text a peer sent, before any check: `str::get` and not an
/// index, because byte 7 or 8 of it may lie inside a character
/// (`société.example`), where `raw[..8]` panics. Once the prefix
/// matched, its length is a character boundary.
fn strip_scheme(raw: &str) -> &str {
    for scheme in ["https://", "http://"] {
        if raw
            .get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
        {
            return &raw[scheme.len()..];
        }
    }
    raw
}

/// Split `name[:port]`. An IPv6 literal must be bracketed.
fn split_port(authority: &str) -> Result<(&str, Option<u16>), OcmAddressError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or(OcmAddressError::InvalidHost)?;
        let name = &authority[..end + 2];
        return match &rest[end + 1..] {
            "" => Ok((name, None)),
            tail => {
                let port = tail.strip_prefix(':').ok_or(OcmAddressError::InvalidHost)?;
                Ok((name, Some(parse_port(port)?)))
            }
        };
    }
    match authority.rsplit_once(':') {
        Some((name, port)) => Ok((name, Some(parse_port(port)?))),
        None => Ok((authority, None)),
    }
}

fn parse_port(raw: &str) -> Result<u16, OcmAddressError> {
    if raw.is_empty() || raw.len() > 5 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OcmAddressError::InvalidPort);
    }
    match raw.parse::<u16>() {
        Ok(0) | Err(_) => Err(OcmAddressError::InvalidPort),
        Ok(port) => Ok(port),
    }
}

fn normalise_name(name: &str) -> Result<String, OcmAddressError> {
    if let Some(inner) = name.strip_prefix('[') {
        let inner = inner
            .strip_suffix(']')
            .ok_or(OcmAddressError::InvalidHost)?;
        let addr: Ipv6Addr = inner.parse().map_err(|_| OcmAddressError::InvalidHost)?;
        return Ok(format!("[{addr}]"));
    }
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() {
        return Err(OcmAddressError::Empty);
    }
    // IDNA maps case and encodes non-ASCII labels; an ASCII name comes
    // back lower-cased and otherwise unchanged.
    let ascii = idna::domain_to_ascii(name).map_err(|_| OcmAddressError::InvalidHost)?;
    if ascii.len() > 253 {
        return Err(OcmAddressError::TooLong);
    }
    let label_ok = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    if !ascii.split('.').all(label_ok) {
        return Err(OcmAddressError::InvalidHost);
    }
    if reads_as_a_number(&ascii) && ascii.parse::<Ipv4Addr>().is_err() {
        return Err(OcmAddressError::InvalidHost);
    }
    Ok(ascii)
}

/// Whether a URL parser takes `name` for an IPv4 address instead of a DNS
/// name: its last label is all digits, or `0x` and hex digits (the
/// "ends in a number" rule of the URL standard, which is what the `url`
/// crate, and so the HTTP client, applies).
///
/// `2130706433`, `0x7f000001`, `127.1` and `0177.0.0.1` are all
/// 127.0.0.1 to such a parser, and all of them are well-formed labels.
/// The HTTP client connects to an address without asking the resolver
/// that checks addresses, so a name of this kind must never be taken for
/// a DNS name. The one spelling that stays is the dotted quad the
/// standard library reads the same way, which [`OcmHost::is_ip_literal`]
/// flags. Checked after IDNA, which is where full-width digits become
/// ASCII ones.
fn reads_as_a_number(ascii: &str) -> bool {
    let last = ascii.rsplit('.').next().unwrap_or(ascii);
    last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A person at another organization: `identifier@host`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FederatedAddress {
    /// The part before the last `@`, verbatim: the peer's own id for the
    /// person. Opaque to us; it may itself contain `@`.
    pub identifier: String,
    pub host: OcmHost,
}

impl FederatedAddress {
    /// Split at the last `@`. The host part may carry a scheme (Nextcloud
    /// sends `bob@https://cloud.example/`), which is dropped.
    pub fn parse(raw: &str) -> Result<Self, OcmAddressError> {
        let raw = raw.trim();
        let (identifier, host) = raw.rsplit_once('@').ok_or(OcmAddressError::NotAnAddress)?;
        // `alice@https://cloud.example`: the last `@` is the right one, but
        // `alice@cloud.example` with a scheme-less host that has none is
        // the common case. A host part that is only a scheme's tail
        // (`//cloud.example`) cannot happen, since the scheme has no `@`.
        if identifier.is_empty() {
            return Err(OcmAddressError::NotAnAddress);
        }
        if identifier.len() > MAX_IDENTIFIER_LEN {
            return Err(OcmAddressError::TooLong);
        }
        if identifier.chars().any(char::is_control) {
            return Err(OcmAddressError::NotAnAddress);
        }
        let host = OcmHost::parse_lenient(host).map_err(|e| match e {
            OcmAddressError::Empty => OcmAddressError::NotAnAddress,
            other => other,
        })?;
        Ok(Self {
            identifier: identifier.to_string(),
            host,
        })
    }

    pub fn new(identifier: impl Into<String>, host: OcmHost) -> Self {
        Self {
            identifier: identifier.into(),
            host,
        }
    }
}

impl fmt::Display for FederatedAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.identifier, self.host)
    }
}

/// An invitation as two people pass it on: a one-time token and the host
/// of the organization that issued it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub token: String,
    pub host: OcmHost,
}

impl Invite {
    /// The Invite String of the OCM specification: unpadded
    /// `base64url(token "@" host)`.
    pub fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(format!("{}@{}", self.token, self.host))
    }

    /// Read what a person pasted. Accepted, in this order:
    ///
    /// 1. a link carrying `token=` and `providerDomain=` (what a "where
    ///    are you from" page redirects to);
    /// 2. the plain `token@host`;
    /// 3. base64 of `token@host`, URL-safe or standard alphabet, with or
    ///    without padding (OpenCloud's web app copies standard base64).
    pub fn parse(raw: &str) -> Result<Self, OcmAddressError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(OcmAddressError::Empty);
        }
        if raw.len() > 2048 {
            return Err(OcmAddressError::TooLong);
        }
        if let Some(invite) = Self::from_link(raw) {
            return invite;
        }
        if raw.contains('@') {
            return Self::from_plain(raw);
        }
        let unpadded = raw.trim_end_matches('=');
        let decoded = URL_SAFE_NO_PAD
            .decode(unpadded)
            .or_else(|_| STANDARD_NO_PAD.decode(unpadded))
            .map_err(|_| OcmAddressError::InvalidInvite)?;
        let text = String::from_utf8(decoded).map_err(|_| OcmAddressError::InvalidInvite)?;
        Self::from_plain(text.trim())
    }

    fn from_plain(text: &str) -> Result<Self, OcmAddressError> {
        let (token, host) = text
            .rsplit_once('@')
            .ok_or(OcmAddressError::InvalidInvite)?;
        Self::checked(token, host)
    }

    fn from_link(raw: &str) -> Option<Result<Self, OcmAddressError>> {
        let (_, query) = raw.split_once('?')?;
        let query = query.split('#').next().unwrap_or(query);
        let mut token = None;
        let mut domain = None;
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_encoding::percent_decode_str(value)
                .decode_utf8()
                .ok()?
                .into_owned();
            match key {
                "token" => token = Some(value),
                "providerDomain" => domain = Some(value),
                _ => {}
            }
        }
        Some(Self::checked(&token?, &domain?))
    }

    fn checked(token: &str, host: &str) -> Result<Self, OcmAddressError> {
        if !is_valid_invite_token(token) {
            return Err(OcmAddressError::InvalidInvite);
        }
        Ok(Self {
            token: token.to_string(),
            host: OcmHost::parse(host)?,
        })
    }
}

/// A token is opaque, but it travels in URLs and JSON and is compared by
/// hash: visible ASCII without the characters that delimit either.
pub fn is_valid_invite_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_INVITE_TOKEN_LEN
        && token.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> OcmHost {
        OcmHost::parse(s).unwrap()
    }

    #[test]
    fn hosts_normalise_case_scheme_trailing_dot_and_default_port() {
        assert_eq!(host("Cloud.Example.ORG").as_str(), "cloud.example.org");
        assert_eq!(
            host("https://cloud.example.org/").as_str(),
            "cloud.example.org"
        );
        assert_eq!(
            host("HTTP://cloud.example.org").as_str(),
            "cloud.example.org"
        );
        assert_eq!(host("cloud.example.org.").as_str(), "cloud.example.org");
        assert_eq!(host("cloud.example.org:443").as_str(), "cloud.example.org");
        assert_eq!(
            host("cloud.example.org:8443").as_str(),
            "cloud.example.org:8443"
        );
        assert_eq!(host(" a.test ").as_str(), "a.test");
        assert_eq!(host("localhost:9200").as_str(), "localhost:9200");
    }

    #[test]
    fn internationalised_hosts_become_punycode() {
        assert_eq!(host("bücher.example").as_str(), "xn--bcher-kva.example");
        // Two spellings of one name are one host.
        assert_eq!(host("BÜCHER.example"), host("xn--bcher-kva.example"));
    }

    // `strip_scheme` used to slice the text at byte 7 and 8, which is
    // inside the second `é` of the first name and inside the `é` of the
    // second: a panic in the request's task, reachable by anyone through
    // `POST /ocm/shares`, `/ocm/invite-accepted` and `/ocm/notifications`
    // (`bücher.example` above happens to have boundaries at both).
    #[test]
    fn a_host_with_a_character_across_the_scheme_length_is_read_not_sliced() {
        assert_eq!(host("société.example").as_str(), "xn--socit-esab.example");
        assert_eq!(host("abcdefé.example").as_str(), "xn--abcdef-gva.example");
        assert_eq!(
            FederatedAddress::parse("x@société.example")
                .unwrap()
                .host
                .as_str(),
            "xn--socit-esab.example"
        );
        // Every length up to and past both schemes, each ending inside a
        // two-byte and inside a four-byte character.
        for wide in ["é", "𝒳"] {
            for lead in 0..=9 {
                let text = format!("{}{wide}.example", "a".repeat(lead));
                let _ = OcmHost::parse(&text);
                let _ = FederatedAddress::parse(&format!("x@{text}"));
                let _ = Invite::parse(&format!("token@{text}"));
            }
        }
        // A scheme is still dropped when it is there.
        assert_eq!(
            host("https://société.example").as_str(),
            "xn--socit-esab.example"
        );
    }

    #[test]
    fn host_parts_are_exposed() {
        let h = host("cloud.example.org:8443");
        assert_eq!(h.hostname(), "cloud.example.org");
        assert_eq!(h.port(), Some(8443));
        assert!(!h.is_ip_literal());
        assert_eq!(host("cloud.example.org").port(), None);
    }

    #[test]
    fn ip_literals_parse_and_are_flagged() {
        let v4 = host("127.0.0.1:8086");
        assert!(v4.is_ip_literal());
        assert_eq!(v4.hostname(), "127.0.0.1");
        let v6 = host("[::1]:8086");
        assert!(v6.is_ip_literal());
        assert_eq!(v6.hostname(), "[::1]");
        assert_eq!(v6.port(), Some(8086));
        assert_eq!(host("[0:0:0:0:0:0:0:1]").as_str(), "[::1]");
    }

    // A host is a name and a port. Anything that could redirect the
    // request (user-info, a path) or smuggle a second host is refused
    // where a host is expected.
    #[test]
    fn anything_beyond_host_and_port_is_refused() {
        for bad in [
            "",
            "   ",
            "cloud.example.org/path",
            "cloud.example.org/?x=1",
            "user@cloud.example.org",
            "cloud.example.org:",
            "cloud.example.org:0",
            "cloud.example.org:99999",
            "cloud.example.org:80a",
            "cloud..example.org",
            "-cloud.example.org",
            "cloud_.example.org",
            "cloud example.org",
            "cloud.example.org#frag",
            "[::1",
            "[::1]x",
            "::1",
            "ftp://cloud.example.org",
            "https://",
        ] {
            assert!(
                OcmHost::parse(bad).is_err(),
                "{bad:?} must not parse as a host"
            );
        }
    }

    // Each of these is 127.0.0.1 or 10.0.0.7 to a URL parser and a
    // well-formed DNS label to a label check. They used to parse as a
    // name, were not flagged as an address, and were dialled without the
    // public-address check (the HTTP client does not resolve an address).
    #[test]
    fn a_name_a_url_parser_reads_as_an_address_is_not_a_host() {
        for bad in [
            "2130706433",
            "0x7f000001",
            "0X7F000001",
            "127.1",
            "0177.0.0.1",
            "167772167",
            "0xa000007",
            "10.0.7",
            "0x7f.0.0.1",
            "partner.example.0x",
            "partner.example.7",
            "2130706433:8443",
            "https://2130706433/",
        ] {
            assert_eq!(
                OcmHost::parse(bad),
                Err(OcmAddressError::InvalidHost),
                "{bad:?} must not parse as a host"
            );
            assert!(
                FederatedAddress::parse(&format!("x@{bad}")).is_err(),
                "{bad:?}"
            );
        }
        // The dotted quad stays (the operator's list and a test rig name
        // such hosts), and is known for what it is.
        assert!(host("10.0.0.7:8080").is_ip_literal());
        assert!(host("127.0.0.1").is_ip_literal());
        // Full-width digits become ASCII ones before the check.
        assert!(host("１２７.0.0.1").is_ip_literal());
        assert!(OcmHost::parse("２１３０７０６４３３").is_err());
        // A label that only starts with digits, or holds some, is a name.
        for name in ["7.example", "0x7f.example", "cloud9.example", "1e100.net"] {
            assert!(!host(name).is_ip_literal(), "{name}");
        }
    }

    #[test]
    fn similar_hosts_are_different_hosts() {
        assert_ne!(host("cloud.example.org"), host("evil-cloud.example.org"));
        assert_ne!(
            host("cloud.example.org"),
            host("cloud.example.org.evil.test")
        );
        assert_ne!(host("cloud.example.org"), host("cloud.example.org:8443"));
    }

    #[test]
    fn addresses_split_at_the_last_at_sign() {
        let a = FederatedAddress::parse("alice@cloud.example.org").unwrap();
        assert_eq!(a.identifier, "alice");
        assert_eq!(a.host.as_str(), "cloud.example.org");

        // OpenCloud embeds the identity provider in the user id.
        let oc = FederatedAddress::parse(
            "4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example.org@cloud.example.org",
        )
        .unwrap();
        assert_eq!(
            oc.identifier,
            "4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example.org"
        );
        assert_eq!(oc.host.as_str(), "cloud.example.org");
        assert_eq!(
            oc.to_string(),
            "4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example.org@cloud.example.org"
        );
    }

    #[test]
    fn address_hosts_lose_scheme_and_path() {
        // Nextcloud sends the scheme, sometimes a trailing slash or the
        // sub-directory it is installed under.
        for raw in [
            "bob@https://nc.example.org",
            "bob@https://nc.example.org/",
            "bob@nc.example.org/nextcloud",
            "bob@HTTPS://NC.example.org/index.php",
        ] {
            let a = FederatedAddress::parse(raw).unwrap();
            assert_eq!(a.identifier, "bob", "{raw}");
            assert_eq!(a.host.as_str(), "nc.example.org", "{raw}");
        }
        let mail = FederatedAddress::parse("bob@mail.example@nc.example.org:8443").unwrap();
        assert_eq!(mail.identifier, "bob@mail.example");
        assert_eq!(mail.host.as_str(), "nc.example.org:8443");
    }

    #[test]
    fn malformed_addresses_are_refused() {
        for bad in [
            "",
            "alice",
            "@cloud.example.org",
            "alice@",
            "alice@https://",
            "alice@bad host",
            "ali\nce@cloud.example.org",
        ] {
            assert!(FederatedAddress::parse(bad).is_err(), "{bad:?}");
        }
        let long = format!("{}@cloud.example.org", "a".repeat(MAX_IDENTIFIER_LEN + 1));
        assert_eq!(
            FederatedAddress::parse(&long),
            Err(OcmAddressError::TooLong)
        );
    }

    #[test]
    fn invites_round_trip_through_the_invite_string() {
        let invite = Invite {
            token: "dG9rZW4tMTIzNDU2Nzg5MA".to_string(),
            host: host("a.test:8193"),
        };
        let encoded = invite.encode();
        assert!(!encoded.contains('='));
        assert_eq!(Invite::parse(&encoded).unwrap(), invite);
    }

    #[test]
    fn invites_are_read_in_every_form_peers_produce() {
        let want = Invite {
            token: "3f4a1c9e-7c8d-4d4e-9a52-5f3d5b0f8a11".to_string(),
            host: host("cloud.example.org"),
        };
        let plain = "3f4a1c9e-7c8d-4d4e-9a52-5f3d5b0f8a11@cloud.example.org";
        assert_eq!(Invite::parse(plain).unwrap(), want);
        // OpenCloud's web app copies standard, padded base64.
        let standard = base64::engine::general_purpose::STANDARD.encode(plain);
        assert_eq!(Invite::parse(&standard).unwrap(), want);
        let url = base64::engine::general_purpose::URL_SAFE.encode(plain);
        assert_eq!(Invite::parse(&url).unwrap(), want);
        let link = "https://a.test/partners?token=3f4a1c9e-7c8d-4d4e-9a52-5f3d5b0f8a11\
                    &providerDomain=cloud.example.org";
        assert_eq!(Invite::parse(link).unwrap(), want);
        let encoded_link = "https://a.test/partners?providerDomain=https%3A%2F%2Fcloud.example.org\
                            &token=3f4a1c9e-7c8d-4d4e-9a52-5f3d5b0f8a11#x";
        assert_eq!(Invite::parse(encoded_link).unwrap(), want);
    }

    #[test]
    fn malformed_invites_are_refused() {
        for bad in [
            "",
            "not base64 at all!",
            "dG9rZW4", // decodes to "token": no host
            "token@",
            "@cloud.example.org",
            "to ken@cloud.example.org",
            "token@cloud.example.org/path",
            "https://a.test/partners?token=abc", // link without a domain
        ] {
            assert!(Invite::parse(bad).is_err(), "{bad:?}");
        }
        let long = format!("{}@cloud.example.org", "t".repeat(MAX_INVITE_TOKEN_LEN + 1));
        assert!(Invite::parse(&long).is_err());
    }
}
