//! PostgreSQL side of data protection (DLP) and sensitivity labels
//! (`storage.tenant_dlp_policies`, `storage.dlp_content_verdicts`,
//! `storage.file_labels`; migration `20261222000000_dlp_rules_and_labels.sql`).
//!
//! Every table is tenant-scoped: the rows read or written are the calling
//! task's tenant's, chosen by row-level security and the `tenant_id`
//! column defaults. Only `tenants_to_rescan` and
//! `sweep_orphaned_verdicts` cross tenants, and their callers run them in
//! platform scope.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use sqlx::PgPool;
use sqlx::types::Json;
use uuid::Uuid;

use crate::application::ports::dlp_ports::{
    DlpFinding, DlpStorePort, RescanState, StoredDlpPolicy,
};
use crate::common::errors::DomainError;
use crate::domain::entities::dlp::{
    ContentStatus, ContentVerdict, DlpPolicyDocument, EgressRefusal, FileProtectionFacts,
    ManualLabel, decide_egress,
};
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::dlp_detectors::Evaluation;
use crate::infrastructure::repositories::pg::pg_error;

pub struct DlpPgRepository {
    pool: Arc<PgPool>,
}

impl DlpPgRepository {
    pub fn new(pool: Arc<PgPool>) -> Self {
        Self { pool }
    }

    fn map_err(what: &str, e: sqlx::Error) -> DomainError {
        if pg_error::is_transient(&e) {
            return DomainError::transient_backend("Dlp", format!("Database unavailable: {e}"));
        }
        DomainError::database_error(format!("dlp {what}: {e}"))
    }
}

/// The columns [`FactRow`] reads: the file, its content hash, the label a
/// person set, and the verdict on its content. One list, so every fact
/// query projects the same columns.
const FACT_COLUMNS: &str = "fi.id, fi.blob_hash, l.label_key, l.reviewed_blob_hash,
        v.policy_version, v.status, v.label_key AS verdict_label, v.partial";

const FACT_JOINS: &str = "LEFT JOIN storage.file_labels l ON l.file_id = fi.id
   LEFT JOIN storage.dlp_content_verdicts v
          ON v.tenant_id = fi.tenant_id AND v.blob_hash = fi.blob_hash";

#[derive(sqlx::FromRow)]
struct FactRow {
    id: Uuid,
    blob_hash: String,
    label_key: Option<String>,
    reviewed_blob_hash: Option<String>,
    policy_version: Option<i64>,
    status: Option<String>,
    verdict_label: Option<String>,
    partial: Option<bool>,
}

impl FactRow {
    fn into_facts(self) -> (Uuid, FileProtectionFacts) {
        let manual = self.label_key.map(|label| ManualLabel {
            label,
            reviewed_blob_hash: self.reviewed_blob_hash,
        });
        // A status this code does not know reads as no verdict: refused.
        let verdict = match (
            self.policy_version,
            self.status.as_deref().and_then(ContentStatus::parse),
        ) {
            (Some(policy_version), Some(status)) => Some(ContentVerdict {
                policy_version,
                status,
                label: self.verdict_label,
                partial: self.partial.unwrap_or(false),
            }),
            _ => None,
        };
        (
            self.id,
            FileProtectionFacts {
                blob_hash: self.blob_hash,
                manual,
                verdict,
            },
        )
    }
}

fn fact_select(from_where: &str) -> String {
    format!("SELECT {FACT_COLUMNS} {from_where}")
}

