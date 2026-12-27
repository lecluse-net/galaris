//! Evidence for a previously authorized native run, independent of the page
//! of occurrences currently displayed. No execution or refresh is triggered.
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::app::process::{scheduled_admission::PROFILE, scheduled_control::CAN_CANCEL};

#[derive(FromRow)]
struct Observation {
    status: String,
    graph: Value,
    state: Value,
    preparation: Option<Value>,
    rust_cancel: Option<bool>,
    counts: Value,
    last_activity: DateTime<Utc>,
    last_event: Option<Value>,
    startup: Option<Value>,
}

#[derive(FromRow)]
struct Active {
    id: Uuid,
    node_key: String,
    status: String,
    context: Value,
    since: Option<DateTime<Utc>>,
    attempt: Option<String>,
    prompt: Option<String>,
    work_id: Option<Uuid>,
    child_run_id: Option<Uuid>,
    room: Option<Uuid>,
    assignee: Option<String>,
}

pub(super) async fn read(
    db: &mut PgConnection,
    run: Uuid,
    viewer: i32,
    can_control: bool,
    visible_children: &[Uuid],
) -> Result<Value, sqlx::Error> {
    let now = Utc::now();
    let row: Observation = sqlx::query_as(&format!(
        "SELECT r.status,coalesce(r.launch_snapshot#>'{{definition,graph}}','{{}}') AS graph,
             coalesce(r.engine_metadata->'native','{{}}') AS state,
             CASE WHEN r.status='waiting' AND r.engine_metadata#>>'{{input_preparation,status}}'
                  IN ('collecting','ready') THEN r.engine_metadata->'input_preparation' END AS preparation,
             CASE WHEN (r.launch_snapshot->>'calendar_dispatch_runtime'='rust'
                       OR r.launch_snapshot->>'mcp_dispatch_runtime'='rust'
                       OR r.launch_snapshot->>'http_dispatch_runtime'='rust' OR r.launch_snapshot->>'event_dispatch_runtime'='rust')
                       AND r.engine_metadata#>>'{{native,execution_profile}}'=$2
                  THEN coalesce(({CAN_CANCEL}),false) END AS rust_cancel,
             coalesce(nodes.counts,'{{}}') AS counts,
             greatest(r.created_at,r.started_at,r.finished_at,nodes.last_at,e.created_at) AS last_activity,
             CASE WHEN e.id IS NOT NULL THEN jsonb_build_object('type',e.event_type,'at',e.created_at) END AS last_event,
             CASE WHEN j.id IS NOT NULL THEN jsonb_build_object(
                 'status',j.status,'attempts',j.attempts,'available_at',j.available_at) END AS startup
         FROM public.process_runs r
         LEFT JOIN public.process_start_jobs j ON j.run_id=r.id AND r.status='queued'
         LEFT JOIN LATERAL (
            SELECT id,event_type,created_at FROM public.process_run_events
            WHERE run_id=r.id AND event_type<>'run.inputs.provenance' ORDER BY id DESC LIMIT 1
         ) e ON true
         CROSS JOIN (
            SELECT jsonb_object_agg(status,total) AS counts,max(last_at) AS last_at
            FROM (SELECT status,count(*) AS total,max(coalesce(finished_at,started_at)) AS last_at
                  FROM public.process_node_runs WHERE run_id=$1 GROUP BY status) totals
         ) nodes
         WHERE r.id=$1 AND r.deleted_at IS NULL"
    ))
    .bind(run).bind(PROFILE).fetch_one(&mut *db).await?;
    let status = row.status.as_str();
    let terminal = matches!(status, "success" | "error" | "cancelled");
    let count = |key: &str| row.counts[key].as_i64().unwrap_or(0);
    let total: i64 = row
        .counts
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_i64)
        .sum();
    let ready = if terminal { 0 } else { count("ready") };
    let waiting = if terminal { 0 } else { count("waiting") };
    let mut last = row.last_activity;
    let mut activities = Vec::new();
    if ready + waiting > 0 {
        let active = active_nodes(db, run, viewer).await?;
        let ids: Vec<_> = active.iter().filter_map(|node| node.work_id).collect();
        let work = if ids.is_empty() {
            HashMap::new()
        } else {
            crate::app::work::inspect_workflow_work_items(&mut *db, &ids).await?
        };
        for item in work.values() {
            if let Some(at) = item["updated_at"]
                .as_str()
                .and_then(|date| date.parse::<DateTime<Utc>>().ok())
            {
                last = last.max(at);
            }
        }
        for node in active {
            let item = node.work_id.and_then(|id| work.get(&id));
            activities.push(signal(node, &row.graph, item, visible_children));
        }
    }
    let paused = row.state["paused"] == true;
    let stopping = status == "cancelling" || row.state["cancel_requested"] == true;
    let uncertain = status == "unknown" || row.state["error"]["code"] == "effect_outcome_unknown";
    let in_flight = activities.iter().any(|a| {
        matches!(
            a["kind"].as_str(),
            Some(
                "agent_work"
                    | "work_queue"
                    | "llm_inference"
                    | "external_operation"
                    | "code_execution"
                    | "engine"
            )
        )
    });
    let phase = if terminal {
        status
    } else if stopping {
        "cancelling"
    } else if uncertain {
        "blocked"
    } else if paused {
        if in_flight { "pausing" } else { "paused" }
    } else if !activities.is_empty()
        && !in_flight
        && !activities.iter().any(|a| a["kind"] == "ready")
    {
        "waiting"
    } else {
        status
    };
    let actions: &[&str] = if !can_control || terminal {
        &[]
    } else if row.preparation.is_some() || stopping {
        &["cancel"]
    } else if let Some(cancel) = row.rust_cancel {
        match (paused, cancel) {
            (true, true) => &["resume", "step", "cancel"],
            (true, false) => &["resume", "step"],
            (false, true) => &["pause", "cancel"],
            (false, false) => &["pause"],
        }
    } else if paused && !uncertain {
        &["resume", "step", "cancel"]
    } else {
        &["cancel", "pause"]
    };
    let blocker = if let Some(mut preparation) = row.preparation.clone() {
        preparation["code"] = json!("process_inputs");
        preparation["requires_reconciliation"] = json!(false);
        preparation
    } else if uncertain && !terminal {
        json!({"code":"effect_outcome_unknown","requires_reconciliation":true})
    } else {
        Value::Null
    };
    let milestone = last_milestone(db, run, &row.graph).await?;
    Ok(json!({
        "phase":phase,"observed_at":now,"last_activity_at":last,
        "last_milestone":milestone,"last_event":row.last_event,
        "seconds_since_activity":(now-last).num_microseconds().unwrap_or(0).max(0) as f64 / 1e6,
        "progress":{"occurrences":total,"completed":count("success"),"failed":count("error"),
            "ready":ready,"active":waiting,"cancelled":count("cancelled"),"by_status":row.counts},
        "activities_truncated":ready + waiting > activities.len() as i64,"activities":activities,
        "blocker":blocker,"input_preparation":row.preparation,"startup":row.startup,
        "available_actions":actions,"pause_policy":"finish_admitted_activities_then_wait"
    }))
}

