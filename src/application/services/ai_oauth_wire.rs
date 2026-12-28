//! What AI apps and this server say to each other to sign a person in:
//! OAuth 2.1 with PKCE, as the MCP specification profiles it. Parsing,
//! checking and building only; nothing here reads or writes anything.
//!
//! **Nothing an app says about itself is believed.** Its name is shown as
//! its own claim. What counts is the address the answer goes to: a code
//! is only ever sent to an address the app listed, and the consent page
//! shows that address's host.
//!
//! **A registered app is not stored.** Anyone may register, so a table of
//! registrations would be a table strangers can fill. The client id we
//! hand out *is* the registration ([`Registration::client_id`]). Someone
//! can write one without asking us, which gives them nothing that asking
//! would not.
//!
//! Design: `docs/architecture/ai-connector.md`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::{Host, Url};

/// The one thing an AI app can be allowed: read files.
pub const SCOPE: &str = "oxicloud:files:ro";

/// The stand-in for "an app on the person's own computer" among app hosts.
pub const OWN_COMPUTER: &str = "localhost";

const REGISTERED_PREFIX: &str = "oxi1.";
const MAX_CLIENT_ID: usize = 2048;
const MAX_REDIRECT_URI: usize = 512;
const MAX_REDIRECT_URIS: usize = 10;
const MAX_NAME: usize = 100;
/// An app's own note to itself. ChatGPT's is a signed token.
const MAX_STATE: usize = 4096;

// ── This server's addresses ────────────────────────────────────────────

/// The connector's addresses under one public address of this server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addresses {
    base: String,
}

impl Addresses {
    pub fn new(base_url: &str) -> Self {
        Self {
            base: base_url.trim_end_matches('/').to_string(),
        }
    }

    /// The name of this server as one that signs people in.
    pub fn issuer(&self) -> &str {
        &self.base
    }

    /// What a person pastes into their AI app.
    pub fn endpoint(&self) -> String {
        format!("{}/mcp", self.base)
    }