#[async_trait]
impl DlpStorePort for DlpPgRepository {
    async fn get_policy(&self) -> Result<Option<StoredDlpPolicy>, DomainError> {
        let row: Option<(bool, Json<serde_json::Value>, i64, i64, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, policy, version, rescanned_version, updated_at
               FROM storage.tenant_dlp_policies
              WHERE tenant_id = auth.current_tenant_id()",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read policy", e))?;
        let Some((enabled, Json(raw), version, rescanned_version, updated_at)) = row else {
            return Ok(None);
        };
        // A stored document this code cannot read is an error, not "off":
        // the callers fail closed on it.
        let document: DlpPolicyDocument = serde_json::from_value(raw).map_err(|e| {
            DomainError::internal_error("Dlp", format!("stored DLP policy unreadable: {e}"))
        })?;
        Ok(Some(StoredDlpPolicy {
            enabled,
            document,
            version,
            rescanned_version,
            updated_at,
        }))
    }

    async fn set_policy(
        &self,
        enabled: bool,
        document: &DlpPolicyDocument,
        updated_by: Uuid,
    ) -> Result<i64, DomainError> {
        let raw = serde_json::to_value(document)
            .map_err(|e| DomainError::internal_error("Dlp", format!("encode policy: {e}")))?;
        sqlx::query_scalar(
            "INSERT INTO storage.tenant_dlp_policies (enabled, policy, updated_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id) DO UPDATE SET
                    enabled       = EXCLUDED.enabled,
                    policy        = EXCLUDED.policy,
                    version       = storage.tenant_dlp_policies.version + 1,
                    rescan_cursor = NULL,
                    updated_by    = EXCLUDED.updated_by,
                    updated_at    = now()
             RETURNING version",
        )
        .bind(enabled)
        .bind(Json(raw))
        .bind(updated_by)
        .fetch_one(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("write policy", e))
    }

    async fn manual_label_counts(&self) -> Result<HashMap<String, i64>, DomainError> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT label_key, count(*) FROM storage.file_labels
              WHERE tenant_id = auth.current_tenant_id()
              GROUP BY label_key",
        )
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("count labels", e))?;
        Ok(rows.into_iter().collect())
    }

    async fn file_facts(
        &self,
        file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, FileProtectionFacts>, DomainError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = fact_select(&format!(
            "FROM storage.files fi {FACT_JOINS} WHERE fi.id = ANY($1)"
        ));
        let rows: Vec<FactRow> = sqlx::query_as(&sql)
            .bind(file_ids)
            .fetch_all(self.pool.as_ref())
            .await
            .map_err(|e| Self::map_err("read file facts", e))?;
        Ok(rows.into_iter().map(FactRow::into_facts).collect())
    }

    async fn first_refused_in_subtree(
        &self,
        folder_id: Uuid,
        policy: &DlpPolicyDocument,
        version: i64,
    ) -> Result<Option<(Uuid, EgressRefusal)>, DomainError> {
        // Every live file in a live folder at or below `folder_id`: the
        // GiST-indexed ltree `<@`, as the subtree moves and copies use.
        let sql = fact_select(&format!(
            "FROM storage.folders d
               JOIN storage.files fi ON fi.folder_id = d.id AND NOT fi.is_trashed
               {FACT_JOINS}
              WHERE d.lpath <@ (SELECT lpath FROM storage.folders WHERE id = $1)
                AND NOT d.is_trashed"
        ));
        let mut rows = sqlx::query_as::<_, FactRow>(&sql)
            .bind(folder_id)
            .fetch(self.pool.as_ref());
        while let Some(row) = rows
            .try_next()
            .await
            .map_err(|e| Self::map_err("walk folder", e))?
        {
            let (id, facts) = row.into_facts();
            if let Err(reason) = decide_egress(policy, version, &facts) {
                return Ok(Some((id, reason)));
            }
        }
        Ok(None)
    }

    async fn file_label(
        &self,
        file_id: Uuid,
    ) -> Result<Option<(String, Option<ManualLabel>)>, DomainError> {
        let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT fi.blob_hash, l.label_key, l.reviewed_blob_hash
               FROM storage.files fi
               LEFT JOIN storage.file_labels l ON l.file_id = fi.id
              WHERE fi.id = $1 AND NOT fi.is_trashed",
        )
        .bind(file_id)
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read label", e))?;
        Ok(row.map(|(hash, label, reviewed)| {
            (
                hash,
                label.map(|label| ManualLabel {
                    label,
                    reviewed_blob_hash: reviewed,
                }),
            )
        }))
    }

    async fn set_file_label(
        &self,
        file_id: Uuid,
        label: Option<ManualLabel>,
        set_by: Uuid,
    ) -> Result<(), DomainError> {
        match label {
            Some(label) => sqlx::query(
                "INSERT INTO storage.file_labels (file_id, label_key, reviewed_blob_hash, set_by)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (file_id) DO UPDATE SET
                        label_key          = EXCLUDED.label_key,
                        reviewed_blob_hash = EXCLUDED.reviewed_blob_hash,
                        set_by             = EXCLUDED.set_by,
                        set_at             = now()",
            )
            .bind(file_id)
            .bind(&label.label)
            .bind(&label.reviewed_blob_hash)
            .bind(set_by)
            .execute(self.pool.as_ref())
            .await
            .map_err(|e| Self::map_err("write label", e))?,
            None => sqlx::query("DELETE FROM storage.file_labels WHERE file_id = $1")
                .bind(file_id)
                .execute(self.pool.as_ref())
                .await
                .map_err(|e| Self::map_err("remove label", e))?,
        };
        Ok(())
    }

    async fn findings(
        &self,
        version: i64,
        label: Option<String>,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<DlpFinding>, DomainError> {
        // Driven from the labelled sets, not from every file: the cost is
        // the number of labelled files, whatever the tenant's size.
        type Row = (
            Uuid,
            String,
            Option<Uuid>,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<Json<HashMap<String, u32>>>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "WITH labelled AS (
                 SELECT l.file_id AS id FROM storage.file_labels l
                  WHERE $2::text IS NULL OR l.label_key = $2
                 UNION
                 SELECT fi.id FROM storage.dlp_content_verdicts v
                   JOIN storage.files fi
                     ON fi.tenant_id = v.tenant_id AND fi.blob_hash = v.blob_hash
                  WHERE v.policy_version = $1 AND v.label_key IS NOT NULL
                    AND ($2::text IS NULL OR v.label_key = $2)
             )
             SELECT fi.id, fi.name, fi.folder_id, fi.blob_hash,
                    l.label_key, l.reviewed_blob_hash, v.label_key, v.matches
               FROM labelled x
               JOIN storage.files fi ON fi.id = x.id
               LEFT JOIN storage.file_labels l ON l.file_id = fi.id
               LEFT JOIN storage.dlp_content_verdicts v
                      ON v.tenant_id = fi.tenant_id AND v.blob_hash = fi.blob_hash
                     AND v.policy_version = $1
              WHERE NOT fi.is_trashed
                AND ($3::uuid IS NULL OR fi.id > $3)
              ORDER BY fi.id
              LIMIT $4",
        )
        .bind(version)
        .bind(label)
        .bind(after)
        .bind(limit)
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("list findings", e))?;
        Ok(rows
            .into_iter()
            .map(
                |(file_id, name, folder_id, blob_hash, label, reviewed, rule_label, matches)| {
                    DlpFinding {
                        file_id,
                        name,
                        folder_id,
                        manual: label.map(|label| ManualLabel {
                            label,
                            reviewed_blob_hash: reviewed,
                        }),
                        rule_label,
                        matches: matches.map(|Json(m)| m).unwrap_or_default(),
                        blob_hash,
                    }
                },
            )
            .collect())
    }

    async fn record_verdicts(
        &self,
        version: i64,
        verdicts: &[(String, Evaluation)],
    ) -> Result<(), DomainError> {
        if verdicts.is_empty() {
            return Ok(());
        }
        // One row per hash: ON CONFLICT may not touch a row twice in one
        // statement. The same hash twice in a batch has the same text, so
        // the same evaluation; the last one is kept.
        let mut by_hash: HashMap<&str, &Evaluation> = HashMap::with_capacity(verdicts.len());
        for (hash, eval) in verdicts {
            by_hash.insert(hash.as_str(), eval);
        }
        let mut hashes = Vec::with_capacity(by_hash.len());
        let mut statuses = Vec::with_capacity(by_hash.len());
        let mut labels: Vec<Option<String>> = Vec::with_capacity(by_hash.len());
        let mut partials = Vec::with_capacity(by_hash.len());
        let mut matches = Vec::with_capacity(by_hash.len());
        for (hash, eval) in by_hash {
            hashes.push(hash.to_string());
            statuses.push(eval.status.as_str().to_string());
            labels.push(eval.label.clone());
            partials.push(eval.partial);
            matches.push(
                serde_json::to_string(&eval.matches).map_err(|e| {
                    DomainError::internal_error("Dlp", format!("encode matches: {e}"))
                })?,
            );
        }
        sqlx::query(
            "INSERT INTO storage.dlp_content_verdicts
                    (blob_hash, policy_version, status, label_key, partial, matches)
             SELECT r.h, $1, r.s, r.l, r.p, r.m::jsonb
               FROM unnest($2::text[], $3::text[], $4::text[], $5::bool[], $6::text[])
                    AS r(h, s, l, p, m)
             ON CONFLICT (tenant_id, blob_hash) DO UPDATE SET
                    policy_version = EXCLUDED.policy_version,
                    status         = EXCLUDED.status,
                    label_key      = EXCLUDED.label_key,
                    partial        = EXCLUDED.partial,
                    matches        = EXCLUDED.matches,
                    scanned_at     = now()
              WHERE storage.dlp_content_verdicts.policy_version <= EXCLUDED.policy_version",
        )
        .bind(version)
        .bind(&hashes)
        .bind(&statuses)
        .bind(&labels)
        .bind(&partials)
        .bind(&matches)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("record verdicts", e))?;
        Ok(())
    }

    async fn rescan_state(&self) -> Result<Option<RescanState>, DomainError> {
        let row: Option<(i64, Option<String>)> = sqlx::query_as(
            "SELECT version, rescan_cursor FROM storage.tenant_dlp_policies
              WHERE tenant_id = auth.current_tenant_id()
                AND enabled AND rescanned_version < version",
        )
        .fetch_optional(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("read re-scan state", e))?;
        Ok(row.map(|(version, cursor)| RescanState { version, cursor }))
    }

    async fn advance_rescan(
        &self,
        version: i64,
        cursor: Option<String>,
        done: bool,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE storage.tenant_dlp_policies
                SET rescan_cursor     = CASE WHEN $3 THEN NULL ELSE $2 END,
                    rescanned_version = CASE WHEN $3 THEN $1 ELSE rescanned_version END
              WHERE tenant_id = auth.current_tenant_id() AND version = $1",
        )
        .bind(version)
        .bind(cursor)
        .bind(done)
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("advance re-scan", e))?;
        Ok(())
    }

    async fn tenants_to_rescan(&self) -> Result<Vec<TenantId>, DomainError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT p.tenant_id FROM storage.tenant_dlp_policies p
               JOIN auth.tenants t ON t.id = p.tenant_id
              WHERE t.state = 'active' AND p.enabled AND p.rescanned_version < p.version
              ORDER BY p.tenant_id",
        )
        .fetch_all(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("list re-scans", e))?;
        Ok(ids.into_iter().map(TenantId).collect())
    }

    async fn sweep_orphaned_verdicts(&self) -> Result<u64, DomainError> {
        let done = sqlx::query(
            "DELETE FROM storage.dlp_content_verdicts v
              WHERE NOT EXISTS (SELECT 1 FROM storage.files f
                                 WHERE f.blob_hash = v.blob_hash
                                   AND f.tenant_id = v.tenant_id)",
        )
        .execute(self.pool.as_ref())
        .await
        .map_err(|e| Self::map_err("sweep verdicts", e))?;
        Ok(done.rows_affected())
    }
}

