use super::*;
use crate::{app::code, core::user::Actor};
use axum::routing::post;
use serde_json::Value;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/code/sessions/{id}/heartbeat", post(heartbeat))
        .route("/api/code/sessions/{id}/navigate", post(navigate))
}

#[derive(Deserialize)]
pub(super) struct Request {
    pub(super) mode: Option<String>,
    pub(super) file: Option<String>,
    pub(super) view: Option<String>,
}

impl Request {
    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if !matches!(self.mode.as_deref(), None | Some("edit" | "read"))
            || !matches!(self.view.as_deref(), None | Some("changes" | "files"))
            || self
                .file
                .as_deref()
                .is_some_and(|s| !code::presentation::relative_file(s))
        {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid editor request"));
        }
        Ok(())
    }

    pub(super) fn navigation(&self) -> Value {
        runtime::navigation(self.file.as_deref(), self.view.as_deref())
    }
}

impl Lease {
    pub(super) fn info(&self) -> Result<Value, ApiError> {
        let label = code::repositories::label(&self.home, &self.root).ok_or_else(denied)?;
        Ok(json!({
            "id":self.workspace_id, "uri":format!("galaris://code/{}", self.workspace_id),
            "label":label, "mode":self.mode
        }))
    }
}

fn gone() -> ApiError {
    ApiError::new(StatusCode::GONE, "Editor access or target changed")
}

fn control_error(error: ApiError) -> ApiError {
    if error.status() == StatusCode::FORBIDDEN { gone() } else { error }
}

async fn navigate(
    State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>, headers: HeaderMap,
    Json(body): Json<Request>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    body.validate()?;
    let mut tx = state.pool.begin().await?;
    let row = Lease::lock(&mut tx, id, false).await.map_err(control_error)?;
    if !row.owned(&actor) {
        return Err(gone());
    }
    let (console, _) = row.target(&state, &mut tx).await.map_err(control_error)?;
    runtime::EditorEndpoint::resolve(&console, &mut tx, &state, id)
        .await.map_err(offline)?.navigate(body.navigation()).await
        .map_err(|reason| if reason=="gone" { gone() } else { offline(reason) })?;
    tx.commit().await?;
    Ok(Json(json!({"state":"requested"})))
}

async fn heartbeat(
    State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>, headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let mut tx = state.pool.begin().await?;
    let phase = sessions::heartbeat(&mut tx, id, &actor).await?;
    let checked = async {
        let row = Lease::lock(&mut tx, id, false).await.map_err(control_error)?;
        let (console, _) = row.target(&state, &mut tx).await.map_err(control_error)?;
        runtime::EditorEndpoint::resolve(&console, &mut tx, &state, id)
            .await.map_err(offline)?.touch().await
            .map_err(|reason| if reason=="gone" { gone() } else { offline(reason) })?;
        let info = row.info()?;
        sessions::renew(&mut tx, id).await.map_err(control_error)?;
        Ok::<_, ApiError>(info)
    }.await;
    match checked {
        Ok(info) => {
            tx.commit().await?;
            Ok(Json(json!({"state":"ready","workspace":info})))
        }
        Err(error) => {
            if error.status() == StatusCode::GONE && phase == "ready" {
                sessions::failed(&mut tx, id).await?;
                sessions::wake(&mut tx).await?;
                tx.commit().await?;
            }
            Err(error)
        }
    }
}