async fn active_nodes(
    db: &mut PgConnection,
    run: Uuid,
    viewer: i32,
) -> Result<Vec<Active>, sqlx::Error> {
    sqlx::query_as(
        "WITH active AS (
           SELECT id,node_key,status,context,started_at,admission_order
           FROM public.process_node_runs WHERE run_id=$1 AND status IN ('ready','waiting')
           ORDER BY admission_order,id
         ), names AS (
           SELECT id,display_name FROM public.users WHERE to_jsonb(id) IN (
              SELECT context->'human_user_id' FROM active)
         )
         SELECT n.id,n.node_key,n.status,n.context,coalesce(n.started_at,a.created_at) AS since,
                a.status AS attempt,a.prompt,a.work_id,a.child_run_id,
                names.display_name AS assignee,room.id AS room
         FROM active n
         LEFT JOIN LATERAL (
           SELECT status,prompt,work_id,child_run_id,created_at FROM public.process_node_attempts
           WHERE node_run_id=n.id ORDER BY number DESC,id DESC LIMIT 1
         ) a ON true
         LEFT JOIN names ON to_jsonb(names.id)=coalesce(
             nullif(n.context#>'{activity_question,user_id}','null'::jsonb),n.context->'human_user_id')
         LEFT JOIN public.messenger_rooms room ON room.id::text=n.context#>>'{human_request_delivery,room_id}'
             AND room.deleted_at IS NULL AND room.conversation_type='text' AND EXISTS (
               SELECT FROM public.messenger_room_users m
               JOIN public.messenger_users i ON i.id=m.user_id AND NOT i.is_ai AND i.deleted_at IS NULL
               JOIN public.connections c ON c.id=room.connection_id AND c.service_id=i.service_id
               JOIN public.services s ON s.id=c.service_id
               WHERE m.room_id=room.id AND (i.galaris_user_id=$2 OR
                   (s.code='chat' AND i.galaris_user_id IS NULL AND i.external_id='user:'||$2::integer::text))
             )
         ORDER BY n.admission_order,n.id",
    )
    .bind(run).bind(viewer).fetch_all(db).await
}

async fn last_milestone(
    db: &mut PgConnection,
    run: Uuid,
    graph: &Value,
) -> Result<Value, sqlx::Error> {
    let mut titles = HashMap::new();
    let mut pending = vec![graph];
    while let Some(scope) = pending.pop() {
        for node in scope["nodes"].as_array().into_iter().flatten() {
            if node["kind"] == "event_none"
                && let Some(key) = node["id"].as_str()
            {
                titles.insert(
                    key,
                    node["title"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .unwrap_or(key),
                );
            }
            if node["body"].is_object() {
                pending.push(&node["body"]);
            }
        }
    }
    if titles.is_empty() {
        return Ok(Value::Null);
    }
    let latest: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('node_key',node_key,'occurrence_id',id,'reached_at',finished_at,
            'body_path',coalesce(context->'body_path','[]'))
         FROM public.process_node_runs WHERE run_id=$1 AND node_key=ANY($2)
           AND status='success' AND finished_at IS NOT NULL
         ORDER BY finished_at DESC,admission_order DESC,id DESC LIMIT 1",
    )
    .bind(run)
    .bind(titles.keys().copied().collect::<Vec<_>>())
    .fetch_optional(db)
    .await?;
    let Some(mut entry) = latest else {
        return Ok(Value::Null);
    };
    if let Some(title) = entry["node_key"].as_str().and_then(|key| titles.get(key)) {
        entry["title"] = json!(title);
    }
    Ok(entry)
}

fn signal(node: Active, graph: &Value, work: Option<&Value>, children: &[Uuid]) -> Value {
    let context = &node.context;
    let path = context
        .get("body_path")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let find = |graph: &Value, key: &str| {
        graph["nodes"]
            .as_array()
            .and_then(|nodes| nodes.iter().position(|n| n["id"] == key))
    };
    let mut scope = graph;
    for key in path.as_array().into_iter().flatten() {
        scope = match key.as_str().and_then(|key| find(scope, key)) {
            Some(index) => &scope["nodes"][index]["body"],
            None => &Value::Null,
        };
    }
    let definition = find(scope, &node.node_key)
        .map(|i| &scope["nodes"][i])
        .unwrap_or(&Value::Null);
    let title = definition["title"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(&node.node_key);
    let mut result = json!({"occurrence_id":node.id,"node_key":node.node_key,
        "title":title,"body_path":path,"since":node.since});
    let question = &context["activity_question"];
    let attempt = node.attempt.as_deref();
    let kind = if let Some(first) = context["pending_waits"].as_array().and_then(|v| v.first()) {
        result["waits"] = context["pending_waits"].clone();
        result["wake_received"] = json!(truthy(&context["wake_receipt"]));
        match definition["kind"].as_str() {
            Some(kind @ ("event_choice" | "receive_task" | "signal_catch")) => kind,
            _ if truthy(&first["due_at"]) => "timer",
            _ => "event_wait",
        }
    } else if question["status"] == "pending" || attempt == Some("human_waiting") {
        let prompt = question["question"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(node.prompt.as_deref())
            .unwrap_or_default();
        result["question"] = json!(prompt);
        result["user_id"] = json!(
            question["user_id"]
                .as_i64()
                .or_else(|| context["human_user_id"].as_i64())
        );
        result["assignee"] = json!(node.assignee);
        result["delivered"] = json!(truthy(&context["human_request_sent"]));
        result["sent_at"] = context["human_request_delivery"]["sent_at"].clone();
        if let Some(room) = node.room {
            result["conversation_room_id"] = json!(room);
        }
        "human_reply"
    } else if attempt == Some("authorization") {
        "authorization"
    } else if let Some(child) = node.child_run_id {
        if children.contains(&child) {
            result["run_id"] = json!(child);
        }
        "child_process"
    } else if let (Some(item), Some(id)) = (work, node.work_id) {
        let mut item = item.clone();
        if let Some(waits) = item["waits"].as_array_mut() {
            for wait in waits {
                if !wait["process_run_id"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .is_some_and(|id| children.contains(&id))
                    && let Some(fields) = wait.as_object_mut()
                {
                    fields.remove("process_run_id");
                    fields.remove("process_label");
                }
            }
        }
        let approval = item["pause_reasons"]
            .as_array()
            .is_some_and(|v| v.iter().any(|r| r == "approval"));
        let kind = match item["operational_state"].as_str() {
            _ if approval => "authorization",
            Some("RUNNING") => "agent_work",
            Some("QUEUED") => "work_queue",
            Some("PAUSED") => "work_paused",
            Some("WAITING") => "work_wait",
            _ => "engine",
        };
        result["work_uri"] = json!(format!("galaris://work/{id}"));
        result["work"] = item;
        kind
    } else if attempt == Some("llm_waiting") {
        "llm_inference"
    } else if matches!(
        attempt,
        Some("rest_ready" | "tool_ready" | "started" | "claiming")
    ) {
        "external_operation"
    } else if context["code_jobs"].as_object().is_some_and(|jobs| {
        jobs.values()
            .any(|job| truthy(&job["submitted"]) && !truthy(&job["stopped"]))
    }) {
        "code_execution"
    } else if node.status == "ready" {
        "ready"
    } else {
        "engine"
    };
    result["kind"] = json!(kind);
    result
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
    }
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    owner: &str,
    reader: &str,
) {
    sqlx::query(
        "UPDATE public.process_runs SET status='running',engine_metadata='{}',
            launch_snapshot=jsonb_set(launch_snapshot,'{definition,graph,nodes}',$2) WHERE id=$1",
    )
    .bind(run)
    .bind(json!([
        {"id":"marker","kind":"event_none","title":"Reviewed"},
        {"id":"review","kind":"task","title":"Review"}
    ]))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,
           context,admission_order,finished_at)
         VALUES(gen_random_uuid(),$1,'marker','checked','success','{}',1,now()),
               (gen_random_uuid(),$1,'review','request','waiting',$2,2,NULL)",
    )
    .bind(run)
    .bind(json!({
        "activity_question":{"status":"pending","question":"Which option?"},
        "human_request_delivery":{"room_id":Uuid::new_v4()},
        "human_request_sent":true
    }))
    .execute(pool)
    .await
    .unwrap();
    let read = |token: &str| {
        client
            .get(format!("{base}/internal/runs/{run}?page_size=1"))
            .bearer_auth(token)
            .send()
    };
    let value = read(reader).await.unwrap().json::<Value>().await.unwrap();
    let observed = &value["operational"];
    assert_eq!(observed["phase"], "waiting");
    assert_eq!(observed["last_milestone"]["title"], "Reviewed");
    assert_eq!(observed["progress"]["completed"], 1);
    assert_eq!(observed["activities"][0]["question"], "Which option?");
    assert!(
        observed["activities"][0]
            .get("conversation_room_id")
            .is_none()
    );
    assert_eq!(observed["available_actions"], json!([]));
    sqlx::query("UPDATE public.process_runs SET engine_metadata=$2 WHERE id=$1")
        .bind(run)
        .bind(json!({"native":{"error":{"code":"effect_outcome_unknown"}}}))
        .execute(pool)
        .await
        .unwrap();
    let blocked = read(owner).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(blocked["operational"]["phase"], "blocked");
    assert_eq!(
        blocked["operational"]["blocker"]["requires_reconciliation"],
        true
    );
    sqlx::query("UPDATE public.process_runs SET status='success' WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    let done = read(owner).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(done["operational"]["activities"], json!([]));
    assert_eq!(done["operational"]["available_actions"], json!([]));
    assert_eq!(done["operational"]["progress"]["active"], 0);
    assert!(done["operational"]["blocker"].is_null());
}

#[test]
fn work_waits_only_identify_visible_child_runs() {
    let child = Uuid::new_v4();
    let item = json!({
        "operational_state":"WAITING","pause_reasons":[],
        "waits":[
            {"kind":"PROCESS","process_run_id":child,"process_label":"Review"},
            {"kind":"PROCESS","process_run_id":Uuid::new_v4(),"process_label":"Restricted"}
        ]
    });
    let node = Active {
        id: Uuid::new_v4(),
        node_key: "review".into(),
        status: "waiting".into(),
        context: json!({}),
        since: None,
        attempt: None,
        prompt: None,
        work_id: Some(Uuid::new_v4()),
        child_run_id: None,
        room: None,
        assignee: None,
    };
    let activity = signal(node, &json!({}), Some(&item), &[child]);
    assert_eq!(activity["kind"], "work_wait");
    assert_eq!(activity["work"]["waits"][0], item["waits"][0]);
    assert_eq!(activity["work"]["waits"][1], json!({"kind":"PROCESS"}));
}