    /// A page of the web app. `path` starts with a slash.
    pub fn page(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub fn resource_metadata(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource/mcp", self.base)
    }

    /// Whether people can sign in from an AI app here. Without HTTPS the
    /// tokens would travel in the clear, and apps refuse such a server;
    /// only a server on the person's own computer needs none.
    pub fn can_sign_in(&self) -> bool {
        Url::parse(&self.base).is_ok_and(|url| match url.scheme() {
            "https" => true,
            "http" => is_loopback(&url),
            _ => false,
        })
    }

    /// Whether `resource` (RFC 8707) names this connector. A trailing
    /// slash is forgiven: some apps add one.
    fn is_endpoint(&self, resource: &str) -> bool {
        let plain = |s: &str| {
            Url::parse(s)
                .ok()
                .map(|u| u.as_str().trim_end_matches('/').to_string())
        };
        plain(resource).is_some_and(|asked| plain(&self.endpoint()) == Some(asked))
    }

    /// RFC 9728: who signs people in for the connector.
    pub fn protected_resource_document(&self) -> Value {
        json!({
            "resource": self.endpoint(),
            "authorization_servers": [self.base],
            "scopes_supported": [SCOPE],
            "bearer_methods_supported": ["header"],
            "resource_name": "OxiNimbus",
        })
    }

    /// RFC 8414. `published_clients`: whether this server reads the
    /// documents apps publish about themselves.
    pub fn authorization_server_document(&self, published_clients: bool) -> Value {
        json!({
            "issuer": self.base,
            "authorization_endpoint": format!("{}/oauth/authorize", self.base),
            "token_endpoint": format!("{}/oauth/token", self.base),
            "registration_endpoint": format!("{}/oauth/register", self.base),
            "revocation_endpoint": format!("{}/oauth/revoke", self.base),
            // `offline_access` is how some apps ask to be renewed. They all
            // are, asked or not.
            "scopes_supported": [SCOPE, "offline_access"],
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "client_id_metadata_document_supported": published_clients,
            "authorization_response_iss_parameter_supported": true,
        })
    }

    /// The `WWW-Authenticate` of a refused call. `bad_token`: one was
    /// presented and does not work.
    pub fn challenge(&self, bad_token: bool) -> String {
        let error = if bad_token {
            "error=\"invalid_token\", "
        } else {
            ""
        };
        if self.can_sign_in() {
            format!(
                "Bearer {error}resource_metadata=\"{}\", scope=\"{SCOPE}\"",
                self.resource_metadata()
            )
        } else {
            format!("Bearer {error}scope=\"{SCOPE}\"")
        }
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

// ── The app's addresses ────────────────────────────────────────────────

/// The host an app takes its answers at, or `None` for an address nothing
/// may be sent to. HTTPS anywhere, or plain HTTP on the person's own
/// computer ([`OWN_COMPUTER`]).
///
/// Everything else is refused, `javascript:` above all: the consent page
/// sends the browser there.
pub fn app_host(redirect_uri: &str) -> Option<String> {
    if redirect_uri.len() > MAX_REDIRECT_URI || redirect_uri.contains('#') {
        return None;
    }
    let url = Url::parse(redirect_uri).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.scheme() {
        "https" | "http" if is_loopback(&url) => Some(OWN_COMPUTER.to_string()),
        "https" => url.host_str().map(str::to_string),
        _ => None,
    }
}

/// Whether an app that listed `listed` may be answered at `asked`: exactly
/// one of them, except that an app on the person's computer may use
/// whatever port is free (RFC 8252 § 7.3).
pub fn may_answer_at(listed: &[String], asked: &str) -> bool {
    if app_host(asked).is_none() {
        return false;
    }
    if listed.iter().any(|l| l == asked) {
        return true;
    }
    let without_port = |s: &str| {
        let mut url = Url::parse(s).ok()?;
        if url.scheme() != "http" || !is_loopback(&url) {
            return None;
        }
        url.set_port(None).ok()?;
        Some(url)
    };
    without_port(asked).is_some_and(|asked| {
        listed
            .iter()
            .filter_map(|l| without_port(l))
            .any(|l| l == asked)
    })
}

/// An app's name for itself, made fit to show: no control or
/// direction-changing characters, no runs of space, not endless.
pub fn shown_name(claimed: Option<&str>, app_host: &str) -> String {
    let clean: String = claimed
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect();
    let name: String = clean
        .split(' ')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME)
        .collect();
    let name = name.trim_end();
    if name.is_empty() {
        app_host.chars().take(MAX_NAME).collect()
    } else {
        name.to_string()
    }
}

/// Zero-width and direction-changing characters, with which one name can
/// be made to look like another.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{e0000}'..='\u{e007f}')
}

// ── Who the app is ─────────────────────────────────────────────────────

/// What an app told us when it registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "r")]
    pub redirect_uris: Vec<String>,
}

/// An app, by its client id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Client {
    /// Its registration is in the id.
    Registered(Registration),
    /// The id is the address of a document it publishes.
    Published,
}

impl Client {
    pub fn parse(client_id: &str) -> Option<Self> {
        if client_id.len() > MAX_CLIENT_ID {
            return None;
        }
        if let Some(encoded) = client_id.strip_prefix(REGISTERED_PREFIX) {
            let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
            return serde_json::from_slice(&bytes).ok().map(Self::Registered);
        }
        is_document_address(client_id).then_some(Self::Published)
    }
}

/// Whether `client_id` can be the address of an app's document: HTTPS, a
/// host name on the ordinary port, a path, and spelled the one way a URL
/// parser would spell it (which leaves no room for `..`).
fn is_document_address(client_id: &str) -> bool {
    Url::parse(client_id).is_ok_and(|url| {
        url.as_str() == client_id
            && url.scheme() == "https"
            && matches!(url.host(), Some(Host::Domain(_)))
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.path().len() > 1
    })
}

/// An error an app gets as JSON (RFC 6749 § 5.2, RFC 7591 § 3.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OAuthError {
    pub code: &'static str,
    pub description: &'static str,
}

