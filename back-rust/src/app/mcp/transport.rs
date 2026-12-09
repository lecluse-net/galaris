//! Stateless Streamable HTTP. Protocol discovery does not confer any tool rights.

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

use crate::{
    app::documentation::Snapshots,
    core::http::{ApiError, AppState},
};

use super::{
    documentation::Sources,
    principal::{Principal, authenticate},
    tools,
};

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const PROTOCOL_VERSION: &str = "mcp-protocol-version";
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES_META: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_META: &str = "io.modelcontextprotocol/serverInfo";

#[derive(Clone)]
struct AllowedOrigin(Option<HeaderValue>);

pub(crate) fn routes(app_host: &str, documentation: Snapshots) -> Router<AppState> {
    routes_with_sources(app_host, Sources::new(documentation))
}

pub(super) fn routes_with_sources(app_host: &str, sources: Sources) -> Router<AppState> {
    let origin = HeaderValue::from_str(app_host.trim().trim_end_matches('/')).ok();
    Router::new()
        .route(
            "/api/mcp/{agent_code}",
            post(exchange).get(no_stream).delete(no_stream),
        )
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(Extension(AllowedOrigin(origin)))
        .layer(Extension(sources))
}

fn check_origin(headers: &HeaderMap, allowed: &AllowedOrigin) -> Result<(), ApiError> {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if let Some(origin) = origins.next()
        && (Some(origin) != allowed.0.as_ref() || origins.next().is_some())
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Origin not allowed"));
    }
    Ok(())
}

