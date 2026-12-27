//! The one way this server calls a partner organization.
//!
//! Every outbound Open Cloud Mesh request goes through [`OcmHttp`]: the
//! discovery fetch, the share offer, and the WebDAV calls for a share a
//! member received. Nothing else in the tree builds a URL from a partner's
//! name, which is what lets the rules below hold everywhere:
//!
//! * **Three routes, chosen per request from the partner's host.**
//!   - *Listed by the operator* (`OXICLOUD_OCM_INTERNAL_HOSTS`): reached
//!     as named, over HTTPS or, when listed with `http://`, plain HTTP.
//!   - *Another organization on this server* (multi-tenant mode, the name
//!     belongs to another tenant and carries this server's public port):
//!     the request is sent to this process's own listener with the
//!     partner's name in `Host`. It never leaves the machine, so it works
//!     behind NAT and where the public name resolves to a private
//!     address. The tenant layer on the way in treats it like any other
//!     request for that organization.
//!   - *Everything else* is public: HTTPS on port 443 to a DNS name whose
//!     every address is globally routable
//!     ([`super::ocm_net_guard::PublicOnlyResolver`]). An IP literal or
//!     another port is refused before a request exists, and so is any
//!     name the URL parser reads as an address ([`public_url`]): the
//!     connector does not ask the resolver about an address.
//! * **No proxy, no redirects.** A redirect would be a partner choosing
//!   our next destination; the environment's proxy would resolve the name
//!   somewhere the guard cannot see.
//! * **Bounded** ([`Timeouts`]). Connect 5 s; control calls 10 s in total
//!   (OpenCloud's own client gives us 10 s, and a member's click waits on
//!   this). File transfers have no total limit: a download gives up after
//!   30 s without a byte, an upload after 30 s in which no byte could be
//!   passed on, and then waits at most 2 min for the partner's answer
//!   ([`OcmHttp::put`]). Answers are read up to a fixed size and then
//!   dropped.
//! * **A call to another organization here says who makes it.** It
//!   arrives from this machine's own address like every other such call,
//!   so it carries the calling organization and a token made at start
//!   that only this process knows ([`OcmHttp::same_server_caller`]); the
//!   doors count such a caller by organization instead of by address.
//! * **Refusals are audited** as `ocm.egress_refused`, with the reason and
//!   the host, and reach the tenant only as "could not reach".
//! * **A call that failed says why in the server's log**
//!   ([`transport_error`]): the callers fold most causes into "could not
//!   be reached", and an operator has to tell a wrong name from a closed
//!   port or a certificate nobody here trusts.
//!
//! See `docs/architecture/partner-sharing.md` § Outbound calls.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures::Stream;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, RequestBuilder, Response};
use serde_json::Value;
use uuid::Uuid;

use super::ocm_net_guard::{GuardRefusal, PublicOnlyResolver, refusal_in};
use super::ocm_secrets::{hash_secret, hashes_equal, new_token};
use crate::application::ports::tenant_ports::{TenantDirectoryPort, normalize_hostname};
use crate::application::services::ocm_address::OcmHost;
use crate::application::services::ocm_dav_xml::PROPFIND_BODY;
use crate::application::services::ocm_wire::{self, PeerDiscovery, WireError};
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantState;

/// The most a control answer (discovery, share offer) may weigh.
pub const CONTROL_LIMIT: usize = 64 * 1024;
/// The most a folder listing may weigh.
pub const LISTING_LIMIT: usize = 4 * 1024 * 1024;

/// How long a call to a partner may take.
///
/// A value the client is built with, not constants: a test shortens them
/// and proves each one in a fraction of a second, without a global that
/// another test running beside it would see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Opening the connection.
    pub connect: Duration,
    /// A control call (discovery, an offer, a listing), start to end.
    pub control: Duration,
    /// A transfer in which nothing moves: no byte of a download arrives,
    /// or no byte of an upload can be passed on. Not a limit on the whole
    /// transfer, which has none.
    pub silence: Duration,
    /// The partner's answer to an upload, counted from its last byte.
    /// Longer than `silence`: the partner hashes, scans and stores the
    /// file before it answers.
    pub answer: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            control: Duration::from_secs(10),
            silence: Duration::from_secs(30),
            answer: Duration::from_secs(120),
        }
    }
}

/// On a call to another organization of this server: a token only this
/// process knows, and the id of the organization that makes the call.
/// Never sent to any other destination. See
/// [`OcmHttp::same_server_caller`].
const LOOP_TOKEN_HEADER: &str = "x-oxicloud-ocm-loop";
const LOOP_FROM_HEADER: &str = "x-oxicloud-ocm-from";

/// What a peer sees in `User-Agent`. The product, without a version: a
/// version is one more thing to fingerprint and nothing a peer needs.
const USER_AGENT: &str = "OxiNimbus";

// ── The operator's list ─────────────────────────────────────────────────

/// One entry of `OXICLOUD_OCM_INTERNAL_HOSTS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalHost {
    /// The organization the entry is for. `None` (single-tenant mode
    /// only): the one organization there is.
    pub tenant: Option<Uuid>,
    pub host: OcmHost,
    pub plain_http: bool,
}

/// Parse `OXICLOUD_OCM_INTERNAL_HOSTS`: entries separated by commas or
/// white space, each `[<organization id>=][http://]host[:port]`.
///
/// Strict, and read once at boot, because a typo here must not silently
/// become "no exception": an entry that does not parse stops the server
/// with the entry named. On a multi-tenant server every entry must say
/// which organization it is for. An exception for all of them would let
/// any organization's administrator aim the server at that address.
pub fn parse_internal_hosts(raw: &str, multi_tenant: bool) -> Result<Vec<InternalHost>, String> {
    let mut out = Vec::new();
    for entry in raw
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|e| !e.is_empty())
    {
        let (tenant, rest) = match entry.split_once('=') {
            Some((id, rest)) => {
                let id = Uuid::parse_str(id)
                    .map_err(|_| format!("`{entry}`: `{id}` is not an organization id (a UUID)"))?;
                (Some(id), rest)
            }
            None => (None, entry),
        };
        if multi_tenant && tenant.is_none() {
            return Err(format!(
                "`{entry}`: on a multi-tenant server an entry names its organization, \
                 as `<organization id>={entry}`"
            ));
        }
        let (plain_http, authority) = match rest.strip_prefix("http://") {
            Some(a) => (true, a),
            None => (false, rest.strip_prefix("https://").unwrap_or(rest)),
        };
        if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
            return Err(format!("`{entry}`: expected host[:port], without a path"));
        }
        let host = OcmHost::parse(authority).map_err(|e| format!("`{entry}`: {e}"))?;
        out.push(InternalHost {
            tenant,
            host,
            plain_http,
        });
    }
    Ok(out)
}

// ── This server, as partners see it ─────────────────────────────────────

/// Where this server is reached, from outside and from itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnServer {
    /// Whether the public address is HTTPS (`OXICLOUD_BASE_URL`).
    pub https: bool,
    /// `host[:port]` of the public address. In single-tenant mode this is
    /// the organization's identity; in multi-tenant mode only its port is
    /// used (each organization has its own name).
    pub host: OcmHost,
    /// The path the application is mounted under, `""` or `/prefix`.
    pub base_path: String,
    /// Where this process accepts connections, as it can dial itself.
    pub listener: SocketAddr,
}

impl OwnServer {
    /// From `AppConfig::base_url()`, the base path and the bind address.
    pub fn new(base_url: &str, base_path: &str, bind: SocketAddr) -> Result<Self, String> {
        let url = url::Url::parse(base_url)
            .map_err(|e| format!("the public address `{base_url}` is not a URL: {e}"))?;
        let https = match url.scheme() {
            "https" => true,
            "http" => false,
            other => return Err(format!("the public address uses `{other}://`, not http(s)")),
        };
        let name = url
            .host_str()
            .ok_or_else(|| format!("the public address `{base_url}` has no host"))?;
        // `Url` drops its scheme's default port, and the host does too:
        // `http://cloud.lan` is the host `cloud.lan`. That is the form
        // every address this server publishes is read back as by a peer
        // (`ocm_wire::url_host`), and the form the operator writes for it
        // in `OXICLOUD_OCM_INTERNAL_HOSTS` (`http://cloud.lan`, reached on
        // port 80). Naming it `cloud.lan:80` here made the server call
        // itself something no address of its own ever said.
        let authority = match url.port() {
            Some(port) => format!("{name}:{port}"),
            None => name.to_string(),
        };
        let host = OcmHost::parse(&authority)
            .map_err(|e| format!("the public address `{base_url}`: {e}"))?;
        Ok(Self {
            https,
            host,
            base_path: base_path.trim_end_matches('/').to_string(),
            listener: dialable(bind),
        })
    }