const fn oauth_error(code: &'static str, description: &'static str) -> OAuthError {
    OAuthError { code, description }
}

/// The body of a registration (RFC 7591). What is not listed is ignored,
/// as the RFC asks; how the app wants to prove itself and which grants it
/// wants are answered with what every app gets.
#[derive(Debug, Deserialize)]
struct RegistrationRequest {
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

impl Registration {
    /// Addresses we never answer at are left out; an app that has no other
    /// is refused.
    pub fn from_request(body: &[u8]) -> Result<Self, OAuthError> {
        let request: RegistrationRequest = serde_json::from_slice(body).map_err(|_| {
            oauth_error(
                "invalid_client_metadata",
                "The body is not a JSON client registration.",
            )
        })?;
        let mut redirect_uris = request.redirect_uris;
        redirect_uris.retain(|uri| app_host(uri).is_some());
        redirect_uris.truncate(MAX_REDIRECT_URIS);
        let Some(host) = redirect_uris.first().and_then(|uri| app_host(uri)) else {
            return Err(oauth_error(
                "invalid_redirect_uri",
                "List at least one https address, or http on localhost or 127.0.0.1.",
            ));
        };
        let registration = Self {
            name: request
                .client_name
                .map(|name| shown_name(Some(&name), &host)),
            redirect_uris,
        };
        if registration.client_id().len() > MAX_CLIENT_ID {
            return Err(oauth_error(
                "invalid_client_metadata",
                "Too many or too long addresses.",
            ));
        }
        Ok(registration)
    }

    pub fn client_id(&self) -> String {
        // A struct of strings always serializes.
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!("{REGISTERED_PREFIX}{}", URL_SAFE_NO_PAD.encode(json))
    }

    pub fn answer(&self, issued_at: i64) -> Value {
        let mut answer = json!({
            "client_id": self.client_id(),
            "client_id_issued_at": issued_at,
            "redirect_uris": self.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "scope": SCOPE,
        });
        if let Some(name) = &self.name {
            answer["client_name"] = json!(name);
        }
        answer
    }
}

// ── The request a browser brings ───────────────────────────────────────

/// Parameters of a request, each of which may be there once (OAuth 2.1
/// § 3.1: twice is an error, not a choice).
struct Params(Vec<(String, String)>);

struct Repeated;

impl Params {
    fn parse(encoded: &[u8]) -> Self {
        Self(url::form_urlencoded::parse(encoded).into_owned().collect())
    }