#[cfg(feature = "integration_tests")]
// As every `integration_tests` module: with the feature on, CI's
// `cargo test --tests` builds the lib as a plain dependency of the
// `tests/` binaries, where these helpers look unused.
#[allow(dead_code, unused_imports)]
mod integration_tests {
    //! Verdict storage against a real database. Outside any tenant scope
    //! the statements run as the default tenant (`auth.current_tenant_id`).
    //! Rows are keyed by a hash made up per test and removed at the end;
    //! assertions read only those rows (AGENTS.md § DB integration tests
    //! share one database).
    use super::*;
    use crate::integration_test_support::test_db_url;
    use sqlx::postgres::PgPoolOptions;
    use std::collections::BTreeMap;

    async fn repo() -> (DlpPgRepository, Arc<PgPool>) {
        let pool = Arc::new(
            PgPoolOptions::new()
                .max_connections(2)
                .connect(&test_db_url())
                .await
                .expect("connect to integration-test PostgreSQL"),
        );
        (DlpPgRepository::new(pool.clone()), pool)
    }

    fn eval(status: ContentStatus, label: Option<&str>, cards: u32) -> Evaluation {
        Evaluation {
            status,
            label: label.map(str::to_string),
            matches: if cards > 0 {
                BTreeMap::from([("cards".to_string(), cards)])
            } else {
                BTreeMap::new()
            },
            partial: false,
        }
    }

