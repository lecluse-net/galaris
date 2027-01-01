//! Translate native tool grants and validated arguments into Process operations.
use super::native_capabilities::{ProcessRead, ProcessChange, ConversationApproval};
use crate::app::{agent::directory::active_team_agent_ids, inference::contracts::InferenceError, process};
use serde_json::{Map, Value};
use std::sync::LazyLock;
use uuid::Uuid;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
impl From<ProcessRead> for process::mcp::Op {
    fn from(value: ProcessRead) -> Self {
        match value {
            ProcessRead::Engines => Self::Engines,
            ProcessRead::List => Self::List,
            ProcessRead::Get => Self::Get,
            ProcessRead::History => Self::History,
            ProcessRead::RunList => Self::RunList,
            ProcessRead::RunGet => Self::RunGet,
            ProcessRead::Children => Self::Children,
            ProcessRead::Occurrence => Self::Occurrence,
            ProcessRead::Metrics => Self::Metrics,
            ProcessRead::Validate => Self::Validate,
        }
    }
}
impl From<ProcessChange> for process::mcp::Change {
    fn from(value: ProcessChange) -> Self {
        match value {
            ProcessChange::Start => Self::Start,
            ProcessChange::AdminStart => Self::AdminStart,
            ProcessChange::Control => Self::Control,
            ProcessChange::Cancel => Self::Cancel,
            ProcessChange::AdminCancel => Self::AdminCancel,
            ProcessChange::Signal => Self::Signal,
            ProcessChange::Sync => Self::Sync,
            ProcessChange::DeleteRun => Self::DeleteRun,
            ProcessChange::Retry => Self::Retry,
            ProcessChange::AdminRetry => Self::AdminRetry,
            ProcessChange::Analyze => Self::Analyze,
            ProcessChange::AdminAnalyze => Self::AdminAnalyze,
            ProcessChange::Refresh => Self::Refresh,
            ProcessChange::New => Self::New,
            ProcessChange::Save => Self::Save,
            ProcessChange::Restore => Self::Restore,
            ProcessChange::Archive => Self::Archive,
            ProcessChange::Share => Self::Share,
            ProcessChange::Create => Self::Create,
            ProcessChange::Edit => Self::Edit,
            ProcessChange::Delete => Self::Delete,
        }
    }
}

pub(crate) fn schema(op: ProcessRead) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("mcp_inputs.json")).expect("Process schemas")
    });
    INPUTS[op.tool().name].clone()
}

pub(crate) fn change_schema(op: ProcessChange) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("change_inputs.json")).expect("Process command schemas")
    });
    INPUTS[op.tool().name].clone()
}
pub(crate) fn preview(op: ProcessChange, args: &Value) -> String {
    let mut parts = vec![op.tool().name.to_owned()];
    for key in [
        "event_id", "name", "correlation",
        "start_event_id",
        "run_id",
        "action",
        "nodes",
        "command_key",
        "process_id",
        "code",
        "title",
        "expected_revision",
        "revision",
        "archived",
        "process_code",
        "target_agent_id",
        "access",
        "agent_id",
        "service_code",
        "workflow_id",
        "label",
    ] {
        if !args[key].is_null() {
            parts.push(format!("{}={}", key, args[key]))
        }
    }
    if matches!(op, ProcessChange::Create | ProcessChange::Sync) && args["service_code"].is_null() {
        parts.push("service_code=n8n".into())
    }
    if args["clear_description"] == true {
        parts.push("clear_description".into())
    }
    parts.join(" · ")
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    op: ProcessRead,
    args: &Map<String, Value>,
    approved_connection: Option<i32>,
) -> Result<Value, InferenceError> {
    read_observed(tx, agent, op, args, approved_connection).await.map(|(value, _)| value)
}

async fn access(
    tx: &mut Tx<'_>, agent: i32, op: ProcessRead, approved_connection: Option<i32>,
) -> Result<(bool, Option<Vec<i32>>), InferenceError> {
    let mut approval = ConversationApproval {
        available: approved_connection.is_some(), required: false,
    };
    let (_, connection, level) = op.offer(tx, agent, &mut approval).await?;
    if approval.required && approved_connection != Some(connection) { return Err(DENIED) }
    let ids = match level.as_str() {
        "all" => None,
        "team" => Some(active_team_agent_ids(tx, agent).await.map_err(|_| InferenceError::Storage)?),
        "personal" => Some(vec![agent]),
        _ => Some(vec![]),
    };
    Ok((level == "personal", ids))
}

pub(crate) async fn read_observed(
    tx: &mut Tx<'_>, agent: i32, op: ProcessRead, args: &Map<String, Value>, approved_connection: Option<i32>,
) -> Result<(Value, Option<Vec<uuid::Uuid>>), InferenceError> {
    let data = Value::Object(args.clone());
    if !jsonschema::validator_for(&schema(op))
        .map_err(|_| InferenceError::Storage)?
        .is_valid(&data)
    {
        return Err(InferenceError::InvalidRequest("Invalid Process arguments"));
    }
    let (personal, ids) = access(tx, agent, op, approved_connection).await?;

    Ok(process::mcp::read_observed(tx, agent, op.into(), data, personal, ids).await?)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, op: ProcessRead, args: &Map<String, Value>,
    result: &Value, connection: Option<i32>, metric_runs: Option<&[Uuid]>,
) -> Result<(), InferenceError> {
    let scope = access(tx, agent, op, connection).await?;
    Ok(process::mcp::authorize_observation(tx, agent, op.into(), args, result, scope, metric_runs).await?)
}