    pub fn scheme(&self) -> &'static str {
        if self.https { "https" } else { "http" }
    }

    /// The OCM host of an organization served under `hostname` here: the
    /// name with this server's public port.
    pub fn host_named(&self, hostname: &str) -> Option<OcmHost> {
        let authority = match self.host.port() {
            Some(port) => format!("{hostname}:{port}"),
            None => hostname.to_string(),
        };
        OcmHost::parse(&authority).ok()
    }

    /// Refuse a public address that is not HTTPS: share secrets travel
    /// on it, and it is what partners are told to call back. The one
    /// exception is the operator's own word, this very host listed with
    /// `http://` in `OXICLOUD_OCM_INTERNAL_HOSTS` (a test rig, an
    /// intranet behind another layer). Called at boot, so the wrong
    /// address stops the server instead of failing where nobody looks.
    pub fn require_secure(&self, internal_hosts: &[InternalHost]) -> Result<(), String> {
        if self.https
            || internal_hosts
                .iter()
                .any(|entry| entry.plain_http && entry.host == self.host)
        {
            return Ok(());
        }
        Err(format!(
            "OXICLOUD_ENABLE_OCM needs OXICLOUD_BASE_URL to be https:// (it is {}). For a \
             test rig, list this host with http:// in OXICLOUD_OCM_INTERNAL_HOSTS",
            self.origin_of(&self.host),
        ))
    }

    /// `scheme://host[:port][/base]` for `host`, no trailing slash.
    pub fn origin_of(&self, host: &OcmHost) -> String {
        format!("{}://{}{}", self.scheme(), host, self.base_path)
    }
}

/// A listener bound to "any address" is reached on the loopback address
/// of the same family (an IPv6 wildcard socket here is IPv6-only).
fn dialable(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    SocketAddr::new(ip, bind.port())
}

// ── Errors ──────────────────────────────────────────────────────────────

/// Why a call to a partner produced no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OcmHttpError {
    /// Refused here, before or while connecting, by the rules above. The
    /// key is the audit `reason`.
    #[error("the address is not allowed ({0})")]
    Refused(&'static str),
    #[error("the partner did not answer in time")]
    Timeout,
    #[error("the partner could not be reached")]
    Unreachable,
    /// Something answered at that address, and the certificate it showed
    /// could not be verified: signed by an authority this server does not
    /// know (`SSL_CERT_FILE` names others), run out, or for another name.
    #[error("the partner's certificate could not be verified")]
    Certificate,
    #[error("the partner's answer was too large")]
    TooLarge,
    #[error("the partner answered {0}")]
    Status(u16),
    /// The discovery document could not be used.
    #[error("the partner's description of itself could not be used: {0}")]
    Discovery(WireError),
}

impl OcmHttpError {
    /// A stable key for audit lines and stored "last error" values.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Refused(reason) => reason,
            Self::Timeout => "timeout",
            Self::Unreachable => "unreachable",
            Self::Certificate => "certificate",
            Self::TooLarge => "answer_too_large",
            Self::Status(_) => "unexpected_status",
            Self::Discovery(WireError::Disabled) => "partner_disabled",
            Self::Discovery(_) => "discovery_unusable",
        }
    }
}

/// What the HTTP client reports, as one of ours, with the whole story in
/// the server's log.
///
/// It used to be dropped here: a certificate that did not verify, a wrong
/// name and a closed port all became "unreachable", at every log level.
/// The line names the host and the causes, never the address asked for:
/// the path of a shared item holds its share id and file names.
fn transport_error(host: &OcmHost, error: reqwest::Error) -> OcmHttpError {
    let error = error.without_url();
    let ours = match refusal_in(&error) {
        // Ours to refuse: `refused` writes the audit line for it.
        Some(GuardRefusal::NonPublicAddress) => {
            return OcmHttpError::Refused("non_public_address");
        }
        Some(GuardRefusal::NoAddress) => OcmHttpError::Unreachable,
        None if error.is_timeout() => OcmHttpError::Timeout,
        None if causes(&error).any(|cause| cause.contains(UNVERIFIED_CERTIFICATE)) => {
            OcmHttpError::Certificate
        }
        None => OcmHttpError::Unreachable,
    };
    tracing::warn!(
        target: "oxicloud::ocm",
        host = %host,
        reason = ours.reason(),
        "call to a partner host failed: {}",
        causes(&error).collect::<Vec<_>>().join(": "),
    );
    ours
}

/// How the TLS library begins every error about a certificate it would not
/// accept (`rustls::Error::InvalidCertificate`). Compared as text because
/// this package does not depend on that library itself, only through the
/// HTTP client; a test shows a bad certificate to the real client, so a
/// version that words it differently fails there.
const UNVERIFIED_CERTIFICATE: &str = "invalid peer certificate";

/// `error` and everything below it that caused it, in words.
fn causes<'a>(error: &'a (dyn std::error::Error + 'static)) -> impl Iterator<Item = String> + 'a {
    std::iter::successors(Some(error), |error| error.source()).map(ToString::to_string)
}

// ── The client ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Public,
    Internal { plain_http: bool },
    SameServer,
}

/// Which of a route's clients a call uses: they differ in what bounds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Control,
    Download,
    Upload,
}

struct Clients {
    /// Bounded as a whole.
    control: reqwest::Client,
    /// Bounded per read: the client's read timeout covers the wait for the
    /// answer's head and then starts again with every chunk of the body.
    download: reqwest::Client,
    /// Bounded by [`OcmHttp::put`] itself. The client's read timeout is
    /// ONE timer from the start of a request to the head of its answer,
    /// which for an upload is the whole transfer; it does not start again
    /// while the body is being sent. Uploads used the download client and
    /// were cut off 30 s after they began, however fast they were moving.
    upload: reqwest::Client,
}

impl Clients {
    fn build(guarded: bool, timeouts: &Timeouts) -> Result<Self, String> {
        let base = || {
            let builder = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .referer(false)
                .user_agent(USER_AGENT)
                .connect_timeout(timeouts.connect)
                .pool_idle_timeout(Duration::from_secs(30))
                .https_only(guarded);
            if guarded {
                builder.dns_resolver(Arc::new(PublicOnlyResolver))
            } else {
                builder
            }
        };
        let build = |b: reqwest::ClientBuilder| {
            b.build()
                .map_err(|e| format!("partner HTTP client could not be built: {e}"))
        };
        Ok(Self {
            control: build(base().timeout(timeouts.control))?,
            download: build(base().read_timeout(timeouts.silence))?,
            upload: build(base())?,
        })
    }

    fn pick(&self, kind: Kind) -> reqwest::Client {
        match kind {
            Kind::Control => self.control.clone(),
            Kind::Download => self.download.clone(),
            Kind::Upload => self.upload.clone(),
        }
    }
}

/// How an upload is getting on, written by its body as the HTTP client
/// takes it and read by [`OcmHttp::put`].
struct Flow {
    started: tokio::time::Instant,
    /// Milliseconds after `started` at which a chunk was last taken.
    moved_at: AtomicU64,
    /// Every announced byte has been taken.
    ended: AtomicBool,
}

impl Flow {
    fn new(length: u64) -> Self {
        Self {
            started: tokio::time::Instant::now(),
            moved_at: AtomicU64::new(0),
            ended: AtomicBool::new(length == 0),
        }
    }

    fn moved(&self, ended: bool) {
        let elapsed = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.moved_at.store(elapsed, Ordering::Relaxed);
        if ended {
            self.ended.store(true, Ordering::Relaxed);
        }
    }

    /// When to give up unless something moves first: `silence` after the
    /// last chunk while there is more to send, `answer` after it once
    /// there is not.
    fn deadline(&self, timeouts: &Timeouts) -> tokio::time::Instant {
        let limit = if self.ended.load(Ordering::Relaxed) {
            timeouts.answer
        } else {
            timeouts.silence
        };
        self.started + Duration::from_millis(self.moved_at.load(Ordering::Relaxed)) + limit
    }
}

/// An upload's body, noting on [`Flow`] every chunk the HTTP client takes.
///
/// The client asks for the next chunk only once it could write the last
/// one towards the partner, and gets one only when the member's browser
/// sent it. So a chunk taken is progress on both sides, and none taken for
/// a while means one of the two has stopped: the partner is not reading,
/// or the member is not sending.
struct Watched {
    inner: reqwest::Body,
    /// Announced bytes not yet taken. With a `Content-Length` the client
    /// stops asking when it has them all and never sees the end of the
    /// stream, so the end is counted here.
    left: u64,
    flow: Arc<Flow>,
}

