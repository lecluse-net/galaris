//! Shared queue for Desktop MCP.
use crate::core::http::{ApiError, AppState};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

mod expiry;
pub(crate) use expiry::serve_desktop_mcp_expiry;
mod queue;
mod socket;
mod register;
#[cfg(test)]
mod tests;

const DESKTOP: &str = "X-Desktop-MCP-Token";
const SERVICE: &str = "X-Desktop-MCP-Service";
const SESSION: &str = "mcp-session-id";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/ws/desktop-vnc", axum::routing::get(socket::upgrade))
        .route("/api/services/desktop-mcp", post(register::register))
        .route("/api/services/desktop-mcp/{id}/poll", post(poll))
        .route("/api/services/desktop-mcp/{id}/complete", post(complete))
        .route("/api/services/desktop-mcp/{id}/mcp", post(mcp).delete(mcp))
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Forbidden")
}
fn bad(detail: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, detail)
}
fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
fn credential(headers: &HeaderMap, key: &str) -> Result<String, ApiError> {
    let mut values = headers.get_all(key).into_iter();
    let token = values
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or_else(forbidden)?;
    if values.next().is_some()
        || token.len() != 43
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(forbidden());
    }
    Ok(digest(token))
}
fn matches_digest(stored: &str, supplied: &str) -> bool {
    stored.as_bytes().ct_eq(supplied.as_bytes()).into()
}

pub(super) fn verifies_device(headers: &HeaderMap, stored: &str) -> bool {
    credential(headers, DESKTOP).is_ok_and(|token| matches_digest(stored, &token))
}

#[derive(Deserialize)]
struct Presence {
    offline: Option<String>,
    unconfirmed: Option<Uuid>,
}

async fn poll(
    State(state): State<AppState>,
    Path(relay): Path<Uuid>,
    Query(data): Query<Presence>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let offline = match data
        .offline
        .as_deref()
        .unwrap_or("false")
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" | "on" | "t" | "yes" | "y" => true,
        "false" | "0" | "off" | "f" | "no" | "n" => false,
        _ => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid offline flag",
            ));
        }
    };
    let token = credential(&headers, DESKTOP)?;
    if let Some(request) = data.unconfirmed {
        // The reply path failed but presence still works. A previously
        // committed result always wins, even if its acknowledgement was lost.
        let error = json!({"code":-32000,"message":"Desktop result unconfirmed. Do not repeat the operation."});
        let response = Map::from_iter([("error".to_owned(), error)]);
        queue::complete(&state, relay, &token, Completion { request, response }).await?;
    }
    queue::poll(&state, relay, &token, offline)
        .await
        .map(Json)
}

async fn parse<T: serde::de::DeserializeOwned>(body: Body, detail: &str) -> Result<T, ApiError> {
    let bytes = to_bytes(body, 1024 * 1024)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "MCP message is too large"))?;
    serde_json::from_slice(&bytes).map_err(|_| bad(detail))
}

#[derive(Deserialize)]
struct Completion {
    request: Uuid,
    response: Map<String, Value>,
}

async fn complete(
    State(state): State<AppState>,
    Path(relay): Path<Uuid>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let data = parse(body, "Invalid MCP reply").await?;
    queue::complete(&state, relay, &credential(&headers, DESKTOP)?, data).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn mcp(
    State(state): State<AppState>,
    Path(relay): Path<Uuid>,
    headers: HeaderMap,
    method: Method,
    body: Body,
) -> Result<Response, ApiError> {
    if headers.get_all("origin").iter().any(|h| !h.is_empty()) {
        return Err(forbidden());
    }
    let message = if method == Method::POST {
        let map: Map<String, Value> = parse(body, "Invalid MCP message").await?;
        let message = Value::Object(map);
        if message["jsonrpc"] != "2.0" || !message["method"].is_string() {
            return Err(bad("Invalid MCP request"));
        }
        Some(message)
    } else {
        None
    };
    let initialize = message
        .as_ref()
        .is_some_and(|v| v["method"] == "initialize");
    let session = if initialize {
        if headers.contains_key(SESSION) {
            return Err(bad("MCP session already specified"));
        }
        Uuid::new_v4()
    } else {
        let mut values = headers.get_all(SESSION).into_iter();
        values
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| Uuid::parse_str(v).ok())
            .filter(|_| values.next().is_none())
            .ok_or_else(|| bad("Invalid MCP session"))?
    };
    if let Some(message) = &message {
        let Some(id) = message.get("id") else {
            queue::notify(&state, relay, &credential(&headers, SERVICE)?).await?;
            return Ok(StatusCode::ACCEPTED.into_response());
        };
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Err(bad("Invalid MCP request identifier"));
        }
    }
    let reply = queue::request(
        &state,
        relay,
        &credential(&headers, SERVICE)?,
        session,
        message.as_ref(),
    )
    .await?;
    if reply["missing"] == true {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Desktop MCP session expired",
        ));
    }
    let Some(message) = message else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    if reply["error"].is_object() {
        return Ok(
            Json(json!({"jsonrpc":"2.0","id":message["id"],"error":reply["error"]}))
                .into_response(),
        );
    }
    if !reply["result"].is_object() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Invalid desktop MCP result",
        ));
    }
    let mut result =
        Json(json!({"jsonrpc":"2.0","id":message["id"],"result":reply["result"]})).into_response();
    if initialize {
        result.headers_mut().insert(
            SESSION,
            session
                .to_string()
                .parse()
                .map_err(|_| ApiError::internal())?,
        );
    }
    Ok(result)
}
