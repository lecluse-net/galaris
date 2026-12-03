//! Configured model discovery for human clients and managed runtimes.

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{PgPool, query};
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_llm::standalone_profile_gateway::configured_chat_models;
use serde_json::json;

#[path = "app/mcp/token_projection.rs"]
mod token_projection;

#[derive(Clone)]
struct Context {
    reader: PgPool,
    api: ApplicationReads,
}

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm/openai/models",
                get(list).head(reject_method).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader.clone()),
                reader,
            }),
    )
}

async fn list(State(context): State<Context>, headers: HeaderMap) -> Response {
    let response: Result<Response, galaris_database::Error> = async {
        let mut tx = context.reader.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let managed = match headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            Some(bearer) => token_projection::is_managed_runtime(&mut tx, bearer).await?,
            None => false,
        };
        if !managed
            && let Err(denial) = context
                .api
                .authorize_on(&mut tx, &headers, &["LLM_API_ACCESS"])
                .await
        {
            return Ok(denial);
        }
        let models = configured_chat_models(&mut tx).await?;
        tx.commit().await?;
        Ok(Json(models).into_response())
    }
    .await;
    let mut response = response.unwrap_or_else(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"detail":"The configured model catalogue is unavailable."})),
        )
            .into_response()
    });
    if response.status() == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}
