use super::{controls::Request, reservations::{Opening, forbidden}, *};
use crate::core::{http::query_flag, user::Actor};
use axum::{extract::Query, routing::post};
use serde_json::Value;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/code/workspaces/{id}/sessions", post(open))
        .route("/api/code/sessions/{id}/resume", post(resume))
}

async fn open(
    State(state): State<AppState>, actor: Actor, Path(workspace): Path<Uuid>,
    Extension(origin): Extension<Origin>, headers: HeaderMap, Json(body): Json<Request>,
) -> Result<Response, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let origin = origin.0.as_deref().ok_or_else(|| offline("code_editor_origin_invalid"))?;
    body.validate()?;
    Opening::reserve(&state.pool, &actor, workspace, body.mode.as_deref()).await?
        .start(&state, &actor, origin, Some(&body)).await
}

#[derive(Deserialize)]
struct Recovery {
    automatic: Option<String>,
}

async fn resume(
    State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>,
    Extension(origin): Extension<Origin>, headers: HeaderMap, Query(query): Query<Recovery>,
) -> Result<Response, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let origin = origin.0.as_deref().ok_or_else(|| offline("code_editor_origin_invalid"))?;
    let automatic = query_flag(query.automatic.as_deref())?.unwrap_or(false);
    let mut tx = state.pool.begin().await?;
    let row = Opening::recover(&mut tx, &actor, id, automatic).await?;
    let (console, _) = row.target(&state, &mut tx).await?;
    let restarted = match console.editor(&mut tx, &state, id, "touch", Value::Null).await {
        Ok(()) => false,
        Err("gone") => true,
        Err(reason) => return Err(offline(reason)),
    };
    Opening::reopen(tx, id, row.permit.connection_id, automatic, restarted).await?
        .start(&state, &actor, origin, None).await
}

impl Opening {
    async fn start(
        self, state: &AppState, actor: &Actor, origin: &str, body: Option<&Request>,
    ) -> Result<Response, ApiError> {
        let id = self.id;
        let mut tx = state.pool.begin().await?;
        self.claim(&mut tx, actor).await?;
        let started = async {
            let row = Lease::lock(&mut tx, id, false).await?;
            if !row.owned(actor) || row.permit.connection_id != self.connection { return Err(forbidden()); }
            let (console, target) = row.target(state, &mut tx).await?;
            let payload = json!({
                "root":row.root,"home":row.home,"mode":row.mode,
                "git_paths":target.checkout.git_paths,"root_identity":target.root_identity,
                "git_identities":target.git_identities
            });
            console.editor(&mut tx, state, id, "open", payload).await.map_err(offline)?;
            // The grant and workspace remain locked. Recheck expiry, family
            // and roles without fetching the same checkout a second time.
            Permit::lock(&mut tx, id, false).await?;
            if self.recovery.is_some() {
                row.target(state, &mut tx).await?;
            }
            if let Some(request) = body.filter(|r| r.file.is_some() || r.view.is_some()) {
                console.editor(&mut tx, state, id, "navigate", request.navigation()).await.map_err(offline)?;
            }
            row.info()
        }.await;
        let workspace = match started {
            Ok(info) => info,
            Err(error) => {
                sessions::failed(&mut tx, id).await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        let expires_at = self.finish(tx).await?;
        if let Some(restarted) = self.recovery {
            Ok(cookie_response(id, &self.token, origin, json!({
                "workspace":workspace,"state":"ready","restart_required":restarted,
                "url":format!("{origin}/api/code/gateway/{id}/editor/")
            })))
        } else {
            Ok(Json(json!({
                "workspace":workspace,"id":id,"expires_at":expires_at,
                "url":format!("{origin}/api/code/gateway/{id}/launch#ticket={}",self.token)
            })).into_response())
        }
    }
}
