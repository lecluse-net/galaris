//! An approval authorizes one immutable Lab command. The shared Lab journal
//! also deduplicates retries issued with a fresh transport identifier.
use super::super::{datasets::commands, privileges};
use super::{REGISTRY, operation};
use super::super::process_campaign::start::delegated;
pub(crate) mod generation;
use crate::app::{
    harness::contracts::InferenceError, services::native_capabilities::LabChange as Op,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Lab command, invocation key or revision.");
pub(crate) static EDIT: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    REGISTRY
        .iter()
        .filter_map(|m| privileges::read_privileges(m["key"].as_str()?).map(|pair| pair[1]))
        .collect()
});
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) fn schema(op: Op) -> Value {
    if op == Op::SourceImport {
        return super::source_import::schema();
    }
    if op == Op::ProcessDataset {
        return serde_json::from_str(include_str!("process_dataset.json"))
            .expect("Lab process dataset schema");
    }
    if op == Op::GenerateDataset {
        return generation::schema();
    }
    if op == Op::StartCampaign {
        return delegated::schema();
    }
    if op == Op::CancelCampaign {
        return json!({"type":"object","additionalProperties":false,"required":["campaign_id","invocation_key"],"properties":{
          "campaign_id":{"type":"string","format":"uuid"},"invocation_key":{"type":"string","minLength":1,"maxLength":200}}});
    }
    if op == Op::TopicImport {
        let mut schema = super::topic_range::schema();
        schema["properties"]["dataset_id"] = json!({"type":"string","format":"uuid"});
        schema["properties"]["invocation_key"] =
            json!({"type":"string","minLength":1,"maxLength":200});
        schema["required"] = json!(["data", "dataset_id", "invocation_key"]);
        return schema;
    }
    if op == Op::CancelOperation {
        return json!({"type":"object","additionalProperties":false,"required":["operation_id"],"properties":{"operation_id":{"type":"string","format":"uuid"}}});
    }
    if op == Op::Content {
        return json!({"type":"object","additionalProperties":false,"required":["mechanism","kind","resource_id"],"properties":{
          "mechanism":{"enum":REGISTRY.iter().map(|m|&m["key"]).collect::<Vec<_>>()},
          "kind":{"enum":["case","result","run","dataset","campaign","judgment","review"]},
          "resource_id":{"type":"string","format":"uuid"},"offset":{"type":"integer","minimum":0,"default":0},
          "length":{"type":"integer","minimum":1,"maximum":100000,"default":50000}
        }});
    }
    if op.work() {
        let mut props = json!({"work_id":{"type":"string","format":"uuid"}});
        if op == Op::WorkDiagnoses {
            props["pagination"] = json!({"type":"object","additionalProperties":false,"properties":{
                "offset":{"type":"integer","minimum":0},"limit":{"enum":[10,20,50,100,500]},"summary_only":{"type":"boolean"}}});
        } else {
            props["invocation_key"] = json!({"type":"string","minLength":1,"maxLength":200})
        }
        return json!({"type":"object","additionalProperties":false,"properties":props,"required":props.as_object().unwrap().keys().collect::<Vec<_>>()});
    }
    let mut props = json!({"mechanism":{"enum":REGISTRY.iter().map(|m|&m["key"]).collect::<Vec<_>>()},
        "invocation_key":{"type":"string","minLength":1,"maxLength":200}});
    let name = json!({"type":"string","minLength":1,"maxLength":300});
    if matches!(op, Op::CancelRun | Op::DeleteRun) {
        props["run_id"] = json!({"type":"string","format":"uuid"});
        if op == Op::DeleteRun {
            props["expected_status"] = json!({"enum":["completed","partial","failed","cancelled"]});
        }
    } else if !matches!(op, Op::Create | Op::Review) {
        let id = if matches!(
            op,
            Op::Duplicate | Op::CaseDelete | Op::CaseUpdate | Op::Restore
        ) {
            "case_id"
        } else {
            "dataset_id"
        };
        props[id] = json!({"type":"string","format":"uuid"});
        if !matches!(op, Op::CaseCreate | Op::CaseUpdate | Op::Update) {
            props["revision"] = json!({"type":"integer","minimum":1});
        }
    }
    match op {
        Op::Review => {
            props["data"] = json!({"type":"object","additionalProperties":false,
              "required":["campaign_id","result_id","dimensions","explanation"],"properties":{
              "campaign_id":{"type":"string","format":"uuid"},"result_id":{"type":"string","format":"uuid"},
              "explanation":{"type":"string","minLength":1,"maxLength":4000},
              "critical_failures":{"type":"array","maxItems":8,"items":{"type":"string"},"default":[]},
              "dimensions":{"type":"array","minItems":1,"maxItems":20,"items":{
                  "type":"object","required":["code","score_percent","assessment"],"additionalProperties":false,
                  "properties":{"code":{"type":"string","pattern":"^[a-z][a-z0-9_]{1,79}$"},
                  "assessment":{"type":"string","minLength":1,"maxLength":1500},
                  "score_percent":{"type":"number","minimum":0,"maximum":100}}}}
            }})
        }
        Op::Create => {
            props["data"] = json!({"type":"object","required":["name"],"additionalProperties":false,
          "properties":{"name":name,"description":{"type":"string","maxLength":10000,"default":""},
          "purpose":{"enum":["work","validation","holdout"],"default":"work"},
          "prompt_suffix":{"type":["string","null"],"maxLength":50000}}})
        }
        Op::CaseCreate => {
            props["data"] = json!({"type":"object","required":["name"],"additionalProperties":false,
          "properties":{"name":{"type":"string","minLength":1,"maxLength":400}}})
        }
        Op::Update => {
            props["data"] = json!({"type":"object","required":["revision"],"additionalProperties":false,
          "properties":{"revision":{"type":"integer","minimum":1},"name":name,"description":{"type":"string","maxLength":10000},
          "purpose":{"enum":["work","validation","holdout"]},"parameters":{"type":"object"},"configuration":{"type":"object"},
          "prompt_suffix":{"type":["string","null"],"maxLength":50000}}})
        }
        Op::CaseUpdate => {
            props["data"] = json!({"type":"object","required":["revision"],"additionalProperties":false,
          "properties":{"revision":{"type":"integer","minimum":1},"name":{"type":"string","minLength":1,"maxLength":400},
          "enabled":{"type":"boolean"},"readiness":{"enum":["draft","ready"]},"input_data":{"type":"object"},"expected_output":{},
          "categories":{"type":"array","maxItems":8,"items":{"enum":["nominal","ambiguity","incomplete","multilingual","robustness","security","incident","alternative"]}}}})
        }
        Op::Clone => props["name"] = name,
        _ => {}
    }
    let required = props
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    if op == Op::Restore {
        props["confirmation_token"] =
            json!({"type":["string","null"],"minLength":64,"maxLength":64});
    }
    json!({"type":"object","required":required,"properties":props,"additionalProperties":false})
}

