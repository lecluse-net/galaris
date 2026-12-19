//! HTTP-owned fixed-assignee user tasks and human gateways. The wait is
//! durable even if Chat is unavailable, and a response wakes only its token.
use super::{
    execution_plan::{HumanDecision, Plan},
    native_launch,
    realtime::{self, Status},
    scheduled_admission::PROFILE,
};
use crate::app::messenger::process_choices::{self, Recipient};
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
        "INSERT INTO public.process_node_attempts(id,node_run_id,number,status,prompt,input)
        VALUES($1,$2,1,'human_waiting',$3,$4)",
    )
    .bind(id)
    .bind(node)
    .bind(spec.prompt)
    .bind(Value::Object(spec.inputs))
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),context=context||$2
        WHERE id=$1").bind(node).bind(json!({"native_human":id,"human_user_id":spec.assigned_user_id,
            "human_title":spec.title,"human_question_text":spec.prompt})).execute(&mut *db).await?;
    sqlx::query(
        r#"UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,wait_refresh_at}','"infinity"'::jsonb),updated_at=clock_timestamp() WHERE id=$1"#,
    )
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
    let Some((run,snapshot,key,data)) = sqlx::query_as::<_,(Uuid,Value,String,Value)>(
        "SELECT r.id,r.launch_snapshot,n.node_key,r.data
         FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
         JOIN public.process_runs r ON r.id=n.run_id JOIN public.messenger_interactions i ON i.id=a.id
         WHERE a.id=$1 AND a.status='human_waiting' AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND n.context->'human_user_id'=to_jsonb($3::integer) AND r.launcher_agent_id=$2
          AND r.engine_code='galaris' AND r.deleted_at IS NULL AND r.status='running'
          AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'
          AND r.engine_metadata#>>'{native,execution_profile}'=$5 AND r.launch_snapshot->>'http_dispatch_runtime'='rust'
          AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
          AND i.status='PENDING' AND i.expires_at>clock_timestamp() AND i.kind='process_human_activity'
          AND i.agent_id=$2 AND i.user_id='user:'||$3::integer::text AND i.room_id=n.context#>>'{human_request_delivery,room_id}'
          AND i.metadata->'native_human'='true' AND i.metadata->'attempt_id'=to_jsonb(a.id)
          AND i.metadata->'assigned_user_id'=to_jsonb($3::integer) AND i.metadata->'run_id'=to_jsonb(r.id)
          AND i.metadata->'decision'=to_jsonb($4::boolean) AND i.free_text<>$4
          FOR UPDATE OF r,n,a,i")
        .bind(id).bind(agent).bind(user).bind(binary).bind(PROFILE).fetch_optional(&mut **tx).await? else{return Ok(false)};
    let valid = Plan::from_frozen(&snapshot["definition"]["graph"]).is_some_and(|p| {
        p.human_decision(&key, &data)
            .is_some_and(|h| h.assigned_user_id == user && h.binary == binary)
    });
    Ok(valid && native_launch::still_allowed(tx, run, &snapshot, true).await?)
}

pub(crate) async fn answer_decision(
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
    let row:Option<(Value,Value)>=sqlx::query_as("SELECT a.receipt,i.resolution
        FROM public.process_node_runs n JOIN public.process_node_attempts a ON a.node_run_id=n.id
        JOIN public.messenger_interactions i ON i.id=a.id AND i.status='RESOLVED'
        WHERE n.id=$1 AND n.status='waiting' AND n.context->'native_human'=to_jsonb(a.id)
          AND a.status='completed' AND a.finished_at IS NOT NULL AND a.receipt IS NOT NULL
          AND i.resolution IS NOT NULL AND i.kind='process_human_activity'
          AND i.metadata->'assigned_user_id'=to_jsonb($2::integer) AND i.metadata->'run_id'=to_jsonb(n.run_id)
          AND i.metadata->'attempt_id'=to_jsonb(a.id) AND i.metadata->'decision'=to_jsonb($3::boolean)
          FOR SHARE OF a,i")
        .bind(node).bind(spec.assigned_user_id).bind(spec.binary).fetch_optional(db).await?;
    Ok(row.and_then(|(result, resolution)| {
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

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::HUMAN.clock(Duration::from_secs(1));
    loop {
        tokio::select! {biased; _=shutdown.cancelled()=>return,_=timer.tick()=>{}}
        tokio::select! {biased; _=shutdown.cancelled()=>return,
          result=tokio::time::timeout(Duration::from_secs(60),batch(&pool,None))=>if !matches!(result,Ok(Ok(()))){
            timer.retry();
            tracing::warn!("Process human request batch interrupted");
          }
        }
        timer.deadline(sqlx::query_scalar(
            "SELECT min(CASE WHEN pg_input_is_valid(context->>'human_request_retry_at','timestamp with time zone')
                THEN (context->>'human_request_retry_at')::timestamptz ELSE now() END)
             FROM public.process_node_runs n JOIN public.process_runs r ON r.id=n.run_id
             WHERE n.status='waiting' AND n.context ? 'native_human' AND NOT n.context ? 'human_request_sent'
               AND r.status='running' AND r.deleted_at IS NULL
               AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'"
        ).fetch_one(&pool).await);
    }
}

pub(super) async fn batch(pool: &PgPool, only: Option<Uuid>) -> Result<(), sqlx::Error> {
    for close in [true, false] {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout='5s'")
            .execute(&mut *tx)
            .await?;
        for entry in delivery::claim(&mut tx, only, close).await? {
            let mut effect = tx.begin().await?;
            match entry.apply(&mut effect, close).await {
                Ok(true) => effect.commit().await?,
                outcome => {
                    effect.rollback().await?;
                    if outcome.is_err() {
                        tracing::warn!("Process human request deferred");
                    }
                    if !close {
                        sqlx::query("UPDATE public.process_node_runs SET context=context||jsonb_build_object(
                            'human_request_retry_at',clock_timestamp()+interval '1 minute') WHERE id=$1")
                            .bind(entry.node).execute(&mut *tx).await?;
                    }
                }
            }
        }
        tx.commit().await?;
    }
    Ok(())
}
