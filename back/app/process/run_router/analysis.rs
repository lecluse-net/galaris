//! Analyze recorded evidence only. A report never triggers an engine refresh
//! or inference, and does not expose model prompts or private provenance.
use super::*;
use axum::routing::post;
use serde_json::json;

pub(in crate::app::process) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/runs/{run_id}/analyze", post(analyze))
}

async fn analyze(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let viewer = actor.user.id;
    let (global, admin) = super::super::run_access::Grants::pin(
        &mut tx, &actor, &headers, &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"],
    )
    .await?
    .management();
    let result = analyze_visible(&mut tx, id, viewer, global, admin, &headers).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn analyze_visible(
    db: &mut PgConnection,
    id: Uuid,
    viewer: i32,
    global: bool,
    admin: bool,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let missing = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Run not found.", "Exécution introuvable.", "未找到运行。"],
            ),
        )
    };
    // The report requires no inputs, outputs, engine metadata or agent names.
    let sql = visible_run_projection(
        "r.status,r.error_code,r.engine_code<>'galaris',
         CASE WHEN r.started_at IS NOT NULL THEN
             greatest(0,extract(epoch FROM coalesce(r.finished_at,statement_timestamp())-r.started_at))::float8
         END",
        "",
        "r.id=$1",
    );
    let (status, error, external, duration): (String, Option<String>, bool, Option<f64>) =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{sql} FOR NO KEY UPDATE OF r")))
            .bind(id)
            .bind(viewer)
            .bind(global)
            .bind(None::<i32>)
            .bind(admin)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(missing)?;
    let ids = [id];
    let (events, calls) = histories(db, &ids, if external { &ids } else { &[] }).await?;
    let evidence = json!({
        "status":status, "error_code":error, "events":events, "llm_calls":calls,
    });
    let report = report(id, &evidence, duration, headers).ok_or_else(ApiError::internal)?;

    // The run lock protects the status, but a share or agent assignment may
    // have changed while reading evidence. Recheck the live ACL on write.
    let visible = visible_run_projection("r.id", "", "r.id=$1");
    let changed = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE public.process_runs SET analysis=$6,updated_at=clock_timestamp()
         WHERE id=$1 AND id IN ({visible})"
    )))
    .bind(id)
    .bind(viewer)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .bind(&report)
    .execute(db)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(missing());
    }
    Ok(report)
}

/// The HTTP and MCP adapters authorize their own readers. Both use the same
/// event projection and persist the same report shape.
pub(in crate::app::process) fn report(
    id: Uuid,
    data: &Value,
    duration: Option<f64>,
    headers: &HeaderMap,
) -> Option<Value> {
    let (Some(events), Some(calls), Some(status)) = (
        data["events"].as_array(),
        data["llm_calls"].as_array(),
        data["status"].as_str(),
    ) else {
        return None;
    };
    let mut failed = BTreeSet::new();
    let mut agents = Vec::new();
    for event in events {
        let p = &event["payload"];
        let error = &p["error"];
        if let Some(node) = p["node_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| error["node_name"].as_str().filter(|s| !s.is_empty()))
            && (p["status"] == "error"
                || error.as_object().is_some_and(|obj| !obj.is_empty())
                || event["event_type"]
                    .as_str()
                    .is_some_and(|e| e.ends_with("failed")))
        {
            failed.insert(node);
        }
        if event["event_type"] == "agent.called" {
            agents.push(p);
        }
    }
    let calls: Vec<Value> = calls
        .iter()
        .map(|call| {
            json!({
                "id":call["id"], "model":call["requested_model"], "status":call["status"],
                "duration":call["duration"], "error":call["error"]
            })
        })
        .collect();
    let mut recommendations = Vec::new();
    if status == "error" {
        recommendations.push(localized(
            headers,
            [
                "Check the configuration and input data before retrying.",
                "Vérifier la configuration et les données d’entrée avant de relancer.",
                "重试前请检查配置和输入数据。",
            ],
        ));
        if matches!(
            data["error_code"].as_str(),
            Some("engine_unreachable" | "unauthorized" | "not_found")
        ) {
            recommendations.push(localized(
                headers,
                [
                    "Check the process engine availability and credentials.",
                    "Vérifier la disponibilité et les identifiants du moteur de processus.",
                    "请检查流程引擎的可用性和凭据。",
                ],
            ));
        }
    }
    Some(json!({
        "run_id":id,"success":status=="success","status":status,"summary":summary(status, headers),
        "duration_seconds":duration,"failed_steps":failed,"agent_calls":agents,
        "llm_calls":calls,"recommendations":recommendations
    }))
}
