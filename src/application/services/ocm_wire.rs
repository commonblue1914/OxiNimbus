//! Open Cloud Mesh wire shapes: what the server publishes, sends and
//! accepts as JSON.
//!
//! Pure: no I/O, no clock. The doors (`interfaces::api::handlers::ocm_*`)
//! and the services turn bytes into these types and back, so the quirks
//! of each peer are written, and tested, in one place.
//!
//! Two forms of a share are deployed:
//!
//! * **The protocol object** — OCM 1.1 and later, OpenCloud 9.1.1,
//!   OxiNimbus: `protocol: {name: "multi", webdav: {uri, sharedSecret,
//!   permissions}}`, read with `Authorization: Bearer <secret>` at the
//!   absolute `uri`. OpenCloud refuses a non-empty `protocol.options`.
//! * **The 1.0 form** — every Nextcloud up to 34: `protocol: {name:
//!   "webdav", options: {sharedSecret, permissions}}`, read with Basic
//!   auth on one fixed path.
//!
//! This server speaks the first only. A peer that does not advertise
//! `protocol-object` cannot be added as a partner
//! ([`PeerDiscovery::speaks_protocol_object`]), and a share in the 1.0
//! form is named as unsupported. Why, and what supporting it would take:
//! `docs/architecture/partner-sharing.md` § Which servers.

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::ocm_address::{FederatedAddress, OcmAddressError, OcmHost};

/// The OCM version this server implements and advertises.
pub const OCM_API_VERSION: &str = "1.2.0";

/// What we publish as `provider`.
pub const OCM_PROVIDER_NAME: &str = "OxiNimbus";

const MAX_NAME: usize = 255;
const MAX_TEXT: usize = 1024;
const MAX_ADDRESS: usize = 700;
const MAX_SECRET: usize = 512;
const MAX_PROVIDER_ID: usize = 255;
const MAX_URI: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("the body is not a JSON object")]
    NotJson,
    #[error("`{0}` is missing")]
    Missing(&'static str),
    #[error("`{0}` is not valid")]
    Invalid(&'static str),
    /// Well-formed, but a kind of share this server does not take
    /// (a group share, a protocol other than WebDAV).
    #[error("`{0}` is not supported")]
    Unsupported(&'static str),
    #[error("the server answered that Open Cloud Mesh is turned off")]
    Disabled,
    /// The document names another host than the one it was fetched from.
    #[error("`{0}` points at another host")]
    OtherHost(&'static str),
}

// ── Reading JSON leniently ───────────────────────────────────────────────

fn object(body: &[u8]) -> Result<Map<String, Value>, WireError> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(WireError::NotJson),
    }
}

/// Remove control characters and cap the length, on a character boundary.
fn clean(text: &str, max: usize) -> String {
    let mut out: String = text.chars().filter(|c| !c.is_control()).collect();
    if out.len() > max {
        let mut cut = max;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out.trim().to_string()
}

/// A string member, when present. Anything longer than a few kilobytes
/// is not a value any OCM field holds.
fn text(map: &Map<String, Value>, key: &'static str) -> Result<Option<String>, WireError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= 8192 => Ok(Some(s.clone())),
        Some(_) => Err(WireError::Invalid(key)),
    }
}

/// A string member that must be present, non-blank and at most `max`
/// bytes.
fn required(map: &Map<String, Value>, key: &'static str, max: usize) -> Result<String, WireError> {
    match text(map, key)? {
        Some(s) if s.trim().is_empty() => Err(WireError::Missing(key)),
        Some(s) if s.len() <= max => Ok(s),
        Some(_) => Err(WireError::Invalid(key)),
        None => Err(WireError::Missing(key)),
    }
}

fn display(map: &Map<String, Value>, key: &'static str) -> String {
    match map.get(key) {
        Some(Value::String(s)) => clean(s, MAX_NAME),
        _ => String::new(),
    }
}

// ── Discovery ────────────────────────────────────────────────────────────

/// The document served at `/.well-known/ocm` and `/ocm-provider`.
///
/// `origin` is the public `scheme://host[:port][/base]` of the
/// organization, without a trailing slash.
///
/// Always `enabled: true` while the server switch is on: a peer caches
/// this document (Nextcloud for a day), so it must not depend on whether
/// the organization has a partner at this moment, and saying so would
/// tell anyone who asks. What is refused is refused at `/ocm/shares`.
///
/// `protocols.webdav` is a plain string (OpenCloud decodes the map as
/// strings and fails on anything else). No signing capability is listed:
/// a peer that saw one would start signing and exchanging tokens, which
/// this server does not do.
pub fn own_discovery(origin: &str) -> Value {
    let base_path = origin
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|at| &rest[at..]))
        .unwrap_or("");
    json!({
        "enabled": true,
        "apiVersion": OCM_API_VERSION,
        // Nextcloud reads `version` and ignores `apiVersion`.
        "version": OCM_API_VERSION,
        "endPoint": format!("{origin}/ocm"),
        "provider": OCM_PROVIDER_NAME,
        "resourceTypes": [{
            "name": "file",
            "shareTypes": ["user"],
            "protocols": { "webdav": format!("{base_path}/ocm/dav/") },
        }],
        "capabilities": ["invites", "protocol-object", "webdav-uri"],
        "inviteAcceptDialog": format!("{origin}/partners"),
    })
}

/// What we keep of a partner's discovery document. Every address in it is
/// reduced to a path on the partner's own host: a document cannot send us
/// anywhere the administrator did not approve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDiscovery {
    /// Path of the OCM API on the partner host, e.g. `/ocm`. No trailing
    /// slash; empty when the API sits at the root.
    pub end_point_path: String,
    /// Path of the WebDAV root for shares addressed without an absolute
    /// URL, e.g. `/public.php/webdav`. `None` when the peer names none.
    pub webdav_path: Option<String>,
    pub api_version: String,
    pub provider: Option<String>,
    pub capabilities: Vec<String>,
    /// Where a person at the partner accepts an invitation: an absolute
    /// URL on the partner host, only ever shown to people as a link.
    pub invite_accept_dialog: Option<String>,
}

impl PeerDiscovery {
    /// Whether the peer takes the `protocol.webdav` object (OpenCloud,
    /// OxiNimbus). One that does not (Nextcloud up to 34) only reads the
    /// 1.0 form, which this server does not send.
    pub fn speaks_protocol_object(&self) -> bool {
        self.capabilities.iter().any(|c| c == "protocol-object")
    }

    /// Whether the peer exchanges invitations, which is how a person
    /// there becomes a contact; without it nothing can be shared.
    pub fn supports_invites(&self) -> bool {
        capabilities_support_invites(&self.capabilities)
    }
}

/// The one rule for "this server exchanges invitations", over the
/// capability list of a discovery document: `invites` (OCM 1.1 and
/// later), or the `/invite-accepted` spelling some servers publish.
///
/// Used on the document just fetched ([`PeerDiscovery::supports_invites`])
/// and on the list stored with a partner (`PartnerDto`). The two used to
/// be written separately and disagreed: a server that publishes an
/// invitation page without the capability counted as inviting in one
/// place and not in the other.
pub fn capabilities_support_invites(capabilities: &[String]) -> bool {
    capabilities
        .iter()
        .any(|c| c == "invites" || c == "/invite-accepted")
}

