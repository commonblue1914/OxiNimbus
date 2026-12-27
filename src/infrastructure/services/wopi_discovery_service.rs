//! One Office editor, known through its WOPI discovery document.
//!
//! The document says which file types the editor opens, the address of
//! each action, and the key it signs its requests with. Everything in it
//! can change while this server runs: Collabora's addresses carry a
//! version hash that is gone after its next upgrade, and keys rotate. So
//! the copy here is refreshed often, in the background, and an editor
//! that cannot be reached is served from the copy we have.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use tokio::sync::{Mutex, RwLock, Semaphore};

use crate::application::ports::office_editor_ports::{
    ActionUrlParams, EditorAction, EditorCapabilities, EditorKind, EditorProfile, OfficeEditorPort,
    ProofHeaders, ProofPolicy, ProofVerdict,
};
use crate::common::errors::{DomainError, ErrorKind};
use crate::infrastructure::services::wopi_proof::{self, ProofCheck, ProofKey, ProofKeys};

/// How old the copy may get before it is fetched again in the background.
const REFRESH_AFTER: Duration = Duration::from_secs(10 * 60);
/// How long an editor that did not answer is left alone.
const RETRY_AFTER: Duration = Duration::from_secs(15);
/// The least time between two fetches that a request's signature asked
/// for: anyone can send a bad signature.
const FORCED_REFRESH_AFTER: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a person waits for an editor's document. The fetch goes on
/// without them. An address that swallows requests held up everybody's
/// documents for ten seconds, also those another editor opens.
const PATIENCE: Duration = Duration::from_secs(2);
/// ONLYOFFICE's document is about 250 KB.
const MAX_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;
/// How long one file may take to become a PDF, waiting included.
const PDF_TIMEOUT: Duration = Duration::from_secs(60);
/// PDFs asked for at a time. Collabora makes four and answers 503 beyond.
const PDFS_AT_ONCE: usize = 2;

/// What one fetch found.
struct Discovered {
    capabilities: Arc<EditorCapabilities>,
    keys: Option<ProofKeys>,
    fetched_at: Instant,
}

/// The editor behind one [`EditorProfile`].
pub struct WopiDiscoveryService {
    inner: Arc<Inner>,
}

struct Inner {
    profile: EditorProfile,
    http: reqwest::Client,
    discovered: RwLock<Option<Arc<Discovered>>>,
    /// Held during a fetch, so there is one at a time. Holds when the last
    /// one ended.
    last_attempt: Mutex<Option<Instant>>,
    /// Whether the last fetch failed.
    failing: AtomicBool,
    warned_about_key: AtomicBool,
    pdfs: Semaphore,
}

impl WopiDiscoveryService {
    pub fn new(profile: EditorProfile) -> Self {
        Self {
            inner: Arc::new(Inner {
                profile,
                http: reqwest::Client::builder()
                    .timeout(FETCH_TIMEOUT)
                    .build()
                    .expect("Failed to build HTTP client for WOPI discovery"),
                discovered: RwLock::new(None),
                last_attempt: Mutex::new(None),
                failing: AtomicBool::new(false),
                warned_about_key: AtomicBool::new(false),
                pdfs: Semaphore::new(PDFS_AT_ONCE),
            }),
        }
    }

    /// Fetch the document now, so an editor that is set up wrong shows in
    /// the log when the server starts and not at the first click.
    pub fn warm_up(&self) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            // The failure is logged by the fetch.
            let _ = inner.fetch_unless_tried_within(RETRY_AFTER).await;
        });
    }
}

impl Inner {
    fn error(&self, what: impl std::fmt::Display) -> DomainError {
        DomainError::new(
            ErrorKind::TransientBackend,
            "OfficeEditor",
            format!("Office editor '{}' {what}", self.profile.id),
        )
    }

    /// The copy we have, fetched first when there is none.
    async fn discovered(self: &Arc<Self>) -> Result<Arc<Discovered>, DomainError> {
        let have = self.discovered.read().await.clone();
        match have {
            Some(found) => {
                if found.fetched_at.elapsed() > REFRESH_AFTER {
                    self.refresh_in_background(RETRY_AFTER);
                }
                Ok(found)
            }
            None => {
                self.fetch_for_a_person().await;
                self.discovered
                    .read()
                    .await
                    .clone()
                    .ok_or_else(|| self.error("cannot be reached at the moment"))
            }
        }
    }