    /// `Ok(None)` when it is missing or empty.
    fn one(&self, name: &str) -> Result<Option<&str>, Repeated> {
        let mut found = self.0.iter().filter(|(n, _)| n == name).map(|(_, v)| v);
        let value = found.next();
        if found.next().is_some() {
            return Err(Repeated);
        }
        Ok(value.map(String::as_str).filter(|v| !v.is_empty()))
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(move |(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// An app's request to have a person sign in, checked as far as it can be
/// before anybody has signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInRequest {
    pub client_id: String,
    pub client: Client,
    /// One of the app's listed addresses for a registered app. For one
    /// that publishes a document, not yet compared with it.
    pub redirect_uri: String,
    /// Host of `redirect_uri`.
    pub app_host: String,
    pub code_challenge: String,
    /// The app's own note to itself, handed back untouched.
    pub state: Option<String>,
}

/// Why a sign-in could not start. The web app shows a text for each; the
/// names are part of its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInProblem {
    /// Not an app we can know anything about.
    UnknownApp,
    /// The answer would go somewhere the app did not list.
    AddressNotListed,
    /// Something is missing or not as OAuth 2.1 asks.
    BadRequest,
    /// Too many people, or programs, are at it right now.
    Busy,
    /// The connector is off here, or the server has no HTTPS address.
    Off,
}

impl SignInProblem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownApp => "unknown_app",
            Self::AddressNotListed => "address_not_listed",
            Self::BadRequest => "bad_request",
            Self::Busy => "busy",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInRefusal {
    /// Tell the person. Never the app: nobody has seen its name or its
    /// address yet, and anyone can write a client id that lists any
    /// address ([`Registration::client_id`]). Sending the browser there
    /// would make this server's address a way to somebody else's page.
    Show(SignInProblem),
    /// Tell the app: it is on the person's own computer, where no stranger
    /// waits, and an app under development learns what it did wrong.
    Answer {
        redirect_to: String,
        error: &'static str,
    },
}

impl SignInRequest {
    pub fn parse(query: &str, here: &Addresses) -> Result<Self, SignInRefusal> {
        let show = |problem| move |_: Repeated| SignInRefusal::Show(problem);
        let params = Params::parse(query.as_bytes());
        let (Some(client_id), Some(redirect_uri)) = (
            params
                .one("client_id")
                .map_err(show(SignInProblem::BadRequest))?,
            params
                .one("redirect_uri")
                .map_err(show(SignInProblem::BadRequest))?,
        ) else {
            return Err(SignInRefusal::Show(SignInProblem::BadRequest));
        };
        let client =
            Client::parse(client_id).ok_or(SignInRefusal::Show(SignInProblem::UnknownApp))?;
        let app_host =
            app_host(redirect_uri).ok_or(SignInRefusal::Show(SignInProblem::AddressNotListed))?;
        // What a published app lists is only known once its document is
        // read, which is not done for somebody who has not signed in.
        let may_answer = match &client {
            Client::Registered(registration) => {
                if !may_answer_at(&registration.redirect_uris, redirect_uri) {
                    return Err(SignInRefusal::Show(SignInProblem::AddressNotListed));
                }
                app_host == OWN_COMPUTER
            }
            Client::Published => false,
        };

        let state = params
            .one("state")
            .map_err(show(SignInProblem::BadRequest))?;
        if state.is_some_and(|s| s.len() > MAX_STATE) {
            return Err(SignInRefusal::Show(SignInProblem::BadRequest));
        }
        let refuse = |error: &'static str| {
            if may_answer {
                SignInRefusal::Answer {
                    redirect_to: answer_address(
                        redirect_uri,
                        &[("error", error)],
                        state,
                        here.issuer(),
                    ),
                    error,
                }
            } else {
                SignInRefusal::Show(SignInProblem::BadRequest)
            }
        };
        let one = |name| params.one(name).map_err(|_| refuse("invalid_request"));

        if one("response_type")? != Some("code") {
            return Err(refuse("unsupported_response_type"));
        }
        if one("response_mode")?.is_some_and(|mode| mode != "query") {
            return Err(refuse("invalid_request"));
        }
        if one("code_challenge_method")? != Some("S256") {
            return Err(refuse("invalid_request"));
        }
        let code_challenge = one("code_challenge")?
            .filter(|challenge| is_challenge(challenge))
            .ok_or_else(|| refuse("invalid_request"))?;
        // RFC 8707 lets an app name several; ours is the only one we have
        // a token for. An older app names none.
        if !params.all("resource").all(|r| here.is_endpoint(r)) {
            return Err(refuse("invalid_target"));
        }
        Ok(Self {
            client_id: client_id.to_string(),
            redirect_uri: redirect_uri.to_string(),
            app_host,
            code_challenge: code_challenge.to_string(),
            state: state.map(str::to_string),
            client,
        })
    }

    /// Where the browser takes `pairs` to the app.
    pub fn answer(&self, pairs: &[(&str, &str)], here: &Addresses) -> String {
        answer_address(
            &self.redirect_uri,
            pairs,
            self.state.as_deref(),
            here.issuer(),
        )
    }
}

/// `redirect_uri` with the answer in its query: `pairs`, the app's own
/// `state`, and who answers (RFC 9207), so an app that talks to several
/// servers cannot be handed one's answer as another's.
fn answer_address(
    redirect_uri: &str,
    pairs: &[(&str, &str)],
    state: Option<&str>,
    issuer: &str,
) -> String {
    // It was parsed before it got here.
    let Ok(mut url) = Url::parse(redirect_uri) else {
        return String::new();
    };
    {
        let mut query = url.query_pairs_mut();
        query.extend_pairs(pairs);
        if let Some(state) = state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", issuer);
    }
    url.into()
}

// ── PKCE ───────────────────────────────────────────────────────────────

/// SHA-256 in base64url without padding.
fn is_challenge(challenge: &str) -> bool {
    challenge.len() == 43 && URL_SAFE_NO_PAD.decode(challenge).is_ok()
}

/// The challenge a verifier belongs to, or `None` when it is not one
/// (RFC 7636 § 4.1).
fn challenge_of(verifier: &str) -> Option<String> {
    let unreserved = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    ((43..=128).contains(&verifier.len()) && verifier.bytes().all(unreserved))
        .then(|| URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
}

// ── The app's own calls ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenRequest {
    /// The first tokens, for a code.
    Code {
        code: String,
        client_id: String,
        /// OAuth 2.0 apps repeat it; OAuth 2.1 dropped it.
        redirect_uri: Option<String>,
        /// Computed from the verifier the app presented.
        code_challenge: String,
    },
    /// The next pair, for a refresh token.
    Refresh {
        refresh_token: String,
        client_id: Option<String>,
    },
}

impl TokenRequest {
    pub fn parse(body: &[u8], here: &Addresses) -> Result<Self, OAuthError> {
        let params = Params::parse(body);
        let one = |name| {
            params
                .one(name)
                .map(|v| v.map(str::to_string))
                .map_err(|_| oauth_error("invalid_request", "A parameter was sent twice."))
        };
        let need = |name, missing| one(name)?.ok_or(oauth_error("invalid_request", missing));
        if !params.all("resource").all(|r| here.is_endpoint(r)) {
            return Err(oauth_error(
                "invalid_target",
                "This server only gives access to its own connector address.",
            ));
        }
        match one("grant_type")?.as_deref() {
            Some("authorization_code") => {
                let verifier = need("code_verifier", "code_verifier is missing.")?;
                Ok(Self::Code {
                    code: need("code", "code is missing.")?,
                    client_id: need("client_id", "client_id is missing.")?,
                    redirect_uri: one("redirect_uri")?,
                    code_challenge: challenge_of(&verifier).ok_or(oauth_error(
                        "invalid_request",
                        "code_verifier must be 43 to 128 unreserved characters.",
                    ))?,
                })
            }
            Some("refresh_token") => Ok(Self::Refresh {
                refresh_token: need("refresh_token", "refresh_token is missing.")?,
                client_id: one("client_id")?,
            }),
            Some(_) => Err(oauth_error(
                "unsupported_grant_type",
                "Use authorization_code or refresh_token.",
            )),
            None => Err(oauth_error("invalid_request", "grant_type is missing.")),
        }
    }
}

/// The token an app gives up (RFC 7009).
pub fn revocation_token(body: &[u8]) -> Result<String, OAuthError> {
    match Params::parse(body).one("token") {
        Ok(Some(token)) => Ok(token.to_string()),
        _ => Err(oauth_error("invalid_request", "Send exactly one token.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    /// RFC 7636, appendix B.
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn here() -> Addresses {
        Addresses::new("https://cloud.example/")
    }

    fn registered(uris: &[&str]) -> String {
        Registration {
            name: Some("An app".into()),
            redirect_uris: uris.iter().map(|u| u.to_string()).collect(),
        }
        .client_id()
    }

    fn query(pairs: &[(&str, &str)]) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish()
    }

    fn sign_in<'a>(client_id: &'a str, redirect_uri: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "a b&c"),
            ("resource", "https://cloud.example/mcp"),
            ("scope", "oxicloud:files:ro offline_access"),
        ]
    }

