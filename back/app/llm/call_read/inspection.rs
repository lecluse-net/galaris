//! Use the supervision projection, including its private inference filter.
//! Delegation may only narrow the manager's supervision scope.
use super::*;
use crate::app::harness::contracts::InferenceError as Error;

/// Keep work dossiers on the same public projection, ownership predicates,
/// and private inference exclusions as Work supervision.
pub(crate) async fn work_evidence(
    db: &mut PgConnection,
    owner: Option<i32>,
    ids: &[Uuid],
) -> Result<Vec<CallRead>, sqlx::Error> {
    super::list(
        db,
        owner,
        super::Selection {
            work_ids: Some(ids.to_vec()),
            limit: Some(200),
            ..Default::default()
        },
    )
    .await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    date_debut: DateTime<Utc>,
    date_fin: DateTime<Utc>,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn default_limit() -> i64 {
    20
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    llm_call_id: String,
}

const LIST: &str = concat!(
    include_str!("../call_visibility.sql"),
    "
    SELECT c.id FROM supervisable_calls s JOIN public.llm_calls c USING(id)
    JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
    WHERE ($3::integer[] IS NULL OR a.id=ANY($3)) AND c.status <> 'running'
    AND c.started_at BETWEEN $4 AND $5 AND ($7::uuid[] IS NULL OR c.id=ANY($7))
    ORDER BY c.started_at DESC,c.id DESC LIMIT $6
    FOR SHARE OF c,a"
);
const DETAIL:&str=concat!(include_str!("../call_visibility.sql"),",
    candidates AS MATERIALIZED (
      SELECT c.id FROM supervisable_calls s JOIN public.llm_calls c USING(id)
      JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
      WHERE ($3::integer[] IS NULL OR a.id=ANY($3)) AND c.status <> 'running'
      AND c.id::text LIKE $4 LIMIT 2 FOR SHARE OF c,a
    ),visible AS (
      SELECT c.id FROM candidates JOIN public.llm_calls c USING(id)
      WHERE (SELECT count(*) FROM candidates)=1 AND octet_length(to_jsonb(c)::text)<=1048576
    ), body AS (",include_str!("../physical_call_projection.sql"),")
    SELECT body.*,
      jsonb_build_object('id',a.id,'first_name',a.first_name,'last_name',a.last_name,
          'code',a.code,'job_title',a.job_title) AS agent,
      CASE WHEN w.id IS NOT NULL THEN jsonb_build_object('id',w.id,'label',w.label,
          'objective',w.objective,'status',w.status,'resource_uri','galaris://work/'||w.id) END AS work,
      CASE WHEN m.id IS NOT NULL THEN jsonb_build_object('id',m.id,'code',m.code,'llm_name',m.llm_name,
          'label',m.label,'resource_type',m.resource_type,'primary_capability',m.primary_capability,
          'service_capabilities',m.service_capabilities,'context_length',m.context_length) END AS llm,
      CASE WHEN p.id IS NOT NULL THEN jsonb_build_object('id',p.id,'process_id',p.process_id,
          'work_id',p.work_id,'engine_code',p.engine_code,'engine_run_id',p.engine_run_id,
          'status',p.status,'started_at',p.started_at,'finished_at',p.finished_at) END AS process_run
    FROM body JOIN public.agents a ON a.id=body.agent_id
    LEFT JOIN public.work w ON w.id=body.work_id AND w.deleted_at IS NULL
    LEFT JOIN public.llms m ON m.id=body.llm_id
    LEFT JOIN public.process_runs p ON p.id=body.process_run_id AND p.deleted_at IS NULL");

#[derive(FromRow)]
struct Trace {
    #[sqlx(flatten)]
    raw: RawCall,
    agent: Value,
    work: Option<Value>,
    llm: Option<Value>,
    process_run: Option<Value>,
}

async fn list_ids(
    db: &mut PgConnection, owner: Option<i32>, members: Option<Vec<i32>>,
    args: Value, observed: Option<Vec<Uuid>>,
) -> Result<Vec<Uuid>, Error> {
    let invalid = || Error::InvalidRequest("Invalid inspection arguments.");
    let w: Window = serde_json::from_value(args).map_err(|_| invalid())?;
    if w.date_debut > w.date_fin || !(1..=100).contains(&w.limit) {
        return Err(invalid());
    }
    let ids = sqlx::query_scalar::<_, Uuid>(LIST)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(members)
        .bind(w.date_debut)
        .bind(w.date_fin)
        .bind(w.limit)
        .bind(observed)
        .fetch_all(db)
        .await
        .map_err(|_| Error::Storage)?;
    Ok(ids)
}

// New calls may have displaced the sealed page. Every observed ID must
// still be visible in the original window and in the original order.
pub(crate) async fn verify_list(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<Vec<i32>>,
    args: Value,
    result: &Value,
) -> Result<(), Error> {
    let ids: Vec<Uuid> = serde_json::from_str(result.as_str().ok_or(Error::Forbidden)?)
        .map_err(|_| Error::Forbidden)?;
    if ids.len() > 100 || json!(ids).to_string() != *result {
        return Err(Error::Forbidden);
    }
    let visible = list_ids(db, owner, members, args, Some(ids.clone())).await?;
    (visible == ids).then_some(()).ok_or(Error::Forbidden)
}

/// Pin the originally selected row. A UUID prefix can subsequently
/// acquire other matches without changing access to this call.
pub(crate) async fn verify_detail(
    db: &mut PgConnection, owner: Option<i32>, members: Option<&[i32]>, args: Value, result: &Value,
) -> Result<(), Error> {
    let prefix = selection_prefix(args)?;
    let body: Value = serde_json::from_str(result.as_str().ok_or(Error::Forbidden)?)
        .map_err(|_| Error::Forbidden)?;
    let id: Uuid = serde_json::from_value(body["id"].clone()).map_err(|_| Error::Forbidden)?;
    if !id.to_string().starts_with(&prefix) {
        return Err(Error::Forbidden);
    }
    sqlx::query_scalar::<_, Uuid>(concat!(include_str!("../call_visibility.sql"),
        " SELECT c.id FROM supervisable_calls s JOIN public.llm_calls c USING(id)
          JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
          WHERE ($3::integer[] IS NULL OR a.id=ANY($3)) AND c.status <> 'running' AND c.id=$4
          FOR SHARE OF c,a"
    )).bind(owner).bind(PRIVATE_REQUEST_FIELD).bind(members).bind(id)
        .fetch_optional(db).await.map_err(|_| Error::Storage)?.ok_or(Error::Forbidden)?;
    Ok(())
}

fn selection_prefix(args: Value) -> Result<String, Error> {
    let invalid = || Error::InvalidRequest("Invalid inspection arguments.");
    let input: Selection = serde_json::from_value(args).map_err(|_| invalid())?;
    let raw = input.llm_call_id.trim();
    match Uuid::parse_str(raw) {
        Ok(id) => Ok(id.to_string()),
        Err(_) if (8..36).contains(&raw.len())
            && raw.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') => Ok(raw.to_ascii_lowercase()),
        _ => Err(invalid()),
    }
}

pub(crate) async fn inspect(
    db: &mut PgConnection,
    owner: Option<i32>,
    members: Option<Vec<i32>>,
    list: bool,
    args: Value,
) -> Result<String, Error> {
    if list {
        let ids = list_ids(db, owner, members, args, None).await?;
        return Ok(json!(ids).to_string());
    }
    let prefix = selection_prefix(args)?;
    let trace = sqlx::query_as::<_, Trace>(DETAIL)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(members)
        .bind(format!("{prefix}%"))
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::Forbidden)?;
    let detail = super::super::store::hydrate_trace(db, trace.raw.call.id)
        .await
        .map_err(|_| Error::Storage)?;
    let mut body = json!(trace.raw.detail(detail));
    if let Some(id) = body["work_id"].as_str() {
        body["work_uri"] = json!(format!("galaris://work/{id}"));
    }
    body["agent"] = trace.agent.clone();
    body["owner"] = trace.agent;
    body["work"] = json!(trace.work);
    body["llm"] = json!(trace.llm);
    body["process_run"] = json!(trace.process_run);
    let text = body.to_string();
    if text.len() > 1048576 {
        return Err(Error::Forbidden);
    }
    Ok(text)
}

/// Recheck the exact calls included in a text or voice receipt, including
/// the private inference filter, without projecting their payloads again.
pub(crate) async fn authorize_round_calls(
    db: &mut PgConnection,
    owner: Option<i32>,
    agent: i32,
    round: Uuid,
    session: Option<Uuid>,
    ids: &[Uuid],
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    const TEXT: &str = concat!(
        include_str!("../call_visibility.sql"),
        include_str!("round_scope.sql"),
        " SELECT c.id FROM visible v JOIN public.llm_calls c USING(id)
          WHERE c.id=ANY($5) ORDER BY c.id FOR SHARE OF c",
    );
    const VOICE: &str = concat!(
        include_str!("../voice_turn_calls.sql"),
        " SELECT c.id FROM visible v JOIN public.llm_calls c USING(id)
          WHERE c.id=ANY($5) ORDER BY c.id FOR SHARE OF c",
    );
    let query = if let Some(session) = session {
        sqlx::query_scalar::<_, Uuid>(VOICE)
            .bind(vec![round]).bind(PRIVATE_REQUEST_FIELD).bind(session)
    } else {
        sqlx::query_scalar::<_, Uuid>(TEXT)
            .bind(owner).bind(PRIVATE_REQUEST_FIELD).bind(round)
    };
    let visible = query.bind(agent).bind(ids)
        .fetch_all(db).await.map_err(|_| Error::Storage)?;
    (visible.len() == ids.len()).then_some(()).ok_or(Error::Forbidden)
}

/// Resolve exact text-round lineage before returning any physical trace.
pub(crate) async fn round_calls(
    db: &mut sqlx::PgConnection,
    owner: Option<i32>,
    agent: i32,
    round: Uuid,
) -> Result<Vec<Value>, Error> {
    use futures_util::TryStreamExt;
    const SQL: &str = concat!(
        include_str!("../call_visibility.sql"),
        include_str!("round_scope.sql"),
        include_str!("../physical_call_projection.sql"),
        " ORDER BY c.started_at,c.id",
    );
    let mut calls = sqlx::query_as::<_, super::RawCall>(SQL)
        .bind(owner)
        .bind(super::PRIVATE_REQUEST_FIELD)
        .bind(round)
        .bind(agent)
        .fetch(&mut *db);
    // Bound the SQL rows before loading file content, then enforce the
    // export limit again on the same projection used by supervision.
    const EXPORT_LIMIT: usize = 1_000_000;
    let mut rows = Vec::new();
    let mut bytes = 0;
    while let Some(row) = calls.try_next().await.map_err(|_| Error::Storage)? {
        bytes += serde_json::to_vec(&row.call).map_err(|_| Error::Storage)?.len();
        if bytes > EXPORT_LIMIT {
            return Err(Error::Forbidden);
        }
        rows.push(row);
    }
    drop(calls);
    let mut output = vec![];
    let mut size = 0;
    for call in RawCall::page(db, rows).await.map_err(|_| Error::Storage)? {
        let body = json!(call);
        size += body.to_string().len();
        if size > EXPORT_LIMIT {
            return Err(Error::Forbidden);
        }
        output.push(body);
    }
    Ok(output)
}
