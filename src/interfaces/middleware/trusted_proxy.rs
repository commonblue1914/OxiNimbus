//! Trusted-proxy CIDR list and client IP resolution.
//!
//! Set `OXICLOUD_TRUST_PROXY_CIDR` to a comma-separated list of CIDR blocks
//! whose source IPs are trusted to set `X-Forwarded-For` / `X-Real-Ip`:
//!
//! ```text
//! OXICLOUD_TRUST_PROXY_CIDR=127.0.0.1/32,10.0.0.0/8,172.16.0.0/12,::1/128
//! ```
//!
//! When the TCP peer is NOT inside one of those blocks, or no proxy header
//! is present, the client is the TCP peer. When it is, the client is found
//! in `X-Forwarded-For` by reading it **from the right**: each proxy
//! appends the address it received the request from, so the rightmost
//! entries were written by your own proxies and everything to their left
//! came from the client, which can write anything there. The client is
//! the first entry, from the right, that is not itself a trusted proxy
//! (Nextcloud reads the header the same way). Several `X-Forwarded-For`
//! lines are read as one list, in order. `X-Real-Ip` is read only when
//! there is no `X-Forwarded-For` at all.
//!
//! The leftmost entry was used until M3 phase E. Behind nginx's usual
//! `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for`, which
//! appends to whatever the client sent, that let any client name its own
//! address: past the per-address sign-in lockout and rate limits, into
//! the audit log, and past an organization's network rules. A forwarded
//! entry that is not an address (`unknown`, `unix:`) makes the client
//! UNKNOWN rather than falling back to the proxy's own address, which
//! would put every such client inside whatever range holds the proxy.
//!
//! IPv4-mapped IPv6 addresses (`::ffff:x.x.x.x`) are automatically
//! normalised to their IPv4 equivalent before CIDR lookup.

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request};
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

use crate::domain::entities::network_rules::{IpRange, normalize_ip};

// ─── CIDR list ───────────────────────────────────────────────────────────────

static TRUSTED_CIDRS: OnceLock<Vec<IpRange>> = OnceLock::new();

fn trusted_cidrs() -> &'static [IpRange] {
    TRUSTED_CIDRS.get_or_init(|| {
        let mut cidrs: Vec<IpRange> = std::env::var("OXICLOUD_TRUST_PROXY_CIDR")
            .unwrap_or_default()
            .split(',')
            .filter_map(|s| IpRange::parse_masking(s.trim()))
            .collect();

        // Backward-compat: OXICLOUD_TRUST_PROXY_HEADERS=true trusts all source IPs.
        let legacy = std::env::var("OXICLOUD_TRUST_PROXY_HEADERS")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        if legacy {
            tracing::warn!(
                "OXICLOUD_TRUST_PROXY_HEADERS is deprecated — \
                 use OXICLOUD_TRUST_PROXY_CIDR to restrict trusted proxy source IPs. \
                 Falling back to trust all IPs (0.0.0.0/0 and ::/0)."
            );
            cidrs.extend(IpRange::parse_masking("0.0.0.0/0"));
            cidrs.extend(IpRange::parse_masking("::/0"));
        }

        cidrs
    })
}

/// Whether the proxy setting trusts EVERY address of a family
/// (`0.0.0.0/0`, `::/0`, or the deprecated `OXICLOUD_TRUST_PROXY_HEADERS`).
///
/// Then every hop counts as a proxy, so a client connecting directly — or
/// through a proxy that appends to the header — can still name its own
/// address. Network rules cannot hold on such a server and refuse to.
pub fn proxies_trust_everyone() -> bool {
    trusted_cidrs().iter().any(IpRange::is_everything)
}

/// Logs the loaded CIDR list at INFO level.  Call once at startup, after the
/// tracing subscriber is initialised, to make the effective configuration
/// visible in the logs.
pub fn log_config() {
    let cidrs = trusted_cidrs();
    if cidrs.is_empty() {
        tracing::info!(
            "trusted proxy CIDRs: none — X-Forwarded-For/X-Real-Ip headers will be ignored"
        );
    } else {
        let list: Vec<String> = cidrs.iter().map(ToString::to_string).collect();
        tracing::info!("trusted proxy CIDRs: {}", list.join(", "));
        if proxies_trust_everyone() {
            tracing::warn!(
                target: "audit",
                event = "config.proxy_trusts_everyone",
                "trusted proxy CIDRs cover every address: any client can name its own \
                 address in X-Forwarded-For, and network rules refuse to work; list \
                 only your proxies' addresses in OXICLOUD_TRUST_PROXY_CIDR",
            );
        }
    }
}

