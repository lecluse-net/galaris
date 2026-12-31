//! Authorized execution readers keep a cursor. Only the journal owns the
//! control positions, immutable receipts and physical accounting they query.
use super::{PgConnection, Uuid, Value};
#[cfg(test)]
use super::StoreError;
#[cfg(test)]
use crate::app::inference::contracts::Usage;
#[cfg(test)]
use futures_util::stream::BoxStream;

#[cfg(test)]
pub(crate) use super::journal::physical_results;

pub(crate) async fn lock_intent(
    db: &mut PgConnection,
    key: Uuid,
) -> Result<Option<(String, Value)>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('execution:'||$1::uuid::text,0))")
        .bind(key)
        .execute(&mut *db)
        .await?;
    sqlx::query_as("SELECT fingerprint,receipt FROM llm_execution_receipts WHERE id=$1")
        .bind(key)
        .fetch_optional(db)
        .await
}

pub(crate) async fn record_intent(
    db: &mut PgConnection,
    key: Uuid,
    run: Uuid,
    hash: &str,
    response: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO llm_execution_receipts(id,inference_id,fingerprint,receipt) VALUES($1,$2,$3,$4)")
        .bind(key)
        .bind(run)
        .bind(hash)
        .bind(response)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
pub(crate) async fn owner(
    db: &mut PgConnection,
    run: Uuid,
) -> Result<Option<(String, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT coalesce(authority->>'source_kind','direct'),requester_user_id
         FROM llm_inferences WHERE id=$1 AND request ? 'run_file'
           AND coalesce(request#>>'{execution,origin}','') NOT IN ('api','internal')",
    )
    .bind(run)
    .fetch_optional(db)
    .await
}

/// A command may have committed while access was checked. Read the
/// matching state in a fresh statement after acquiring the owner lock.
#[cfg(test)]
pub(crate) async fn lock_current(
    db: &mut PgConnection,
    run: Uuid,
    write: bool,
) -> Result<Option<(Uuid, i32, Value, String, bool)>, sqlx::Error> {
    let lock = if write { "FOR UPDATE" } else { "FOR SHARE" };
    sqlx::query(sqlx::AssertSqlSafe(format!("SELECT id FROM llm_inferences WHERE id=$1 {lock}")))
        .bind(run)
        .fetch_one(&mut *db)
        .await?;
    sqlx::query_as(
        "SELECT a.id,i.revision,i.request,s.state,
            coalesce(i.authority->'manual_driver'='true'::jsonb,false)
       FROM llm_inferences i
       JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
       JOIN llm_execution_states s ON s.inference_id=i.id AND s.revision=i.revision
      WHERE i.id=$1",
    )
    .bind(run)
    .fetch_optional(db)
    .await
}

#[cfg(test)]
pub(crate) fn positions(
    db: &mut PgConnection,
    run: Uuid,
    attempt: Uuid,
    revision: i32,
) -> BoxStream<'_, Result<(Uuid, String, bool, bool), sqlx::Error>> {
    sqlx::query_as(
        "SELECT s.id,s.state,a.started_at IS NOT NULL,
                coalesce(s.revision=(a.result->>'control_revision')::int,false)
           FROM llm_execution_states s JOIN llm_inference_attempts a ON a.id=s.attempt_id
          WHERE s.inference_id=$1 AND s.attempt_id=$2 AND s.revision<=$3
          ORDER BY s.revision",
    )
    .bind(run)
    .bind(attempt)
    .bind(revision)
    .fetch(db)
}

#[cfg(test)]
pub(crate) async fn revision(
    db: &mut PgConnection,
    run: Uuid,
    advance_from: Option<i32>,
) -> Result<i32, StoreError> {
    if let Some(previous) = advance_from {
        let advanced = sqlx::query_scalar(
            "UPDATE llm_inferences SET revision=revision+1 WHERE id=$1 AND revision=$2 RETURNING revision",
        )
        .bind(run)
        .bind(previous)
        .fetch_optional(&mut *db)
        .await?;
        super::record_control(db, run).await?;
        if let Some(revision) = advanced {
            return Ok(revision);
        }
    }
    // A domain command can itself advance the revision.
    Ok(
        sqlx::query_scalar("SELECT revision FROM llm_inferences WHERE id=$1")
            .bind(run)
            .fetch_one(db)
            .await?,
    )
}

#[derive(sqlx::FromRow)]
#[cfg(test)]
pub(crate) struct State {
    pub(crate) id: Uuid,
    pub(crate) run: Uuid,
    pub(crate) attempt: Uuid,
    pub(crate) revision: i64,
    pub(crate) state: String,
    pub(crate) boundary: i64,
    pub(crate) evidence: Option<Value>,
    pub(crate) result: Option<Value>,
    pub(crate) started: bool,
    pub(crate) calls: Vec<Uuid>,
    pub(crate) expired: bool,
}

#[cfg(test)]
pub(crate) async fn states(
    db: &mut PgConnection,
    run: Uuid,
    base: i64,
    after: i64,
    include_calls: bool,
    visible: i64,
) -> Result<Vec<State>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id,s.inference_id AS run,s.attempt_id AS attempt,s.revision::bigint+$2 AS revision,
                s.state,s.boundary,s.evidence,
                CASE WHEN s.revision=(a.result->>'control_revision')::int THEN a.result END AS result,
                a.started_at IS NOT NULL AS started,coalesce(a.result->'stream_expired'='true'::jsonb,false) AS expired,
                CASE WHEN $4 AND s.revision=(a.result->>'control_revision')::int THEN
                  ARRAY(SELECT c.id FROM llm_calls c WHERE c.inference_attempt_id=a.id ORDER BY c.started_at,c.id)
                  ELSE ARRAY[]::uuid[] END AS calls
         FROM llm_execution_states s JOIN llm_inference_attempts a ON a.id=s.attempt_id
         WHERE s.inference_id=$1 AND s.revision::bigint+$2>$3 AND s.revision::bigint+$2<=$5
         ORDER BY s.revision",
    )
    .bind(run)
    .bind(base)
    .bind(after)
    .bind(include_calls)
    .bind(visible)
    .fetch_all(db)
    .await
}

/// The gateway bills Claude calls independently. Its first event proves
/// which attempt owns the invoice, including late updates.
#[cfg(test)]
pub(crate) async fn usage(
    db: &mut PgConnection,
    ids: &[Uuid],
    manual: &[Uuid],
) -> Result<Usage, StoreError> {
    let calls: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.id FROM llm_calls c
         JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
         WHERE a.inference_id=ANY($1)
         UNION ALL
         SELECT c.id FROM llm_inferences i
         JOIN llm_inference_attempts a ON a.inference_id=i.id
         JOIN llm_calls c ON c.agent_run_id=(i.request->>'run_id')::uuid
         JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
         WHERE i.id=ANY($2) AND c.inference_attempt_id IS NULL
           AND c.llm_id::text=i.request->>'llm_id' AND c.agent_id::text=i.request->>'agent_id'
           AND c.purpose=i.request->>'purpose'
           AND c.requester_user_id IS NOT DISTINCT FROM i.requester_user_id
           AND e.payload#>'{request,gateway_attempt}'=to_jsonb(a.id)
           AND e.payload#>'{producer,parent,attempt_id}'=to_jsonb(a.id)
           AND e.payload#>'{producer,parent,call_id}'=to_jsonb(c.agent_run_id)",
    )
    .bind(ids)
    .bind(manual)
    .fetch_all(&mut *db)
    .await?;
    let (_, usage) = super::usage_for_calls(db, &calls).await?;
    Ok(usage)
}
