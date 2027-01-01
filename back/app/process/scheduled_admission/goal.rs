//! Goal's cycle identity is the only replay key. Stage in the scheduler transaction.
use crate::app::process::persistence::scheduled_admission as statements;
use super::{Definition, Error, enqueue, event, visible_definition};
use crate::app::process::{external_admission, realtime};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

pub async fn admit_goal(
    db: &mut PgConnection,
    agent: i32,
    definition: i32,
    cycle: Uuid,
    requester: Option<i32>,
) -> Result<(Uuid, String), Error> {
    let key = format!("goal-cycle:{cycle}");
    sqlx::query(statements::ADMIT_GOAL_SELECT)
        .bind(format!("galaris-process-admit:{agent}:{definition}"))
        .execute(&mut *db)
        .await?;
    let row = visible_definition(db, agent, definition, false)
        .await?
        .ok_or(Error::Unavailable)?;
    let engine = row.engine.clone();
    if let Some((id,bound)) = sqlx::query_as::<_,(Uuid,bool)>(
        statements::ADMIT_GOAL_SELECT_RUNS,
    ).bind(agent).bind(definition).bind(&key).bind(&engine).bind(requester)
        .fetch_optional(&mut *db).await? {
        return bound.then_some((id,engine)).ok_or(Error::Unavailable);
    }
    let id = match engine.as_str() {
        "galaris" => {
            let xml = row.xml.as_deref().ok_or(Error::Unsupported)?;
            let graph =
                crate::app::process::signal_starts::projection::select(xml, None, &Value::Null)?
                    .graph()
                    .ok_or(Error::Unsupported)?;
            let mut origin = json!({"scheduled_definition_id":definition,"goal_cycle":true,
                "calendar_dispatch_runtime":"rust","goal_requester":requester});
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
            if let Some(user) = requester {
                sqlx::query(statements::ADMIT_GOAL_UPDATE_RUNS)
                    .bind(id)
                    .bind(user)
                    .execute(&mut *db)
                    .await?;
            }
            id
        }
        "n8n" => {
            external(
                db,
                agent,
                definition,
                row,
                &key,
                requester,
                json!({"goal_cycle":true,"goal_dispatch_runtime":"rust"}),
            )
            .await?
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
        "service_code":"n8n","input":{},"files":[],
        "scheduled_definition_id":definition,
        "external_dispatch_runtime":"rust","external_dispatch_role_id":null,"external_dispatch_work_id":null});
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
        json!({"service_code":"n8n"}),
    )
    .await?;
    realtime::created(db, id).await?;
    Ok(id)
}
