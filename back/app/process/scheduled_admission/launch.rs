//! Admit a requested workflow inside the event producer’s transaction.
use crate::app::process::persistence::scheduled_admission as statements;
use super::{Definition, Error, enqueue, event, visible_definition};
use crate::app::process::{external_admission, realtime};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

pub struct Launch {
    pub agent: i32,
    pub definition: i32,
    pub key: String,
    pub requester: Option<i32>,
    pub automatic: bool,
}

pub async fn admit(db: &mut PgConnection, launch: Launch) -> Result<(Uuid, String), Error> {
    let Launch { agent, definition, key, requester, automatic } = launch;
    sqlx::query(statements::LOCK_REQUEST)
        .bind(format!("galaris-process-admit:{agent}:{definition}"))
        .execute(&mut *db)
        .await?;
    let row = visible_definition(db, agent, definition, automatic)
        .await?
        .ok_or(Error::Unavailable)?;
    let engine = row.engine.clone();
    if let Some((id,bound)) = sqlx::query_as::<_,(Uuid,bool)>(
        statements::REPLAY_REQUEST,
    ).bind(agent).bind(definition).bind(&key).bind(&engine).bind(requester).bind(automatic)
        .fetch_optional(&mut *db).await? {
        return bound.then_some((id,engine)).ok_or(Error::Unavailable);
    }
    let mut origin = json!({
        "access":"assignment", "scheduled_definition_id":definition,
        "assignment_user":requester, "automatic_start":automatic, "request_key":key,
    });
    let id = match engine.as_str() {
        "galaris" => {
            let xml = row.xml.as_deref().ok_or(Error::Unsupported)?;
            let graph =
                crate::app::process::signal_starts::projection::select(xml, None, &Value::Null)?
                    .graph()
                    .ok_or(Error::Unsupported)?;
            let plan = super::scheduled_plan(db, agent, requester, &graph, &mut origin).await?;
            let input = plan.input(&Map::new()).map_err(|_| Error::Unavailable)?;
            let id = enqueue(
                db,
                agent,
                definition,
                row,
                plan,
                graph,
                input,
                Some(&key),
                origin,
                None,
                None,
            )
            .await?;
            id
        }
        code if code == crate::app::process::capabilities::external::service_code() => {
            external(db, agent, definition, row, &key, requester, origin).await?
        }
        _ => return Err(Error::Unsupported),
    };
    Ok((id, engine))
}

pub(super) async fn external(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    row: Definition,
    key: &str,
    requester: Option<i32>,
    origin: Value,
) -> Result<Uuid, Error> {
    if !external_admission::eligible(db, agent, &row.workflow)
        .await?
        .is_some_and(|(id, _)| id == definition)
    {
        return Err(Error::Unavailable);
    }
    let id = Uuid::new_v4();
    let mut snapshot = json!({"version":1,"workflow_id":row.workflow,"process_label":row.label,
        "service_code":row.engine,"input":{},"files":[],
        "scheduled_definition_id":definition,
        "external_dispatch_role_id":null,"external_dispatch_work_id":null});
    snapshot
        .as_object_mut()
        .ok_or(Error::Unavailable)?
        .extend(origin.as_object().cloned().ok_or(Error::Unsupported)?);
    sqlx::query(
        statements::EXTERNAL_INSERT_RUNS,
    )
    .bind(id)
    .bind(definition)
    .bind(agent)
    .bind(requester)
    .bind(format!("proc-{}", id.simple()))
    .bind(format!(
        "{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    ))
    .bind(snapshot)
    .bind(key)
    .bind(&row.engine)
    .execute(&mut *db)
    .await?;
    sqlx::query(statements::EXTERNAL_INSERT_START_JOBS)
        .bind(id)
        .execute(&mut *db)
        .await?;
    event(
        db,
        id,
        "run:created",
        "galaris",
        "run.created",
        json!({"workflow_id":row.workflow}),
    )
    .await?;
    event(
        db,
        id,
        "engine:start:requested",
        "galaris",
        "engine.start.requested",
        json!({"service_code":row.engine}),
    )
    .await?;
    realtime::created(db, id).await?;
    Ok(id)
}
