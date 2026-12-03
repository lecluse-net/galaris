//! Standalone bindings for the Team catalogue, membership and human directory.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_team::{self as team, DIRECTORY_ACCESS, TEAM_ACCESS};
use serde_json::{Value, json};

const INT_ERROR: &str = "Input should be a valid integer, unable to parse string as an integer";
const BOOL_ERROR: &str = "Input should be a valid boolean, unable to interpret input";

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/teams",
                get(list).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/teams/humans",
                get(humans).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/teams/human-selection",
                get(selection).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/teams/{team_id}/humans",
                get(members).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, TEAM_ACCESS, move |connection, _| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let member = if let Some(raw) = fields.get("user_id") {
                match integer(raw) {
                    Some(id) if id > 0 => Some(id),
                    Some(_) => {
                        return Ok(invalid(vec![issue(
                            "query",
                            "user_id",
                            "greater_than",
                            "Input should be greater than 0",
                            raw,
                        )]));
                    }
                    None => {
                        return Ok(invalid(vec![issue(
                            "query",
                            "user_id",
                            "int_parsing",
                            INT_ERROR,
                            raw,
                        )]));
                    }
                }
            } else {
                None
            };
            Ok(Json(team::list(connection, member).await?).into_response())
        })
    })
    .await
}

async fn humans(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, TEAM_ACCESS, move |connection, _| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let search = fields.get("search").map_or("", String::as_str);
            let mut errors = Vec::new();
            if search.chars().count() > 200 {
                errors.push(issue(
                    "query",
                    "search",
                    "string_too_long",
                    "String should have at most 200 characters",
                    search,
                ));
            }
            let limit = fields
                .get("limit")
                .and_then(|raw| match integer(raw) {
                    Some(limit @ 1..=500) => Some(limit),
                    value => {
                        let (kind, message) = match value {
                            None => ("int_parsing", INT_ERROR),
                            Some(value) if value < 1 => (
                                "greater_than_equal",
                                "Input should be greater than or equal to 1",
                            ),
                            Some(_) => (
                                "less_than_equal",
                                "Input should be less than or equal to 500",
                            ),
                        };
                        errors.push(issue("query", "limit", kind, message, raw));
                        None
                    }
                })
                .unwrap_or(500);
            let active = fields
                .get("active_only")
                .and_then(|raw| {
                    let active = boolean(raw);
                    if active.is_none() {
                        errors.push(issue(
                            "query",
                            "active_only",
                            "bool_parsing",
                            BOOL_ERROR,
                            raw,
                        ));
                    }
                    active
                })
                .unwrap_or(false);
            if !errors.is_empty() {
                return Ok(invalid(errors));
            }
            Ok(Json(team::search_humans(connection, search, limit, active).await?).into_response())
        })
    })
    .await
}

async fn selection(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, &["user"], move |connection, caller| {
        Box::pin(async move {
            let fields = query_fields(uri.query());
            let self_only = if let Some(raw) = fields.get("self_only") {
                let Some(value) = boolean(raw) else {
                    return Ok(invalid(vec![issue(
                        "query",
                        "self_only",
                        "bool_parsing",
                        BOOL_ERROR,
                        raw,
                    )]));
                };
                value
            } else {
                false
            };
            let user = caller.identity.user_id;
            // The authenticated-user gate deliberately does not resolve any
            // role grants. Expansion must use only this credential's live role.
            let all = !self_only
                && effective_codes(connection, user, caller.identity.role_id)
                    .await?
                    .iter()
                    .any(|code| DIRECTORY_ACCESS.contains(&code.as_str()));
            Ok(
                Json(team::human_selection(connection, (!all).then_some(user)).await?)
                    .into_response(),
            )
        })
    })
    .await
}

async fn members(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, TEAM_ACCESS, move |connection, _| {
        Box::pin(async move {
            let Some(team_id) = integer(&raw) else {
                return Ok(invalid(vec![issue(
                    "path",
                    "team_id",
                    "int_parsing",
                    INT_ERROR,
                    &raw,
                )]));
            };
            Ok(match team::team_humans(connection, team_id).await? {
                Some(humans) => Json(humans).into_response(),
                None => (
                    StatusCode::NOT_FOUND,
                    Json(json!({"detail": "Team not found"})),
                )
                    .into_response(),
            })
        })
    })
    .await
}

fn invalid(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": issues})),
    )
        .into_response()
}

fn issue(source: &str, field: &str, kind: &str, message: &str, raw: &str) -> Value {
    let message = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    json!({"loc": [source, field], "type": kind, "msg": message})
}

fn boolean(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
        "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
        _ => None,
    }
}

pub(super) fn integer(raw: &str) -> Option<i64> {
    let value = raw.trim();
    let value = match value.split_once('.') {
        Some((integer, decimal))
            if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => value,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(i, byte)| {
        *byte == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    // Out-of-range IDs cannot match a row, but can still be valid integer input.
    match value.replace('_', "").parse::<i64>() {
        Ok(number) => Some(number),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}