/// Read a discovery document fetched from `host`.
pub fn parse_discovery(body: &[u8], host: &OcmHost) -> Result<PeerDiscovery, WireError> {
    let doc = object(body)?;
    if doc.get("enabled") == Some(&Value::Bool(false)) {
        return Err(WireError::Disabled);
    }
    let end_point = required(&doc, "endPoint", MAX_URI)?;
    let end_point_path = path_on_host(&end_point, host, "endPoint")?;

    let api_version = text(&doc, "apiVersion")?
        .or(text(&doc, "version")?)
        .map(|v| clean(&v, 64))
        .filter(|v| !v.is_empty())
        .ok_or(WireError::Missing("apiVersion"))?;

    let webdav_path = doc
        .get("resourceTypes")
        .and_then(Value::as_array)
        .and_then(|types| {
            types
                .iter()
                .find(|t| t.get("name").and_then(Value::as_str) == Some("file"))
        })
        .and_then(|t| t.get("protocols"))
        .and_then(|p| p.get("webdav"))
        .and_then(Value::as_str)
        .map(|raw| path_on_host(raw, host, "protocols.webdav"))
        .transpose()?;

    let capabilities = doc
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|caps| {
            caps.iter()
                .filter_map(Value::as_str)
                .map(|c| clean(c, 64))
                .filter(|c| !c.is_empty())
                .take(32)
                .collect()
        })
        .unwrap_or_default();

    // A link for people, never fetched. Kept only when it stays on the
    // partner's own host over HTTPS; a document that points elsewhere
    // simply has no dialog as far as we are concerned.
    let invite_accept_dialog = doc
        .get("inviteAcceptDialog")
        .and_then(Value::as_str)
        .and_then(|raw| {
            let url = url::Url::parse(raw).ok()?;
            (url.scheme() == "https" && url_host(&url).as_ref() == Some(host))
                .then(|| url.to_string())
        });

    Ok(PeerDiscovery {
        end_point_path,
        webdav_path,
        api_version,
        provider: text(&doc, "provider")?
            .map(|p| clean(&p, MAX_NAME))
            .filter(|p| !p.is_empty()),
        capabilities,
        invite_accept_dialog,
    })
}

fn url_host(url: &url::Url) -> Option<OcmHost> {
    let name = url.host_str()?;
    let authority = match url.port() {
        Some(port) => format!("{name}:{port}"),
        None => name.to_string(),
    };
    OcmHost::parse(&authority).ok()
}

/// Reduce an address from a peer's document to a path on `host`. An
/// absolute URL must name `host` exactly; a path is taken as is. The
/// result has a leading slash (unless empty) and no trailing one, and
/// holds nothing that could climb out of it.
fn path_on_host(raw: &str, host: &OcmHost, field: &'static str) -> Result<String, WireError> {
    let raw = raw.trim();
    if raw.len() > MAX_URI {
        return Err(WireError::Invalid(field));
    }
    let path = if raw.contains("://") {
        let url = url::Url::parse(raw).map_err(|_| WireError::Invalid(field))?;
        if !matches!(url.scheme(), "https" | "http") || !url.username().is_empty() {
            return Err(WireError::Invalid(field));
        }
        if url_host(&url).as_ref() != Some(host) {
            return Err(WireError::OtherHost(field));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(WireError::Invalid(field));
        }
        url.path().to_string()
    } else {
        if !raw.starts_with('/') {
            return Err(WireError::Invalid(field));
        }
        raw.to_string()
    };
    if !is_plain_path(&path) {
        return Err(WireError::Invalid(field));
    }
    Ok(path.trim_end_matches('/').to_string())
}

/// `%2e`, `%2f` or `%5c` in any case: a dot or a separator hidden from
/// [`is_plain_path`], which a server on the other side may decode.
fn has_encoded_separator(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    ["%2e", "%2f", "%5c"].iter().any(|enc| lower.contains(enc))
}

/// A path with no dot segments, no empty segments, no query or fragment,
/// no backslash and no control characters.
pub fn is_plain_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains(['?', '#', '\\'])
        && !path.chars().any(char::is_control)
        && path
            .trim_end_matches('/')
            .split('/')
            .skip(1)
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

// ── Share creation, inbound ──────────────────────────────────────────────

/// How a share we were sent is reached: `protocol.webdav`. `uri` is an
/// absolute URL or an id relative to the sender's WebDAV path, read with
/// `Authorization: Bearer <secret>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingAccess {
    pub uri: String,
    pub secret: String,
    /// `permissions` contained `write`.
    pub write: bool,
}

impl IncomingAccess {
    /// The share's path on `host`, the only host it may be read from.
    ///
    /// An absolute `uri` must be `https` (or `http` when `allow_http`:
    /// the operator listed the partner as a plain-HTTP host), name `host`
    /// exactly, and carry no user name, query or fragment. A relative one
    /// is an id below the partner's published WebDAV path. Either way the
    /// result is a plain path, and when the partner published a WebDAV
    /// path it must lie below it: a share cannot aim this server's
    /// requests, and its own secret, at another part of the partner.
    pub fn path_on(
        &self,
        host: &OcmHost,
        webdav_path: Option<&str>,
        allow_http: bool,
    ) -> Result<String, WireError> {
        const FIELD: &str = "protocol.webdav.uri";
        if self.uri.len() > MAX_URI
            || self.uri.contains(['\\', ' '])
            || self.uri.chars().any(char::is_control)
        {
            return Err(WireError::Invalid(FIELD));
        }
        let path = if self.uri.contains("://") {
            let url = url::Url::parse(&self.uri).map_err(|_| WireError::Invalid(FIELD))?;
            let scheme_ok = url.scheme() == "https" || (allow_http && url.scheme() == "http");
            if !scheme_ok
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(WireError::Invalid(FIELD));
            }
            if url_host(&url).as_ref() != Some(host) {
                return Err(WireError::OtherHost(FIELD));
            }
            // The path as sent must be the path as parsed: a dot segment
            // or an odd escape is refused, never quietly resolved into a
            // different address than the one that was checked.
            let after_scheme = &self.uri[self.uri.find("://").map_or(0, |at| at + 3)..];
            let sent = after_scheme.find('/').map(|at| &after_scheme[at..]);
            if sent != Some(url.path()) {
                return Err(WireError::Invalid(FIELD));
            }
            url.path().to_string()
        } else {
            let base = webdav_path.ok_or(WireError::Invalid(FIELD))?;
            format!(
                "{}/{}",
                base.trim_end_matches('/'),
                self.uri.trim_start_matches('/')
            )
        };
        if !is_plain_path(&path) || has_encoded_separator(&path) {
            return Err(WireError::Invalid(FIELD));
        }
        let path = path.trim_end_matches('/').to_string();
        if let Some(base) = webdav_path {
            let base = base.trim_end_matches('/');
            let below = path
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1);
            if !below {
                return Err(WireError::Invalid(FIELD));
            }
        }
        Ok(path)
    }
}

