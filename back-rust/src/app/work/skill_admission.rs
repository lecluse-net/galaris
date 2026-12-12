//! Persist a Service documentation request for the coexisting Python scheduler.
//! The caller owns the session, grants and source locks until commit.

use super::{LaunchError, admitted_scope};
use crate::core::websocket::notify;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) struct Draft {
    pub(crate) operation: Uuid,
    pub(crate) service: i32,
    pub(crate) agent: i32,
    pub(crate) requester: i32,
    pub(crate) label: String,
    pub(crate) objective: String,
    pub(crate) target: String,
    pub(crate) language: &'static str,
}

pub(crate) async fn admit(db: &mut PgConnection, draft: Draft) -> Result<Uuid, LaunchError> {
    // Match work_service.submission_identity and its lock across both servers,
    // including the replay of an already terminal or archived submission.
    let key = format!(
        "galaris:work:{}:service-skill:{}:{}:{}",
        draft.agent, draft.service, draft.requester, draft.operation
    );
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes());
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind((id.as_u128() >> 64) as i64)
        .execute(&mut *db)
        .await?;
    if let Some(matches) = sqlx::query_scalar::<_, bool>(
        "SELECT agent_id IS NOT DISTINCT FROM $2 AND requester_user_id IS NOT DISTINCT FROM $3
         FROM public.work WHERE id=$1",
    )
    .bind(id)
    .bind(draft.agent)
    .bind(draft.requester)
    .fetch_optional(&mut *db)
    .await?
    {
        if !matches {
            return Err(LaunchError::Conflict);
        }
        // A caller can retry after the first wake was lost. The scheduler
        // rechecks eligibility under its lease, including terminal states.
        notify(db, "task.wake", None, json!({"id":id})).await?;
        return Ok(id);
    }

    let scope = admitted_scope(id, &draft.objective, 1)?;
    // Even a pasted URI in the Service label must not extend the authority
    // of this request beyond the single intended SKILL.md.
    if !scope["grants"].as_array().is_some_and(|grants| {
        grants.len() == 1 && grants[0]["target"].as_str() == Some(draft.target.as_str())
    }) {
        return Err(LaunchError::InvalidInput);
    }
    let data = json!({
        "language":draft.language, "_original_demand":draft.objective, "execution_scope":scope
    });
    sqlx::query(
        "INSERT INTO public.work
           (id,label,objective,objective_media_type,status,paused,ai,cost,effort,
            agent_id,requester_user_id,created_by,updated_by,data)
         VALUES ($1,$2,$3,'text/html','CREATE',false,false,0,'standard',$4,$5,$5,$5,$6)",
    )
    .bind(id)
    .bind(draft.label)
    .bind(draft.objective)
    .bind(draft.agent)
    .bind(draft.requester)
    .bind(data)
    .execute(&mut *db)
    .await?;
    notify(db, "task.create", None, json!({"id":id})).await?;
    notify(db, "task.wake", None, json!({"id":id})).await?;
    Ok(id)
}
