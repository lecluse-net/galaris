use crate::{
    app::{process::external_callback, work},
    core::{http::ApiError, params},
};
use axum::http::StatusCode;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const TIMEOUT: &str = "PROCESS_WAIT_MAX_SECONDS";

/// Share the admission transaction so a fast callback sees the run and its
/// wait together. A replay can request a wait after the run has finished.
pub(in crate::app::process) async fn ensure(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    agent: i32,
    label: &str,
) -> Result<(), ApiError> {
    let (parent, child, external) = sqlx::query_as::<_, (Option<Uuid>, Option<Uuid>, bool)>(
        "SELECT work_id,await_work_id,engine_code='n8n' FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND deleted_at IS NULL
           AND (engine_code='n8n' OR (engine_code='galaris' AND launch_snapshot->>'mcp_dispatch_runtime'='rust'))
         FOR UPDATE",
    )
    .bind(run)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Run not found."))?;
    if let (Some(parent), None) = (parent, child) {
        // PROCESS_WAIT_MAX_SECONDS belongs to external engine requests.
        // A native Process can remain open while waiting for a human.
        let timeout = if external {
            let value = params::stored_value_in(&mut **tx, TIMEOUT).await?;
            Some(
                params::normalized_runtime_value(TIMEOUT, value.as_deref())
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(ApiError::internal)?,
            )
        } else {
            None
        };
        let child = work::dispatch_process_wait(tx, parent, agent, run, label, timeout)
            .await
            .map_err(|error| match error {
                work::LaunchError::Storage(error) => ApiError::from(error),
                work::LaunchError::NotFound => {
                    ApiError::new(StatusCode::NOT_FOUND, "Work not found.")
                }
                _ => ApiError::new(StatusCode::CONFLICT, "Work cannot accept a process wait."),
            })?;
        sqlx::query(
            "UPDATE public.process_runs
             SET await_work_id=$2,await_resolved_at=NULL,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(run)
        .bind(child)
        .execute(&mut **tx)
        .await?;
    }
    external_callback::resolve(tx, run).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_process_wait_replay_after_completion_links_one_child_to_its_agent() {
        for internal in [false, true] {
            check_wait(internal).await;
        }
    }

    async fn check_wait(internal: bool) {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        let run = external_callback::tests::seed(&pool).await;
        let other = external_callback::tests::seed(&pool).await;
        let mut tx = pool.begin().await.unwrap();
        let parent = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.work(id,agent_id,label,status,ai,cost,paused,data)
             SELECT $1,launcher_agent_id,'Waiting','DISPATCH',true,0,true,$3
             FROM public.process_runs WHERE id=$2",
        )
        .bind(parent)
        .bind(other)
        .bind(json!({"language":"fr","pause_reasons":["await"],"calendar_trigger_id":"sample"}))
        .execute(&mut *tx)
        .await
        .unwrap();
        let agent: i32 = sqlx::query_scalar(
            "UPDATE public.process_runs SET work_id=$2,status='success',output=$3,
             launch_snapshot=$4 WHERE id=$1 RETURNING launcher_agent_id",
        )
        .bind(run)
        .bind(parent)
        .bind(json!({"sample":"ready"}))
        .bind(json!({"process_label":"Mesure"}))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        if internal {
            sqlx::query("UPDATE public.process_runs SET engine_code='galaris', launch_snapshot=launch_snapshot || $2 WHERE id=$1")
                .bind(run).bind(json!({"mcp_dispatch_runtime":"rust"})).execute(&mut *tx).await.unwrap();
        }
        assert!(ensure(&mut tx, run, agent, "Mesure").await.is_err());
        sqlx::query("UPDATE public.work SET agent_id=$2 WHERE id=$1")
            .bind(parent)
            .bind(agent)
            .execute(&mut *tx)
            .await
            .unwrap();
        for _ in 0..2 {
            ensure(&mut tx, run, agent, "Mesure").await.unwrap();
        }
        let rows = sqlx::query_as::<_, (bool, bool, Value, Value)>(
            "SELECT c.id=r.await_work_id AND r.await_resolved_at IS NOT NULL,
                    c.status='SUCCESS' AND NOT c.ai AND NOT c.paused AND NOT p.paused,
                    c.data,p.data
             FROM public.process_runs r JOIN public.work p ON p.id=r.work_id
             JOIN public.work c ON c.parent_id=p.id WHERE r.id=$1",
        )
        .bind(run)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        let (linked, finished, child, parent) = &rows[0];
        assert!(*linked && *finished);
        assert_eq!(child["calendar_trigger_id"], "sample");
        assert_eq!(child["awaiting_reply"]["run_id"], json!(run));
        let deadline = &child["awaiting_reply"]["deadline"];
        assert!(if internal {
            deadline.is_null()
        } else {
            deadline.is_string()
        });
        assert_eq!(parent["collab_rounds"], 1);
        assert!(parent["collab_context"].as_str().unwrap().contains("ready"));
        tx.rollback().await.unwrap();
    }
}