/// `POST /ocm/shares`, normalised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingShare {
    pub share_with: FederatedAddress,
    pub name: String,
    pub description: String,
    pub provider_id: String,
    pub owner: FederatedAddress,
    /// `sender`, else Nextcloud's `sharedBy`, else the owner.
    pub sender: FederatedAddress,
    pub owner_display_name: String,
    pub sender_display_name: String,
    /// What the payload says. Nextcloud says `file` for a folder too, so
    /// this is a hint; the share's own properties decide.
    pub says_folder: bool,
    /// Unix seconds; `None` for none (OpenCloud sends 0).
    pub expiration: Option<i64>,
    pub access: IncomingAccess,
}

pub fn parse_share(body: &[u8]) -> Result<IncomingShare, WireError> {
    let doc = object(body)?;

    let address = |key: &'static str| -> Result<Option<FederatedAddress>, WireError> {
        match text(&doc, key)? {
            Some(raw) if raw.len() > MAX_ADDRESS => Err(WireError::Invalid(key)),
            Some(raw) if !raw.trim().is_empty() => FederatedAddress::parse(&raw)
                .map(Some)
                .map_err(|_: OcmAddressError| WireError::Invalid(key)),
            _ => Ok(None),
        }
    };

    let share_with = address("shareWith")?.ok_or(WireError::Missing("shareWith"))?;
    let owner = address("owner")?.ok_or(WireError::Missing("owner"))?;
    let sender = match address("sender")? {
        Some(sender) => sender,
        None => address("sharedBy")?.unwrap_or_else(|| owner.clone()),
    };

    let name = clean(&required(&doc, "name", MAX_NAME * 4)?, MAX_NAME);
    if name.is_empty() {
        return Err(WireError::Missing("name"));
    }
    // A string in OCM; older peers send the row id as a number.
    let provider_id = match doc.get("providerId") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= MAX_PROVIDER_ID => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        None | Some(Value::Null) => return Err(WireError::Missing("providerId")),
        Some(_) => return Err(WireError::Invalid("providerId")),
    };
    if provider_id.chars().any(char::is_control) {
        return Err(WireError::Invalid("providerId"));
    }

    match required(&doc, "shareType", 32)?.as_str() {
        "user" => {}
        "group" | "federation" => return Err(WireError::Unsupported("shareType")),
        _ => return Err(WireError::Invalid("shareType")),
    }
    let says_folder = match required(&doc, "resourceType", 32)?.as_str() {
        "file" => false,
        "folder" => true,
        _ => return Err(WireError::Unsupported("resourceType")),
    };

    let expiration = match doc.get("expiration") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(0) => None,
            Some(seconds) if seconds > 0 => Some(seconds),
            _ => return Err(WireError::Invalid("expiration")),
        },
        Some(_) => return Err(WireError::Invalid("expiration")),
    };

    let protocol = match doc.get("protocol") {
        Some(Value::Object(p)) => p,
        None | Some(Value::Null) => return Err(WireError::Missing("protocol")),
        Some(_) => return Err(WireError::Invalid("protocol")),
    };

    Ok(IncomingShare {
        share_with,
        name,
        description: display_long(&doc, "description"),
        provider_id,
        owner,
        sender,
        owner_display_name: display(&doc, "ownerDisplayName"),
        sender_display_name: match display(&doc, "senderDisplayName") {
            s if s.is_empty() => display(&doc, "sharedByDisplayName"),
            s => s,
        },
        says_folder,
        expiration,
        access: parse_access(protocol)?,
    })
}

fn display_long(map: &Map<String, Value>, key: &'static str) -> String {
    match map.get(key) {
        Some(Value::String(s)) => clean(s, MAX_TEXT),
        _ => String::new(),
    }
}

fn parse_access(protocol: &Map<String, Value>) -> Result<IncomingAccess, WireError> {
    let secret_of = |holder: &Map<String, Value>| -> Result<Option<String>, WireError> {
        match holder.get("sharedSecret") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s))
                if !s.is_empty() && s.len() <= MAX_SECRET && !s.chars().any(char::is_control) =>
            {
                Ok(Some(s.clone()))
            }
            Some(_) => Err(WireError::Invalid("protocol.sharedSecret")),
        }
    };

    // The object form wins when both are present (OpenCloud sends an
    // empty `options` beside it).
    if let Some(Value::Object(webdav)) = protocol.get("webdav") {
        let secret =
            secret_of(webdav)?.ok_or(WireError::Missing("protocol.webdav.sharedSecret"))?;
        // `uri` since 1.1; a few 1.1 senders still call it `url`.
        let uri = match webdav.get("uri").or_else(|| webdav.get("url")) {
            Some(Value::String(u)) if !u.trim().is_empty() && u.len() <= MAX_URI => {
                u.trim().to_string()
            }
            None | Some(Value::Null) => return Err(WireError::Missing("protocol.webdav.uri")),
            Some(_) => return Err(WireError::Invalid("protocol.webdav.uri")),
        };
        if uri.chars().any(char::is_control) {
            return Err(WireError::Invalid("protocol.webdav.uri"));
        }
        let write = match webdav.get("permissions") {
            Some(Value::Array(list)) => list.iter().any(|p| p.as_str() == Some("write")),
            _ => false,
        };
        return Ok(IncomingAccess { uri, secret, write });
    }

    match protocol.get("name").and_then(Value::as_str) {
        Some("webdav") | Some("multi") | None => {}
        Some(_) => return Err(WireError::Unsupported("protocol.name")),
    }
    // The 1.0 form (Nextcloud up to 34): the secret sits in `options` and
    // there is no address. Named as unsupported, not as malformed.
    if let Some(Value::Object(options)) = protocol.get("options")
        && secret_of(options)?.is_some()
    {
        return Err(WireError::Unsupported("protocol.options"));
    }
    Err(WireError::Missing("protocol.webdav"))
}

// ── Share creation, outbound ─────────────────────────────────────────────

/// A share we are about to offer.
#[derive(Debug, Clone)]
pub struct OutgoingShare<'a> {
    pub share_with: &'a FederatedAddress,
    pub name: &'a str,
    pub provider_id: &'a str,
    /// `identifier@host` of the item's owner and of the person sharing.
    pub owner: &'a str,
    pub sender: &'a str,
    pub owner_display_name: &'a str,
    pub sender_display_name: &'a str,
    pub is_folder: bool,
    pub write: bool,
    /// Unix seconds.
    pub expiration: Option<i64>,
    pub secret: &'a str,
    /// Absolute URL of the share on our WebDAV door.
    pub webdav_uri: &'a str,
}

