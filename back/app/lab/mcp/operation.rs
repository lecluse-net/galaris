use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Slice {
    operation_id: Uuid,
    #[serde(default)]
    offset: usize,
    #[serde(default = "length")]
    length: usize,
}
fn length() -> usize {
    50_000
}

// The fingerprint and offsets use the exact same sorted, spaced UTF-8 document.
pub(in crate::app::lab) fn serialized(value: &Value) -> String {
    spaced_json(value, true)
}

pub(in crate::app::lab) fn spaced_json(value: &Value, sort_keys: bool) -> String {
    fn append(value: &Value, out: &mut String, sort_keys: bool) {
        match value {
            Value::Object(object) => {
                out.push('{');
                let mut fields = object.iter().collect::<Vec<_>>();
                if sort_keys {
                    fields.sort_unstable_by_key(|(key, _)| *key);
                }
                for (i, (key, val)) in fields.into_iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ")
                    }
                    out.push_str(&serde_json::to_string(key).expect("JSON key"));
                    out.push_str(": ");
                    append(val, out, sort_keys);
                }
                out.push('}');
            }
            Value::Array(values) => {
                out.push('[');
                for (i, item) in values.iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ")
                    }
                    append(item, out, sort_keys);
                }
                out.push(']');
            }
            Value::Number(n) if n.is_f64() => {
                let num = n.as_f64().expect("JSON float");
                let repr = format!("{num:?}");
                if let Some((mantissa, exponent)) = repr.split_once('e') {
                    out.push_str(&format!(
                        "{mantissa}e{:+03}",
                        exponent.parse::<i32>().expect("exponent")
                    ));
                } else {
                    out.push_str(&repr)
                }
            }
            _ => out.push_str(&value.to_string()),
        }
    }
    let mut out = String::new();
    append(value, &mut out, sort_keys);
    out
}

