//! Remove what an AI app no longer has a use for, on a schedule:
//! connections that ran out or lie unused, and sign-in codes and tokens
//! past their time.
//!
//! Reads refuse all of these already, so this is not what keeps an app
//! out; without it the tables only grow. A [`JobHandler`] rather than a
//! detached task for the reasons in `device_codes_cleanup_service`, and in
//! multi-tenant mode the scheduler runs it once per organization.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::application::services::ai_connector_service::AiConnectorService;
use crate::infrastructure::scheduler::{JobHandler, JobOutcome, JobRegistry, JobRunArgs, Mutates};

pub struct AiConnectionsCleanup {
    connector: Arc<AiConnectorService>,
}

impl AiConnectionsCleanup {
    pub const JOB_NAME: &'static str = "ai_connections_cleanup";

    pub fn new(connector: Arc<AiConnectorService>) -> Self {
        Self { connector }
    }

    /// Hourly, the lifetime of an access token.
    fn interval() -> Duration {
        Duration::from_secs(3600)
    }

    pub async fn register(self: Arc<Self>, registry: &JobRegistry) -> Arc<Self> {
        registry
            .register(self.clone(), Some(Self::interval()), None)
            .await;
        self
    }
}

#[async_trait]
impl JobHandler for AiConnectionsCleanup {
    fn name(&self) -> &str {
        Self::JOB_NAME
    }

    fn description(&self) -> &'static str {
        "Removes AI connector rows nobody can use any more: connections \
         and keys past their end date or unused for too long, and expired \
         sign-in codes and tokens. All of them are refused already; \
         without this the tables only grow."
    }

    fn mutates(&self) -> Mutates {
        Mutates::Always
    }

    async fn run(&self, _args: &JobRunArgs) -> JobOutcome {
        match self.connector.purge().await {
            Ok(deleted) => {
                JobOutcome::ok_with(deleted, serde_json::json!({ "rows_deleted": deleted }))
            }
            Err(e) => JobOutcome::err(format!("AI connector cleanup failed: {e}")),
        }
    }
}
