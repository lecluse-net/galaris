//! Bounded Work inspection for the authenticated executor. Receipt replay
//! rechecks visibility without requiring the observed progress to stand still.
use super::*;
use crate::app::work::{native_read, project};

pub(super) struct Row {
    id: Uuid,
    owner: i32,
    pub(super) payload: Value,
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
    let id = uri
        .strip_prefix("galaris://work/")
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .filter(|id| uri == format!("galaris://work/{id}"))
        .ok_or(InferenceError::InvalidRequest(
            "An exact Work URI is required",
        ))?;
    if active
        .leaf
        .is_some_and(|leaf| !leaf.tracked || id != claim.work_id)
    {
        return Err(InferenceError::InvalidRequest("Work unavailable"));
    }
    visible_for_agent(db, claim.agent_id, id, uri).await
}

pub(super) async fn visible_for_agent(
    db: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
    uri: &str,
) -> Result<Row, InferenceError> {
    let scope = project::agent_access(db, agent)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let (owner,payload):(i32,Value)=sqlx::query_as(
        "SELECT a.user_id,jsonb_build_object(
            'id',w.id,'resource_uri',$4::text,'label',left(w.label,500),'agent_id',w.agent_id,
            'requester_agent_id',w.requester_agent_id,'ai',w.ai,'status',w.status,'paused',w.paused,
            'objectives',left(w.objective,4000),'objectives_chars',coalesce(length(w.objective),0),
            'objectives_truncated',coalesce(length(w.objective)>4000,false),
            'feedback',left(w.feedback,8000),'feedback_chars',coalesce(length(w.feedback),0),
            'feedback_truncated',coalesce(length(w.feedback)>8000,false),
            'last_error',left(w.last_error,1000),'attempt_count',w.attempt_count,'revision',w.revision,
            'work_plan_revision',coalesce(w.data->'work_plan_revision','0'::jsonb),
            'work_plan',CASE WHEN pg_column_size(w.data->'work_plan')<=100000 THEN w.data->'work_plan' END,
            'data',jsonb_build_object('plan_skipped',w.data->'plan_skipped',
                         'objective_blocker',left(w.data->>'objective_blocker',1000)))
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         WHERE w.id=$1 AND w.deleted_at IS NULL AND (w.agent_id=$2 OR w.requester_agent_id=$2
           OR $3='all' OR ($3='team' AND EXISTS(
               SELECT FROM agent_teams own JOIN agent_teams peer USING(team_id)
               JOIN agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
               WHERE own.agent_id=$2 AND peer.agent_id=w.agent_id FOR SHARE OF own,peer,g)))
         FOR SHARE OF w,a")
        .bind(id).bind(agent).bind(scope).bind(uri).fetch_optional(&mut **db).await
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
    let id = uri
        .strip_prefix("galaris://work/")
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|id| uri == format!("galaris://work/{id}"))
        .ok_or(InferenceError::InvalidRequest(
            "An exact Work URI is required.",
        ))?;
    if crate::app::work::inference::tool_effects::personal_reader(db, agent, parent)
        .await
        .map_err(|_| InferenceError::Storage)?
        != Some(requester)
    {
        return Err(InferenceError::Forbidden);
    }
    if id != parent {
        crate::app::work::native_text::delegation::authorize_read(db, agent, requester, parent, id)
            .await?;
    }
    let row = visible_for_agent(db, agent, id, uri).await?;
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
    payload["outcome"] = json!(native_read::outcome(&payload));
    if payload["outcome"] == "BLOCKED" {
        payload["objective_blocker"] = payload["data"]["objective_blocker"].clone();
    }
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

/// Native plans materialize a flat sequence, including expanded inventory.
/// A delegated Work is a separate authority and cannot reveal its caller.
pub(super) async fn plan_progress(
    db: &mut Tx<'_>,
    id: Uuid,
) -> Result<Option<Value>, InferenceError> {
    let value:Option<Value>=sqlx::query_scalar(
      "SELECT jsonb_build_object('root_id',root.id,'status',root.status,
         'objective',NULLIF(left(btrim(root.plan#>>'{brief,objective}'),4000),''),
         'done',stats.done,'total',jsonb_array_length(root.plan->'steps'),
         'current',CASE
             WHEN root.status='SUCCESS' THEN CASE WHEN root.data->>'language'='fr' THEN 'Terminé' ELSE 'Completed' END
             WHEN root.status='ERROR' THEN CASE WHEN root.data->>'language'='fr' THEN 'Échec' ELSE 'Failed' END
                 ||coalesce(' — '||coalesce(stats.failure,root.data#>>'{blocked_recovery,blocked_label}'),'')
             ELSE stats.current_step END)
       FROM public.work w JOIN public.work root ON root.id=coalesce(w.parent_id,w.id)
         AND root.agent_id=w.agent_id AND root.deleted_at IS NULL AND root.parent_id IS NULL
       CROSS JOIN LATERAL (
         SELECT count(*) FILTER(WHERE c.status='SUCCESS' AND nullif(btrim(c.data->>'objective_blocker'),'') IS NULL) AS done,
            max(left(c.label,500)) FILTER(WHERE c.data->'plan_step'=root.plan->'cursor') AS current_step,
            (array_agg(left(c.label,500) ORDER BY c.data->'plan_step' DESC)
                FILTER(WHERE c.status='ERROR' AND c.data->'plan_skipped' IS DISTINCT FROM 'true'::jsonb))[1] AS failure
         FROM public.work c WHERE c.parent_id=root.id AND c.deleted_at IS NULL
           AND c.agent_id=root.agent_id AND c.source_work_id IS NULL
           AND jsonb_typeof(c.data->'plan_step')='number'
       ) stats
       WHERE w.id=$1 AND w.source_work_id IS NULL AND jsonb_typeof(root.plan->'steps')='array'
         AND root.plan->'steps'!='[]'::jsonb")
       .bind(id).fetch_optional(&mut **db).await.map_err(|_|InferenceError::Storage)?;
    Ok(value.and_then(|mut data| {
        let done = data["done"].as_u64()?;
        let total = data["total"].as_u64()?;
        if total == 0 || done > total {
            return None;
        }
        data["percent"] = json!((done as f64 / total as f64 * 100.0).round_ties_even() as u64);
        Some(data)
    }))
}
