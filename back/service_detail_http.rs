//! Standalone composition of the Service manager's read-only API.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_connection::service_counts;
use galaris_http::{ApplicationReads, reject_method, secure_routes};
use galaris_services::management_read::{self, READ_PRIVILEGES};
use serde_json::{Value, json};

pub fn router(api: ApplicationReads) -> Router {
    secure_routes(
        Router::new()
            // The existing Service creation router owns POST and the method
            // fallback on this path. This addition owns only GET.
            .route("/api/services", get(index).head(reject_method))
            .route(
                "/api/services/{service_id}",
                get(detail).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/services/{service_id}/global-params",
                get(globals).head(reject_method).fallback(reject_method),
            )
            .with_state(api),
    )
}

async fn index(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    api.authorized(&headers, READ_PRIVILEGES, |connection| {
        Box::pin(async move {
            let services = management_read::list(connection).await?;
            let ids = services
                .iter()
                .map(|service| service.id)
                .collect::<Vec<_>>();
            let counts = service_counts::by_service(connection, &ids).await?;
            Ok(services
                .into_iter()
                .map(|service| {
                    let mut view = service.public;
                    view["connection_count"] =
                        json!(counts.get(&service.id).copied().unwrap_or_default());
                    view
                })
                .collect::<Vec<_>>())
        })
    })
    .await
}

async fn detail(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if matches!(raw.as_str(), "capabilities" | "tool-inventory") {
        // These are static Service routes implemented separately, not ids.
        return (StatusCode::NOT_FOUND, Json(json!({"detail":"Not Found"}))).into_response();
    }
    read_service(api, headers, raw, false).await
}

async fn globals(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    read_service(api, headers, raw, true).await
}

async fn read_service(
    api: ApplicationReads,
    headers: HeaderMap,
    raw: String,
    parameters: bool,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let Ok(id) = raw.parse::<i32>() else {
                return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
                "loc":["path","service_id"], "type":"int_parsing",
                "msg":"Input should be a valid integer, unable to parse string as an integer",
            }]}))).into_response());
            };
            let result: Option<Value> = if parameters {
                management_read::globals(connection, id).await?
            } else {
                management_read::detail(connection, id)
                    .await?
                    .map(|service| service.public)
            };
            if let Some(result) = result {
                return Ok(Json(result).into_response());
            }
            let template = caller
                .message(connection, "services.errors.tool_not_found")
                .await?;
            let id = id.to_string();
            let detail = template.replace("${service_id}", &id);
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail":detail}))).into_response())
        })
    })
    .await
}
