//! Standalone HTTP binding of the existing Task monitoring list.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_task::recent_read::{self, Collection, Filters, READ_PRIVILEGES};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/tasks",
                get(all).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/tasks/active",
                get(active).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/tasks/recent",
                get(list).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn all(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    collection(api, headers, uri, false).await
}

async fn active(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    collection(api, headers, uri, true).await
}

async fn collection(api: ApplicationReads, headers: HeaderMap, uri: Uri, active: bool) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let mut query = Query {
                fields: query_fields(uri.query()),
                errors: Vec::new(),
            };
            let selection = if active {
                Collection::Active {
                    limit: query.number("limit", Some(1), Some(50)).unwrap_or(10),
                }
            } else {
                Collection::All {
                    skip: query.number("skip", Some(0), None).unwrap_or(0),
                    limit: query.number("limit", Some(1), Some(500)).unwrap_or(50),
                    agent: query.number("agent_id", None, None),
                    goal: query.value(
                        "goal_id",
                        recent_read::uuid,
                        "uuid_parsing",
                        "Input should be a valid UUID",
                    ),
                }
            };
            if !query.errors.is_empty() {
                return Ok((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({"detail": query.errors})),
                )
                    .into_response());
            }
            let items = recent_read::read_collection(
                connection,
                caller.identity.user_id,
                &caller.codes,
                selection,
            )
            .await?;
            Ok(Json(items).into_response())
        })
    })
    .await
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let (filters, skip, limit) = match parse(query_fields(uri.query())) {
                Ok(page) => page,
                Err(errors) => {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail": errors})),
                    )
                        .into_response());
                }
            };
            let page = recent_read::read(
                connection,
                caller.identity.user_id,
                &caller.codes,
                filters,
                skip,
                limit,
            )
            .await?;
            Ok(Json(page).into_response())
        })
    })
    .await
}

struct Query {
    fields: BTreeMap<String, String>,
    errors: Vec<Value>,
}

fn parse(fields: BTreeMap<String, String>) -> Result<(Filters, i64, i64), Vec<Value>> {
    let mut query = Query {
        fields,
        errors: Vec::new(),
    };
    let skip = query.number("skip", Some(0), None).unwrap_or(0);
    let limit = query.number("limit", Some(1), Some(500)).unwrap_or(50);
    let filters = Filters {
        agent_id: query.number("agent_id", None, None),
        goal_id: query.value(
            "goal_id",
            recent_read::uuid,
            "uuid_parsing",
            "Input should be a valid UUID",
        ),
        topic_id: query.value(
            "topic_id",
            recent_read::uuid,
            "uuid_parsing",
            "Input should be a valid UUID",
        ),
        search: query.fields.remove("q"),
        errors_only: query.boolean("errors_only").unwrap_or(false),
        paused_only: query.boolean("paused_only").unwrap_or(false),
        active: query.boolean("active"),
        date_from: query.value(
            "date_from",
            recent_read::date,
            "date_from_datetime_parsing",
            "Input should be a valid date or datetime",
        ),
        date_to: query.value(
            "date_to",
            recent_read::date,
            "date_from_datetime_parsing",
            "Input should be a valid date or datetime",
        ),
    };
    if query.errors.is_empty() {
        Ok((filters, skip, limit))
    } else {
        Err(query.errors)
    }
}

impl Query {
    fn error(&mut self, field: &str, kind: &str, message: &str) {
        let raw = self
            .fields
            .get(field)
            .expect("supplied invalid query field");
        let message = if raw.is_empty() {
            message.to_owned()
        } else {
            message.replace(raw, "<redacted>")
        };
        self.errors
            .push(json!({"loc": ["query", field], "type": kind, "msg": message}));
    }

    fn value<T>(
        &mut self,
        field: &str,
        parse: impl FnOnce(&str) -> Option<T>,
        kind: &str,
        message: &str,
    ) -> Option<T> {
        let raw = self.fields.get(field)?;
        let parsed = parse(raw);
        if parsed.is_none() {
            self.error(field, kind, message);
        }
        parsed
    }

    fn number(&mut self, field: &str, min: Option<i64>, max: Option<i64>) -> Option<i64> {
        let value = self.value(
            field,
            integer,
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        )?;
        if let Some(min) = min
            && value < min
        {
            self.error(
                field,
                "greater_than_equal",
                &format!("Input should be greater than or equal to {min}"),
            );
        } else if let Some(max) = max
            && value > max
        {
            self.error(
                field,
                "less_than_equal",
                &format!("Input should be less than or equal to {max}"),
            );
        } else {
            return Some(value);
        }
        None
    }

    fn boolean(&mut self, field: &str) -> Option<bool> {
        self.value(
            field,
            |raw| match raw.to_ascii_lowercase().as_str() {
                "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
                "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
                _ => None,
            },
            "bool_parsing",
            "Input should be a valid boolean, unable to interpret input",
        )
    }
}

fn integer(raw: &str) -> Option<i64> {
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
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'_'
            && (index == 0
                || !bytes[index - 1].is_ascii_digit()
                || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    match value.replace('_', "").parse::<i64>() {
        Ok(number) => Some(number),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}
