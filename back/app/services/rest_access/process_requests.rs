use super::*;
use crate::app::process::capabilities::rest as events;
use serde_json::json;

fn process_error(error: Error) -> events::Error {
    match error {
        Error::Storage(e) => events::Error::Storage(e),
        Error::Denied => events::Error::Denied,
        Error::Rejected => events::Error::Rejected,
        Error::Unknown => events::Error::Unknown,
    }
}

fn deferred(request: Prepared) -> events::Prepared {
    Box::pin(async move { request.send().await.map_err(process_error) })
}

pub(crate) fn subscribe() {
    events::ADMIT.subscribe(|(tx, key, agent, retry, plan)| Box::pin(admit(tx, key, agent, retry, plan)))
        .expect("unique REST admission responder");
    events::DISPATCH.subscribe(|(tx, key, request)| Box::pin(dispatch(tx, key, request)))
        .expect("unique REST dispatch responder");
    events::PREPARE.subscribe(|(tx, key, agent, service, data)| Box::pin(async move {
        Ok(deferred(prepare(tx, key, agent, service, data).await.map_err(process_error)?))
    })).expect("unique REST execution responder");
}

async fn grant(
    tx: &mut Transaction<'_, Postgres>, agent: i32, retry: bool,
) -> Result<Value, Error> {
    use crate::app::{inference::contracts::InferenceError, services::{
        native_capabilities::{ProcessChange, ServiceChange}, service_change,
    }};
    let action = if retry { ProcessChange::Retry } else { ProcessChange::Start };
    let grant = Box::pin(service_change::grant(tx, agent, ServiceChange::Process(action)))
        .await.map_err(|error| match error {
            InferenceError::Storage => Error::Unknown,
            _ => Error::Denied,
        })?;
    let generation = crate::app::agent::lock_authorization_version(tx, agent)
        .await
        .map_err(Error::Storage)?;
    let generation = generation.ok_or(Error::Denied)?;
    Ok(json!({"generation":generation,"grant":grant.hash}))
}

async fn admit(
    tx: &mut Transaction<'_, Postgres>, key: &Encryption, agent: i32, retry: bool,
    plan: events::Plan<'_>,
) -> Result<serde_json::Map<String, Value>, events::Error> {
    let binding = grant(tx, agent, retry).await.map_err(process_error)?;
    let mut state = serde_json::Map::new();
    let mut accounts = serde_json::Map::new();
    for (id, executor, target) in plan {
        let version = account_version(tx, key, executor, target).await.map_err(account_error)?;
        accounts.insert(id.to_owned(), json!({"agent":executor,"service":target,"account":version}));
    }
    state.insert("rest_nodes".into(), Value::Object(accounts));
    state.insert("rest".into(), binding);
    Ok(state)
}

fn account_error(error: Error) -> events::Error {
    match error {
        Error::Storage(e) => events::Error::Storage(e),
        _ => events::Error::Denied,
    }
}

async fn dispatch(
    tx: &mut Transaction<'_, Postgres>, key: &Encryption, request: events::Dispatch<'_>,
) -> Result<Option<events::Prepared>, events::Error> {
    let events::Dispatch { launcher, executor, target, input, node, snapshot } = request;
    let current = grant(tx, launcher, snapshot["mcp_retry_source"].is_string()).await.map_err(process_error)?;
    let binding = &snapshot["mcp_rest_nodes"][node];
    if current != snapshot["mcp_rest"] || binding["agent"] != executor || binding["service"] != target {
        return Err(events::Error::Denied);
    }
    let (version, prepared) = versioned(tx, key, executor, target, input).await.map_err(process_error)?;
    if binding["account"] != version { return Err(events::Error::Denied); }
    Ok(Some(deferred(prepared)))
}
