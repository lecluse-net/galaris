//! Public web cards are transient editor fragments. Their HTTPS previews may
//! share the thumbnail cache with Chat, never a document grant or attachment.
use super::{
    attachment_metadata::upload::{fetch_web, link_url},
    create, thumbnail,
};
use crate::{
    app::{dream, file_share::thumbnail_cache as cache},
    core::{
        editorial::fragment::{Profile, escape_text, normalize_fragment},
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;
mod metadata;
#[cfg(test)]
mod tests;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const EDIT: &[&str] = &["DOCUMENT_EDIT"];

type Content = Result<(Url, String, Vec<u8>), ApiError>;
#[derive(Clone, Copy)]
struct Transport(fn(Url, usize, bool) -> BoxFuture<'static, Content>);

pub(super) fn routes() -> Router<AppState> {
    routes_with(Transport(|url, limit, truncate| {
        Box::pin(async move { fetch_web(&url, limit, truncate).await })
    }))
}

fn routes_with(transport: Transport) -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/link-card", post(card))
        .route("/api/documents/link-card/thumbnail", post(image))
        .layer(Extension(transport))
}

#[derive(Deserialize)]
struct Request {
    url: String,
}

#[derive(Deserialize)]
struct Context {
    agent_id: Option<i32>,
    actor_agent_id: Option<i32>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid document preview request.",
    )
}

struct Reader<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
    agent: Option<i32>,
    document: Option<Uuid>,
}

impl Reader<'_> {
    async fn authorize(&self) -> Result<(), ApiError> {
        if self.agent.is_some_and(|id| id < 1) {
            return Err(invalid());
        }
        let mut tx = self.state.pool.begin().await?;
        self.actor
            .lock_grant(
                &mut tx,
                self.headers,
                if self.document.is_some() { EDIT } else { READ },
            )
            .await?;
        let global = if let Some(agent) = self.agent {
            create::lock_managed_agent(&mut tx, self.actor, agent).await?
        } else {
            false
        };
        if let Some(id) = self.document {
            let can_write = sqlx::query_scalar::<_, bool>(concat!(
                include_str!("access.sql"),
                "SELECT a.can_write AND NOT d.deletion_protected
                 FROM access a JOIN public.documents d ON d.id=a.id FOR SHARE OF d"
            ))
            .bind(id)
            .bind(self.actor.user.id)
            .bind(self.agent)
            .bind(false)
            .bind(global)
            .bind(false)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Document not found."))?;
            if !can_write {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Document edit access required",
                ));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    async fn capture(&self, url: &Url) -> Option<Vec<u8>> {
        let settings = {
            let mut db = self.state.pool.acquire().await.ok()?;
            dream::thumbnail_settings(&mut db).await.ok()?
        };
        let owner = match self.agent {
            Some(id) => json!({"agent_id":id}),
            None => json!({"user_id":self.actor.user.id}),
        };
        dream::capture_thumbnail(settings, owner, Some(url.as_str()), &[])
            .await
            .ok()
    }

    async fn render(&self, transport: Transport, info: &metadata::Preview) -> Option<Vec<u8>> {
        let _slot = thumbnail::RENDERERS.acquire().await.ok()?;
        if let Some(page) = &info.page
            && let Some(bytes) = self.capture(page).await
        {
            return Some(bytes);
        }
        let url = info.image.as_ref()?.clone();
        let (_, _, bytes) = (transport.0)(url, 5 * 1024 * 1024, false).await.ok()?;
        tokio::task::spawn_blocking(move || {
            thumbnail::attachment::raster(std::io::Cursor::new(bytes))
        })
        .await
        .ok()?
    }

    async fn preview(
        &self,
        transport: Transport,
        raw: String,
    ) -> Result<(Option<String>, Option<Vec<u8>>), ApiError> {
        let url = link_url(&raw)?;
        let _generation = cache::generation(&raw).await;
        self.authorize().await?;
        let root = cache::root();
        let cached = cache::read(&root, &raw).await;
        if self.document.is_none() && cached.is_some() {
            self.authorize().await?;
            return Ok((None, cached));
        }
        let info = metadata::load(transport, url).await?;
        let html = self.document.map(|_| info.fragment(&raw)).transpose()?;
        let image = if cached.is_none() {
            self.render(transport, &info).await
        } else {
            None
        };
        // No DB connection or document lock is held during remote I/O.
        self.authorize().await?;
        if let Some(bytes) = &image {
            cache::write(&root, &raw, bytes).await;
        }
        Ok((html, image.or(cached)))
    }
}

async fn card(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(transport): Extension<Transport>,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Context>, QueryRejection>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(document) = path.map_err(|_| invalid())?;
    let Query(context) = query.map_err(|_| invalid())?;
    let Json(input) = body.map_err(|_| invalid())?;
    let reader = Reader {
        state: &state,
        actor: &actor,
        headers: &headers,
        agent: context.actor_agent_id,
        document: Some(document),
    };
    let (html, _) = reader.preview(transport, input.url).await?;
    Ok(Json(
        json!({"html":html.ok_or_else(invalid)?,"attachment":null}),
    ))
}

async fn image(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(transport): Extension<Transport>,
    query: Result<Query<Context>, QueryRejection>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Query(context) = query.map_err(|_| invalid())?;
    let Json(input) = body.map_err(|_| invalid())?;
    let reader = Reader {
        state: &state,
        actor: &actor,
        headers: &headers,
        agent: context.agent_id,
        document: None,
    };
    let (_, bytes) = reader.preview(transport, input.url).await?;
    let status = if bytes.is_some() {
        StatusCode::OK
    } else {
        StatusCode::NO_CONTENT
    };
    Ok((
        status,
        [
            (header::CONTENT_TYPE, "image/webp"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes.unwrap_or_default(),
    )
        .into_response())
}
