//! A free-form reply is committed atomically with the Messenger receipt.
//! Button decisions and nested workflows have distinct owners.
use super::*;
use crate::app::messenger::process_choices::Participant;
use sqlx::Row;
use uuid::Uuid;

pub(crate) const INVALID_FILE: &str = "The file must be an attachment from this human reply and match the requested media type. Nothing was recorded. Ask for the missing file or use its exact URI.";
pub(crate) const INCOMPLETE: &str = "The human activity is still open. Ask only for the missing information. Do not retry completion without a new human answer.";
pub(crate) enum Mode {
    Apply(Uuid),
    Direct(Uuid),
    Incomplete(Uuid),
    Assess(Uuid),
    VerifyRejection(Uuid),
    Receipt,
}

fn output(
    graph: &Value,
    node: &str,
    meta: &Value,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let activity =
        crate::app::process::execution_plan::iteration::activity(graph, node).ok_or(DENIED)?;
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
        if typed || !super::super::human_requests::valid_summary(&args["output"]) {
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
    let partial = !question && meta["partial"] == true;
    if names.len() != declarations.len()
        || (!partial && names.len() != raw.len())
        || raw
            .keys()
            .any(|key| !names.iter().any(|name| name == key.as_str()))
    {
        return Err(INVALID);
    }
    let mut out = Map::new();
    for name in names {
        let key = name.as_str().ok_or(DENIED)?;
        let decl = variables
            .ok_or(DENIED)?
            .iter()
            .find(|v| v["name"] == *name)
            .ok_or(DENIED)?;
        if !declarations.contains(decl) || out.contains_key(key) {
            return Err(DENIED);
        }
        if partial && !raw.contains_key(key) {
            continue;
        }
        let value = raw.get(key).ok_or(INVALID)?;
        let envelope = if !question && meta["native_human"] == true {
            super::super::execution_plan::human_reply(decl, value, typed)
        } else {
            super::super::execution_plan::scalar_reply(decl, value, typed)
        }
        .ok_or(INVALID)?;
        out.insert(key.to_owned(), envelope);
    }
    Ok(Value::Object(out))
}

// Partial updates may preserve an initialized output. Report only the names
// to the decision model, since prior values need not be selected inputs.
fn retained_outputs(
    meta: &Value,
    data: &Value,
    previous: &Value,
) -> Result<Vec<String>, InferenceError> {
    let mut retained = Vec::new();
    for field in meta["outputs"].as_array().into_iter().flatten() {
        let name = field["name"].as_str().ok_or(DENIED)?;
        if data.get(name).is_some() {
            continue;
        }
        if field["type"] != "File"
            && previous.get(name).is_some_and(|value| {
                super::super::execution_plan::human_reply(field, value, true).is_some()
            })
        {
            retained.push(name.to_owned());
        } else if field["nullable"] != true {
            return Err(InferenceError::InvalidRequest(INCOMPLETE));
        }
    }
    Ok(retained)
}

#[cfg(test)]
pub(crate) async fn respond(
    tx: &mut Tx<'_>,
    participant: &Participant,
    round: Option<Uuid>,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    evaluate(
        tx,
        participant,
        round.map_or(Mode::Receipt, Mode::Apply),
        args,
    )
    .await
}

pub(crate) async fn evaluate(
    tx: &mut Tx<'_>,
    participant: &Participant,
    mode: Mode,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let round = match mode {
        Mode::Apply(id)
        | Mode::Direct(id)
        | Mode::Incomplete(id)
        | Mode::Assess(id)
        | Mode::VerifyRejection(id) => Some(id),
        Mode::Receipt => None,
    };
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "reference" | "output" | "typed_values"))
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
    if reference.is_empty() || reference.contains('\0') {
        return Err(INVALID);
    }
    let request = participant.request(tx, &reference, round).await?;
    let meta = &request.metadata;
    if matches!(mode, Mode::Assess(_))
        && (request.status != "PENDING"
            || meta["native_human"] != true
            || !meta["question_id"].is_null()
            || meta["decision"] == true)
    {
        // Existing Work questions, explicit buttons and sealed receipts
        // retain their own paths. No assessment may write a result.
        return Ok(Value::Null);
    }
    // Binary decisions belong to the authenticated participant's buttons.
    if meta["decision"] == true {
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
    // The participant already owns the interaction lock. A resolved receipt
    // can only be compared, never applied. Do not wait on a worker that owns
    // the run and needs the same Chat room for the next activity.
    let state_query = |query: &'static str| {
        if request.status == "PENDING" {
            std::borrow::Cow::Owned(format!("{query} FOR UPDATE"))
        } else {
            std::borrow::Cow::Borrowed(query)
        }
    };
    let (graph,previous,launcher):(Value,Value,i32)=sqlx::query_as(&state_query("SELECT launch_snapshot#>'{definition,graph}',
 CASE WHEN $3 THEN data ELSE '{}'::jsonb END, launcher_agent_id FROM public.process_runs
 WHERE id=$1 AND engine_code='galaris' AND deleted_at IS NULL AND launch_snapshot#>'{definition,graph}' IS NOT NULL
 AND ($2 OR (status IN ('waiting','running','queued') AND coalesce(engine_metadata#>>'{native,cancel_requested}','false')='false'))"))
 .bind(run).bind(request.status=="RESOLVED").bind(meta["partial"]==true)
 .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if !meta["question_id"].is_null() {
        let qid = parse("question_id")?;
        let (work,node,key,current,agent,node_status,attempt_status):(Uuid,Uuid,String,Value,i32,String,String)=sqlx::query_as(
        &state_query("SELECT a.work_id,n.id,n.node_key,
        CASE WHEN n.context#>'{activity_question,id}'=to_jsonb($4::uuid) THEN n.context->'activity_question'
             ELSE (SELECT answer FROM jsonb_array_elements(n.context->'activity_questions') answer
                   WHERE answer->'id'=to_jsonb($4::uuid) AND answer->>'status'='answered') END,w.agent_id,n.status,a.status FROM public.process_node_attempts a
        JOIN public.process_node_runs n ON n.id=a.node_run_id JOIN public.work w ON w.id=a.work_id
        WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
        AND n.context->'native_work'=to_jsonb(w.id) AND w.data->'native_process_activity'='true' AND w.requester_user_id=$3
        AND ($5 OR (w.data#>'{input_request,key}'=to_jsonb($4::uuid) AND n.context#>'{activity_question,id}'=to_jsonb($4::uuid)))
        AND w.data->>'process_run_id'=n.run_id::text AND w.data->>'process_node_run_id'=n.id::text
        AND w.deleted_at IS NULL AND NOT w.cancel_requested"))
        .bind(id).bind(run).bind(participant.user).bind(qid).bind(request.status=="RESOLVED").fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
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
            if !matches!(mode, Mode::Apply(_) | Mode::Direct(_))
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
    let state=sqlx::query(&state_query("SELECT n.node_key, n.status AS node_status, a.status,a.receipt FROM public.process_node_attempts a
 JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE a.id=$1 AND n.run_id=$2 AND n.context->'human_user_id'=to_jsonb($3::integer)
 AND coalesce(n.context->'body_path','[]'::jsonb)='[]' AND a.work_id IS NULL AND a.child_run_id IS NULL"))
 .bind(id).bind(run).bind(participant.user).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let data = output(&graph, state.get("node_key"), meta, args)?;
    let applied = request.status == "PENDING";
    let mut checked_files = Vec::new();
    if applied || matches!(mode, Mode::VerifyRejection(_)) {
        let round = round.ok_or(DENIED)?;
        for field in meta["outputs"].as_array().into_iter().flatten() {
            if field["type"] == "File"
                && let Some(uri) = data[field["name"].as_str().ok_or(DENIED)?]["value"].as_str()
            {
                let media = participant.reply_media(tx, round, id, uri).await?;
                if !media
                    .is_some_and(|media| super::super::run_inputs::media_matches(field, &media))
                {
                    return Err(InferenceError::InvalidRequest(INVALID_FILE));
                }
                checked_files.push(uri.to_owned());
            }
        }
    }
    let retained = if meta["partial"] == true {
        retained_outputs(meta, &data, &previous)
    } else {
        Ok(Vec::new())
    };
    if applied || matches!(mode, Mode::VerifyRejection(_)) {
        let docs = meta["outputs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|field| field["type"] == "Document")
            .cloned()
            .collect::<Vec<_>>();
        let mut selected = data.as_object().cloned().ok_or(INVALID)?;
        for name in retained.as_ref().into_iter().flatten() {
            if let Some(value) = previous.get(name) {
                selected.insert(name.clone(), value.clone());
            }
        }
        if !super::super::run_inputs::verify_resources(tx, run, launcher, &docs, &selected)
            .await
            .map_err(storage)?
        {
            return Err(INVALID);
        }
    }
    if matches!(mode, Mode::VerifyRejection(_)) {
        retained?;
        return Err(DENIED);
    }
    if applied {
        if meta["native_human"] == true {
            let agent = launcher;
            participant.verify_recipient(tx, agent).await?;
            if !super::super::human_requests::current(tx, id, agent, participant.user, false)
                .await
                .map_err(storage)?
            {
                return Err(DENIED);
            }
        }
        if state.get::<String, _>("node_status") != "waiting"
            || state.get::<String, _>("status") != "human_waiting"
        {
            return Err(DENIED);
        }
        if let Mode::Incomplete(round) | Mode::Direct(round) = mode
            && meta["native_human"] == true
        {
            if matches!(mode, Mode::Direct(_)) && retained.is_ok() {
                // A free-text completion must come from the decision path.
                return Err(DENIED);
            }
            participant
                .remember_contribution(tx, &request, round)
                .await?;
            retained?;
            return Ok(
                json!({"reference":reference,"completed":false,"applied":false,"instruction":INCOMPLETE}),
            );
        }
        let retained = retained?;
        if let Mode::Apply(round) = mode
            && meta["native_human"] == true
            && meta["reply_rounds"]
                .as_array()
                .is_some_and(|ids| ids.contains(&json!(round)))
        {
            return Ok(
                json!({"reference":reference,"completed":false,"applied":false,"instruction":INCOMPLETE}),
            );
        }
        if let Mode::Assess(round) = mode {
            let message = participant.contribution(tx, round).await?;
            let earlier = participant.earlier_answers(tx, &request, round).await?;
            return Ok(
                json!({"reference":reference,"title":request.title,"instructions":request.body,
                "inputs":meta["input"],"outputs":meta["outputs"],"preserved_output_names":retained,
                "human_message":message,"earlier_answers":earlier,"verified_uploads":checked_files,"proposed_output":data}),
            );
        }
        if !matches!(mode, Mode::Apply(_) | Mode::Direct(_)) {
            return Err(DENIED);
        }
        participant.resolve(tx, &request, &data).await?;
        sqlx::query("UPDATE public.process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp() WHERE id=$1")
   .bind(id).bind(&data).execute(&mut **tx).await.map_err(storage)?;
        if meta["native_human"] == true {
            super::super::human_requests::wake(tx, run)
                .await
                .map_err(storage)?;
        }
    } else if state.get::<String, _>("status") != "completed"
        || state.get::<Option<Value>, _>("receipt").as_ref() != Some(&data)
        || request.resolution.as_ref().and_then(|r| r.get("data")) != Some(&data)
    {
        return Err(DENIED);
    }
    Ok(json!({"completed":true,"reference":reference,"applied":applied}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_outputs_preserve_existing_false_and_zero_but_require_missing_values_and_current_files()
     {
        let mut meta = json!({"outputs":[
            {"name":"agreed","type":"bool","nullable":false},
            {"name":"amount","type":"int","nullable":false},
            {"name":"note","type":"string","nullable":true}
        ]});
        let previous =
            json!({"agreed":{"type":"bool","value":false},"amount":{"type":"int","value":0}});
        let empty = json!({});
        assert_eq!(
            retained_outputs(&meta, &empty, &previous).unwrap(),
            ["agreed", "amount"]
        );
        assert!(retained_outputs(&meta, &empty, &empty).is_err());
        assert!(
            retained_outputs(
                &meta,
                &empty,
                &json!({
                    "amount":{"type":"int","value":null},"agreed":{"type":"bool","value":false}
                })
            )
            .is_err()
        );
        meta["outputs"][0] = json!({"name":"invoice","type":"File","nullable":false});
        let stale = json!({"invoice":{"type":"File","value":"synthetic://previous"}});
        assert!(retained_outputs(&meta, &previous, &stale).is_err());
    }
}
