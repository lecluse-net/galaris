use crate::app::process::persistence::mcp as statements;
use super::*;
use crate::app::{
    share::{Kind, Policy, UpdateError, directory},
};

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Value, CapabilityError> {
    let target = integer(&args["target_agent_id"])?;
    if target == agent {
        return Err(DENIED);
    }
    let code = args["process_code"].as_str().ok_or(INVALID)?;
    // Bind both the revision of the shared policy and the parent definition.
    sqlx::query_scalar(statements::SNAPSHOT_SELECT_DEFINITIONS_6)
        .bind(code).bind(agent).bind(target).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    manager: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, CapabilityError> {
    let target = integer(&before["recipient"])?;
    let owner = integer(&before["owner"])?;
    let lock = integer(&before["lock"])?;
    let id = integer(&before["id"])?;
    let share: Uuid = serde_json::from_value(before["share"].clone()).map_err(|_| DENIED)?;
    let policy = Policy::read(tx, share, "process")
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let directory = directory(tx).await.map_err(storage)?;
    let state = policy.state(&directory, Some((Kind::Agent, owner)), true, lock);
    let access = match args["access"].as_str() {
        Some("edit") => Some(true),
        Some("read") => Some(false),
        Some("none") => None,
        _ => return Err(INVALID),
    };
    policy
        .set_agent(tx, &state, target, access)
        .await
        .map_err(|error| match error {
            UpdateError::Database(cause) => database(cause),
            _ => DENIED,
        })?;
    if sqlx::query(statements::APPLY_UPDATE_DEFINITIONS_3)
        .bind(id).bind(manager).bind(owner).bind(lock).execute(&mut **tx).await.map_err(storage)?.rows_affected()!=1{return Err(DENIED)}
    Ok(
        json!({"process_code":args["process_code"],"agent_id":target,"can_write":access==Some(true),"revoked":access.is_none()}),
    )
}
