//! Standalone GET for the remembered Messenger permission catalogue.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_scope_for_read;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_messenger::permission_read::{self, Filters};
use serde_json::{Value, json};

pub fn router(api: ApplicationReads) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/messenger/permissions",
                get(list).head(reject_method).fallback(reject_method),
            )
            .with_state(api),
    )
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, permission_read::ACCESS, move |db, caller| {
        Box::pin(async move {
            let filters = match filters(query_fields(uri.query())) {
                Ok(filters) => filters,
                Err(issues) => {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail":issues})),
                    )
                        .into_response());
                }
            };
            let user = caller.identity.user_id;
            let managed = managed_scope_for_read(db, user, &caller.codes).await?;
            Ok(
                Json(permission_read::list(db, user, managed.as_deref(), filters).await?)
                    .into_response(),
            )
        })
    })
    .await
}

fn filters(fields: BTreeMap<String, String>) -> Result<Filters, Vec<Value>> {
    let mut issues = Vec::new();
    let agent_id = number(
        &fields,
        &mut issues,
        "agent_id",
        Some((1, "greater_than", "Input should be greater than 0")),
        None,
    );
    let allowed = boolean(&fields, &mut issues, "allowed");
    let pending = boolean(&fields, &mut issues, "pending");
    let search = fields.get("q").cloned().unwrap_or_default();
    if search.chars().count() > 500 {
        issue(
            &mut issues,
            "q",
            "string_too_long",
            "String should have at most 500 characters",
            &search,
        );
    }
    let offset = number(
        &fields,
        &mut issues,
        "offset",
        Some((
            0,
            "greater_than_equal",
            "Input should be greater than or equal to 0",
        )),
        None,
    )
    .unwrap_or(0);
    let limit = number(
        &fields,
        &mut issues,
        "limit",
        Some((
            1,
            "greater_than_equal",
            "Input should be greater than or equal to 1",
        )),
        Some(500),
    )
    .unwrap_or(50);
    if issues.is_empty() {
        Ok(Filters {
            agent_id,
            allowed,
            pending,
            search,
            offset,
            limit,
        })
    } else {
        Err(issues)
    }
}

fn number(
    fields: &BTreeMap<String, String>,
    issues: &mut Vec<Value>,
    field: &str,
    min: Option<(i64, &str, &str)>,
    max: Option<i64>,
) -> Option<i64> {
    let raw = fields.get(field)?;
    match integer(raw) {
        Some(value) => {
            if let Some((min, kind, message)) = min
                && value < min
            {
                issue(issues, field, kind, message, raw);
            } else if max.is_some_and(|max| value > max) {
                issue(
                    issues,
                    field,
                    "less_than_equal",
                    "Input should be less than or equal to 500",
                    raw,
                );
            } else {
                return Some(value);
            }
        }
        None => issue(
            issues,
            field,
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
            raw,
        ),
    }
    None
}

fn boolean(
    fields: &BTreeMap<String, String>,
    issues: &mut Vec<Value>,
    field: &str,
) -> Option<bool> {
    let raw = fields.get(field)?;
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
        "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
        _ => {
            issue(
                issues,
                field,
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
                raw,
            );
            None
        }
    }
}

fn issue(issues: &mut Vec<Value>, field: &str, kind: &str, message: &str, raw: &str) {
    let message = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    issues.push(json!({"loc":["query",field], "type":kind, "msg":message}));
}

fn integer(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let value = match raw.split_once('.') {
        Some((integer, decimal)) if !decimal.is_empty() && decimal.bytes().all(|b| b == b'0') => {
            integer
        }
        Some(_) => return None,
        None => raw,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(i, b)| {
        *b == b'_'
            && (i == 0
                || !bytes[i - 1].is_ascii_digit()
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    value.replace('_', "").parse().ok()
}
