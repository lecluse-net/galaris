//! Approval freezes the campaign and every live execution. A remote or
//! unsupported stop rolls back the complete operation, including queued cases.
use super::*;
use crate::app::{
    process::mcp::change,
    services::{
        native_capabilities::{ProcessChange, ServiceChange},
        service_change,
    },
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let id: Uuid = serde_json::from_value(args["campaign_id"].clone()).map_err(|_| DENIED)?;
    let (status,stamp):(String,Value)=sqlx::query_as("SELECT status,jsonb_build_array(fingerprint,process_code,owner_user_id,updated_at,lease_token IS NOT NULL AND lease_until>now())
        FROM lab_process_campaigns WHERE id=$1 AND owner_agent_id=$2 AND deleted_at IS NULL FOR UPDATE SKIP LOCKED")
        .bind(id).bind(agent).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let cases: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id,status,run_id FROM lab_process_cases
        WHERE campaign_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE NOWAIT",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(storage)?;
    let active = matches!(status.as_str(), "running" | "cancelling")
        || status == "failed" && cases.iter().any(|(_, s, r)| s == "running" && r.is_some());
    let mut hash = Sha256::new();
    hash.update(json!([id, status, stamp, cases]).to_string());
    if active {
        if stamp[4] == true {
            return Err(DENIED);
        }
        for (case, state, run) in &cases {
            if !matches!(state.as_str(), "running" | "queued") {
                continue;
            }
            if let Some(run) = run {
                let grant =
                    service_change::grant(tx, agent, ServiceChange::Process(ProcessChange::Cancel))
                        .await?;
                let proof = Box::pin(change::snapshot(
                    tx,
                    agent,
                    "personal",
                    ProcessChange::Cancel,
                    &json!({"run_id":run}),
                    *case,
                    None,
                ))
                .await?;
                if proof["launcher"] != agent || proof["eligible"] != true {
                    return Err(DENIED);
                }
                hash.update(grant.hash);
                hash.update(proof.to_string());
            }
        }
    }
    Ok(json!({"eligible":true,"id":id,"active":active,"stamp":hex::encode(hash.finalize())}))
}

pub(super) async fn cancel(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let id: Uuid = serde_json::from_value(args["campaign_id"].clone()).map_err(|_| DENIED)?;
    if before["active"] == true {
        let runs: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT id,run_id FROM lab_process_cases WHERE campaign_id=$1 AND deleted_at IS NULL
            AND status IN ('queued','running') AND run_id IS NOT NULL ORDER BY id",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
        for (case, run) in runs {
            let grant =
                service_change::grant(tx, agent, ServiceChange::Process(ProcessChange::Cancel))
                    .await?;
            let input = json!({"run_id":run});
            let proof = Box::pin(change::snapshot(
                tx,
                agent,
                "personal",
                ProcessChange::Cancel,
                &input,
                case,
                None,
            ))
            .await?;
            if proof["launcher"] != agent || proof["eligible"] != true {
                return Err(DENIED);
            }
            let result = Box::pin(change::apply(
                tx,
                grant.manager,
                ProcessChange::Cancel,
                &input,
                &proof,
                None,
                case,
                None,
            ))
            .await?;
            if result["status"] != "cancelled" {
                return Err(DENIED);
            }
        }
        sqlx::query("UPDATE lab_process_cases SET status='cancelled',updated_at=now() WHERE campaign_id=$1 AND status IN ('queued','running') AND deleted_at IS NULL")
            .bind(id).execute(&mut **tx).await.map_err(storage)?;
        sqlx::query("UPDATE lab_process_campaigns SET status='cancelled',lease_token=NULL,lease_until=NULL,updated_at=now() WHERE id=$1 AND owner_agent_id=$2")
            .bind(id).bind(agent).execute(&mut **tx).await.map_err(storage)?;
    }
    operation::campaign(
        tx,
        agent,
        json!({"campaign_id":id}).as_object().ok_or(DENIED)?,
    )
    .await
}
