use super::*;
use crate::app::process::{
    definition_owner::manages_agent,
    definition_store, mcp,
    run_access::{Grants, NATIVE_ACL, NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG},
};
use sqlx::{Acquire, PgConnection};

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Process launch access denied")
}

/// HTTP callers lock their session first. Lab also calls this after loading
/// the human principal of a durable campaign without a browser session.
pub(in crate::app::process) async fn authorize_launch(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    code: &str,
    agent: i32,
) -> Result<(i32, Definition, bool), ApiError> {
    let user = actor.user.id;
    let grants = Grants::lock_execution(tx, user, actor.role_id).await?;
    if !grants.any(LAUNCH) {
        return Err(authorize::missing_privileges(headers, LAUNCH));
    }
    let (global, _) = grants.management();
    if !manages_agent(tx, agent, user, global).await? {
        return Err(denied());
    }
    let archived: bool = sqlx::query_scalar(
        "SELECT archived FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND bpmn_xml IS NOT NULL FOR SHARE",
    )
    .bind(code)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    let id = definition_store::Definition::read(tx, code, actor, grants.management())
        .await?
        .id;
    let row:Definition=sqlx::query_as(
        "SELECT d.engine_process_id AS workflow,d.label,d.bpmn_xml AS xml,d.revision,s.code AS engine
         FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id
         WHERE d.id=$1 AND s.code='galaris' FOR SHARE OF s")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or_else(denied)?;
    Ok((id, row, archived))
}

pub(in crate::app::process) async fn check_plan(
    tx: &mut Tx<'_>,
    actor: &Actor,
    agent: i32,
    plan: &Plan,
) -> Result<(), ApiError> {
    check_requester(tx, actor.user.id, actor.role_id, agent, plan).await
}

pub(in crate::app::process) async fn check_requester(
    tx: &mut Tx<'_>,
    user: i32,
    role: Option<i32>,
    agent: i32,
    plan: &Plan,
) -> Result<(), ApiError> {
    if !plan.is_interactive() {
        return Err(invalid("Unsupported native Process plan"));
    }
    if plan.uses_python && crate::app::process::python_runner::Runner::configured().is_none() {
        return Err(invalid("A dedicated HTTPS Python runner is required"));
    }
    if !plan.is_local() && !manages_agent(tx, agent, user, false).await? {
        return Err(denied());
    }
    if plan.has_agent_tasks() && !work_allowed(tx, agent, user, role).await? {
        return Err(denied());
    }
    for executor in plan.work_executors() {
        if executor != agent && !work_allowed(tx, executor, user, role).await? {
            return Err(denied());
        }
    }
    for executor in plan.executors() {
        if executor != agent && !manages_agent(tx, executor, user, false).await? {
            return Err(denied());
        }
    }
    for recipient in plan.human_assignees() {
        if !crate::app::agent::dialogue::lock_human_dialogue(tx, agent, recipient).await? {
            return Err(denied());
        }
    }
    Ok(())
}

pub(in crate::app::process) async fn work_allowed(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    role: Option<i32>,
) -> Result<bool, sqlx::Error> {
    Ok(authorize::lock_any(tx, user, role, &["WORK_EDIT"]).await?
        && mcp::activity::owner(tx, agent).await.ok() == Some(user))
}

/// Recheck the human's live grants under the worker's existing run lock.
/// Do not substitute agent-only Calendar visibility for the user's ACL.
pub(in crate::app::process) async fn still_allowed(
    db: &mut PgConnection,
    run: Uuid,
    snapshot: &Value,
    owner_required: bool,
) -> Result<bool, sqlx::Error> {
    // A REST activity uses the launching agent's account. A transfer of the
    // agent after HTTP admission invalidates that authority before dispatch.
    let owner_required = owner_required || snapshot["http_rest_start"] == true;
    let mut tx = db.begin().await?;
    let Some((id,agent,user))=sqlx::query_as::<_,(i32,i32,i32)>(
        "SELECT d.id,r.launcher_agent_id,r.requester_user_id
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         JOIN public.services s ON s.id=d.service_id AND s.code='galaris'
         WHERE r.id=$1 AND r.requester_user_id IS NOT NULL AND d.deleted_at IS NULL AND NOT d.archived
           AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND d.engine_process_id=r.launch_snapshot->>'workflow_id' FOR SHARE OF d,s")
        .bind(run).fetch_optional(&mut *tx).await? else{return Ok(false)};
    let Ok(role) = serde_json::from_value::<Option<i32>>(snapshot["http_role_id"].clone()) else {
        return Ok(false);
    };
    let grants = Grants::lock_execution(&mut tx, user, role).await?;
    if !grants.any(LAUNCH) {
        return Ok(false);
    }
    let (global, admin) = grants.management();
    if !manages_agent(&mut tx, agent, user, global && !owner_required).await? {
        return Ok(false);
    }
    if owner_required && snapshot["native_work_requester"] != user {
        return Ok(false);
    }
    if snapshot["event_dispatch_runtime"] == "rust" {
        let allowed = crate::app::process::signal_starts::still_allowed(&mut tx, run).await?;
        tx.commit().await?;
        return Ok(allowed);
    }
    if super::conversation(snapshot) || super::delegated(snapshot) {
        let visible = super::scheduled_admission::visible_definition(&mut tx, agent, id, snapshot["scheduled_by_agent"] == true)
            .await?
            .is_some_and(|definition| {
                definition.engine == "galaris" && snapshot["workflow_id"] == definition.workflow
            });
        tx.commit().await?;
        return Ok(visible);
    }
    let acl = if snapshot["http_retry_source"].is_string() {
        NATIVE_WRITE_ACL
    } else {
        NATIVE_ACL
    };
    let visible = sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
        "{PRINCIPALS} SELECT coalesce({acl},false)
         FROM public.process_definitions d {SHARE_CONFIG} WHERE d.id=$1"
    )))
    .bind(id)
    .bind(user)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(visible)
}
