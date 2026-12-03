//! Standalone Streamable HTTP adapter for the canonical agent MCP endpoint.
//! Bodyless `rest_request` and positively admitted external MCP reads.

use std::sync::Arc;

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRequest, Path, Request, State},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::{PgPool, Postgres, Row, Transaction, query};
use galaris_params::ParameterEncryption;
use galaris_services::{mcp_read, rest_read};
use serde_json::{Value, json};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Clone)]
struct Context {
    reader: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool) -> Router {
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY")
        .ok()
        .filter(|value| {
            std::env::var("APP_ENV").as_deref() == Ok("dev") || value.trim().chars().count() >= 32
        })
        .and_then(|value| ParameterEncryption::new(&value).ok())
        .map(Arc::new);
    Router::new()
        .route(
            "/api/mcp/{agent_code}",
            post(serve).fallback(method_not_allowed),
        )
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(Context { reader, encryption })
}

fn detail(status: StatusCode, reason: &'static str) -> Response {
    (status, Json(json!({"detail": reason}))).into_response()
}

fn unavailable() -> Response {
    detail(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Agent MCP is unavailable",
    )
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({"detail": "An enabled agent MCP bearer token is required"})),
    )
        .into_response()
}

async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(json!({"detail": "This agent MCP endpoint is stateless"})),
    )
        .into_response()
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(uri) = origin
        .to_str()
        .ok()
        .and_then(|value| value.parse::<Uri>().ok())
    else {
        return false;
    };
    matches!(uri.scheme_str(), Some("http" | "https"))
        && uri.query().is_none()
        && uri.path() == "/"
        && uri
            .authority()
            .is_some_and(|authority| authority.as_str() == host)
}

fn accept_json(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT).is_none_or(|value| {
        value.to_str().ok().is_some_and(|value| {
            value.split(',').any(|entry| {
                matches!(
                    entry.trim().split(';').next().unwrap_or_default(),
                    "application/json" | "application/*" | "*/*"
                )
            })
        })
    })
}

fn result(id: &Value, value: Value) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"jsonrpc": "2.0", "id": id, "result": value})),
    )
        .into_response()
}

fn rpc_error(status: StatusCode, id: &Value, code: i32, detail: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": detail}})),
    )
        .into_response()
}

fn tool_error(id: &Value, message: &'static str) -> Response {
    result(
        id,
        json!({"content": [{"type": "text", "text": message}], "isError": true}),
    )
}

async fn snapshot(reader: &PgPool) -> Result<Transaction<'static, Postgres>, Response> {
    let mut tx = reader.begin().await.map_err(|_| unavailable())?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|_| unavailable())?;
    Ok(tx)
}

async fn authenticate(
    tx: &mut Transaction<'_, Postgres>,
    code: &str,
    token: &str,
) -> Result<i32, Response> {
    let row = query("SELECT a.id, EXISTS(SELECT 1 FROM public.agent_mcp_tokens WHERE agent_id=a.id
      AND enabled AND NOT hidden AND token_hash=pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($2,'UTF8')), 'hex')) AS allowed
      FROM public.agents a WHERE a.code=$1 AND a.deleted_at IS NULL")
        .bind(code).bind(token).fetch_optional(&mut **tx).await.map_err(|_| unavailable())?
        .ok_or_else(|| detail(StatusCode::NOT_FOUND, "Agent not found"))?;
    if !row
        .try_get::<bool, _>("allowed")
        .map_err(|_| unavailable())?
    {
        return Err(unauthorized());
    }
    row.try_get("id").map_err(|_| unavailable())
}