    /// Fetch the document unless that was tried just now, and wait for it
    /// as long as a person would. `false`: it took longer.
    async fn fetch_for_a_person(self: &Arc<Self>) -> bool {
        let inner = self.clone();
        // Its own task: whoever stops waiting must not stop the fetch.
        let fetched = tokio::spawn(async move {
            // The failure is logged by the fetch.
            let _ = inner.fetch_unless_tried_within(RETRY_AFTER).await;
        });
        tokio::time::timeout(PATIENCE, fetched).await.is_ok()
    }

    fn refresh_in_background(self: &Arc<Self>, not_within: Duration) {
        let inner = self.clone();
        tokio::spawn(async move {
            if inner.last_attempt.try_lock().is_ok() {
                let _ = inner.fetch_unless_tried_within(not_within).await;
            }
        });
    }

    /// Fetch and keep the document, unless that was tried just now.
    /// Whoever arrives during a fetch waits for it and finds its result.
    async fn fetch_unless_tried_within(&self, not_within: Duration) -> Result<(), DomainError> {
        let mut last_attempt = self.last_attempt.lock().await;
        if last_attempt.is_some_and(|at| at.elapsed() < not_within) {
            return Ok(());
        }
        let fetched = self.fetch().await;
        *last_attempt = Some(Instant::now());
        self.failing.store(fetched.is_err(), Ordering::Relaxed);
        match fetched {
            Ok(found) => {
                let mut discovered = self.discovered.write().await;
                self.note_changes(&found, discovered.is_none());
                *discovered = Some(Arc::new(found));
                Ok(())
            }
            Err(error) => {
                tracing::warn!(
                    target: "oxicloud::wopi",
                    editor = %self.profile.id,
                    url = %self.profile.discovery_url,
                    %error,
                    "The Office editor's discovery document could not be read",
                );
                Err(error)
            }
        }
    }

    async fn fetch(&self) -> Result<Discovered, DomainError> {
        let response = self
            .http
            .get(&self.profile.discovery_url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| self.error(format_args!("did not answer: {e}")))?;
        let body = self
            .body_of(response, MAX_DOCUMENT_BYTES)
            .await?
            .ok_or_else(|| self.error("sent a discovery document that is too large"))?;
        let xml = String::from_utf8_lossy(&body);
        let document = Document::parse(&xml).map_err(|e| self.error(e))?;
        Ok(Discovered {
            capabilities: Arc::new(EditorCapabilities {
                kind: self.profile.kind.unwrap_or_else(|| document.kind()),
                signs_requests: document.keys.is_some(),
                actions: document.actions,
            }),
            keys: document.keys,
            fetched_at: Instant::now(),
        })
    }

    /// The body of an answer, `None` when it is larger than `at_most`.
    async fn body_of(
        &self,
        mut response: reqwest::Response,
        at_most: u64,
    ) -> Result<Option<Vec<u8>>, DomainError> {
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| self.error(format_args!("stopped answering: {e}")))?
        {
            if (body.len() + chunk.len()) as u64 > at_most {
                return Ok(None);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Some(body))
    }