/// The body of `POST {endPoint}/shares`.
///
/// `sharedBy` rides beside `sender` because older readers look for it;
/// `options` is present and empty because OpenCloud refuses a non-empty
/// one and some readers expect the key.
pub fn share_body(share: &OutgoingShare<'_>) -> Value {
    let permissions: &[&str] = if share.write {
        &["read", "write"]
    } else {
        &["read"]
    };
    let mut body = json!({
        "shareWith": share.share_with.to_string(),
        "name": share.name,
        "description": "",
        "providerId": share.provider_id,
        "owner": share.owner,
        "ownerDisplayName": share.owner_display_name,
        "sender": share.sender,
        "senderDisplayName": share.sender_display_name,
        "sharedBy": share.sender,
        "sharedByDisplayName": share.sender_display_name,
        "shareType": "user",
        "resourceType": if share.is_folder { "folder" } else { "file" },
        "protocol": {
            "name": "multi",
            "options": {},
            "webdav": {
                "uri": share.webdav_uri,
                "sharedSecret": share.secret,
                "permissions": permissions,
            },
        },
    });
    if let (Some(expiration), Some(map)) = (share.expiration, body.as_object_mut()) {
        map.insert("expiration".to_string(), json!(expiration));
    }
    body
}

/// The `recipientDisplayName` of a share response, when the peer sent
/// one. Any 2xx counts as accepted whatever the body: OpenCloud answers
/// `{}`, some peers nothing at all.
pub fn recipient_display_name(body: &[u8]) -> Option<String> {
    let doc = object(body).ok()?;
    let name = display(&doc, "recipientDisplayName");
    (!name.is_empty()).then_some(name)
}

// ── Notifications ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationKind {
    ShareAccepted,
    ShareDeclined,
    ShareUnshared,
    /// A type we do not act on (reshare requests, permission changes).
    Other(String),
}

impl NotificationKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::ShareAccepted => "SHARE_ACCEPTED",
            Self::ShareDeclined => "SHARE_DECLINED",
            Self::ShareUnshared => "SHARE_UNSHARED",
            Self::Other(other) => other,
        }
    }
}

/// `POST /ocm/notifications`, normalised from either the 1.0 body
/// (`providerId` at the top, `notification.sharedSecret`) or the later
/// one (`senderDomain`, `notification.file.providerId`).
///
/// Read for the audit trail only: like OpenCloud, this server
/// acknowledges a notification and changes nothing on it. The endpoint is
/// unauthenticated, and no access decision here waits for a peer's word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingNotification {
    pub kind: NotificationKind,
    pub provider_id: String,
    pub shared_secret: Option<String>,
    pub sender_domain: Option<OcmHost>,
}