pub(super) async fn get(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    const INVALID: InferenceError =
        InferenceError::InvalidRequest("Invalid Lab operation or range");
    let Slice {
        operation_id,
        offset,
        length,
    } = serde_json::from_value(Value::Object(args.clone())).map_err(|_| INVALID)?;
    if length == 0 {
        return Err(INVALID);
    }
    let mut value:Value=sqlx::query_scalar("SELECT jsonb_build_object('operation_id',id,'agent_id',agent_id,'action',input->'action','error',error->'message','output',output,'status',status) FROM lab_operations WHERE id=$1 FOR SHARE")
        .bind(operation_id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(INVALID)?;
    if value["action"] == "lab_work_analyze" {
        LabRead::inspect(tx, agent).await?
    }
    let saved: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM lab_operation_results WHERE operation_id=$1 AND deleted_at IS NULL",
    )
    .bind(operation_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    let document = saved.as_ref().map(serialized).unwrap_or_default();
    let total = document.chars().count();
    value["fingerprint"] = json!(
        saved
            .as_ref()
            .map(|_| hex::encode(Sha256::digest(document.as_bytes())))
    );
    value["result"] = if offset == 0 && total <= length {
        saved.unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    value["content"] = json!(
        document
            .chars()
            .skip(offset)
            .take(length)
            .collect::<String>()
    );
    value["total"] = json!(total);
    value["next_offset"] = json!(offset.checked_add(length).filter(|n| *n < total));
    Ok(value)
}

pub(super) async fn campaign(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Lab campaign or page");
    let id = args
        .get("campaign_id")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<Uuid>().ok())
        .ok_or(INVALID)?;
    let number = |field: &str, default: i64| {
        args.get(field)
            .map_or(Ok(default), |v| v.as_i64().ok_or(INVALID))
    };
    let page = number("page", 1)?;
    let limit = number("page_size", 50)?;
    if page < 1
        || limit < 1
        || args
            .keys()
            .any(|k| !matches!(k.as_str(), "campaign_id" | "page" | "page_size"))
    {
        return Err(INVALID);
    }
    let offset = (page - 1).checked_mul(limit).ok_or(INVALID)?;
    // Keep ownership, page and revision consensus in one database snapshot.
    use super::super::process_campaign::{Audience, report};
    report(tx, id, Audience::Agent(agent), page, limit, offset)
        .await
        .map_err(|error| {
            if error.status().is_client_error() {
                INVALID
            } else {
                InferenceError::Storage
            }
        })
}

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(super) async fn cancellation(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    args: &Value,
    key: Option<&crate::core::params::crypto::Encryption>,
) -> Result<Value, InferenceError> {
    use crate::app::services::deferred;
    let denied = InferenceError::Forbidden;
    let id: Uuid = serde_json::from_value(args["operation_id"].clone()).map_err(|_| denied)?;
    let (owner, input, checkpoint, dispatch, status, settled, leased): (
        i32,
        Value,
        Value,
        Value,
        String,
        bool,
        bool,
    ) = sqlx::query_as(
        "SELECT agent_id,input,checkpoint,dispatch,status,authorization_settled,
            lease_token IS NOT NULL AND COALESCE(lease_expires_at>clock_timestamp(),false)
         FROM public.lab_operations WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(denied)?;
    let mechanism = input["mechanism"].as_str().ok_or(denied)?;
    let rights = super::super::privileges::read_privileges(mechanism).ok_or(denied)?;
    if !crate::core::authorize::lock_any(tx, user, None, &rights[1..])
        .await
        .map_err(storage)?
    {
        return Err(denied);
    }
    let action = input["action"].as_str().ok_or(denied)?;
    match action {
        "lab_work_analyze" => LabRead::inspect(tx, agent).await?,
        "lab_expected_generate" | "lab_dataset_generate" | "lab_run_analyze" => {}
        _ => return Err(denied),
    }
    let Some(key) = key else {
        return Ok(
            json!({"eligible":true,"manager":user,"owner":owner,"action":action,"mechanism":mechanism,
            "input":hex::encode(Sha256::digest(serialized(&input).as_bytes())),"status":status,"permit":dispatch["authorization_permit"]}),
        );
    };
    if matches!(status.as_str(), "cancelled" | "success" | "error") {
        return Ok(json!({"operation_id":id,"status":status}));
    }
    let saved:Option<Uuid>=sqlx::query_scalar("SELECT id FROM public.lab_operation_results WHERE operation_id=$1 AND deleted_at IS NULL FOR SHARE")
        .bind(id).fetch_optional(&mut **tx).await.map_err(storage)?;
    let mut output = None;
    let mut error = None;
    let status = if let Some(result) = saved {
        output = Some(json!({"result_id":result,"operation_id":id}));
        "success"
    } else if let Some(message) = checkpoint["failure"].as_str().filter(|s| !s.is_empty()) {
        error = Some(json!({"code":"lab_operation_failed","message":message}));
        "error"
    } else if leased && matches!(status.as_str(), "running" | "cancelling") {
        "cancelling"
    } else if let Some(deadline) = checkpoint["deadline"].as_str()
        && deadline
            .parse::<chrono::DateTime<chrono::Utc>>()
            .map_err(|_| denied)?
            > chrono::Utc::now()
    {
        "cancelling"
    } else {
        "cancelled"
    };
    let terminal = status != "cancelling";
    if terminal && !settled && !dispatch["authorization_permit"].is_null() {
        let permit: Uuid =
            serde_json::from_value(dispatch["authorization_permit"].clone()).map_err(|_| denied)?;
        let context_key = deferred::lock_context_key(tx, permit, owner, action)
            .await
            .map_err(storage)?
            .ok_or(denied)?;
        let context = deferred::Context {
            runtime: input["runtime"].as_str().ok_or(denied)?,
            context_key: &context_key,
            runtime_grant: None,
            configuration: &Value::Null,
        };
        let scope = deferred::Scope {
            agent: owner,
            function: deferred::Function {
                service: "lab",
                name: action,
                default_mode: "ask",
            },
            context: &context,
        };
        let receipt = json!({"operation_id":id,"status":status,"error":error,"output":output});
        let outcome = if status == "success" {
            deferred::Outcome::Completed
        } else {
            deferred::Outcome::Failed
        };
        deferred::finish_in(
            tx,
            key,
            permit,
            scope,
            &json!({"input":input}),
            &receipt,
            outcome,
        )
        .await
        .map_err(|e| match e {
            deferred::Error::Storage(_) => InferenceError::Storage,
            _ => denied,
        })?;
    }
    sqlx::query("UPDATE public.lab_operations SET checkpoint=checkpoint||jsonb_build_object('cancel_requested',true),status=$2,output=$3,error=$4,authorization_settled=$5,updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(status).bind(output).bind(error).bind(terminal||settled).execute(&mut **tx).await.map_err(storage)?;
    if !terminal {
        crate::core::websocket::notify(tx, crate::app::lab::scheduler::OPERATIONS, None, json!({"id": id}))
            .await.map_err(storage)?;
    }
    Ok(json!({"operation_id":id,"status":status}))
}
