//! Single entry point for contextual conversation lists and preferences.
use crate::{app::{document, process, project}, core::{http::ApiError, user::Actor}};
use axum::http::StatusCode;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

fn object(uri: &str) -> Option<(&'static str, &str)> {
    [
        ("document://", "document"),
        ("galaris://project/", "project"),
        ("galaris://task/", "project"),
        ("galaris://project_task/", "project"),
        ("galaris://processes/", "process"),
    ].into_iter().find_map(|(prefix, service)| {
        uri.strip_prefix(prefix).filter(|id| !id.is_empty()).map(|id| (service, id))
    })
}

pub(super) fn service(uri: &str) -> Option<&'static str> {
    object(uri).map(|(service, _)| service)
}

pub(super) async fn readers(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    uri: Option<&str>,
    document_id: Option<Uuid>,
) -> Result<Option<Vec<i32>>, ApiError> {
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid conversation context.");
    let agents = match (uri, document_id) {
        (None, None) => return Ok(None),
        (None, Some(id)) => document::chat_readers(db, actor, id).await?,
        (Some(uri), None) => match object(uri) {
            Some(("document", id)) => document::chat_readers(db, actor, id.parse().map_err(|_| invalid())?).await?,
            Some(("project", id)) => project::chat_readers(db, actor, id.parse().map_err(|_| invalid())?, uri.starts_with("galaris://project/")).await?,
            Some(("process", code)) => process::chat_readers(db, actor, code).await?,
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    Ok(Some(agents))
}
