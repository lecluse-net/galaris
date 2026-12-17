use super::*;

pub(in crate::app::lab) fn structured(text: &str) -> Option<Value> {
    let start = text.find(['{', '['])?;
    serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

pub(in crate::app::lab) fn output(call: &Value) -> Option<Value> {
    let raw = call["response"].as_str().unwrap_or("").trim();
    if !raw.is_empty() {
        return structured(raw);
    }
    call["tools"]
        .as_array()?
        .iter()
        .rev()
        .find_map(|tool| match &tool["arguments"] {
            Value::String(s) => structured(s),
            v @ (Value::Object(_) | Value::Array(_)) => Some(v.clone()),
            _ => None,
        })
}

/// Native Goal decisions have a closed choice. Keep the historical flat
/// actions for the existing compatibility checks in case_edit.
pub(in crate::app::lab) fn case_output(key: &str, raw: Value) -> Option<Value> {
    if key != "goal_tracking" || raw.get("answers").is_none() {
        return Some(raw);
    }
    match raw["answers"]["action"]["choice"].as_str() {
        Some(action @ ("STOP" | "CONTINUE")) if raw.get("action").is_none() => {
            Some(json!({"action":action}))
        }
        _ => None,
    }
}

// A file-backed call has no indexed prompt. Narrow the lookup by the
// admitted purpose, then check the actual marker after the live grant.
pub(in crate::app::lab) fn purpose(key: &str) -> Option<&'static str> {
    match key {
        "planner" => Some("agent.planning"),
        "goal_tracking" => Some("goal.tracking"),
        "outcome_reflection" => Some("dream.task_outcome_reflection"),
        "work_executor" => Some("agent.exec"),
        "conversation_executor" => Some("conversation.text"),
        "dispatcher" => Some("agent.dispatch"),
        _ => None,
    }
}

pub(in crate::app::lab) async fn work_call(
    db: &mut sqlx::PgConnection,
    work: Uuid,
    mechanism: &str,
    markers: &[&str],
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM llm_calls c WHERE work_id=$1 AND deleted_at IS NULL
         AND status IN ('completed','success') AND (system_prompt ILIKE ANY($2::text[])
           OR (purpose=$3 AND usage->>'trace_retention' IS DISTINCT FROM 'expired' AND EXISTS (
               SELECT FROM llm_call_events r WHERE r.call_id=c.id AND r.sequence=1
                 AND r.payload->'request' ? 'run_file')))
         ORDER BY created_at DESC,id DESC LIMIT 1 FOR SHARE",
    )
    .bind(work)
    .bind(markers)
    .bind(purpose(mechanism))
    .fetch_optional(db)
    .await
}

pub(in crate::app::lab) async fn restore_call(
    db: &mut sqlx::PgConnection,
    id: Uuid,
    markers: &[&str],
    trace: &mut Value,
) -> Result<bool, sqlx::Error> {
    if trace["system"] != "" {
        return Ok(true); // The legacy query already checked the marker.
    }
    let Some(mut detail) = crate::app::llm::store::hydrate_trace(db, id).await? else {
        return Ok(false);
    };
    if !matches_system(detail["system_prompt"].as_str().unwrap_or(""), markers) {
        return Ok(false);
    }
    trace["system"] = detail["system_prompt"].take();
    trace["prompt"] = detail["prompt"].take();
    trace["response"] = detail["response_text"].take();
    if trace["response"] == "" && !detail["structured_output"].is_null() {
        trace["response"] = json!(detail["structured_output"].to_string());
    }
    Ok(true)
}

/// Lab markers are ASCII literal substrings with escaped underscores.
pub(in crate::app::lab) fn matches_system(system: &str, markers: &[&str]) -> bool {
    let system = system.to_ascii_lowercase();
    markers.iter().any(|marker| {
        system.contains(
            &marker
                .trim_matches('%')
                .replace("\\_", "_")
                .to_ascii_lowercase(),
        )
    })
}

pub(super) async fn from_work(
    tx: &mut Tx<'_>,
    mechanism: &str,
    work: Uuid,
) -> Result<Value, InferenceError> {
    let id = work_call(
        tx,
        work,
        mechanism,
        super::super::sources::markers(mechanism),
    )
    .await
    .map_err(storage)?
    .ok_or(INVALID)?;
    let mut trace = load(tx, mechanism, id).await?;
    if trace["work"] != json!(work) {
        return Err(INVALID);
    }
    if mechanism == "planner"
        && trace["response"].as_str().unwrap_or("").trim().is_empty()
        && trace["tools"].as_array().is_none_or(Vec::is_empty)
        && trace["prompt"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        let plan:Value=sqlx::query_scalar("SELECT plan FROM work WHERE id=$1 AND deleted_at IS NULL AND plan IS NOT NULL FOR SHARE")
            .bind(work).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
        trace["response"] = json!(plan.to_string());
        trace["system"] = Value::Null;
    }
    Ok(trace)
}

