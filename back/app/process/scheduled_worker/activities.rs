//! A Work, its Process assignment and its first inference are one admission.
use super::*;
use crate::app::work::{
    LaunchError,
    scheduled_admission::{self, ProcessDraft},
};
use sqlx::{Acquire, Postgres, Transaction};

pub(super) enum Outcome {
    Waiting,
    Deferred,
    Failed,
    Result(Value),
}

async fn poll(tx: &mut Transaction<'_, Postgres>, run: Uuid) -> Result<Outcome, sqlx::Error> {
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native,decision_poll_after}',to_jsonb(clock_timestamp()+interval '2 seconds')),updated_at=clock_timestamp() WHERE id=$1")
 .bind(run).execute(&mut **tx).await?;
    Ok(Outcome::Deferred)
}

// Work's committed control and terminal notices wake the Process. A retry
// deadline is needed only for a conflicting admission.
async fn wait_for_work(tx: &mut Transaction<'_, Postgres>, run: Uuid) -> Result<Outcome, sqlx::Error> {
    sqlx::query(
        "UPDATE public.process_runs SET updated_at=clock_timestamp(),
         engine_metadata=engine_metadata #- '{native,decision_poll_after}' WHERE id=$1",
    )
    .bind(run)
    .execute(&mut **tx)
    .await?;
    Ok(Outcome::Waiting)
}

pub(super) async fn advance(
    tx: &mut Transaction<'_, Postgres>,
    pool: &PgPool,
    key: Option<&Encryption>,
    run: Uuid,
    agent: i32,
    requester: i32,
    node: &Node,
    spec: (String, String, Value),
) -> Result<Outcome, sqlx::Error> {
    if node.started {
        let Some(work) = node.context["native_work"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(Outcome::Failed);
        };
        let status = crate::app::work::scheduled_status::lock_process_activity(
            tx, run, node.id, work, agent, requester,
        )
        .await?;
        return match status.as_deref() {
            Some("SUCCESS") => {
                let value = &node.context["activity_result"]["output"];
                let Some(values) = value.as_object() else {
                    return Ok(Outcome::Failed);
                };
                let output = values
                    .iter()
                    .map(|(k, v)| (k.clone(), v["value"].clone()))
                    .collect();
                Ok(Outcome::Result(Value::Object(output)))
            }
            Some("DISPATCH") if node.context["activity_question"]["status"] == "answered" => {
                let Some(key) = key else {
                    return poll(tx, run).await;
                };
                let mut admission = tx.begin().await?;
                match Box::pin(crate::app::work::native_text::input::resume(
                    pool,
                    &mut admission,
                    key,
                    work,
                    agent,
                    requester,
                    &node.context["activity_question"],
                ))
                .await
                {
                    Ok(()) => admission.commit().await?,
                    Err(error) => {
                        admission.rollback().await?;
                        match error {
                            LaunchError::Conflict => return poll(tx, run).await,
                            LaunchError::Storage(e) => return Err(e),
                            _ => {
                                return match scheduled_admission::stop_process(
                                    tx, work, run, node.id,
                                )
                                .await
                                {
                                    Ok(_) => Ok(Outcome::Failed),
                                    Err(LaunchError::Storage(e)) => Err(e),
                                    Err(_) => poll(tx, run).await,
                                };
                            }
                        }
                    }
                }
                wait_for_work(tx, run).await
            }
            Some("ERROR") | None => Ok(Outcome::Failed),
            _ => Ok(Outcome::Waiting),
        };
    }
    let Some(key) = key else {
        tracing::warn!("Process activity admission requires an encryption key");
        return Ok(Outcome::Failed);
    };
    let draft = ProcessDraft {
        run,
        node: node.id,
        agent,
        requester,
        label: &spec.0,
        objective: &spec.1,
    };
    let mut admission = tx.begin().await?;
    let staged:Result<Uuid,LaunchError>=async{
    let work=scheduled_admission::stage_process(&mut admission,&draft).await?;
    sqlx::query("UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),context=jsonb_set(context,'{native_work}',to_jsonb($2::uuid)) WHERE id=$1")
     .bind(node.id).bind(work).execute(&mut *admission).await?;
    sqlx::query("INSERT INTO public.process_node_attempts(id,node_run_id,number,status,work_id,input) VALUES($1,$2,1,'accepted',$3,$4)")
     .bind(Uuid::new_v4()).bind(node.id).bind(work).bind(spec.2).execute(&mut *admission).await?;
    scheduled_admission::start_process(pool,&mut admission,key,&draft,work).await?;
    Ok(work)
 }.await;
    match staged {
        Ok(work) => {
            event(
                &mut admission,
                run,
                &format!("node:{}:admitted", node.id),
                "native",
                "work.admitted",
                json!({"node":node.node_key,"work_id":work}),
            )
            .await?;
            admission.commit().await?;
            wait_for_work(tx, run).await
        }
        Err(error) => {
            admission.rollback().await?;
            match error {
                LaunchError::Conflict => poll(tx, run).await,
                LaunchError::Storage(e) => Err(e),
                rejected => {
                    tracing::warn!(reason = ?rejected, "Process activity admission rejected");
                    Ok(Outcome::Failed)
                }
            }
        }
    }
}
