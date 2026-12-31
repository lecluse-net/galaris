use crate::core::authorize::ActorGrants as _;
use super::*;
use crate::app::inference::{inference_router, store};
use crate::core::user::lock_account_sharing;
use axum::{
    extract::Path,
    routing::{delete, post},
};
use sqlx::{Postgres, Transaction};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-calls/cleanup", delete(cleanup))
        .route("/api/llm-calls/{id}", delete(remove))
        .route("/api/llm-calls/{id}/stop", post(stop))
}

async fn writer(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privilege: &str,
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_account_sharing(&mut tx).await?;
    actor.lock_grant(&mut tx, headers, &[privilege]).await?;
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, (!global).then_some(actor.user.id)))
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "LLM call not found",
                "Appel LLM introuvable",
                "未找到 LLM 调用",
            ],
        ),
    )
}

async fn stop(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, owner) = writer(&state, &actor, &headers, "LLM_CALL_CONTROL").await?;
    use store::supervision::{self, Stop};
    let stopped = supervision::stop(&mut tx, id, owner)
        .await
        .map_err(|e| inference_router::map_store_error(e, &headers))?;
    match stopped {
        Stop::Hidden => return Err(missing(&headers)),
        Stop::Detached => return Err(ApiError::new(StatusCode::CONFLICT, localized(&headers, [
            "This call has no stop command. Use the controls of its associated work or process.",
            "Cet appel ne dispose pas de commande d’arrêt. Utilisez les commandes du travail ou du processus associé.",
            "此调用没有停止命令。",
        ]))),
        Stop::AlreadySettled => tx.commit().await?,
        Stop::Requested { run, attempt } => {
            tx.commit().await?;
            store::stream::fence(run, attempt);
        }
    }
    Ok(StatusCode::ACCEPTED)
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    archive(&state, &actor, &headers, Some(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cleanup(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    while archive(&state, &actor, &headers, None).await? == 100 {}
    Ok(StatusCode::NO_CONTENT)
}

async fn archive(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Option<Uuid>,
) -> Result<usize, ApiError> {
    let (mut tx, owner) = writer(state, actor, headers, "LLM_CALL_PURGE").await?;
    use store::supervision::{self, Archive};
    match supervision::archive(&mut tx, id, owner, actor.user.id).await? {
        Archive::Hidden => Err(missing(headers)),
        Archive::Protected => Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "This call is running or its trace is still in use.",
                    "Cet appel est en cours ou un travail utilise encore sa trace.",
                    "此调用正在运行或其跟踪仍在使用中。",
                ],
            ),
        )),
        Archive::Archived(count) => {
            tx.commit().await?;
            Ok(count)
        }
    }
}
