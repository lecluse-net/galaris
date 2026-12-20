//! Map the generation's frozen dispatch to the canonical Services permit.
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    contracts::{Operation, Snapshot, Status},
    native_effects::Effect,
    store::{Lease, RunError},
};
use crate::{
    app::services::deferred::{self, Context, Function, Outcome, Phase, Scope},
    core::params::crypto::Encryption,
};

const RETIRED_VIDEO: &str = "video_generate";

impl Lease {
    pub(super) fn retired(&self) -> bool {
        self.input["request"]["operation"] == RETIRED_VIDEO
    }
}

pub(super) fn function(operation: Operation) -> Result<Function<'static>, RunError> {
    let name = match operation {
        Operation::SoundGenerate => "sound_generate",
        Operation::MusicGenerate => "music_generate",
        _ => return Err(RunError::InvalidCheckpoint),
    };
    Ok(Function {
        service: "multimedia",
        name,
        default_mode: "ask",
    })
}

fn active_function(input: &Value) -> Result<Function<'static>, RunError> {
    let operation = serde_json::from_value(input["request"]["operation"].clone())
        .map_err(|_| RunError::InvalidCheckpoint)?;
    function(operation)
}

// Only receipt settlement can refer to an operation removed from admission.
pub(super) fn receipt_function(lease: &Lease) -> Result<Function<'static>, RunError> {
    if lease.retired() {
        return Ok(Function { service: "multimedia", name: RETIRED_VIDEO, default_mode: "ask" });
    }
    active_function(&lease.input)
}

fn error(value: deferred::Error) -> RunError {
    match value {
        deferred::Error::Storage(error) => RunError::Database(error),
        deferred::Error::Closed => RunError::Unauthorized,
        deferred::Error::InvalidSnapshot => RunError::InvalidCheckpoint,
    }
}

/// The MCP dispatcher owns the prepared action and the locked context.
/// The generation receives only the ID of an existing permit, not a way to mint one.
pub(crate) async fn bind_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    agent: i32,
    context: &Context<'_>,
    permit: Uuid,
    dispatch: &Value,
) -> Result<(), RunError> {
    let input = &dispatch["input"];
    if input["runtime"].as_str() != Some(context.runtime)
        || dispatch.as_object().is_none_or(|fields| fields.len() != 1)
    {
        return Err(RunError::InvalidCheckpoint);
    }
    deferred::check_in(
        tx,
        encryption,
        permit,
        Scope {
            agent,
            context,
            function: active_function(input)?,
        },
        dispatch,
        Phase::Bind,
    )
    .await
    .map_err(error)
}

struct Bound<'a> {
    permit: Uuid,
    scope: Scope<'a>,
    payload: Value,
}

fn bound<'a>(
    lease: &Lease,
    context: &'a Context<'a>,
    function: Function<'static>,
) -> Result<Bound<'a>, RunError> {
    if lease.input["runtime"].as_str() != Some(context.runtime)
        || lease.dispatch["input"] != lease.input
    {
        return Err(RunError::InvalidCheckpoint);
    }
    let mut payload = lease.dispatch.clone();
    let fields = payload.as_object_mut().ok_or(RunError::InvalidCheckpoint)?;
    let permit = fields
        .remove("authorization_permit")
        .and_then(|permit| permit.as_str()?.parse().ok())
        .ok_or(RunError::Unauthorized)?;
    // Older workers recorded the claim projection beside, not inside, the fingerprinted payload.
    fields.remove("claimed");
    Ok(Bound {
        permit,
        scope: Scope {
            agent: lease.agent_id,
            context,
            function,
        },
        payload,
    })
}

pub(crate) async fn authorize_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    lease: &Lease,
    context: &Context<'_>,
    effect: Effect,
) -> Result<(), RunError> {
    let bound = bound(lease, context, active_function(&lease.input)?)?;
    let phase = match effect {
        Effect::Submit => Phase::Dispatch,
        Effect::Poll | Effect::Deliver => Phase::Continue,
    };
    deferred::check_in(
        tx,
        encryption,
        bound.permit,
        bound.scope,
        &bound.payload,
        phase,
    )
    .await
    .map_err(error)
}

pub(crate) async fn settle_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    lease: &Lease,
    context: &Context<'_>,
    result: &Snapshot,
) -> Result<(), RunError> {
    let bound = bound(lease, context, receipt_function(lease)?)?;
    let status = if result.status == Status::Success {
        Outcome::Completed
    } else {
        Outcome::Failed
    };
    let receipt = json!({"generation_id":lease.id,"status":result.status,"output":result.output,"error":result.error});
    deferred::finish_in(
        tx,
        encryption,
        bound.permit,
        bound.scope,
        &bound.payload,
        &receipt,
        status,
    )
    .await
    .map_err(error)
}
