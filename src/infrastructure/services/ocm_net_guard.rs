//! Which network addresses the server may call on a partner's behalf.
//!
//! A partner host is a name an organization's administrator typed. On a
//! shared server that administrator is not the operator, so the name must
//! not be a way to make the server call its own network: the database,
//! the cloud metadata service, the admin port of a neighbouring machine.
//! This module is the single place that decides, and it decides on the
//! ADDRESS the name resolves to, at the moment of connecting:
//!
//! * [`is_public_address`] classifies one address;
//! * [`PublicOnlyResolver`] is the DNS resolver the partner HTTP client
//!   uses: it resolves the name once, refuses the whole request when ANY
//!   of its addresses is not public, and hands the connector exactly the
//!   addresses it checked. There is no second lookup, so a name that
//!   answers "public" to a check and "private" to the connection (DNS
//!   rebinding) has nothing to exploit.
//!
//! The resolver is not consulted for an IP literal: the connector goes
//! straight to the address. So an address must never reach it as a public
//! host, in any spelling the URL parser reads as one (`2130706433`,
//! `0x7f000001` and `127.1` are all 127.0.0.1). Two locks see to that:
//! `OcmHost` does not parse such a name, and the client asks the URL
//! parser what it reads the host as before it builds a public request
//! (`ocm_http::public_url`).
//!
//! The same holds for the other address a stranger can put in front of the
//! server: the document an AI app publishes about itself
//! (`ai_client_metadata.rs`). Both build their client with
//! [`client_builder`].
//!
//! See `docs/architecture/partner-sharing.md` § Outbound calls.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use bytes::{Bytes, BytesMut};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// Whether `ip` is an ordinary, globally routable unicast address.
///
/// Everything else is refused: loopback, private (RFC 1918), carrier-grade
/// NAT, link-local (which includes the cloud metadata address
/// 169.254.169.254), unique-local, multicast, unspecified, the
/// documentation and benchmarking ranges, and every IPv6 form that merely
/// wraps one of those IPv4 addresses.
pub fn is_public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                    // 0.0.0.0/8 "this network"
        || a == 10                              // 10.0.0.0/8 private
        || a == 127                             // 127.0.0.0/8 loopback
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10 carrier-grade NAT
        || (a == 169 && b == 254)               // 169.254.0.0/16 link-local, metadata
        || (a == 172 && (16..=31).contains(&b)) // 172.16.0.0/12 private
        || (a == 192 && b == 168)               // 192.168.0.0/16 private
        || (a == 192 && b == 0 && c == 0)       // 192.0.0.0/24 protocol assignments
        || (a == 192 && b == 0 && c == 2)       // 192.0.2.0/24 documentation
        || (a == 192 && b == 88 && c == 99)     // 192.88.99.0/24 6to4 relay anycast
        || (a == 198 && (18..=19).contains(&b)) // 198.18.0.0/15 benchmarking
        || (a == 198 && b == 51 && c == 100)    // 198.51.100.0/24 documentation
        || (a == 203 && b == 0 && c == 113)     // 203.0.113.0/24 documentation
        || a >= 224) // 224.0.0.0/4 multicast, 240.0.0.0/4 reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    // Forms that carry an IPv4 address are as public as that address.
    if let Some(v4) = embedded_v4(&ip) {
        return is_public_v4(v4);
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || (seg[0] & 0xfe00) == 0xfc00          // fc00::/7 unique local
        || (seg[0] & 0xffc0) == 0xfe80          // fe80::/10 link-local
        || (seg[0] & 0xffc0) == 0xfec0          // fec0::/10 site-local (deprecated)
        || (seg[0] & 0xff00) == 0xff00          // ff00::/8 multicast
        || (seg[0] == 0x2001 && seg[1] == 0x0db8) // 2001:db8::/32 documentation
        || (seg[0] == 0x2001 && seg[1] == 0)    // 2001::/32 Teredo
        || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 1) // 64:ff9b:1::/48 local NAT64
        || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0) // 100::/64 discard
        // The rest of ::/8 is reserved; nothing routable lives there.
        || (seg[0] & 0xff00) == 0)
}

/// The IPv4 address an IPv6 address stands for, when it is one of the
/// translation or transition forms: IPv4-mapped (`::ffff:a.b.c.d`),
/// IPv4-compatible (`::a.b.c.d`), NAT64 (`64:ff9b::a.b.c.d`) and 6to4
/// (`2002:AABB:CCDD::`).
fn embedded_v4(ip: &Ipv6Addr) -> Option<Ipv4Addr> {
    let seg = ip.segments();
    let low = || {
        Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        )
    };
    if seg[..5] == [0, 0, 0, 0, 0] && seg[5] == 0xffff {
        return Some(low());
    }
    if seg[..6] == [0, 0, 0, 0, 0, 0] && (seg[6] != 0 || seg[7] > 1) {
        return Some(low());
    }
    if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0] {
        return Some(low());
    }
    if seg[0] == 0x2002 {
        return Some(Ipv4Addr::new(
            (seg[1] >> 8) as u8,
            seg[1] as u8,
            (seg[2] >> 8) as u8,
            seg[2] as u8,
        ));
    }
    None
}

