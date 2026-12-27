//! Who is behind a request on `/wopi/*`.
//!
//! There is no signed-in caller there: an editor presents the access token
//! it was given, and nothing else says who it acts for. [`WopiSession`]
//! is that token after every question about it was answered, and no
//! handler can run without one. In order:
//!
//! 1. the token is ours, has not run out, and is for THIS file, at the
//!    address its session has ([`wopi_src`]);
//! 2. it belongs to the organization the request is for;
//! 3. it names an editor this server still knows;
//! 4. that editor signed the request ([`OfficeEditorPort::check_proof`]);
//! 5. the person's account is still active and was not signed out
//!    everywhere since;
//! 6. the organization still uses that editor, or the document is open in
//!    it: a session that is running may finish and save.
//!
//! What the person may do with the file is NOT among them. That is asked
//! of the authorization engine for each operation.
//!
//! A refusal says nothing about its reason to the caller; the audit log
//! does (`wopi.request_refused`).

use std::sync::Arc;

use axum::extract::{FromRequestParts, OriginalUri, Path, Query};
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use uuid::Uuid;

use crate::application::ports::office_editor_ports::{
    EditorKind, EditorProfile, OfficeEditorPort, ProofHeaders, ProofVerdict,
};
use crate::application::services::office_editor_service::OfficeEditorService;
use crate::application::services::wopi_lock_service::WopiLockService;
use crate::application::services::wopi_token_service::{WopiTokenClaims, WopiTokenService};
use crate::common::config::{AppConfig, WopiConfig, server_base_path, without_base_path};
use crate::common::tenant_context;
use crate::domain::entities::presented_token::PresentedToken;
use crate::interfaces::errors::AppError;
use crate::interfaces::middleware::user::{LiveRole, indeterminate_app_error, resolve_live_role};

/// Shared state for WOPI handlers.
#[derive(Clone)]
pub struct WopiState {
    pub token_service: Arc<WopiTokenService>,
    pub lock_service: Arc<WopiLockService>,
    pub editors: Arc<OfficeEditorService>,
    pub app_state: Arc<crate::common::di::AppState>,
    pub urls: WopiUrls,
}

/// This server's addresses, as an editor and as a browser reach it.
#[derive(Debug, Clone)]
pub struct WopiUrls {
    /// Where editors call back when the operator named one address for
    /// all of them (`OXICLOUD_WOPI_BASE_URL`).
    pub callback: Option<String>,
    /// Where browsers find this server.
    pub public: String,
}

impl WopiUrls {
    /// Two addresses, because an editor often reaches this server by
    /// another one than people do (a container or cluster name). Where
    /// every organization has its own, `public` gives only the scheme and
    /// path, and `callback` one address for all of them.
    pub fn from_config(config: &AppConfig) -> Self {
        let wopi = &config.wopi;
        if config.tenancy.multi_tenant {
            return Self {
                callback: wopi.base_url.clone(),
                public: config.base_url(),
            };
        }
        Self::of_one_address(wopi, AppConfig::named_base_url()).unwrap_or_else(|| Self {
            callback: None,
            public: config.base_url(),
        })
    }

    /// On a server with one public address, each WOPI setting stands in
    /// for the other. `named` (`OXICLOUD_BASE_URL`) goes before a callback
    /// address for `public`: editors send their messages and people to
    /// it, and a callback address may be one no browser can reach.
    fn of_one_address(wopi: &WopiConfig, named: Option<String>) -> Option<Self> {
        let callback = wopi.base_url.clone().or(wopi.public_base_url.clone());
        let public = wopi
            .public_base_url
            .clone()
            .or(named)
            .or(wopi.base_url.clone())?;
        Some(Self { callback, public })
    }

    /// The base of a WOPISrc for `editor`. `host` is the name the person
    /// uses, on a server where each organization has its own.
    pub fn callback_for(&self, editor: &EditorProfile, host: Option<&str>) -> String {
        match editor.callback_url.as_ref().or(self.callback.as_ref()) {
            Some(named) => named.trim_end_matches('/').to_owned(),
            None => self.public_for(host),
        }
    }

    /// The base of an address a person will open.
    pub fn public_for(&self, host: Option<&str>) -> String {
        tenant_context::base_url_on(&self.public, host)
            .trim_end_matches('/')
            .to_owned()
    }
}

/// Query parameter for WOPI access token.
#[derive(Deserialize)]
pub struct WopiTokenQuery {
    pub access_token: String,
}

