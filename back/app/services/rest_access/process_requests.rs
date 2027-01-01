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
    events::SERVICE.subscribe(|(tx, key, operation)| Box::pin(async move {
        use events::{Operation, Outcome};
        match operation {
            Operation::Bind { agent, retry, plan } => {
                let key = key.ok_or(events::Error::Denied)?;
                admit(tx, key, agent, retry, plan).await.map(Outcome::Binding)
            }
            Operation::Execute { executor, target, input, authority } => {
                let request = match authority {
                    Some(scope) => dispatch(tx, key.ok_or(events::Error::Denied)?, executor, target, input, scope).await?,
                    None => deferred(prepare(tx, key, executor, target, input).await.map_err(process_error)?),
                };
                Ok(Outcome::Ready(request))
            }
        }
    })).expect("unique REST responder");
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
) -> Result<Value, events::Error> {
    let binding = grant(tx, agent, retry).await.map_err(process_error)?;
    let mut accounts = serde_json::Map::new();
    for (id, executor, target) in plan {
        let version = account_version(tx, key, executor, target).await.map_err(account_error)?;
        accounts.insert(id.to_owned(), json!({"agent":executor,"service":target,"account":version}));
    }
    Ok(json!({"accounts": accounts, "grant": binding, "retry": retry}))
}

fn account_error(error: Error) -> events::Error {
    match error {
        Error::Storage(e) => events::Error::Storage(e),
        _ => events::Error::Denied,
    }
}

async fn dispatch(
    tx: &mut Transaction<'_, Postgres>, key: &Encryption, executor: i32,
    target: &str, input: &Value, scope: events::Authority<'_>,
) -> Result<events::Prepared, events::Error> {
    let retry = scope.binding["retry"].as_bool().ok_or(events::Error::Denied)?;
    let current = grant(tx, scope.launcher, retry).await.map_err(process_error)?;
    let binding = &scope.binding["accounts"][scope.node];
    if current != scope.binding["grant"] || binding["agent"] != executor || binding["service"] != target {
        return Err(events::Error::Denied);
    }
    let (version, prepared) = versioned(tx, key, executor, target, input).await.map_err(process_error)?;
    if binding["account"] != version { return Err(events::Error::Denied); }
    Ok(deferred(prepared))
}
