//! Capture historical executor evidence without running the observed tools.
use super::*;
use std::collections::BTreeSet;

fn text<'a>(v: &'a Value, default: &'a str) -> &'a str {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}
fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn persona(v: &Value) -> Value {
    let name = format!(
        "{} {}",
        text(&v["first_name"], ""),
        text(&v["last_name"], "")
    );
    json!({"name":if name.trim().is_empty(){text(&v["code"],"Galaris agent")}else{name.trim()},
        "gender":"unspecified","job_title":text(&v["job_title"],"agent"),
        "personality":text(&v["personality"],"Direct and reliable"),
        "job_description":text(&v["job_description"],"Help the user with the available tools.")})
}

fn tool(name: &Value, args: &Value) -> Option<Value> {
    let name = text(name, "");
    if name.is_empty() {
        return None;
    }
    Some(json!({"name":name,"arguments":args.as_object().cloned().unwrap_or_default()}))
}

fn extract(result: &Value, calls: &[Value]) -> Vec<Value> {
    let mut tools: Vec<_> = items(&result["messages"])
        .iter()
        .filter(|v| v["type"] == "tool")
        .filter_map(|v| tool(&v["tool_name"], &v["tool_arguments"]))
        .collect();
    if tools.is_empty() {
        tools.extend(
            calls
                .iter()
                .flat_map(|c| items(&c["tool_calls"]))
                .filter_map(|v| tool(&v["name"], &v["arguments"])),
        );
    }
    tools
}

fn action(tools: &[Value], work: bool, process: bool) -> &'static str {
    let has = |name: &str| tools.iter().any(|t| t["name"] == name);
    if has("work_submit")
        || tools
            .iter()
            .any(|v| v["name"] == "work_run" && v["arguments"]["agent_id"].is_null())
        || tools.is_empty() && work
    {
        "start_work"
    } else if has("process_start_conversation") || tools.is_empty() && process {
        "start_process"
    } else if has("work_get") || has("work_status") {
        "read_status"
    } else if tools.is_empty() {
        "reply"
    } else {
        "use_tool"
    }
}

async fn work(tx: &mut Tx<'_>, id: Uuid) -> Result<Value, InferenceError> {
    let mut row:Value=sqlx::query_scalar("SELECT jsonb_build_object('label',w.label,'revision',w.revision,
        'objective',w.objective,'status',w.status,'language',w.data->>'language','driver',a.agent_driver,
        'execution_result',w.execution_result,'agent',jsonb_build_object('first_name',a.first_name,
        'last_name',a.last_name,'code',a.code,'job_title',a.job_title,'personality',a.personality,
        'job_description',a.job_description))
        FROM work w JOIN agents a ON a.id=w.agent_id WHERE w.id=$1 AND w.deleted_at IS NULL
        AND a.deleted_at IS NULL FOR SHARE OF w,a").bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
    crate::app::work::result_content::hydrate(tx, id, &mut row["execution_result"])
        .await.map_err(storage)?;
    work_projection(&row, id)
}

pub(in crate::app::lab) fn work_projection(row: &Value, id: Uuid) -> Result<Value, InferenceError> {
    let result = &row["execution_result"];
    let message = text(&result["prompt"], text(&row["objective"], ""));
    if result.as_object().is_none_or(Map::is_empty) || message.is_empty() {
        return Err(INVALID);
    }
    let tools = extract(result, &[]);
    let names: BTreeSet<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let input = json!({"message":message,"language":text(&row["language"],"en"),"agent":persona(&row["agent"]),"available_tools":names});
    let reference = json!({"source_kind":"work","observed_status":row["status"],"driver":row["driver"],"source_id":id});
    let output = json!({"action":action(&tools,false,false),"response":text(&result["result"],""),"tool_calls":tools});
    // Exclude the worker's private checkpoint, raw tool results and lease data.
    Ok(
        json!({"work":id,"revision":row["revision"],"label":row["label"],"reference":reference,
        "capture":{"fidelity":"exact","missing_input_fields":[],"input_data":input,"output":output,
        "source":{"work":{"uri":format!("galaris://work/{id}"),"revision":row["revision"],"label":row["label"],
        "objective":row["objective"],"status":row["status"]},"agent":input["agent"]}}}),
    )
}