    async fn row(
        pool: &PgPool,
        hash: &str,
    ) -> (
        i64,
        String,
        Option<String>,
        Option<Json<HashMap<String, u32>>>,
    ) {
        sqlx::query_as(
            "SELECT policy_version, status, label_key, matches
               FROM storage.dlp_content_verdicts WHERE blob_hash = $1",
        )
        .bind(hash)
        .fetch_one(pool)
        .await
        .expect("verdict row")
    }

    /// The worker may still hold an older policy for up to the cache's
    /// life after a change, and the re-check may already have judged the
    /// content under the new one: a verdict must never go back to an older
    /// version, or a file judged "keep in" could be let out under a policy
    /// that no longer applies. And one batch may name a content twice (two
    /// files, one content): one row, no "affects a row twice" error.
    #[tokio::test]
    async fn a_verdict_never_goes_back_to_an_older_policy_version() {
        let (repo, pool) = repo().await;
        let hash = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

        repo.record_verdicts(
            5,
            &[(
                hash.clone(),
                eval(ContentStatus::Matched, Some("confidential"), 2),
            )],
        )
        .await
        .unwrap();
        repo.record_verdicts(4, &[(hash.clone(), eval(ContentStatus::Clean, None, 0))])
            .await
            .unwrap();
        let (version, status, label, matches) = row(&pool, &hash).await;
        assert_eq!(
            (version, status.as_str(), label.as_deref()),
            (5, "matched", Some("confidential"))
        );
        assert_eq!(
            matches.map(|m| m.0),
            Some(HashMap::from([("cards".to_string(), 2)]))
        );

        repo.record_verdicts(
            6,
            &[
                (hash.clone(), eval(ContentStatus::Clean, None, 0)),
                (hash.clone(), eval(ContentStatus::Clean, None, 0)),
            ],
        )
        .await
        .unwrap();
        let (version, status, label, _) = row(&pool, &hash).await;
        assert_eq!((version, status.as_str(), label), (6, "clean", None));

        sqlx::query("DELETE FROM storage.dlp_content_verdicts WHERE blob_hash = $1")
            .bind(&hash)
            .execute(pool.as_ref())
            .await
            .unwrap();
    }
}