impl http_body::Body for Watched {
    type Data = Bytes;
    type Error = reqwest::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        let polled = Pin::new(&mut this.inner).poll_frame(cx);
        match &polled {
            Poll::Ready(Some(Ok(frame))) => {
                let taken = frame.data_ref().map_or(0, |data| data.len() as u64);
                this.left = this.left.saturating_sub(taken);
                this.flow.moved(this.left == 0);
            }
            Poll::Ready(None) => this.flow.moved(true),
            Poll::Ready(Some(Err(_))) | Poll::Pending => {}
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// A status and a size-capped body.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Bytes,
}

impl Answer {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A file being read from a partner. Only the headers that describe the
/// bytes are kept; nothing else a partner sent travels on to a member's
/// browser.
pub struct Download {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    response: Response,
}

impl Download {
    /// The bytes, as they arrive.
    pub fn into_stream(self) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
        futures::stream::unfold(Some(self.response), |state| async move {
            let mut response = state?;
            match response.chunk().await {
                Ok(Some(chunk)) => Some((Ok(chunk), Some(response))),
                Ok(None) => None,
                Err(e) => Some((Err(std::io::Error::other(e)), None)),
            }
        })
    }
}

pub struct OcmHttp {
    own: OwnServer,
    internal_hosts: Vec<InternalHost>,
    directory: Option<Arc<dyn TenantDirectoryPort>>,
    public: Clients,
    internal: Clients,
    timeouts: Timeouts,
    /// Sent with a call to another organization here, and recognised by
    /// its hash on the way in. Made at start, kept in memory only.
    loop_token: HeaderValue,
    loop_token_hash: [u8; 32],
}

impl OcmHttp {
    /// `directory` is the tenant directory on a multi-tenant server and
    /// `None` otherwise: without it no host is "another organization
    /// here".
    pub fn new(
        own: OwnServer,
        internal_hosts: Vec<InternalHost>,
        directory: Option<Arc<dyn TenantDirectoryPort>>,
    ) -> Result<Self, String> {
        Self::with_timeouts(own, internal_hosts, directory, Timeouts::default())
    }

    /// [`Self::new`] with other limits than the usual ones.
    pub fn with_timeouts(
        own: OwnServer,
        internal_hosts: Vec<InternalHost>,
        directory: Option<Arc<dyn TenantDirectoryPort>>,
        timeouts: Timeouts,
    ) -> Result<Self, String> {
        let token = new_token();
        let mut loop_token = HeaderValue::from_str(&token)
            .map_err(|e| format!("partner HTTP client could not be built: {e}"))?;
        loop_token.set_sensitive(true);
        Ok(Self {
            own,
            internal_hosts,
            directory,
            public: Clients::build(true, &timeouts)?,
            internal: Clients::build(false, &timeouts)?,
            timeouts,
            loop_token,
            loop_token_hash: hash_secret(&token),
        })
    }

    pub fn own(&self) -> &OwnServer {
        &self.own
    }

    /// The organization of this server that sent a request with these
    /// headers through [`Route::SameServer`], or `None` for every other
    /// request.
    ///
    /// Such a call reaches the listener from this machine's own address,
    /// whichever organization makes it, so a count kept per address is
    /// one count for all of them: one organization's traffic then spends
    /// every other's budget towards the organization it calls. The
    /// organization's id alone could be claimed by anyone; the token
    /// beside it is random, made when the process starts, never stored and
    /// sent nowhere but to this listener, so only a call this process made
    /// carries it. The address is not what is trusted: a reverse proxy on
    /// the same machine has the same one.
    pub fn same_server_caller(&self, headers: &HeaderMap) -> Option<Uuid> {
        let presented = headers.get(LOOP_TOKEN_HEADER)?.to_str().ok()?;
        if !hashes_equal(&hash_secret(presented), &self.loop_token_hash) {
            return None;
        }
        Uuid::parse_str(headers.get(LOOP_FROM_HEADER)?.to_str().ok()?).ok()
    }

    /// What a call from `organization` to another organization of this
    /// server carries so that [`Self::same_server_caller`] names it.
    /// For [`Route::SameServer`] only: the token must never reach another
    /// server.
    pub(crate) fn same_server_headers(&self, organization: Uuid) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(LOOP_TOKEN_HEADER, self.loop_token.clone());
        if let Ok(from) = HeaderValue::from_str(&organization.to_string()) {
            headers.insert(LOOP_FROM_HEADER, from);
        }
        headers
    }

    fn listed(&self, host: &OcmHost) -> Option<&InternalHost> {
        let tenant = tenant_context::current().map(|t| t.as_uuid());
        self.internal_hosts
            .iter()
            .find(|entry| &entry.host == host && (entry.tenant.is_none() || entry.tenant == tenant))
    }

    /// How `host` is reached for the organization this task runs for, or
    /// why it is not.
    async fn route(&self, host: &OcmHost) -> Result<Route, OcmHttpError> {
        if let Some(entry) = self.listed(host) {
            return Ok(Route::Internal {
                plain_http: entry.plain_http,
            });
        }
        if let Some(directory) = &self.directory
            && host.port() == self.own.host.port()
            && let Some(hostname) = normalize_hostname(host.hostname())
        {
            // A directory that cannot answer is not "no such organization":
            // falling through would send a same-server call out through
            // the public rules.
            let found = directory
                .resolve_hostname(&hostname)
                .await
                .map_err(|_| OcmHttpError::Unreachable)?;
            if let Some(tenant) = found {
                if tenant_context::current() == Some(tenant.id) {
                    return Err(OcmHttpError::Refused("own_organization"));
                }
                if tenant.state != TenantState::Active {
                    return Err(OcmHttpError::Refused("organization_not_active"));
                }
                return Ok(Route::SameServer);
            }
        } else if self.directory.is_none() && host == &self.own.host {
            return Err(OcmHttpError::Refused("own_organization"));
        }
        if host.is_ip_literal() {
            return Err(OcmHttpError::Refused("ip_literal"));
        }
        if host.port().is_some() {
            return Err(OcmHttpError::Refused("port_not_443"));
        }
        Ok(Route::Public)
    }

    /// Whether a share from `host` may carry an `http://` address: only
    /// when this server would itself reach that host over plain HTTP.
    pub async fn plain_http_allowed(&self, host: &OcmHost) -> bool {
        match self.route(host).await {
            Ok(Route::Internal { plain_http }) => plain_http,
            Ok(Route::SameServer) => !self.own.https,
            _ => false,
        }
    }

    /// Whether `host` is another organization on this server.
    pub async fn is_same_server(&self, host: &OcmHost) -> bool {
        matches!(self.route(host).await, Ok(Route::SameServer))
    }

    async fn request(
        &self,
        host: &OcmHost,
        method: Method,
        path: &str,
        kind: Kind,
    ) -> Result<RequestBuilder, OcmHttpError> {
        let route = match self.route(host).await {
            Ok(route) => route,
            Err(error) => {
                refused(host, &error);
                return Err(error);
            }
        };
        if !ocm_wire::is_plain_path(path) || path.contains(' ') {
            let error = OcmHttpError::Refused("bad_path");
            refused(host, &error);
            return Err(error);
        }
        Ok(match route {
            Route::Public => {
                let url = public_url(host.as_str(), path).inspect_err(|error| {
                    refused(host, error);
                })?;
                self.public.pick(kind).request(method, url)
            }
            Route::Internal { plain_http } => {
                let scheme = if plain_http { "http" } else { "https" };
                self.internal
                    .pick(kind)
                    .request(method, format!("{scheme}://{host}{path}"))
            }
            Route::SameServer => {
                let request = self
                    .internal
                    .pick(kind)
                    .request(method, format!("http://{}{path}", self.own.listener))
                    .header(header::HOST, host.as_str());
                // Who is calling, for the count on the way in
                // (`same_server_caller`).
                match tenant_context::current() {
                    Some(tenant) => request.headers(self.same_server_headers(tenant.as_uuid())),
                    None => request,
                }
            }
        })
    }

    async fn send(
        &self,
        host: &OcmHost,
        request: RequestBuilder,
    ) -> Result<Response, OcmHttpError> {
        match request.send().await {
            Ok(response) => Ok(response),
            Err(error) => {
                let error = transport_error(host, error);
                if matches!(error, OcmHttpError::Refused(_)) {
                    refused(host, &error);
                }
                Err(error)
            }
        }
    }