async fn serve(
    State(context): State<Context>,
    Path(agent_code): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !origin_allowed(headers) {
        return detail(StatusCode::FORBIDDEN, "Invalid MCP Origin");
    }
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 512)
        .map(str::to_owned)
    else {
        return unauthorized();
    };
    if headers.contains_key("x-galaris-run-context") {
        return unauthorized();
    }
    if !accept_json(headers) {
        return detail(StatusCode::NOT_ACCEPTABLE, "MCP requires application/json");
    }
    if headers.get("mcp-protocol-version").is_some_and(|value| {
        !value
            .to_str()
            .ok()
            .is_some_and(|version| PROTOCOLS.contains(&version))
    }) {
        return detail(StatusCode::BAD_REQUEST, "Unsupported MCP protocol version");
    }
    if agent_code.is_empty() || agent_code.chars().count() > 255 {
        return detail(StatusCode::NOT_FOUND, "Agent not found");
    }
    // Deny without opening the body, but do not hold a database snapshot while
    // the client streams it. Tool dispatch rechecks authority with the account.
    let mut admission = match snapshot(&context.reader).await {
        Ok(tx) => tx,
        Err(error) => return error,
    };
    if let Err(error) = authenticate(&mut admission, &agent_code, &token).await {
        return error;
    }
    if admission.commit().await.is_err() {
        return unavailable();
    }
    let Json(frame) = match Json::<Value>::from_request(request, &context).await {
        Ok(frame) => frame,
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return detail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "MCP request exceeds the supported size",
            );
        }
        Err(error) if error.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE => {
            return detail(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "MCP requires application/json",
            );
        }
        Err(_) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                &Value::Null,
                -32700,
                "Invalid JSON",
            );
        }
    };
    let id = &frame["id"];
    if frame["jsonrpc"] != "2.0"
        || !frame["method"].is_string()
        || frame
            .get("id")
            .is_some_and(|id| !(id.is_string() || id.is_i64() || id.is_u64()))
    {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            &Value::Null,
            -32600,
            "Invalid Request",
        );
    }
    if frame.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let params = &frame["params"];
    let method = frame["method"].as_str().unwrap_or_default();
    match method {
        "initialize" => {
            let Some(requested) = params["protocolVersion"].as_str() else {
                return rpc_error(StatusCode::OK, id, -32602, "Missing MCP protocol version");
            };
            let version = if PROTOCOLS.contains(&requested) {
                requested
            } else {
                PROTOCOLS[0]
            };
            result(
                id,
                json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "Galaris", "version": env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" | "tools/call" => {
            let mut tx = match snapshot(&context.reader).await {
                Ok(tx) => tx,
                Err(error) => return error,
            };
            let agent = match authenticate(&mut tx, &agent_code, &token).await {
                Ok(agent) => agent,
                Err(error) => return error,
            };
            if method == "tools/list" {
                let mut tools = match rest_read::available_tool(&mut tx, agent).await {
                    Ok(tool) => tool.into_iter().collect::<Vec<_>>(),
                    Err(_) => return unavailable(),
                };
                let bound =
                    match mcp_read::prepare_list(&mut tx, agent, context.encryption.as_deref())
                        .await
                    {
                        Ok(bound) => bound,
                        Err(_) => return unavailable(),
                    };
                if tx.commit().await.is_err() {
                    return unavailable();
                }
                tools.extend(mcp_read::list(bound).await);
                return result(id, json!({"tools":tools}));
            }
            let Some(name) = params["name"].as_str() else {
                return rpc_error(StatusCode::OK, id, -32602, "Missing tool name");
            };
            if name != "rest_request" {
                if !params.as_object().is_some_and(|params| {
                    params.iter().all(|(key, value)| match key.as_str() {
                        "name" | "arguments" => true,
                        // The normal SDK injects W3C tracing, including the
                        // installed propagator's baggage. These values never
                        // select authority and are not forwarded upstream.
                        "_meta" => value.as_object().is_some_and(|meta| {
                            meta.iter().all(|(key, value)| match key.as_str() {
                                "traceparent" | "tracestate" | "baggage" => value.is_string(),
                                "progressToken" => {
                                    value.is_string() || value.is_i64() || value.is_u64()
                                }
                                _ => false,
                            })
                        }),
                        _ => false,
                    })
                }) {
                    return rpc_error(
                        StatusCode::OK,
                        id,
                        -32602,
                        "MCP read continuations and extensions are not supported",
                    );
                }
                let first = match mcp_read::prepare_call(
                    &mut tx,
                    agent,
                    name,
                    context.encryption.as_deref(),
                )
                .await
                {
                    Ok(first) => first,
                    Err(error) => return tool_error(id, error.message()),
                };
                if tx.commit().await.is_err() {
                    return unavailable();
                }
                // Discover in the upstream session that will actually carry the
                // read. No PostgreSQL transaction spans provider I/O.
                let admitted = match first.discover(params["arguments"].clone()).await {
                    Ok(admitted) => admitted,
                    Err(error) => return tool_error(id, error.message()),
                };
                let mut current = match snapshot(&context.reader).await {
                    Ok(current) => current,
                    Err(error) => {
                        admitted.close().await;
                        return error;
                    }
                };
                let current_agent = match authenticate(&mut current, &agent_code, &token).await {
                    Ok(current_agent) => current_agent,
                    Err(error) => {
                        drop(current);
                        admitted.close().await;
                        return error;
                    }
                };
                let refreshed = mcp_read::prepare_call(
                    &mut current,
                    current_agent,
                    name,
                    context.encryption.as_deref(),
                )
                .await;
                if current.commit().await.is_err() {
                    admitted.close().await;
                    return unavailable();
                }
                let refreshed = match refreshed {
                    Ok(refreshed) => refreshed,
                    Err(error) => {
                        admitted.close().await;
                        return tool_error(id, error.message());
                    }
                };
                return match admitted.execute(refreshed).await {
                    Ok(value) => result(id, value),
                    Err(error) => tool_error(id, error.message()),
                };
            }
            let prepared = rest_read::prepare(
                &mut tx,
                agent,
                params["arguments"].clone(),
                context.encryption.as_deref(),
            )
            .await;
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error) => return tool_error(id, error.message()),
            };
            if tx.commit().await.is_err() {
                return unavailable();
            }
            match prepared.send().await {
                Ok(response) => {
                    let Ok(structured) = serde_json::to_value(response) else {
                        return unavailable();
                    };
                    result(
                        id,
                        json!({"content": [{"type": "text", "text": structured.to_string()}],
                        "structuredContent": structured, "isError": false}),
                    )
                }
                Err(error) => tool_error(id, error.message()),
            }
        }
        _ => rpc_error(StatusCode::OK, id, -32601, "Method not found"),
    }
}
