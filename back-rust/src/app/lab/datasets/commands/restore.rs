//! Restore captured evidence without contacting the source or a model.
use super::super::case_edit;
use super::*;
use crate::app::lab::mcp::operation::serialized;

pub(in crate::app::lab) fn fingerprint(value: &Value) -> String {
    // Existing confirmation tokens use sorted JSON with ASCII escapes.
    use std::fmt::Write;
    let mut encoded = String::new();
    for ch in serialized(value).chars() {
        if ch < '\u{7f}' {
            encoded.push(ch)
        } else {
            for word in ch.encode_utf16(&mut [0; 2]) {
                write!(encoded, "\\u{word:04x}").expect("String");
            }
        }
    }
    hex::encode(Sha256::digest(encoded))
}

pub(super) async fn source(
    tx: &mut Tx<'_>,
    key: &str,
    id: Uuid,
    args: &Value,
) -> Result<Option<Value>, InferenceError> {
    let (dataset,revision,name,raw,config,mut capture):(Uuid,i32,String,Value,Value,Value)=sqlx::query_as(
        "SELECT d.id,d.revision,d.name,d.parameters,d.configuration,c.source_capture
         FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
         WHERE c.id=$1 AND c.revision=$2 AND d.mechanism=$3 AND c.deleted_at IS NULL AND d.deleted_at IS NULL FOR UPDATE")
        .bind(id).bind(args["revision"].as_i64().ok_or(INVALID)?).bind(key).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
    let (input, output, readiness) = match prepare(
        tx,
        key,
        (dataset, revision, name, raw, config),
        &mut capture,
        &args["confirmation_token"],
    )
    .await?
    {
        Prepared::Confirmation(info) => return Ok(Some(info)),
        Prepared::Case {
            input,
            output,
            readiness,
        } => (input, output, readiness),
    };
    let reference = capture
        .get("llm")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or(json!({}));
    sqlx::query("UPDATE lab_evaluation_cases SET input_data=$2,expected_output=$3,reference=$4,source_capture=$5,readiness=$6,revision=revision+1,updated_by=NULL,updated_at=now() WHERE id=$1")
        .bind(id).bind(input).bind(output).bind(reference).bind(capture).bind(readiness)
        .execute(&mut **tx).await.map_err(storage)?;
    Ok(None)
}

pub(in crate::app::lab) enum Prepared {
    Confirmation(Value),
    Case {
        input: Value,
        output: Value,
        readiness: &'static str,
    },
}

pub(in crate::app::lab) async fn prepare(
    tx: &mut Tx<'_>,
    key: &str,
    dataset: (Uuid, i32, String, Value, Value),
    capture: &mut Value,
    confirmation: &Value,
) -> Result<Prepared, InferenceError> {
    prepare_case(tx, key, dataset, capture, confirmation, Purpose::Command).await
}

pub(in crate::app::lab) async fn prepare_import(
    tx: &mut Tx<'_>,
    key: &str,
    dataset: (Uuid, i32, String, Value, Value),
    capture: &mut Value,
    confirmation: &Value,
) -> Result<Prepared, InferenceError> {
    prepare_case(tx, key, dataset, capture, confirmation, Purpose::Import).await
}

#[derive(PartialEq)]
pub(in crate::app::lab::datasets) enum Purpose {
    Command,
    Import,
    Restore,
}

pub(in crate::app::lab::datasets) async fn prepare_case(
    tx: &mut Tx<'_>,
    key: &str,
    (dataset, revision, name, raw, config): (Uuid, i32, String, Value, Value),
    capture: &mut Value,
    confirmation: &Value,
    purpose: Purpose,
) -> Result<Prepared, InferenceError> {
    // Text traces are imported as drafts. An HTTP restore checks the captured
    // parameters before requiring the input to be runnable.
    let restoring = purpose == Purpose::Restore;
    let text = capture["input_data"].is_string() && matches!(key, "planner" | "goal_tracking");
    let partial = !restoring
        && (text
            || (key == "voice_executor"
                && capture["fidelity"] == "partial"
                && capture["input_data"]["message"] == ""));
    let empty = json!({});
    let native = if text || (restoring && !capture["input_data"].is_object()) {
        &empty
    } else {
        &capture["input_data"]
    };
    let parameters = edit::parameters(key, raw).map_err(|_| INVALID)?;
    let mechanism = edit::MECHANISMS
        .iter()
        .find(|m| m["key"] == key)
        .ok_or(INVALID)?;
    let fields = |kind: &str| -> Result<Value, InferenceError> {
        let names = mechanism["contract"][kind]["properties"]
            .as_object()
            .ok_or(INVALID)?;
        let mut selected = json!({});
        for (k, v) in native.as_object().ok_or(INVALID)? {
            if names.contains_key(k) {
                selected[k] = v.clone();
            }
        }
        Ok(selected)
    };
    let mut context = fields("context_schema")?;
    let mut subset = fields("parameters_schema")?;
    if key == "work_analysis" && subset["agent_configuration"].is_null() {
        subset["agent_configuration"] = json!({});
    }
    let mut observed = edit::parameters(key, subset.clone()).map_err(|_| INVALID)?;
    observed
        .as_object_mut()
        .ok_or(INVALID)?
        .retain(|k, _| subset.get(k).is_some());
    let source = native;
    let messages = |key: &str| -> Result<(Value, Value), InferenceError> {
        let mut metadata = match source.get(key) {
            Some(values) => values.as_array().ok_or(INVALID)?.clone(),
            None if restoring => vec![],
            None => return Err(INVALID),
        };
        let mut texts = Vec::with_capacity(metadata.len());
        for item in &mut metadata {
            let text = item.as_object_mut().ok_or(INVALID)?.remove("text");
            texts.push(match text {
                Some(value) => value,
                None if restoring => json!(""),
                None => return Err(INVALID),
            });
        }
        Ok((Value::Array(texts), Value::Array(metadata)))
    };
    let variable = match key {
        "planner" if text && !restoring => {
            capture.get("work_objective").cloned().unwrap_or(json!(""))
        }
        "dispatcher" | "planner" => source.get("objective").cloned().unwrap_or(json!("")),
        "memory_extraction" => {
            let (texts, speakers) = messages("current")?;
            context["speaker_context"] = speakers;
            if source["source_kind"] == "work" {
                let trace = if restoring && source.get("work_trace").is_none() {
                    json!({})
                } else {
                    source["work_trace"].clone()
                };
                json!({"work_trace":trace,"messages":texts})
            } else {
                texts
            }
        }
        "work_executor" | "conversation_executor" | "voice_executor" => {
            source.get("message").cloned().unwrap_or(json!(""))
        }
        "work_analysis" => {
            let mut dossier = source.clone();
            dossier
                .as_object_mut()
                .ok_or(INVALID)?
                .retain(|k, _| parameters.get(k).is_none());
            dossier
        }
        "outcome_reflection" => {
            json!({"terminal_status":source.get("terminal_status").cloned().unwrap_or(json!("")),
          "normalized_error":source.get("normalized_error").cloned().unwrap_or(json!("")),
          "final_result":source.get("final_result").cloned().unwrap_or(json!("")),
          "observations":source.get("observations").cloned().unwrap_or(json!([]))})
        }
        "goal_tracking" => source
            .get("cycle_result")
            .cloned()
            .unwrap_or(json!({"status":"","result":""})),
        "topic_classification" => {
            let (texts, metadata) = messages("messages")?;
            context["message_context"] = metadata;
            texts
        }
        _ => return Err(INVALID),
    };
    let input = json!({"variable_value":variable,"context":context});
    let oracle = if key == "dispatcher" && (restoring || capture["output"]["decision"].is_object())
    {
        capture["output"]["decision"].clone()
    } else {
        capture["output"].clone()
    };
    let (input, output) = if restoring {
        (
            input,
            case_edit::validate_output(key, oracle).map_err(|_| INVALID)?,
        )
    } else {
        let input = serde_json::from_value(input).map_err(|_| INVALID)?;
        // Work and conversation use different variable shapes. Validate an
        // incoming draft against the observed kind before asking for confirmation
        // of any mismatch. Keep the frozen dataset parameters for the token.
        let validation = if purpose == Purpose::Import && key == "memory_extraction" {
            let mut source = parameters.clone();
            source["source_kind"] = native["source_kind"].clone();
            source
        } else {
            parameters.clone()
        };
        case_edit::validate_input(key, input, oracle, &validation, partial).map_err(|_| INVALID)?
    };
    // Plan.bounded_tree applies to all captured outputs, including restores
    // that would otherwise require confirmation of a dataset mismatch.
    case_edit::check_plan(tx, key, &output)
        .await
        .map_err(|_| INVALID)?;
    let mut differences = vec![];
    for (field, value) in observed.as_object().ok_or(INVALID)? {
        if &parameters[field] != value {
            differences
                .push(json!({"name":field,"source_value":value,"dataset_value":parameters[field]}));
        }
    }
    let prompt = &capture["prompts"]["system_prompt"];
    let current = super::super::preview::system(key, &config);
    if prompt.as_str().is_some_and(|s| !s.is_empty()) && prompt.as_str() != current.as_deref() {
        differences.push(json!({"name":"system_prompt","scope":"configuration","source_value":prompt,"dataset_value":current}));
    }
    if !differences.is_empty() {
        let token = fingerprint(
            &json!({"dataset":dataset,"revision":revision,"input":input,"expected":output,"parameters":parameters,"configuration":config,"differences":differences,"source_parameters":observed}),
        );
        if confirmation.as_str() != Some(token.as_str()) {
            return Ok(Prepared::Confirmation(
                json!({"code":"dataset_parameters_mismatch","dataset_id":dataset,"dataset_name":name,"differences":differences,"confirmation_token":token}),
            ));
        }
        capture["parameter_confirmation"] =
            json!({"dataset_revision":revision,"differences":differences});
    } else if restoring && key != "dispatcher" {
        case_edit::validate_variable(key, &variable, &context).map_err(|_| INVALID)?;
        if key == "memory_extraction" {
            case_edit::memory::resolve(&variable, &context, &parameters).map_err(|_| INVALID)?;
        }
    }
    Ok(Prepared::Case {
        input,
        output,
        readiness: if partial || !differences.is_empty() {
            "draft"
        } else {
            "ready"
        },
    })
}
