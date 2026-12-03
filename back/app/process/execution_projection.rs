//! Public run view for the deterministic BPMN runtime, over one read snapshot.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde_json::{Map, Value, json};

use crate::execution_access::{self, Caller};
use crate::execution_run::PROFILE;

pub struct Query {
    pub page: i64,
    pub page_size: i64,
    pub after_event: i64,
    pub agent: Option<i32>,
    pub can_request_cancel: bool,
}

pub enum Read {
    Found(Box<Value>),
    Missing,
    Forbidden,
}

pub async fn inspect(
    db: &mut PgConnection,
    caller: &Caller,
    id: &str,
    page: Query,
) -> Result<Read, Error> {
    if let Some(agent) = page.agent
        && !execution_access::managed_agent(db, caller, agent, false).await?
    {
        return Ok(Read::Forbidden);
    }
    let Some(row) = query(
        "SELECT r.process_id,r.status,
           jsonb_build_object(
             'id',r.id,'status',r.status,'graph',r.launch_snapshot#>'{definition,graph}',
             'label',r.launch_snapshot->>'process_label','workflow_id',r.launch_snapshot->>'workflow_id',
             'start_event_id',r.launch_snapshot->>'start_event_id',
             'definition_revision',r.launch_snapshot#>'{definition,revision}',
             'data',r.data,'data_revision',r.data_revision,'output',r.output,
             'error',r.error_message,'error_code',r.error_code,
             'paused',COALESCE(r.engine_metadata#>'{native,paused}','false'),
             'breakpoints',COALESCE(r.engine_metadata#>'{native,breakpoints}','[]'),
             'debugger_revision',COALESCE(r.engine_metadata#>'{native,debugger_revision}','0'),
             'duration_seconds',CASE WHEN r.finished_at IS NOT NULL AND r.started_at IS NOT NULL
                 THEN greatest(0,extract(epoch from r.finished_at-r.started_at)) ELSE NULL END
           ) AS view,
           jsonb_build_object(
             'observed_at',clock_timestamp(),'last_activity_at',greatest(r.created_at,r.started_at,r.finished_at,
                 (SELECT max(n.finished_at) FROM public.process_node_runs n WHERE n.run_id=r.id)),
             'last_event',(SELECT jsonb_build_object('type',e.event_type,'at',e.created_at)
                 FROM public.process_run_events e WHERE e.run_id=r.id AND e.event_type<>'run.inputs.provenance'
                 ORDER BY e.id DESC LIMIT 1),
             'startup',(SELECT jsonb_build_object('status',j.status,'attempts',j.attempts,'available_at',j.available_at)
                 FROM public.process_start_jobs j WHERE j.run_id=r.id AND r.status='queued')
           ) AS observation
         FROM public.process_runs r
         WHERE r.id=$1::text::uuid AND r.engine_code='galaris' AND r.deleted_at IS NULL
           AND r.engine_metadata#>>'{native,execution_profile}'=$2",
    ).bind(id).bind(PROFILE).fetch_optional(&mut *db).await? else {
        return Ok(Read::Missing);
    };
    let process_id = row.try_get("process_id")?;
    if !execution_access::allowed(db, process_id, caller, page.agent, false).await? {
        return Ok(Read::Forbidden);
    }
    let status: &str = row.try_get("status")?;
    let mut view: Value = row.try_get("view")?;
    let mut operation: Value = row.try_get("observation")?;
    let nodes: Vec<Value> = query_scalar(
        "SELECT jsonb_build_object(
           'id',id,'node_key',node_key,'status',status,'started_at',started_at,
           'finished_at',finished_at,'output',output,'body_path',COALESCE(context->'body_path','[]'),'iteration',NULL)
         FROM public.process_node_runs WHERE run_id=$1::text::uuid
         ORDER BY admission_order,id LIMIT $2 OFFSET $3",
    ).bind(id).bind(page.page_size).bind((page.page-1).saturating_mul(page.page_size)).fetch_all(&mut *db).await?;
    let events: Vec<Value> = query_scalar(
        "SELECT jsonb_build_object('id',id,'type',event_type,'payload',payload)
         FROM public.process_run_events WHERE run_id=$1::text::uuid AND id>$2 AND event_type<>'run.inputs.provenance'
         ORDER BY id LIMIT $3",
    ).bind(id).bind(page.after_event).bind(page.page_size).fetch_all(&mut *db).await?;
    // The closed deterministic profile admits at most 128 nodes and never
    // revisits one. This complete frontier is bounded independently of paging.
    let can_control = page.can_request_cancel
        && page.agent.is_none()
        && execution_access::allowed(&mut *db, process_id, caller, None, true).await?;
    let frontier = query(
        "SELECT n.node_key,n.status,n.id::text,n.context#>'{code_jobs,activity}' IS NOT NULL AS isolated,
           (n.context#>>'{native_human,contract}'='binary_decision' AND EXISTS (
                SELECT 1 FROM public.process_node_attempts a WHERE a.node_run_id=n.id AND a.status='human_waiting'
           )) IS TRUE AS human_reply
         FROM public.process_node_runs n WHERE n.run_id=$1::text::uuid
         ORDER BY n.admission_order,n.id LIMIT 128",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let mut statuses = Map::new();
    let mut counts = Map::<String, Value>::new();
    let mut activities = Vec::new();
    let terminal = matches!(status, "success" | "error" | "cancelled");
    for node in &frontier {
        let key: &str = node.try_get("node_key")?;
        let state: &str = node.try_get("status")?;
        statuses.insert(key.into(), json!(state));
        let count = counts
            .get(state)
            .and_then(Value::as_u64)
            .unwrap_or_default();
        counts.insert(state.into(), json!(count + 1));
        if !terminal && matches!(state, "ready" | "waiting" | "cancelling") {
            let isolated: bool = node.try_get("isolated")?;
            let human: bool = node.try_get("human_reply")?;
            let kind = if human {
                "human_reply"
            } else if isolated {
                "code_execution"
            } else {
                "ready"
            };
            activities.push(
                json!({"kind":kind,"occurrence_id":node.try_get::<&str,_>("id")?,
                                    "node_key":key,"body_path":[],"since":null}),
            );
        }
    }
    operation["phase"] = json!(status);
    operation["progress"] = json!({
        "occurrences":frontier.len(),"completed":count(&counts,"success"),"failed":count(&counts,"error"),
        "ready":if terminal {0} else {count(&counts,"ready")},"cancelled":count(&counts,"cancelled"),
        "active":if terminal {0} else {count(&counts,"waiting")+count(&counts,"cancelling")},"by_status":counts,
    });
    operation["activities"] = json!(activities);
    operation["activities_truncated"] = json!(false);
    operation["blocker"] = Value::Null;
    operation["input_preparation"] = Value::Null;
    operation["last_milestone"] = Value::Null;
    operation["available_actions"] = if can_control && !terminal && status != "cancelling" {
        json!(["cancel"])
    } else {
        json!([])
    };
    operation["pause_policy"] = json!("finish_admitted_activities_then_wait");
    view["operational"] = operation;
    view["can_control"] = json!(can_control);
    view["node_statuses"] = json!(statuses);
    view["retry_options"] = Value::Null;
    view["parent_run_id"] = Value::Null;
    view["data_uri"] = json!(format!("galaris://processes/runs/{id}/data"));
    view["attachments_uri"] = json!(format!("galaris://processes/runs/{id}/attachments/"));
    view["files"] = json!([]);
    view["total"] = json!(frontier.len());
    view["page"] = json!(page.page);
    view["page_size"] = json!(page.page_size);
    view["event_cursor"] = json!(
        events
            .last()
            .and_then(|event| event["id"].as_i64())
            .unwrap_or(page.after_event)
    );
    view["nodes"] = json!(nodes);
    view["events"] = json!(events);
    Ok(Read::Found(Box::new(view)))
}

fn count(counts: &Map<String, Value>, key: &str) -> u64 {
    counts.get(key).and_then(Value::as_u64).unwrap_or_default()
}
