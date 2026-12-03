//! Mount the Agent catalogue, selection, detail and portraits on the standalone listener.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::browse::{self, DEFAULT_LIMIT, MAX_LIMIT, Page, Portrait, READ_PRIVILEGES};
use galaris_agent::browse::management_catalogue::{self, Kind};
use galaris_agent::driver_catalogue;
use galaris_agent::selection::{self, Scope};
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_user::admin_directory::{PublicIdentity, active_public_identities};
use serde::Serialize;
use serde_json::json;

const INTEGER_PARSING: &str = "Input should be a valid integer, unable to parse string as an integer";

pub fn router(reader: PgPool) -> Router {
    let routes = Router::new()
        .route("/api/agents", get(list).head(reject_method).fallback(reject_method))
        .route("/api/agents/drivers", get(drivers).head(reject_method).fallback(reject_method))
        .route("/api/agents/selection", get(select_agent).head(reject_method).fallback(reject_method))
        .route("/api/agents/titles", get(titles).head(reject_method).fallback(reject_method))
        .route("/api/agents/titles/{id}", get(title).head(reject_method).fallback(reject_method))
        .route("/api/agents/groups", get(groups).head(reject_method).fallback(reject_method))
        .route("/api/agents/groups/{id}", get(group).head(reject_method).fallback(reject_method))
        .route("/api/agents/managers", get(managers).head(reject_method).fallback(reject_method))
        .route("/api/agents/{id}", get(detail).head(reject_method).fallback(reject_method))
        .route("/api/agents/{id}/avatar", get(portrait).head(reject_method).fallback(reject_method))
        .with_state(ApplicationReads::new(reader));
    secure_routes(routes)
}

async fn detail(State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>) -> Response {
    // These are static legacy routes, not malformed IDs. Leave them unmounted
    // in the native preview until their own contracts are ported.
    if raw == "avatar-generation" {
        return (StatusCode::NOT_FOUND, Json(json!({"detail": "Not Found"}))).into_response();
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let Some(number) = integer(&raw) else {
                return Ok(invalid_id());
            };
            if let Ok(id) = i32::try_from(number)
                && let Some(agent) = browse::find(connection, caller.identity.user_id, &caller.codes, id).await?
            {
                return Ok(Json(agent).into_response());
            }
            let message = caller.message(connection, "agent_api.errors.agent_not_found").await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
        })
    }).await
}

async fn drivers(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, |_, _| {
        Box::pin(async { Ok(Json(driver_catalogue::for_standalone()).into_response()) })
    }).await
}

async fn titles(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    management_page(api, headers, uri, Kind::Title).await
}

async fn groups(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    management_page(api, headers, uri, Kind::Group).await
}

async fn management_page(api: ApplicationReads, headers: HeaderMap, uri: Uri, kind: Kind) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, _caller| {
        Box::pin(async move {
            let page = match parse_page(query_fields(uri.query())) {
                Ok(page) => page,
                Err(errors) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": errors}))).into_response()),
            };
            Ok(Json(management_catalogue::list(connection, kind, page).await?).into_response())
        })
    }).await
}

async fn title(State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>) -> Response {
    management_detail(api, headers, raw, Kind::Title).await
}

async fn group(State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>) -> Response {
    management_detail(api, headers, raw, Kind::Group).await
}

async fn management_detail(api: ApplicationReads, headers: HeaderMap, raw: String, kind: Kind) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let Some(number) = integer(&raw) else { return Ok(invalid_id()) };
            if let Ok(id) = i32::try_from(number)
                && let Some(entry) = management_catalogue::find(connection, kind, id).await?
            {
                return Ok(Json(entry).into_response());
            }
            let message = caller.message(connection, kind.missing_message()).await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
        })
    }).await
}

#[derive(Serialize)]
struct ManagerCandidate {
    #[serde(flatten)]
    identity: PublicIdentity,
    agent_id: Option<i32>,
    is_current_user: bool,
}

async fn managers(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    api.authorized_response(&headers, &["AGENT_EDIT"], |connection, caller| {
        Box::pin(async move {
            let id = caller.identity.user_id;
            let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
            let identities = active_public_identities(connection, (!global).then_some(id), if global { 500 } else { 1 }).await?;
            let result: Vec<_> = identities.into_iter().map(|identity| ManagerCandidate {
                is_current_user: identity.id == id,
                agent_id: None,
                identity,
            }).collect();
            Ok(Json(result).into_response())
        })
    }).await
}

