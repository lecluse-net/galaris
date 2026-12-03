//! Connection metadata and browser policy controls.

use std::collections::BTreeMap;

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_agent::{authorization::{lock_manager, managed_for_read}, dialogue::human_scope_for_read};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_connection::{
    function_configuration::{self as configuration, Account, Policy},
    function_policy::{Source, State as FunctionState},
    permission_options,
};
use galaris_database::{PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_services::file_share_function_catalogue::definitions;
use galaris_services::management_read;
use galaris_services::permission_catalog::integrated_connection_tools;
use galaris_user::access::{AccessMethod, lock_bound_credential};
use serde::Deserialize;
use serde_json::{Value, json};

const DETAILS: &[&str] = &["CONNECTION_ACCESS", "CONNECTION_EDIT"];
const DISCOVER: &[&str] = &[
    "CONNECTION_ACCESS", "CONNECTION_EDIT", "PERMISSION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE",
];
const DECIDE: &str = "PERMISSION_DECIDE";
const REVOKE: &str = "PERMISSION_REVOKE";
const WRITE: &[&str] = &[DECIDE, REVOKE];
const MANAGE_ALL: &str = "AGENT_MANAGE_ALL";
const NOT_FOUND: &str = "connection_api.errors.not_found";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(Router::new()
        .route("/api/connections/permission-options", get(permission_choices).head(reject_method).fallback(reject_method))
        .route("/api/connections/service-options", get(service_options).head(reject_method).fallback(reject_method))
        .route("/api/connections/{connection_id}", get(details).fallback(reject_method))
        .route("/api/connections/{connection_id}/functions", get(functions).fallback(reject_method))
        .route("/api/connections/{connection_id}/capabilities", put(set_capability).fallback(reject_method))
        .with_state(Context { api, writer }))
}

fn id(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let raw = match raw.split_once('.') {
        Some((integer, fraction)) if !fraction.is_empty() && fraction.bytes().all(|n| n == b'0') => integer,
        Some(_) => return None,
        None => raw,
    };
    let bytes = raw.as_bytes();
    if bytes.iter().enumerate().any(|(i, n)| *n == b'_' &&
        (i == 0 || !bytes[i - 1].is_ascii_digit() || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit)))
    {
        return None;
    }
    raw.replace('_', "").parse().or_else(|error: std::num::ParseIntError| match error.kind() {
        std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
        std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
        _ => Err(error),
    }).ok()
}

async fn details(
    State(context): State<Context>, headers: HeaderMap, Path(raw): Path<String>,
) -> Response {
    if matches!(raw.as_str(), "function-permissions" | "find-by-param" | "overview") {
        return problem(StatusCode::NOT_FOUND, "Not Found");
    }
    let target = id(&raw);
    context.api.authorized_response(&headers, DETAILS, |db, caller| Box::pin(async move {
        let Some(target) = target else { return Ok(invalid_id()) };
        let Some(account) = configuration::account(db, target).await? else {
            return Ok(localized(db, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await?);
        };
        let scope = managed_for_read(db, account.agent, caller.identity.user_id, &caller.codes).await?;
        if !scope && !human_scope_for_read(db, caller.identity.user_id, &caller.codes)
            .await?.contains(&account.agent)
        {
            return Ok(localized(db, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await?);
        }
        Ok(Json(json!({"id":account.id, "service_id":account.service, "agent_id":account.agent,
            "active":account.active,"managed":scope})).into_response())
    })).await
}

async fn service_options(State(context): State<Context>, headers: HeaderMap) -> Response {
    context
        .api
        .authorized_response(&headers, DETAILS, |db, caller| {
            Box::pin(async move {
                let include_globals = caller.codes.iter().any(|code| {
                    management_read::READ_PRIVILEGES.contains(&code.as_str())
                });
                Ok(Json(management_read::connection_options(db, include_globals).await?).into_response())
            })
        })
        .await
}

async fn permission_choices(
    State(context): State<Context>, headers: HeaderMap, uri: Uri,
) -> Response {
    context.api.authorized_response(&headers, permission_options::READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let fields = query_fields(uri.query());
        let mut errors = Vec::new();
        let skip = bound(&fields, "skip", 0, 0, None, &mut errors);
        let limit = bound(&fields, "limit", permission_options::DEFAULT_LIMIT, 1,
                          Some(permission_options::MAX_LIMIT), &mut errors);
        let (Some(skip), Some(limit)) = (skip, limit) else {
            return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":errors}))).into_response());
        };
        let options = permission_options::read(db, caller.identity.user_id, &caller.codes, skip, limit)
            .await?.into_iter().map(|option| {
                let icon = option.service_icon_json.as_deref().map(
                    serde_json::from_str::<Option<BTreeMap<String, String>>>
                ).transpose().map_err(|_| galaris_database::Error::Protocol("invalid stored Service icon".into()))?.flatten();
                Ok(json!({
                    "id":option.id, "agent_id":option.agent_id, "service_id":option.service_id,
                    "active":true, "service_code":option.service_code, "service_label":option.service_label,
                    "service_can_edit":option.service_can_edit, "service_can_disable":option.service_can_disable,
                    "service_icon":icon,
                }))
            }).collect::<Result<Vec<_>, galaris_database::Error>>()?;
        Ok(Json(options).into_response())
    })).await
}