/// Browser-facing origin of a request (`X-Forwarded-*`, else `Host`), in
/// [`crate::common::config::normalize_origin`] form. Selects among the
/// operator's OIDC redirect entries only (#117).
pub fn request_origin(headers: &axum::http::HeaderMap) -> Option<String> {
    let (scheme, host) = crate::interfaces::middleware::dpop::external_scheme_host(headers);
    crate::common::config::normalize_origin(&scheme, &host)
}

/// Returns `true` when `peer` falls inside one of the configured CIDR ranges.
pub fn is_trusted_proxy(peer: IpAddr) -> bool {
    in_ranges(trusted_cidrs(), peer)
}

fn in_ranges(ranges: &[IpRange], ip: IpAddr) -> bool {
    ranges.iter().any(|r| r.contains(ip))
}

// ─── IP extraction ───────────────────────────────────────────────────────────

/// Parse one forwarded entry: `203.0.113.7`, `203.0.113.7:5555`,
/// `2001:db8::7`, `[2001:db8::7]` or `[2001:db8::7]:443`.
fn parse_forwarded_ip(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(normalize_ip(ip));
    }
    if let Some(rest) = entry.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !(after.is_empty() || after.strip_prefix(':').is_some_and(is_port)) {
            return None;
        }
        return inside.parse::<IpAddr>().ok().map(normalize_ip);
    }
    let (host, port) = entry.rsplit_once(':')?;
    if !is_port(port) {
        return None;
    }
    host.parse::<std::net::Ipv4Addr>().ok().map(IpAddr::V4)
}

fn is_port(s: &str) -> bool {
    !s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Where the client's address came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    /// From `X-Forwarded-For` or `X-Real-Ip`, set by a trusted proxy.
    Forwarded(IpAddr),
    /// The TCP peer itself.
    Peer(SocketAddr),
    /// A trusted proxy sent a forwarding header that names no address.
    Unusable,
    /// No connection info at all (a request built in a test).
    NoPeer,
}

/// The rule in the module doc, against an explicit trusted list.
fn resolve_with(trusted: &[IpRange], headers: &HeaderMap, peer: Option<SocketAddr>) -> Resolved {
    let Some(peer) = peer else {
        return Resolved::NoPeer;
    };
    if !in_ranges(trusted, peer.ip()) {
        return Resolved::Peer(peer);
    }

    let mut seen_entry = false;
    let mut leftmost_trusted: Option<IpAddr> = None;
    for value in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(value) = value.to_str() else {
            return Resolved::Unusable;
        };
        for entry in value.rsplit(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            seen_entry = true;
            match parse_forwarded_ip(entry) {
                Some(ip) if in_ranges(trusted, ip) => leftmost_trusted = Some(ip),
                Some(ip) => return Resolved::Forwarded(ip),
                None => return Resolved::Unusable,
            }
        }
    }
    if seen_entry {
        // Every hop was one of our proxies: the request started inside.
        return leftmost_trusted.map_or(Resolved::Unusable, Resolved::Forwarded);
    }

    if let Some(real) = headers.get("x-real-ip") {
        let real = real.to_str().ok().map(str::trim).unwrap_or("");
        if !real.is_empty() {
            return parse_forwarded_ip(real).map_or(Resolved::Unusable, Resolved::Forwarded);
        }
    }
    Resolved::Peer(peer)
}

fn resolve(headers: &HeaderMap, peer: Option<SocketAddr>) -> Resolved {
    resolve_with(trusted_cidrs(), headers, peer)
}

fn peer_of<B>(req: &Request<B>) -> Option<SocketAddr> {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0)
}

/// The client's address, or `None` when it cannot be known (see
/// [`Resolved::Unusable`]). What an address-based decision — a network
/// rule — must use: never the text form, which says `unknown` for both.
pub fn client_addr(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    match resolve(headers, peer) {
        Resolved::Forwarded(ip) => Some(ip),
        Resolved::Peer(p) => Some(normalize_ip(p.ip())),
        Resolved::Unusable | Resolved::NoPeer => None,
    }
}

