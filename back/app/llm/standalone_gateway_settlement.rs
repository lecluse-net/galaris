//! Common terminal transaction for the authenticated simple HTTP gateways.

use galaris_database::{Error, Postgres, Settings, Transaction};
use serde_json::{Map, json};

use crate::{
    call_lifecycle::{Candidate, Trace, settle_standalone_call},
    inference_journal::append_gateway,
    inference_lifecycle::{
        Failure, Owner, finish_gateway, gateway_messages, owned, request_gateway_stop,
    },
    inference_result::inference_result,
};

pub(crate) struct Terminal<'a> {
    pub(crate) prompt: &'a str,
    pub(crate) instructions: &'a str,
    pub(crate) elapsed: f64,
    pub(crate) trace: Trace,
    pub(crate) accounting: Option<Candidate>,
    pub(crate) stopped: bool,
}

pub(crate) async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    owner: &Owner,
    call_id: &str,
    lost_fence: &'static str,
    terminal: Terminal<'_>,
) -> Result<(), Error> {
    // Both receipts and the result event must advance under the exact same
    // attempt fence. The gateway already decoded its own wire before arrival.
    owned(tx, owner.clone())
        .await
        .map_err(|error| match error {
            Failure::Database(error) => error,
            _ => Error::Protocol(lost_fence.into()),
        })?;
    let error = terminal.trace.error.clone();
    settle_standalone_call(
        tx,
        settings,
        call_id.to_owned(),
        terminal.trace,
        terminal.accounting,
        terminal.stopped,
    )
    .await
    .map_err(Error::Protocol)?;

    let mut result = inference_result(terminal.prompt, terminal.instructions);
    result.success = error.is_none();
    result.execution_time = Some(terminal.elapsed);
    gateway_messages(tx, owner, &mut result).await?;
    result.metadata["llm_call_id"] = json!(call_id);
    if let Some(error) = error {
        result.metadata["error"] = json!(error);
    }
    let result = serde_json::to_value(result).map_err(|error| Error::Encode(Box::new(error)))?;
    let event = Map::from_iter([
        ("kind".into(), json!("result")),
        ("result".into(), result.clone()),
    ]);
    append_gateway(tx, owner, call_id, vec![event]).await?;
    if terminal.stopped {
        request_gateway_stop(tx, owner).await?;
    }
    finish_gateway(tx, owner.clone(), result).await
}