fn bound(
    fields: &BTreeMap<String, String>, field: &str, default: i64, min: i64,
    max: Option<i64>, errors: &mut Vec<Value>,
) -> Option<i64> {
    let Some(raw) = fields.get(field) else { return Some(default) };
    let (kind, message) = match id(raw) {
        None => ("int_parsing", "Input should be a valid integer, unable to parse string as an integer".into()),
        Some(value) if value < min => ("greater_than_equal", format!("Input should be greater than or equal to {min}")),
        Some(value) => match max {
            Some(max) if value > max => ("less_than_equal", format!("Input should be less than or equal to {max}")),
            _ => return Some(value),
        },
    };
    let message = if raw.is_empty() { message } else { message.replace(raw, "<redacted>") };
    errors.push(json!({"loc":["query",field],"type":kind,"msg":message}));
    None
}

async fn functions(
    State(context): State<Context>, headers: HeaderMap, Path(raw): Path<String>,
) -> Response {
    let target = id(&raw);
    context.api.authorized_response(&headers, DISCOVER, |db, caller| Box::pin(async move {
        let Some(target) = target else { return Ok(invalid_id()) };
        let Some(account) = configuration::account(db, target).await? else {
            return Ok(localized(db, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await?);
        };
        if !managed_for_read(db, account.agent, caller.identity.user_id, &caller.codes).await? {
            return Ok(localized(db, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await?);
        }
        if !account.active {
            let message = caller.message(db, "connection_api.errors.inactive").await?;
            return Ok(Json(json!({"success":false,"message":message,"functions":[]})).into_response());
        }
        let tools: Vec<_> = if account.integrated_file_share {
            definitions().iter().map(|tool| (tool.name.as_str(), tool.description.as_str(),
                                            tool.default_state, tool.conversation_enabled())).collect()
        } else {
            let Some(tools) = integrated_connection_tools(db, account.service).await? else {
                return Ok(unsupported());
            };
            tools.into_iter().map(|tool| (tool.name, tool.description, tool.default_state, tool.conversation_enabled)).collect()
        };
        let names = tools.iter().map(|tool| tool.0.to_owned()).collect::<Vec<_>>();
        let policies = configuration::read_policies(db, account, &names, "tool").await?;
        let functions = tools.into_iter().zip(policies).map(|((name, description, default, conversation), mut policy)| {
            policy.software = Some(default);
            let mut value = projection(name, "tool", policy);
            value["key"] = json!(json!(["tool", name, "native"]).to_string());
            value["source"] = json!("native");
            value["description"] = json!(description);
            value["conversation_enabled"] = json!(conversation);
            value
        }).collect::<Vec<_>>();
        Ok(Json(json!({"success":true,"message":format!("{} function(s) available", functions.len()),
            "functions":functions})).into_response())
    })).await
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Override {
    Default,
    Enabled,
    Disabled,
    Ask,
}

impl Override {
    fn privileges(self) -> &'static [&'static str] {
        if matches!(self, Self::Disabled | Self::Ask) { WRITE } else { &[DECIDE] }
    }

    fn committed(self) -> Option<FunctionState> {
        match self {
            Self::Default => None,
            Self::Enabled => Some(FunctionState::Enabled),
            Self::Disabled => Some(FunctionState::Disabled),
            Self::Ask => Some(FunctionState::Ask),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[default]
    Tool,
    Resource,
    Prompt,
}

impl Kind {
    fn label(&self) -> &'static str {
        match self { Self::Tool => "tool", Self::Resource => "resource", Self::Prompt => "prompt" }
    }
}

#[derive(Deserialize)]
struct Change {
    function_name: String,
    state: Override,
    #[serde(default)]
    capability_kind: Kind,
    #[serde(default)]
    global_policy: bool,
    #[serde(default)]
    inherit_connection: bool,
}

async fn set_capability(
    State(context): State<Context>, Path(raw): Path<String>, request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let preliminary = match context.api.authorize(&parts.headers, WRITE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if !matches!(preliminary.method, AccessMethod::BrowserJwt { .. }) {
        return context.api.authorized_response(&parts.headers, WRITE, |db, caller| Box::pin(async move {
            Ok(localized(db, &caller, StatusCode::FORBIDDEN, "user_api.errors.web_session_required").await?)
        })).await;
    }
    let Some(target) = id(&raw) else { return invalid_id() };
    let Ok(bytes) = to_bytes(body, 2 * 1024 * 1024).await else {
        return problem(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let Ok(change) = serde_json::from_slice::<Change>(&bytes) else {
        return validation(json!(["body"]), "value_error", "Invalid capability policy");
    };
    if change.function_name.is_empty() || change.function_name.chars().count() > 2000 {
        return validation(json!(["body", "function_name"]), "value_error", "Invalid bounded MCP capability name");
    }
    // The historical model bounds character length and the domain additionally
    // bounds UTF-8 bytes before it runs a SQL write.
    let byte_limit = if matches!(change.capability_kind, Kind::Resource) { 2000 } else { 255 };
    if change.function_name.len() > byte_limit { return internal() }
    let Ok(mut tx) = context.writer.begin().await else { return internal() };
    let actor = preliminary.user_id;
    let role = preliminary.role_id;
    let result = async {
        let credential = lock_bound_credential(&mut tx, actor, preliminary.bound_credential()).await?;
        let mut granted = false;
        if credential {
            for privilege in change.state.privileges() {
                if lock_effective_privilege(&mut tx, actor, role, privilege).await? {
                    granted = true;
                    break;
                }
            }
        }
        let caller = match context.api.authorize_context_on(&mut tx, &parts.headers, WRITE).await {
            Ok(caller) => caller,
            Err(denial) => return Ok(denial),
        };
        if !granted || caller.identity != preliminary {
            return Ok(problem(StatusCode::FORBIDDEN, "Missing permission decision privilege"));
        }
        let Some(account) = configuration::account(&mut tx, target).await? else {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        };
        let all = caller.codes.iter().any(|code| code == MANAGE_ALL)
            && lock_effective_privilege(&mut tx, actor, role, MANAGE_ALL).await?;
        // Check scope before waiting on configuration for an unrelated agent.
        if !all && !managed_for_read(&mut tx, account.agent, actor, &[]).await? {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        }
        if change.global_policy && !all {
            return localized(&mut tx, &caller, StatusCode::FORBIDDEN, NOT_FOUND).await;
        }
        if !configuration::lock_service(&mut tx, account.service).await? {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        }
        let Some(manager) = lock_manager(&mut tx, account.agent).await? else {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        };
        if !all && manager != actor {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        }
        let Some(account) = configuration::lock_account(&mut tx, account).await? else {
            return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
        };
        let kind = change.capability_kind.label();
        let software = if account.integrated_file_share {
            (kind == "tool").then(|| definitions().iter().find(|tool| tool.name == change.function_name)
                .map(|tool| tool.default_state)).flatten()
        } else {
            // Only a named local tool can be disabled. Never create an enable,
            // Ask, inheritance, resource or global rule via this new scope.
            if change.global_policy || kind != "tool" || !matches!(change.state, Override::Disabled) {
                return Ok(unsupported());
            }
            let Some(tool) = integrated_connection_tools(&mut tx, account.service).await?
                .and_then(|tools| tools.into_iter().find(|tool| tool.name == change.function_name)) else {
                return Ok(unsupported());
            };
            Some(tool.default_state)
        };
        let (policy, count) = configuration::save(&mut tx, account, configuration::Update {
            name: &change.function_name, kind, state: change.state.committed(), software,
            global: change.global_policy, inherit_connection: change.inherit_connection,
        }).await?;
        let mut value = projection(&change.function_name, kind, policy);
        value["local_override_count"] = json!(count);
        tx.commit().await?;
        Ok(Json(value).into_response())
    }.await;
    result.unwrap_or_else(|error: galaris_database::Error| {
        let code = error.as_database_error().and_then(|error| error.code());
        eprintln!("Native Connection policy write failed ({})", code.as_deref().unwrap_or("unknown"));
        internal()
    })
}

fn projection(name: &str, kind: &str, policy: Policy) -> Value {
    let effective = policy.effective();
    let source = policy.source();
    let state_source = match (source, policy.software) {
        (Source::Software, Some(_)) => "native_default",
        (Source::Software, None) => "external_default",
        _ => source.label(),
    };
    json!({
        "name":name, "capability_kind":kind,
        "connection_state":policy.local.map(FunctionState::label).unwrap_or("default"),
        "global_state":policy.global.map(FunctionState::label).unwrap_or("default"),
        "effective":effective != FunctionState::Disabled, "effective_state":effective.label(),
        "default_state":policy.software.unwrap_or(FunctionState::Enabled).label(),
        "policy_source":source.label(),"state_source":state_source,
    })
}

async fn localized(
    db: &mut PgConnection, caller: &AuthorizedRead, status: StatusCode, key: &'static str,
) -> Result<Response, galaris_database::Error> {
    Ok(problem(status, caller.message(db, key).await?))
}

fn problem(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn invalid_id() -> Response {
    validation(json!(["path", "connection_id"]), "int_parsing",
        "Input should be a valid integer, unable to parse string as an integer")
}

fn validation(location: Value, kind: &str, message: &str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({
        "detail":[{"loc":location,"type":kind,"msg":message}]
    }))).into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

fn unsupported() -> Response {
    problem(StatusCode::NOT_IMPLEMENTED, "This Service function catalogue is not available in the standalone server")
}
