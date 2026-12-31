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

mod external;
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
        .layer(DefaultBodyLimit::disable())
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
    let (_principal, tx) = authenticate(&state, &headers, &agent_code, false).await?;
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
    // An approval reservation takes the owner lock. Do not upgrade SHARE
    // concurrently on two callers bearing the same principal.
    let reserve = body.as_ref().is_ok_and(|Json(value)| {
        value["method"] == "tools/call"
            && value["params"]["name"]
                .as_str()
                .is_some_and(tools::may_reserve)
    });
    let (principal, tx) = authenticate(&state, &headers, &agent_code, reserve).await?;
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
    mut tx: Transaction<'static, Postgres>,
    sources: &Sources,
    state: &AppState,
    agent_code: &str,
) -> Result<Response, ApiError> {
    let id = body
        .get("id")
        .filter(|id| id.is_string() || id.as_i64().is_some() || id.as_u64().is_some());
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
        // Stateless notifications have no response entity or side effect.
        return Ok(if method.starts_with("notifications/") {
            StatusCode::ACCEPTED.into_response()
        } else {
            rpc_error(StatusCode::BAD_REQUEST, None, -32600, "Missing request id")
        });
    };
    // This server emits one result per request. Legacy peers that support
    // events retain their existing wire format, JSON-only peers can read it
    // directly. The new protocol has no SSE framing.
    let as_json = modern || !accepts(headers, "text/event-stream");
    if as_json && !accepts(headers, "application/json") {
        return Ok(rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            Some(id),
            -32600,
            "No supported response media type",
        ));
    }
    let server = json!({"name": format!("Galaris — Agent {}", principal.agent_id), "version": env!("CARGO_PKG_VERSION")});
    let remote = state
        .encryption
        .as_deref()
        .filter(|_| principal.internal_driver)
        .map(|key| external::Exchange {
            templates: method == "resources/templates/list",
            kind: match method {
                "resources/templates/list" | "resources/list" | "resources/read" => {
                    crate::app::services::external_mcp::Kind::Resource
                }
                "prompts/list" | "prompts/get" => crate::app::services::external_mcp::Kind::Prompt,
                _ => crate::app::services::external_mcp::Kind::Tool,
            },
            principal: &principal,
            headers,
            state,
            code: agent_code,
            key,
        });
    let result = match method {
        "server/discover" if modern => json!({
            "supportedVersions": supported_versions(), "capabilities": {"tools": {},"resources":{},"prompts":{}}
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
            json!({"protocolVersion": chosen, "capabilities": {"tools": {},"resources":{},"prompts":{}}, "serverInfo": server})
        }
        "ping" => json!({}),
        "resources/templates/list" | "tools/list" | "prompts/list" | "resources/list" => {
            if params.get("cursor").is_some() {
                return Ok(failure(as_json, id, -32602, "Invalid cursor"));
            }
            if let Some(remote) = remote {
                let result = remote.list(tx).await?;
                return Ok(success(id, result, modern.then_some(server), as_json));
            }
            match method {
                "resources/templates/list" => json!({"resourceTemplates":[]}),
                "resources/list" => json!({"resources":[]}),
                "prompts/list" => json!({"prompts":[]}),
                _ => {
                    json!({"tools":tools::list(&mut tx,&principal,state.encryption.as_deref()).await?})
                }
            }
        }
        "prompts/get" | "resources/read" => {
            let Some(name) = params[if method == "prompts/get" {
                "name"
            } else {
                "uri"
            }]
            .as_str() else {
                return Ok(failure(as_json, id, -32602, "Missing capability name"));
            };
            if let Some(remote) = remote {
                let result = remote.invoke(tx, name, params).await?;
                if result["_meta"]["galaris.authorization/v1"].is_object() {
                    return Ok(frame(
                        as_json,
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":result["content"][0]["text"],"data":result["_meta"]}}),
                    ));
                }
                if result["isError"] != true {
                    return Ok(success(id, result, modern.then_some(server), as_json));
                }
            }
            return Ok(failure(
                as_json,
                id,
                -32001,
                "Capability not available for this agent",
            ));
        }
        "tools/call"
            if params["name"] == crate::app::services::native_capabilities::SERVICES_LIST.name =>
        {
            let Some(authority) = tools::inventory::admit(&mut tx, &principal).await? else {
                return Ok(success(
                    id,
                    tools::tool_error("Tool not available for this agent"),
                    modern.then_some(server),
                    as_json,
                ));
            };
            if let Some(remote) = remote {
                let result = remote.inventory(tx, params, authority).await?;
                return Ok(success(id, result, modern.then_some(server), as_json));
            }
            let native = tools::list(&mut tx, &principal, None).await?;
            tools::inventory::present(&mut tx, &principal, params, &native, &[]).await?
        }
        "tools/call" => {
            if let Some(remote) = remote
                && let Some(name) = params["name"]
                    .as_str()
                    .filter(|name| !tools::reserved(name))
            {
                let result = remote.invoke(tx, name, params).await?;
                return Ok(success(id, result, modern.then_some(server), as_json));
            }
            match tools::dispatch(
                &state.pool,
                sources,
                &mut tx,
                &principal,
                params,
                state.encryption.as_deref(),
            )
            .await?
            {
                tools::Dispatch::Complete(value) => value,
                tools::Dispatch::Deferred(job) => {
                    let key = state.encryption.clone().ok_or_else(ApiError::internal)?;
                    tx.commit().await?;
                    // A client disconnect cannot abandon a paid operation.
                    let result = {
                        let pool = state.pool.clone();
                        let shutdown = state.shutdown.clone();
                        tokio::spawn(async move { job.execute(&pool, &key, shutdown).await })
                    }
                    .await
                    .map_err(|_| ApiError::internal())?;
                    let (fresh, read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id
                        || fresh.token_id != principal.token_id
                        || !fresh.internal_driver
                    {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let outcome = match result {
                        Ok(data) if matches!(params["name"].as_str(),Some("file_move"|"file_delete")) => tools::approval_result(Value::String(data.to_string())),
                        Ok(data) => tools::approval_result(data),
                        Err(crate::app::inference::contracts::InferenceError::Storage) => {
                            return Err(ApiError::internal());
                        }
                        Err(_) => tools::tool_error(
                            "Operation unavailable or authorization changed.",
                        ),
                    };
                    read.commit().await?;
                    return Ok(success(id, outcome, modern.then_some(server), as_json));
                }
                tools::Dispatch::Attachment(accounts, plan, args, warning) => {
                    tx.commit().await?;
                    let result = Box::pin(plan.execute(state)).await;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id || fresh.token_id != principal.token_id {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let same = tools::attachment_plan(&mut read, &fresh, plan.tool(), &args).await?
                        .is_some_and(|(current, item)| current == accounts && item.signature() == plan.signature());
                    let result = match result {
                        Ok(data) if same => tools::wrap_result(Value::String(data.to_string()), false, warning),
                        Err(crate::app::inference::contracts::InferenceError::Storage) => return Err(ApiError::internal()),
                        _ => tools::tool_error("Attachment unavailable."),
                    };
                    read.commit().await?;
                    return Ok(success(id, result, modern.then_some(server), as_json));
                }
                tools::Dispatch::SearchWeb(pending) => {
                    tx.commit().await?;
                    let result = Box::pin(pending.plan.execute()).await;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id || fresh.token_id != principal.token_id {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let same = tools::search::account(&mut read, &fresh).await? == Some(pending.account);
                    read.commit().await?;
                    let result = if same {
                        tools::approval_result(result)
                    } else {
                        tools::tool_error("Search authorization changed.")
                    };
                    return Ok(success(id, result, modern.then_some(server), as_json));
                }
                tools::Dispatch::ConsoleStatus(probe) => {
                    let binding = probe.binding;
                    tx.commit().await?;
                    let status = Box::pin(probe.inspect()).await;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id || fresh.token_id != principal.token_id {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let same = Box::pin(tools::console_probe(&mut read, &fresh, state.encryption.as_deref()))
                        .await?.is_some_and(|probe| probe.binding == binding);
                    read.commit().await?;
                    let result = if same {
                        tools::approval_result(status)
                    } else {
                        tools::tool_error("Console authorization changed.")
                    };
                    return Ok(success(id, result, modern.then_some(server), as_json));
                }
                tools::Dispatch::Mail(mut plan) => {
                    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
                    tx.commit().await?;
                    if plan.requires_source(){
                        let same=Box::pin(plan.verify_source()).await;
                        let (verified,mut grant)=authenticate(state,headers,agent_code,false).await?;
                        if verified.agent_id!=principal.agent_id||verified.token_id!=principal.token_id||!verified.internal_driver {
                            return Err(ApiError::unauthenticated(headers));
                        }
                        if !same||!Box::pin(plan.claim_submission(&mut grant,key,verified.agent_id)).await?{
                            return Ok(success(id,tools::tool_error("Mail source or account is unavailable."),modern.then_some(server), as_json));
                        }
                        grant.commit().await?;
                    }
                    let mut result = Box::pin(plan.execute(&state.pool)).await;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id
                        || fresh.token_id != principal.token_id
                        || !fresh.internal_driver
                    {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    if plan.status() && let Some(folders) = result.take()
                        && Box::pin(plan.current(&mut read, key, fresh.agent_id)).await?
                    {
                        read.commit().await?;
                        result = Box::pin(plan.check_status(folders)).await;
                        let (checked, tx) = authenticate(state, headers, agent_code, false).await?;
                        if checked.agent_id != principal.agent_id
                            || checked.token_id != principal.token_id
                            || !checked.internal_driver
                        {
                            return Err(ApiError::unauthenticated(headers));
                        }
                        read = tx;
                    }
                    if let Some(sent)=result.as_ref().and_then(|v|plan.archive(v))
                        && Box::pin(plan.current(&mut read,key,fresh.agent_id)).await?
                        && let Some(delivered)=result.take(){
                        read.commit().await?;
                        result=Some(Box::pin(sent.save(delivered)).await);
                        let (checked,tx)=authenticate(state,headers,agent_code,false).await?;
                        if checked.agent_id!=principal.agent_id||checked.token_id!=principal.token_id||!checked.internal_driver{
                            return Err(ApiError::unauthenticated(headers));
                        }
                        read=tx;
                    }
                    let outcome = Box::pin(plan.finish(&mut read, key, fresh.agent_id, result)).await?;
                    read.commit().await?;
                    return Ok(success(id, outcome, modern.then_some(server), as_json));
                }
                #[cfg(target_os = "linux")]
                tools::Dispatch::FileSearch(plan,admission) => {
                    let vectors=match Box::pin(admission.search(state,tx)).await {
                        Ok((_,vectors))=>Some(vectors),
                        Err(error) if matches!(error.status(),StatusCode::BAD_GATEWAY|StatusCode::SERVICE_UNAVAILABLE)=>None,
                        Err(error)=>return Err(error),
                    };
                    let (fresh,mut read)=authenticate(state,headers,agent_code,false).await?;
                    if fresh.agent_id!=principal.agent_id || fresh.token_id!=principal.token_id
                        || !fresh.internal_driver || fresh.managed || fresh.task.is_some()
                    {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let outcome=Box::pin(plan.finish(&mut read,&fresh,vectors)).await?;
                    read.commit().await?;
                    return Ok(success(id, outcome, modern.then_some(server), as_json));
                }
                #[cfg(target_os="linux")]
                tools::Dispatch::MediaAnalysis(mut plan) => {
                    tx.commit().await?;
                    let same=|fresh:&Principal|fresh.agent_id==principal.agent_id
                        && fresh.token_id==principal.token_id && fresh.internal_driver
                        && !fresh.managed && fresh.task.is_none() && fresh.french==principal.french;
                    let unavailable=||tools::tool_error("Media unavailable or authorization changed.");
                    if Box::pin(plan.decode(&state.shutdown)).await.is_err(){
                        return Ok(success(id,unavailable(),modern.then_some(server), as_json));
                    }
                    while plan.needs_speech(){
                        let (fresh,segment)=authenticate(state,headers,agent_code,false).await?;
                        if !same(&fresh){return Err(ApiError::unauthenticated(headers))}
                        match Box::pin(plan.transcribe_next(segment,state.pool.clone(),state.encryption.as_deref(),state.shutdown.clone())).await{
                            Ok(())=>(),
                            Err(crate::app::inference::contracts::InferenceError::Storage)=>return Err(ApiError::internal()),
                            Err(_)=>return Ok(success(id,unavailable(),modern.then_some(server), as_json)),
                        }
                    }
                    let (fresh,admission)=authenticate(state,headers,agent_code,false).await?;
                    if !same(&fresh){return Err(ApiError::unauthenticated(headers))}
                    let answer=Box::pin(plan.execute(admission,state.pool.clone(),state.encryption.as_deref(),state.shutdown.clone())).await;
                    let (fresh,mut read)=authenticate(state,headers,agent_code,false).await?;
                    if !same(&fresh){return Err(ApiError::unauthenticated(headers))}
                    let result=match answer{
                        Ok(data)=>Box::pin(plan.finish(&mut read,state.encryption.as_deref(),data)).await,
                        Err(error)=>Err(error),
                    };
                    let payload=match result{
                        Ok(value)=>tools::wrap_result(value,false,None),
                        Err(crate::app::inference::contracts::InferenceError::Storage)=>return Err(ApiError::internal()),
                        Err(_)=>return Ok(success(id,unavailable(),modern.then_some(server), as_json)),
                    };
                    read.commit().await?;
                    return Ok(success(id, payload, modern.then_some(server), as_json));
                }
                tools::Dispatch::Voices(plan) => {
                    tx.commit().await?;
                    let voices = plan.discover(state).await;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
                    if fresh.agent_id != principal.agent_id
                        || fresh.token_id != principal.token_id
                        || !fresh.internal_driver
                    {
                        return Err(ApiError::unauthenticated(headers));
                    }
                    let outcome = plan.finish(&mut read, &fresh, voices).await?;
                    read.commit().await?;
                    return Ok(success(id, outcome, modern.then_some(server), as_json));
                }
                tools::Dispatch::Search { plan, warning } => {
                    // Release both authorization locks and the pooled connection
                    // for provider I/O. The port carries only the frozen request.
                    let search = plan
                        .embed_after_commit(tx, state.encryption.as_deref())
                        .await?;
                    let (fresh, mut read) = authenticate(state, headers, agent_code, false).await?;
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
                    return Ok(success(id, outcome, modern.then_some(server), as_json));
                }
            }
        }
        _ => {
            return Ok(if modern {
                rpc_error(StatusCode::NOT_FOUND, Some(id), -32601, "Method not found")
            } else {
                failure(as_json, id, -32601, "Method not found")
            });
        }
    };
    tx.commit().await?;
    Ok(success(id, result, modern.then_some(server), as_json))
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

fn accepts(headers: &HeaderMap, content_type: &str) -> bool {
    if !headers.contains_key(header::ACCEPT) {
        return true;
    }
    let group = content_type.split_once('/').unwrap().0;
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|media| {
            let mut fields = media.split(';').map(str::trim);
            let name = fields.next()?;
            let specificity = if name.eq_ignore_ascii_case(content_type) {
                2
            } else if name
                .strip_suffix("/*")
                .is_some_and(|kind| kind.eq_ignore_ascii_case(group))
            {
                1
            } else if name == "*/*" {
                0
            } else {
                return None;
            };
            let allowed = fields
                .filter_map(|field| field.split_once('='))
                .all(|(key, value)| {
                    !key.trim().eq_ignore_ascii_case("q")
                        || value
                            .trim()
                            .parse::<f32>()
                            .is_ok_and(|weight| weight > 0.0 && weight <= 1.0)
                });
            Some((specificity, allowed))
        })
        .max()
        .is_some_and(|(_, allowed)| allowed)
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

fn success(id: &Value, mut result: Value, modern_server: Option<Value>, as_json: bool) -> Response {
    if let Some(server) = modern_server {
        result["resultType"] = json!("complete");
        result["_meta"][SERVER_META] = server;
    }
    frame(as_json, json!({"jsonrpc":"2.0","id":id,"result":result}))
}
fn failure(as_json: bool, id: &Value, code: i32, message: &str) -> Response {
    frame(
        as_json,
        json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
    )
}
// The legacy event stream emits one SSE message per POST. Keep the
// application JSON compact so text embedded in a result cannot add events.
fn frame(as_json: bool, value: Value) -> Response {
    let mut response = if as_json {
        Json(value).into_response()
    } else {
        (
            [
                (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
                (header::HeaderName::from_static("x-accel-buffering"), "no"),
            ],
            format!("event: message\r\ndata: {value}\r\n\r\n"),
        )
            .into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
