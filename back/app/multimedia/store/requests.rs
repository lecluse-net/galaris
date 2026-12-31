//! Public run projections, transactional admission and HTTP scope checks.
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::{RunError, Snapshot, Status};
use crate::{
    app::{inference::store::InferenceAuthority, multimedia::admission::Caller},
    core::{authorize, user::Actor, websocket},
};

#[derive(Serialize)]
pub(crate) struct ResultView {
    pub generation_id: Uuid,
    pub run_id: Uuid,
    #[serde(flatten)]
    pub snapshot: Snapshot,
}

#[derive(sqlx::FromRow)]
struct Projection {
    id: Uuid,
    status: String,
    output: Option<Value>,
    error: Option<Value>,
}

impl Projection {
    fn view(self) -> Result<ResultView, RunError> {
        Ok(ResultView {
            generation_id: self.id,
            run_id: self.id,
            snapshot: Snapshot {
                status: Status::parse(&self.status).ok_or(RunError::InvalidCheckpoint)?,
                output: self.output,
                error: self
                    .error
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| RunError::InvalidCheckpoint)?,
            },
        })
    }
}

pub(crate) async fn authorize_generation(
    db: &mut PgConnection, agent: i32, id: Uuid,
) -> Result<(), crate::app::inference::contracts::InferenceError> {
    use crate::app::inference::contracts::InferenceError;
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM multimedia_generations WHERE id=$1 AND agent_id=$2 FOR SHARE",
    ).bind(id).bind(agent).fetch_optional(db).await.map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    Ok(())
}

pub(in crate::app::multimedia) async fn read_in(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<ResultView, RunError> {
    sqlx::query_as::<_, Projection>(
        "SELECT id,status,output,error FROM multimedia_generations WHERE id=$1 AND agent_id=$2",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(db)
    .await?
    .ok_or(RunError::Unauthorized)?
    .view()
}

/// Read in a new statement after acquiring the lock so a concurrent commit
/// is visible before a second permit can be allocated.
pub(in crate::app::multimedia) async fn lock_invocation(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    key: &str,
) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("galaris.multimedia:{agent}:{key}"))
        .execute(&mut **tx)
        .await?;
    sqlx::query_as(
        "SELECT id,input->>'request_fingerprint' FROM multimedia_generations
         WHERE agent_id=$1 AND idempotency_key=$2",
    )
    .bind(agent)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await
}

pub(in crate::app::multimedia) async fn enqueue_in(
    tx: &mut Transaction<'_, Postgres>,
    caller: Caller<'_>,
    key: Option<String>,
    dispatch: Value,
    scope: InferenceAuthority,
) -> Result<ResultView, RunError> {
    let mut token = [0; 32];
    getrandom::fill(&mut token).map_err(|_| RunError::InvalidCheckpoint)?;
    // Older writers may bypass the invocation lock. Roll back the bound
    // permit on conflict and never publish a wakeup for the losing writer.
    let run = sqlx::query_as::<_, Projection>(
        "INSERT INTO multimedia_generations (id,agent_id,work_id,idempotency_key,input,dispatch,
             authority,callback_token,checkpoint,status,created_at,updated_at)
         VALUES($1,$2,$3,$4,$5::jsonb->'input',$5,$6,$7,$8,'queued',now(),now())
         ON CONFLICT(agent_id,idempotency_key) DO NOTHING
         RETURNING id,status,output,error",
    )
    .bind(Uuid::new_v4())
    .bind(caller.agent_id)
    .bind(caller.work_id)
    .bind(key)
    .bind(dispatch)
    .bind(serde_json::to_value(scope).map_err(|_| RunError::InvalidCheckpoint)?)
    .bind(hex::encode(token))
    .bind(super::initial_checkpoint())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::IdempotencyConflict)?
    .view()?;
    websocket::notify(tx, "multimedia.wake", None, Value::Null).await?;
    Ok(run)
}

pub(in crate::app::multimedia) async fn callback_matches(
    pool: &PgPool,
    run: Uuid,
    token: &str,
) -> Result<bool, sqlx::Error> {
    let saved: Option<String> =
        sqlx::query_scalar("SELECT callback_token FROM multimedia_generations WHERE id=$1")
            .bind(run)
            .fetch_optional(pool)
            .await?;
    let actual = Sha256::digest(token.as_bytes());
    let expected = Sha256::digest(saved.as_deref().unwrap_or("").as_bytes());
    Ok(bool::from(actual.ct_eq(&expected)) && saved.as_deref().is_some_and(|s| !s.is_empty()))
}

pub(in crate::app::multimedia) async fn managed_by(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    actor: &Actor,
) -> Result<bool, sqlx::Error> {
    let owner: Option<(Option<i32>,)> = sqlx::query_as(
        "SELECT a.user_id FROM multimedia_generations g JOIN agents a ON a.id=g.agent_id
         WHERE g.id=$1 FOR SHARE OF a",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((owner,)) = owner else {
        return Ok(false);
    };
    Ok(owner == Some(actor.user.id)
        || authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?)
}
