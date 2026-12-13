//! Text supervision uses an explicit allowlist. Execution leases, checkpoints,
//! serialized grants and credentials stay with the worker.
use crate::app::{harness::contracts::InferenceError as Error, llm, work};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn inspect_round(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
) -> Result<String, Error> {
    let body = export_round(db, owner, members, round).await?;
    let response = body.to_string();
    if response.len() > 1_000_000 {
        return Err(Error::Forbidden);
    }
    Ok(response)
}

pub(super) async fn export_round(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
) -> Result<Value, Error> {
    let (agent, mut body): (i32, Value) = sqlx::query_as(include_str!("inspection.sql"))
        .bind(round)
        .bind(owner)
        .bind(members)
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Forbidden)?;
    let calls = llm::inspection::round_calls(db, owner, agent, round).await?;
    let ids = calls
        .iter()
        .map(|call| serde_json::from_value::<Uuid>(call["id"].clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::Storage)?;
    let (timing, startup) = work::round_timings(db, round, agent, &ids)
        .await
        .map_err(|_| Error::Storage)?;
    body["execution_timing"] = timing;
    body["work_startup_timings"] = Value::Array(startup);
    body["llm_calls"] = Value::Array(calls);
    Ok(body)
}
