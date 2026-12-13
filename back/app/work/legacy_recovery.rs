//! Recover only Python leases that never crossed execution admission. This
//! worker cannot reserve a model, call an effect or transfer lease ownership.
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
const PENDING:&str="NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
 AND ((w.status='EXEC' AND w.lease_token IS NULL AND w.lease_owner IS NULL AND w.lease_expires_at IS NULL)
    OR (w.status IN ('CREATE','DISPATCH','EXEC','SUCCESS') AND w.lease_token IS NOT NULL
       AND w.lease_owner ~ '^[^:]+:[0-9]+:[0-9a-f]{8}$' AND w.lease_expires_at<=clock_timestamp()))
 AND (w.status='SUCCESS' OR w.data#>'{native_initial,coexist}' IS NOT NULL)";

pub(crate) async fn serve(pool: PgPool, key: Option<Arc<Encryption>>, shutdown: CancellationToken) {
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
                    tracing::warn!("Could not read historical Work leases");return;
                };
                after=ids.last().copied();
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
    )).bind(id).fetch_optional(&mut *tx).await? else{return Ok(false)};
    if !w.cost.is_finite() || w.cost < 0.0 {
        return Ok(false);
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
            return Ok(false);
        };
        let base = current
            .data
            .as_ref()
            .and_then(|d| d["base_cost"].as_f64())
            .unwrap_or_default();
        if !base.is_finite() || base < 0.0 || base > w.cost {
            return Ok(false);
        }
        sqlx::query("UPDATE public.work_attempts SET status='SUCCESS',finished_at=clock_timestamp(),cost=$2 WHERE id=$1")
            .bind(current.id).bind(w.cost-base).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE public.work SET lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL,
              next_attempt_at=NULL,last_error=NULL,consecutive_failures=0 WHERE id=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    } else {
        if !w.direct || w.attempt_count != attempts.len() as i32 || !attempts.iter().all(pristine) {
            return Ok(false);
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
            _ => return Ok(false),
        };
        let valid = match w.status.as_str() {
            "CREATE" => prior.is_empty(),
            "EXEC" | "DISPATCH" => w.dispatched && matches!(prior,[one] if one.prior_dispatch),
            _ => false,
        };
        if !valid || !authorized(&mut tx, id, &w, key).await? || !no_effect(&mut tx, id).await? {
            return Ok(false);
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
        websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
    }
    tx.commit().await?;
    Ok(true)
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
