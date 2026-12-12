use super::*;
use chrono::{DateTime, Utc};
use serde::Deserialize;

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["data"],"properties":{"data":{
      "type":"object","additionalProperties":false,"required":["agent_id","connection_id","user_id","date_from","date_to"],
      "properties":{"agent_id":{"type":"integer","minimum":1},"connection_id":{"type":"integer","minimum":1},
      "user_id":{"type":"string","minLength":1,"maxLength":512},"date_from":{"type":"string","format":"date-time"},
      "date_to":{"type":"string","format":"date-time"},"name":{"type":["string","null"],"maxLength":400},
      "confirmation_token":{"type":["string","null"],"minLength":64,"maxLength":64}}}}})
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    agent_id: i32,
    connection_id: i32,
    user_id: String,
    date_from: DateTime<Utc>,
    date_to: DateTime<Utc>,
    name: Option<String>,
    confirmation_token: Option<String>,
}
pub(super) async fn preview(
    tx: &mut Transaction<'_, Postgres>,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let invalid = InferenceError::InvalidRequest("Invalid Lab message range");
    let range: Range =
        serde_json::from_value(args.get("data").ok_or(invalid)?.clone()).map_err(|_| invalid)?;
    if args.len() != 1
        || range.date_from > range.date_to
        || range.agent_id <= 0
        || range.connection_id <= 0
        || !(1..=512).contains(&range.user_id.chars().count())
        || range.name.is_some_and(|s| s.chars().count() > 400)
        || range
            .confirmation_token
            .is_some_and(|s| s.chars().count() != 64)
    {
        return Err(invalid);
    }
    sqlx::query("SELECT c.id FROM public.connections c JOIN public.agents a ON c.agent_id=a.id WHERE c.id=$1 AND a.id=$2 AND a.deleted_at IS NULL AND c.active FOR SHARE")
        .bind(range.connection_id).bind(range.agent_id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let (total, messages): (i64, Value) = sqlx::query_as(include_str!("topic_range.sql"))
        .bind(range.connection_id)
        .bind(&range.user_id)
        .bind(range.date_from)
        .bind(range.date_to)
        .bind(range.agent_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(
        json!({"agent_id":range.agent_id,"connection_id":range.connection_id,"user_id":range.user_id,
        "date_from":range.date_from,"date_to":range.date_to,"total_count":total,"truncated":total>500,"messages":messages}),
    )
}

use sha2::{Digest, Sha256};
use uuid::Uuid;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("A full, non-empty message range is required.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
async fn source(
    tx: &mut Transaction<'_, Postgres>,
    args: &Value,
) -> Result<(Uuid, Value, Value), InferenceError> {
    let dataset: Uuid = serde_json::from_value(args["dataset_id"].clone()).map_err(|_| INVALID)?;
    let revision:i32=sqlx::query_scalar("SELECT revision FROM lab_evaluation_datasets WHERE id=$1 AND mechanism='topic_classification' AND deleted_at IS NULL FOR UPDATE")
        .bind(dataset).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(INVALID)?;
    let range = preview(tx, json!({"data":args["data"]}).as_object().ok_or(INVALID)?).await?;
    if range["truncated"] != false || range["total_count"] == 0 {
        return Err(INVALID);
    }
    let bytes = super::operation::serialized(&range);
    if bytes.len() > 1_000_000 {
        return Err(INVALID);
    }
    let proof = json!({"eligible":true,"dataset":dataset,"revision":revision,"range":hex::encode(Sha256::digest(bytes))});
    Ok((dataset, range, proof))
}
pub(super) async fn snapshot(
    tx: &mut Transaction<'_, Postgres>,
    args: &Value,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let (dataset, range, proof) = source(tx, args).await?;
    if let Some(previous) = prior {
        let case: Uuid = serde_json::from_value(previous["id"].clone()).map_err(|_| INVALID)?;
        let saved:Value=sqlx::query_scalar("SELECT source_capture->'messages' FROM lab_evaluation_cases WHERE id=$1 AND dataset_id=$2 AND revision=$3 AND deleted_at IS NULL FOR SHARE")
            .bind(case).bind(dataset).bind(previous["revision"].as_i64().ok_or(INVALID)?).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        if saved != range["messages"] {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(proof)
}
pub(super) async fn capture(
    tx: &mut Transaction<'_, Postgres>,
    caller: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let (dataset, range, proof) = source(tx, args).await?;
    if &proof != before {
        return Err(InferenceError::Forbidden);
    }
    let mut filter = args["data"].clone();
    let name = if let Some(value) = filter
        .as_object_mut()
        .ok_or(INVALID)?
        .remove("name")
        .filter(|v| !v.is_null())
    {
        value.as_str().ok_or(INVALID)?.trim().to_owned()
    } else {
        let agent = range["agent_id"].as_i64().ok_or(INVALID)?;
        let label: String = sqlx::query_scalar(
            "SELECT trim(concat_ws(' ',first_name,last_name)) FROM agents WHERE id=$1",
        )
        .bind(agent)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
        format!(
            "{} · {} · {} → {}",
            label,
            range["user_id"].as_str().ok_or(INVALID)?,
            range["date_from"]
                .as_str()
                .ok_or(INVALID)?
                .chars()
                .take(10)
                .collect::<String>(),
            range["date_to"]
                .as_str()
                .ok_or(INVALID)?
                .chars()
                .take(10)
                .collect::<String>()
        )
        .chars()
        .take(400)
        .collect()
    };
    if name.is_empty() {
        return Err(INVALID);
    }
    filter
        .as_object_mut()
        .ok_or(INVALID)?
        .remove("confirmation_token");
    let (input, expected, captured) = case_data(&range, filter)?;
    let id=sqlx::query_scalar("INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness,input_data,expected_output,reference,source_capture)
        VALUES(gen_random_uuid(),$1,$2,true,'draft',$3,$4,'{\"source_kind\":\"messenger_message_range\"}',$5) RETURNING id")
        .bind(dataset).bind(name).bind(input).bind(expected).bind(captured).fetch_one(&mut **tx).await.map_err(storage)?;
    super::super::datasets::mcp::query(
        tx,
        "topic_classification",
        LabRead::CaseGet,
        Some(id),
        None,
        caller,
        None,
    )
    .await
}

/// Keep the original ordered exchange separate from the editable Lab input.
pub(in crate::app::lab) fn case_data(
    range: &Value,
    filter: Value,
) -> Result<(Value, Value, Value), InferenceError> {
    let (mut messages, mut texts, mut context, mut topics) = (vec![], vec![], vec![], vec![]);
    for entry in range["messages"].as_array().ok_or(INVALID)? {
        let mut message = entry["message"].clone();
        messages.push(message.clone());
        texts.push(
            message
                .as_object_mut()
                .ok_or(INVALID)?
                .remove("text")
                .ok_or(INVALID)?,
        );
        context.push(message);
        topics.push(entry["detected_topic"].as_str().unwrap_or(""));
    }
    let input =
        json!({"variable_value":texts,"context":{"message_context":context,"initial_topic":null}});
    let captured = json!({"captured_at":Utc::now(),"fidelity":"exact_input_without_reference_output","input_data":{"messages":messages,"initial_topic":null},
        "reference_output_available":topics.iter().any(|s|!s.is_empty()),"import_filter":filter,"messages":range["messages"]});
    Ok((input, json!({"topics":topics}), captured))
}
