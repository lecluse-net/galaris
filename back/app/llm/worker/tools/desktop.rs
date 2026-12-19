//! Only the current private Chat can use the local Desktop grant. Discover
//! outside the transaction, then recheck the account before and after the effect.
use super::*;
use crate::app::services::external_mcp::{Admission, desktop::Grant};
use base64::{Engine, engine::general_purpose::STANDARD};

const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;
const UNKNOWN: InferenceError = InferenceError::Unavailable("Desktop action unconfirmed. Do not retry.");

pub(in crate::app::llm::worker) struct Pending {
    turn: Turn,
    chain: Chain,
    call: EffectCall,
    binding: Binding,
    grant: Grant,
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>, turn: &Turn, chain: Chain, call: EffectCall, binding: Binding, key: &Encryption,
) -> Result<Progress, InferenceError> {
    let grant = native::desktop::verify(tx, &turn.context, &binding, &call, key).await?;
    let turn = Turn {
        history: turn.history.clone(),
        allowance: turn.allowance,
        definitions: Vec::new(),
        context: turn.context.clone(),
        chain: turn.chain.clone(),
    };
    Ok(Progress::Desktop(Box::new(Pending { turn, chain, call, binding, grant })))
}

async fn wait<T>(
    operation: impl std::future::Future<Output = T>,
    store: &InferenceStore, pool: &PgPool, key: &Encryption, parent: &Claim,
    request: &InferenceRequest, shutdown: &CancellationToken,
) -> Result<T, InferenceError> {
    let mut beat = tokio::time::interval(WORKER_INTERVAL);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tokio::pin!(operation);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(InferenceError::Cancelled),
            _ = beat.tick() => {
                let control = store.heartbeat(&parent.lease).await.map_err(|_| STORAGE)?;
                if control != ExecutionControl::Running { return Err(control_failure(control)); }
                check_origin(pool, Some(key), parent, request).await?;
            }
            result = &mut operation => return Ok(result),
        }
    }
}

impl Pending {
    async fn recheck(
        &self, tx: &mut Tx<'_>, store: &InferenceStore, parent: &Claim, key: &Encryption,
    ) -> Result<Grant, InferenceError> {
        store.check_tool_lease_in(tx, &parent.lease).await.map_err(|_| DENIED)?;
        self.turn.verify_reply(tx, Some(key)).await?;
        native::desktop::verify(tx, &self.turn.context, &self.binding, &self.call, key).await
    }

    pub(in crate::app::llm::worker) async fn run(
        self: Box<Self>, store: &InferenceStore, pool: &PgPool, key: Option<&Encryption>,
        parent: &Claim, request: &InferenceRequest, shutdown: &CancellationToken,
    ) -> Result<Box<Chain>, InferenceError> {
        let key = key.ok_or(DENIED)?;
        let found = wait(self.grant.discover(pool, &self.call.tool_name),
            store, pool, key, parent, request, shutdown).await?;
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let now = self.recheck(&mut tx, store, parent, key).await?;
        let admission = now.admit(&mut tx, key, self.call.operation_id, &self.call.tool_name,
            Value::Object(self.call.arguments.clone()), found).await.map_err(|_| STORAGE)?;
        // A replay, pending approval or failed discovery cannot start a second input.
        let Admission::Dispatch(mut ticket) = admission else { return Err(DENIED) };
        tx.commit().await.map_err(|_| STORAGE)?;
        let reply = wait(ticket.send(), store, pool, key, parent, request, shutdown).await?.ok_or(UNKNOWN)?;
        let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
        let now = self.recheck(&mut tx, store, parent, key).await?;
        let reply = now.finish(ticket, &mut tx, key, reply).await.map_err(|_| STORAGE)?.ok_or(DENIED)?;
        let Self { turn, mut chain, call, binding, .. } = *self;
        let (outcome, image) = split_reply(&call.tool_name, &reply)?;
        let first = chain.reads.len();
        chain.record(call, binding, outcome, None)?;
        turn.trace_tools(&mut tx, &chain.reads[first..]).await?;
        let mut next = turn.advance(&mut tx, chain, first, key).await?;
        if let Some(jpeg) = image {
            next.wire.attach_desktop_frame(jpeg)?;
        }
        tx.commit().await.map_err(|_| STORAGE)?;
        Ok(Box::new(next))
    }
}

// The relay has already checked the JPEG, dimensions and requested session.
// Only the text block may enter the sealed conversation record.
fn split_reply(name: &str, reply: &Value) -> Result<(Outcome, Option<Vec<u8>>), InferenceError> {
    let blocks = reply["content"].as_array().ok_or(UNKNOWN)?;
    let first = blocks.first().filter(|block| block["type"] == "text").ok_or(UNKNOWN)?;
    let text = first["text"].as_str().ok_or(UNKNOWN)?;
    if reply["isError"] == true {
        return Ok((Outcome::Rejected(json!(text)), None));
    }
    let metadata: Value = serde_json::from_str(text).map_err(|_| UNKNOWN)?;
    let image = if name == "vnc_screenshot" {
        let [_, image] = blocks.as_slice() else { return Err(UNKNOWN) };
        if image["type"] != "image" || image["mimeType"] != "image/jpeg" {
            return Err(UNKNOWN);
        }
        Some(STANDARD.decode(image["data"].as_str().ok_or(UNKNOWN)?).map_err(|_| UNKNOWN)?)
    } else {
        if blocks.len() != 1 { return Err(UNKNOWN); }
        None
    };
    Ok((Outcome::Completed(metadata), image))
}
