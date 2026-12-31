//! Work inspection for the authenticated executor. Receipt replay
//! rechecks visibility without requiring the observed progress to stand still.
use super::*;
mod diagnostics;
use crate::app::orchestration::work::{native_read, project};

pub(super) struct Row {
    id: Uuid,
    owner: i32,
    pub(super) payload: Value,
}

/// Resolve only within the caller's directory. Two matches prove ambiguity,
/// so no prefix can quietly choose one of several visible targets.
pub(super) async fn resolve_id(
    db: &mut Tx<'_>,
    agent: i32,
    input: &str,
) -> Result<Uuid, InferenceError> {
    let unavailable = InferenceError::InvalidRequest("Work unavailable or ambiguous");
    let input = input.trim();
    let raw = input.strip_prefix("galaris://work/").unwrap_or(input);
    if let Ok(id) = Uuid::parse_str(raw) {
        return Ok(id);
    }
    if raw.is_empty() || !raw.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(unavailable);
    }
    let scope = project::agent_access(db, agent)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT w.id FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.deleted_at IS NULL AND (w.agent_id=$2 OR w.requester_agent_id=$2
           OR $3='all' OR ($3='team' AND EXISTS(
               SELECT FROM public.agent_team_peers m WHERE m.agent_id=$2 AND m.peer_id=w.agent_id)))
           AND (starts_with(w.id::text,$1) OR starts_with(replace(w.id::text,'-',''),$1))
         LIMIT 2"
    ).bind(raw.to_ascii_lowercase()).bind(agent).bind(scope)
        .fetch_all(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    match ids.as_slice() {
        [id] => Ok(*id),
        _ => Err(unavailable),
    }
}

pub(super) async fn visible(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    uri: &str,
) -> Result<Row, InferenceError> {
    let active = authorize_work(db, claim).await?;
    if active.lease_token != lease || active.lease_until <= chrono::Utc::now() || active.text_only {
        return Err(InferenceError::Forbidden);
    }
    let id = resolve_id(db, claim.agent_id, uri).await?;
    if active
        .leaf
        .is_some_and(|leaf| !leaf.tracked || id != claim.work_id)
    {
        return Err(InferenceError::InvalidRequest("Work unavailable"));
    }
    visible_for_agent(db, claim.agent_id, id).await
}

pub(super) async fn visible_for_agent(
    db: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
) -> Result<Row, InferenceError> {
    let scope = project::agent_access(db, agent)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let (owner,payload):(i32,Value)=sqlx::query_as(
        "SELECT a.user_id,jsonb_build_object(
            'id',w.id,'resource_uri',$4::text,'label',w.label,'agent_id',w.agent_id,
            'agent',jsonb_build_object('id',a.id,'first_name',a.first_name,'last_name',a.last_name,
                'code',a.code,'job_title',a.job_title),
            'requester_agent',(SELECT jsonb_build_object('id',r.id,'first_name',r.first_name,'last_name',r.last_name,
                'code',r.code,'job_title',r.job_title) FROM public.agents r
                WHERE r.id=w.requester_agent_id AND r.deleted_at IS NULL FOR SHARE),
            'requester_agent_id',w.requester_agent_id,'ai',w.ai,'status',w.status,'paused',w.paused,
            'objectives',w.objective,'objectives_chars',coalesce(length(w.objective),0),
            'objectives_truncated',false,
            'feedback',w.feedback,'feedback_chars',coalesce(length(w.feedback),0),
            'feedback_truncated',false,
            'last_error',w.last_error,'attempt_count',w.attempt_count,'revision',w.revision,
            'work_plan_revision',coalesce(w.data->'work_plan_revision','0'::jsonb),
            'work_plan',w.data->'work_plan',
            'data',jsonb_build_object('plan_skipped',w.data->'plan_skipped',
                         'objective_blocker',CASE WHEN jsonb_typeof(w.data->'objective_blocker')='string'
                             THEN btrim(w.data->>'objective_blocker') END))
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (w.agent_id=$2 OR w.requester_agent_id=$2
           OR $3='all' OR ($3='team' AND EXISTS(
               SELECT FROM public.agent_team_peers m
               WHERE m.agent_id=$2 AND m.peer_id=w.agent_id FOR SHARE OF m)))
         FOR SHARE OF w,a")
        .bind(id).bind(agent).bind(scope).bind(format!("galaris://work/{id}")).fetch_optional(&mut **db).await
        .map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::InvalidRequest("Work unavailable"))?;
    Ok(Row { id, owner, payload })
}