    /// Collabora's converter. It is next to the discovery document, not at
    /// the address browsers use, and answers only the networks named in
    /// its `net.post_allow` (private ones, unless changed).
    async fn to_pdf(&self, ext: &str, content: Bytes, at_most: u64) -> Result<Bytes, DomainError> {
        let url = converter_url(&self.profile.discovery_url)
            .ok_or_else(|| self.error("has no address to convert files at"))?;
        let _one_of_few = self.pdfs.acquire().await.expect("never closed");
        let (content_type, body) = one_file_form(ext, &content);
        drop(content);
        let mut pause = Duration::from_millis(250);
        loop {
            let response = self
                .http
                .post(&url)
                .timeout(PDF_TIMEOUT)
                .header(reqwest::header::CONTENT_TYPE, &content_type)
                .body(body.clone())
                .send()
                .await
                .map_err(|e| self.error(format_args!("did not convert a file: {e}")))?;
            let status = response.status().as_u16();
            match status {
                200..=299 => {
                    let pdf = self.body_of(response, at_most).await?.ok_or_else(|| {
                        DomainError::cannot_preview("the file is too long to be shown")
                    })?;
                    // For a file it needs a password for, Collabora sends
                    // the picture of a lock.
                    if !pdf.starts_with(b"%PDF") {
                        return Err(DomainError::cannot_preview(
                            "the file has a password or cannot be read",
                        ));
                    }
                    return Ok(pdf.into());
                }
                // Busy, with the files of others or of another server.
                503 => {
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(4));
                }
                403 => {
                    tracing::warn!(
                        target: "oxicloud::wopi",
                        editor = %self.profile.id,
                        %url,
                        "The Office editor refuses to convert files for this server: allow \
                         its address in net.post_allow (docs/config/wopi.md)",
                    );
                    return Err(self.error("does not convert files for this server"));
                }
                502 | 504 => return Err(self.error("cannot be reached at the moment")),
                _ => {
                    return Err(DomainError::cannot_preview(
                        "the Office editor could not read the file",
                    ));
                }
            }
        }
    }

    /// One line in the log per editor (docs/config/deployment.md tells
    /// operators to look for it), and one more when it has no key.
    fn note_changes(&self, found: &Discovered, first: bool) {
        if first {
            tracing::info!(
                target: "oxicloud::wopi",
                editor = %self.profile.id,
                kind = found.capabilities.kind.as_str(),
                extensions = found.capabilities.actions.len(),
                signs_requests = found.capabilities.signs_requests,
                "Office editor answered",
            );
        }
        if found.keys.is_none()
            && self.profile.proof != ProofPolicy::Off
            && !self.warned_about_key.swap(true, Ordering::Relaxed)
        {
            tracing::warn!(
                target: "oxicloud::wopi",
                editor = %self.profile.id,
                required = self.profile.proof == ProofPolicy::Required,
                "This Office editor does not sign its requests: give it a proof key \
                 (docs/config/wopi.md)",
            );
        }
    }
}

#[async_trait]
impl OfficeEditorPort for WopiDiscoveryService {
    fn profile(&self) -> &EditorProfile {
        &self.inner.profile
    }

    async fn capabilities(&self) -> Result<Arc<EditorCapabilities>, DomainError> {
        Ok(self.inner.discovered().await?.capabilities.clone())
    }

    fn answered(&self) -> bool {
        !self.inner.failing.load(Ordering::Relaxed)
    }

    async fn reachable(&self) -> bool {
        self.inner.fetch_for_a_person().await && self.answered()
    }

    fn action_url(
        &self,
        kind: EditorKind,
        action: &EditorAction,
        params: ActionUrlParams<'_>,
    ) -> String {
        build_action_url(
            &action.url_template,
            self.inner.profile.public_url.as_deref(),
            kind,
            params,
        )
    }

    async fn check_proof(
        &self,
        access_token: &str,
        url: &str,
        headers: ProofHeaders<'_>,
    ) -> ProofVerdict {
        let policy = self.inner.profile.proof;
        if policy == ProofPolicy::Off {
            return ProofVerdict::Unchecked;
        }
        // One more try with a fresh document: the editor may have changed
        // its key since.
        for attempt in 0..2 {
            // An editor nobody could reach yet cannot be checked, so it is
            // refused even under `auto`: "no key" has to be its own word.
            let Ok(found) = self.inner.discovered().await else {
                return ProofVerdict::Refused("editor_unreachable");
            };
            let Some(keys) = &found.keys else {
                return match policy {
                    ProofPolicy::Required => ProofVerdict::Refused("editor_has_no_proof_key"),
                    _ => ProofVerdict::Unchecked,
                };
            };
            let now = wopi_proof::unix_to_ticks(chrono::Utc::now().timestamp());
            match wopi_proof::check(keys, access_token, url, headers, now) {
                ProofCheck::CurrentKey => return ProofVerdict::Signed,
                ProofCheck::OldKey => {
                    self.inner.refresh_in_background(FORCED_REFRESH_AFTER);
                    return ProofVerdict::Signed;
                }
                ProofCheck::Refused(reason) => {
                    if reason != "proof_invalid"
                        || attempt == 1
                        || self
                            .inner
                            .fetch_unless_tried_within(FORCED_REFRESH_AFTER)
                            .await
                            .is_err()
                    {
                        return ProofVerdict::Refused(reason);
                    }
                }
            }
        }
        ProofVerdict::Refused("proof_invalid")
    }

