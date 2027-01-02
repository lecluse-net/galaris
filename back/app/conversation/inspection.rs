//! Round supervision uses an explicit allowlist. Execution leases, checkpoints,
//! serialized grants and credentials stay with the worker.
use crate::app::{inference::contracts::InferenceError as Error, inference, conversation::execution_port::work};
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
    Ok(body.to_string())
}

pub(super) async fn export_round(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
) -> Result<Value, Error> {
    export_medium(db, owner, members, round, false).await
}

pub(super) async fn export_medium(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<&[i32]>,
    round: Uuid,
    voice: bool,
) -> Result<Value, Error> {
    let (agent, mut body): (i32, Value) = sqlx::query_as(include_str!("inspection.sql"))
        .bind(round)
        .bind(owner)
        .bind(members)
        .bind(voice)
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Forbidden)?;
    if !voice {
        super::execution::projection::hydrate(db, round, &mut body["round"]["execution_result"])
            .await
            .map_err(|_| Error::Storage)?;
    }
    let calls = if voice {
        use futures_util::{TryStreamExt, pin_mut};
        let session = serde_json::from_value(body["round"]["voice_session_id"].clone())
            .map_err(|_| Error::Storage)?;
        let stream = inference::voice_turn_calls(db, round, session, agent);
        pin_mut!(stream);
        let mut calls = Vec::new();
        while let Some(call) = stream.try_next().await.map_err(|_| Error::Storage)? {
            let value = serde_json::to_value(call).map_err(|_| Error::Storage)?;
            calls.push(value);
        }
        calls
    } else {
        inference::inspection::round_calls(db, owner, agent, round).await?
    };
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