pub(super) async fn load(tx: &mut Tx<'_>, key: &str, id: Uuid) -> Result<Value, InferenceError> {
    if key == "work_executor" {
        return work(tx, id).await;
    }
    // Source inspection has already required the global management scope and
    // both read capabilities. Reuse the same bounded exports as supervision.
    let voice = key == "voice_executor";
    let raw = if voice {
        Box::pin(crate::app::voice::inspect_turn(tx, None, None, id)).await?
    } else {
        Box::pin(crate::app::conversation::inspect_round(tx, None, None, id)).await?
    };
    let snapshot: Value = serde_json::from_str(&raw).map_err(|_| INVALID)?;
    conversation(&snapshot, voice, id)
}

pub(in crate::app::lab) fn conversation(snapshot: &Value, voice: bool, id: Uuid) -> Result<Value, InferenceError> {
    let execution = &snapshot[if voice { "turn" } else { "round" }];
    let room = &snapshot[if voice { "session" } else { "room" }];
    let messages = items(&snapshot["messages"]);
    let joined = |role: &str| {
        messages
            .iter()
            .filter(|m| m["role"] == role)
            .map(|m| text(&m["text"], ""))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let (message, response, language, when, channel, room_id) = if voice {
        (
            text(
                &execution["effective_objective"],
                text(&execution["transcript"], ""),
            )
            .to_owned(),
            text(&execution["assistant_response"], "").to_owned(),
            text(&room["language"], "en"),
            &execution["started_at"],
            text(&room["transport_kind"], "voice"),
            &room["room_id"],
        )
    } else {
        (
            joined("input"),
            joined("output"),
            text(&execution["language"], "en"),
            &execution["created_at"],
            messages
                .iter()
                .find_map(|m| m["platform"].as_str())
                .unwrap_or("messenger"),
            &room["id"],
        )
    };
    if message.is_empty() && !voice {
        return Err(INVALID);
    }
    let calls = items(&snapshot["llm_calls"]);
    let tools = extract(&execution["execution_result"], calls);
    let links = items(&snapshot["work_links"]);
    let linked = links
        .iter()
        .filter_map(|link| link["work_id"].as_str())
        .map(|s| format!("- {s}"))
        .collect::<Vec<_>>()
        .join("\n");
    let processes:Vec<_>=tools.iter().filter(|t|t["name"]=="process_start_conversation"&&!t["arguments"]["workflow_id"].is_null())
        .map(|t|json!({"workflow_id":t["arguments"]["workflow_id"],"observed_input":t["arguments"].get("input").cloned().unwrap_or(json!({}))})).collect();
    let input = json!({"message":message,"language":language,"agent":persona(&snapshot["agent"]),
        "datetime":text(when,""),"channel":channel,"room_id":text(room_id,""),
        "linked_work":if linked.is_empty(){"- none"}else{linked.as_str()},"available_processes":processes});
    let output = json!({"action":action(&tools,!links.is_empty(),!items(&snapshot["process_links"]).is_empty()),"response":response,"tool_calls":tools});
    let reference = json!({"source_kind":if voice{"voice"}else{"conversation"},"source_id":id,"observed_status":execution["status"],
        "llm_calls":calls.iter().map(|c|json!({"id":c["id"],"model":text(&c["effective_model"],text(&c["requested_model"],"")),"status":c["status"]})).collect::<Vec<_>>()});
    Ok(
        json!({"label":if message.is_empty(){format!("Voice turn {id}")}else{message.chars().take(400).collect::<String>()},
        "reference":reference,"capture":{"fidelity":if message.is_empty(){"partial"}else{"exact"},
        "missing_input_fields":if message.is_empty(){vec!["message"]}else{vec![]},"input_data":input,"output":output,"source":snapshot}}),
    )
}

#[test]
fn executor_evidence_prefers_actual_tools_and_distinguishes_missing_voice_input() {
    let id = Uuid::new_v4();
    let mut snapshot = json!({"messages":[{"role":"input","text":"Check"},{"role":"input","text":"calendar"},{"role":"output","text":"Done"}],
        "round":{"execution_result":{"messages":[{"type":"tool","tool_name":"work_get","tool_arguments":{"work_id":"sample"}}]}},
        "llm_calls":[{"tool_calls":[{"name":"work_submit"}]}]});
    let captured = conversation(&snapshot, false, id).unwrap();
    assert_eq!(
        captured["capture"]["input_data"]["message"],
        "Check\n\ncalendar"
    );
    assert_eq!(captured["capture"]["output"]["action"], "read_status");
    assert_eq!(captured["capture"]["output"]["response"], "Done");
    snapshot["messages"] = json!([]);
    assert!(conversation(&snapshot, false, id).is_err());
    let partial = conversation(&snapshot, true, id).unwrap();
    assert_eq!(partial["capture"]["fidelity"], "partial");
    assert_eq!(partial["capture"]["output"]["action"], "start_work");
}
