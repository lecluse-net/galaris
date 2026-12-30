//! Human-owned live Lab campaigns use the same Process admission and current
//! definition visibility as an interactive launch. Lab owns the transaction.
use std::sync::LazyLock;

use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{internal_metrics, native_launch, run_access};
use crate::core::{authorize, http::ApiError, user::Actor};

/// Scheduler hint only. The operator must still authorize each run when
/// collecting its evidence or requesting a cancellation.
pub(crate) const TERMINAL_RUN_IDS: &str =
    "SELECT id FROM public.process_runs WHERE status IN ('success','error','cancelled')";

pub(super) async fn lock_definition(db: &mut PgConnection, code: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT d.id FROM public.process_definitions d
         JOIN public.share_configs c ON c.id=d.share_id
         WHERE d.code=$1 AND d.deleted_at IS NULL FOR SHARE OF d,c",
    )
    .bind(code)
    .fetch_optional(db)
    .await?;
    Ok(())
}

/// The Lab has already checked its own grants and the Process read privilege.
/// Generation and linking stabilize the revision before evaluating its ACL.
pub(crate) async fn lab_source(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    code: &str,
    global: bool,
    write: bool,
    lock: bool,
) -> Result<(i32, i32, String), ApiError> {
    let admin = if write || lock {
        let admin = authorize::lock_any(tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
        lock_definition(tx, code).await?;
        admin
    } else {
        authorize::check_any_in(&mut **tx, actor, &["PROCESS_ADMIN"]).await?
    };
    let (id, revision, xml, writable): (i32, i32, Option<String>, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT d.id,d.revision,v.bpmn_xml,coalesce(v.can_write,false)
         FROM public.process_definitions d LEFT JOIN ({}) v ON v.id=d.id
         WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL",
        super::definition_read_sql()
    )))
    .bind(code)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    let xml = xml.ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied"))?;
    let ns = "http://www.omg.org/spec/BPMN/20100524/MODEL";
    if !roxmltree::Document::parse(&xml).is_ok_and(|doc| {
        let root = doc.root_element();
        root.has_tag_name((ns, "definitions"))
            && root.children().any(|child| child.has_tag_name((ns, "process")))
    }) {
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid process definition"));
    }
    if write && !writable {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Process write access is required to link a test",
        ));
    }
    Ok((id, revision, xml))
}

pub(crate) async fn agent_can_read_native(
    db: &mut PgConnection,
    agent: i32,
    id: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS(SELECT FROM ({}) v WHERE v.id=$1 AND v.bpmn_xml IS NOT NULL)",
        super::definition_read_sql()
    )))
    .bind(id)
    .bind(None::<i32>)
    .bind(false)
    .bind(agent)
    .bind(false)
    .fetch_one(db)
    .await
}

/// Recheck the same authorized source before generation and publication.
pub(crate) async fn lock_visible_revision(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    admin: bool,
    id: i32,
    revision: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS(SELECT FROM public.process_definitions d JOIN ({}) v ON v.id=d.id
         WHERE d.id=$1 AND d.revision=$6 AND v.bpmn_xml IS NOT NULL FOR SHARE OF d)",
        super::definition_read_sql()
    )))
    .bind(id)
    .bind(user)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(revision)
    .fetch_one(db)
    .await
}

/// Delegated generation checks both the agent's and the manager's access to
/// this locked candidate before it can be used.
pub(crate) async fn lock_native_source(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<(i32, i32, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,revision,bpmn_xml FROM public.process_definitions
         WHERE code=$1 AND deleted_at IS NULL AND bpmn_xml IS NOT NULL AND NOT archived FOR SHARE",
    )
    .bind(code)
    .fetch_optional(db)
    .await
}

pub(crate) async fn launch_lab_case(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    code: &str,
    case: &Value,
) -> Result<Uuid, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid live Process case",
        )
    };
    let id = case["id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(invalid)?;
    let input = case["input"].as_object().ok_or_else(invalid)?;
    let files = match &case["files"] {
        Value::Array(files) => files.as_slice(),
        Value::Null => &[],
        _ => return Err(invalid()),
    };
    if case.get("responses").is_some_and(|responses| {
            !responses
                .as_object()
                .is_some_and(|object| object.is_empty())
        })
        || !case["simulation_context"].is_null()
    {
        return Err(invalid());
    }
    let (definition, row, archived) =
        native_launch::authorize_launch(tx, actor, &HeaderMap::new(), code, agent).await?;
    let key = format!("lab-process-case:{id}");
    let receipt = native_launch::admit_in(
        tx,
        actor,
        agent,
        definition,
        row,
        input,
        Some(&key),
        None,
        None,
        archived,
        None,
        None,
        None,
        files,
        None,
    )
    .await?;
    Ok(receipt.id)
}

// Evaluate run visibility, the snapshot and accounting in one statement. The
// scheduler only consumes the status until the run actually reaches a terminal
// state, so avoid traversing its descendants on each poll.
static EVIDENCE: LazyLock<String> = LazyLock::new(|| {
    run_access::visible_run_projection(
        "CASE WHEN r.status IN ('success','error','cancelled') THEN jsonb_build_object(
            'id',r.id,'status',r.status,'output',r.output,'error',r.error_message,
            'definition_revision',r.launch_snapshot#>'{definition,revision}',
            'data',r.data,'data_uri','galaris://processes/runs/'||r.id::text||'/data',
            'duration_seconds',extract(epoch FROM r.finished_at-r.started_at),
            'metrics',(/* accounting */))
         ELSE jsonb_build_object('id',r.id,'status',r.status) END",
        "",
        "r.id=$1 AND r.engine_code='galaris' AND r.launcher_agent_id=$6",
    )
    .replace("/* accounting */", &internal_metrics::accounting_query())
});

pub(crate) async fn lab_run_evidence(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    run: Uuid,
) -> Result<Value, ApiError> {
    let (global, admin) = run_access::lock_management(tx, actor.user.id, actor.role_id).await?;
    sqlx::query_scalar(EVIDENCE.as_str())
        .bind(run)
        .bind(actor.user.id)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(agent)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Run access denied"))
}

#[cfg(test)]
pub(crate) async fn advance_lab_run(pool: &sqlx::PgPool, run: Uuid) -> Result<bool, sqlx::Error> {
    super::scheduled_worker::step_selected(pool, None, Some(run)).await
}
