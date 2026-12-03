//! Native HTTP for the existing per-Agent Skill authorization matrix.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, put},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool, query};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_skill::standalone_catalogue_read::authorization::{
    self, Fault, Filter, Scope, State as PolicyState,
};
use galaris_user::access::lock_bound_credential;
use serde_json::{Value, json};

const ASSIGN: &str = "SKILL_ASSIGN";
const ALL: &str = "AGENT_MANAGE_ALL";
const BAD_INTEGER: &str = "Input should be a valid integer, unable to parse string as an integer";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(reader: PgPool, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/skills/authorizations",
                get(matrix).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/{skill_id}/authorization/agents/{agent_id}",
                put(write).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
            }),
    )
}

async fn matrix(
    State(context): State<Context>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    context
        .api
        .authorized_response(&headers, &[ASSIGN], move |db, caller| {
            Box::pin(async move {
                let fields = query_fields(uri.query());
                let mut problems = Vec::new();
                let mut filter = |key| match fields.get(key) {
                    None => None,
                    Some(raw) => match integer(raw) {
                        Some(n) if n > 0 => Some(n),
                        Some(_) => {
                            problems.push(issue(
                                "query",
                                key,
                                "greater_than",
                                "Input should be greater than 0",
                                raw,
                            ));
                            None
                        }
                        None => {
                            problems.push(issue("query", key, "int_parsing", BAD_INTEGER, raw));
                            None
                        }
                    },
                };
                let filter = Filter {
                    agent: filter("agent_id"),
                    skill: filter("skill_id"),
                    category: filter("category_id"),
                };
                if !problems.is_empty() {
                    return Ok(invalid(problems));
                }
                let scope = Scope {
                    user: caller.identity.user_id,
                    global: caller.codes.iter().any(|code| code == ALL),
                };
                Ok(match authorization::list(db, scope, filter).await? {
                    Ok(matrix) => Json(matrix).into_response(),
                    Err(fault) => rejected(fault),
                })
            })
        })
        .await
}

async fn write(
    State(context): State<Context>,
    Path((raw_skill, raw_agent)): Path<(String, String)>,
    request: Request,
) -> Response {
    if let Err(denial) = context.api.authorize(request.headers(), &[ASSIGN]).await {
        return denial;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, 64 * 1024).await else {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let value = match body_object(&parts.headers, &bytes) {
        Ok(value) => value,
        Err(error) => return invalid(vec![error]),
    };
    let mut problems = Vec::new();
    let skill = integer(&raw_skill).or_else(|| {
        problems.push(issue(
            "path",
            "skill_id",
            "int_parsing",
            BAD_INTEGER,
            &raw_skill,
        ));
        None
    });
    let agent = integer(&raw_agent).or_else(|| {
        problems.push(issue(
            "path",
            "agent_id",
            "int_parsing",
            BAD_INTEGER,
            &raw_agent,
        ));
        None
    });
    let state = match value.get("state") {
        Some(Value::String(value)) if value == "default" => Some(PolicyState::Default),
        Some(Value::String(value)) if value == "enabled" => Some(PolicyState::Enabled),
        Some(Value::String(value)) if value == "disabled" => Some(PolicyState::Disabled),
        None => {
            problems.push(issue("body", "state", "missing", "Field required", ""));
            None
        }
        Some(value) => {
            problems.push(issue(
                "body",
                "state",
                "literal_error",
                "Input should be 'default', 'enabled' or 'disabled'",
                value.as_str().unwrap_or_default(),
            ));
            None
        }
    };
    let (Some(skill), Some(agent), Some(state)) = (skill, agent, state) else {
        return invalid(problems);
    };
    apply(&context, &parts.headers, skill, agent, state)
        .await
        .unwrap_or_else(database_error)
}

async fn apply(
    context: &Context,
    headers: &HeaderMap,
    skill: i64,
    agent: i64,
    state: PolicyState,
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    authorization::lock_catalogue(&mut tx).await?;

    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, &[ASSIGN])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    let user = caller.identity.user_id;
    let role = caller.identity.role_id;
    let bound = lock_bound_credential(&mut tx, user, caller.identity.bound_credential()).await?;
    let granted = bound && lock_effective_privilege(&mut tx, user, role, ASSIGN).await?;
    let global = granted && lock_effective_privilege(&mut tx, user, role, ALL).await?;
    // A revoked credential or role may not mutate an assignment after an
    // advisory/identity lock wait. A personal API token follows the existing
    // privilege guard, with no new browser-only restriction.
    let verified = match context
        .api
        .authorize_context_on(&mut tx, headers, &[ASSIGN])
        .await
    {
        Ok(verified) => verified,
        Err(denial) => return Ok(denial),
    };
    if !bound || verified.identity != caller.identity {
        let message = caller
            .message(&mut tx, "authorize_api.errors.not_authenticated")
            .await?;
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({ "detail": message })),
        )
            .into_response());
    }
    if !granted {
        let template = caller
            .message(&mut tx, "authorize_api.errors.missing_privilege")
            .await?;
        return Ok(detail(
            StatusCode::FORBIDDEN,
            template.replace("${privileges}", "['SKILL_ASSIGN']"),
        ));
    }

    let updated = match authorization::set_agent(
        &mut tx,
        Scope { user, global },
        skill,
        agent,
        state,
        |connection, id| {
            Box::pin(galaris_harnesses::selection_read::needs_skill_projection(
                connection, id,
            ))
        },
    )
    .await?
    {
        Ok(updated) => updated,
        Err(fault) => return Ok(rejected(fault)),
    };
    tx.commit().await?;
    Ok(Json(updated.receipt().await?).into_response())
}

