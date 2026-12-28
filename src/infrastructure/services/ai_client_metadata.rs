//! Reads the document an AI app publishes about itself at the address that
//! is its client id (OAuth Client ID Metadata Document, draft -03).
//!
//! Whoever starts a sign-in chooses the address, so it is fetched like a
//! partner's host is called (`ocm_net_guard.rs`): HTTPS, public addresses
//! only, no redirects, little and not for long. Only a signed-in member
//! gets the server to do it at all (`AiConnectorService`).

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::application::ports::ai_connector_ports::{
    ClientDocument, ClientDocumentError, ClientDocumentPort,
};
use crate::application::services::ai_oauth_wire::Client;
use crate::infrastructure::services::ocm_net_guard::{
    BodyError, GuardRefusal, client_builder, read_capped, refusal_in,
};

const USER_AGENT: &str = "OxiNimbus";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// As a whole. The person is waiting for the page.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The draft suggests 5 KB as a limit; Claude's and ChatGPT's are under 1.
const MAX_BYTES: usize = 16 * 1024;

pub struct HttpClientDocuments {
    client: reqwest::Client,
}

impl HttpClientDocuments {
    pub fn new() -> Result<Self, String> {
        Self::build(true)
    }

    fn build(guarded: bool) -> Result<Self, String> {
        client_builder(guarded)
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .build()
            .map(|client| Self { client })
            .map_err(|e| format!("HTTP client for AI apps' documents could not be built: {e}"))
    }

    async fn read(&self, address: &str, client_id: &str) -> Result<ClientDocument, &'static str> {
        let failed = |error: reqwest::Error| {
            let error = error.without_url();
            tracing::debug!("AI app's document not read: {error}");
            match refusal_in(&error) {
                Some(GuardRefusal::NonPublicAddress) => "document_not_public",
                _ => "document_unreachable",
            }
        };
        let response = self
            .client
            .get(address)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(failed)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err("document_unreachable");
        }
        let body = read_capped(response, MAX_BYTES)
            .await
            .map_err(|e| match e {
                BodyError::TooLarge => "document_too_large",
                BodyError::Transport(error) => failed(error),
            })?;
        parse(&body, client_id)
    }
}

#[derive(Deserialize)]
struct Document {
    client_id: String,
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

fn parse(body: &[u8], client_id: &str) -> Result<ClientDocument, &'static str> {
    let document: Document = serde_json::from_slice(body).map_err(|_| "document_malformed")?;
    // Compared as they are: a document can only speak for its own address.
    if document.client_id != client_id {
        return Err("document_of_other_app");
    }
    // An app that says it always proves itself with a key must not be
    // believed without one, and we only know apps that do not. ChatGPT
    // prefers a key and lists doing without as well.
    let without_proof = document
        .token_endpoint_auth_method
        .as_deref()
        .is_none_or(|method| method == "none")
        || document
            .token_endpoint_auth_methods_supported
            .iter()
            .any(|method| method == "none");
    if !without_proof {
        return Err("client_authentication_unsupported");
    }
    Ok(ClientDocument {
        name: document.client_name,
        redirect_uris: document.redirect_uris,
    })
}

#[async_trait]
impl ClientDocumentPort for HttpClientDocuments {
    async fn fetch(&self, client_id: &str) -> Result<ClientDocument, ClientDocumentError> {
        // Asked again here: the resolver never sees an IP address, so one
        // must not get this far.
        if Client::parse(client_id) != Some(Client::Published) {
            return Err(ClientDocumentError {
                reason: "document_address",
            });
        }
        self.read(client_id, client_id)
            .await
            .map_err(|reason| ClientDocumentError { reason })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::Redirect;
    use axum::routing::get;

    const ID: &str = "https://chatgpt.com/oauth/client.json";
    /// As it was on 2026-12-27.
    const CHATGPT: &str = r#"{"client_id":"https://chatgpt.com/oauth/client.json",
        "client_uri":"https://chatgpt.com/","client_name":"ChatGPT",
        "redirect_uris":["https://chatgpt.com/connector_platform_oauth_redirect"],
        "token_endpoint_auth_method":"private_key_jwt",
        "token_endpoint_auth_methods_supported":["none","private_key_jwt"],
        "grant_types":["authorization_code","refresh_token"],"response_types":["code"]}"#;

    #[test]
    fn a_document_speaks_for_its_own_address_only() {
        let document = parse(CHATGPT.as_bytes(), ID).unwrap();
        assert_eq!(document.name.as_deref(), Some("ChatGPT"));
        assert_eq!(
            document.redirect_uris,
            ["https://chatgpt.com/connector_platform_oauth_redirect"]
        );
        assert_eq!(
            parse(CHATGPT.as_bytes(), "https://evil.example/client.json"),
            Err("document_of_other_app")
        );
        assert_eq!(parse(b"<html>", ID), Err("document_malformed"));
        let keyed = CHATGPT.replace(r#""none","#, "");
        assert_eq!(
            parse(keyed.as_bytes(), ID),
            Err("client_authentication_unsupported")
        );
    }

    #[tokio::test]
    async fn little_and_only_from_where_it_was_asked() {
        let app = Router::new()
            .route("/ok", get(|| async { CHATGPT }))
            .route("/moved", get(|| async { Redirect::temporary("/ok") }))
            .route("/gone", get(|| async { StatusCode::NOT_FOUND }))
            .route("/long", get(|| async { " ".repeat(MAX_BYTES + 1) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let open = HttpClientDocuments::build(false).unwrap();
        let read = |path: &'static str| {
            let (open, base) = (&open, &base);
            async move { open.read(&format!("{base}{path}"), ID).await }
        };
        assert!(read("/ok").await.is_ok());
        assert_eq!(read("/moved").await, Err("document_unreachable"));
        assert_eq!(read("/gone").await, Err("document_unreachable"));
        assert_eq!(read("/long").await, Err("document_too_large"));

        // The one in use reaches none of this.
        let guarded = HttpClientDocuments::new().unwrap();
        for inside in [
            format!("{base}/ok"),
            "https://localhost/x".into(),
            "https://127.0.0.1/x".into(),
        ] {
            assert!(guarded.fetch(&inside).await.is_err(), "{inside}");
        }
        assert_eq!(
            guarded.read("https://localhost/x", ID).await,
            Err("document_not_public")
        );
    }
}