    /// Fetch and read the partner's discovery document.
    ///
    /// `/.well-known/ocm` first (RFC 8615, what OpenCloud and OxiNimbus
    /// serve), then the older `/ocm-provider`. For an organization on this
    /// server the document sits under the base path, where no proxy has
    /// rewritten it.
    pub async fn discover(&self, host: &OcmHost) -> Result<PeerDiscovery, OcmHttpError> {
        let same_server = matches!(self.route(host).await, Ok(Route::SameServer));
        let paths: Vec<String> = if same_server {
            vec![format!("{}/.well-known/ocm", self.own.base_path)]
        } else {
            vec!["/.well-known/ocm".to_string(), "/ocm-provider".to_string()]
        };
        let mut last = OcmHttpError::Unreachable;
        for path in paths {
            let request = self
                .request(host, Method::GET, &path, Kind::Control)
                .await?
                .header(header::ACCEPT, "application/json");
            let answer = match self.send(host, request).await {
                Ok(response) => read_capped(host, response, CONTROL_LIMIT).await,
                Err(error) => Err(error),
            };
            match answer {
                Ok(answer) if answer.status == 200 => {
                    match ocm_wire::parse_discovery(&answer.body, host) {
                        Ok(discovery) => return Ok(discovery),
                        Err(error) => last = OcmHttpError::Discovery(error),
                    }
                }
                Ok(answer) => last = OcmHttpError::Status(answer.status),
                // A refusal, a dead host or its certificate is the same on
                // the next path.
                Err(
                    error @ (OcmHttpError::Refused(_)
                    | OcmHttpError::Timeout
                    | OcmHttpError::Certificate),
                ) => {
                    return Err(error);
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// `POST` a JSON body to an OCM endpoint of the partner.
    pub async fn post_json(
        &self,
        host: &OcmHost,
        path: &str,
        body: &Value,
    ) -> Result<Answer, OcmHttpError> {
        let request = self
            .request(host, Method::POST, path, Kind::Control)
            .await?
            .header(header::ACCEPT, "application/json")
            .json(body);
        let response = self.send(host, request).await?;
        read_capped(host, response, CONTROL_LIMIT).await
    }

    /// `PROPFIND` a shared item. `depth` 0 is the item, 1 adds a folder's
    /// children.
    pub async fn propfind(
        &self,
        host: &OcmHost,
        path: &str,
        secret: &str,
        depth: u8,
    ) -> Result<Answer, OcmHttpError> {
        let method = Method::from_bytes(b"PROPFIND").map_err(|_| OcmHttpError::Unreachable)?;
        let request = self
            .request(host, method, path, Kind::Control)
            .await?
            .headers(bearer(secret)?)
            .header("Depth", if depth == 0 { "0" } else { "1" })
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(PROPFIND_BODY);
        let response = self.send(host, request).await?;
        read_capped(host, response, LISTING_LIMIT).await
    }

    /// Start reading a file. `range` is a `Range` header value passed on
    /// from the member's browser.
    pub async fn open(
        &self,
        host: &OcmHost,
        path: &str,
        secret: &str,
        range: Option<&str>,
    ) -> Result<Download, OcmHttpError> {
        let mut request = self
            .request(host, Method::GET, path, Kind::Download)
            .await?
            .headers(bearer(secret)?);
        if let Some(range) = range.and_then(|r| HeaderValue::from_str(r).ok()) {
            request = request.header(header::RANGE, range);
        }
        let response = self.send(host, request).await?;
        let text = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        Ok(Download {
            status: response.status().as_u16(),
            content_length: response.content_length(),
            content_range: text(header::CONTENT_RANGE),
            etag: text(header::ETAG),
            last_modified: text(header::LAST_MODIFIED),
            response,
        })
    }

    /// Write a file of exactly `length` bytes.
    ///
    /// There is no limit on how long the whole upload takes: a large file
    /// on a slow line is as welcome as a small one. What ends it early is
    /// silence. While there are bytes left, [`Timeouts::silence`] without
    /// one being passed on (the partner stopped reading, or the sender
    /// stopped sending); after the last byte, [`Timeouts::answer`] without
    /// the partner's answer. Either is [`OcmHttpError::Timeout`].
    pub async fn put(
        &self,
        host: &OcmHost,
        path: &str,
        secret: &str,
        body: reqwest::Body,
        length: u64,
    ) -> Result<u16, OcmHttpError> {
        let flow = Arc::new(Flow::new(length));
        let body = reqwest::Body::wrap(Watched {
            inner: body,
            left: length,
            flow: flow.clone(),
        });
        let request = self
            .request(host, Method::PUT, path, Kind::Upload)
            .await?
            .headers(bearer(secret)?)
            .header(header::CONTENT_LENGTH, length)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(body);
        let send = self.send(host, request);
        tokio::pin!(send);
        // The deadline moves while this waits: later with every chunk, and
        // to the answer's limit with the last one, which may be the
        // shorter of the two. So it is read again at least once per
        // shortest limit, which is always before a deadline that changed
        // in the meantime can have passed.
        let step = self.timeouts.silence.min(self.timeouts.answer);
        loop {
            let wake = flow
                .deadline(&self.timeouts)
                .min(tokio::time::Instant::now() + step);
            tokio::select! {
                biased;
                response = &mut send => return Ok(response?.status().as_u16()),
                () = tokio::time::sleep_until(wake) => {
                    if flow.deadline(&self.timeouts) <= tokio::time::Instant::now() {
                        return Err(OcmHttpError::Timeout);
                    }
                }
            }
        }
    }

    /// Create a folder.
    pub async fn mkcol(
        &self,
        host: &OcmHost,
        path: &str,
        secret: &str,
    ) -> Result<u16, OcmHttpError> {
        let method = Method::from_bytes(b"MKCOL").map_err(|_| OcmHttpError::Unreachable)?;
        let request = self
            .request(host, method, path, Kind::Control)
            .await?
            .headers(bearer(secret)?);
        let response = self.send(host, request).await?;
        Ok(response.status().as_u16())
    }
}

/// The address of `path` on a public partner, or a refusal when the URL
/// parser does not read `hostname` as that same DNS name.
///
/// The second lock on "a partner is a name, never an address". The first
/// is `OcmHost`, which does not parse a name the parser would take for an
/// address. This one asks the parser itself, the same one the HTTP client
/// uses: whatever it would connect to without resolving (`2130706433`,
/// `0x7f000001`, `127.1` are all 127.0.0.1 to it) never becomes a request,
/// even if a spelling the first lock does not know turns up.
fn public_url(hostname: &str, path: &str) -> Result<url::Url, OcmHttpError> {
    let url = url::Url::parse(&format!("https://{hostname}{path}"))
        .map_err(|_| OcmHttpError::Refused("bad_host"))?;
    match url.host() {
        Some(url::Host::Domain(name)) if name == hostname && url.port().is_none() => Ok(url),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => Err(OcmHttpError::Refused("ip_literal")),
        _ => Err(OcmHttpError::Refused("bad_host")),
    }
}

fn refused(host: &OcmHost, error: &OcmHttpError) {
    tracing::info!(
        target: "audit",
        event = "ocm.egress_refused",
        reason = error.reason(),
        host = %host,
        "👮🏻‍♂️ call to a partner host refused: {error}",
    );
}

fn bearer(secret: &str) -> Result<HeaderMap, OcmHttpError> {
    let mut value = HeaderValue::from_str(&format!("Bearer {secret}"))
        .map_err(|_| OcmHttpError::Refused("bad_secret"))?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, value);
    Ok(headers)
}

async fn read_capped(
    host: &OcmHost,
    mut response: Response,
    cap: usize,
) -> Result<Answer, OcmHttpError> {
    let status = response.status().as_u16();
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(OcmHttpError::TooLarge);
    }
    let mut body = BytesMut::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > cap {
                    return Err(OcmHttpError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(error) => return Err(transport_error(host, error)),
        }
    }
    Ok(Answer {
        status,
        body: body.freeze(),
    })
}

/// A path segment for a name read from, or typed for, a partner's folder:
/// everything but unreserved characters is percent-encoded, so a name
/// cannot add a segment, a query or a dot segment to the address.
pub fn encode_segment(name: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');
    // A dot is kept except where it would make the whole segment `.` or
    // `..`; names are checked with `is_safe_name` before they get here,
    // and this keeps the address safe even if one is not.
    let encoded = utf8_percent_encode(name, KEEP).to_string();
    encoded.replace("%2E", ".").replace("%2e", ".")
}

/// `base` plus one encoded segment per name.
pub fn child_path(base: &str, names: &[&str]) -> String {
    let mut path = base.trim_end_matches('/').to_string();
    for name in names {
        path.push('/');
        path.push_str(&encode_segment(name));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::tenant_ports::TenantRecord;
    use crate::common::errors::DomainError;
    use crate::domain::entities::tenant::{Tenant, TenantId};
    use async_trait::async_trait;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::{any, get, post};

    const TENANT_A: Uuid = Uuid::from_u128(0xa);
    const TENANT_B: Uuid = Uuid::from_u128(0xb);
    const TENANT_C: Uuid = Uuid::from_u128(0xc);

    fn host(s: &str) -> OcmHost {
        OcmHost::parse(s).unwrap()
    }

    fn bind() -> SocketAddr {
        "0.0.0.0:8086".parse().unwrap()
    }

    // ── The operator's list ──

    #[test]
    fn the_internal_host_list_is_parsed() {
        let list = parse_internal_hosts(
            " partner.corp.example, http://10.0.0.7:8080\n https://files.lan:8443 ",
            false,
        )
        .unwrap();
        assert_eq!(
            list,
            vec![
                InternalHost {
                    tenant: None,
                    host: host("partner.corp.example"),
                    plain_http: false
                },
                InternalHost {
                    tenant: None,
                    host: host("10.0.0.7:8080"),
                    plain_http: true
                },
                InternalHost {
                    tenant: None,
                    host: host("files.lan:8443"),
                    plain_http: false
                },
            ]
        );
        assert_eq!(parse_internal_hosts("", false).unwrap(), vec![]);
    }

    // A mistyped exception must stop the boot, not turn into "no
    // exception" (the partner then fails for a reason nobody can see) or,
    // worse, into a wider one.
    #[test]
    fn a_bad_internal_host_entry_is_an_error_that_names_it() {
        for bad in [
            "http://",
            "host/path",
            "user@host",
            "host:port",
            "not-a-uuid=host",
            "host name",
        ] {
            // "host name" is two entries, both fine; every other one fails.
            let parsed = parse_internal_hosts(bad, false);
            if bad == "host name" {
                assert_eq!(parsed.unwrap().len(), 2);
            } else {
                let error = parsed.unwrap_err();
                assert!(error.contains('`'), "{bad}: {error}");
            }
        }
    }

    // On a shared server an exception for everyone would let any
    // organization's administrator add that internal address as a
    // "partner" and have the server call it.
    #[test]
    fn on_a_shared_server_an_internal_host_names_its_organization() {
        let error = parse_internal_hosts("10.0.0.7", true).unwrap_err();
        assert!(error.contains("organization"), "{error}");
        let list = parse_internal_hosts(&format!("{TENANT_A}=http://10.0.0.7:8080"), true).unwrap();
        assert_eq!(list[0].tenant, Some(TENANT_A));
        assert!(list[0].plain_http);
    }

    // ── This server ──

    /// The boot gate: partner sharing on a plain-HTTP public address
    /// would hand share secrets to anyone on the path, so the server
    /// refuses to start. Only the operator naming this very host with
    /// `http://` lifts it; another host's exception, or this host listed
    /// without the scheme, does not.
    #[test]
    fn a_plain_http_public_address_is_refused_unless_the_operator_named_it() {
        let secure = OwnServer::new("https://cloud.example", "", bind()).unwrap();
        assert_eq!(secure.require_secure(&[]), Ok(()));

        let plain = OwnServer::new("http://cloud.example:8086", "", bind()).unwrap();
        let refusal = plain.require_secure(&[]).unwrap_err();
        assert!(refusal.contains("https://"), "{refusal}");
        assert!(refusal.contains("http://cloud.example:8086"), "{refusal}");

        let named = parse_internal_hosts("http://cloud.example:8086", false).unwrap();
        assert_eq!(plain.require_secure(&named), Ok(()));

        for not_enough in [
            "cloud.example:8086",
            "http://other.example:8086",
            "http://cloud.example:9000",
        ] {
            let list = parse_internal_hosts(not_enough, false).unwrap();
            assert!(plain.require_secure(&list).is_err(), "{not_enough}");
        }
    }

    #[test]
    fn the_public_address_is_read_into_a_host_and_an_origin() {
        let own = OwnServer::new("https://cloud.example/files", "/files", bind()).unwrap();
        assert!(own.https);
        assert_eq!(own.host, host("cloud.example"));
        assert_eq!(own.origin_of(&own.host), "https://cloud.example/files");
        assert_eq!(own.listener, "127.0.0.1:8086".parse().unwrap());
        assert_eq!(own.host_named("b.example"), Some(host("b.example")));

        let dev =
            OwnServer::new("http://a.localhost:8193", "", "[::]:8193".parse().unwrap()).unwrap();
        assert!(!dev.https);
        assert_eq!(dev.host, host("a.localhost:8193"));
        assert_eq!(dev.origin_of(&dev.host), "http://a.localhost:8193");
        assert_eq!(dev.listener, "[::1]:8193".parse().unwrap());
        assert_eq!(
            dev.host_named("b.localhost"),
            Some(host("b.localhost:8193"))
        );

        // Plain HTTP on the default port: the host is the bare name, as
        // every address this server publishes is read back.
        let plain = OwnServer::new("http://cloud.lan", "", bind()).unwrap();
        assert_eq!(plain.host, host("cloud.lan"));
        assert_eq!(plain.origin_of(&plain.host), "http://cloud.lan");
        assert_eq!(plain.host_named("b.lan"), Some(host("b.lan")));
        assert_eq!(
            OwnServer::new("http://cloud.lan:80", "", bind()).unwrap(),
            plain
        );

        assert!(OwnServer::new("ftp://cloud.example", "", bind()).is_err());
        assert!(OwnServer::new("cloud.example", "", bind()).is_err());
    }

    // A server on plain HTTP and port 80 called itself `cloud.lan:80`
    // while every address it published read back as `cloud.lan`. Listed
    // by a partner under either name, one half failed: under the first
    // its own description was "another host's", under the second
    // everything it sent came from an unknown partner. What a server calls
    // itself and what its addresses say must be one host, whatever the
    // scheme and port.
    #[test]
    fn a_server_reads_its_own_description_as_its_own_host() {
        for base_url in [
            "http://cloud.lan",
            "http://cloud.lan:8086",
            "https://cloud.example",
            "https://cloud.example:8443",
        ] {
            let own = OwnServer::new(base_url, "", bind()).unwrap();
            let described = ocm_wire::own_discovery(&own.origin_of(&own.host)).to_string();
            let read = ocm_wire::parse_discovery(described.as_bytes(), &own.host);
            assert!(read.is_ok(), "{base_url}: {read:?}");
            // The exception that lets it run on plain HTTP is written the
            // same way.
            if !own.https {
                let listed = parse_internal_hosts(base_url, false).unwrap();
                assert_eq!(own.require_secure(&listed), Ok(()), "{base_url}");
            }
        }
    }

    // ── Routes ──

    struct Directory;

    #[async_trait]
    impl TenantDirectoryPort for Directory {
        async fn resolve_hostname(&self, hostname: &str) -> Result<Option<Tenant>, DomainError> {
            let tenant = |id: Uuid, state| Tenant {
                id: TenantId(id),
                slug: hostname.to_string(),
                display_name: hostname.to_string(),
                state,
            };
            Ok(match hostname {
                "a.example" => Some(tenant(TENANT_A, TenantState::Active)),
                "b.example" => Some(tenant(TENANT_B, TenantState::Active)),
                "c.example" => Some(tenant(TENANT_C, TenantState::Suspended)),
                "broken.example" => {
                    return Err(DomainError::internal_error("Tenant", "directory down"));
                }
                _ => None,
            })
        }
        async fn list(&self) -> Result<Vec<TenantRecord>, DomainError> {
            Ok(vec![])
        }
        async fn get(&self, _id: TenantId) -> Result<Option<TenantRecord>, DomainError> {
            Ok(None)
        }
        async fn create(
            &self,
            _slug: &str,
            _display_name: &str,
            _hostnames: &[String],
        ) -> Result<TenantRecord, DomainError> {
            Err(DomainError::internal_error("Tenant", "not in this test"))
        }
        async fn set_state(&self, _id: TenantId, _state: TenantState) -> Result<(), DomainError> {
            Ok(())
        }
    }

    fn shared_server(base_url: &str, internal: &str) -> OcmHttp {
        OcmHttp::new(
            OwnServer::new(base_url, "", bind()).unwrap(),
            parse_internal_hosts(internal, true).unwrap(),
            Some(Arc::new(Directory)),
        )
        .unwrap()
    }

    async fn route_as(http: &OcmHttp, tenant: Uuid, to: &str) -> Result<Route, OcmHttpError> {
        tenant_context::scope(TenantId(tenant), http.route(&host(to))).await
    }

    #[tokio::test]
    async fn another_organization_on_this_server_is_reached_without_leaving_it() {
        let http = shared_server("https://a.example", "");
        assert_eq!(
            route_as(&http, TENANT_A, "b.example").await,
            Ok(Route::SameServer)
        );
        // Its own name is not a partner.
        assert_eq!(
            route_as(&http, TENANT_A, "a.example").await,
            Err(OcmHttpError::Refused("own_organization"))
        );
        // A suspended organization is refused here, not sent to the
        // tenant layer to be refused there with a different error.
        assert_eq!(
            route_as(&http, TENANT_A, "c.example").await,
            Err(OcmHttpError::Refused("organization_not_active"))
        );
        // A directory failure is not "no such organization".
        assert_eq!(
            route_as(&http, TENANT_A, "broken.example").await,
            Err(OcmHttpError::Unreachable)
        );
        // Anything else is a public host.
        assert_eq!(
            route_as(&http, TENANT_A, "other.example").await,
            Ok(Route::Public)
        );
    }

    // The name of an organization here, on ANOTHER port, is another
    // server: it gets the public rules, which refuse the port.
    #[tokio::test]
    async fn the_same_name_on_another_port_is_not_this_server() {
        let http = shared_server("https://a.example", "");
        assert_eq!(
            route_as(&http, TENANT_A, "b.example:8443").await,
            Err(OcmHttpError::Refused("port_not_443"))
        );
        let dev = shared_server("http://a.example:8193", "");
        assert_eq!(
            route_as(&dev, TENANT_A, "b.example:8193").await,
            Ok(Route::SameServer)
        );
        assert_eq!(
            route_as(&dev, TENANT_A, "b.example").await,
            Ok(Route::Public)
        );
    }

    #[tokio::test]
    async fn public_hosts_are_names_on_port_443() {
        let http = shared_server("https://a.example", "");
        for (to, reason) in [
            ("10.0.0.7", "ip_literal"),
            ("127.0.0.1", "ip_literal"),
            ("[::1]", "ip_literal"),
            ("93.184.216.34", "ip_literal"),
            ("partner.example:8080", "port_not_443"),
        ] {
            assert_eq!(
                route_as(&http, TENANT_A, to).await,
                Err(OcmHttpError::Refused(reason)),
                "{to}"
            );
        }
        assert_eq!(
            route_as(&http, TENANT_A, "partner.example:443").await,
            Ok(Route::Public)
        );
    }

    // Two organizations of one server on plain HTTP and port 80: the
    // partner is typed without a port, and is this server.
    #[tokio::test]
    async fn an_organization_here_is_found_on_plain_http_port_80() {
        let http = shared_server("http://a.example", "");
        assert_eq!(
            route_as(&http, TENANT_B, "a.example").await,
            Ok(Route::SameServer)
        );
        assert_eq!(http.own().host_named("b.example"), Some(host("b.example")));
    }

    // The second lock on "a partner is a name". The HTTP client connects
    // to an address without asking the resolver, so the check on resolved
    // addresses never sees one; and the URL parser reads more spellings
    // as an address than the dotted quad `OcmHost` flags: 2130706433,
    // 0x7f000001 and 127.1 are all 127.0.0.1. `OcmHost` no longer parses
    // those, which is why this is tested on the text: it must hold for a
    // spelling the first lock has not heard of.
    #[test]
    fn a_public_address_the_url_parser_reads_as_an_address_is_refused() {
        for numeric in [
            "2130706433",
            "0x7f000001",
            "0X7F000001",
            "127.1",
            "0177.0.0.1",
            "167772167",
            "10.0.7",
            "127.0.0.1",
            "[::1]",
            "[::ffff:10.0.0.7]",
        ] {
            assert_eq!(
                public_url(numeric, "/ocm/shares").unwrap_err(),
                OcmHttpError::Refused("ip_literal"),
                "{numeric}"
            );
        }
        for unreadable in ["", "partner.example:8443", "a b.example", "xn--a.example"] {
            assert_eq!(
                public_url(unreadable, "/ocm/shares").unwrap_err(),
                OcmHttpError::Refused("bad_host"),
                "{unreadable}"
            );
        }
        for name in ["partner.example", "xn--socit-esab.example", "7.example"] {
            let url = public_url(name, "/ocm/shares").unwrap();
            assert_eq!(url.as_str(), format!("https://{name}/ocm/shares"));
        }
    }

    // The exception belongs to the organization it was written for. B's
    // administrator adding the same address gets the public rules.
    #[tokio::test]
    async fn an_internal_host_is_an_exception_for_its_organization_only() {
        let http = shared_server(
            "https://a.example",
            &format!("{TENANT_A}=http://10.0.0.7:8080 {TENANT_A}=files.lan"),
        );
        assert_eq!(
            route_as(&http, TENANT_A, "10.0.0.7:8080").await,
            Ok(Route::Internal { plain_http: true })
        );
        assert_eq!(
            route_as(&http, TENANT_A, "files.lan").await,
            Ok(Route::Internal { plain_http: false })
        );
        assert_eq!(
            route_as(&http, TENANT_B, "10.0.0.7:8080").await,
            Err(OcmHttpError::Refused("ip_literal"))
        );
        assert_eq!(
            route_as(&http, TENANT_B, "files.lan").await,
            Ok(Route::Public)
        );
        // Listed with its port: the bare address is not the exception.
        assert_eq!(
            route_as(&http, TENANT_A, "10.0.0.7").await,
            Err(OcmHttpError::Refused("ip_literal"))
        );
        assert!(
            tenant_context::scope(
                TenantId(TENANT_A),
                http.plain_http_allowed(&host("10.0.0.7:8080"))
            )
            .await
        );
        assert!(
            !tenant_context::scope(
                TenantId(TENANT_A),
                http.plain_http_allowed(&host("files.lan"))
            )
            .await
        );
    }

    #[tokio::test]
    async fn a_single_organization_server_does_not_partner_with_itself() {
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(
            http.route(&host("cloud.example")).await,
            Err(OcmHttpError::Refused("own_organization"))
        );
        assert_eq!(
            http.route(&host("partner.example")).await,
            Ok(Route::Public)
        );
    }

    // ── Calls, against a server on the loopback address ──

    /// A partner on 127.0.0.1, listed as an internal plain-HTTP host.
    async fn partner(app: Router) -> (OcmHttp, OcmHost) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&format!("http://{addr}"), false).unwrap(),
            None,
        )
        .unwrap();
        (http, host(&addr.to_string()))
    }