/// A request that may act for `user` on `file`, through `editor`.
pub struct WopiSession {
    pub claims: WopiTokenClaims,
    pub user: Uuid,
    pub file: Uuid,
    pub editor: Arc<dyn OfficeEditorPort>,
    /// Whether the editor signed the request. Without: whoever holds the
    /// token may have made it.
    pub signed: bool,
}

impl WopiSession {
    pub fn editor_id(&self) -> &str {
        &self.editor.profile().id
    }

    /// Which product is asking. It decides how a refusal is worded, so an
    /// editor that cannot be asked just now is treated as unknown.
    pub async fn editor_kind(&self) -> EditorKind {
        match self.editor.profile().kind {
            Some(kind) => kind,
            None => self
                .editor
                .capabilities()
                .await
                .map_or(EditorKind::Other, |c| c.kind),
        }
    }

    /// A refusal the token itself decides, audited like those before a
    /// session exists. What the person's rights decide is audited where
    /// they are asked for.
    pub fn refuse(&self, status: StatusCode, reason: &'static str) -> Response {
        Refusal::new(status, reason)
            .about(&self.claims)
            .into_response()
    }

    /// The WOPISrc of a file, as this session's editor was told it.
    pub fn wopi_src(&self, state: &WopiState, file_id: &str) -> String {
        wopi_src(
            &state.urls,
            self.editor.profile(),
            self.claims.host.as_deref(),
            file_id,
            self.claims.apart,
        )
    }

    /// Our own page for a file, in this session's editor: an editor sends
    /// people there, ONLYOFFICE after it made a copy they can edit. Without
    /// the editor named, that copy opened in the organization's default.
    pub fn page(&self, state: &WopiState, file_id: &str, action: &str) -> String {
        let public = state.urls.public_for(self.claims.host.as_deref());
        format!(
            "{public}/office/{file_id}?action={action}&editor={}",
            self.editor_id()
        )
    }

    /// Steps 1 to 3 and 5: everything the token itself is asked, but for
    /// the address.
    async fn of_token(state: &WopiState, file_id: &str, token: &str) -> Result<Self, Refusal> {
        let claims = state
            .token_service
            .validate_token(token)
            .map_err(|_| Refusal::unauthorized("bad_token"))?;
        let refuse = |reason| Refusal::unauthorized(reason).about(&claims);
        if claims.file_id != file_id {
            return Err(refuse("token_for_another_file"));
        }
        if !tenant_context::admits(tenant_context::tenant_of_claim(claims.tid.as_deref())) {
            return Err(refuse("token_of_another_organization"));
        }
        let user = Uuid::parse_str(&claims.sub).map_err(|_| refuse("bad_token"))?;
        // A malformed file id can't exist: 404, like a file that does not.
        let file = Uuid::parse_str(file_id)
            .map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "malformed_file_id").about(&claims))?;
        let editor = state
            .editors
            .editor(claims.editor.as_deref())
            .ok_or_else(|| refuse("unknown_editor"))?
            .clone();

        // Not tied to the browser session it was made in: ONLYOFFICE saves
        // seconds after the document is closed, and signing out right
        // after closing must not lose the work. "Sign out everywhere" and
        // a deactivated account do end it.
        if let Some(auth) = &state.app_state.auth_service {
            let presented = PresentedToken::from_claims(claims.iat, None);
            match resolve_live_role(&auth.auth_application_service, user, "", presented).await {
                LiveRole::Active(_) => {}
                LiveRole::Revoked => return Err(refuse("account_not_live")),
                LiveRole::Indeterminate { retryable } => {
                    return Err(Refusal::Unavailable(indeterminate_app_error(retryable)));
                }
            }
        }
        Ok(Self {
            claims,
            user,
            file,
            editor,
            signed: false,
        })
    }

    /// Step 6.
    async fn check_editor_in_use(&self, state: &WopiState) -> Result<(), Refusal> {
        let unavailable = |e| Refusal::Unavailable(AppError::from(e));
        let editor = self.editor_id();
        if state
            .editors
            .is_allowed(editor)
            .await
            .map_err(unavailable)?
        {
            return Ok(());
        }
        let lock = state
            .lock_service
            .current(self.file)
            .await
            .map_err(unavailable)?;
        if lock.is_some_and(|l| l.editor == editor) {
            return Ok(());
        }
        Err(Refusal::unauthorized("editor_not_allowed").about(&self.claims))
    }

    /// The session of a request a BROWSER makes with a token, for the page
    /// that hosts the editor. It carries no signature.
    pub async fn of_browser(
        state: &WopiState,
        file_id: &str,
        token: &str,
    ) -> Result<Self, Response> {
        let opened = async {
            let session = Self::of_token(state, file_id, token).await?;
            session.check_editor_in_use(state).await?;
            Ok(session)
        };
        opened.await.map_err(Refusal::into_response)
    }

    /// The session of a request an EDITOR makes.
    async fn of_editor(
        state: &WopiState,
        file_id: &str,
        token: &str,
        uri: &axum::http::Uri,
        headers: &HeaderMap,
    ) -> Result<Self, Refusal> {
        let (file_id, apart) = match file_id.strip_suffix(APART) {
            Some(file_id) => (file_id, true),
            None => (file_id, false),
        };
        let mut session = Self::of_token(state, file_id, token).await?;
        if session.claims.apart != apart {
            return Err(Refusal::unauthorized("token_for_another_session").about(&session.claims));
        }
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        // The address the editor was told to call, not the one a proxy
        // passed on: that is what it signed.
        let base = state
            .urls
            .callback_for(session.editor.profile(), session.claims.host.as_deref());
        let verdict = session
            .editor
            .check_proof(
                token,
                &called_url(&base, uri, server_base_path()),
                ProofHeaders {
                    proof: text("x-wopi-proof"),
                    proof_old: text("x-wopi-proofold"),
                    timestamp: text("x-wopi-timestamp"),
                },
            )
            .await;
        session.signed = match verdict {
            ProofVerdict::Signed => true,
            ProofVerdict::Unchecked => false,
            ProofVerdict::Refused(reason) => {
                // 500 is what the protocol asks for here.
                return Err(
                    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, reason).about(&session.claims)
                );
            }
        };
        session.check_editor_in_use(state).await?;
        Ok(session)
    }
}