pub(super) async fn load(
    tx: &mut Tx<'_>,
    mechanism: &str,
    id: Uuid,
) -> Result<Value, InferenceError> {
    let mut trace:Value=sqlx::query_scalar("SELECT jsonb_build_object(
        'work',w.id,'revision',w.revision,'label',w.label,'objective',w.objective,
        'system',c.system_prompt,'prompt',c.prompt,'response',c.response_text,'tools',c.tool_calls,
        'reference',jsonb_build_object('llm_call_id',c.id,'requested_model',c.requested_model,
          'effective_model',c.effective_model,'provider',c.provider_name),
        'model',c.llm_id)
        FROM llm_calls c LEFT JOIN work w ON w.id=c.work_id
        WHERE c.id=$1 AND c.deleted_at IS NULL AND (c.work_id IS NULL OR w.id IS NOT NULL AND w.deleted_at IS NULL)
        AND c.status IN ('completed','success')
        AND (c.system_prompt ILIKE ANY($2::text[]) OR (c.system_prompt='' AND c.purpose=$3)) FOR SHARE OF c")
        .bind(id).bind(super::super::sources::markers(mechanism)).bind(purpose(mechanism))
        .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
    if !restore_call(
        tx,
        id,
        super::super::sources::markers(mechanism),
        &mut trace,
    )
    .await
    .map_err(storage)?
    {
        return Err(INVALID);
    }
    model_snapshot(tx, &mut trace, false).await?;
    Ok(trace)
}

pub(super) async fn model_snapshot(
    tx: &mut Tx<'_>,
    trace: &mut Value,
    managed: bool,
) -> Result<(), InferenceError> {
    if let Some(model) = trace["model"].as_i64() {
        let row:Option<(Value,Value)>=sqlx::query_as("SELECT
           jsonb_build_object('id',m.id,'code',m.code,'label',m.label,'model',m.llm_name),
           jsonb_build_object('model',m.llm_name,'provider',p.id,'endpoint',p.base_url,
              'catalog_code',p.catalog_code,'configuration',p.configuration,'capabilities',m.service_capabilities)
           FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
           WHERE m.id=$1 AND m.deleted_at IS NULL AND p.deleted_at IS NULL FOR SHARE OF m,p")
           .bind(model).fetch_optional(&mut **tx).await.map_err(storage)?;
        let Some((fields, mut binding)) = row else {
            return if managed { Ok(()) } else { Err(INVALID) };
        };
        if managed {
            // Python's benchmark binding predates the catalog-code component
            // of the MCP source proof. Keep historical benchmarks replayable.
            binding
                .as_object_mut()
                .ok_or(INVALID)?
                .remove("catalog_code");
        }
        let reference = trace["reference"].as_object_mut().ok_or(INVALID)?;
        reference.extend(fields.as_object().ok_or(INVALID)?.clone());
        reference.insert("binding".into(), json!(restore::fingerprint(&binding)));
    }
    Ok(())
}

pub(in crate::app::lab) fn capture_data(key: &str, call: &Value) -> Result<Value, InferenceError> {
    Ok(if key.ends_with("_executor") || key == "dispatcher" {
        call["capture"].clone()
    } else {
        let input = if key == "outcome_reflection" {
            structured(call["prompt"].as_str().ok_or(INVALID)?).ok_or(INVALID)?
        } else {
            call["prompt"].clone()
        };
        let output = output(call).and_then(|raw| case_output(key, raw)).ok_or(INVALID)?;
        let mut captured = json!({
        "fidelity":if input.is_string(){"context_requires_review"}else{"captured"},
        "input_data":input,"output":output,"llm":call["reference"],
        "prompts":{"system_prompt":call["system"]}});
        if key == "planner" && call["objective"].is_string() {
            captured["work_objective"] = call["objective"].clone()
        }
        captured
    })
}

pub(super) async fn capture(
    tx: &mut Tx<'_>,
    agent: i32,
    dataset: Uuid,
    args: &Value,
    call: Value,
    proof: Value,
) -> Result<Value, InferenceError> {
    let key = args["mechanism"].as_str().ok_or(INVALID)?;
    let mut captured = capture_data(key, &call)?;
    captured["captured_at"] = json!(chrono::Utc::now());
    captured["source_digest"] = proof["source"].clone();
    let info=sqlx::query_as("SELECT id,revision,name,parameters,configuration FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE")
        .bind(dataset).bind(key).fetch_one(&mut **tx).await.map_err(storage)?;
    let (input, expected, ready) = match restore::prepare(
        tx,
        key,
        info,
        &mut captured,
        &args["data"]["confirmation_token"],
    )
    .await?
    {
        Prepared::Confirmation(mut problem) => {
            problem["source_digest"] = proof["source"].clone();
            problem["dataset_revision"] = proof["revision"].clone();
            return Ok(problem);
        }
        Prepared::Case {
            input,
            output,
            readiness,
        } => (input, output, readiness),
    };
    let default = format!(
        "{} {}",
        key,
        args["data"]["source_id"].as_str().ok_or(INVALID)?
    );
    let name: String = args["data"]["name"]
        .as_str()
        .or(call["label"].as_str())
        .unwrap_or(&default)
        .trim()
        .chars()
        .take(400)
        .collect();
    if name.is_empty() {
        return Err(INVALID);
    }
    let work: Option<Uuid> = serde_json::from_value(call["work"].clone()).map_err(|_| INVALID)?;
    let id=sqlx::query_scalar("INSERT INTO lab_evaluation_cases(id,dataset_id,source_work_id,source_work_revision,name,enabled,readiness,input_data,expected_output,reference,source_capture)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,true,$5,$6,$7,$8,$9) RETURNING id")
        .bind(dataset).bind(work).bind(call["revision"].as_i64()).bind(name).bind(ready).bind(input).bind(expected)
        .bind(&call["reference"]).bind(captured).fetch_one(&mut **tx).await.map_err(storage)?;
    crate::app::lab::datasets::mcp::query(tx, key, LabRead::CaseGet, Some(id), None, agent, None)
        .await
}