    #[test]
    fn the_browser_is_only_ever_sent_to_https_or_the_own_computer() {
        for (uri, host) in [
            ("https://claude.ai/api/mcp/auth_callback", "claude.ai"),
            ("https://app.example:8443/cb?x=1", "app.example"),
            ("http://127.0.0.1:33389/cb", "localhost"),
            ("http://[::1]:1/cb", "localhost"),
            ("http://localhost/callback", "localhost"),
            ("https://localhost:3000/cb", "localhost"),
        ] {
            assert_eq!(app_host(uri).as_deref(), Some(host), "{uri}");
        }
        for uri in [
            "javascript:alert(1)",
            "JavaScript:alert(1)//https://claude.ai",
            "data:text/html,x",
            "http://app.example/cb",
            "http://localhost.evil.example/cb",
            "http://127.0.0.1.evil.example/cb",
            "https://user@app.example/cb",
            "https://claude.ai\\@evil.example/cb#x",
            "https://app.example/cb#frag",
            "cursor://callback",
            "/cb",
            "",
        ] {
            assert_eq!(app_host(uri), None, "{uri}");
        }
        // What a browser reads as another host is another host here too.
        assert_eq!(
            app_host("https://evil.example\\@claude.ai/cb").as_deref(),
            Some("evil.example")
        );
    }

