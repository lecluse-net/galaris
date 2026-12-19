//! Consume addressed BPMN starts. The delivery, launch and receipt commit as
//! one transaction. Profiles without native execution support stay pending.
use super::{
    definition_owner::manages_agent,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
    scheduled_admission::{self, Definition, Error},
};
use crate::core::authorize;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod projection;
#[cfg(test)]
pub(super) mod tests;

type Cursor = (DateTime<Utc>, i32, Uuid);

#[derive(sqlx::FromRow)]
struct Delivery {
    id: Uuid,
    source_occurrence_id: Uuid,
    target_process_id: i32,
    target_node_key: String,
    reference: Value,
    payload: Option<Value>,
    emitted_at: DateTime<Utc>,
    emission_index: i32,
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::DELIVERY.clock(Duration::from_secs(1));
    let mut cursor = None;
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=timer.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=tokio::time::timeout(Duration::from_secs(60),batch(&pool,&mut cursor))=>{
                if cursor.is_some() { timer.retry(); }
                if !matches!(result,Ok(Ok(_))) {timer.retry(); tracing::warn!("Process Signal Start scan awaits retry");}
            }
        }
    }
}

async fn batch(pool: &PgPool, cursor: &mut Option<Cursor>) -> Result<usize, sqlx::Error> {
    let mut accepted = 0;
    for _ in 0..16 {
        let mut tx = pool.begin().await?;
        let Some(row)=sqlx::query_as::<_,Delivery>(
            "SELECT id,source_occurrence_id,target_process_id,target_node_key,reference,payload,emitted_at,emission_index
             FROM public.process_signal_start_deliveries WHERE settled_at IS NULL
             AND ($1::timestamptz IS NULL OR (emitted_at,emission_index,id)>($1,$2,$3))
             ORDER BY emitted_at,emission_index,id LIMIT 1 FOR UPDATE SKIP LOCKED"
        ).bind(cursor.map(|c|c.0)).bind(cursor.map(|c|c.1)).bind(cursor.map(|c|c.2)).fetch_optional(&mut *tx).await?
        else{*cursor=None;break};
        *cursor = Some((row.emitted_at, row.emission_index, row.id));
        let target = match start(&mut tx, &row).await {
            Ok(run) => run,
            Err(Error::Unavailable) => None,
            Err(Error::Storage(e)) => return Err(e),
            Err(Error::Unsupported) => {
                tx.rollback().await?;
                continue;
            }
        };
        sqlx::query("UPDATE public.process_signal_start_deliveries SET settled_at=clock_timestamp(),target_run_id=$2 WHERE id=$1")
            .bind(row.id).bind(target).execute(&mut *tx).await?;
        tx.commit().await?;
        accepted += usize::from(target.is_some());
    }
    Ok(accepted)
}

