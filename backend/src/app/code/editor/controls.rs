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
            || self.file.as_deref().is_some_and(|s| !s.is_empty() && !code::presentation::valid_file(s))
        {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid editor request"));
        }
        Ok(())
    }

    pub(super) fn navigation(&self) -> Value {
        json!({"file": self.file, "view":self.view.as_deref().unwrap_or("changes")})
    }
}

impl Lease {
    pub(super) fn owned(&self, actor: &Actor) -> bool {
        self.user_id == actor.user.id && actor.session_family.as_ref() == Some(&self.session_family)
    }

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
    let row = live(&mut tx, id, false).await.map_err(control_error)?;
    if !row.owned(&actor) {
        return Err(gone());
    }
    let (console, _) = row.target(&state, &mut tx).await.map_err(control_error)?;
    console.editor(&mut tx, &state, id, "navigate", body.navigation()).await
        .map_err(|reason| if reason=="gone" { gone() } else { offline(reason) })?;
    tx.commit().await?;
    Ok(Json(json!({"state":"requested"})))
}

async fn heartbeat(
    State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>, headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let mut tx = state.pool.begin().await?;
    // Pin the family and lease before touching the broker. A late reply cannot
    // retire a new cookie installed by a concurrent recovery.
    let phase: String = sqlx::query_scalar(
        "SELECT state FROM public.code_sessions WHERE id=$1 AND user_id=$2 AND session_family=$3 FOR UPDATE",
    ).bind(id).bind(actor.user.id).bind(&actor.session_family).fetch_optional(&mut *tx).await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Editor session unavailable"))?;
    if matches!(phase.as_str(), "opening" | "closing") {
        return Err(offline("Editor session transition in progress"));
    }
    let checked = async {
        let row = live(&mut tx, id, false).await.map_err(control_error)?;
        let (console, _) = row.target(&state, &mut tx).await.map_err(control_error)?;
        console.editor(&mut tx, &state, id, "touch", Value::Null).await
            .map_err(|reason| if reason=="gone" { gone() } else { offline(reason) })?;
        live(&mut tx, id, false).await.map_err(control_error)?.info()
    }.await;
    match checked {
        Ok(info) => {
            sqlx::query("UPDATE public.code_sessions SET expires_at=clock_timestamp()+interval '10 minutes' WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Json(json!({"state":"ready","workspace":info})))
        }
        Err(error) => {
            if error.status() == StatusCode::GONE && phase == "ready" {
                sqlx::query("UPDATE public.code_sessions SET state='failed' WHERE id=$1")
                    .bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
            }
            Err(error)
        }
    }
}