/// [`client_addr`] for a whole request.
pub fn client_addr_of<B>(req: &Request<B>) -> Option<IpAddr> {
    client_addr(req.headers(), peer_of(req))
}

/// Resolve the effective client IP for a request.
///
/// * `include_port` — when `true` the returned string for direct (non-proxied)
///   connections includes the port, e.g. `"127.0.0.1:12345"`.  Pass `false`
///   for contexts that only need the bare IP (e.g. rate-limiting keys).
pub fn client_ip<B>(req: &Request<B>, include_port: bool) -> String {
    client_ip_from_parts(req.headers(), peer_of(req), include_port)
}

/// A resolved client address that renders without allocating a `String`.
/// [`std::fmt::Display`] renders it directly into the caller's buffer (the
/// tracing span's field storage), so the per-request span factory does not
/// materialize an intermediate `String` on every request
/// (benches/ROUND13.md §H2). Bytes rendered are identical to
/// [`client_ip`]/[`client_ip_from_parts`].
pub enum ClientIpDisplay {
    /// Proxy-forwarded client address.
    Forwarded(IpAddr),
    /// Direct TCP peer, rendered with the port.
    PeerWithPort(SocketAddr),
    /// Direct TCP peer, rendered as the bare IP.
    PeerIp(IpAddr),
    /// No connection info, or a forwarding header that names no address.
    Unknown,
}

impl std::fmt::Display for ClientIpDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientIpDisplay::Forwarded(ip) | ClientIpDisplay::PeerIp(ip) => write!(f, "{ip}"),
            ClientIpDisplay::PeerWithPort(addr) => write!(f, "{addr}"),
            ClientIpDisplay::Unknown => f.write_str("unknown"),
        }
    }
}

/// Allocation-free twin of [`client_ip_from_parts`].
pub fn client_ip_display_from_parts(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    include_port: bool,
) -> ClientIpDisplay {
    match resolve(headers, peer) {
        Resolved::Forwarded(ip) => ClientIpDisplay::Forwarded(ip),
        Resolved::Peer(p) if include_port => ClientIpDisplay::PeerWithPort(p),
        Resolved::Peer(p) => ClientIpDisplay::PeerIp(p.ip()),
        Resolved::Unusable | Resolved::NoPeer => ClientIpDisplay::Unknown,
    }
}

/// Allocation-free twin of [`client_ip`] for the request-span factory.
pub fn client_ip_display<B>(req: &Request<B>, include_port: bool) -> ClientIpDisplay {
    client_ip_display_from_parts(req.headers(), peer_of(req), include_port)
}

