//! Bind approval to the calling Agent, source revision and current Process.
use super::*;
use crate::app::{document::work_files::data, inference::contracts::InferenceError, process};
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Process campaign or synthetic Dataset.");

pub(in crate::app::lab) fn schema() -> Value {
    let dataset = json!({"type":"string","format":"uuid"});
    json!({"type":"object","additionalProperties":false,"required":["code","title","invocation_key"],
        "properties":{"code":{"type":"string","minLength":1},"title":{"type":"string","minLength":1,"maxLength":300},
        "invocation_key":{"type":"string","minLength":1,"maxLength":200},"mode":{"enum":["live","simulation"],"default":"live"},
        "dataset_id":dataset,"dataset_document_id":dataset}})
}

pub(in crate::app::lab) async fn target(
    tx: &mut Tx<'_>,
    agent: i32,
    code: &str,
) -> Result<(i32, i32, String), ApiError> {
    process::scheduled_admission::scheduled_target(tx, agent, code)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Agent Process launch unavailable"))
}

fn error(e: ApiError) -> InferenceError {
    match e.status() {
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => InferenceError::Forbidden,
        s if s.is_client_error() => INVALID,
        _ => InferenceError::Storage,
    }
}

async fn resolve(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
) -> Result<(Actor, CampaignStart, Value, Value), InferenceError> {
    let mut fields = args.as_object().ok_or(INVALID)?.clone();
    if let Some(alias) = fields.remove("dataset_document_id") {
        if fields
            .insert("dataset_id".into(), alias.clone())
            .is_some_and(|id| id != alias)
        {
            return Err(INVALID);
        }
    }
    fields.insert("agent_id".into(), json!(agent));
    let input: CampaignStart =
        serde_json::from_value(Value::Object(fields)).map_err(|_| INVALID)?;
    if input.title.trim().is_empty()
        || input.code.trim().is_empty()
        || input.title.chars().count() > 300
    {
        return Err(INVALID);
    }
    let grants = authorize::lock_granted_codes_in(
        tx, user, None, &["PROCESS_LAUNCH", "PROCESS_ADMIN", "AGENT_MANAGE_ALL"],
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    if !grants.contains("PROCESS_LAUNCH") && !grants.contains("PROCESS_ADMIN") {
        return Err(InferenceError::Forbidden);
    }
    let actor = worker::operator(tx, user, None).await.map_err(error)?;
    managed(tx, &actor, agent, grants.contains("AGENT_MANAGE_ALL")).await.map_err(error)?;
    let (revision, content) = data::agent_source(tx, agent, input.dataset_id)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    let snapshot = prepare(&input, &content, revision).map_err(error)?;
    let (id, version, _) = target(tx, agent, &input.code).await.map_err(error)?;
    let proof = json!({"eligible":true,"manager":user,"process":id,"version":version,"dataset":input.dataset_id,"revision":revision,
        "digest":crate::app::lab::datasets::commands::restore::fingerprint(&snapshot)});
    Ok((actor, input, snapshot, proof))
}

pub(in crate::app::lab) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let (actor, input, _, proof) = resolve(tx, agent, user, args).await?;
    Box::pin(process::lab_definition(tx, &actor, &input.code))
        .await
        .map_err(error)?;
    Ok(proof)
}

pub(in crate::app::lab) async fn launch(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
    before: &Value,
) -> Result<Uuid, InferenceError> {
    let (actor, input, snapshot, proof) = resolve(tx, agent, user, args).await?;
    if &proof != before {
        return Err(InferenceError::Forbidden);
    }
    Box::pin(admit::<true>(tx, &actor, &input, snapshot, true))
        .await
        .map_err(error)
}