async fn no_stream(
    State(state): State<AppState>,
    Extension(allowed): Extension<AllowedOrigin>,
    Path(agent_code): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    check_origin(&headers, &allowed)?;
    let (_principal, tx) = authenticate(&state, &headers, &agent_code).await?;
    tx.commit().await?;
    Ok((StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response())
}

async fn exchange(
    State(state): State<AppState>,
    Extension(allowed): Extension<AllowedOrigin>,
    Extension(sources): Extension<Sources>,
    Path(agent_code): Path<String>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    check_origin(&headers, &allowed)?;
    let (principal, tx) = authenticate(&state, &headers, &agent_code).await?;
    let sources = sources.request();
    match body {
        Ok(Json(body)) => {
            handle(
                &headers,
                &body,
                principal,
                tx,
                &sources,
                &state,
                &agent_code,
            )
            .await
        }
        Err(error)
            if error.status() == StatusCode::BAD_REQUEST
                || error.status() == StatusCode::UNPROCESSABLE_ENTITY =>
        {
            Ok(rpc_error(
                StatusCode::BAD_REQUEST,
                None,
                -32700,
                "Parse error",
            ))
        }
        Err(error) => Ok((error.status(), "Invalid MCP request body").into_response()),
    }
}

async fn handle(
    headers: &HeaderMap,
    body: &Value,
    principal: Principal,
    mut tx: Transaction<'_, Postgres>,
    sources: &Sources,
    state: &AppState,
    agent_code: &str,
) -> Result<Response, ApiError> {
    let id = body
        .get("id")
        .filter(|id| id.is_string() || id.as_i64().is_some());
    let Some(method) = body
        .get("method")
        .and_then(Value::as_str)
        .filter(|_| body["jsonrpc"] == "2.0" && body.get("id").is_none_or(|_| id.is_some()))
    else {
        return Ok(rpc_error(
            StatusCode::BAD_REQUEST,
            id,
            -32600,
            "Invalid Request",
        ));
    };
    let params = &body["params"];
    if body.get("params").is_some_and(|params| !params.is_object()) {
        return Ok(rpc_error(
            StatusCode::BAD_REQUEST,
            id,
            -32602,
            "Invalid params",
        ));
    }
    let meta = &params["_meta"];
    let version = single_header(headers, PROTOCOL_VERSION);
    let body_version = meta[VERSION_META].as_str();
    let modern = meta.get(VERSION_META).is_some()
        || version == Some(MODERN)
        || headers.contains_key("mcp-method");
    if modern {
        if body_version.is_none() || !meta[CLIENT_CAPABILITIES_META].is_object() {
            return Ok(rpc_error(
                StatusCode::BAD_REQUEST,
                id,
                -32602,
                "Missing protocol metadata",
            ));
        }
        let name_field = match method {
            "tools/call" | "prompts/get" => Some("name"),
            "resources/read" => Some("uri"),
            _ => None,
        };
        if version != body_version
            || single_header(headers, "mcp-method") != Some(method)
            || name_field.is_some_and(|key| {
                let name = params[key].as_str();
                name.is_none() || decode_name(headers).as_deref() != name
            })
        {
            return Ok(rpc_error(
                StatusCode::BAD_REQUEST,
                id,
                -32020,
                "Header mismatch",
            ));
        }
        if version != Some(MODERN) {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0", "id": id, "error": {
                        "code": -32022, "message": "Unsupported protocol version",
                        "data": {"supported": supported_versions(), "requested": version}
                    }
                })),
            )
                .into_response());
        }
    } else if headers.contains_key(PROTOCOL_VERSION)
        && !version.is_some_and(|version| LEGACY.contains(&version))
    {
        return Ok(rpc_error(
            StatusCode::BAD_REQUEST,
            id,
            -32600,
            "Unsupported protocol version",
        ));
    }
    let Some(id) = id else {
        return Ok(
            if !modern
                && matches!(
                    method,
                    "notifications/initialized" | "notifications/cancelled"
                )
            {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_error(
                    StatusCode::BAD_REQUEST,
                    None,
                    -32600,
                    "Unsupported notification",
                )
            },
        );
    };
    if !accepts_json(headers) {
        return Ok(rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            Some(id),
            -32600,
            "Accept must allow application/json",
        ));
    }

    let server = json!({"name": format!("Galaris — Agent {}", principal.agent_id), "version": env!("CARGO_PKG_VERSION")});
    let result = match method {
        "server/discover" if modern => json!({
            "supportedVersions": supported_versions(), "capabilities": {"tools": {}}
        }),
        "initialize" if !modern => {
            let Some(requested) = params["protocolVersion"].as_str() else {
                return Ok(rpc_error(
                    StatusCode::BAD_REQUEST,
                    Some(id),
                    -32602,
                    "Missing protocol version",
                ));
            };
            let chosen = LEGACY
                .into_iter()
                .find(|version| *version == requested)
                .unwrap_or(LEGACY[0]);
            json!({"protocolVersion": chosen, "capabilities": {"tools": {}}, "serverInfo": server})
        }
        "ping" => json!({}),
        "tools/list" => {
            if params.get("cursor").is_some() {
                return Ok(rpc_error(
                    StatusCode::OK,
                    Some(id),
                    -32602,
                    "Invalid cursor",
                ));
            }
            let tools = tools::list(&mut tx, &principal, state.encryption.is_some()).await?;
            json!({"tools": tools})
        }
        "tools/call" => {
            match tools::dispatch(
                sources,
                &mut tx,
                &principal,
                params,
                state.encryption.as_deref(),
            )
            .await?
            {
                tools::Dispatch::Complete(value) => value,
                tools::Dispatch::Search { plan, warning } => {
                    // Release both authorization locks and the pooled connection
                    // for provider I/O. The port carries only the frozen request.
                    let search = plan
                        .embed_after_commit(tx, state.encryption.as_deref())
                        .await?;
                    let (fresh, mut read) = authenticate(state, headers, agent_code).await?;
                    if fresh.agent_id != principal.agent_id {
                        return Err(ApiError::new(
                            StatusCode::UNAUTHORIZED,
                            "Agent identity changed",
                        ));
                    }
                    let outcome =
                        tools::finish_documentation_search(search, &mut read, &fresh, warning)
                            .await?;
                    read.commit().await?;
                    return Ok(success(id, outcome, modern.then_some(server)));
                }
            }
        }
        _ => {
            return Ok(rpc_error(
                if modern {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                },
                Some(id),
                -32601,
                "Method not found",
            ));
        }
    };
    tx.commit().await?;
    Ok(success(id, result, modern.then_some(server)))
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn decode_name(headers: &HeaderMap) -> Option<String> {
    let value = single_header(headers, "mcp-name")?;
    match value
        .strip_prefix("=?base64?")
        .and_then(|value| value.strip_suffix("?="))
    {
        Some(encoded) => String::from_utf8(STANDARD.decode(encoded).ok()?).ok(),
        None => Some(value.to_owned()),
    }
}

fn accepts_json(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|media| {
            let mut fields = media.split(';').map(str::trim);
            fields
                .next()
                .is_some_and(|field| field.eq_ignore_ascii_case("application/json"))
                && fields
                    .filter_map(|field| field.split_once('='))
                    .all(|(key, value)| {
                        !key.trim().eq_ignore_ascii_case("q")
                            || value
                                .trim()
                                .parse::<f32>()
                                .is_ok_and(|weight| weight > 0.0 && weight <= 1.0)
                    })
        })
}

fn supported_versions() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

fn rpc_error(status: StatusCode, id: Option<&Value>, code: i32, message: &'static str) -> Response {
    (
        status,
        Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})),
    )
        .into_response()
}

fn success(id: &Value, mut result: Value, modern_server: Option<Value>) -> Response {
    if let Some(server) = modern_server {
        result["resultType"] = json!("complete");
        result["_meta"][SERVER_META] = server;
    }
    let mut response = Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