/// Same as [`client_ip`], but operates on already-extracted parts (headers
/// plus an optional TCP peer).  Handlers that don't take a full `Request<B>`,
/// e.g. those that consume the body via `Json<…>`, can still derive a stable
/// client identifier with this entry point.
pub fn client_ip_from_parts(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    include_port: bool,
) -> String {
    client_ip_display_from_parts(headers, peer, include_port).to_string()
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn ranges(list: &[&str]) -> Vec<IpRange> {
        list.iter()
            .map(|s| IpRange::parse_masking(s).unwrap())
            .collect()
    }

    fn peer(s: &str) -> Option<SocketAddr> {
        Some(SocketAddr::new(s.parse().unwrap(), 40000))
    }

    fn xff(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn fwd(s: &str) -> Resolved {
        Resolved::Forwarded(s.parse().unwrap())
    }

    // Regression pin (M3 phase E): the client used to be the LEFTMOST
    // X-Forwarded-For entry. nginx's `$proxy_add_x_forwarded_for` appends
    // the real address to whatever the client sent, so a client sending
    // `X-Forwarded-For: 10.9.9.9` arrived as `10.9.9.9, <real>` and became
    // 10.9.9.9 — past the per-address sign-in lockout, the rate limits,
    // the audit log and any IP allow list.
    #[test]
    fn a_client_cannot_name_its_own_address_through_an_appending_proxy() {
        let trusted = ranges(&["127.0.0.0/8"]);
        let h = xff(&["10.9.9.9, 203.0.113.7"]);
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            fwd("203.0.113.7")
        );
    }

    #[test]
    fn a_chain_of_our_own_proxies_is_skipped() {
        let trusted = ranges(&["127.0.0.0/8", "10.0.0.0/8"]);
        let h = xff(&["198.51.100.1, 203.0.113.7, 10.0.0.5"]);
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            fwd("203.0.113.7")
        );
    }

    #[test]
    fn several_header_lines_are_one_list_in_order() {
        let trusted = ranges(&["127.0.0.0/8", "10.0.0.0/8"]);
        // The client's own line first, the proxies' lines after it.
        let h = xff(&["10.9.9.9", "203.0.113.7", "10.0.0.5"]);
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            fwd("203.0.113.7")
        );
    }

    #[test]
    fn a_request_that_never_left_our_network_is_its_first_hop() {
        let trusted = ranges(&["10.0.0.0/8"]);
        let h = xff(&["10.1.1.1, 10.0.0.5"]);
        assert_eq!(
            resolve_with(&trusted, &h, peer("10.0.0.9")),
            fwd("10.1.1.1")
        );
    }

    #[test]
    fn headers_from_an_untrusted_peer_are_ignored() {
        let trusted = ranges(&["127.0.0.0/8"]);
        let mut h = xff(&["203.0.113.7"]);
        h.insert("x-real-ip", HeaderValue::from_static("203.0.113.8"));
        let p = peer("192.0.2.50");
        assert_eq!(resolve_with(&trusted, &h, p), Resolved::Peer(p.unwrap()));
        assert_eq!(resolve_with(&[], &h, p), Resolved::Peer(p.unwrap()));
    }

    #[test]
    fn an_entry_that_is_not_an_address_makes_the_client_unknown() {
        // Not the proxy's address: that would put the client inside
        // whatever range holds the proxy.
        let trusted = ranges(&["127.0.0.0/8"]);
        for bad in ["unknown", "unix:", "203.0.113.7:notaport", "[2001:db8::1"] {
            let h = xff(&[bad]);
            assert_eq!(
                resolve_with(&trusted, &h, peer("127.0.0.1")),
                Resolved::Unusable,
                "{bad}"
            );
        }
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"203.0.113.7\xff").unwrap(),
        );
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            Resolved::Unusable
        );
        let mut h = HeaderMap::new();
        h.insert("x-real-ip", HeaderValue::from_static("garbage"));
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            Resolved::Unusable
        );
    }

    #[test]
    fn entries_with_ports_and_brackets_are_read() {
        let trusted = ranges(&["127.0.0.0/8"]);
        for (entry, want) in [
            ("203.0.113.7:5555", "203.0.113.7"),
            ("[2001:db8::7]:443", "2001:db8::7"),
            ("[2001:db8::7]", "2001:db8::7"),
            ("2001:db8::7", "2001:db8::7"),
            ("::ffff:203.0.113.7", "203.0.113.7"),
        ] {
            let h = xff(&[entry]);
            assert_eq!(
                resolve_with(&trusted, &h, peer("127.0.0.1")),
                fwd(want),
                "{entry}"
            );
        }
    }

    #[test]
    fn x_real_ip_counts_only_without_x_forwarded_for() {
        let trusted = ranges(&["127.0.0.0/8"]);
        let mut h = HeaderMap::new();
        h.insert("x-real-ip", HeaderValue::from_static("203.0.113.8"));
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            fwd("203.0.113.8")
        );
        h.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(
            resolve_with(&trusted, &h, peer("127.0.0.1")),
            fwd("203.0.113.7")
        );
    }

    #[test]
    fn an_empty_forwarding_header_is_no_header() {
        let trusted = ranges(&["127.0.0.0/8"]);
        let h = xff(&[" , "]);
        let p = peer("127.0.0.1");
        assert_eq!(resolve_with(&trusted, &h, p), Resolved::Peer(p.unwrap()));
    }

    #[test]
    fn the_text_form_keeps_its_shape() {
        // Rate-limit keys, lockout keys and the request span read this.
        assert_eq!(
            ClientIpDisplay::Forwarded("203.0.113.7".parse().unwrap()).to_string(),
            "203.0.113.7"
        );
        assert_eq!(
            ClientIpDisplay::PeerWithPort("127.0.0.1:12345".parse().unwrap()).to_string(),
            "127.0.0.1:12345"
        );
        assert_eq!(ClientIpDisplay::Unknown.to_string(), "unknown");
        assert_eq!(
            client_ip_from_parts(&HeaderMap::new(), None, false),
            "unknown"
        );
    }
}
