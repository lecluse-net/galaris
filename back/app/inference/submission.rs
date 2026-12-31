//! Private admission for established server protocols. The owner has already
//! resolved the model and authorized its inputs. This adapter cannot dispatch,
//! impersonate a Work or round, or grant access through the public controller.
use super::store::{InferenceAuthority, InferenceStore, StoreError};
use serde_json::{Value, json};
use uuid::Uuid;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
use crate::app::inference::{document_summary::PRIVATE_REQUEST_FIELD, store::REQUEST_VERSION};

pub(crate) async fn submit_owned(
    store: &InferenceStore,
    id: Uuid,
    request: &Value,
    authority: &InferenceAuthority,
    prepared: bool,
) -> Result<Uuid, StoreError> {
    let mut tx = store.begin_admission().await?;
    let run = submit_owned_in(store, &mut tx, id, request, authority, prepared).await?;
    tx.commit().await?;
    Ok(run)
}

fn control(authority: &InferenceAuthority, request: &Value) -> Value {
    let api = authority.authenticated_direct
        && authority.work_gateway.is_none()
        && request[PRIVATE_REQUEST_FIELD] != true
        && request["api_request"].is_object();
    json!({"level":"llm_call", "origin":if api { "api" } else { "internal" }})
}

pub(crate) async fn submit_owned_in(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    id: Uuid,
    request: &Value,
    authority: &InferenceAuthority,
    prepared: bool,
) -> Result<Uuid, StoreError> {
    if !request.is_object()
        || request.get("execution").is_some()
        || request.get("run_file").is_some()
        || matches!(
            authority.source_kind.as_deref(),
            Some("work" | "conversation")
        )
        || (!authority.authenticated_direct && authority.source_kind.is_none())
        || request["origin"]["kind"]
            .as_str()
            .is_some_and(|kind| kind != "standalone")
    {
        return Err(StoreError::InvalidRequest("Invalid source admission"));
    }
    let mut input = request.clone();
    input["execution"] = control(authority, request);
    store
        .create_execution_in(tx, id, &input, authority, prepared, None)
        .await
}

/// Compare a regenerated domain request with the exact input already
/// authenticated by hydrate_input. Legacy SQL inputs have no storage fields.
pub(crate) fn matches_owned_input(actual: &Value, expected: &Value) -> bool {
    let (Some(actual), Some(expected)) = (actual.as_object(), expected.as_object()) else {
        return false;
    };
    let stored = actual.contains_key("run_file");
    let schema = !expected.contains_key("schema_version")
        && actual.get("schema_version").and_then(Value::as_str) == Some(REQUEST_VERSION);
    (!stored
        || actual["run_file"].is_string()
            && actual.get("execution") == Some(&json!({"origin":"internal","level":"llm_call"})))
        && actual.len() == expected.len() + usize::from(schema) + if stored { 2 } else { 0 }
        && expected
            .iter()
            .all(|(key, value)| actual.get(key) == Some(value))
}