    fn discovery_for(h: &OcmHost) -> String {
        serde_json::json!({
            "enabled": true,
            "apiVersion": "1.2.0",
            "endPoint": format!("http://{h}/ocm"),
            "provider": "Test",
            "resourceTypes": [{"name": "file", "shareTypes": ["user"], "protocols": {"webdav": "/dav/ocm/"}}],
            "capabilities": ["invites", "protocol-object"],
        })
        .to_string()
    }

    #[tokio::test]
    async fn discovery_is_read_from_the_well_known_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = host(&addr.to_string());
        let doc = discovery_for(&h);
        let app = Router::new().route("/.well-known/ocm", get(move || async move { doc }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&format!("http://{addr}"), false).unwrap(),
            None,
        )
        .unwrap();
        let d = http.discover(&h).await.unwrap();
        assert_eq!(d.end_point_path, "/ocm");
        assert_eq!(d.webdav_path.as_deref(), Some("/dav/ocm"));
        assert!(d.speaks_protocol_object());
    }

    #[tokio::test]
    async fn discovery_falls_back_to_the_older_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = host(&addr.to_string());
        let doc = discovery_for(&h);
        let app = Router::new()
            .route(
                "/.well-known/ocm",
                get(|| async { (StatusCode::NOT_FOUND, "no") }),
            )
            .route("/ocm-provider", get(move || async move { doc }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&format!("http://{addr}"), false).unwrap(),
            None,
        )
        .unwrap();
        assert!(http.discover(&h).await.is_ok());
    }

    #[tokio::test]
    async fn a_server_without_ocm_is_reported_as_such() {
        // An HTML page with 200, as a web app's catch-all answers.
        let (http, h) = partner(Router::new().fallback(|| async { "<html>hello</html>" })).await;
        assert_eq!(
            http.discover(&h).await,
            Err(OcmHttpError::Discovery(WireError::NotJson))
        );
        let (http, h) = partner(Router::new()).await;
        assert_eq!(http.discover(&h).await, Err(OcmHttpError::Status(404)));
    }

    // A redirect is the partner choosing where this server calls next:
    // the internal network, or another host that then receives the
    // share's secret. It is returned as the answer it is, never followed.
    #[tokio::test]
    async fn a_redirect_is_not_followed() {
        let app = Router::new()
            .route(
                "/ocm/shares",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "http://127.0.0.1:1/elsewhere")],
                    )
                }),
            )
            .route(
                "/.well-known/ocm",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "http://169.254.169.254/latest/meta-data")],
                    )
                }),
            );
        let (http, h) = partner(app).await;
        let answer = http
            .post_json(&h, "/ocm/shares", &serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(answer.status, 307);
        assert!(!answer.is_success());
        assert_eq!(http.discover(&h).await, Err(OcmHttpError::Status(404)));
    }

    #[tokio::test]
    async fn an_oversized_answer_is_dropped() {
        let app = Router::new()
            .route(
                "/ocm/shares",
                post(|| async { "x".repeat(CONTROL_LIMIT + 1) }),
            )
            .route("/ok", post(|| async { "x".repeat(CONTROL_LIMIT) }));
        let (http, h) = partner(app).await;
        assert_eq!(
            http.post_json(&h, "/ocm/shares", &serde_json::json!({}))
                .await
                .unwrap_err(),
            OcmHttpError::TooLarge
        );
        assert_eq!(
            http.post_json(&h, "/ok", &serde_json::json!({}))
                .await
                .unwrap()
                .body
                .len(),
            CONTROL_LIMIT
        );
    }

    #[tokio::test]
    async fn webdav_calls_carry_the_secret_as_a_bearer_token() {
        async fn echo(req: axum::extract::Request) -> (StatusCode, String) {
            let auth = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let depth = req
                .headers()
                .get("depth")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-")
                .to_string();
            let range = req
                .headers()
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-")
                .to_string();
            (
                StatusCode::MULTI_STATUS,
                format!(
                    "{} {} {auth} {depth} {range}",
                    req.method(),
                    req.uri().path()
                ),
            )
        }
        let (http, h) = partner(Router::new().route("/dav/ocm/{*rest}", any(echo))).await;

        let listing = http
            .propfind(&h, "/dav/ocm/abc", "s3cr3t", 1)
            .await
            .unwrap();
        assert_eq!(listing.status, 207);
        assert_eq!(
            &listing.body[..],
            b"PROPFIND /dav/ocm/abc Bearer s3cr3t 1 -"
        );

        let path = child_path("/dav/ocm/abc/", &["Q3 report #2.pdf"]);
        assert_eq!(path, "/dav/ocm/abc/Q3%20report%20%232.pdf");
        let download = http
            .open(&h, &path, "s3cr3t", Some("bytes=0-9"))
            .await
            .unwrap();
        assert_eq!(download.status, 207);
        let chunks: Vec<Bytes> = futures::StreamExt::collect::<Vec<_>>(download.into_stream())
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            chunks.concat(),
            b"GET /dav/ocm/abc/Q3%20report%20%232.pdf Bearer s3cr3t - bytes=0-9"
        );

        assert_eq!(
            http.mkcol(&h, "/dav/ocm/abc/New", "s3cr3t").await.unwrap(),
            207
        );
        assert_eq!(
            http.put(
                &h,
                "/dav/ocm/abc/a.txt",
                "s3cr3t",
                reqwest::Body::from("hello"),
                5
            )
            .await
            .unwrap(),
            207
        );
    }

    // The address is built here from parts; a part that could change its
    // meaning never reaches the wire.
    #[tokio::test]
    async fn a_path_that_is_not_plain_is_refused_before_any_request() {
        let (http, h) = partner(Router::new().fallback(|| async { "reached" })).await;
        for bad in [
            "dav/ocm/abc",
            "/dav/ocm/../admin",
            "/dav/ocm/abc?x=1",
            "/dav/ocm/abc#x",
            "/dav//abc",
            "/dav/ocm/a b",
        ] {
            assert_eq!(
                http.propfind(&h, bad, "s", 0).await.unwrap_err(),
                OcmHttpError::Refused("bad_path"),
                "{bad}"
            );
        }
        assert_eq!(
            http.propfind(&h, "/x", "bad\nsecret", 0).await.unwrap_err(),
            OcmHttpError::Refused("bad_secret")
        );
    }

    // ── Uploads: bounded by silence, not by their length ──

    /// A request body made of what is sent into `tx`.
    struct Chunks(tokio::sync::mpsc::Receiver<Bytes>);

    impl http_body::Body for Chunks {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
            self.0
                .poll_recv(cx)
                .map(|chunk| chunk.map(|chunk| Ok(http_body::Frame::data(chunk))))
        }
    }

    /// `count` chunks of `chunk`, one every `every`; the sender is then
    /// held open, as a browser's connection is while the server answers.
    fn trickle(chunk: Bytes, count: usize, every: Duration) -> reqwest::Body {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            for _ in 0..count {
                tokio::time::sleep(every).await;
                if tx.send(chunk.clone()).await.is_err() {
                    return;
                }
            }
            tx.closed().await;
        });
        reqwest::Body::wrap(Chunks(rx))
    }

    /// [`partner`], with shortened limits.
    async fn partner_within(app: Router, timeouts: Timeouts) -> (OcmHttp, OcmHost) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (within(addr, timeouts), host(&addr.to_string()))
    }

    fn within(addr: SocketAddr, timeouts: Timeouts) -> OcmHttp {
        OcmHttp::with_timeouts(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&format!("http://{addr}"), false).unwrap(),
            None,
            timeouts,
        )
        .unwrap()
    }

    fn limits(silence_ms: u64, answer_ms: u64) -> Timeouts {
        Timeouts {
            silence: Duration::from_millis(silence_ms),
            answer: Duration::from_millis(answer_ms),
            ..Timeouts::default()
        }
    }

    /// Answers 201 with the number of bytes it read, `wait` after the
    /// last one.
    fn counting(wait: Duration) -> Router {
        Router::new().route(
            "/dav/ocm/{*rest}",
            any(move |body: axum::body::Bytes| async move {
                tokio::time::sleep(wait).await;
                (StatusCode::CREATED, body.len().to_string())
            }),
        )
    }

    // An upload was cut off 30 s after it began, however well it was
    // going: the client's read timeout is one timer from the start of a
    // request to the head of the answer, and for an upload that is the
    // whole transfer. Anything a member could not send in 30 s (a few
    // hundred megabytes on a good line, far less on a bad one) could not
    // be given to a partner at all. Here the limit on silence is 400 ms
    // and the upload takes three times that, a chunk every 100 ms.
    #[tokio::test]
    async fn an_upload_that_keeps_moving_is_not_cut_off() {
        let seen = Arc::new(std::sync::Mutex::new(None));
        let record = seen.clone();
        let app = Router::new().route(
            "/dav/ocm/{*rest}",
            any(move |body: axum::body::Bytes| async move {
                *record.lock().unwrap() = Some(body.len());
                StatusCode::CREATED
            }),
        );
        let (http, h) = partner_within(app, limits(400, 400)).await;
        let chunk = Bytes::from(vec![7u8; 1024]);
        let began = std::time::Instant::now();
        let status = http
            .put(
                &h,
                "/dav/ocm/abc/big.bin",
                "s3cr3t",
                trickle(chunk, 12, Duration::from_millis(100)),
                12 * 1024,
            )
            .await;
        assert_eq!(status, Ok(201));
        assert!(began.elapsed() > Duration::from_millis(1100));
        assert_eq!(*seen.lock().unwrap(), Some(12 * 1024));
    }

    // The other half: no limit on the whole must not mean no limit at
    // all. A partner that accepts the connection and stops reading holds
    // a member's request, a task and a socket for as long as it likes.
    #[tokio::test]
    async fn an_upload_the_partner_stops_reading_is_given_up() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Accepts, and reads nothing: the socket buffers fill, then
        // nothing more can be passed on.
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let http = within(addr, limits(300, 10_000));
        let chunk = Bytes::from(vec![7u8; 64 * 1024]);
        let endless = usize::MAX;
        let began = std::time::Instant::now();
        let status = http
            .put(
                &host(&addr.to_string()),
                "/dav/ocm/abc/big.bin",
                "s3cr3t",
                trickle(chunk, endless, Duration::ZERO),
                1 << 40,
            )
            .await;
        assert_eq!(status, Err(OcmHttpError::Timeout));
        // By the limit on silence, not the one on the answer.
        assert!(began.elapsed() < Duration::from_secs(8));
    }

    // And the member's side: a browser that stops sending mid-file.
    #[tokio::test]
    async fn an_upload_whose_sender_stops_is_given_up() {
        let (http, h) = partner_within(counting(Duration::ZERO), limits(300, 10_000)).await;
        let chunk = Bytes::from(vec![7u8; 1024]);
        let began = std::time::Instant::now();
        let status = http
            .put(
                &h,
                "/dav/ocm/abc/big.bin",
                "s3cr3t",
                // Three of the ten announced chunks, then nothing.
                trickle(chunk, 3, Duration::from_millis(20)),
                10 * 1024,
            )
            .await;
        assert_eq!(status, Err(OcmHttpError::Timeout));
        assert!(began.elapsed() < Duration::from_secs(8));
    }

    // After the last byte the partner hashes, scans and stores the file
    // before it answers. That wait has its own limit: longer than the one
    // on silence, and not endless.
    #[tokio::test]
    async fn the_answer_to_an_upload_has_its_own_bounded_wait() {
        let chunk = Bytes::from(vec![7u8; 1024]);
        // Answers 600 ms after the last byte; silence is 200 ms.
        let (http, h) =
            partner_within(counting(Duration::from_millis(600)), limits(200, 5_000)).await;
        let status = http
            .put(
                &h,
                "/dav/ocm/abc/a.bin",
                "s3cr3t",
                trickle(chunk.clone(), 2, Duration::from_millis(20)),
                2 * 1024,
            )
            .await;
        assert_eq!(status, Ok(201));
        // The same with a body in one piece, and with none.
        assert_eq!(
            http.put(
                &h,
                "/dav/ocm/abc/a.bin",
                "s3cr3t",
                chunk.clone().into(),
                1024
            )
            .await,
            Ok(201)
        );
        assert_eq!(
            http.put(
                &h,
                "/dav/ocm/abc/empty",
                "s3cr3t",
                reqwest::Body::from(""),
                0
            )
            .await,
            Ok(201)
        );

        // Never within the limit: given up.
        let (http, h) = partner_within(counting(Duration::from_secs(30)), limits(5_000, 300)).await;
        let began = std::time::Instant::now();
        let status = http
            .put(
                &h,
                "/dav/ocm/abc/a.bin",
                "s3cr3t",
                trickle(chunk, 2, Duration::from_millis(20)),
                2 * 1024,
            )
            .await;
        assert_eq!(status, Err(OcmHttpError::Timeout));
        assert!(began.elapsed() < Duration::from_secs(4));
    }

    // ── Calls between organizations of this server say who calls ──

    /// A listener that plays this server's own, and the client of a
    /// shared server bound to it.
    async fn own_listener(app: Router) -> OcmHttp {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        OcmHttp::new(
            OwnServer::new("https://a.example", "", addr).unwrap(),
            vec![],
            Some(Arc::new(Directory)),
        )
        .unwrap()
    }

    type Seen = Arc<std::sync::Mutex<Vec<HeaderMap>>>;

    fn recording() -> (Router, Seen) {
        let seen: Seen = Arc::default();
        let record = seen.clone();
        let app = Router::new().fallback(move |req: axum::extract::Request| async move {
            record.lock().unwrap().push(req.headers().clone());
            "{}"
        });
        (app, seen)
    }

    // Every call from one organization here to another arrives from this
    // machine's own address, so the doors' count per client address was
    // one count for all of them: one organization's traffic towards B
    // shut B's door for every other organization of the server. The call
    // now says which organization makes it, with a token only this
    // process has, so that it can be counted by organization.
    #[tokio::test]
    async fn a_call_to_another_organization_here_names_its_caller() {
        let (app, seen) = recording();
        let http = own_listener(app).await;
        let b = host("b.example");
        for caller in [TENANT_A, TENANT_C] {
            tenant_context::scope(
                TenantId(caller),
                http.post_json(&b, "/ocm/shares", &serde_json::json!({})),
            )
            .await
            .unwrap();
        }
        let seen = seen.lock().unwrap();
        assert_eq!(http.same_server_caller(&seen[0]), Some(TENANT_A));
        assert_eq!(http.same_server_caller(&seen[1]), Some(TENANT_C));
        // The name it is called under is the organization's, unchanged.
        assert_eq!(seen[0].get(header::HOST).unwrap(), "b.example");

        // What anyone else can send: the id without the token, with a
        // guessed one, with another process's.
        let mut forged = HeaderMap::new();
        assert_eq!(http.same_server_caller(&forged), None);
        forged.insert(
            LOOP_FROM_HEADER,
            HeaderValue::from_str(&TENANT_A.to_string()).unwrap(),
        );
        assert_eq!(http.same_server_caller(&forged), None);
        for guess in ["", "guess", &new_token()] {
            forged.insert(LOOP_TOKEN_HEADER, HeaderValue::from_str(guess).unwrap());
            assert_eq!(http.same_server_caller(&forged), None, "{guess}");
        }
        let other = shared_server("https://a.example", "");
        assert_eq!(other.same_server_caller(&seen[0]), None);
        // The token alone names nobody.
        let mut nameless = seen[0].clone();
        nameless.remove(LOOP_FROM_HEADER);
        assert_eq!(http.same_server_caller(&nameless), None);
    }

    // The token is this server's alone: a partner that received it could
    // call back as any organization here.
    #[tokio::test]
    async fn the_callers_token_never_leaves_this_server() {
        let (app, seen) = recording();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = shared_server("https://a.example", &format!("{TENANT_A}=http://{addr}"));
        let partner = host(&addr.to_string());
        tenant_context::scope(TenantId(TENANT_A), async {
            http.post_json(&partner, "/ocm/shares", &serde_json::json!({}))
                .await
                .unwrap();
            http.propfind(&partner, "/dav/ocm/abc", "s3cr3t", 0)
                .await
                .unwrap();
            http.put(&partner, "/dav/ocm/abc/a", "s3cr3t", "x".into(), 1)
                .await
                .unwrap();
        })
        .await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for headers in seen.iter() {
            assert!(!headers.contains_key(LOOP_TOKEN_HEADER));
            assert!(!headers.contains_key(LOOP_FROM_HEADER));
        }
    }

    #[test]
    fn names_are_encoded_into_single_segments() {
        assert_eq!(encode_segment("report.pdf"), "report.pdf");
        assert_eq!(encode_segment("a/b"), "a%2Fb");
        assert_eq!(encode_segment("a?b#c"), "a%3Fb%23c");
        assert_eq!(encode_segment("naïve.txt"), "na%C3%AFve.txt");
        assert_eq!(
            child_path("/dav/ocm/abc", &["Plans", "2027 budget.xlsx"]),
            "/dav/ocm/abc/Plans/2027%20budget.xlsx"
        );
        assert_eq!(child_path("/dav/ocm/abc/", &[]), "/dav/ocm/abc");
    }

    // The public route, end to end as far as it can go without a network:
    // a name that resolves to this machine is refused by the resolver,
    // inside the client, and reported as a refusal rather than as "down".
    #[tokio::test]
    async fn a_public_name_that_resolves_to_a_private_address_is_refused() {
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(
            http.discover(&host("localhost")).await,
            Err(OcmHttpError::Refused("non_public_address"))
        );
    }

    // A partner whose certificate could not be verified was "No server
    // could be reached at that address", to the administrator, in the
    // audit log and in the server's own log: with a private authority
    // nothing said that `SSL_CERT_FILE` was what was missing. The real
    // client against a server that shows a self-signed certificate. That
    // server speaks just enough TLS 1.2 for it: a client judges the
    // certificate before it checks that the server holds its key, so the
    // key is not needed here, nor a TLS library to serve with.
    #[tokio::test]
    async fn a_certificate_nobody_here_trusts_is_told_from_a_dead_host() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicU64::new(0));
        let counted = calls.clone();
        let flight = tls12_flight(&self_signed());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::Relaxed);
                let mut hello = [0; 4096];
                let _ = stream.read(&mut hello).await;
                let _ = stream.write_all(&flight).await;
                // Until the client hangs up.
                while matches!(stream.read(&mut hello).await, Ok(n) if n > 0) {}
            }
        });
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&addr.to_string(), false).unwrap(),
            None,
        )
        .unwrap();
        let partner = host(&addr.to_string());
        let error = http.discover(&partner).await.unwrap_err();
        assert_eq!(error, OcmHttpError::Certificate);
        assert_eq!(error.reason(), "certificate");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "and it is not asked again at the older address"
        );

        // A port nobody listens on is still what it was.
        let nobody = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed = nobody.local_addr().unwrap();
        drop(nobody);
        let http = OcmHttp::new(
            OwnServer::new("https://cloud.example", "", bind()).unwrap(),
            parse_internal_hosts(&closed.to_string(), false).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(
            http.discover(&host(&closed.to_string())).await,
            Err(OcmHttpError::Unreachable)
        );
    }

    /// A certificate for 127.0.0.1 that signs itself, good until 2126. Its
    /// key was thrown away when it was made.
    fn self_signed() -> Vec<u8> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(concat!(
                "MIIBkzCCATmgAwIBAgIUS87IiJQwzokTk7G2/R3eVj6Ef0EwCgYIKoZIzj0EAwIw",
                "FzEVMBMGA1UEAwwMcGFydG5lci50ZXN0MCAXDTI2MTIyNjE5NTEwNFoYDzIxMjYx",
                "MjAyMTk1MTA0WjAXMRUwEwYDVQQDDAxwYXJ0bmVyLnRlc3QwWTATBgcqhkjOPQIB",
                "BggqhkjOPQMBBwNCAASwHhb2yPkbnEbDDYiQT/V0XbkbRkriDlMvvIv2JhmHbg1Z",
                "ZFfvlQgXdc/GDA+5LN1F3Z2JofyOacZvZViuxVXyo2EwXzAdBgNVHQ4EFgQUr+Sw",
                "fDX8V5u6Jw9Fzcn5H1DTa88wHwYDVR0jBBgwFoAUr+SwfDX8V5u6Jw9Fzcn5H1DT",
                "a88wDwYDVR0RBAgwBocEfwAAATAMBgNVHRMBAf8EAjAAMAoGCCqGSM49BAMCA0gA",
                "MEUCIQDcM7b2h0RPVfrvZ47CINnx+T4w9JcPTOLp+pnWNDQ/AAIgNm3gRRQXLqHj",
                "FxsFpGTKGq88jdYR6GSukj1msGhURmA=",
            ))
            .unwrap()
    }

    /// What a TLS 1.2 server says up to `ServerHelloDone`, with
    /// `certificate` as its whole chain.
    fn tls12_flight(certificate: &[u8]) -> Vec<u8> {
        let u16_of = |n: usize| u16::try_from(n).unwrap().to_be_bytes();
        let u24_of = |n: usize| u32::try_from(n).unwrap().to_be_bytes()[1..].to_vec();
        let message = |kind: u8, body: Vec<u8>| [vec![kind], u24_of(body.len()), body].concat();

        // TLS 1.2, a random, no session, ECDHE-ECDSA with AES-128-GCM, no
        // compression, no extensions.
        let mut hello = vec![3, 3];
        hello.extend([7; 32]);
        hello.extend([0, 0xc0, 0x2b, 0]);
        let entry = [u24_of(certificate.len()), certificate.to_vec()].concat();
        let chain = [u24_of(entry.len()), entry].concat();
        // A point on X25519 and an ECDSA signature that signs nothing.
        let mut key_exchange = vec![3, 0, 0x1d, 32];
        key_exchange.extend([9; 32]);
        key_exchange.extend([4, 3, 0, 8]);
        key_exchange.extend([1; 8]);

        let handshake = [
            message(2, hello),
            message(11, chain),
            message(12, key_exchange),
            message(14, vec![]),
        ]
        .concat();
        let mut record = vec![22, 3, 3];
        record.extend(u16_of(handshake.len()));
        record.extend(handshake);
        record
    }
}