/// The address an editor called, as it was told it: `base` and the
/// request's own path and query. `base` has the path this server is mounted
/// under, and so does `uri`, which is the request before the routes took
/// anything off it.
fn called_url(base: &str, uri: &axum::http::Uri, base_path: &str) -> String {
    let query = uri.query().map_or_else(String::new, |q| format!("?{q}"));
    format!("{base}{}{query}", without_base_path(uri.path(), base_path))
}

/// Ends the file's id in the address of a session for people who may not
/// change it.
const APART: &str = "-view";

/// Where an editor finds `file_id` on this server.
///
/// To an editor the address IS the document: everyone who opens the same
/// one shares one copy of it in memory. People who may not change the file
/// get another (`apart`), because Collabora takes some orders from them
/// that end everybody's session. With 26.04.7.1, one hand-written message
/// of a reader closed the document or left it "being renamed" for ever,
/// and what an editor had typed since the last save was gone
/// (`tests/office/walk.mjs`, step `hostile`). So readers see the file as
/// it was last saved, not as it is being typed.
pub fn wopi_src(
    urls: &WopiUrls,
    editor: &EditorProfile,
    host: Option<&str>,
    file_id: &str,
    apart: bool,
) -> String {
    let apart = if apart { APART } else { "" };
    format!(
        "{}/wopi/files/{file_id}{apart}",
        urls.callback_for(editor, host)
    )
}

impl FromRequestParts<WopiState> for WopiSession {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &WopiState,
    ) -> Result<Self, Self::Rejection> {
        let Path(file_id) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let Query(query) = Query::<WopiTokenQuery>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        // `/wopi` is a nested router, which hides its prefix from the
        // request's own URI.
        let OriginalUri(uri) = OriginalUri::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Self::of_editor(state, &file_id, &query.access_token, &uri, &parts.headers)
            .await
            .map_err(Refusal::into_response)
    }
}

/// Why a request got no session.
enum Refusal {
    /// Audited, and answered with nothing but the status.
    Denied {
        status: StatusCode,
        reason: &'static str,
        claims: Option<Box<WopiTokenClaims>>,
    },
    /// The question could not be answered; the editor should ask again.
    Unavailable(AppError),
}

impl Refusal {
    fn new(status: StatusCode, reason: &'static str) -> Self {
        Self::Denied {
            status,
            reason,
            claims: None,
        }
    }

    fn unauthorized(reason: &'static str) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, reason)
    }

