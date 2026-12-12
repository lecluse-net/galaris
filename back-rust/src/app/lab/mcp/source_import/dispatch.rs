//! Only fields exposed by the dispatcher capture contract leave the Work domain.
use super::*;
use crate::app::dispatch::DriverPolicy;

fn scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn message(item: &Value) -> Value {
    let sender = &item["sender"];
    json!({"id":scalar(&item["id"]),"text":item["text"].as_str().unwrap_or("").chars().take(10000).collect::<String>(),
      "time":item["time"].as_i64().unwrap_or_default(),"sender":{"id":scalar(&sender["id"]),
      "display_name":scalar(&sender["display_name"]),"agent_id":sender["agent_id"]}})
}

pub(super) async fn load(tx: &mut Tx<'_>, id: Uuid) -> Result<Value, InferenceError> {
    capture(tx, id, false).await
}

/// HTTP already checked the live Work-management scope. Global managers can
/// also capture historical work whose original agent or model has retired.
pub(in crate::app::lab) async fn from_managed_work(
    tx: &mut Tx<'_>,
    id: Uuid,
) -> Result<Value, InferenceError> {
    capture(tx, id, true).await
}

// Match the public DispatchResult projection. Old records can lack fields
// with defaults, and internal extensions must not leak into a shared case.
fn public_result(mut result: Value) -> Result<Value, InferenceError> {
    let mut output = json!({
        "contact_infos":[],"decision_inference":null,"prompt":"","system_prompt":"",
        "messages":[],"execution_time":0.0,"cost":0.0,"tools_used":[],"success":true,
        "driver_code":"","allowed_routes":[],"policy_notes":[],"pipeline_policy":{},
        "conversation_route_directive":null,
    });
    let mut decision = json!({
        "route":null,"effort":"standard","language":"en","reasoning":"",
        "organization":"direct","clarification_questions":[],
    });
    if !result["prompt"].is_string() || !result["decision"]["route"].is_string() {
        return Err(INVALID);
    }
    for (field, value) in result.as_object_mut().ok_or(INVALID)? {
        if output.get(field).is_some() {
            output[field.as_str()] = value.take();
        }
    }
    for (field, value) in result["decision"].as_object_mut().ok_or(INVALID)? {
        if decision.get(field).is_some() {
            decision[field.as_str()] = value.take();
        }
    }
    decision["language"] = json!(match decision["language"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "fr" => "fr",
        "zh" => "zh",
        _ => "en",
    });
    output["decision"] = decision;
    Ok(output)
}

async fn capture(tx: &mut Tx<'_>, id: Uuid, managed: bool) -> Result<Value, InferenceError> {
    let mut row:Value=sqlx::query_scalar("SELECT jsonb_build_object(
        'work',w.id,'revision',w.revision,'label',w.label,'dispatch',w.dispatch_result,
        'messages',w.messages,'input',jsonb_build_object(
            'version','dispatcher-input:v2','label',w.label,'objective',w.objective,'effort',w.effort,
            'forced_route',w.forced_route,'forced_effort',w.forced_effort,'auto_approve',w.auto_approve,
            'agent_id',w.agent_id,'message_platform',w.message_platform,'message_group_id',w.message_group_id,
            'parent_id',w.parent_id,'driver_code',coalesce(nullif(w.dispatch_result->>'driver_code',''),a.agent_driver,'internal'),
            'data',coalesce((SELECT jsonb_object_agg(k,v) FROM jsonb_each(
                CASE WHEN jsonb_typeof(w.data)='object' THEN w.data ELSE '{}'::jsonb END) AS d(k,v)
                WHERE k IN ('id','message_id','text','sender.id','sender.display_name','sender_is_ai','language')),'{}'::jsonb)))
        FROM work w LEFT JOIN LATERAL (
            SELECT id,agent_driver FROM agents WHERE id=w.agent_id AND deleted_at IS NULL FOR SHARE
        ) a ON true WHERE w.id=$1 AND w.deleted_at IS NULL
        AND ($2 OR a.id IS NOT NULL) AND w.dispatch_result->'decision' IS NOT NULL FOR SHARE OF w")
        .bind(id).bind(managed).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
    let mut input = row["input"].take();
    let result = row["dispatch"].take();
    let result = if managed {
        public_result(result)?
    } else {
        result
    };
    let defaults = DriverPolicy::for_driver(input["driver_code"].as_str()).map_err(|_| INVALID)?;
    let policy = &result["pipeline_policy"];
    input["pipeline_policy"] = json!({
        "use_planner":policy["use_planner"].as_bool().unwrap_or(defaults.use_planner),
        "uses_llm_calls":policy["uses_llm_calls"].as_bool().unwrap_or(defaults.uses_llm_calls),
        "execution_efforts":policy.get("execution_efforts").cloned().unwrap_or(json!(["standard","high"]))});
    let messages = row["messages"].take();
    let messages = messages.as_array().map(Vec::as_slice).unwrap_or_default();
    input["messages"] = json!(
        messages[messages.len().saturating_sub(20)..]
            .iter()
            .map(message)
            .collect::<Vec<_>>()
    );
    let prompt = result["prompt"].as_str().unwrap_or_default();
    let system = result["system_prompt"].as_str().unwrap_or_default();
    let mut model:Value=sqlx::query_scalar("SELECT jsonb_build_object('model',llm_id,'reference',
        jsonb_build_object('llm_call_id',id,'requested_model',requested_model,'effective_model',effective_model,
        'provider',provider_name)) FROM llm_calls WHERE work_id=$1 AND deleted_at IS NULL AND prompt=$2 AND system_prompt=$3
        ORDER BY created_at DESC,id DESC LIMIT 1 FOR SHARE")
        .bind(id).bind(prompt).bind(system).fetch_optional(&mut **tx).await.map_err(storage)?.unwrap_or(json!({"reference":{}}));
    trace::model_snapshot(tx, &mut model, managed).await?;
    row["reference"] = model["reference"].take();
    row["capture"] = json!({"input_data":input,"fidelity":"exact","output":result,
        "prompts":{"mode":"captured","prompt":prompt,"system_prompt":system},"llm":row["reference"]});
    Ok(row)
}
