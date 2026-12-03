//! Standalone composition of the Goal list, tracking texts and model hint.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{Error, PgPool};
use galaris_document::goal_tracking::{self, TrackingRead};
use galaris_goal::{
    detail,
    page_read::{self, Filters},
};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/goals",
                get(read).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn read(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, detail::READ_PRIVILEGES, move |db, caller| Box::pin(async move {
                let (filters, skip, limit) = match parse(query_fields(uri.query())) {
            Ok(params) => params,
            Err(errors) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail": errors}))).into_response()),
        };
        let user = caller.identity.user_id;
        let page = page_read::read(db, user, &caller.codes, filters, skip, limit, goal_tracking::PAGE_SEARCH_PREDICATE).await?;
        let ids = page.items.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        let records = detail::read_many(db, &ids, user, &caller.codes).await?;
        let tracking_ids = records.iter().map(|record| record.tracking_id().to_owned()).collect::<Vec<_>>();
        let mut contents = goal_tracking::read_page(db, &tracking_ids).await?;
        let mut records: BTreeMap<_, _> = records.into_iter().map(|record| (record.id().to_owned(), record)).collect();
        let mut items = Vec::with_capacity(page.items.len());
        for item in page.items {
            let record = records.remove(&item.id).ok_or_else(|| Error::Protocol("Goal page lost a selected row".into()))?;
            let mut fields = match contents.remove(record.tracking_id()) {
                Some(TrackingRead::Inline(body)) => record.with_tracking(body),
                Some(TrackingRead::OtherStorage) => return Ok((StatusCode::NOT_IMPLEMENTED, Json(json!({
                    "detail": "The tracking storage provider is not available on the native Goal read",
                }))).into_response()),
                Some(TrackingRead::MissingOrInvalid) | None => return Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
            };
            fields["effective_category_id"] = json!(item.effective_category_id);
            items.push(fields);
        }
        let configured = galaris_llm::goal_tracking_profile::configured(db).await?;
        Ok(Json(json!({
            "items": items, "total": page.total, "summary": page.summary,
            "tracking_llm_configured": configured,
        })).into_response())
    })).await
}

fn parse(fields: BTreeMap<String, String>) -> Result<(Filters, i64, i64), Vec<Value>> {
    let mut query = Query {
        fields: &fields,
        issues: Vec::new(),
    };
    let skip = query.number("skip", Some(0), None).unwrap_or(0);
    let limit = query.number("limit", Some(1), Some(500)).unwrap_or(50);
    let agent_id = query.number("agent_id", None, None);
    let status = query.value(
        "status",
        |raw| match raw {
            "ACTIVE" | "PAUSED" | "COMPLETED" | "ERROR" => Some(raw.to_owned()),
            _ => None,
        },
        "enum",
        "Input should be 'ACTIVE', 'PAUSED', 'COMPLETED' or 'ERROR'",
    );
    let terms = fields
        .get("q")
        .into_iter()
        .flat_map(|text| {
            text.split(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
        })
        .filter(|term| !term.is_empty())
        .map(|term| format!("%{term}%"))
        .collect();
    let category_id = query.positive("category_id");
    let uncategorized = query.boolean("uncategorized").unwrap_or(false);
    let is_weekly_retrospective = query.boolean("is_weekly_retrospective");
    let sort_by_agent = query
        .value(
            "sort_by",
            |raw| match raw {
                "agent" => Some(true),
                "title" => Some(false),
                _ => None,
            },
            "literal_error",
            "Input should be 'agent' or 'title'",
        )
        .unwrap_or(false);
    let descending = query.boolean("descending").unwrap_or(false);
    if !query.issues.is_empty() {
        return Err(query.issues);
    }
    Ok((
        Filters {
            agent_id,
            status,
            terms,
            category_id,
            uncategorized,
            is_weekly_retrospective,
            sort_by_agent,
            descending,
        },
        skip,
        limit,
    ))
}

struct Query<'a> {
    fields: &'a BTreeMap<String, String>,
    issues: Vec<Value>,
}

impl Query<'_> {
    fn issue(&mut self, field: &str, kind: &str, message: &str) {
        // Match core.api's public validation errors: no raw input or context,
        // and redact even a submitted substring present in a static message.
        let submitted = &self.fields[field];
        let message = if submitted.is_empty() {
            message.to_owned()
        } else {
            message.replace(submitted, "<redacted>")
        };
        self.issues
            .push(json!({"type":kind,"loc":["query",field],"msg":message}));
    }

    fn value<T>(
        &mut self,
        field: &str,
        parse: impl FnOnce(&str) -> Option<T>,
        kind: &str,
        msg: &str,
    ) -> Option<T> {
        let raw = self.fields.get(field)?;
        let parsed = parse(raw);
        if parsed.is_none() {
            self.issue(field, kind, msg);
        }
        parsed
    }

    fn boolean(&mut self, field: &str) -> Option<bool> {
        self.value(
            field,
            |text| match text.to_ascii_lowercase().as_str() {
                "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
                "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
                _ => None,
            },
            "bool_parsing",
            "Input should be a valid boolean, unable to interpret input",
        )
    }

    fn number(&mut self, field: &str, min: Option<i64>, max: Option<i64>) -> Option<i64> {
        let number = self.value(
            field,
            integer,
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        )?;
        if let Some(min) = min
            && number < min
        {
            self.issue(
                field,
                "greater_than_equal",
                &format!("Input should be greater than or equal to {min}"),
            )
        } else if let Some(max) = max
            && number > max
        {
            self.issue(
                field,
                "less_than_equal",
                &format!("Input should be less than or equal to {max}"),
            )
        } else {
            return Some(number);
        }
        None
    }

    fn positive(&mut self, field: &str) -> Option<i64> {
        let value = self.number(field, None, None)?;
        if value > 0 {
            return Some(value);
        }
        self.issue(field, "greater_than", "Input should be greater than 0");
        None
    }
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
        Ok(number) => Some(number),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}
