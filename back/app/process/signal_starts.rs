//! Consume addressed BPMN starts. The delivery, launch and receipt commit as
//! one transaction. Profiles without native execution support stay pending.
use super::{
    definition_owner::manages_agent,
    run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG},
    scheduled_admission::{self, Definition, Error},
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) mod projection;
#[cfg(all(test, galaris_server))]
#[path = "tests/signal_starts/mod.rs"]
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

pub async fn serve(pool: PgPool, shutdown: CancellationToken) {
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
            result=batch(&pool,&mut cursor)=>{
                if cursor.is_some() { timer.retry(); }
                if result.is_err() {timer.retry(); tracing::warn!("Process Signal Start scan awaits retry");}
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
    if !row.reference.is_object()
        || !row.reference["namespace"]
            .as_str()
            .is_some_and(|ns| !ns.is_empty())
        || !row.reference["id"]
            .as_str()
            .is_some_and(|key| super::run_events::identifier(key, true))
    {
        return Err(Error::Unsupported);
    }
    let mut event = json!({"event_id":row.id,"signal_ref":row.reference});
    if let Some(payload) = &row.payload {
        event["payload"] = payload.clone();
    }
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
    if crate::core::user::lock_active(&mut tx, user).await?.is_none() {
        return Ok(None);
    }
    let (global, admin) = super::run_access::lock_management(&mut tx, user, None).await?;
    if !manages_agent(&mut tx, agent, user, global).await? {
        return Ok(None);
    }
    let engines = crate::app::process::capabilities::engines::catalogue(&mut tx, true).await?;
    let sql=format!("{PRINCIPALS} SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,$6::jsonb->d.service_id::text->>'code' AS engine
         FROM public.process_definitions d  {SHARE_CONFIG}
         WHERE $6::jsonb ? d.service_id::text AND d.id=$1 AND d.code IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived AND {NATIVE_ACL} FOR SHARE OF d");
    let row = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(target)
        .bind(user)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin).bind(engines)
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
    let mut origin = json!({"event_dispatch_runtime":"rust"});
    origin[field] = event.clone();
    if let Some(route) = route {
        if route["target_requires_participant"] == true {
            origin["bpmn_participant"] = route["target_pool"].clone();
        }
        origin["start_message_route"] = route;
    }
    let selection = match projection::select(xml, Some(start), &origin) {
        Ok(selected) => selected,
        Err(Error::Unavailable) => return Ok(None),
        Err(error) => return Err(error),
    };
    let graph = selection.graph().ok_or(Error::Unsupported)?;
    let sources = sqlx::query_scalar::<_,Option<Value>>(
        "SELECT bpmn_sources FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2",
    ).bind(target).bind(def.revision).fetch_optional(&mut *db).await?.flatten();
    super::collaborations::validate_xml(xml, sources.as_ref())
        .await
        .map_err(|_| Error::Unsupported)?;
    if !origin["bpmn_participant"].is_null() {
        super::collaborations::check_participant(
            xml,
            sources.as_ref(),
            &origin["bpmn_participant"],
        )
        .map_err(|_| Error::Unavailable)?;
    }
    let plan =
        scheduled_admission::scheduled_plan(db, agent, requester, &graph, &mut origin).await?;
    let input = plan
        .input(&selection.supplied)
        .map_err(|_| Error::Unsupported)?;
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