    #[test]
    fn an_answer_goes_to_a_listed_address_and_only_a_local_app_picks_its_port() {
        let listed = [
            "http://localhost/callback".to_string(),
            "http://127.0.0.1/callback".to_string(),
            "https://app.example/cb".to_string(),
        ];
        for ok in [
            "http://localhost:41234/callback",
            "http://127.0.0.1:5/callback",
            "https://app.example/cb",
        ] {
            assert!(may_answer_at(&listed, ok), "{ok}");
        }
        for no in [
            "http://localhost:41234/other",
            "http://localhost:41234/callback?x=1",
            "http://[::1]:5/callback",
            "https://app.example:8443/cb",
            "https://app.example/cb/",
            "https://app.example/cb?x=1",
            "https://evil.example/cb",
        ] {
            assert!(!may_answer_at(&listed, no), "{no}");
        }
        // Listing an address does not make it one we send people to.
        assert!(!may_answer_at(
            &["javascript:alert(1)".into()],
            "javascript:alert(1)"
        ));
    }

    #[test]
    fn a_registration_comes_back_out_of_its_client_id() {
        let body = br#"{"client_name":"Claude  Code\u202e","redirect_uris":
            ["cursor://cb","http://localhost:1/cb","https://app.example/cb"],
            "token_endpoint_auth_method":"client_secret_post","grant_types":["x"]}"#;
        let registration = Registration::from_request(body).unwrap();
        assert_eq!(registration.name.as_deref(), Some("Claude Code"));
        assert_eq!(
            registration.redirect_uris,
            ["http://localhost:1/cb", "https://app.example/cb"]
        );
        let answer = registration.answer(1);
        assert_eq!(answer["token_endpoint_auth_method"], "none");
        assert_eq!(
            Client::parse(answer["client_id"].as_str().unwrap()),
            Some(Client::Registered(registration))
        );
    }

    #[test]
    fn a_registration_without_a_usable_address_is_refused() {
        for body in [
            r#"{"redirect_uris":["cursor://cb"]}"#,
            r#"{"redirect_uris":[]}"#,
            "{}",
        ] {
            let error = Registration::from_request(body.as_bytes()).unwrap_err();
            assert_eq!(error.code, "invalid_redirect_uri", "{body}");
        }
        let error = Registration::from_request(b"[1]").unwrap_err();
        assert_eq!(error.code, "invalid_client_metadata");
        let long = format!("https://app.example/{}", "a".repeat(400));
        let many: Vec<String> = (0..10).map(|n| format!("{long}{n}")).collect();
        let body = serde_json::to_vec(&json!({ "redirect_uris": many })).unwrap();
        let error = Registration::from_request(&body).unwrap_err();
        assert_eq!(error.code, "invalid_client_metadata");
    }