    async fn to_pdf(&self, ext: &str, content: Bytes, at_most: u64) -> Result<Bytes, DomainError> {
        tokio::time::timeout(PDF_TIMEOUT, self.inner.to_pdf(ext, content, at_most))
            .await
            .unwrap_or_else(|_| Err(self.inner.error("is too busy at the moment")))
    }
}

// ── The document ────────────────────────────────────────────────────────

#[derive(Debug, Default)]
struct Document {
    actions: BTreeMap<String, BTreeMap<String, EditorAction>>,
    keys: Option<ProofKeys>,
}

impl Document {
    fn parse(xml: &str) -> Result<Self, String> {
        let mut reader = Reader::from_str(xml);
        let mut document = Self::default();
        loop {
            match reader.read_event() {
                Ok(Event::Empty(e) | Event::Start(e)) => match e.name().as_ref() {
                    b"action" => document.add_action(&attributes(&reader, &e)),
                    b"proof-key" => document.keys = proof_keys(&attributes(&reader, &e)),
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => return Err(format!("sent an unreadable discovery document: {e}")),
            }
        }
        if document.actions.is_empty() {
            return Err("sent a discovery document without any file type".to_owned());
        }
        Ok(document)
    }

    fn add_action(&mut self, attrs: &BTreeMap<String, String>) {
        let get = |key: &str| attrs.get(key).map(String::as_str).unwrap_or_default();
        let (name, ext, url) = (get("name"), get("ext"), get("urlsrc"));
        if name.is_empty() || ext.is_empty() || url.is_empty() {
            return;
        }
        // The first one counts: a document may list the same action again
        // per network zone.
        self.actions
            .entry(ext.to_lowercase())
            .or_default()
            .entry(name.to_owned())
            .or_insert_with(|| EditorAction {
                url_template: url.to_owned(),
                target_ext: Some(get("targetext"))
                    .filter(|t| !t.is_empty())
                    .map(str::to_lowercase),
            });
    }

    /// Which product this is, by the shape of its addresses.
    fn kind(&self) -> EditorKind {
        let any = |part: &str| {
            self.actions
                .values()
                .flat_map(BTreeMap::values)
                .any(|a| a.url_template.contains(part))
        };
        if any("/cool.html") || any("/loleaflet.html") {
            EditorKind::Collabora
        } else if any("/hosting/wopi/") {
            EditorKind::OnlyOffice
        } else {
            EditorKind::Other
        }
    }
}

fn attributes(reader: &Reader<&[u8]>, element: &BytesStart<'_>) -> BTreeMap<String, String> {
    element
        .attributes()
        .flatten()
        .map(|attr| {
            let value = attr
                .decoded_and_normalized_value(quick_xml::XmlVersion::Implicit1_0, reader.decoder())
                .map(|v| v.into_owned())
                .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
            (
                String::from_utf8_lossy(attr.key.as_ref()).into_owned(),
                value,
            )
        })
        .collect()
}

fn proof_keys(attrs: &BTreeMap<String, String>) -> Option<ProofKeys> {
    let key = |modulus: &str, exponent: &str| {
        ProofKey::from_base64(attrs.get(modulus)?, attrs.get(exponent)?)
    };
    Some(ProofKeys {
        current: key("modulus", "exponent")?,
        old: key("oldmodulus", "oldexponent"),
    })
}

// ── Converting ──────────────────────────────────────────────────────────

/// Collabora's PDF converter, from the address of its discovery document.
fn converter_url(discovery_url: &str) -> Option<String> {
    let mut url = url::Url::parse(discovery_url).ok()?;
    let root = url
        .path()
        .trim_end_matches('/')
        .strip_suffix("/hosting/discovery")?;
    let path = format!("{root}/cool/convert-to/pdf");
    url.set_path(&path);
    url.set_query(None);
    Some(url.into())
}

/// A form with one file in it: its content type and its body. The name is
/// made up, because Collabora writes it into some documents, and the PDF is
/// kept for every file with the same content.
fn one_file_form(ext: &str, content: &[u8]) -> (String, Bytes) {
    let boundary = format!("oxicloud-{}", uuid::Uuid::new_v4().simple());
    let ext: String = ext.chars().filter(char::is_ascii_alphanumeric).collect();
    let head = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"data\"; filename=\"document.{ext}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    );
    let body = [
        head.as_bytes(),
        content,
        format!("\r\n--{boundary}--\r\n").as_bytes(),
    ]
    .concat();
    (
        format!("multipart/form-data; boundary={boundary}"),
        body.into(),
    )
}

// ── Addresses ───────────────────────────────────────────────────────────

const DEFAULT_LANGUAGE: &str = "en-US";

/// Fill in an action's URL template: `<name=PLACEHOLDER&>` parts are kept
/// with a value we have and dropped otherwise, as the protocol says.
fn build_action_url(
    template: &str,
    public_url: Option<&str>,
    kind: EditorKind,
    params: ActionUrlParams<'_>,
) -> String {
    let template = match public_url {
        Some(public) => on_public_origin(template, public),
        None => template.to_owned(),
    };
    let source = urlencoding::encode(params.wopi_src);
    let language = params.language.map(urlencoding::encode);
    let value_of = |placeholder: &str| match placeholder {
        "WOPI_SOURCE" => Some(source.as_ref()),
        // Display language, and language of numbers and dates.
        "UI_LLCC" | "DC_LLCC" => language.as_deref(),
        _ => None,
    };

    let mut url = String::with_capacity(template.len() + source.len());
    let mut rest = template.as_str();
    while let Some((before, optional)) = rest.split_once('<') {
        url.push_str(before);
        let Some((part, after)) = optional.split_once('>') else {
            rest = "";
            break;
        };
        if let Some((name, placeholder)) = part.trim_end_matches('&').split_once('=')
            && let Some(value) = value_of(placeholder)
        {
            url.push_str(&format!("{name}={value}&"));
        }
        rest = after;
    }
    url.push_str(rest);

    // Outside the angle brackets a placeholder is not optional.
    let fallback = language.as_deref().unwrap_or(DEFAULT_LANGUAGE);
    let mut url = url
        .replace("WOPI_SOURCE", &source)
        .replace("UI_LLCC", fallback)
        .replace("DC_LLCC", fallback);

    // Collabora names neither the file nor the language in its template.
    if !has_query_param(&url, "WOPISrc") {
        append_query_param(&mut url, "WOPISrc", &source);
    }
    if kind == EditorKind::Collabora
        && let Some(language) = &language
        && !has_query_param(&url, "lang")
    {
        append_query_param(&mut url, "lang", language);
    }
    url.trim_end_matches(['&', '?']).to_owned()
}

/// `template` with its scheme, host and port replaced by the operator's
/// public address, which may carry a path of its own.
fn on_public_origin(template: &str, public: &str) -> String {
    let after_scheme = template.find("://").map_or(0, |i| i + 3);
    let path = template[after_scheme..]
        .find(['/', '?'])
        .map_or("", |i| &template[after_scheme + i..]);
    format!("{}{path}", public.trim_end_matches('/'))
}

fn has_query_param(url: &str, key: &str) -> bool {
    url.split_once('?').is_some_and(|(_, query)| {
        query.split('&').any(|part| {
            part.split('=')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(key))
        })
    })
}

