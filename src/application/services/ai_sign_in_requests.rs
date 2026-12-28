//! AI apps waiting for a person to say yes: the requests between
//! `/oauth/authorize` and the consent page's answer.
//!
//! In process, not persisted, like every short-lived sign-in state
//! (`docs/architecture/auth-state-storage.md`): a restart drops them, and
//! the person starts again from the app.
//!
//! A request belongs to the tenant whose address it came in on, and to the
//! browser that brought it. From any other address or browser it is
//! refused, so nobody can start a sign-in themselves and have somebody
//! else finish it by sending them the consent page's address.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::application::ports::ai_connector_ports::ClientDocument;
use crate::application::services::ai_oauth_wire::SignInRequest;
use crate::application::services::nextcloud_login_flow_service::random_hex;
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantId;
use crate::infrastructure::services::ocm_secrets::{hash_secret, hashes_equal};

/// Time to sign in, read the page and decide.
pub const REQUEST_LIFETIME: Duration = Duration::from_secs(600);
const MAX_REQUESTS: usize = 5000;
/// One organization's share when several share the server: starting a
/// request needs no account, so without it anyone could stop everyone's.
const MAX_REQUESTS_PER_TENANT: usize = MAX_REQUESTS / 5;
/// How many may wait for one organization from one network. One more, and
/// that network's oldest is forgotten: whoever fills the room gets in
/// their own way first. More than an office signs in within ten minutes.
const MAX_REQUESTS_PER_NETWORK: usize = 100;
/// How often the document of the app behind one request is asked for. It
/// is kept once it is read; reloading the page must not make this server
/// call the same address without end.
const MAX_DOCUMENT_READS: u8 = 3;

struct Waiting {
    tenant: TenantId,
    /// Where the browser came from.
    network: String,
    /// Hash of the cookie the browser got.
    browser: [u8; 32],
    since: Instant,
    request: SignInRequest,
    document: Option<ClientDocument>,
    document_reads: u8,
}

/// A request, as its own browser sees it.
#[derive(Debug, Clone)]
pub struct OpenRequest {
    pub request: SignInRequest,
    /// What the app publishes about itself, once it was read.
    pub document: Option<ClientDocument>,
    pub expires_in: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRequest {
    /// Unknown, answered or run out.
    Gone,
    /// Another browser brought it.
    OtherBrowser,
}

#[derive(Default)]
pub struct SignInRequests {
    waiting: Mutex<HashMap<String, Waiting>>,
}

impl SignInRequests {
    /// The live requests. No `.await` may happen while this is held.
    fn live(&self) -> MutexGuard<'_, HashMap<String, Waiting>> {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        waiting.retain(|_, w| w.since.elapsed() < REQUEST_LIFETIME);
        waiting
    }

    /// Keep a request that came from `network`. Returns its name in the web
    /// app's address, and the secret for the browser's cookie; `None` when
    /// too many wait.
    pub fn open(&self, request: SignInRequest, network: &str) -> Option<(String, String)> {
        let tenant = tenant_context::current()?;
        let mut waiting = self.live();
        let same = |w: &Waiting| w.tenant == tenant && w.network == network;
        if waiting.values().filter(|w| same(w)).count() >= MAX_REQUESTS_PER_NETWORK {
            let oldest = waiting
                .iter()
                .filter(|(_, w)| same(w))
                .min_by_key(|(_, w)| w.since)
                .map(|(flow, _)| flow.clone());
            if let Some(oldest) = oldest {
                waiting.remove(&oldest);
            }
        }
        if waiting.len() >= MAX_REQUESTS
            || (tenant_context::is_multi_tenant()
                && waiting.values().filter(|w| w.tenant == tenant).count()
                    >= MAX_REQUESTS_PER_TENANT)
        {
            return None;
        }
        let (flow, browser) = (random_hex(48), random_hex(48));
        waiting.insert(
            flow.clone(),
            Waiting {
                tenant,
                network: network.to_string(),
                browser: hash_secret(&browser),
                since: Instant::now(),
                request,
                document: None,
                document_reads: 0,
            },
        );
        Some((flow, browser))
    }

    /// How long a request has left. For the sign-in page, which only has
    /// to know that there is one.
    pub fn expires_in(&self, flow: &str) -> Option<Duration> {
        self.live()
            .get(flow)
            .filter(|w| tenant_context::admits(w.tenant))
            .map(left)
    }