async fn select_agent(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, &["user"], move |connection, caller| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let scope = match fields.get("scope").map(String::as_str) {
                None | Some("catalogue") => Scope::Catalogue,
                Some("management") => Scope::Management,
                Some("dialogue") => Scope::Dialogue,
                Some("teams") => Scope::Teams,
                Some(input) => {
                    let message = "Input should be 'catalogue', 'management', 'dialogue' or 'teams'";
                    let message = if input.is_empty() { message.to_owned() } else { message.replace(input, "<redacted>") };
                    return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
                        "loc": ["query", "scope"], "type": "literal_error", "msg": message,
                    }]}))).into_response());
                }
            };
            let user = caller.identity.user_id;
            let codes = effective_codes(connection, user, caller.identity.role_id).await?;
            Ok(match selection::options(connection, user, &codes, scope).await? {
                Some(options) => Json(options).into_response(),
                None => (StatusCode::FORBIDDEN, Json(json!({"detail": "Team access required"}))).into_response(),
            })
        })
    }).await
}

async fn portrait(State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>) -> Response {
    // The existing avatar route is authenticated but not an administrative
    // read. Resolve role-scoped display grants without requiring AGENT_ACCESS.
    api.authorized_response(&headers, &["user"], move |connection, caller| {
        Box::pin(async move {
            let Some(number) = integer(&raw) else { return Ok(invalid_id()) };
            let codes = effective_codes(connection, caller.identity.user_id, caller.identity.role_id).await?;
            let error_key = match browse::portrait(connection, caller.identity.user_id, &codes, number).await? {
                Portrait::Present { bytes, media_type } => {
                    return Ok(([
                        (header::CONTENT_TYPE, HeaderValue::from_static(media_type)),
                        (header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache")),
                    ], bytes).into_response());
                }
                Portrait::AvatarNotFound => "agent_api.errors.avatar_not_found",
                Portrait::AgentNotFound => "agent_api.errors.agent_not_found",
            };
            let message = caller.message(connection, error_key).await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
        })
    }).await
}

fn invalid_id() -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": [{
        "loc": ["path", "id"], "type": "int_parsing", "msg": INTEGER_PARSING,
    }]}))).into_response()
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let page = match parse_page(query_fields(uri.query())) {
                Ok(page) => page,
                Err(errors) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": errors}))).into_response()),
            };
            let agents = browse::list(connection, caller.identity.user_id, &caller.codes, page).await?;
            Ok(Json(agents).into_response())
        })
    }).await
}

#[derive(Serialize)]
struct InvalidQuery {
    loc: [&'static str; 2],
    #[serde(rename = "type")]
    kind: &'static str,
    msg: String,
}

fn parse_page(mut fields: BTreeMap<String, String>) -> Result<Page, Vec<InvalidQuery>> {
    let mut errors = Vec::new();
    let skip = bound(&fields, "skip", 0, 0, None, &mut errors);
    let limit = bound(&fields, "limit", DEFAULT_LIMIT, 1, Some(MAX_LIMIT), &mut errors);
    match (skip, limit) {
        (Some(skip), Some(limit)) => Ok(Page::new(skip, limit, fields.remove("agent_driver")).expect("checked page bounds")),
        _ => Err(errors),
    }
}

fn bound(
    fields: &BTreeMap<String, String>, field: &'static str,
    default: i64, min: i64, max: Option<i64>, errors: &mut Vec<InvalidQuery>,
) -> Option<i64> {
    let Some(raw) = fields.get(field) else { return Some(default) };
    let problem = match integer(raw) {
        None => ("int_parsing", INTEGER_PARSING.to_owned()),
        Some(value) if value < min => ("greater_than_equal", format!("Input should be greater than or equal to {min}")),
        Some(value) => {
            if let Some(max) = max && value > max {
                ("less_than_equal", format!("Input should be less than or equal to {max}"))
            } else {
                return Some(value);
            }
        }
    };
    errors.push(InvalidQuery { loc: ["query", field], kind: problem.0, msg: problem.1 });
    None
}

fn integer(raw: &str) -> Option<i64> {
    let value = raw.trim();
    let value = match value.split_once('.') {
        Some((integer, decimal)) if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') => integer,
        Some(_) => return None,
        None => value,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'_' && (index == 0 || !bytes[index - 1].is_ascii_digit()
            || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    if bytes.contains(&b'_') {
        value.replace('_', "").parse().ok()
    } else {
        value.parse().ok()
    }
}