fn rejected(fault: Fault) -> Response {
    match fault {
        Fault::AgentNotManaged => detail(StatusCode::NOT_FOUND, "Agent introuvable"),
        Fault::AgentIncompatible(id) => detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Agent compatible avec les compétences introuvable : {id}"),
        ),
        Fault::SkillNotFound => detail(StatusCode::NOT_FOUND, "Compétence introuvable"),
    }
}

fn body_object(headers: &HeaderMap, bytes: &[u8]) -> Result<Value, Value> {
    if bytes.is_empty() {
        return Err(json!({"loc":["body"],"type":"missing","msg":"Field required"}));
    }
    if headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|kind| {
            let essence = kind
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            !essence
                .strip_prefix("application/")
                .is_some_and(|kind| kind == "json" || kind.ends_with("+json"))
        })
    {
        return Err(object_error());
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|error| {
        let prefix: usize = bytes
            .split_inclusive(|&byte| byte == b'\n')
            .take(error.line().saturating_sub(1))
            .map(<[u8]>::len)
            .sum();
        let point = if error.is_eof() {
            bytes.len()
        } else {
            prefix + error.column().saturating_sub(1)
        };
        let offset = String::from_utf8_lossy(&bytes[..point.min(bytes.len())])
            .chars()
            .count();
        json!({"loc":["body",offset],"type":"json_invalid","msg":"JSON decode error"})
    })?;
    match raw {
        Value::Object(_) => Ok(raw),
        Value::Null => Err(json!({"loc":["body"],"type":"missing","msg":"Field required"})),
        _ => Err(object_error()),
    }
}

fn object_error() -> Value {
    json!({"loc":["body"],"type":"model_attributes_type","msg":"Input should be a valid dictionary or object to extract fields from"})
}

fn integer(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let raw = match raw.split_once('.') {
        Some((integer, decimal)) if !decimal.is_empty() && decimal.bytes().all(|b| b == b'0') => {
            integer
        }
        Some(_) => return None,
        None => raw,
    };
    let bytes = raw.as_bytes();
    if bytes.iter().enumerate().any(|(i, b)| {
        *b == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    raw.replace('_', "")
        .parse()
        .or_else(|error: std::num::ParseIntError| match error.kind() {
            std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
            _ => Err(error),
        })
        .ok()
}

fn issue(src: &str, key: &str, kind: &str, msg: &str, submitted: &str) -> Value {
    let msg = if submitted.is_empty() {
        msg.to_owned()
    } else {
        msg.replace(submitted, "<redacted>")
    };
    json!({"loc":[src,key],"type":kind,"msg":msg})
}

fn invalid(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":issues})),
    )
        .into_response()
}

fn detail(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({"detail":detail.into()}))).into_response()
}

fn database_error(error: Error) -> Response {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!(
        "Native Skill authorization failed (SQLSTATE: {})",
        code.as_deref().unwrap_or("unknown")
    );
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
