//! Authenticated HTTP binding of the durable call reader and monitor.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_llm::call_read::{self, Filters, MonitorFilters, READ_PRIVILEGES};
use galaris_task::recent_read::{date, uuid};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm-calls",
                get(read).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/llm-calls/running",
                get(running).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/llm-calls/history",
                get(history).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/llm-calls/{call_id}",
                get(detail).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let filters = match parse(query.as_deref()) {
                Ok(filters) => filters,
                Err(errors) => {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail":errors})),
                    )
                        .into_response());
                }
            };
            let manager = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
            let result = call_read::read(db, caller.identity.user_id, manager, filters).await?;
            Ok(Json(result).into_response())
        })
    })
    .await
}

async fn running(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    monitor(api, headers, query, false).await
}

async fn history(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    monitor(api, headers, query, true).await
}

async fn monitor(
    api: ApplicationReads,
    headers: HeaderMap,
    query: Option<String>,
    history: bool,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let mut query = MonitorQuery {
                fields: query_fields(query.as_deref()),
                errors: Vec::new(),
            };
            let (page, limit, errors_only) = if history {
                (
                    query.number("page", 1, None),
                    query.number("page_size", 50, Some(500)),
                    query.errors_only(),
                )
            } else {
                (1, query.number("limit", 10, Some(50)), false)
            };
            let filters = query.filters();
            if !query.errors.is_empty() {
                return Ok(invalid(query.errors));
            }
            let user = caller.identity.user_id;
            let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
            if history {
                let result =
                    call_read::read_history(db, user, global, filters, page, limit, errors_only)
                        .await?;
                Ok(Json(result).into_response())
            } else {
                let result = call_read::read_running(db, user, global, filters, limit).await?;
                Ok(Json(result).into_response())
            }
        })
    })
    .await
}

async fn detail(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
        Box::pin(async move {
            let Some(parsed) = uuid(&id) else {
                return Ok(invalid(vec![issue(
                    &["path", "call_id"],
                    "uuid_parsing",
                    "Input should be a valid UUID",
                    &[&id],
                )]));
            };
            let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
            match call_read::read_one(db, caller.identity.user_id, global, &parsed).await? {
                Some(call) => Ok(Json(call).into_response()),
                None => {
                    let message = caller.message(db, "llm_api.errors.call_not_found").await?;
                    Ok((StatusCode::NOT_FOUND, Json(json!({"detail":message}))).into_response())
                }
            }
        })
    })
    .await
}

fn invalid(errors: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":errors})),
    )
        .into_response()
}

struct MonitorQuery {
    fields: BTreeMap<String, String>,
    errors: Vec<Value>,
}

impl MonitorQuery {
    fn number(&mut self, field: &str, default: i64, maximum: Option<i64>) -> i64 {
        let Some(raw) = self.fields.get(field) else {
            return default;
        };
        let fault = match integer(raw) {
            Some(value) if value < 1 => (
                "greater_than_equal",
                "Input should be greater than or equal to 1".to_owned(),
            ),
            Some(value) => match maximum {
                Some(maximum) if value > maximum => (
                    "less_than_equal",
                    format!("Input should be less than or equal to {maximum}"),
                ),
                _ => return value,
            },
            None => (
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer".to_owned(),
            ),
        };
        self.errors
            .push(issue(&["query", field], fault.0, &fault.1, &[raw]));
        default
    }

    fn errors_only(&mut self) -> bool {
        let Some(raw) = self.fields.get("errors_only") else {
            return false;
        };
        match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => true,
            "0" | "false" | "f" | "off" | "no" | "n" => false,
            _ => {
                self.errors.push(issue(
                    &["query", "errors_only"],
                    "bool_parsing",
                    "Input should be a valid boolean, unable to interpret input",
                    &[raw],
                ));
                false
            }
        }
    }

    fn filters(&mut self) -> MonitorFilters {
        let date_from = self.date("date_from");
        let date_to = self.date("date_to");
        let deep_room_id = scalar_uuid(
            "deep_room_id",
            self.fields.get("deep_room_id"),
            &mut self.errors,
        );
        MonitorFilters {
            date_from,
            date_to,
            deep_room_id,
        }
    }

    fn date(&mut self, field: &str) -> Option<String> {
        let raw = self.fields.get(field)?;
        let parsed = date(raw);
        if parsed.is_none() {
            self.errors.push(issue(
                &["query", field],
                "date_from_datetime_parsing",
                "Input should be a valid date or datetime",
                &[raw],
            ));
        }
        parsed
    }
}

