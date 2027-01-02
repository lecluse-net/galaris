use super::super::datasets::{
    self,
    commands::restore::{self, Prepared},
    store::{self, imports::{self, CapturedCase}},
};
use super::*;
pub(in crate::app::lab) mod dispatch;
pub(in crate::app::lab) mod executor;
pub(in crate::app::lab) mod trace;
use sha2::{Digest, Sha256};
use uuid::Uuid;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Lab capture source.");
type Tx<'a> = Transaction<'a, Postgres>;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["mechanism","dataset_id","data","invocation_key"],"properties":{
      "mechanism":{"enum":["work_executor","voice_executor","conversation_executor","dispatcher","topic_classification","goal_tracking","planner","outcome_reflection"],"type":"string"},"dataset_id":{"type":"string","format":"uuid"},
      "invocation_key":{"type":"string","minLength":1,"maxLength":200},
      "data":{"type":"object","additionalProperties":false,"required":["source_kind","source_id"],"properties":{
        "source_kind":{"enum":["work","messenger_message","llm_call","conversation_round","voice_turn"],"type":"string"},"source_id":{"type":"string","format":"uuid"},
        "name":{"type":["string","null"],"maxLength":400},"confirmation_token":{"type":["string","null"],"minLength":64,"maxLength":64}
      }}
    }})
}

struct Source {
    dataset: Uuid,
    journal: Value,
    proof: Value,
    target: Option<imports::Target>,
}

async fn source(tx: &mut Tx<'_>, args: &Value, capture: bool) -> Result<Source, InferenceError> {
    let mechanism = args["mechanism"].as_str().ok_or(INVALID)?;
    let call = match (mechanism, args["data"]["source_kind"].as_str()) {
        ("work_executor", Some("work"))
        | ("conversation_executor", Some("conversation_round"))
        | ("voice_executor", Some("voice_turn")) => false,
        ("topic_classification", Some("messenger_message")) | ("dispatcher", Some("work")) => false,
        ("planner" | "goal_tracking" | "outcome_reflection", Some("llm_call" | "work")) => true,
        _ => return Err(INVALID),
    };
    let dataset: Uuid = serde_json::from_value(args["dataset_id"].clone()).map_err(|_| INVALID)?;
    let target: Uuid =
        serde_json::from_value(args["data"]["source_id"].clone()).map_err(|_| INVALID)?;
    // Approval and replay only need the revision. For publication load the
    // frozen target in that same lock acquisition.
    let (revision, destination) = if capture && mechanism != "topic_classification" {
        let info = imports::lock_target(tx, dataset, mechanism)
            .await
            .map_err(storage)?
            .ok_or(INVALID)?;
        (info.1, Some(info))
    } else {
        let (_, revision) = store::lock_dataset(tx, mechanism, dataset, false)
            .await
            .map_err(storage)?
            .ok_or(INVALID)?;
        (revision, None)
    };
    let journal: Value = if mechanism.ends_with("_executor") {
        Box::pin(executor::load(tx, mechanism, target)).await?
    } else if mechanism == "dispatcher" {
        dispatch::load(tx, target).await?
    } else if call {
        if args["data"]["source_kind"] == "work" {
            trace::from_work(tx, mechanism, target).await?
        } else {
            trace::load(tx, mechanism, target).await?
        }
    } else {
        sqlx::query_scalar(include_str!("source_import.sql"))
            .bind(target)
            .bind(false)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or(INVALID)?
    };
    let bytes = operation::serialized(&journal);
    Ok(Source {
        dataset,
        journal,
        proof: json!({"eligible":true,"revision":revision,"source":hex::encode(Sha256::digest(bytes))}),
        target: destination,
    })
}

