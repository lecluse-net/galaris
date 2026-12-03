//! Standalone Topic catalogue, composing the resource owners in one snapshot.

use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_scope_for_read;
use galaris_dashboard::{MONTH_PATTERN, Month, timezone};
use galaris_document::topic_catalogue::{visible_topic_datasets, visible_topic_documents};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_memory::topic_catalogue_projection::linked_topic_documents;
use galaris_plugin::document_projection::HostPolicy;
use serde_json::{Value, json};

use crate::{
    document_plugin_http::active_topic_formats,
    topic_catalogue_analytics::{self as catalogue, Filter, MonthSelection},
};

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    policy: HostPolicy,
}

pub fn router(api: ApplicationReads, policy: HostPolicy) -> Router {
    secure_routes(
        Router::new()
            .route("/api/topics", get(list).head(reject_method).fallback(reject_method))
            .with_state(Context { api, policy }),
    )
}

async fn list(State(context): State<Context>, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let Context { api, policy } = context;
    api.authorized_response(&headers, catalogue::ACCESS, move |db, caller| Box::pin(async move {
        let filter = match filters(raw.as_deref()) {
            Ok(filter) => filter,
            Err(errors) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": errors}))).into_response()),
        };
        let user = caller.identity.user_id;
        let managed = managed_scope_for_read(db, user, &caller.codes).await?;
        let agents = managed.as_deref();
        let process_admin = caller.codes.iter().any(|code| code == "PROCESS_ADMIN");
        let draft = catalogue::read(db, filter, &timezone(), agents).await?;
        let topics: Vec<String> = draft.topic_ids().map(str::to_owned).collect();
        let projections: Vec<String> = draft.projection_ids().map(str::to_owned).collect();
        let linked = linked_topic_documents(db, &projections, user, agents, process_admin).await?;
        let formats = if topics.is_empty() {
            Vec::new()
        } else {
            active_topic_formats(db, &policy).await?
        };
        let direct = visible_topic_documents(db, &topics, user, agents, process_admin, &formats).await?;
        let datasets = visible_topic_datasets(db, &topics, user, agents).await?;
        Ok(Json(draft.with_resources(linked, direct, datasets)).into_response())
    })).await
}

fn filters(raw: Option<&str>) -> Result<Filter, Vec<Value>> {
    let mut fields = query_fields(raw);
    let mut issues = Vec::new();
    let skip = bound(fields.get("skip"), "skip", 0, 0, None, &mut issues);
    let limit = bound(fields.get("limit"), "limit", 50, 1, Some(500), &mut issues);
    let search = fields.remove("q");
    if let Some(q) = search.as_deref().filter(|q| q.chars().count() > 500) {
        issue(&mut issues, "q", q, "string_too_long", "String should have at most 500 characters");
    }
    let month = fields.remove("month").and_then(|label| match Month::parts(&label) {
        Ok((year, month)) => Some(MonthSelection { label, year, month }),
        Err(_) => {
            issue(&mut issues, "month", &label, "string_pattern_mismatch",
                &format!("String should match pattern '{MONTH_PATTERN}'"));
            None
        }
    });
    if issues.is_empty() {
        Ok(Filter { skip, limit: limit as i32, search, month })
    } else {
        Err(issues)
    }
}

fn issue(issues: &mut Vec<Value>, field: &str, raw: &str, kind: &str, message: &str) {
    let message = if raw.is_empty() { message.to_owned() } else { message.replace(raw, "<redacted>") };
    issues.push(json!({"loc": ["query", field], "type": kind, "msg": message}));
}

fn bound(
    raw: Option<&String>, field: &str, default: i64, min: i64, max: Option<i64>, issues: &mut Vec<Value>,
) -> i64 {
    let Some(raw) = raw else { return default };
    let error = match integer(raw) {
        Some(value) if value < min => ("greater_than_equal", format!("Input should be greater than or equal to {min}")),
        Some(value) if max.is_some_and(|max| value > max) => ("less_than_equal", format!("Input should be less than or equal to {}", max.unwrap_or_default())),
        Some(value) => return value,
        None => ("int_parsing", "Input should be a valid integer, unable to parse string as an integer".into()),
    };
    issue(issues, field, raw, error.0, &error.1);
    default
}

fn integer(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let number = match trimmed.split_once('.') {
        Some((integer, decimal)) if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') => integer,
        Some(_) => return None,
        None => trimmed,
    };
    let bytes = number.as_bytes();
    if bytes.iter().enumerate().any(|(index, ch)| *ch == b'_' && (index == 0
        || !bytes[index - 1].is_ascii_digit()
        || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))) {
        return None;
    }
    match number.replace('_', "").parse::<i64>() {
        Ok(value) => Some(value),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}
