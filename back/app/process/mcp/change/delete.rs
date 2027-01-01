//! Permanent erasure requires a live, global Process delegation. Once the row
//! is gone, a team membership can no longer be proved on receipt replay.
use crate::app::process::persistence::mcp as statements;
use super::*;
use crate::app::process::run_delete;

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    level: &str,
    args: &Value,
) -> Result<Value, CapabilityError> {
    if level != "all" {
        return Err(DENIED);
    }
    let run = run_id(&args["run_id"])?;
    let Some((launcher,engine,digest,terminal))=sqlx::query_as::<_,(i32,String,String,bool)>(
        statements::SNAPSHOT_SELECT_RUNS_2).bind(run).fetch_optional(&mut **tx).await.map_err(database)? else{
        return Ok(json!({"id":run,"eligible":false}));
    };
    if !terminal || (!matches!(engine.as_str(), "galaris" | "fake") && !crate::app::process::capabilities::external::supports(&engine)) {
        return Err(DENIED);
    }
    if !run_delete::isolated(tx, run, true).await.map_err(database)? {
        return Err(DENIED);
    }
    Ok(json!({"eligible":true,"id":run,"engine":engine,"launcher":launcher,"digest":digest}))
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    operator: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, CapabilityError> {
    let run = run_id(&args["run_id"])?;
    let launcher = integer(&before["launcher"])?;
    if before["engine"] == "galaris" {
        #[cfg(target_os = "linux")]
        {
            let root = std::env::var_os("GALARIS_FILE_ROOT").ok_or(DENIED)?;
            let prefix = format!("galaris://processes/runs/{run}/attachments/");
            crate::core::storage::retire_file_references(
                tx,
                std::path::Path::new(&root),
                &prefix,
                Some(operator),
            )
            .await
            .map_err(|_| CapabilityError::Storage)?;
        }
        #[cfg(not(target_os = "linux"))]
        return Err(DENIED);
    }
    run_delete::erase(tx, run, launcher).await.map_err(|error| match error {
        sqlx::Error::RowNotFound => DENIED,
        other => database(other),
    })?;
    Ok(json!({"run_id":run,"deleted":true}))
}
