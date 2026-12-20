//! Each explicit retry is a new invocation. Retain the business input and
//! resource references, never the old credentials, delivery state or wait.
use axum::extract::Path;

use super::*;
use crate::app::process::external_refresh::CONTROL;

#[derive(sqlx::FromRow)]
pub(super) struct Source {
    id: Uuid,
    process_id: i32,
    launcher_agent_id: i32,
    engine_process_id: String,
    status: String,
    input: Value,
    work_id: Option<Uuid>,
    parent_run_id: Option<Uuid>,
    root_run_id: Option<Uuid>,
    caller_node_attempt_id: Option<Uuid>,
    launch_snapshot: Value,
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "The original launch context is no longer available.",
    )
}

impl Source {
    fn request(&self) -> Result<Request, ApiError> {
        let snapshot = &self.launch_snapshot;
        if snapshot["workflow_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && id != self.engine_process_id)
            || snapshot
                .get("external_dispatch_work_id")
                .is_some_and(|work| work != &json!(self.work_id))
            || !snapshot["compensation_source"].is_null()
        {
            return Err(unavailable());
        }
        let raw_files = match &snapshot["files"] {
            Value::Null => &[][..],
            Value::Array(files) => files.as_slice(),
            _ => return Err(unavailable()),
        };
        let runtime = raw_files
            .first()
            .and_then(|item| item["runtime"].as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("internal");
        let files = raw_files
            .iter()
            .filter_map(|file| {
                let uri = ["uri", "path"]
                    .into_iter()
                    .find_map(|field| file[field].as_str().filter(|s| !s.is_empty()))?;
                Some(json!({
                    "uri":uri,
                    "slot":file["slot"],
                    "description":file["description"].as_str().unwrap_or("")
                }))
            })
            .collect::<Vec<_>>();
        let req: Request = serde_json::from_value(json!({
            "workflow_id":self.engine_process_id,"agent_id":self.launcher_agent_id,
            "input":self.input,"work_id":self.work_id,"files":files,"runtime":runtime,
            "start_event_id":snapshot["start_event_id"],"actor_assignments":snapshot["actor_assignments"],
            "idempotency_key":format!("retry:{}:{}", self.id, Uuid::new_v4().simple()),
        })).map_err(|_| unavailable())?;
        req.validate_external()?;
        Ok(req)
    }

    pub(super) fn bind(
        &self,
        snapshot: &mut Value,
        origin: Option<(Uuid, Uuid, Uuid)>,
    ) -> Result<(), ApiError> {
        if self.parent_run_id != origin.map(|o| o.0)
            || self.root_run_id != origin.map(|o| o.1)
            || self.caller_node_attempt_id != origin.map(|o| o.2)
        {
            return Err(unavailable());
        }
        snapshot["external_dispatch_retry_source"] = json!(self.id);
        Ok(())
    }
}

pub(super) async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    let (global, _) = super::super::run_access::Grants::pin(&mut tx, &actor, &headers, CONTROL)
        .await?
        .management();
    let (req, receipt) = restart(&mut tx, &actor, &headers, id, global).await?;
    tx.commit().await?;
    metrics::run_started(&req.workflow_id, n8n::SERVICE_CODE);
    metrics::retry_request(n8n::SERVICE_CODE);
    Ok(accepted(&headers, &req, receipt))
}

async fn restart(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    global: bool,
) -> Result<(Request, Receipt), ApiError> {
    let source = sqlx::query_as::<_, Source>(
        "SELECT r.id,r.process_id,r.launcher_agent_id,d.engine_process_id,r.status,
                r.input,r.work_id,r.parent_run_id,r.root_run_id,r.caller_node_attempt_id,r.launch_snapshot
         FROM public.process_runs r JOIN public.agents a ON a.id=r.launcher_agent_id
         JOIN public.process_definitions d ON d.id=r.process_id
         WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='n8n'
           AND a.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR UPDATE OF r FOR SHARE OF a,d",
    )
    .bind(id)
    .bind(global)
    .bind(actor.user.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(headers, ["Run not found.", "Exécution introuvable.", "未找到运行。"]),
        )
    })?;
    if !matches!(source.status.as_str(), "error" | "cancelled") {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Only failed or cancelled runs can be retried.",
                    "Seules les exécutions en échec ou annulées peuvent être relancées.",
                    "只能重试失败或已取消的运行。",
                ],
            ),
        ));
    }
    let req = source.request()?;
    let (definition, label) = eligible(tx, req.agent_id, &req.workflow_id)
        .await?
        .filter(|(id, _)| *id == source.process_id)
        .ok_or_else(unavailable)?;
    let receipt = admit(tx, actor, &req, definition, &label, Some(&source))
        .await
        .map_err(|e| {
            if e.status() == StatusCode::FORBIDDEN {
                unavailable()
            } else {
                e
            }
        })?;
    if receipt.deduplicated {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Retry identity already in use",
        ));
    }
    external_callback::append(
        tx,
        id,
        "run.retried",
        "galaris",
        None,
        json!({"new_run_id":receipt.id}),
    )
    .await?;
    Ok((req, receipt))
}