    #[test]
    fn a_published_client_id_is_a_plain_https_address_of_a_document() {
        for ok in [
            "https://claude.ai/oauth/mcp-oauth-client-metadata",
            "https://chatgpt.com/oauth/client.json",
        ] {
            assert_eq!(Client::parse(ok), Some(Client::Published), "{ok}");
        }
        for no in [
            "http://claude.ai/oauth/x",
            "https://claude.ai",
            "https://claude.ai/",
            "https://claude.ai/a/../b",
            "https://claude.ai/a/%2e%2e/b",
            "https://claude.ai:8443/x",
            "https://claude.ai:443/x",
            "https://u@claude.ai/x",
            "https://claude.ai/x#y",
            "https://127.0.0.1/x",
            "https://2130706433/x",
            "https://[::1]/x",
            "https://CLAUDE.ai/x",
            "oxi1.%%%",
            "oxi1.e30",
            "claude",
        ] {
            assert_eq!(Client::parse(no), None, "{no}");
        }
    }

    #[test]
    fn a_sign_in_request_is_read_and_answered() {
        let id = registered(&["https://app.example/cb?x=1"]);
        let request =
            SignInRequest::parse(&query(&sign_in(&id, "https://app.example/cb?x=1")), &here())
                .unwrap();
        assert_eq!(request.app_host, "app.example");
        assert_eq!(request.state.as_deref(), Some("a b&c"));
        assert_eq!(
            request.answer(&[("code", "c")], &here()),
            "https://app.example/cb?x=1&code=c&state=a+b%26c&iss=https%3A%2F%2Fcloud.example"
        );
    }

    #[test]
    fn an_app_is_told_what_is_wrong_only_on_the_persons_own_computer() {
        let id = registered(&["http://127.0.0.1/cb", "https://app.example/cb"]);
        let change_at = |address: &str, name: &str, value: Option<&str>| {
            let mut pairs = sign_in(&id, address);
            pairs.retain(|(n, _)| *n != name);
            let value = value.map(str::to_string);
            let mut q = query(&pairs);
            if let Some(v) = value {
                q.push_str(&format!("&{}", query(&[(name, &v)])));
            }
            SignInRequest::parse(&q, &here())
        };
        let change =
            |name: &str, value: Option<&str>| change_at("http://127.0.0.1:7/cb", name, value);
        for (name, value, expected) in [
            ("response_type", Some("token"), "unsupported_response_type"),
            ("code_challenge_method", Some("plain"), "invalid_request"),
            ("code_challenge_method", None, "invalid_request"),
            ("code_challenge", None, "invalid_request"),
            ("code_challenge", Some("short"), "invalid_request"),
            ("response_mode", Some("fragment"), "invalid_request"),
            (
                "resource",
                Some("https://other.example/mcp"),
                "invalid_target",
            ),
        ] {
            match change(name, value) {
                Err(SignInRefusal::Answer { redirect_to, error }) => {
                    assert_eq!(error, expected, "{name}={value:?}");
                    assert!(redirect_to.starts_with(&format!(
                        "http://127.0.0.1:7/cb?error={expected}&state=a+b%26c&iss="
                    )));
                }
                other => panic!("{name}={value:?}: {other:?}"),
            }
            // Anyone can write a client id that lists any address. Such a
            // request with a mistake in it sent the browser straight there
            // from this server, before anybody had signed in or said yes.
            assert_eq!(
                change_at("https://app.example/cb", name, value),
                Err(SignInRefusal::Show(SignInProblem::BadRequest)),
                "{name}={value:?}"
            );
        }
        // An older app names no resource, and one may add a slash.
        assert!(change("resource", None).is_ok());
        assert!(change("resource", Some("https://CLOUD.example/mcp/")).is_ok());

        // Not its address: the person is told, the address is not.
        let elsewhere =
            SignInRequest::parse(&query(&sign_in(&id, "https://evil.example/cb")), &here());
        assert_eq!(
            elsewhere,
            Err(SignInRefusal::Show(SignInProblem::AddressNotListed))
        );
        // For a published app nothing has been compared yet, so the same
        // mistakes are never answered at the address it asks for.
        let mut pairs = sign_in("https://claude.ai/x", "https://evil.example/cb");
        pairs.retain(|(n, _)| *n != "code_challenge");
        assert_eq!(
            SignInRequest::parse(&query(&pairs), &here()),
            Err(SignInRefusal::Show(SignInProblem::BadRequest))
        );
        // Twice is not a choice.
        let mut pairs = sign_in(&id, "http://127.0.0.1:7/cb");
        pairs.push(("redirect_uri", "http://127.0.0.1:7/cb"));
        assert_eq!(
            SignInRequest::parse(&query(&pairs), &here()),
            Err(SignInRefusal::Show(SignInProblem::BadRequest))
        );
    }