pub fn parse_notification(body: &[u8]) -> Result<IncomingNotification, WireError> {
    let doc = object(body)?;
    let kind = match required(&doc, "notificationType", 64)?.as_str() {
        "SHARE_ACCEPTED" => NotificationKind::ShareAccepted,
        "SHARE_DECLINED" => NotificationKind::ShareDeclined,
        "SHARE_UNSHARED" => NotificationKind::ShareUnshared,
        other => NotificationKind::Other(clean(other, 64)),
    };
    let inner = doc.get("notification").and_then(Value::as_object);
    let id_text = |value: Option<&Value>| match value {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= MAX_PROVIDER_ID => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    let provider_id = id_text(doc.get("providerId"))
        .or_else(|| {
            id_text(
                inner
                    .and_then(|n| n.get("file"))
                    .and_then(|f| f.get("providerId")),
            )
        })
        .ok_or(WireError::Missing("providerId"))?;
    let shared_secret = inner
        .and_then(|n| n.get("sharedSecret"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_SECRET)
        .map(str::to_string);
    let sender_domain = doc
        .get("senderDomain")
        .and_then(Value::as_str)
        .and_then(|raw| OcmHost::parse(raw).ok());
    Ok(IncomingNotification {
        kind,
        provider_id,
        shared_secret,
        sender_domain,
    })
}

// ── Invitations ──────────────────────────────────────────────────────────

/// `POST /ocm/invite-accepted`, and its answer: the two sides tell each
/// other who they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvitePerson {
    #[serde(rename = "userID")]
    pub user_id: String,
    pub email: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteAccepted {
    pub recipient_provider: OcmHost,
    pub token: String,
    pub person: InvitePerson,
}

pub fn parse_invite_accepted(body: &[u8]) -> Result<InviteAccepted, WireError> {
    let doc = object(body)?;
    let recipient_provider = OcmHost::parse(&required(&doc, "recipientProvider", 300)?)
        .map_err(|_| WireError::Invalid("recipientProvider"))?;
    let token = required(&doc, "token", super::ocm_address::MAX_INVITE_TOKEN_LEN)?;
    if !super::ocm_address::is_valid_invite_token(&token) {
        return Err(WireError::Invalid("token"));
    }
    Ok(InviteAccepted {
        recipient_provider,
        token,
        person: parse_person(&doc)?,
    })
}

/// The `{userID, email, name}` of an invite-accepted request or answer.
pub fn parse_invite_person(body: &[u8]) -> Result<InvitePerson, WireError> {
    parse_person(&object(body)?)
}

fn parse_person(doc: &Map<String, Value>) -> Result<InvitePerson, WireError> {
    let user_id = required(doc, "userID", super::ocm_address::MAX_IDENTIFIER_LEN)?;
    if user_id.chars().any(char::is_control) {
        return Err(WireError::Invalid("userID"));
    }
    Ok(InvitePerson {
        user_id,
        email: display(doc, "email"),
        name: display(doc, "name"),
    })
}

pub fn invite_accepted_body(our_host: &OcmHost, token: &str, person: &InvitePerson) -> Value {
    json!({
        "recipientProvider": our_host.as_str(),
        "token": token,
        "userID": person.user_id,
        "email": person.email,
        "name": person.name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> OcmHost {
        OcmHost::parse(s).unwrap()
    }

    // Captured from the official OpenCloud 9.1.1 image (OC_ENABLE_OCM=true).
    const OPENCLOUD_DISCOVERY: &str = r#"{"enabled":true,"apiVersion":"1.2.0",
        "endPoint":"https://cloud.example/ocm","provider":"OpenCloud",
        "resourceTypes":[{"name":"file","shareTypes":["user"],"protocols":{"webdav":"/dav/ocm"}}],
        "capabilities":["invites","webdav-uri","protocol-object","invite-wayf"],
        "inviteAcceptDialog":"https://cloud.example/open-cloud-mesh/accept-invite"}"#;

    // Nextcloud 33, assembled from its serializer.
    const NEXTCLOUD_DISCOVERY: &str = r#"{"enabled":true,"apiVersion":"1.0-proposal1",
        "version":"1.1.0","endPoint":"https://nc.example/ocm",
        "publicKey":{"keyId":"https://nc.example/ocm#signature","publicKeyPem":"-----BEGIN PUBLIC KEY-----\n"},
        "provider":"Nextcloud 33.0.12.2",
        "resourceTypes":[{"name":"file","shareTypes":["user","group"],
          "protocols":{"webdav":"/public.php/webdav/"}}],
        "capabilities":["notifications","shares"]}"#;

    #[test]
    fn opencloud_discovery_is_read() {
        let d = parse_discovery(OPENCLOUD_DISCOVERY.as_bytes(), &host("cloud.example")).unwrap();
        assert_eq!(d.end_point_path, "/ocm");
        assert_eq!(d.webdav_path.as_deref(), Some("/dav/ocm"));
        assert_eq!(d.api_version, "1.2.0");
        assert_eq!(d.provider.as_deref(), Some("OpenCloud"));
        assert!(d.speaks_protocol_object());
        assert!(d.supports_invites());
        assert_eq!(
            d.invite_accept_dialog.as_deref(),
            Some("https://cloud.example/open-cloud-mesh/accept-invite")
        );
    }

    // Nextcloud up to 34 only reads the 1.0 form of a share. Its discovery
    // is read fine; what marks it as a server we cannot exchange with is
    // the missing capability, which the partner service turns into a
    // refusal with a reason an administrator can act on.
    #[test]
    fn nextcloud_discovery_is_read_and_lacks_the_protocol_object() {
        let d = parse_discovery(NEXTCLOUD_DISCOVERY.as_bytes(), &host("nc.example")).unwrap();
        assert_eq!(d.end_point_path, "/ocm");
        assert_eq!(d.webdav_path.as_deref(), Some("/public.php/webdav"));
        assert_eq!(d.api_version, "1.0-proposal1");
        assert!(!d.speaks_protocol_object());
        assert!(!d.supports_invites());
        assert_eq!(d.invite_accept_dialog, None);
    }

    // A server can speak the share form this server sends and still
    // offer no invitations. It used to be added as a partner all the
    // same and then sat on the list, approved, with no way to make a
    // single contact. The two places that asked "does it invite?" also
    // disagreed about a server that publishes an invitation page without
    // the capability; there is one rule now, and the page is not it.
    #[test]
    fn a_server_without_the_invites_capability_does_not_support_invitations() {
        let without = OPENCLOUD_DISCOVERY.replace("\"invites\",", "");
        let d = parse_discovery(without.as_bytes(), &host("cloud.example")).unwrap();
        assert!(d.speaks_protocol_object());
        assert!(d.invite_accept_dialog.is_some());
        assert!(!d.supports_invites());
        assert!(!capabilities_support_invites(&d.capabilities));

        // The older spelling of the same capability counts.
        let old_spelling = OPENCLOUD_DISCOVERY.replace("\"invites\"", "\"/invite-accepted\"");
        let d = parse_discovery(old_spelling.as_bytes(), &host("cloud.example")).unwrap();
        assert!(d.supports_invites());
        // "invite-wayf" on its own is another capability.
        assert!(!capabilities_support_invites(&["invite-wayf".to_string()]));
    }

    #[test]
    fn our_own_discovery_reads_back_and_keeps_the_base_path() {
        let ours = own_discovery("https://a.test:8443/cloud");
        let d = parse_discovery(ours.to_string().as_bytes(), &host("a.test:8443")).unwrap();
        assert_eq!(d.end_point_path, "/cloud/ocm");
        assert_eq!(d.webdav_path.as_deref(), Some("/cloud/ocm/dav"));
        assert!(d.speaks_protocol_object());
        assert!(d.supports_invites());
        assert_eq!(
            d.invite_accept_dialog.as_deref(),
            Some("https://a.test:8443/cloud/partners")
        );
        assert_eq!(ours["version"], OCM_API_VERSION);
        assert_eq!(ours["provider"], "OxiNimbus");
    }

    // What the two peers need of the document, each pinned because the
    // failure is silent on our side: OpenCloud decodes `protocols` as a map
    // of strings; Nextcloud caches the document for a day and refuses to
    // send while `enabled` is not true; a signing capability would make a
    // newer Nextcloud sign and exchange tokens, which we do not answer.
    #[test]
    fn our_own_discovery_is_what_peers_can_read() {
        let ours = own_discovery("https://a.test");
        assert_eq!(ours["enabled"], true);
        assert_eq!(ours["endPoint"], "https://a.test/ocm");
        let protocols = ours["resourceTypes"][0]["protocols"].as_object().unwrap();
        assert!(protocols.values().all(Value::is_string));
        assert_eq!(protocols["webdav"], "/ocm/dav/");
        let capabilities: Vec<&str> = ours["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(capabilities, ["invites", "protocol-object", "webdav-uri"]);
        assert!(ours.get("publicKey").is_none());
    }

    #[test]
    fn a_disabled_peer_is_reported_as_such() {
        let off = OPENCLOUD_DISCOVERY.replace("\"enabled\":true", "\"enabled\":false");
        assert_eq!(
            parse_discovery(off.as_bytes(), &host("cloud.example")),
            Err(WireError::Disabled)
        );
    }

    // The discovery document comes from the partner. It must not be able
    // to move our calls, and with them a share's secret, to another host.
    #[test]
    fn a_discovery_document_cannot_point_at_another_host() {
        let elsewhere =
            OPENCLOUD_DISCOVERY.replace("https://cloud.example/ocm", "https://evil.test/ocm");
        assert_eq!(
            parse_discovery(elsewhere.as_bytes(), &host("cloud.example")),
            Err(WireError::OtherHost("endPoint"))
        );
        let other_port = OPENCLOUD_DISCOVERY.replace(
            "https://cloud.example/ocm",
            "https://cloud.example:8443/ocm",
        );
        assert_eq!(
            parse_discovery(other_port.as_bytes(), &host("cloud.example")),
            Err(WireError::OtherHost("endPoint"))
        );
        let dav_elsewhere =
            OPENCLOUD_DISCOVERY.replace("\"/dav/ocm\"", "\"https://evil.test/dav\"");
        assert_eq!(
            parse_discovery(dav_elsewhere.as_bytes(), &host("cloud.example")),
            Err(WireError::OtherHost("protocols.webdav"))
        );
        // The dialog is only a link for people: dropped, not fatal.
        let dialog_elsewhere = OPENCLOUD_DISCOVERY.replace(
            "https://cloud.example/open-cloud-mesh/accept-invite",
            "https://evil.test/accept",
        );
        let d = parse_discovery(dialog_elsewhere.as_bytes(), &host("cloud.example")).unwrap();
        assert_eq!(d.invite_accept_dialog, None);
    }

    #[test]
    fn discovery_paths_cannot_climb_or_carry_a_query() {
        for bad in [
            "/dav/../admin",
            "/dav//ocm",
            "dav/ocm",
            "/dav?x=1",
            "/dav\\ocm",
            "/dav/./ocm",
        ] {
            let doc = OPENCLOUD_DISCOVERY.replace("/dav/ocm", &bad.replace('\\', "\\\\"));
            assert!(
                parse_discovery(doc.as_bytes(), &host("cloud.example")).is_err(),
                "{bad}"
            );
        }
        let query = OPENCLOUD_DISCOVERY
            .replace("https://cloud.example/ocm", "https://cloud.example/ocm?x=1");
        assert!(parse_discovery(query.as_bytes(), &host("cloud.example")).is_err());
        let userinfo =
            OPENCLOUD_DISCOVERY.replace("https://cloud.example/ocm", "https://a@cloud.example/ocm");
        assert!(parse_discovery(userinfo.as_bytes(), &host("cloud.example")).is_err());
    }

    #[test]
    fn discovery_needs_an_endpoint_and_a_version() {
        assert_eq!(
            parse_discovery(b"<html>", &host("cloud.example")),
            Err(WireError::NotJson)
        );
        assert_eq!(
            parse_discovery(b"{\"apiVersion\":\"1.2.0\"}", &host("cloud.example")),
            Err(WireError::Missing("endPoint"))
        );
        assert_eq!(
            parse_discovery(
                b"{\"endPoint\":\"https://cloud.example/ocm\"}",
                &host("cloud.example")
            ),
            Err(WireError::Missing("apiVersion"))
        );
    }

    // What OpenCloud 9.1.1 (reva 2.52.4) sends.
    const OPENCLOUD_SHARE: &str = r#"{"shareWith":"7f2c7c44-3d1b-4a31-9e0b-3d0d6a0b8f10@a.test",
        "name":"report.pdf","description":"","providerId":"5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11",
        "owner":"4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example@cloud.example",
        "sender":"4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example@cloud.example",
        "ownerDisplayName":"","senderDisplayName":"Alan Turing","shareType":"user",
        "expiration":0,"resourceType":"folder",
        "protocol":{"name":"multi","options":{},
          "webdav":{"sharedSecret":"0123456789abcdef0123456789abcdef","permissions":["read","write"],
                    "uri":"https://cloud.example/dav/ocm/5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11"}}}"#;

    // What Nextcloud 33 sends.
    const NEXTCLOUD_SHARE: &str = r#"{"shareWith":"bob@https://a.test","shareType":"user",
        "name":"Photos","resourceType":"file","description":"","providerId":"42",
        "owner":"alice@nc.example","ownerDisplayName":"alice",
        "sharedBy":"carol@nc.example","sharedByDisplayName":"carol",
        "protocol":{"name":"webdav","options":{"sharedSecret":"abcdefghijklmno",
          "permissions":"{http://open-cloud-mesh.org/ns}share-permissions"}}}"#;

    #[test]
    fn an_opencloud_share_is_read() {
        let s = parse_share(OPENCLOUD_SHARE.as_bytes()).unwrap();
        assert_eq!(
            s.share_with.identifier,
            "7f2c7c44-3d1b-4a31-9e0b-3d0d6a0b8f10"
        );
        assert_eq!(s.share_with.host.as_str(), "a.test");
        assert_eq!(s.sender.host.as_str(), "cloud.example");
        assert_eq!(
            s.sender.identifier,
            "4c510ada-c86b-4815-8820-42cdf82c3d51@https://idp.example"
        );
        assert_eq!(s.name, "report.pdf");
        assert_eq!(s.provider_id, "5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11");
        assert!(s.says_folder);
        assert_eq!(s.expiration, None);
        assert_eq!(s.sender_display_name, "Alan Turing");
        assert_eq!(
            s.access,
            IncomingAccess {
                uri: "https://cloud.example/dav/ocm/5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11".into(),
                secret: "0123456789abcdef0123456789abcdef".into(),
                write: true,
            }
        );
        assert_eq!(
            s.access
                .path_on(&host("cloud.example"), Some("/dav/ocm"), false)
                .unwrap(),
            "/dav/ocm/5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11"
        );
    }

    fn access(uri: &str) -> IncomingAccess {
        IncomingAccess {
            uri: uri.into(),
            secret: "s".into(),
            write: false,
        }
    }

    // The share's address comes from an unauthenticated request. It decides
    // where this server sends the secret, so it may only ever be a path
    // below the WebDAV root the approved partner published.
    #[test]
    fn a_share_can_only_be_read_from_below_the_partners_own_webdav_path() {
        let partner = host("cloud.example");
        let on = |uri: &str| access(uri).path_on(&partner, Some("/dav/ocm"), false);
        assert_eq!(
            on("https://cloud.example/dav/ocm/abc").unwrap(),
            "/dav/ocm/abc"
        );
        assert_eq!(
            on("https://cloud.example/dav/ocm/abc/").unwrap(),
            "/dav/ocm/abc"
        );
        // A relative id is taken below the published path.
        assert_eq!(on("abc").unwrap(), "/dav/ocm/abc");
        assert_eq!(on("/abc").unwrap(), "/dav/ocm/abc");

        assert_eq!(
            on("https://evil.test/dav/ocm/abc"),
            Err(WireError::OtherHost("protocol.webdav.uri"))
        );
        assert_eq!(
            on("https://cloud.example:8443/dav/ocm/abc"),
            Err(WireError::OtherHost("protocol.webdav.uri"))
        );
        for bad in [
            "http://cloud.example/dav/ocm/abc",
            "https://user@cloud.example/dav/ocm/abc",
            "https://cloud.example/dav/ocm/abc?x=1",
            "https://cloud.example/dav/ocm/abc#x",
            "https://cloud.example/dav/ocm/../../admin",
            "https://cloud.example/dav/ocm/%2e%2e/admin",
            "https://cloud.example/dav/ocm//abc",
            "https://cloud.example/remote.php/dav/files/admin",
            "https://cloud.example/dav/ocm",
            "https://cloud.example/dav/ocmx/abc",
            "https://cloud.example",
            "ftp://cloud.example/dav/ocm/abc",
            "../admin",
        ] {
            assert!(on(bad).is_err(), "{bad}");
        }
        // Plain HTTP only for a partner the operator listed that way.
        assert_eq!(
            access("http://cloud.example/dav/ocm/abc")
                .path_on(&partner, Some("/dav/ocm"), true)
                .unwrap(),
            "/dav/ocm/abc"
        );
        // A partner that published no WebDAV path: any plain path on its
        // host, but never a relative id.
        assert_eq!(
            access("https://cloud.example/x/abc")
                .path_on(&partner, None, false)
                .unwrap(),
            "/x/abc"
        );
        assert!(access("abc").path_on(&partner, None, false).is_err());
    }

    // Nextcloud up to 34. Not "malformed": the audit line and the docs
    // should say which kind of server was turned away.
    #[test]
    fn a_share_in_the_old_form_is_named_as_unsupported() {
        assert_eq!(
            parse_share(NEXTCLOUD_SHARE.as_bytes()),
            Err(WireError::Unsupported("protocol.options"))
        );
    }

    #[test]
    fn numeric_ids_and_positive_expiry_are_accepted() {
        let doc = OPENCLOUD_SHARE
            .replace(
                "\"providerId\":\"5e2d2c1e-91a8-4b5c-a7de-0c8f7a2f9b11\"",
                "\"providerId\":42",
            )
            .replace("\"expiration\":0", "\"expiration\":1798761600");
        let s = parse_share(doc.as_bytes()).unwrap();
        assert_eq!(s.provider_id, "42");
        assert_eq!(s.expiration, Some(1_798_761_600));
    }

    #[test]
    fn share_payloads_missing_what_we_need_are_refused_by_name() {
        let without = |key: &str| {
            let mut doc: Map<String, Value> = serde_json::from_str(OPENCLOUD_SHARE).unwrap();
            doc.remove(key);
            parse_share(Value::Object(doc).to_string().as_bytes())
        };
        assert_eq!(without("shareWith"), Err(WireError::Missing("shareWith")));
        assert_eq!(without("owner"), Err(WireError::Missing("owner")));
        assert_eq!(without("name"), Err(WireError::Missing("name")));
        assert_eq!(without("providerId"), Err(WireError::Missing("providerId")));
        assert_eq!(without("shareType"), Err(WireError::Missing("shareType")));
        assert_eq!(
            without("resourceType"),
            Err(WireError::Missing("resourceType"))
        );
        assert_eq!(without("protocol"), Err(WireError::Missing("protocol")));
        assert_eq!(parse_share(b"[]"), Err(WireError::NotJson));
        assert_eq!(parse_share(b"not json"), Err(WireError::NotJson));
    }

    #[test]
    fn unsupported_kinds_of_share_are_named_as_unsupported() {
        let group = OPENCLOUD_SHARE.replace("\"shareType\":\"user\"", "\"shareType\":\"group\"");
        assert_eq!(
            parse_share(group.as_bytes()),
            Err(WireError::Unsupported("shareType"))
        );
        let calendar = OPENCLOUD_SHARE.replace(
            "\"resourceType\":\"folder\"",
            "\"resourceType\":\"calendar\"",
        );
        assert_eq!(
            parse_share(calendar.as_bytes()),
            Err(WireError::Unsupported("resourceType"))
        );
        let ssh = r#"{"shareWith":"bob@a.test","name":"x","providerId":"1","owner":"a@b.test",
            "sender":"a@b.test","shareType":"user","resourceType":"file",
            "protocol":{"name":"ssh","ssh":{"uri":"x"}}}"#;
        assert_eq!(
            parse_share(ssh.as_bytes()),
            Err(WireError::Unsupported("protocol.name"))
        );
    }

    #[test]
    fn a_share_without_a_secret_is_refused() {
        let no_secret =
            OPENCLOUD_SHARE.replace("\"sharedSecret\":\"0123456789abcdef0123456789abcdef\",", "");
        assert_eq!(
            parse_share(no_secret.as_bytes()),
            Err(WireError::Missing("protocol.webdav.sharedSecret"))
        );
        let no_protocol_body = r#"{"shareWith":"bob@a.test","name":"x","providerId":"1",
            "owner":"a@b.test","sender":"a@b.test","shareType":"user","resourceType":"file",
            "protocol":{"name":"webdav","options":{}}}"#;
        assert_eq!(
            parse_share(no_protocol_body.as_bytes()),
            Err(WireError::Missing("protocol.webdav"))
        );
    }

    #[test]
    fn names_from_peers_lose_control_characters_and_excess_length() {
        let doc =
            OPENCLOUD_SHARE.replace("\"name\":\"report.pdf\"", "\"name\":\"Pho\\u0000tos\\n\"");
        assert_eq!(parse_share(doc.as_bytes()).unwrap().name, "Photos");
        let long = OPENCLOUD_SHARE.replace(
            "\"ownerDisplayName\":\"\"",
            &format!("\"ownerDisplayName\":\"{}\"", "é".repeat(400)),
        );
        let s = parse_share(long.as_bytes()).unwrap();
        assert!(s.owner_display_name.len() <= 255);
        assert!(s.owner_display_name.chars().all(|c| c == 'é'));
    }

    fn outgoing<'a>(to: &'a FederatedAddress, is_folder: bool, write: bool) -> OutgoingShare<'a> {
        OutgoingShare {
            share_with: to,
            name: "Plans",
            provider_id: "9b0c6f0e-2f55-4b0e-8a3c-0e9a1d2c3b4a",
            owner: "11111111-1111-4111-8111-111111111111@a.test",
            sender: "22222222-2222-4222-8222-222222222222@a.test",
            owner_display_name: "Ada",
            sender_display_name: "Grace",
            is_folder,
            write,
            expiration: None,
            secret: "s3cr3t-value",
            webdav_uri: "https://a.test/ocm/dav/9b0c6f0e-2f55-4b0e-8a3c-0e9a1d2c3b4a",
        }
    }

    // OpenCloud refuses a non-empty `protocol.options` and any protocol
    // key it does not know; it needs `providerId` as a string.
    #[test]
    fn the_share_we_send_is_what_opencloud_accepts() {
        let to = FederatedAddress::parse("u-1@https://idp.example@cloud.example").unwrap();
        let body = share_body(&outgoing(&to, true, true));
        assert_eq!(body["shareWith"], "u-1@https://idp.example@cloud.example");
        assert_eq!(body["resourceType"], "folder");
        assert_eq!(body["shareType"], "user");
        assert!(body["providerId"].is_string());
        assert!(body.get("expiration").is_none());
        assert_eq!(body["sharedBy"], body["sender"]);
        assert_eq!(body["senderDisplayName"], "Grace");
        let protocol = body["protocol"].as_object().unwrap();
        let mut keys: Vec<&str> = protocol.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["name", "options", "webdav"]);
        assert_eq!(protocol["options"], json!({}));
        assert_eq!(protocol["webdav"]["permissions"], json!(["read", "write"]));
        assert_eq!(protocol["webdav"]["sharedSecret"], "s3cr3t-value");
        assert_eq!(
            protocol["webdav"]["uri"],
            "https://a.test/ocm/dav/9b0c6f0e-2f55-4b0e-8a3c-0e9a1d2c3b4a"
        );
        let read_only = share_body(&outgoing(&to, false, false));
        assert_eq!(read_only["resourceType"], "file");
        assert_eq!(
            read_only["protocol"]["webdav"]["permissions"],
            json!(["read"])
        );
    }

    #[test]
    fn what_we_send_we_also_accept() {
        let to = FederatedAddress::parse("bob@b.test").unwrap();
        let mut share = outgoing(&to, true, false);
        share.expiration = Some(1_798_761_600);
        let read = parse_share(share_body(&share).to_string().as_bytes()).unwrap();
        assert_eq!(read.share_with, to);
        assert_eq!(read.expiration, Some(1_798_761_600));
        assert!(read.says_folder);
        assert!(!read.access.write);
        assert_eq!(read.sender_display_name, "Grace");
        assert_eq!(
            read.access
                .path_on(&host("a.test"), Some("/ocm/dav"), false)
                .unwrap(),
            "/ocm/dav/9b0c6f0e-2f55-4b0e-8a3c-0e9a1d2c3b4a"
        );
    }

    #[test]
    fn share_answers_are_read_leniently() {
        assert_eq!(recipient_display_name(b"{}"), None);
        assert_eq!(recipient_display_name(b""), None);
        assert_eq!(recipient_display_name(b"<html>"), None);
        assert_eq!(
            recipient_display_name(br#"{"recipientDisplayName":"Bob B","recipientUserId":"bob"}"#)
                .as_deref(),
            Some("Bob B")
        );
    }

    #[test]
    fn notifications_are_read_in_both_generations() {
        let legacy =
            br#"{"notificationType":"SHARE_ACCEPTED","resourceType":"file","providerId":"42",
            "notification":{"sharedSecret":"s3cr3t","message":"Recipient accept the share"}}"#;
        let n = parse_notification(legacy).unwrap();
        assert_eq!(n.kind, NotificationKind::ShareAccepted);
        assert_eq!(n.provider_id, "42");
        assert_eq!(n.shared_secret.as_deref(), Some("s3cr3t"));
        assert_eq!(n.sender_domain, None);

        let current = br#"{"notificationType":"SHARE_DECLINED","resourceType":"file","shareType":"user",
            "senderDomain":"receiver.example.org","notification":{"message":"x","file":{"providerId":"42"}}}"#;
        let n = parse_notification(current).unwrap();
        assert_eq!(n.kind, NotificationKind::ShareDeclined);
        assert_eq!(n.provider_id, "42");
        assert_eq!(n.shared_secret, None);
        assert_eq!(n.sender_domain, Some(host("receiver.example.org")));

        let other = br#"{"notificationType":"REQUEST_RESHARE","providerId":7,"notification":{}}"#;
        let n = parse_notification(other).unwrap();
        assert_eq!(n.kind, NotificationKind::Other("REQUEST_RESHARE".into()));
        assert_eq!(n.provider_id, "7");

        assert_eq!(
            parse_notification(br#"{"notificationType":"SHARE_UNSHARED","notification":{}}"#),
            Err(WireError::Missing("providerId"))
        );
        assert_eq!(
            parse_notification(br#"{"providerId":"1"}"#),
            Err(WireError::Missing("notificationType"))
        );
    }

    #[test]
    fn invite_acceptance_round_trips() {
        let person = InvitePerson {
            user_id: "4c510ada@https://idp.example".into(),
            email: "alan@cloud.example".into(),
            name: "Alan Turing".into(),
        };
        let body = invite_accepted_body(&host("cloud.example"), "tok-123", &person);
        let parsed = parse_invite_accepted(body.to_string().as_bytes()).unwrap();
        assert_eq!(parsed.recipient_provider, host("cloud.example"));
        assert_eq!(parsed.token, "tok-123");
        assert_eq!(parsed.person, person);
        // The answer is the same three members.
        assert_eq!(
            parse_invite_person(serde_json::to_vec(&person).unwrap().as_slice()).unwrap(),
            person
        );
        assert_eq!(
            serde_json::to_value(&person).unwrap(),
            json!({"userID":"4c510ada@https://idp.example","email":"alan@cloud.example","name":"Alan Turing"})
        );
    }

    #[test]
    fn invite_acceptance_needs_a_provider_a_token_and_a_user() {
        assert_eq!(
            parse_invite_accepted(br#"{"token":"t","userID":"u"}"#),
            Err(WireError::Missing("recipientProvider"))
        );
        assert_eq!(
            parse_invite_accepted(br#"{"recipientProvider":"cloud.example","userID":"u"}"#),
            Err(WireError::Missing("token"))
        );
        assert_eq!(
            parse_invite_accepted(br#"{"recipientProvider":"cloud.example","token":"t"}"#),
            Err(WireError::Missing("userID"))
        );
        assert_eq!(
            parse_invite_accepted(
                br#"{"recipientProvider":"https://cloud.example/x/y","token":"t","userID":"u"}"#
            ),
            Err(WireError::Invalid("recipientProvider"))
        );
        assert_eq!(
            parse_invite_accepted(
                br#"{"recipientProvider":"cloud.example","token":"t t","userID":"u"}"#
            ),
            Err(WireError::Invalid("token"))
        );
        // E-mail and name are optional in practice.
        let minimal = parse_invite_accepted(
            br#"{"recipientProvider":"cloud.example","token":"t","userID":"u"}"#,
        )
        .unwrap();
        assert_eq!(minimal.person.email, "");
    }

    // The three addresses anyone can post to hand a peer's text to the
    // address parser. A host whose 7th or 8th byte lies inside a
    // character used to panic there (a slice at the length of `http://`
    // or `https://`): the connection was cut with no answer and no audit
    // line. Each of them must read the name, or refuse it, like any other.
    #[test]
    fn a_peers_host_with_a_character_across_the_scheme_length_does_not_panic() {
        for (raw, ascii) in [
            ("société.example", "xn--socit-esab.example"),
            ("abcdefé.example", "xn--abcdef-gva.example"),
        ] {
            let share = json!({
                "shareWith": format!("7f2c7c44-3d1b-4a31-9e0b-3d0d6a0b8f10@{raw}"),
                "name": "report.pdf", "providerId": "p1",
                "owner": format!("alan@{raw}"), "sender": format!("alan@{raw}"),
                "sharedBy": format!("alan@{raw}"),
                "shareType": "user", "resourceType": "file",
                "protocol": {"name": "multi", "webdav": {
                    "sharedSecret": "0123456789abcdef", "uri": "abc"}},
            });
            let read = parse_share(share.to_string().as_bytes()).unwrap();
            assert_eq!(read.share_with.host.as_str(), ascii);
            assert_eq!(read.sender.host.as_str(), ascii);

            let accepted = json!({"recipientProvider": raw, "token": "t", "userID": "u"});
            assert_eq!(
                parse_invite_accepted(accepted.to_string().as_bytes())
                    .unwrap()
                    .recipient_provider
                    .as_str(),
                ascii
            );

            let notification = json!({"notificationType": "SHARE_ACCEPTED",
                "providerId": "p1", "senderDomain": raw});
            assert_eq!(
                parse_notification(notification.to_string().as_bytes())
                    .unwrap()
                    .sender_domain
                    .map(|h| h.as_str().to_string())
                    .as_deref(),
                Some(ascii)
            );
        }
    }

    // A person "at" a number a URL parser reads as 127.0.0.1 is at no
    // host: the offer is malformed, not something to look a partner up by.
    #[test]
    fn an_address_at_a_numeric_host_form_is_not_valid() {
        for bad in ["2130706433", "0x7f000001", "127.1"] {
            let share = OPENCLOUD_SHARE.replace("@a.test", &format!("@{bad}"));
            assert_eq!(
                parse_share(share.as_bytes()),
                Err(WireError::Invalid("shareWith")),
                "{bad}"
            );
            let accepted = json!({"recipientProvider": bad, "token": "t", "userID": "u"});
            assert_eq!(
                parse_invite_accepted(accepted.to_string().as_bytes()),
                Err(WireError::Invalid("recipientProvider")),
                "{bad}"
            );
        }
    }

    #[test]
    fn plain_paths() {
        assert!(is_plain_path("/dav/ocm"));
        assert!(is_plain_path("/dav/ocm/"));
        assert!(is_plain_path("/"));
        for bad in [
            "", "dav", "/a/../b", "/a//b", "/a/./b", "/a?b", "/a#b", "/a\\b", "/a\nb",
        ] {
            assert!(!is_plain_path(bad), "{bad:?}");
        }
    }
}
