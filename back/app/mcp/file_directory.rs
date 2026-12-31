//! Both MCP transports reach this point after File Sharing admission. Keep
//! directory reads transactional so receipt verification sees the live view.
use crate::app::{
    file_share::{
        agent_directory, goal_directory, process_directory, resource_directory, skill_directory,
    },
    inference::contracts::InferenceError,
};
use serde_json::{Map, Value};
use sqlx::{Postgres, Transaction};

pub(super) fn handles(uri: &str) -> bool {
    uri.starts_with("galaris://agent/") || goal_directory::handles(uri) || requires_agent_scope(uri)
}

pub(super) fn requires_agent_scope(uri: &str) -> bool {
    resource_directory::handles(uri)
        || process_directory::handles(uri)
        || uri.starts_with("galaris://skill/")
}

pub(super) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
    turn: Option<uuid::Uuid>,
    references: &mut Option<Box<crate::app::file_share::directory_receipts::References>>,
) -> Result<Value, InferenceError> {
    let uri = args
        .get("uri")
        .and_then(Value::as_str)
        .ok_or(InferenceError::Forbidden)?;
    if goal_directory::handles(uri) {
        goal_directory::read_with_references(tx, agent, name, args, turn, references).await
    } else if process_directory::handles(uri) {
        Box::pin(process_directory::read_with_references(tx, agent, name, args, references)).await
    } else if uri.starts_with("galaris://skill/") {
        Box::pin(skill_directory::read(tx, agent, name, args)).await
    } else if resource_directory::handles(uri) {
        resource_directory::read_with_references(tx, agent, name, args, references).await
    } else if uri.starts_with("galaris://agent/") {
        agent_directory::read(tx, agent, name, args).await
    } else {
        Err(InferenceError::Forbidden)
    }
}

#[cfg(test)]
pub(crate) async fn seed_goal(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(uuid::Uuid, uuid::Uuid), sqlx::Error> {
    let goal = uuid::Uuid::new_v4();
    let cycle = uuid::Uuid::new_v4();
    let tracking =
        crate::app::document::create_goal_tracking_as(tx, None, goal, agent, "Synthetic objective")
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO public.goals(id,agent_id,title,description,tracking_document_id)
         VALUES ($1,$2,'Synthetic objective','<p>Inspect inventory</p>',$3)",
    )
    .bind(goal)
    .bind(agent)
    .bind(tracking)
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO public.goal_cycles(id,goal_id,sequence) VALUES ($1,$2,1)")
        .bind(cycle)
        .bind(goal)
        .execute(&mut **tx)
        .await?;
    Ok((goal, cycle))
}
