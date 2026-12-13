//! A Process wait is a coordination child, never an executable agent turn.
use super::{LaunchError, WORKER, inherited, supported_language};
use crate::core::websocket::notify;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Parent {
    native_plan: bool,
    execution_scope: Option<Value>,
    project_task_id: Option<i32>,
}

pub(crate) async fn dispatch_process_wait(
    tx: &mut Transaction<'_, Postgres>,
    parent: Uuid,
    agent: i32,
    run: Uuid,
    label: &str,
    timeout: i64,
) -> Result<Uuid, LaunchError> {
    let (owner, language, fallback) = sqlx::query_as::<_, (i32, Option<String>, Option<String>)>(
        "SELECT a.user_id,w.data->>'language',(SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE')
         FROM public.work w JOIN public.agents a ON a.id=w.agent_id
         WHERE w.id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL AND a.deleted_at IS NULL
         FOR NO KEY UPDATE OF w FOR SHARE OF a",
    )
    .bind(parent)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(LaunchError::NotFound)?;
    let origin = sqlx::query_as::<_, Parent>(include_str!("admission/origins.sql"))
        .bind([parent].as_slice())
        .bind(owner)
        .bind(false)
        .bind(WORKER)
        .bind(super::super::native_plan::RECEIPT_VERSION)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(LaunchError::NotFound)?;
    if origin.native_plan {
        return Err(LaunchError::Conflict);
    }
    let language = supported_language(language.as_deref())
        .or_else(|| supported_language(fallback.as_deref()))
        .unwrap_or("en");
    let (title, objective) = match language {
        "fr" => (
            format!("Attente du processus {label}"),
            format!("Attendre la fin du processus {label} ({run})."),
        ),
        "zh" => (
            format!("等待流程 {label}"),
            format!("等待流程 {label} ({run}) 完成。"),
        ),
        _ => (
            format!("Waiting for process {label}"),
            format!("Wait for process {label} ({run}) to complete."),
        ),
    };
    let mut data = json!({"language":language,"pause_reasons":["await"],
        "_original_demand":objective,"awaiting_reply":{"kind":"process","run_id":run,
            "process_label":label,"peer_display":label}});
    if let Some(scope) = origin.execution_scope.filter(|v| !v.is_null()) {
        data["execution_scope"] = inherited(&scope)?;
    }
    let child = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(
            id,label,objective,status,paused,ai,cost,agent_id,parent_id,source_work_id,
            messenger_connection_id,message_platform,message_group_id,goal_id,project_task_id,
            reasoning_effort_override,topic_id,contact_memory_item_id,requester_user_id,data)
         SELECT $2,$3,$4,'DISPATCH',true,false,0,agent_id,id,id,
            messenger_connection_id,message_platform,message_group_id,goal_id,project_task_id,
            reasoning_effort_override,topic_id,contact_memory_item_id,coalesce(requester_user_id,created_by),
            jsonb_set($5::jsonb,'{awaiting_reply}',($5::jsonb->'awaiting_reply') ||
                jsonb_build_object('asked_at',statement_timestamp(),
                    'deadline',statement_timestamp()+greatest(60,$6::bigint)*interval '1 second'))
            || jsonb_strip_nulls(jsonb_build_object('calendar_trigger_id',data->>'calendar_trigger_id'))
         FROM public.work WHERE id=$1",
    )
    .bind(parent)
    .bind(child)
    .bind(title)
    .bind(objective)
    .bind(data)
    .bind(timeout)
    .execute(&mut **tx)
    .await?;
    if origin.project_task_id.is_some() {
        notify(tx, "project.invalidate", None, json!({})).await?;
    }
    notify(tx, "task.create", None, json!({"id":child})).await?;
    Ok(child)
}
