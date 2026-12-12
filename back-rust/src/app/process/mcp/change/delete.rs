//! Permanent erasure requires a live, global Process delegation. Once the row
//! is gone, a team membership can no longer be proved on receipt replay.
use super::*;

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    level: &str,
    args: &Value,
) -> Result<Value, InferenceError> {
    if level != "all" {
        return Err(DENIED);
    }
    let run = run_id(&args["run_id"])?;
    let Some((launcher,engine,digest,terminal))=sqlx::query_as::<_,(i32,String,String,bool)>(
        "SELECT launcher_agent_id,engine_code,encode(sha256(convert_to(to_jsonb(r)::text,'UTF8')),'hex'),
         status IN ('success','error','cancelled') AND deleted_at IS NULL AND parent_run_id IS NULL
           AND root_run_id IS NULL AND caller_node_attempt_id IS NULL AND await_work_id IS NULL
           AND coalesce(engine_metadata->>'remote_may_continue','false')<>'true'
         FROM public.process_runs r WHERE r.id=$1 FOR UPDATE NOWAIT").bind(run).fetch_optional(&mut **tx).await.map_err(database)? else{
        return Ok(json!({"id":run,"eligible":false}));
    };
    if !terminal || !matches!(engine.as_str(), "galaris" | "n8n" | "fake") {
        return Err(DENIED);
    }
    let isolated:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE parent_run_id=$1 OR root_run_id=$1)
        AND NOT EXISTS(SELECT FROM public.process_start_jobs WHERE run_id=$1 AND status NOT IN ('done','cancelled','failed'))")
        .bind(run).fetch_one(&mut **tx).await.map_err(database)?;
    if !isolated {
        return Err(DENIED);
    }
    Ok(json!({"eligible":true,"id":run,"engine":engine,"launcher":launcher,"digest":digest}))
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    operator: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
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
            .map_err(|_| InferenceError::Storage)?;
        }
        #[cfg(not(target_os = "linux"))]
        return Err(DENIED);
    }
    sqlx::query(
        "DELETE FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 RETURNING id",
    )
    .bind(run)
    .bind(launcher)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?
    .ok_or(DENIED)?;
    crate::core::websocket::notify(
        tx,
        "process_run.delete",
        None,
        json!({"id":run,"launcher_agent_id":launcher}),
    )
    .await
    .map_err(database)?;
    Ok(json!({"run_id":run,"deleted":true}))
}
