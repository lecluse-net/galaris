//! Durable MCP admission. Neither a request argument nor an invocation key grants authority.
use std::{fmt::Write, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::connection::capabilities,
    app::llm::{model_admission::specialist, store::InferenceAuthority},
    app::services::native_capabilities::MULTIMEDIA_GET_RUN,
    core::params::crypto::Encryption,
};

use super::{
    contracts::{Operation, Request},
    store::{self, ResultView, RunError, check_managed_store_in, read_in},
};

#[derive(Clone, Copy)]
pub(crate) struct Caller<'a> {
    pub agent_id: i32,
    pub work_id: Option<Uuid>,
    pub runtime: &'a str,
}

pub(crate) trait AdmissionRuntime {
    fn file_account(&self) -> Option<(i32, i32)> {
        None
    }

    async fn authorize_generation(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        caller: Caller<'_>,
        operation: Operation,
    ) -> Result<InferenceAuthority, RunError>;

    async fn authorize_lookup(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        caller: Caller<'_>,
    ) -> Result<(), RunError>;

    /// Resolve a live writable collection and freeze every supplied frame by digest.
    /// The caller can only see the public URI, never a transport/storage path.
    async fn prepare_resources(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        caller: Caller<'_>,
        destination: &str,
        frames: &[FrameRef],
    ) -> Result<(String, Vec<FrozenFrame>), RunError>;

