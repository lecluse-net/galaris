//! Reuse the public run projection only after applying both the local
//! administration grant and, for personal scope, native Process sharing.
use super::super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use super::*;
use crate::{app::process::capabilities::CapabilityError, core::params};
use serde_json::json;
const DENIED: CapabilityError = CapabilityError::Forbidden;
fn storage(_: sqlx::Error) -> CapabilityError {
    CapabilityError::Storage
}

pub(in crate::app::process) async fn query(
    db: &mut PgConnection,
    agent: i32,
    personal: bool,
    ids: Option<Vec<i32>>,
    target: Option<i32>,
    id: Option<Uuid>,
    args: &Value,
) -> Result<Value, CapabilityError> {
    if let Some(target) = target
        && ids.as_ref().is_some_and(|group| !group.contains(&target))
    {
        return Err(DENIED);
    }
    let limit = args["limit"].as_i64().unwrap_or(50);
    if limit < 1 {
        return Err(CapabilityError::InvalidRequest("Invalid Process limit"));
    }
    let sql=format!("{PRINCIPALS} SELECT {RUN_FIELDS} FROM public.process_runs r
          LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG} {LAUNCHER}
          WHERE r.deleted_at IS NULL AND ($1::uuid IS NULL OR r.id=$1)
           AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6))
           AND ($7::int IS NULL OR r.launcher_agent_id=$7)
           AND ($8::text IS NULL OR d.engine_process_id=$8)
           AND ($9::text IS NULL OR r.status=$9)
           AND ($1 IS NOT NULL OR d.deleted_at IS NULL)
           AND (NOT $10::boolean OR r.engine_code<>'galaris' OR (d.deleted_at IS NULL AND {NATIVE_ACL}))
           ORDER BY r.created_at DESC,r.id DESC LIMIT $11 FOR SHARE OF r");
    let mut runs: Vec<Run> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(None::<i32>)
        .bind(false)
        .bind(agent)
        .bind(false)
        .bind(ids)
        .bind(target)
        .bind(args["workflow_id"].as_str().filter(|v| !v.is_empty()))
        .bind(args["status"].as_str().filter(|v| !v.is_empty()))
        .bind(personal)
        .bind(limit)
        .fetch_all(&mut *db)
        .await
        .map_err(storage)?;
    let headers = HeaderMap::new();
    if id.is_none() {
        let mut items = Vec::with_capacity(runs.len());
        for mut run in runs {
            run.fresh = true;
            let mut item = json!(run);
            item["summary"] = json!(summary(&run.status, &headers));
            items.push(item);
        }
        return Ok(Value::Array(items));
    }
    let mut run = runs.pop().ok_or(DENIED)?;
    if args["refresh_if_stale"] != false
        && !matches!(run.status.as_str(), "success" | "error" | "cancelled")
    {
        const PARAM: &str = "PROCESS_REFRESH_STALENESS_SECONDS";
        let value = params::stored_value_in(&mut *db, PARAM)
            .await
            .map_err(storage)?;
        let threshold = params::normalized_runtime_value(PARAM, value.as_deref())
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or(CapabilityError::Storage)?;
        run.fresh &=
            (Utc::now() - run.updated_at.unwrap_or(run.created_at)).num_seconds() < threshold;
    }
    let mut detail = with_evidence(db, run).await.map_err(storage)?;
    detail.summary = summary(&detail.run.status, &headers);
    Ok(json!(detail))
}