async fn start(db: &mut PgConnection, row: &Delivery) -> Result<Option<Uuid>, Error> {
    let Some((source,agent,requester))=sqlx::query_as::<_,(i32,i32,Option<i32>)>(
        "SELECT r.process_id,r.launcher_agent_id,r.requester_user_id FROM public.process_node_runs n
         JOIN public.process_runs r ON r.id=n.run_id WHERE n.id=$1 AND r.deleted_at IS NULL
         AND r.engine_code='galaris' FOR SHARE OF r"
    ).bind(row.source_occurrence_id).fetch_optional(&mut *db).await? else{return Ok(None)};
    let target = row.target_process_id;
    let definitions = sqlx::query_as::<_, (i32, Option<i32>, Option<i32>)>(
        "SELECT id,owner_user_id,agent_id FROM public.process_definitions
         WHERE id IN ($1,$2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
    )
    .bind(source)
    .bind(target)
    .fetch_all(&mut *db)
    .await?;
    let owner = |id| definitions.iter().find(|d| d.0 == id).map(|d| (d.1, d.2));
    if matches!(owner(source), None | Some((None, None))) || owner(source) != owner(target) {
        return Ok(None);
    }
    if row.payload.is_some()
        || !row.reference.as_object().is_some_and(|obj| obj.len() == 2)
        || !row.reference["namespace"]
            .as_str()
            .is_some_and(|ns| (1..=2048).contains(&ns.chars().count()))
        || !row.reference["id"]
            .as_str()
            .is_some_and(|key| super::run_events::identifier(key, true))
    {
        return Err(Error::Unsupported);
    }
    let event = json!({"event_id":row.id,"signal_ref":row.reference});
    admit(
        db,
        agent,
        requester,
        target,
        &row.target_node_key,
        &format!("bpmn-signal:{}", row.id),
        event,
        None,
    )
    .await
}

async fn definition(
    db: &mut PgConnection,
    agent: i32,
    requester: Option<i32>,
    target: i32,
) -> Result<Option<Definition>, sqlx::Error> {
    let Some(user) = requester else {
        let visible = scheduled_admission::visible_definition(db, agent, target, false).await?;
        if visible.is_some()
            && sqlx::query_scalar::<_, bool>(
                "SELECT code IS NOT NULL FROM public.process_definitions WHERE id=$1",
            )
            .bind(target)
            .fetch_one(db)
            .await?
        {
            return Ok(visible);
        }
        return Ok(None);
    };
    let mut tx = db.begin().await?;
    if sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
    )
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return Ok(None);
    }
    let global = authorize::lock_any(&mut tx, user, None, &["AGENT_MANAGE_ALL"]).await?;
    if !manages_agent(&mut tx, agent, user, global).await? {
        return Ok(None);
    }
    let admin = authorize::lock_any(&mut tx, user, None, &["PROCESS_ADMIN"]).await?;
    let sql=format!("{PRINCIPALS} SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,s.code AS engine
         FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id {SHARE_CONFIG}
         WHERE d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived AND {NATIVE_ACL} FOR SHARE OF d,s");
    let row = sqlx::query_as(&sql)
        .bind(target)
        .bind(user)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

pub(super) async fn still_allowed(db: &mut PgConnection, run: Uuid) -> Result<bool, sqlx::Error> {
    let (agent,user,target,workflow)=sqlx::query_as::<_,(i32,Option<i32>,i32,String)>(
        "SELECT launcher_agent_id,requester_user_id,process_id,launch_snapshot->>'workflow_id' FROM public.process_runs WHERE id=$1"
    ).bind(run).fetch_one(&mut *db).await?;
    Ok(definition(db, agent, user, target)
        .await?
        .is_some_and(|d| d.engine == "galaris" && d.workflow == workflow))
}

pub(super) async fn admit(
    db: &mut PgConnection,
    agent: i32,
    requester: Option<i32>,
    target: i32,
    start: &str,
    key: &str,
    event: Value,
    route: Option<Value>,
) -> Result<Option<Uuid>, Error> {
    let Some(def) = definition(db, agent, requester, target).await? else {
        return Ok(None);
    };
    if def.engine != "galaris" {
        return Ok(None);
    }
    let signal = event["signal_ref"].is_object();
    let (field, kind) = if signal {
        ("start_signal", "run.signal.started")
    } else {
        ("start_message", "run.message.started")
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris-process-admit:{agent}:{target}"))
        .execute(&mut *db)
        .await?;
    if let Some((id,snapshot,user,deleted))=sqlx::query_as::<_,(Uuid,Value,Option<i32>,bool)>(
        "SELECT id,launch_snapshot,requester_user_id,deleted_at IS NOT NULL FROM public.process_runs
         WHERE launcher_agent_id=$1 AND process_id=$2 AND idempotency_key=$3 FOR SHARE"
    ).bind(agent).bind(target).bind(key).fetch_optional(&mut *db).await? {
        return Ok((!deleted && requester==user && snapshot["start_event_id"]==start && snapshot[field]==event &&
            snapshot["start_message_route"]==route.unwrap_or(Value::Null)).then_some(id));
    }
    let xml = def.xml.as_deref().ok_or(Error::Unavailable)?;
    let (plan, graph) = match projection::compile(xml, start, &event) {
        Ok(pair) => pair,
        Err(Error::Unavailable) => return Ok(None),
        Err(error) => return Err(error),
    };
    super::collaborations::validate_xml(xml, None)
        .await
        .map_err(|_| Error::Unsupported)?;
    let input = plan
        .input(&Default::default())
        .map_err(|_| Error::Unsupported)?;
    let mut origin = json!({"event_dispatch_runtime":"rust"});
    origin[field] = event.clone();
    if let Some(route) = route {
        origin["start_message_route"] = route;
    }
    let run = scheduled_admission::enqueue(
        db,
        agent,
        target,
        def,
        plan,
        graph,
        input,
        Some(key),
        origin,
        None,
        None,
    )
    .await?;
    if let Some(user) = requester {
        sqlx::query("UPDATE public.process_runs SET requester_user_id=$2 WHERE id=$1")
            .bind(run)
            .bind(user)
            .execute(&mut *db)
            .await?;
    }
    scheduled_admission::event(
        db,
        run,
        "run:event:started",
        "native",
        kind,
        json!({"event":event}),
    )
    .await?;
    Ok(Some(run))
}