    /// Bind the already authorized invocation to one exact deferred payload.
    /// The permit and the generation row commit or roll back together.
    async fn bind_dispatch(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        caller: Caller<'_>,
        dispatch: &Value,
    ) -> Result<Uuid, RunError>;
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FramePosition {
    FirstFrame,
    LastFrame,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrameRef {
    pub role: FramePosition,
    pub uri: String,
}

#[derive(Serialize)]
pub(crate) struct FrozenFrame {
    pub role: FramePosition,
    pub uri: String,
    pub sha256: String,
}

pub(crate) struct Intent {
    pub request: Request,
    pub destination: String,
    pub invocation_key: Option<String>,
    pub frames: Vec<FrameRef>,
}

pub(crate) async fn admit(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    runtime: &impl AdmissionRuntime,
    caller: Caller<'_>,
    intent: Intent,
) -> Result<ResultView, RunError> {
    let root = crate::core::storage::configured_file_root();
    admit_with_managed_root(pool, encryption, runtime, caller, intent, root.as_deref()).await
}

pub(super) async fn admit_with_managed_root(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    runtime: &impl AdmissionRuntime,
    caller: Caller<'_>,
    intent: Intent,
    managed_root: Option<&Path>,
) -> Result<ResultView, RunError> {
    let mut tx = pool.begin().await?;
    let result = admit_in(&mut tx, encryption, runtime, caller, intent, managed_root).await?;
    tx.commit().await?;
    Ok(result)
}

pub(super) async fn admit_in(
    tx: &mut Transaction<'_, Postgres>,
    encryption: Option<&Encryption>,
    runtime: &impl AdmissionRuntime,
    caller: Caller<'_>,
    mut intent: Intent,
    managed_root: Option<&Path>,
) -> Result<ResultView, RunError> {
    let specialty = super::native_effects::specialty(intent.request.operation)?;
    let operation = specialty
        .purpose()
        .strip_prefix("multimedia.")
        .ok_or(RunError::InvalidCheckpoint)?;
    if caller.agent_id <= 0
        || !valid_text(caller.runtime, 50)
        || !valid_text(&intent.destination, 2048)
        || intent
            .invocation_key
            .as_deref()
            .is_some_and(|key| !valid_text(key, 255))
        || intent
            .frames
            .iter()
            .any(|frame| !valid_text(&frame.uri, 2048))
        || !matches!(
            intent.frames.as_slice(),
            [] | [FrameRef {
                role: FramePosition::FirstFrame,
                ..
            }] | [
                FrameRef {
                    role: FramePosition::FirstFrame,
                    ..
                },
                FrameRef {
                    role: FramePosition::LastFrame,
                    ..
                }
            ]
        )
        || (!intent.frames.is_empty() && intent.request.operation != Operation::VideoGenerate)
    {
        return Err(RunError::InvalidCheckpoint);
    }
    // MCP accepts the specialist selected by the agent profile, not a model override.
    intent.request.model = "configured".to_owned();
    if !intent.request.valid() {
        return Err(RunError::InvalidCheckpoint);
    }
    let mut args =
        json!({"request":intent.request,"destination":intent.destination,"runtime":caller.runtime});
    if intent.request.composition.is_none() {
        args["request"]
            .as_object_mut()
            .expect("Request is an object")
            .remove("composition");
    }
    if !intent.frames.is_empty() {
        args["frames"] = json!(intent.frames);
    }
    let digest = legacy_fingerprint(&args);
    let key = intent
        .invocation_key
        .as_ref()
        .map(|key| format!("{operation}:{key}"));

    if let Some(key) = key.as_deref()
        && let Some((id, previous)) = store::lock_invocation(tx, caller.agent_id, key).await?
    {
        runtime.authorize_lookup(tx, caller).await?;
        if previous.as_deref() != Some(&digest) {
            return Err(RunError::IdempotencyConflict);
        }
        return read_in(tx, caller.agent_id, id).await;
    }

    let scope = runtime
        .authorize_generation(tx, caller, intent.request.operation)
        .await?;
    if let Some(work) = caller.work_id
        && !crate::app::work::lock_agent_source(tx, work, caller.agent_id).await?
    {
        return Err(RunError::Unauthorized);
    }
    let selected = specialist::select_in(
        tx,
        encryption,
        caller.agent_id,
        scope.requester_user_id,
        specialty,
        None,
    )
    .await
    .map_err(RunError::Admission)?;
    if !super::provider::supported_model(
        operation,
        &selected.binding.provider_code,
        &selected.binding.model,
    ) {
        return Err(RunError::InvalidCheckpoint);
    }
    intent.request.model = selected.binding.model;
    let (destination, frames) = runtime
        .prepare_resources(tx, caller, &intent.destination, &intent.frames)
        .await?;
    if !valid_text(&destination, 2048)
        || frames.len() != intent.frames.len()
        || frames.iter().zip(&intent.frames).any(|(f, original)| {
            f.role != original.role
                || !valid_text(&f.uri, 2048)
                || f.sha256.len() != 64
                || !f
                    .sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
    {
        return Err(RunError::InvalidCheckpoint);
    }
    if destination == "file://" {
        check_managed_store_in(tx, managed_root.ok_or(RunError::StorageUnavailable)?).await?;
    }
    let mut input = json!({
        "request":intent.request,"destination":destination,"runtime":caller.runtime,
        "llm_id":selected.binding.llm_id,"provider_id":selected.binding.provider_id,
        "provider_code":selected.binding.provider_code,"provider_base_url":selected.binding.provider_base_url,
        "request_fingerprint":digest,
    });
    if !frames.is_empty() {
        input["frames"] = json!(frames);
    }
    if let Some(account) = runtime.file_account() {
        input["file_account"] = json!(account);
        input["pricing"] = selected.pricing_snapshot;
    }
    let mut dispatch = json!({});
    dispatch["input"] = input;
    let permit = runtime.bind_dispatch(tx, caller, &dispatch).await?;
    if permit.is_nil() {
        return Err(RunError::Unauthorized);
    }
    dispatch["authorization_permit"] = json!(permit);
    store::enqueue_in(tx, caller, key, dispatch, scope).await
}

pub(crate) async fn lookup(
    pool: &PgPool,
    runtime: &impl AdmissionRuntime,
    caller: Caller<'_>,
    id: Uuid,
) -> Result<ResultView, RunError> {
    let mut tx = pool.begin().await?;
    runtime.authorize_lookup(&mut tx, caller).await?;
    let result = read_in(&mut tx, caller.agent_id, id).await?;
    tx.commit().await?;
    Ok(result)
}

/// Direct bearer reads require Enabled. Ask uses the sealed inspection path.
/// The transport must already have authenticated and locked the token in `tx`.
pub(crate) async fn visible_lookup_available_in(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    let Some(service) = capabilities::lock_service_policy_by_code(tx, "multimedia").await? else {
        return Ok(false);
    };
    let connections: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id AND s.code='multimedia'
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL AND a.agent_driver='internal'
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active
         ORDER BY c.id LIMIT 2 FOR SHARE OF s,a,u,c",
    )
    .bind(agent)
    .bind(service)
    .fetch_all(&mut **tx)
    .await?;
    let [connection] = connections.as_slice() else {
        return Ok(false);
    };
    match capabilities::resolve(tx, *connection, service, MULTIMEDIA_GET_RUN.capability()).await {
        Ok(state) => Ok(state.effective_state == capabilities::State::Enabled),
        Err(capabilities::Error::Missing) => Ok(false),
        Err(capabilities::Error::Storage(error)) => Err(error),
        Err(capabilities::Error::Invalid) => Err(sqlx::Error::Protocol(
            "Invalid native multimedia capability".into(),
        )),
    }
}

/// Keep missing and out-of-scope run IDs indistinguishable and never advance
/// or lease the row as a side effect of reading it.
pub(crate) async fn visible_lookup_in(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
) -> Result<Option<ResultView>, sqlx::Error> {
    if !visible_lookup_available_in(tx, agent).await? {
        return Ok(None);
    }
    match read_in(tx, agent, id).await {
        Ok(result) => Ok(Some(result)),
        Err(RunError::Unauthorized) => Ok(None),
        Err(RunError::Database(error)) => Err(error),
        Err(_) => Err(sqlx::Error::Protocol("Invalid multimedia snapshot".into())),
    }
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= limit
        && !value.chars().any(char::is_control)
}

fn legacy_fingerprint(value: &Value) -> String {
    fn pc(value: &Value, out: &mut String) {
        fn text(value: &str, out: &mut String) {
            out.push('"');
            for ch in value.encode_utf16() {
                match ch {
                    34 => out.push_str("\\\""),
                    92 => out.push_str("\\\\"),
                    8 => out.push_str("\\b"),
                    9 => out.push_str("\\t"),
                    10 => out.push_str("\\n"),
                    12 => out.push_str("\\f"),
                    13 => out.push_str("\\r"),
                    32..=126 => out.push(char::from(ch as u8)),
                    _ => write!(out, "\\u{ch:04x}").expect("String writes are infallible"),
                }
            }
            out.push('"');
        }
        match value {
            Value::String(value) => text(value, out),
            Value::Array(values) => {
                out.push('[');
                for (n, item) in values.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    pc(item, out);
                }
                out.push(']');
            }
            Value::Object(object) => {
                out.push('{');
                let mut entries: Vec<_> = object.iter().collect();
                entries.sort_unstable_by_key(|(key, _)| *key);
                for (n, (key, item)) in entries.into_iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    text(key, out);
                    out.push_str(": ");
                    pc(item, out);
                }
                out.push('}');
            }
            other => write!(out, "{other}").expect("String writes are infallible"),
        }
    }
    let mut encoded = String::new();
    pc(value, &mut encoded);
    hex::encode(Sha256::digest(encoded.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multimedia_invocation_keys_keep_python_fingerprints_for_unicode_and_defaults() {
        let args = json!({"title":"Création 🎵","x":[true,null,17]});
        let previous = "{\"title\": \"Cr\\u00e9ation \\ud83c\\udfb5\", \"x\": [true, null, 17]}";
        assert_eq!(
            legacy_fingerprint(&args),
            hex::encode(Sha256::digest(previous.as_bytes()))
        );
    }
}

/// Only called with the actor of a live inspection grant. Do not expose
/// dispatch credentials, raw provider checkpoints or the callback token.
pub(crate) async fn inspect_generation(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
) -> Result<String, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError as Error;
    let view = read_in(tx, agent, id).await.map_err(|e| match e {
        RunError::Unauthorized => Error::Forbidden,
        _ => Error::Storage,
    })?;
    let result = serde_json::to_string(&view).map_err(|_| Error::Storage)?;
    if result.len() > 1_000_000 {
        return Err(Error::Forbidden);
    }
    Ok(result)
}
