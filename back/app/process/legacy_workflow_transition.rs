//! Compose Task and Process effects in one DbAdmin retirement transaction.

use galaris_database::{Connection, PgRow, Postgres, Row, Settings, Transaction};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_task::process_await_retirement::{
    CommittedTasks, PendingAmendments, RetiredProcessAwait, resolve,
};

pub(super) const AWAIT_COLUMNS: &str = "id::text AS run_id, await_task_id::text AS await_task_id,
    await_resolved_at IS NOT NULL AS resolved, status, output::text, error_message,
    launch_snapshot->'process_label' AS process_label, launch_snapshot->'workflow_id' AS workflow_id,
    engine_metadata->'input_preparation' AS input_preparation";

pub(super) async fn transaction(
    database: &Settings,
    apply: impl AsyncFnOnce(&mut Transaction<'_, Postgres>, &mut CommittedTasks) -> Result<bool, String>,
) -> Result<Option<CommittedTasks>, String> {
    let mut connection = database.connect_for_write("galaris-dbadmin").await?;
    let error = |stage, error| sql_diagnostic(database, stage, &error);
    let mut tx = connection
        .begin()
        .await
        .map_err(|cause| error("begin legacy Process retirement", cause))?;
    let mut tasks = CommittedTasks::default();
    match apply(&mut tx, &mut tasks).await {
        Ok(true) => {
            tx.commit()
                .await
                .map_err(|cause| error("commit legacy Process retirement", cause))?;
            Ok(Some(tasks))
        }
        result => match (result, tx.rollback().await) {
            (Ok(_), Ok(())) => Ok(None),
            (Err(cause), Ok(())) => Err(cause),
            (Ok(_), Err(cause)) => Err(error("roll back legacy Process retirement", cause)),
            (Err(primary), Err(cause)) => Err(format!(
                "{primary}\n{}",
                error("roll back legacy Process retirement", cause)
            )),
        },
    }
}

enum Label<'a> {
    Empty,
    String(&'a str),
    Unsupported,
}

fn label(value: &serde_json::Value) -> Label<'_> {
    use serde_json::Value::*;
    match value {
        Null | Bool(false) => Label::Empty,
        Number(value) if value.as_f64() == Some(0.0) => Label::Empty,
        Array(value) if value.is_empty() => Label::Empty,
        Object(value) if value.is_empty() => Label::Empty,
        String(value) if value.is_empty() => Label::Empty,
        String(value) => Label::String(value),
        _ => Label::Unsupported,
    }
}

pub(super) async fn resolve_wait(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    retirement_error: &str,
    notices: &mut CommittedTasks,
) -> Result<bool, galaris_database::Error> {
    resolve_wait_with_amendments(
        tx,
        row,
        retirement_error,
        PendingAmendments::Compatibility,
        notices,
    )
    .await
}

pub(super) async fn resolve_wait_with_amendments(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    retirement_error: &str,
    amendments: PendingAmendments,
    notices: &mut CommittedTasks,
) -> Result<bool, galaris_database::Error> {
    let Some(task_id): Option<&str> = row.try_get("await_task_id")? else {
        return Ok(true);
    };
    if row.try_get::<bool, _>("resolved")? {
        return Ok(true);
    }
    let current: &str = row.try_get("status")?;
    let (status, error) = match current {
        "success" | "error" | "cancelled" => (current, row.try_get("error_message")?),
        "queued" | "running" | "unknown" | "cancelling" => ("error", Some(retirement_error)),
        "waiting" => {
            let preparation: Option<serde_json::Value> = row.try_get("input_preparation")?;
            if preparation.as_ref().is_some_and(|value| !value.is_object()) {
                return Ok(false);
            }
            if preparation
                .as_ref()
                .and_then(|value| value["status"].as_str())
                .is_some_and(|state| matches!(state, "collecting" | "ready"))
            {
                // The old engine deliberately does not resolve or transition
                // a run that is still collecting inputs.
                return Ok(true);
            }
            ("error", Some(retirement_error))
        }
        _ => return Ok(false),
    };
    let process: Option<serde_json::Value> = row.try_get("process_label")?;
    let workflow: Option<serde_json::Value> = row.try_get("workflow_id")?;
    let label = match process.as_ref().map(label).unwrap_or(Label::Empty) {
        Label::String(value) => value,
        Label::Unsupported => return Ok(false),
        Label::Empty => match workflow.as_ref() {
            None | Some(serde_json::Value::Null) => "None",
            Some(serde_json::Value::String(value)) => value,
            _ => return Ok(false),
        },
    };
    let output: Option<&str> = row.try_get("output")?;
    let output_json = match output {
        None | Some("null" | "false" | "0" | "\"\"" | "[]") => "{}",
        Some(value) => value,
    };
    resolve(
        tx,
        RetiredProcessAwait {
            task_id,
            run_id: row.try_get("run_id")?,
            label,
            status,
            output_json,
            error,
            amendments,
        },
        notices,
    )
    .await
}
