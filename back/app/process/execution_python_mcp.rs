//! Process adapter for a declared external MCP read. No session identity,
//! credential or transport parameter is sent to the Python guest or journal.

use std::time::Duration;

use galaris_database::{Error, Postgres, Transaction};
use galaris_params::ParameterEncryption;
use galaris_services::mcp_read::{self, AdmittedRead, Binding, ReadScope};
use serde_json::{Value, json};

const WORK: Duration = Duration::from_secs(4);
const CLOSE: Duration = Duration::from_secs(2);

pub(super) async fn prepare(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    operation: &str,
    encryption: Option<&ParameterEncryption>,
    expected: Option<ReadScope>,
) -> Result<Option<Binding>, Error> {
    match mcp_read::prepare_streamable_bound(db, agent, operation, encryption, expected).await {
        Ok(binding) => Ok(Some(binding)),
        Err(mcp_read::Rejection::Storage) => Err(Error::Protocol(
            "cannot verify Streamable MCP Service authority".into(),
        )),
        Err(_) => Ok(None),
    }
}

pub(super) async fn discover(
    binding: Binding,
    arguments: Value,
) -> Result<AdmittedRead, mcp_read::Rejection> {
    binding.discover_with_budget(arguments, WORK, CLOSE).await
}

/// Match the established workflow tool result without passing through
/// provider metadata, credentials, or unsupported continuation frames.
pub(super) fn output(result: Value) -> Option<Value> {
    if result["isError"] != false {
        return None;
    }
    if let Some(structured) = result.get("structuredContent")
        && structured
            .as_object()
            .is_some_and(|object| !object.is_empty())
    {
        Some(structured.clone())
    } else {
        Some(json!({"content":result["content"]}))
    }
}
