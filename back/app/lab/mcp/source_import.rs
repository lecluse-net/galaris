use super::super::datasets::commands::restore::{self, Prepared};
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

async fn source(tx: &mut Tx<'_>, args: &Value) -> Result<(Uuid, Value, Value), InferenceError> {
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
    let revision:i32=sqlx::query_scalar("SELECT revision FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE")
        .bind(dataset).bind(mechanism).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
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
    if bytes.len() > 1_000_000 {
        return Err(INVALID);
    }
    Ok((
        dataset,
        journal,
        json!({"eligible":true,"revision":revision,"source":hex::encode(Sha256::digest(bytes))}),
    ))
}

#[cfg(test)]
pub(in crate::app::lab) async fn capture_fixture(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let before = snapshot(tx, args, None).await?;
    capture(tx, agent, args, &before).await
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    args: &Value,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let (dataset, _, proof) = source(tx, args).await?;
    if let Some(result) = prior {
        if result["code"] == "dataset_parameters_mismatch" {
            if result["source_digest"] != proof["source"]
                || result["dataset_revision"] != proof["revision"]
            {
                return Err(InferenceError::Forbidden);
            }
            return Ok(proof);
        }
        let id: Uuid = serde_json::from_value(result["id"].clone()).map_err(|_| INVALID)?;
        let saved:String=sqlx::query_scalar("SELECT source_capture->>'source_digest' FROM lab_evaluation_cases WHERE id=$1 AND dataset_id=$2 AND revision=$3 AND deleted_at IS NULL FOR SHARE")
            .bind(id).bind(dataset).bind(result["revision"].as_i64().ok_or(INVALID)?).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        if proof["source"] != saved {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(proof)
}

pub(super) async fn capture(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let (dataset, journal, proof) = source(tx, args).await?;
    if &proof != before {
        return Err(InferenceError::Forbidden);
    }
    if args["mechanism"] != "topic_classification" {
        return Box::pin(trace::capture(tx, agent, dataset, args, journal, proof)).await;
    }
    let TopicCase {
        name,
        input,
        output,
        reference,
        mut captured,
    } = topic_case(
        journal,
        &args["data"]["source_id"],
        args["data"]["name"].as_str(),
    )?;
    captured["source_digest"] = proof["source"].clone();
    let id=sqlx::query_scalar("INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,input_data,expected_output,reference,source_capture)
        VALUES(gen_random_uuid(),$1,$2,true,'draft',$3,$4,$5,$6) RETURNING id")
        .bind(dataset).bind(name).bind(input).bind(output).bind(reference).bind(captured).fetch_one(&mut **tx).await.map_err(storage)?;
    super::super::datasets::mcp::query(
        tx,
        "topic_classification",
        LabRead::CaseGet,
        Some(id),
        None,
        agent,
        None,
    )
    .await
}

pub(in crate::app::lab) struct TopicCase {
    pub name: String,
    pub input: Value,
    pub output: Value,
    pub reference: Value,
    pub captured: Value,
}

pub(in crate::app::lab) fn topic_case(
    mut journal: Value,
    source: &Value,
    requested: Option<&str>,
) -> Result<TopicCase, InferenceError> {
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
        if label.chars().count() > 96 {
            format!("{}…", label.chars().take(95).collect::<String>().trim_end())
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
    Ok(TopicCase {
        name,
        input,
        output: json!({"topics":vec!["";texts.len()]}),
        reference,
        captured,
    })
}