    #[test]
    fn a_verifier_belongs_to_its_challenge() {
        assert_eq!(challenge_of(VERIFIER).as_deref(), Some(CHALLENGE));
        assert!(is_challenge(CHALLENGE));
        assert_eq!(challenge_of(&VERIFIER[..42]), None);
        assert_eq!(challenge_of(&"a".repeat(129)), None);
        assert_eq!(challenge_of(&format!("{VERIFIER}+")), None);
    }

    #[test]
    fn a_token_request_is_read() {
        let code = [
            ("grant_type", "authorization_code"),
            ("code", "c"),
            ("client_id", "app"),
            ("redirect_uri", "https://app.example/cb"),
            ("code_verifier", VERIFIER),
            ("resource", "https://cloud.example/mcp"),
        ];
        assert_eq!(
            TokenRequest::parse(query(&code).as_bytes(), &here()),
            Ok(TokenRequest::Code {
                code: "c".into(),
                client_id: "app".into(),
                redirect_uri: Some("https://app.example/cb".into()),
                code_challenge: CHALLENGE.into(),
            })
        );
        let refresh = [("grant_type", "refresh_token"), ("refresh_token", "r")];
        assert_eq!(
            TokenRequest::parse(query(&refresh).as_bytes(), &here()),
            Ok(TokenRequest::Refresh {
                refresh_token: "r".into(),
                client_id: None,
            })
        );
        for (body, expected) in [
            ("", "invalid_request"),
            ("grant_type=password", "unsupported_grant_type"),
            ("grant_type=refresh_token", "invalid_request"),
            (
                "grant_type=authorization_code&code=c&client_id=a",
                "invalid_request",
            ),
            (
                "grant_type=refresh_token&refresh_token=a&refresh_token=b",
                "invalid_request",
            ),
            (
                "grant_type=refresh_token&refresh_token=a&resource=https://x.example",
                "invalid_target",
            ),
        ] {
            let error = TokenRequest::parse(body.as_bytes(), &here()).unwrap_err();
            assert_eq!(error.code, expected, "{body}");
        }
    }

    #[test]
    fn signing_in_needs_https_or_the_own_computer() {
        for (base, ok) in [
            ("https://cloud.example", true),
            ("https://cloud.example/base", true),
            ("http://localhost:8086", true),
            ("http://127.0.0.1:8086", true),
            ("http://cloud.example", false),
            ("http://192.168.1.5:8086", false),
        ] {
            assert_eq!(Addresses::new(base).can_sign_in(), ok, "{base}");
        }
        // No address to sign in at, none named.
        let plain = Addresses::new("http://192.168.1.5:8086").challenge(false);
        assert!(!plain.contains("resource_metadata"), "{plain}");
        assert_eq!(
            Addresses::new("https://cloud.example/base").challenge(true),
            "Bearer error=\"invalid_token\", resource_metadata=\"https://cloud.example/base\
             /.well-known/oauth-protected-resource/mcp\", scope=\"oxicloud:files:ro\""
        );
    }

    #[test]
    fn an_app_cannot_dress_up_its_name() {
        assert_eq!(shown_name(Some("  My\n\tapp "), "h"), "My app");
        assert_eq!(shown_name(Some("a\u{200b}b\u{202e}c\u{7}"), "h"), "abc");
        assert_eq!(shown_name(Some("\u{200b} "), "app.example"), "app.example");
        assert_eq!(shown_name(None, "app.example"), "app.example");
        assert_eq!(shown_name(Some(&"é".repeat(300)), "h").chars().count(), 100);
    }
}
