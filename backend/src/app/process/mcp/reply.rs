//! A free-form reply is committed atomically with the Messenger receipt.
//! Button decisions and nested workflows have distinct owners.
use super::*;
use crate::app::messenger::process_choices::Participant;
use sqlx::Row;
use uuid::Uuid;

fn output(
    graph: &Value,
    node: &str,
    meta: &Value,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let activity = graph["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|n| n["id"] == node))
        .ok_or(DENIED)?;
    let question = !meta["question_id"].is_null();
    if activity["kind"] != (if question { "task" } else { "human_task" })
        || !activity["global_task"].is_null()
        || !activity["call_data"].is_null()
    {
        return Err(DENIED);
    }
    let raw = args
        .get("output")
        .and_then(Value::as_object)
        .ok_or(INVALID)?;
    let typed = match args.get("typed_values") {
        None => false,
        Some(value) => value.as_bool().ok_or(INVALID)?,
    };
    if !question && graph["schema_version"] == "galaris.bpmn/v1" && meta["outputs"].is_null() {
        if typed
            || raw.len() != 1
            || !raw
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'))
        {
            return Err(INVALID);
        }
        return Ok(Value::Object(raw.clone()));
    }
    if graph["schema_version"] != "galaris.bpmn/v2" {
        return Err(DENIED);
    }
    let declarations = meta["outputs"].as_array().ok_or(DENIED)?;
    let selected;
    let names: &[Value] = if question {
        selected = declarations
            .iter()
            .map(|d| d["name"].clone())
            .collect::<Vec<_>>();
        if selected.is_empty()
            || selected.iter().any(|name| {
                !["inputs", "outputs"].iter().any(|k| {
                    activity[*k]
                        .as_array()
                        .is_some_and(|group| group.contains(name))
                })
            })
        {
            return Err(DENIED);
        }
        &selected
    } else if activity.get("outputs").is_none() && meta["native_human"] == true {
        &[]
    } else {
        activity["outputs"].as_array().ok_or(DENIED)?
    };
    let variables = graph["variables"].as_array();
    let partial = !question && meta["partial"] == true && meta["native_human"] == true;
    if names.len() != declarations.len() || names.len() > 200 || (!partial && names.len() != raw.len())
        || raw.keys().any(|key| !names.iter().any(|name|name==key.as_str())) {
        return Err(INVALID);
    }
    let mut out = Map::new();
    for name in names {
        let key = name.as_str().ok_or(DENIED)?;
        let decl = variables.ok_or(DENIED)?
            .iter()
            .find(|v| v["name"] == *name)
            .ok_or(DENIED)?;
        if !declarations.contains(decl) || out.contains_key(key) {
            return Err(DENIED);
        }
        if partial && !raw.contains_key(key) { continue; }
        let envelope =
            super::super::execution_plan::scalar_reply(decl, raw.get(key).ok_or(INVALID)?, typed)
                .ok_or(INVALID)?;
        out.insert(key.to_owned(), envelope);
    }
    Ok(Value::Object(out))
}

pub(crate) async fn respond(
    tx: &mut Tx<'_>,
    participant: &Participant,
    round: Option<Uuid>,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "reference" | "output" | "typed_values"))
        || serde_json::to_vec(args).map_err(|_| INVALID)?.len() > 65536
    {
        return Err(INVALID);
    }
    let reference = args
        .get("reference")
        .and_then(Value::as_str)
        .ok_or(INVALID)?
        .trim()
        .trim_start_matches('#')
        .to_ascii_uppercase();
    if reference.is_empty() || reference.len() > 12 || reference.contains('\0') {
        return Err(INVALID);
    }
    let request = participant.request(tx, &reference, round).await?;
    let meta = &request.metadata;
    if meta["decision"] == true || (meta["partial"] == true && meta["native_human"] != true) {
        return Err(DENIED);
    }
    let parse = |k: &str| {
        meta[k]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or(DENIED)
    };
    let id = parse("attempt_id")?;
    let run = parse("run_id")?;
    let graph:Value=sqlx::query_scalar("SELECT launch_snapshot#>'{definition,graph}' FROM public.process_runs
 WHERE id=$1 AND engine_code='galaris' AND deleted_at IS NULL AND launch_snapshot#>'{definition,graph}' IS NOT NULL
 AND ($2 OR (status IN ('waiting','running','queued') AND coalesce(engine_metadata#>>'{native,cancel_requested}','false')='false'))
 FOR UPDATE").bind(run).bind(request.status=="RESOLVED").fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if !meta["question_id"].is_null() {
        let qid = parse("question_id")?;
        let (work,node,key,current,agent,node_status,attempt_status):(Uuid,Uuid,String,Value,i32,String,String)=sqlx::query_as(
        "SELECT a.work_id,n.id,n.node_key,n.context->'activity_question',w.agent_id,n.status,a.status FROM public.process_node_attempts a
        JOIN public.process_node_runs n ON n.id=a.node_run_id JOIN public.work w ON w.id=a.work_id
        WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
        AND n.context->'native_work'=to_jsonb(w.id) AND w.data->'native_process_activity'='true' AND w.requester_user_id=$3
        AND w.data#>'{input_request,key}'=to_jsonb($4::uuid) AND n.context#>'{activity_question,id}'=to_jsonb($4::uuid)
        AND w.data->>'process_run_id'=n.run_id::text AND w.data->>'process_node_run_id'=n.id::text
        AND w.deleted_at IS NULL AND NOT w.cancel_requested FOR UPDATE OF n,a,w")
        .bind(id).bind(run).bind(participant.user).bind(qid).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        if current["user_id"] != participant.user
            || current["outputs"] != meta["outputs"]
            || super::activity::owner(tx, agent).await? != participant.user
        {
            return Err(DENIED);
        }
        participant.verify_recipient(tx, agent).await?;
        let data = output(&graph, &key, meta, args)?;
        let applied = request.status == "PENDING";
        if applied {
            if round.is_none()
                || node_status != "waiting"
                || attempt_status != "accepted"
                || current["status"] != "pending"
            {
                return Err(DENIED);
            }
            crate::app::work::scheduled_admission::answer_input(
                tx,
                work,
                agent,
                qid,
                current["question"].as_str().ok_or(DENIED)?,
                &data,
            )
            .await?;
            participant.resolve(tx, &request, &data).await?;
            sqlx::query("UPDATE public.process_node_runs SET context=jsonb_set(context,'{activity_question}',(context->'activity_question')||jsonb_build_object('response',$2::jsonb,'status','answered','answered_at',clock_timestamp())) WHERE id=$1")
        .bind(node).bind(&data).execute(&mut **tx).await.map_err(storage)?;
        } else if current["status"] != "answered"
            || current["response"] != data
            || request.resolution.as_ref().and_then(|v| v.get("data")) != Some(&data)
        {
            return Err(DENIED);
        }
        return Ok(json!({"completed":true,"reference":reference,"applied":applied}));
    }
    let state=sqlx::query("SELECT n.node_key, n.status AS node_status, a.status,a.receipt FROM public.process_node_attempts a
 JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
 AND coalesce(n.context->'body_path','[]'::jsonb)='[]' AND a.work_id IS NULL AND a.child_run_id IS NULL FOR UPDATE OF n,a")
 .bind(id).bind(run).bind(participant.user).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let data = output(&graph, state.get("node_key"), meta, args)?;
    let applied = request.status == "PENDING";
    if applied {
        if meta["native_human"] == true {
            let agent = sqlx::query_scalar("SELECT launcher_agent_id FROM public.process_runs WHERE id=$1")
                .bind(run).fetch_one(&mut **tx).await.map_err(storage)?;
            participant.verify_recipient(tx,agent).await?;
            if !super::super::human_requests::current(tx,id,agent,participant.user,false).await.map_err(storage)? {
                return Err(DENIED);
            }
        }
        if round.is_none()
            || state.get::<String, _>("node_status") != "waiting"
            || state.get::<String, _>("status") != "human_waiting"
        {
            return Err(DENIED);
        }
        participant.resolve(tx, &request, &data).await?;
        sqlx::query("UPDATE public.process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp() WHERE id=$1")
   .bind(id).bind(&data).execute(&mut **tx).await.map_err(storage)?;
        if meta["native_human"]==true {
            super::super::human_requests::wake(tx,run).await.map_err(storage)?;
        }
    } else if state.get::<String, _>("status") != "completed"
        || state.get::<Option<Value>, _>("receipt").as_ref() != Some(&data)
        || request.resolution.as_ref().and_then(|r| r.get("data")) != Some(&data)
    {
        return Err(DENIED);
    }
    Ok(json!({"completed":true,"reference":reference,"applied":applied}))
}