pub(crate) async fn verify_read(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    uri: &str,
    result: &Value,
) -> Result<(), InferenceError> {
    let row = visible(db, claim, lease, uri).await?;
    let saved: Value = result
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok())
        .ok_or(InferenceError::Forbidden)?;
    if ["id", "agent_id", "requester_agent_id", "resource_uri"]
        .iter()
        .any(|&key| saved[key] != row.payload[key])
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn read(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    uri: &str,
) -> Result<Value, InferenceError> {
    let row = visible(db, claim, lease, uri).await?;
    Ok(Value::String(render(db, row).await?.to_string()))
}

/// A hidden run grant is narrower than an interactive agent identity.
/// Only this Work and its proven, still delegated direct children are visible.
pub(crate) async fn read_external(
    db: &mut Tx<'_>,
    agent: i32,
    (parent, requester): (Uuid, i32),
    uri: &str,
) -> Result<Value, InferenceError> {
    let id = resolve_id(db, agent, uri).await?;
    if crate::app::orchestration::work::inference::tool_effects::personal_reader(db, agent, parent)
        .await
        .map_err(|_| InferenceError::Storage)?
        != Some(requester)
    {
        return Err(InferenceError::Forbidden);
    }
    if id != parent {
        crate::app::orchestration::work::native_text::delegation::authorize_read(db, agent, requester, parent, id)
            .await?;
    }
    let row = visible_for_agent(db, agent, id).await?;
    // The managed root belongs to the human requester. For a delegated
    // child authorize_read already locked both managers, the original
    // requester, the exact delegation and the current peer scope.
    if id == parent && row.owner != requester {
        return Err(InferenceError::Forbidden);
    }
    render(db, row).await
}

pub(super) async fn render(db: &mut Tx<'_>, row: Row) -> Result<Value, InferenceError> {
    let Row {
        id,
        owner,
        mut payload,
    } = row;
    let scope = native_read::Scope {
        user: owner,
        global: false,
    };
    let activity = native_read::activity(db, scope, &[id])
        .await
        .map_err(|_| InferenceError::Storage)?
        .pop()
        .ok_or(InferenceError::Forbidden)?;
    if let Some(fields) = activity["operational"].as_object() {
        for (k, v) in fields {
            payload[k] = v.clone();
        }
    }
    payload["latest_attempt"] = activity["latest_attempt"].clone();
    payload["activity"] = activity;
    payload["sender_agent"] = payload["requester_agent"].clone();
    diagnostics::append(db, id, &mut payload).await?;
    payload["outcome"] = json!(native_read::outcome(&payload));
    payload["objective_blocker"] = if payload["outcome"] == "BLOCKED" {
        json!(payload["data"]["objective_blocker"].as_str().map(str::trim))
    } else {
        Value::Null
    };
    payload
        .as_object_mut()
        .ok_or(InferenceError::Storage)?
        .remove("data");
    let milestones = Plan::read(payload["work_plan"].take()).ok();
    payload["work_plan"] = json!(milestones);
    payload["progress"] = match plan_progress(db, id).await? {
        Some(plan) => plan,
        None => milestones.map(|p| p.progress()).unwrap_or_default(),
    };
    Ok(payload)
}

pub(super) async fn plan_progress(
    db: &mut Tx<'_>,
    id: Uuid,
) -> Result<Option<Value>, InferenceError> {
    let value: Option<Value> = sqlx::query_scalar(include_str!("read/plan_progress.sql"))
        .bind(id)
        .fetch_optional(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(value.and_then(|mut data| {
        let done = data["done"].as_u64()?;
        let total = data["total"].as_u64()?;
        if total == 0 || done > total {
            return None;
        }
        diagnostics::redact(&mut data["objective"]);
        diagnostics::redact(&mut data["current"]);
        data["percent"] = json!((done as f64 / total as f64 * 100.0).round_ties_even() as u64);
        Some(data)
    }))
}
