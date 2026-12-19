//! Finalize committed successes and requeue only Python leases that never
//! crossed execution admission. This worker cannot reserve a model or call a tool.
//! The dispatcher independently authorizes any subsequent reservation.
use super::{native_create, native_text::initial::coexist};
use crate::core::{
    authorize,
    params::{self, crypto::Encryption},
    websocket,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;
const EXPIRED: &str = "TimeoutError: Scheduler lease expired before the action completed.";
const PENDING:&str="w.deleted_at IS NULL
 AND (w.status='SUCCESS' OR (NOT w.paused AND NOT w.cancel_requested))
 AND ((w.status='EXEC' AND w.lease_token IS NULL AND w.lease_owner IS NULL AND w.lease_expires_at IS NULL)
    OR (w.status IN ('CREATE','DISPATCH','EXEC','SUCCESS') AND w.lease_token IS NOT NULL
       AND w.lease_owner ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$' AND w.lease_expires_at<=clock_timestamp()))
 AND (w.status='SUCCESS' OR w.data#>'{native_initial,coexist}' IS NOT NULL
    OR (w.status='EXEC' AND w.lease_token IS NULL
        AND (w.data#>>'{_agent_run_checkpoint,driver_code}'='internal'
          OR jsonb_typeof(w.data->'_agent_run_identity')='object'
          OR w.data#>>'{_delivery_receipt,status}'='started'
          OR w.execution_result#>>'{failure,retry}' IN ('never','reconcile')
          OR jsonb_typeof(w.execution_result->'tools_used')='array')))";

pub(crate) async fn serve(pool: PgPool, key: Option<Arc<Encryption>>, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::SUBMISSION.clock(Duration::from_secs(15));
    let mut after = None;
    loop {
        tokio::select! {biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {biased;
            _=shutdown.cancelled()=>return,
            _=async {
                let Ok(ids)=sqlx::query_scalar::<_,Uuid>(&format!(
                    "SELECT w.id FROM public.work w WHERE {PENDING}
                     AND ($1::uuid IS NULL OR w.id>$1) ORDER BY w.id LIMIT 16"
                )).bind(after).fetch_all(&pool).await else{
                    timer.retry(); tracing::warn!("Could not read historical Work leases");return;
                };
                after=ids.last().copied();
                if after.is_some() { timer.retry(); }
                timer.deadline(sqlx::query_scalar(
                    "SELECT min(lease_expires_at) FROM public.work WHERE deleted_at IS NULL
                      AND lease_token IS NOT NULL AND lease_expires_at>now()
                      AND lease_owner ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$'"
                ).fetch_one(&pool).await);
                for id in ids{
                    if let Err(error)=recover(&pool,id,key.as_deref()).await{
                        tracing::warn!(%id,sqlstate=?error.as_database_error().and_then(|e|e.code()),"Work lease recovery deferred");
                    }
                }
            }=>{}
        }
    }
}

pub(super) async fn no_effect(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(include_str!("legacy_recovery/no_effect.sql"))
        .bind(id)
        .fetch_one(&mut **tx)
        .await
}

#[derive(sqlx::FromRow)]
struct Candidate {
    status: String,
    lease_token: Option<Uuid>,
    attempt_count: i32,
    cost: f64,
    data: Option<Value>,
    requester_user_id: Option<i32>,
    objective: Option<String>,
    agent_id: Option<i32>,
    direct: bool,
    dispatched: bool,
}

#[derive(sqlx::FromRow)]
struct Attempt {
    id: Uuid,
    phase: String,
    current_claim: bool,
    prior_dispatch: bool,
    data: Option<Value>,
}

fn pristine(attempt: &Attempt) -> bool {
    let Some(data) = attempt.data.as_ref().and_then(Value::as_object) else {
        return false;
    };
    data.get("base_cost").and_then(Value::as_f64) == Some(0.0)
        && data.get("priority").is_some_and(Value::is_i64)
        && data.get("claimed_at").is_none_or(Value::is_string)
        && data
            .keys()
            .all(|k| matches!(k.as_str(), "base_cost" | "priority" | "claimed_at"))
}

async fn authorized(
    tx: &mut Tx<'_>,
    id: Uuid,
    w: &Candidate,
    key: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let (Some(user), Some(agent), Some(data), Some(objective)) = (
        w.requester_user_id,
        w.agent_id,
        w.data.as_ref(),
        w.objective.as_deref(),
    ) else {
        return Ok(false);
    };
    let Some(role) = coexist::role(id, user, &data["native_initial"], key) else {
        return Ok(false);
    };
    let mut expected = json!({"execution_scope":native_create::draft_scope(id,objective,1),
        "_original_demand":objective,"language":data["language"],"native_initial":data["native_initial"]});
    if w.status != "CREATE" && data["organization"] == "direct" {
        expected["organization"] = json!("direct");
    }
    if expected != *data
        || !matches!(data["language"].as_str(), Some("fr" | "en" | "zh"))
        || !authorize::lock_any(tx, user, Some(role), &["WORK_EDIT"]).await?
    {
        return Ok(false);
    }
    let global = authorize::lock_any(tx, user, Some(role), &["AGENT_MANAGE_ALL"]).await?;
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
        AND agent_driver='internal' AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(agent)
    .bind(user)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

// Dropping the transaction only queues ROLLBACK. Release the locks before
// another worker can retry with SKIP LOCKED on a different connection.
async fn defer_recovery(tx: Tx<'_>) -> Result<bool, sqlx::Error> {
    tx.rollback().await?;
    Ok(false)
}

async fn recover(pool: &PgPool, id: Uuid, key: Option<&Encryption>) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(w)=sqlx::query_as::<_,Candidate>(&format!(
        "SELECT w.status::text,w.lease_token,w.attempt_count,w.cost,w.data,w.requester_user_id,w.objective,w.agent_id,
          COALESCE(NOT w.ai AND NOT w.auto_approve AND w.requester_user_id=w.created_by AND w.updated_by=w.created_by
           AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.requester_agent_id IS NULL
           AND w.goal_id IS NULL AND w.project_task_id IS NULL AND w.topic_id IS NULL AND w.contact_memory_item_id IS NULL
           AND w.messenger_connection_id IS NULL AND w.messenger_message_id IS NULL
           AND w.message_platform IS NULL AND w.message_group_id IS NULL
           AND (w.messages IS NULL OR w.messages='[]'::jsonb) AND w.plan IS NULL
           AND w.next_attempt_at IS NULL AND w.last_error IS NULL AND w.consecutive_failures=0
           AND w.objective_media_type='text/html' AND w.objective_legacy_source IS NULL
           AND w.feedback IS NULL AND w.execution_result IS NULL AND w.cost=0
           AND w.effort='standard'
           AND ((w.status='CREATE' AND w.dispatch_result IS NULL
                 AND (w.forced_route IS NULL OR w.forced_route='EXEC')
                 AND (w.forced_effort IS NULL OR w.forced_effort='standard'))
             OR (w.status<>'CREATE' AND w.forced_route='EXEC' AND w.forced_effort='standard')),false) AS direct,
          COALESCE(w.dispatch_result->'success'='true'::jsonb AND w.dispatch_result#>>'{{decision,route}}'='EXEC'
            AND w.dispatch_result->>'driver_code'='internal'
            AND w.dispatch_result#>>'{{decision,organization}}'='direct'
            AND w.dispatch_result#>'{{decision,clarification_questions}}'='[]'::jsonb
            AND w.dispatch_result#>>'{{decision,effort}}'='standard' AND w.dispatch_result->'tools_used'='[]'::jsonb
            AND w.dispatch_result->'cost'='0'::jsonb AND w.dispatch_result->'decision_inference'='null'::jsonb
            AND w.dispatch_result->'contact_infos'='[]'::jsonb
            AND w.dispatch_result->>'prompt'='' AND w.dispatch_result->'messages'='[]'::jsonb,false) AS dispatched
         FROM public.work w WHERE w.id=$1 AND {PENDING} FOR UPDATE SKIP LOCKED"
    )).bind(id).fetch_optional(&mut *tx).await? else {
        return defer_recovery(tx).await;
    };
    if !w.cost.is_finite() || w.cost < 0.0 {
        return defer_recovery(tx).await;
    }
    let attempts=sqlx::query_as::<_,Attempt>(
        "SELECT a.id,a.phase,a.data,
            COALESCE(a.lease_token=w.lease_token AND a.worker_id=w.lease_owner AND a.status='CLAIMED'
              AND a.attempt_number=w.attempt_count AND a.finished_at IS NULL AND NOT a.retryable
              AND a.error IS NULL AND a.cost=0,false) AS current_claim,
            (a.attempt_number=1 AND a.phase='CREATE' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
              AND NOT a.retryable AND a.error IS NULL AND a.cost=0 AND a.worker_id ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$') AS prior_dispatch
         FROM public.work_attempts a JOIN public.work w ON w.id=a.work_id
         WHERE w.id=$1 ORDER BY a.attempt_number DESC LIMIT 3 FOR UPDATE OF a"
    ).bind(id).fetch_all(&mut *tx).await?;
    let claim = attempts.first().filter(|a| a.current_claim);
    if w.status == "SUCCESS" {
        let Some(current) = claim else {
            return defer_recovery(tx).await;
        };
        let base = match current.data.as_ref().and_then(|d| d.get("base_cost")) {
            None | Some(Value::Null) => 0.0,
            Some(value) => {
                let Some(cost) = value.as_f64().or_else(|| value.as_str()?.parse().ok()) else {
                    return defer_recovery(tx).await;
                };
                cost
            }
        };
        if !base.is_finite() || base < 0.0 {
            return defer_recovery(tx).await;
        }
        // A late pause or cancellation cannot invalidate a committed result.
        // Preserve the scheduler's wait evidence without rescheduling the Work.
        sqlx::query("UPDATE public.work_attempts a SET
            status=CASE WHEN reasons ? 'approval' THEN 'WAITING_APPROVAL'
                        WHEN paused AND reasons ?| ARRAY['child','await'] THEN 'WAITING_CHILDREN'
                        ELSE 'SUCCESS' END,
            data=CASE WHEN reasons ? 'approval' OR (paused AND reasons ?| ARRAY['child','await'])
                      THEN coalesce(nullif(a.data,'null'::jsonb),'{}'::jsonb)
                          || jsonb_build_object('pause_reasons',reasons)
                      ELSE a.data END,
            finished_at=clock_timestamp(),cost=$2
            FROM (SELECT id,paused,CASE WHEN jsonb_typeof(data->'pause_reasons')='array'
                  THEN data->'pause_reasons' END AS reasons FROM public.work WHERE id=$3) w
            WHERE a.id=$1 AND a.work_id=w.id")
            .bind(current.id).bind((w.cost-base).max(0.0)).bind(id).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE public.work SET lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
              cancel_requested=false,next_attempt_at=NULL,last_error=NULL,consecutive_failures=0 WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    } else if w.status == "EXEC" && w.lease_token.is_none()
        && let Some(revision) = unsafe_orphan(&mut tx, id, w.data.as_ref()).await?
    {
        websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
        tx.commit().await?;
        super::collaboration::apply_terminal(pool, id, revision).await?;
        return Ok(true);
    } else {
        if !w.direct || w.attempt_count != attempts.len() as i32 || !attempts.iter().all(pristine) {
            return defer_recovery(tx).await;
        }
        let prior = match (w.lease_token, claim) {
            (None, None) => attempts.as_slice(),
            (Some(_), Some(current))
                if current.phase
                    == if w.status == "CREATE" {
                        "CREATE"
                    } else {
                        "DISPATCH"
                    } =>
            {
                &attempts[1..]
            }
            _ => return defer_recovery(tx).await,
        };
        let valid = match w.status.as_str() {
            "CREATE" => prior.is_empty(),
            "EXEC" | "DISPATCH" => w.dispatched && matches!(prior,[one] if one.prior_dispatch),
            _ => false,
        };
        if !valid || !authorized(&mut tx, id, &w, key).await? || !no_effect(&mut tx, id).await? {
            return defer_recovery(tx).await;
        }
        let lang = w
            .data
            .as_ref()
            .and_then(|data| data["language"].as_str())
            .unwrap_or("en");
        if let Some(current) = claim {
            expired(&mut tx, id, current.id, lang).await?;
        } else {
            let message = match lang {
                "fr" => "Reprise automatique du travail EXEC orphelin.",
                "zh" => "已自动恢复失去执行者且处于 EXEC 状态的工作事项。",
                _ => "Automatically recovered an orphaned EXEC work.",
            };
            sqlx::query(
                "UPDATE public.work SET status='DISPATCH',next_attempt_at=clock_timestamp(),
              last_error=$2,revision=revision+1,updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(id)
            .bind(message)
            .execute(&mut *tx)
            .await?;
        }
    }
    websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
    tx.commit().await?;
    Ok(true)
}

/// The caller holds the Work lock. A lost tool response is not permission
/// to run the operation again. Keep the original result and effect journals.
async fn unsafe_orphan(
    tx: &mut Tx<'_>,
    id: Uuid,
    data: Option<&Value>,
) -> Result<Option<i32>, sqlx::Error> {
    use crate::app::harness::checkpoint::pydantic::{self, Recovery};
    let unsafe_checkpoint = match data.and_then(|d| d.get("_agent_run_checkpoint")) {
        None | Some(Value::Null) => false,
        Some(checkpoint) => match pydantic::assess(checkpoint) {
            Some(Recovery::Unsafe) => true,
            Some(Recovery::Safe | Recovery::Reconcile) | None => return Ok(None),
        },
    };
    let reason = match data.and_then(|d| d["language"].as_str()) {
        Some("fr") => "La tâche interrompue n’a pas été relancée car une action a pu être exécutée.",
        Some("zh") => "此工作事项可能已执行操作，因此不会自动重放。",
        _ => "The interrupted work was not replayed because an action may already have run.",
    };
    sqlx::query_scalar(include_str!("legacy_recovery/orphan.sql"))
        .bind(id)
        .bind(reason)
        .bind(unsafe_checkpoint)
        .fetch_optional(&mut **tx)
        .await
}

async fn expired(
    tx: &mut Tx<'_>,
    id: Uuid,
    attempt: Uuid,
    language: &str,
) -> Result<(), sqlx::Error> {
    let maximum = "WORK_ACTION_MAX_ATTEMPTS";
    let base = "WORK_ACTION_RETRY_BASE_SECONDS";
    let settings = params::lock_stored_values(tx, &[maximum, base]).await?;
    let setting = |name| {
        params::normalized_runtime_value(name, settings.get(name).and_then(|v| v.as_deref()))
    };
    let retry = setting(maximum)
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(1)
        > 1;
    let delay = setting(base)
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(2.0);
    let patch = json!({"network_failure":false,"harness_failure":{"code":"timeout","retry":"reconcile","message":EXPIRED,"effects":"possible"}});
    sqlx::query(
        "UPDATE public.work_attempts SET status=CASE WHEN $2 THEN 'RETRY' ELSE 'ERROR' END,
         retryable=$2,error=$3,finished_at=clock_timestamp(),data=data||$4::jsonb WHERE id=$1",
    )
    .bind(attempt)
    .bind(retry)
    .bind(EXPIRED)
    .bind(patch)
    .execute(&mut **tx)
    .await?;
    let feedback = match language {
        "fr" => format!("Échec après une tentative. {EXPIRED}"),
        "zh" => format!("尝试 1 次后失败。{EXPIRED}"),
        _ => format!("Failed after one attempt. {EXPIRED}"),
    };
    sqlx::query("UPDATE public.work SET status=CASE WHEN NOT $2 THEN 'ERROR'::workstatus
          WHEN status='EXEC' THEN 'DISPATCH'::workstatus ELSE status END,
         lease_owner=NULL,lease_token=NULL,lease_expires_at=NULL,last_error=$3,consecutive_failures=1,
         next_attempt_at=CASE WHEN $2 THEN clock_timestamp()+make_interval(secs=>$4) END,
         execution_result=CASE WHEN NOT $2 THEN jsonb_build_object('prompt',objective,'result',$5::text,'success',false,'cost',0) END,
         feedback=CASE WHEN NOT $2 THEN $5 END,revision=revision+1,updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(retry).bind(EXPIRED).bind(delay).bind(feedback).execute(&mut **tx).await?;
    Ok(())
}
