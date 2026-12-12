//! Bind human approval to an immutable owned PDF and the exact physical page.
use super::*;
use crate::app::harness::contracts::InferenceError;
use serde_json::{Value, json};
const DENY: InferenceError = InferenceError::Forbidden;
pub(crate) fn request(args: &Value) -> Result<Request<'_>, InferenceError> {
    let source = args["file"].as_str().ok_or(DENY)?;
    let destination = args["destination"]
        .as_str()
        .filter(|value| *value == "file://")
        .ok_or(DENY)?;
    let page = args["page"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|n| (1..=i32::MAX as u32).contains(n))
        .ok_or(DENY)?;
    Ok(Request {
        source,
        destination,
        page,
    })
}
pub(crate) async fn snapshot(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let target = request(args)?;
    let id = managed::file_id(target.source).ok_or(DENY)?;
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    let file = open_owned_managed_file(tx, &root, agent, id)
        .await
        .map_err(|_| DENY)?;
    if file.media_type != "application/pdf" || !(1..=MAX_PDF).contains(&file.size) {
        return Err(DENY);
    }
    Ok(
        json!({"eligible":true,"file":id,"digest":file.sha256,"size":file.size,"name":file.name,"page":target.page,"destination":target.destination}),
    )
}
pub(crate) async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work_id: Option<Uuid>,
    args: &Value,
    content: &str,
) -> Result<(), InferenceError> {
    let target = request(args)?;
    let id = managed::file_id(target.source).ok_or(DENY)?;
    let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
    let file = open_owned_managed_file(tx, &root, agent, id)
        .await
        .map_err(|_| DENY)?;
    let context = Context {
        agent_id: agent,
        runtime: "internal",
        work_id,
    };
    let key = operation_key(context, target, &Source::from(&file));
    let mut previous: Receipt = serde_json::from_str(content).map_err(|_| DENY)?;
    previous.reused = true;
    let current = cached(tx, &root, context, target, &key)
        .await
        .map_err(|_| DENY)?
        .ok_or(DENY)?;
    if current != previous {
        return Err(DENY);
    }
    Ok(())
}