/// A lookup the guard refused. Carried inside the HTTP client's error so
/// the caller can tell "refused by policy" from "unreachable" in the
/// audit log, without telling the tenant which it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardRefusal {
    /// The name resolved to at least one address that is not public.
    NonPublicAddress,
    /// The name did not resolve to any address.
    NoAddress,
}

impl fmt::Display for GuardRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NonPublicAddress => "the host resolves to an address that is not public",
            Self::NoAddress => "the host does not resolve to an address",
        })
    }
}

impl std::error::Error for GuardRefusal {}

/// Keep `addrs` only when every one of them is public. One private record
/// among public ones refuses them all: a connector that falls back from a
/// failing public address to the next record must not land on a private
/// one.
pub fn check_resolved(addrs: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, GuardRefusal> {
    if addrs.is_empty() {
        return Err(GuardRefusal::NoAddress);
    }
    if addrs.iter().any(|a| !is_public_address(a.ip())) {
        return Err(GuardRefusal::NonPublicAddress);
    }
    Ok(addrs)
}

/// DNS for the partner HTTP client: the system resolver, filtered by
/// [`check_resolved`].
#[derive(Debug, Default, Clone, Copy)]
pub struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let checked = check_resolved(found)?;
            Ok(Box::new(checked.into_iter()) as Addrs)
        })
    }
}

/// Whether `error` (from the partner HTTP client) was caused by the guard.
pub fn refusal_in(error: &(dyn std::error::Error + 'static)) -> Option<GuardRefusal> {
    let mut current = Some(error);
    while let Some(e) = current {
        if let Some(refusal) = e.downcast_ref::<GuardRefusal>() {
            return Some(refusal.clone());
        }
        current = e.source();
    }
    None
}

/// The start of every HTTP client for an address the server was handed:
/// straight there and nowhere else. `guarded`: public hosts over HTTPS
/// only.
pub fn client_builder(guarded: bool) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .https_only(guarded);
    if guarded {
        builder.dns_resolver(Arc::new(PublicOnlyResolver))
    } else {
        builder
    }
}

#[derive(Debug)]
pub enum BodyError {
    TooLarge,
    Transport(reqwest::Error),
}

/// An answer's body, if it is no longer than `cap`.
pub async fn read_capped(mut response: reqwest::Response, cap: usize) -> Result<Bytes, BodyError> {
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(BodyError::TooLarge);
    }
    let mut body = BytesMut::new();
    while let Some(chunk) = response.chunk().await.map_err(BodyError::Transport)? {
        if body.len() + chunk.len() > cap {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public(s: &str) -> bool {
        is_public_address(s.parse().unwrap())
    }

    #[test]
    fn ordinary_internet_addresses_are_public() {
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.1",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2a00:1450:4001:81b::200e",
            "2001:4860:4860::8888",
        ] {
            assert!(public(ip), "{ip} should be public");
        }
    }

    // Each of these is a way to reach the server's own machine or network.
    // A regression here is a hole a tenant administrator can drive the
    // server through, so every range is named.
    #[test]
    fn internal_and_special_addresses_are_refused() {
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "10.255.255.255",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.1.2.3",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.7",
            "203.0.113.7",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "64:ff9b:1::1",
            "100::1",
        ] {
            assert!(!public(ip), "{ip} must be refused");
        }
    }

    // An IPv6 address that only wraps an IPv4 one reaches that IPv4
    // address through the kernel or a translator, so the wrapper must not
    // launder it.
    #[test]
    fn ipv6_wrappers_of_internal_ipv4_are_refused() {
        for ip in [
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:192.168.0.1",
            "::127.0.0.1",
            "::10.1.2.3",
            "64:ff9b::10.0.0.1",
            "64:ff9b::127.0.0.1",
            "2002:7f00:0001::1",
            "2002:0a00:0001::1",
            "2002:c0a8:0101::1",
        ] {
            assert!(!public(ip), "{ip} must be refused");
        }
        // The same wrappers around a public address stay public.
        assert!(public("::ffff:8.8.8.8"));
        assert!(public("64:ff9b::8.8.8.8"));
        assert!(public("2002:0808:0808::1"));
    }

    #[test]
    fn one_private_record_refuses_the_whole_answer() {
        let public_addr: SocketAddr = "93.184.216.34:0".parse().unwrap();
        let private_addr: SocketAddr = "10.0.0.5:0".parse().unwrap();
        assert_eq!(check_resolved(vec![public_addr]), Ok(vec![public_addr]));
        assert_eq!(
            check_resolved(vec![public_addr, private_addr]),
            Err(GuardRefusal::NonPublicAddress)
        );
        assert_eq!(
            check_resolved(vec![private_addr]),
            Err(GuardRefusal::NonPublicAddress)
        );
        assert_eq!(check_resolved(vec![]), Err(GuardRefusal::NoAddress));
    }

    #[tokio::test]
    async fn the_resolver_refuses_names_that_point_at_this_machine() {
        // `localhost` resolves without the network, to loopback only.
        let name: Name = "localhost".parse().unwrap();
        let error = PublicOnlyResolver
            .resolve(name)
            .await
            .err()
            .expect("localhost must be refused");
        assert_eq!(
            refusal_in(error.as_ref()),
            Some(GuardRefusal::NonPublicAddress)
        );
    }
}
