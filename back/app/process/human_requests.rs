//! HTTP-owned fixed-assignee user tasks and human gateways. The wait is
//! durable even if Chat is unavailable, and a response wakes only its token.
use super::{
    execution_plan::{HumanDecision, Plan},
    native_launch,
    realtime::{self, Status},
    scheduled_admission::PROFILE,
};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod delivery;
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) async fn arm(
    db: &mut PgConnection,
    run: Uuid,
    node: Uuid,
    spec: HumanDecision<'_>,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"WITH admitted AS (
             INSERT INTO public.process_node_attempts(id,node_run_id,number,status,prompt,input)
             VALUES($1,$2,1,'human_waiting',$3,$4) RETURNING node_run_id
           ), waiting AS (
             UPDATE public.process_node_runs n SET status='waiting',started_at=clock_timestamp(),
                 context=n.context||$5 FROM admitted WHERE n.id=admitted.node_run_id RETURNING n.run_id
           )
           UPDATE public.process_runs r SET engine_metadata=jsonb_set(r.engine_metadata,
              '{native,wait_refresh_at}','"infinity"'::jsonb),updated_at=clock_timestamp()
           FROM waiting WHERE r.id=$6 AND r.id=waiting.run_id"#,
    )
    .bind(id)
    .bind(node)
    .bind(spec.prompt)
    .bind(Value::Object(spec.inputs))
    .bind(json!({"native_human":id,"human_user_id":spec.assigned_user_id,
        "human_title":spec.title,"human_question_text":spec.prompt}))
    .bind(run)
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await
}

pub(super) async fn wake(tx: &mut Tx<'_>, run: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.process_runs SET engine_metadata=engine_metadata#-'{native,wait_refresh_at}',
          updated_at=clock_timestamp() WHERE id=$1 AND status='running'")
        .bind(run).execute(&mut **tx).await?;
    realtime::updated(tx, run, Status::Running).await
}

pub(super) async fn current(
    tx: &mut Tx<'_>,
    id: Uuid,
    agent: i32,
    user: i32,
    binary: bool,
) -> Result<bool, sqlx::Error> {
    let Some((run,snapshot,key,data,room)) = sqlx::query_as::<_,(Uuid,Value,String,Value,Option<String>)>(
        "SELECT r.id,r.launch_snapshot,n.node_key,r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data,n.context#>>'{human_request_delivery,room_id}'
         FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id
         WHERE a.id=$1 AND a.status='human_waiting' AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND n.context->'human_user_id'=to_jsonb($3::integer) AND r.launcher_agent_id=$2
          AND r.engine_code='galaris' AND r.deleted_at IS NULL AND r.status='running'
          AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'
          AND r.engine_metadata#>>'{native,execution_profile}'=$4
          AND (r.launch_snapshot->>'http_dispatch_runtime'='rust'
               OR ((r.launch_snapshot->>'event_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
                      AND r.launch_snapshot->'native_scheduled_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'mcp_request'
                      AND r.launch_snapshot->'native_mcp_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'native_dossier'
                   AND r.launch_snapshot->'native_participant'=to_jsonb(r.requester_user_id)))
          AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
          FOR UPDATE OF r,n,a")
        .bind(id).bind(agent).bind(user).bind(PROFILE).fetch_optional(&mut **tx).await? else{return Ok(false)};
    if !super::capabilities::answers::PENDING.emit((&mut *tx, id, agent, user, binary, run, room))
        .await.map_err(super::capabilities::unavailable)?? { return Ok(false); }
    let valid = native_launch::interactive(&snapshot) && Plan::in_run(&snapshot,run,agent).is_some_and(|p| {
        p.human_decision(&key, &data)
            .is_some_and(|h| h.assigned_user_id == user && h.binary == binary)
    });
    Ok(valid && native_launch::still_allowed(tx, run, &snapshot, true).await?)
}

pub async fn answer_decision(
    tx: &mut Tx<'_>,
    interaction: Uuid,
    agent: i32,
    user: i32,
    decision: bool,
) -> Result<bool, sqlx::Error> {
    if !current(tx, interaction, agent, user, true).await? {
        return Ok(false);
    }
    let run: Uuid = sqlx::query_scalar(
        "UPDATE public.process_node_attempts a SET status='completed',
        receipt=$2,finished_at=clock_timestamp() FROM public.process_node_runs n
        WHERE a.id=$1 AND a.node_run_id=n.id AND a.status='human_waiting' RETURNING n.run_id",
    )
    .bind(interaction)
    .bind(json!({"decision":{"type":"bool","value":decision}}))
    .fetch_one(&mut **tx)
    .await?;
    wake(tx, run).await?;
    Ok(true)
}

pub(super) async fn receipt(
    db: &mut PgConnection,
    node: Uuid,
    spec: &HumanDecision<'_>,
) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<(Uuid, Uuid, Value)> = sqlx::query_as("SELECT a.id,n.run_id,a.receipt
        FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
        WHERE n.id=$1 AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND a.status='completed' AND a.finished_at IS NOT NULL AND a.receipt IS NOT NULL
          FOR SHARE OF a")
        .bind(node).fetch_optional(&mut *db).await?;
    let Some((id, run, result)) = row else { return Ok(None); };
    let resolution = super::capabilities::answers::RESOLUTION.emit((db, id, spec.assigned_user_id, spec.binary, run))
        .await.map_err(super::capabilities::unavailable)??;
    Ok(resolution.and_then(|resolution| {
        if spec.binary {
            let value = result["decision"]["value"].as_bool()?;
            (result == json!({"decision":{"type":"bool","value":value}})
                && resolution["option_id"] == value.to_string())
            .then_some(result)
        } else {
            (resolution["data"] == result).then_some(result)
        }
    }))
}

pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::HUMAN.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = batch(&pool, None) => match result {
                Ok(Some(delay)) => timer.after(delay),
                Ok(None) => {}
                _ => {
                    timer.retry();
                    tracing::warn!("Process human request batch interrupted");
                }
            }
        }
    }
}

pub(super) async fn batch(
    pool: &PgPool,
    only: Option<Uuid>,
) -> Result<Option<Duration>, sqlx::Error> {
    let (withdraw, send) = delivery::plan(pool, only).await?;
    let mut next = None;
    for (close, due) in [(true, withdraw), (false, send)] {
        let Some(seconds) = due else { continue };
        let delay = Duration::from_secs_f64(seconds.clamp(1.0, 300.0));
        next = Some(delay.min(next.unwrap_or(delay)));
        if seconds > 0.0 {
            continue;
        }
        let mut tx = pool.begin().await?;
        let mut deferred = Vec::new();
        for entry in delivery::claim(&mut tx, only, close).await? {
            let mut effect = tx.begin().await?;
            match entry.apply(&mut effect, close).await {
                Ok(true) => effect.commit().await?,
                outcome => {
                    effect.rollback().await?;
                    if outcome.is_err() {
                        tracing::warn!("Process human request deferred");
                    }
                    deferred.push(entry.node);
                }
            }
        }
        // A missing or busy interaction must not occupy a withdrawal slot
        // on every pass and starve other cancellations. Keep the retry
        // durable so another owner also respects the same deadline.
        if !deferred.is_empty() {
            sqlx::query("UPDATE public.process_node_runs SET context=context||jsonb_build_object(
                'human_request_retry_at',clock_timestamp()+interval '1 minute') WHERE id=ANY($1)")
                .bind(&deferred).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    // A sibling may have held a matching row. Check partial pages, deferred
    // writes and skipped rows without waiting for another notification.
    Ok(next)
}
