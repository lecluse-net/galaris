//! Print an editor snapshot (including unsaved edits) without loading stored content.
use super::source;
use crate::{
    app::browser::render_browser,
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::future::Future;
use uuid::Uuid;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const HTML_CHARS: usize = 12_000_000;
const HTML_BYTES: usize = 12 * 1024 * 1024;
const PDF_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Snapshot {
    html: String,
}

pub(super) fn routes() -> Router<AppState> {
    routes_with(render_browser)
}

fn routes_with<F: Future<Output = Result<Vec<u8>, ApiError>> + Send + 'static>(
    render: fn(&'static str, Value, usize) -> F,
) -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/export-pdf",
        post(
            move |State(state): State<AppState>,
                  actor: Actor,
                  headers: HeaderMap,
                  Path(id): Path<Uuid>,
                  request: Result<Json<Snapshot>, JsonRejection>| async move {
                authorize::require_any(&state.pool, &actor, &headers, READ).await?;
                require_profile(&state, &actor, &headers, id).await?;
                let Json(snapshot) = request.map_err(|_| invalid())?;
                let body = snapshot.render_request()?;
                pdf_response(render("render-pdf", body, PDF_BYTES).await)
            },
        )
        // A JSON-escaped ASCII code point can take six bytes.
        .layer(DefaultBodyLimit::max(6 * HTML_CHARS + 1024)),
    )
}

impl Snapshot {
    fn render_request(self) -> Result<Value, ApiError> {
        let html = self.html;
        if html.len() > HTML_BYTES || html.chars().count() > HTML_CHARS || html.trim().is_empty() {
            return Err(invalid());
        }
        let mut body = json!({"first_page_only":false});
        body["html"] = Value::String(html);
        Ok(body)
    }
}

async fn require_profile(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
) -> Result<(), ApiError> {
    let mut db = state.pool.acquire().await?;
    let (global, process_admin) = source::scope(&mut db, actor, None, true).await?;
    let permitted = sqlx::query_scalar::<_, bool>(concat!(
        include_str!("access.sql"),
        "SELECT a.document_format NOT IN ('dataset','process') AND NOT d.deletion_protected
         FROM access a JOIN public.documents d ON d.id=a.id WHERE a.allowed"
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(process_admin)
    .bind(global)
    .bind(true)
    .fetch_optional(&mut *db)
    .await?;
    match permitted {
        None => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Access denied by assertion rule",
                    "Accès refusé par la règle d’autorisation",
                    "断言规则拒绝访问",
                ],
            ),
        )),
        Some(false) => Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "PDF export requires a document content profile",
        )),
        Some(true) => Ok(()),
    }
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "PDF document is empty or exceeds the size limit",
    )
}

fn pdf_response(result: Result<Vec<u8>, ApiError>) -> Result<Response, ApiError> {
    let bytes = result
        .ok()
        .filter(|bytes| bytes.starts_with(b"%PDF-") && bytes.len() <= PDF_BYTES)
        .ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "PDF export unavailable"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"document.pdf\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests;