#[cfg(test)]
pub(in crate::app::lab) async fn capture_fixture(
    tx: &mut Tx<'_>,
    args: &Value,
) -> Result<Value, InferenceError> {
    let before = snapshot(tx, args, None).await?;
    capture(tx, args, &before).await
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    args: &Value,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let Some(result) = prior else {
        return source(tx, args, false).await.map(|s| s.proof);
    };
    // receipt() has matched this invocation and its arguments. The Lab
    // service and source-inspection grants are checked on each replay.
    // Recheck the identity and visibility, not today's journal contents.
    let mechanism = args["mechanism"].as_str().ok_or(INVALID)?;
    let dataset = serde_json::from_value(args["dataset_id"].clone()).map_err(|_| INVALID)?;
    let (_, revision) = store::lock_dataset(tx, mechanism, dataset, false)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    let target: Uuid =
        serde_json::from_value(args["data"]["source_id"].clone()).map_err(|_| INVALID)?;
    let check = match args["data"]["source_kind"].as_str() {
        Some("work") => Some("SELECT w.id FROM work w JOIN agents a ON a.id=w.agent_id
            WHERE w.id=$1 AND w.deleted_at IS NULL AND a.deleted_at IS NULL FOR SHARE OF w,a"),
        Some("messenger_message") => Some("SELECT m.id FROM messenger_messages m
            JOIN connections c ON c.id=m.connection_id JOIN agents a ON a.id=c.agent_id
            WHERE m.id=$1 AND c.active AND a.deleted_at IS NULL AND m.deleted_at IS NULL FOR SHARE OF m,c,a"),
        Some("llm_call") => Some("SELECT c.id FROM llm_calls c WHERE c.id=$1 AND c.deleted_at IS NULL
            AND (c.work_id IS NULL OR EXISTS (SELECT FROM work w WHERE w.id=c.work_id AND w.deleted_at IS NULL
                FOR SHARE)) FOR SHARE OF c"),
        Some("voice_turn") => {
            Box::pin(crate::app::voice::inspect_turn(tx, None, None, target)).await?;
            None
        }
        Some("conversation_round") => {
            Box::pin(crate::app::lab::round_requests::inspect_round(tx, None, None, target)).await?;
            None
        }
        _ => return Err(INVALID),
    };
    if let Some(sql) = check {
        sqlx::query(sql)
            .bind(target)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or(InferenceError::Forbidden)?;
    }
    if result["code"] == "dataset_parameters_mismatch" {
        return Ok(
            json!({"eligible":true,"revision":result["dataset_revision"],"source":result["source_digest"]}),
        );
    }
    let id: Uuid = serde_json::from_value(result["id"].clone()).map_err(|_| INVALID)?;
    let (source, revision): (String, i32) = sqlx::query_as(
        "SELECT source_capture->>'source_digest',
                coalesce((source_capture->>'import_dataset_revision')::integer,$3)
         FROM lab_evaluation_cases WHERE id=$1 AND dataset_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .bind(dataset)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(InferenceError::Forbidden)?;
    Ok(json!({"eligible":true,"revision":revision,"source":source}))
}

pub(super) async fn capture(
    tx: &mut Tx<'_>,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let Source { dataset, journal, proof, target } = source(tx, args, true).await?;
    if &proof != before {
        return Err(InferenceError::Forbidden);
    }
    if let Some(info) = target {
        return Box::pin(trace::capture(tx, info, args, journal, proof)).await;
    }
    let mut draft = topic_case(
        journal,
        &args["data"]["source_id"],
        args["data"]["name"].as_str(),
    )?;
    draft.captured["source_digest"] = proof["source"].clone();
    draft.captured["import_dataset_revision"] = proof["revision"].clone();
    let row = draft.insert(tx, dataset, "topic_classification", None)
        .await
        .map_err(storage)?
        .ok_or(INVALID)?;
    datasets::mcp::response(row)
}
pub(in crate::app::lab) fn topic_case(
    mut journal: Value,
    source: &Value,
    requested: Option<&str>,
) -> Result<CapturedCase, InferenceError> {
    let mut messages = vec![];
    let mut texts = vec![];
    let mut context = vec![];
    for entry in journal["messages"].as_array_mut().ok_or(INVALID)? {
        let mut message = entry
            .as_object_mut()
            .ok_or(INVALID)?
            .remove("message")
            .ok_or(INVALID)?;
        messages.push(message.clone());
        texts.push(
            message
                .as_object_mut()
                .ok_or(INVALID)?
                .remove("text")
                .ok_or(INVALID)?,
        );
        context.push(message);
    }
    let previous = &journal["previous_topics"];
    let initial=previous.get(0).map(|p|json!({"title":p["topic_title"],"description":p["topic_description"],"keywords":p["topic_keywords"]}));
    let name = if let Some(value) = requested {
        value.trim().to_owned()
    } else {
        let label = [
            &journal["platform"],
            &journal["room_id"],
            texts.last().ok_or(INVALID)?,
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join(" · ");
        if label.chars().count() > 400 {
            format!(
                "{}…",
                label.chars().take(399).collect::<String>().trim_end()
            )
        } else {
            label
        }
    };
    if name.is_empty() {
        return Err(INVALID);
    }
    let input = json!({"variable_value":texts,"context":{"message_context":context,"initial_topic":initial}});
    let reference = json!({"source_kind":"messenger_message","source_id":source,"platform":journal["platform"]});
    let captured = json!({"captured_at":chrono::Utc::now(),"fidelity":"exact_input_without_reference_output","reference_output_available":false,
       "input_data":{"messages":messages,"initial_topic":initial},"ecosystem":{
        "conversation":{"connection_id":journal["connection_id"],"platform":journal["platform"],"room_id":journal["room_id"]},
        "target_journal_message_id":reference["source_id"],"history_truncated":journal["history_truncated"],"messages":journal["messages"],
        "previous_topics":previous,"current_topic_provenance":if initial.is_some(){"latest_prior_scoped_work"}else{"unavailable"}}});
    Ok(CapturedCase {
        readiness: "draft",
        work: None,
        revision: None,
        name,
        input,
        output: json!({"topics":vec!["";texts.len()]}),
        reference,
        captured,
    })
}