fn parse(query: Option<&str>) -> Result<Filters, Vec<Value>> {
    let mut fields = BTreeMap::<String, Vec<String>>::new();
    for pair in query.unwrap_or_default().split('&') {
        for (key, value) in query_fields(Some(pair)) {
            fields.entry(key).or_default().push(value);
        }
    }
    let mut errors = Vec::new();
    let id = |key: &str| fields.get(key).and_then(|values| values.last());
    // Keep validation in the public parameter order, including repeated
    // UUIDs for the Task and run selection query fields.
    let task_id = scalar_uuid("task_id", id("task_id"), &mut errors);
    let task_ids = list_uuid("task_ids", fields.get("task_ids"), &mut errors);
    let agent_run_ids = list_uuid("agent_run_ids", fields.get("agent_run_ids"), &mut errors);
    let task_attempt_id = scalar_uuid("task_attempt_id", id("task_attempt_id"), &mut errors);
    let conversation_round_id = scalar_uuid(
        "conversation_round_id",
        id("conversation_round_id"),
        &mut errors,
    );
    let deep_room_id = scalar_uuid("deep_room_id", id("deep_room_id"), &mut errors);
    let process_run_id = scalar_uuid("process_run_id", id("process_run_id"), &mut errors);
    let limit = match id("limit").map(String::as_str) {
        None => 50,
        Some(raw) => match integer(raw) {
            Some(limit @ 1..=500) => limit,
            Some(..=0) => {
                errors.push(issue(
                    &["query", "limit"],
                    "greater_than_equal",
                    "Input should be greater than or equal to 1",
                    &[raw],
                ));
                0
            }
            Some(_) => {
                errors.push(issue(
                    &["query", "limit"],
                    "less_than_equal",
                    "Input should be less than or equal to 500",
                    &[raw],
                ));
                0
            }
            None => {
                errors.push(issue(
                    &["query", "limit"],
                    "int_parsing",
                    "Input should be a valid integer, unable to parse string as an integer",
                    &[raw],
                ));
                0
            }
        },
    };
    if errors.is_empty() {
        Ok(Filters {
            task_id,
            task_ids,
            agent_run_ids,
            task_attempt_id,
            conversation_round_id,
            deep_room_id,
            process_run_id,
            limit,
        })
    } else {
        Err(errors)
    }
}

fn scalar_uuid(key: &str, value: Option<&String>, errors: &mut Vec<Value>) -> Option<String> {
    let value = value?;
    let parsed = uuid(value);
    if parsed.is_none() {
        errors.push(issue(
            &["query", key],
            "uuid_parsing",
            "Input should be a valid UUID",
            &[value],
        ));
    }
    parsed
}

fn list_uuid(
    key: &str,
    values: Option<&Vec<String>>,
    errors: &mut Vec<Value>,
) -> Option<Vec<String>> {
    let values = values?;
    let parsed: Vec<_> = values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            if let Some(value) = uuid(value) {
                return Some(value);
            }
            let mut error = issue(
                &["query", key],
                "uuid_parsing",
                "Input should be a valid UUID",
                &[value],
            );
            if let Some(loc) = error["loc"].as_array_mut() {
                loc.push(json!(index));
            }
            errors.push(error);
            None
        })
        .collect();
    if parsed.len() == values.len() && values.len() > 50 {
        let message = format!(
            "List should have at most 50 items after validation, not {}",
            values.len()
        );
        errors.push(issue(
            &["query", key],
            "too_long",
            &message,
            &values.iter().map(String::as_str).collect::<Vec<_>>(),
        ));
    }
    Some(parsed)
}

fn integer(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let value = match trimmed.split_once('.') {
        Some((integer, decimal))
            if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => trimmed,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'_'
            && (index == 0
                || !bytes[index - 1].is_ascii_digit()
                || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    match value.replace('_', "").parse::<i64>() {
        Ok(value) => Some(value),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}

fn issue(location: &[&str], kind: &str, message: &str, submitted: &[&str]) -> Value {
    let mut values = submitted.to_vec();
    values.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
    let mut message = message.to_owned();
    for value in values {
        if !value.is_empty() {
            message = message.replace(value, "<redacted>");
        }
    }
    json!({"loc":location,"type":kind,"msg":message})
}