fn digest(op: Op, args: &Value) -> Result<String, InferenceError> {
    let mut normalized = args.clone();
    normalized
        .as_object_mut()
        .ok_or(INVALID)?
        .remove("invocation_key");
    if op == Op::Review {
        let data = normalized["data"].as_object_mut().ok_or(INVALID)?;
        data.entry("critical_failures").or_insert(json!([]));
        for dimension in data["dimensions"].as_array_mut().ok_or(INVALID)? {
            dimension["score_percent"] = json!(dimension["score_percent"].as_f64().ok_or(INVALID)?);
        }
    }
    if matches!(op, Op::CaseCreate | Op::Create) {
        let data = normalized["data"].as_object_mut().ok_or(INVALID)?;
        let name = data["name"].as_str().ok_or(INVALID)?.trim().to_owned();
        if name.is_empty() {
            return Err(INVALID);
        }
        data.insert("name".into(), json!(name));
        if op == Op::Create {
            data.entry("description").or_insert(json!(""));
            data.entry("purpose").or_insert(json!("work"));
            data.entry("prompt_suffix").or_insert(Value::Null);
        }
    }
    Ok(hex::encode(Sha256::digest(operation::serialized(
        &normalized,
    ))))
}
fn key(args: &Value) -> Result<&str, InferenceError> {
    args["invocation_key"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)
}
async fn receipt(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    args: &Value,
) -> Result<Option<Value>, InferenceError> {
    let name = op.tool().name;
    let key = key(args)?;
    let hash = Sha256::digest(format!("lab:{agent}:{name}:{key}"));
    let lock = i64::from_be_bytes(hash[..8].try_into().unwrap());
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
        .bind(lock)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let existing:Option<(String,Value)>=sqlx::query_as("SELECT fingerprint,response FROM lab_commands WHERE agent_id=$1 AND action=$2 AND invocation_key=$3 AND deleted_at IS NULL FOR SHARE")
        .bind(agent).bind(name).bind(key).fetch_optional(&mut **tx).await.map_err(storage)?;
    if let Some((hash, response)) = existing {
        if hash != digest(op, args)? {
            return Err(INVALID);
        }
        return Ok(Some(response));
    }
    Ok(None)
}
pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    op: Op,
    args: &Value,
) -> Result<Value, InferenceError> {
    if op == Op::CancelOperation {
        return operation::cancellation(tx, agent, user, args, None).await;
    }
    if op == Op::GenerateDataset {
        return Box::pin(generation::snapshot(tx, agent, user, args)).await;
    }
    if op == Op::StartCampaign {
        receipt(tx, agent, op, args).await?;
        return Box::pin(delegated::snapshot(tx, agent, user, args)).await;
    }
    if op == Op::CancelCampaign {
        receipt(tx, agent, op, args).await?;
        return Box::pin(super::campaign::snapshot(tx, agent, args)).await;
    }
    if op == Op::ProcessDataset {
        let prior = receipt(tx, agent, op, args).await?;
        return super::process_dataset::snapshot(tx, agent, args, prior.as_ref()).await;
    }
    if op == Op::SourceImport {
        crate::app::services::native_capabilities::LabRead::inspect(tx, agent).await?;
    }
    let mechanism = if op == Op::TopicImport {
        crate::app::services::native_capabilities::LabRead::inspect(tx, agent).await?;
        "topic_classification"
    } else if op.work() {
        "work_analysis"
    } else {
        args["mechanism"].as_str().ok_or(INVALID)?
    };
    let rights = privileges::read_privileges(mechanism).ok_or(INVALID)?;
    if !crate::core::authorize::lock_any(tx, user, None, &rights[1..])
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if op == Op::Content {
        let page = content(tx, args).await?;
        return Ok(json!({"eligible":true,"fingerprint":page["fingerprint"]}));
    }
    if op.work() {
        crate::app::services::native_capabilities::LabRead::inspect(tx, agent).await?;
        let id = work_id(args)?;
        let source = super::super::work::agent_source(tx, user, id, args.get("pagination")).await?;
        if op != Op::WorkDiagnoses
            && let Some(previous) = receipt(tx, agent, op, args).await?
        {
            if op == Op::WorkAdd && previous != source {
                return Err(InferenceError::Forbidden);
            }
        }
        let source = operation::serialized(&source);
        if source.len() > 1_000_000 {
            return Err(INVALID);
        }
        let registered = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM lab_work_items WHERE work_id=$1)",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
        return Ok(
            json!({"eligible":true,"manager":user,"registered":registered,"source":hex::encode(Sha256::digest(source))}),
        );
    }
    if op == Op::TopicImport {
        let prior = receipt(tx, agent, op, args).await?;
        return super::topic_range::snapshot(tx, args, prior.as_ref()).await;
    }
    if op == Op::SourceImport {
        let prior = receipt(tx, agent, op, args).await?;
        return Box::pin(super::source_import::snapshot(tx, args, prior.as_ref())).await;
    }
    if receipt(tx, agent, op, args).await?.is_some() {
        return Ok(json!({"eligible":true,"replay":true}));
    }
    commands::snapshot(tx, agent, op, mechanism, args).await
}
pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    op: Op,
    args: &Value,
    before: &Value,
    encryption: &crate::core::params::crypto::Encryption,
) -> Result<Value, InferenceError> {
    if op == Op::GenerateDataset || before["eligible"] != true {
        return Err(INVALID);
    }
    if op == Op::CancelOperation {
        return operation::cancellation(tx, agent, manager(before)?, args, Some(encryption)).await;
    }
    if op == Op::Content {
        let page = content(tx, args).await?;
        if page["fingerprint"] != before["fingerprint"] {
            return Err(InferenceError::Forbidden);
        }
        return Ok(page);
    }
    if op == Op::WorkDiagnoses {
        return super::super::work::agent_source(
            tx,
            manager(before)?,
            work_id(args)?,
            args.get("pagination"),
        )
        .await;
    }
    if let Some(result) = receipt(tx, agent, op, args).await? {
        return Ok(result);
    }
    let result = if op == Op::ProcessDataset {
        Box::pin(super::process_dataset::create(tx, agent, work, args)).await?
    } else if op == Op::StartCampaign {
        let id = Box::pin(delegated::launch(tx, agent, manager(before)?, args, before)).await?;
        operation::campaign(tx, agent, json!({"campaign_id":id}).as_object().ok_or(INVALID)?).await?
    } else if op == Op::CancelCampaign {
        Box::pin(super::campaign::cancel(tx, agent, args, before)).await?
    } else if op == Op::SourceImport {
        Box::pin(super::source_import::capture(tx, agent, args, before)).await?
    } else if op == Op::TopicImport {
        Box::pin(super::topic_range::capture(tx, agent, args, before)).await?
    } else if op.work() {
        let id = work_id(args)?;
        if op == Op::WorkAdd {
            sqlx::query("INSERT INTO lab_work_items(work_id) VALUES($1) ON CONFLICT DO NOTHING")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(storage)?;
            super::super::work::agent_source(tx, manager(before)?, id, None).await?
        } else {
            let removed = sqlx::query("DELETE FROM lab_work_items WHERE work_id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await
                .map_err(storage)?
                .rows_affected()
                == 1;
            json!({"removed":removed,"work_uri":format!("galaris://work/{id}")})
        }
    } else {
        commands::apply(
            tx,
            agent,
            work,
            op,
            args["mechanism"].as_str().ok_or(INVALID)?,
            args,
        )
        .await?
    };
    if operation::serialized(&result).len() > 1_000_000 {
        return Err(INVALID);
    }
    sqlx::query(
        "INSERT INTO lab_commands(id,agent_id,work_id,action,invocation_key,fingerprint,response)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6)",
    )
    .bind(agent)
    .bind(work)
    .bind(op.tool().name)
    .bind(key(args)?)
    .bind(digest(op, args)?)
    .bind(&result)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    Ok(result)
}

fn work_id(args: &Value) -> Result<Uuid, InferenceError> {
    args["work_id"]
        .as_str()
        .ok_or(INVALID)?
        .parse()
        .map_err(|_| INVALID)
}
fn manager(before: &Value) -> Result<i32, InferenceError> {
    serde_json::from_value(before["manager"].clone()).map_err(|_| INVALID)
}

async fn content(tx: &mut Tx<'_>, args: &Value) -> Result<Value, InferenceError> {
    let id = serde_json::from_value(args["resource_id"].clone()).map_err(|_| INVALID)?;
    let value = super::super::datasets::content::record(
        tx,
        args["mechanism"].as_str().ok_or(INVALID)?,
        args["kind"].as_str().ok_or(INVALID)?,
        id,
    )
    .await?;
    let serialized = operation::serialized(&value);
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let length = args["length"].as_u64().unwrap_or(50000) as usize;
    let total = serialized.chars().count();
    let slice = serialized
        .chars()
        .skip(offset)
        .take(length)
        .collect::<String>();
    Ok(
        json!({"content":slice,"fingerprint":hex::encode(Sha256::digest(serialized.as_bytes())),
      "offset_unit":"character","total":total,"next_offset":offset.checked_add(length).filter(|n|*n<total)}),
    )
}