    fn about(mut self, presented: &WopiTokenClaims) -> Self {
        if let Self::Denied { claims, .. } = &mut self {
            *claims = Some(Box::new(presented.clone()));
        }
        self
    }

    fn into_response(self) -> Response {
        match self {
            Self::Denied {
                status,
                reason,
                claims,
            } => {
                let of = |get: fn(&WopiTokenClaims) -> Option<&str>| {
                    claims.as_deref().and_then(get).unwrap_or_default()
                };
                tracing::info!(
                    target: "audit",
                    event = "wopi.request_refused",
                    reason,
                    caller_id = of(|c| Some(&c.sub)),
                    file_id = of(|c| Some(&c.file_id)),
                    editor = of(|c| c.editor.as_deref()),
                    "👮🏻‍♂️ Office editor request refused: {reason}",
                );
                status.into_response()
            }
            Self::Unavailable(error) => error.into_response(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::office_editor_ports::ProofPolicy;

    fn editor(callback_url: Option<&str>) -> EditorProfile {
        EditorProfile {
            id: "collabora".into(),
            name: None,
            kind: None,
            discovery_url: String::new(),
            public_url: None,
            callback_url: callback_url.map(str::to_owned),
            proof: ProofPolicy::Auto,
        }
    }

    /// The nearest setting wins: the editor's own address, then the one
    /// for all editors, then the address people use.
    #[test]
    fn an_editor_is_told_the_nearest_callback_address() {
        let public = WopiUrls {
            callback: None,
            public: "https://cloud.example/files/".into(),
        };
        let shared = WopiUrls {
            callback: Some("http://oxicloud:8086/".into()),
            ..public.clone()
        };
        let own = editor(Some("http://10.0.0.5:8086"));
        assert_eq!(
            wopi_src(&public, &editor(None), None, "f", false),
            "https://cloud.example/files/wopi/files/f"
        );
        assert_eq!(
            wopi_src(&shared, &editor(None), None, "f", true),
            "http://oxicloud:8086/wopi/files/f-view"
        );
        assert_eq!(
            wopi_src(&shared, &own, None, "f", false),
            "http://10.0.0.5:8086/wopi/files/f"
        );
        assert_eq!(shared.public_for(None), "https://cloud.example/files");
    }

    /// What an editor signs has the path the server is mounted under once.
    /// It was put in twice, and under `OXICLOUD_BASE_PATH` no document
    /// opened in an editor that signs.
    #[test]
    fn the_address_an_editor_signed_has_the_base_path_once() {
        let called =
            |base, uri: &str, base_path| called_url(base, &uri.parse().unwrap(), base_path);
        assert_eq!(
            called(
                "https://cloud.example/files",
                "/files/wopi/files/f/contents?access_token=t%2B1",
                "/files"
            ),
            "https://cloud.example/files/wopi/files/f/contents?access_token=t%2B1"
        );
        assert_eq!(
            called("http://oxicloud:8086", "/wopi/files/f?access_token=t", ""),
            "http://oxicloud:8086/wopi/files/f?access_token=t"
        );
    }

    /// The first run against a real Collabora had only a callback address
    /// set, and it stood in for the public one: the editor sent its
    /// messages to a container name and the page never heard it was ready.
    #[test]
    fn a_callback_address_does_not_hide_the_public_one() {
        let named = Some("https://cloud.example".to_owned());
        let of = |base: Option<&str>, public: Option<&str>, named: Option<String>| {
            let wopi = WopiConfig {
                base_url: base.map(str::to_owned),
                public_base_url: public.map(str::to_owned),
                ..WopiConfig::default()
            };
            WopiUrls::of_one_address(&wopi, named).map(|urls| (urls.callback, urls.public))
        };
        let inside = || Some("http://oxicloud:8086".to_owned());
        assert_eq!(
            of(Some("http://oxicloud:8086"), None, named.clone()),
            Some((inside(), "https://cloud.example".into()))
        );
        assert_eq!(
            of(
                Some("http://oxicloud:8086"),
                Some("https://docs.example"),
                named
            ),
            Some((inside(), "https://docs.example".into()))
        );
        // Without any other address, as in every setup made before there
        // were two.
        assert_eq!(
            of(Some("http://oxicloud:8086"), None, None),
            Some((inside(), "http://oxicloud:8086".into()))
        );
        assert_eq!(of(None, None, None), None);
    }
}