    pub fn get(&self, flow: &str, browser: Option<&str>) -> Result<OpenRequest, NoRequest> {
        let waiting = self.live();
        let w = waiting
            .get(flow)
            .filter(|w| tenant_context::admits(w.tenant))
            .ok_or(NoRequest::Gone)?;
        if !browser.is_some_and(|b| hashes_equal(&hash_secret(b), &w.browser)) {
            return Err(NoRequest::OtherBrowser);
        }
        Ok(OpenRequest {
            request: w.request.clone(),
            document: w.document.clone(),
            expires_in: left(w),
        })
    }

    /// Whether the app's document may be asked for (once more).
    pub fn may_read_document(&self, flow: &str) -> bool {
        self.live().get_mut(flow).is_some_and(|w| {
            w.document_reads = w.document_reads.saturating_add(1);
            w.document_reads <= MAX_DOCUMENT_READS
        })
    }

    /// Remember what the app publishes, so that the answer is judged by
    /// what the person was shown.
    pub fn set_document(&self, flow: &str, document: ClientDocument) {
        if let Some(w) = self.live().get_mut(flow) {
            w.document = Some(document);
        }
    }

    /// Answer a request: it is gone afterwards. Of two answers at once,
    /// one gets `false`.
    pub fn close(&self, flow: &str) -> bool {
        self.live().remove(flow).is_some()
    }
}

fn left(w: &Waiting) -> Duration {
    REQUEST_LIFETIME.saturating_sub(w.since.elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::services::ai_oauth_wire::Client;
    use uuid::Uuid;

    fn request() -> SignInRequest {
        SignInRequest {
            client_id: "https://app.example/client".into(),
            client: Client::Published,
            redirect_uri: "https://app.example/cb".into(),
            app_host: "app.example".into(),
            code_challenge: "c".into(),
            state: None,
        }
    }

    async fn in_tenant<R>(n: u128, work: impl Future<Output = R>) -> R {
        tenant_context::scope(TenantId(Uuid::from_u128(n)), work).await
    }

    #[tokio::test]
    async fn a_request_is_for_one_browser_and_one_answer() {
        in_tenant(1, async {
            let requests = SignInRequests::default();
            let (flow, browser) = requests.open(request(), "n").unwrap();
            assert!(flow.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(requests.get(&flow, Some(&browser)).is_ok());
            for other in [None, Some("x"), Some(flow.as_str())] {
                assert_eq!(
                    requests.get(&flow, other).unwrap_err(),
                    NoRequest::OtherBrowser
                );
            }
            assert!(requests.close(&flow));
            assert!(!requests.close(&flow));
            assert_eq!(
                requests.get(&flow, Some(&browser)).unwrap_err(),
                NoRequest::Gone
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_request_is_unknown_at_another_organizations_address() {
        let requests = SignInRequests::default();
        let (flow, browser) = in_tenant(1, async { requests.open(request(), "n").unwrap() }).await;
        in_tenant(2, async {
            assert_eq!(requests.expires_in(&flow), None);
            assert_eq!(
                requests.get(&flow, Some(&browser)).unwrap_err(),
                NoRequest::Gone
            );
        })
        .await;
    }

    #[tokio::test]
    async fn no_more_requests_than_there_is_room_for() {
        in_tenant(1, async {
            let requests = SignInRequests::default();
            for n in 0..MAX_REQUESTS {
                assert!(requests.open(request(), &n.to_string()).is_some());
            }
            assert!(requests.open(request(), "one more").is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn a_network_that_fills_the_room_only_loses_its_own_requests() {
        in_tenant(1, async {
            let requests = SignInRequests::default();
            let (person, _) = requests.open(request(), "home").unwrap();
            let (first, _) = requests.open(request(), "busy").unwrap();
            let mut last = String::new();
            for _ in 0..MAX_REQUESTS_PER_NETWORK {
                last = requests.open(request(), "busy").unwrap().0;
            }
            assert_eq!(requests.expires_in(&first), None);
            assert!(requests.expires_in(&last).is_some());
            assert!(requests.expires_in(&person).is_some());
            assert_eq!(requests.live().len(), 1 + MAX_REQUESTS_PER_NETWORK);
        })
        .await;
    }

    #[tokio::test]
    async fn an_apps_document_is_not_asked_for_without_end() {
        in_tenant(1, async {
            let requests = SignInRequests::default();
            let (flow, _) = requests.open(request(), "n").unwrap();
            for _ in 0..MAX_DOCUMENT_READS {
                assert!(requests.may_read_document(&flow));
            }
            assert!(!requests.may_read_document(&flow));
            assert!(!requests.may_read_document("no such request"));
        })
        .await;
    }
}