fn append_query_param(url: &mut String, key: &str, value: &str) {
    if !url.contains('?') {
        url.push('?');
    } else if !url.ends_with(['?', '&']) {
        url.push('&');
    }
    url.push_str(key);
    url.push('=');
    url.push_str(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cut from the documents Collabora Online 26.04.7.1 and ONLYOFFICE
    /// Docs 10 really send; the keys are shortened.
    const COLLABORA: &str = r#"<wopi-discovery>
    <net-zone name="external-http">
        <!-- Writer documents -->
        <app favIconUrl="http://127.0.0.1:9980/browser/0e6f187ae4/images/x-office-document.svg" name="writer">
            <action default="true" ext="odt" name="edit" urlsrc="http://127.0.0.1:9980/browser/0e6f187ae4/cool.html?"/>
            <action ext="odt" name="view" urlsrc="http://127.0.0.1:9980/browser/0e6f187ae4/cool.html?permission=readonly&amp;"/>
            <action ext="odt" name="interactivepreview" urlsrc="http://127.0.0.1:9980/browser/0e6f187ae4/cool-preview.html?"/>
        </app>
        <app name="application/vnd.oasis.opendocument.text">
            <action default="true" ext="" name="edit" urlsrc="http://127.0.0.1:9980/browser/0e6f187ae4/cool.html?"/>
        </app>
        <app name="Capabilities">
            <action ext="" name="getinfo" urlsrc="http://127.0.0.1:9980/hosting/capabilities"/>
        </app>
    </net-zone>
<proof-key exponent="AQAB" modulus="yzYj" oldexponent="AQAB" oldmodulus="yzYj"/></wopi-discovery>"#;

    const ONLYOFFICE: &str = r#"<?xml version="1.0" encoding="utf-8"?><wopi-discovery><net-zone name="external-http"><app name="Word" favIconUrl="http://127.0.0.1:8088/favicon.ico"><action name="view" ext="doc" default="true" urlsrc="http://127.0.0.1:8088/hosting/wopi/word/view?&lt;rs=DC_LLCC&amp;&gt;&lt;dchat=DISABLE_CHAT&amp;&gt;&lt;ui=UI_LLCC&amp;&gt;&lt;wopisrc=WOPI_SOURCE&amp;&gt;&amp;"/><action name="convert" ext="doc" targetext="docx" requires="update" urlsrc="http://127.0.0.1:8088/hosting/wopi/convert-and-edit/doc/docx?&lt;rs=DC_LLCC&amp;&gt;&lt;ui=UI_LLCC&amp;&gt;&lt;wopisrc=WOPI_SOURCE&amp;&gt;&amp;"/><action name="edit" ext="docx" default="true" requires="locks,update" urlsrc="http://127.0.0.1:8088/hosting/wopi/word/edit?&lt;rs=DC_LLCC&amp;&gt;&lt;dchat=DISABLE_CHAT&amp;&gt;&lt;ui=UI_LLCC&amp;&gt;&lt;wopisrc=WOPI_SOURCE&amp;&gt;&amp;"/></app></net-zone><proof-key oldvalue="BgIA" oldmodulus="u/pp" oldexponent="AQAB" value="BgIA" modulus="0HOW" exponent="AQAB"/></wopi-discovery>"#;

    const SRC: &str = "https://cloud.example/wopi/files/abc";
    const SRC_ENCODED: &str = "https%3A%2F%2Fcloud.example%2Fwopi%2Ffiles%2Fabc";

    fn url(document: &Document, ext: &str, action: &str, language: Option<&str>) -> String {
        build_action_url(
            &document.actions[ext][action].url_template,
            None,
            document.kind(),
            ActionUrlParams {
                wopi_src: SRC,
                language,
            },
        )
    }

    #[test]
    fn both_products_are_recognised_with_their_actions_and_keys() {
        let collabora = Document::parse(COLLABORA).expect("readable");
        assert_eq!(collabora.kind(), EditorKind::Collabora);
        assert_eq!(collabora.actions.keys().collect::<Vec<_>>(), ["odt"]);
        assert!(collabora.actions["odt"].contains_key("edit"));
        assert!(collabora.keys.is_some());

        let onlyoffice = Document::parse(ONLYOFFICE).expect("readable");
        assert_eq!(onlyoffice.kind(), EditorKind::OnlyOffice);
        assert!(!onlyoffice.actions["doc"].contains_key("edit"));
        assert_eq!(
            onlyoffice.actions["doc"]["convert"].target_ext.as_deref(),
            Some("docx")
        );
        assert!(onlyoffice.keys.is_some());
    }

    /// The suite's own mock and Collabora without a key file both send the
    /// element with nothing in it. That is "no key", not a broken one.
    #[test]
    fn an_empty_proof_key_is_no_key() {
        let without = COLLABORA.replace("modulus=\"yzYj\"", "modulus=\"\"");
        assert!(Document::parse(&without).expect("readable").keys.is_none());
    }

    #[test]
    fn a_page_that_is_no_discovery_document_is_an_error() {
        assert!(Document::parse("<html><body>Bad gateway</body></html>").is_err());
        assert!(Document::parse("").is_err());
    }

    #[test]
    fn collabora_gets_file_and_language_appended() {
        let document = Document::parse(COLLABORA).expect("readable");
        assert_eq!(
            url(&document, "odt", "edit", Some("pt-BR")),
            format!(
                "http://127.0.0.1:9980/browser/0e6f187ae4/cool.html?WOPISrc={SRC_ENCODED}&lang=pt-BR"
            )
        );
        assert_eq!(
            url(&document, "odt", "view", None),
            format!(
                "http://127.0.0.1:9980/browser/0e6f187ae4/cool.html?permission=readonly&WOPISrc={SRC_ENCODED}"
            )
        );
    }

    /// ONLYOFFICE names the file `wopisrc`, in lower case, inside the
    /// optional parts. They used to be dropped whole, language included.
    #[test]
    fn onlyoffice_placeholders_are_filled_or_dropped() {
        let document = Document::parse(ONLYOFFICE).expect("readable");
        assert_eq!(
            url(&document, "docx", "edit", Some("de")),
            format!(
                "http://127.0.0.1:8088/hosting/wopi/word/edit?rs=de&ui=de&wopisrc={SRC_ENCODED}"
            )
        );
        assert_eq!(
            url(&document, "docx", "edit", None),
            format!("http://127.0.0.1:8088/hosting/wopi/word/edit?wopisrc={SRC_ENCODED}")
        );
    }

    #[test]
    fn placeholders_outside_brackets_always_get_a_value() {
        let made = |language| {
            build_action_url(
                "https://office.example/word/edit?WOPISrc=WOPI_SOURCE&lang=UI_LLCC",
                None,
                EditorKind::Other,
                ActionUrlParams {
                    wopi_src: SRC,
                    language,
                },
            )
        };
        assert_eq!(
            made(None),
            format!("https://office.example/word/edit?WOPISrc={SRC_ENCODED}&lang=en-US")
        );
        assert!(made(Some("fr")).ends_with("&lang=fr"));
    }

    /// ONLYOFFICE writes the host it was asked under into its document,
    /// which on a container network is no name a browser knows.
    #[test]
    fn the_public_address_replaces_the_documents_own() {
        let template = "http://onlyoffice/hosting/wopi/word/edit?a=b";
        assert_eq!(
            on_public_origin(template, "https://office.example"),
            "https://office.example/hosting/wopi/word/edit?a=b"
        );
        assert_eq!(
            on_public_origin(template, "https://cloud.example/office/"),
            "https://cloud.example/office/hosting/wopi/word/edit?a=b"
        );
    }

    #[test]
    fn the_converter_is_next_to_the_discovery_document() {
        let of = |url| converter_url(url);
        assert_eq!(
            of("http://collabora:9980/hosting/discovery").as_deref(),
            Some("http://collabora:9980/cool/convert-to/pdf")
        );
        assert_eq!(
            of("https://cloud.example/office/hosting/discovery/?x=1").as_deref(),
            Some("https://cloud.example/office/cool/convert-to/pdf")
        );
        assert_eq!(of("http://office.example/discovery.xml"), None);
    }

    fn at(discovery_url: String) -> WopiDiscoveryService {
        WopiDiscoveryService::new(EditorProfile {
            id: "collabora".into(),
            name: None,
            kind: Some(EditorKind::Collabora),
            discovery_url,
            public_url: None,
            callback_url: None,
            proof: ProofPolicy::Auto,
        })
    }

    /// Kept from the time it ran, its document says nothing about now.
    #[tokio::test]
    async fn an_editor_that_stopped_is_known_and_not_reachable() {
        let up = Arc::new(AtomicBool::new(true));
        let answers = up.clone();
        let app = axum::Router::new().route(
            "/hosting/discovery",
            axum::routing::get(move || async move {
                let up = answers.load(Ordering::Relaxed);
                up.then_some(COLLABORA)
                    .ok_or(axum::http::StatusCode::BAD_GATEWAY)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let editor = at(format!(
            "http://{}/hosting/discovery",
            listener.local_addr().unwrap()
        ));
        tokio::spawn(async move { axum::serve(listener, app).await });
        assert!(editor.reachable().await && editor.answered());

        up.store(false, Ordering::Relaxed);
        // As if the last time were long ago.
        *editor.inner.last_attempt.lock().await = None;
        assert!(!editor.reachable().await && !editor.answered());
        assert!(editor.capabilities().await.is_ok());

        up.store(true, Ordering::Relaxed);
        *editor.inner.last_attempt.lock().await = None;
        assert!(editor.reachable().await && editor.answered());
    }

    /// A firewall that drops packets: nothing ever comes back. Everyone
    /// who opened a document waited ten seconds for it, with the
    /// organization's other editor ready.
    #[tokio::test]
    async fn nobody_waits_long_for_an_editor_that_says_nothing() {
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let editor = at(format!("http://{}/x", silent.local_addr().unwrap()));
        let asked = Instant::now();
        assert!(editor.capabilities().await.is_err());
        assert!(asked.elapsed() < FETCH_TIMEOUT / 2);
    }

    /// An editor that answers with these in turn, and what it was sent.
    async fn answers(
        answers: Vec<(u16, &'static str)>,
    ) -> (WopiDiscoveryService, Arc<std::sync::Mutex<Vec<String>>>) {
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let left = Arc::new(std::sync::Mutex::new(answers.into_iter()));
        let seen = asked.clone();
        let app = axum::Router::new().route(
            "/cool/convert-to/pdf",
            axum::routing::post(move |body: String| async move {
                seen.lock().unwrap().push(body);
                let (status, answer) = left.lock().unwrap().next().expect("asked too often");
                (axum::http::StatusCode::from_u16(status).unwrap(), answer)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        (at(format!("http://{address}/hosting/discovery")), asked)
    }

    /// Collabora 26.04.7.1 turns away what is over four files at a time,
    /// which a folder of view-only files reaches at once.
    #[tokio::test]
    async fn a_busy_converter_is_asked_again() {
        let (editor, asked) = answers(vec![(503, ""), (200, "%PDF-1.7 …")]).await;
        let pdf = editor.to_pdf("docx", Bytes::from_static(b"PK"), 100).await;
        assert_eq!(pdf.unwrap(), "%PDF-1.7 …");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains("name=\"data\"; filename=\"document.docx\"\r\n"));
        assert!(asked[1].contains("\r\n\r\nPK\r\n--"));
    }

    /// The picture of a lock that Collabora sends for a file with a
    /// password must not reach the page renderer as a PDF.
    #[tokio::test]
    async fn only_a_pdf_of_the_allowed_size_is_taken() {
        let kind = async |status, answer, at_most| {
            let (editor, _) = answers(vec![(status, answer)]).await;
            let pdf = editor.to_pdf("docx", Bytes::new(), at_most).await;
            pdf.unwrap_err().kind
        };
        assert_eq!(kind(200, "\u{89}PNG", 100).await, ErrorKind::CannotPreview);
        assert_eq!(kind(200, "%PDF-1.7", 7).await, ErrorKind::CannotPreview);
        assert_eq!(kind(500, "", 100).await, ErrorKind::CannotPreview);
        // Nothing is wrong with the file.
        assert_eq!(kind(403, "", 100).await, ErrorKind::TransientBackend);
        assert_eq!(kind(502, "", 100).await, ErrorKind::TransientBackend);
    }
}
