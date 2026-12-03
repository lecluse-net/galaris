//! Browser-facing Connection lists and write-only settings reads.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::dialogue::human_scope_for_read;
use galaris_connection::management_reads::{self as reads, Metadata, Page, READ_PRIVILEGES};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use serde_json::{Value, json};

const INTEGER: &str = "Input should be a valid integer, unable to parse string as an integer";
const BOOLEAN: &str = "Input should be a valid boolean, unable to interpret input";

pub fn router(api: ApplicationReads) -> Router {
    secure_routes(Router::new()
        .route("/api/connections", get(list).head(reject_method).fallback(reject_method))
        .route("/api/connections/overview", get(overview).head(reject_method).fallback(reject_method))
        .route("/api/connections/{connection_id}/params", get(parameters).head(reject_method).fallback(reject_method))
        .with_state(api))
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    catalogue(api, headers, uri, false).await
}

async fn overview(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    catalogue(api, headers, uri, true).await
}

async fn catalogue(api: ApplicationReads, headers: HeaderMap, uri: Uri, overview: bool) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let fields = query_fields(uri.query());
        let page = match PageRequest::parse(fields, overview) {
            Ok(page) => page,
            Err(errors) => return Ok(invalid(errors)),
        };
        let actor = caller.identity.user_id;
        let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
        let dialogue = if overview && !global {
            human_scope_for_read(db, actor, &caller.codes).await?
        } else { Vec::new() };
        let rows = reads::page(db, actor, global, &dialogue, page).await?;
        let mut settings = if overview { reads::local_parameters(db, &rows).await? } else { BTreeMap::new() };
        let rows = rows.into_iter().map(|row| {
            let mut view = connection(&row);
            if overview {
                let parameters = settings.remove(&row.id).unwrap_or_default();
                view["managed"] = json!(row.managed);
                view["params"] = json!(parameters.values);
                view["configured_params"] = json!(parameters.configured);
            }
            view
        }).collect::<Vec<_>>();
        Ok(Json(rows).into_response())
    })).await
}

async fn parameters(
    State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri, Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |db, caller| Box::pin(async move {
        let mut query = PageRequest::new(query_fields(uri.query()));
        let id = integer(&raw);
        if id.is_none() {
            query.errors.push(issue("path", "connection_id", "int_parsing", INTEGER, &raw));
        }
        // Historical callers may request this flag, but it never decrypts a
        // credential for the web API.
        query.boolean("decrypt");
        let target = match (id, query.errors.is_empty()) {
            (Some(id), true) => id,
            _ => return Ok(invalid(query.errors)),
        };
        let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
        let Some(row) = reads::managed_account(db, target, caller.identity.user_id, global).await? else {
            let detail = caller.message(db, "connection_api.errors.not_found").await?;
            return Ok((StatusCode::NOT_FOUND, Json(json!({"detail":detail}))).into_response());
        };
        let mut projected = reads::local_parameters(db, std::slice::from_ref(&row)).await?;
        let parameters = projected.remove(&row.id).unwrap_or_default();
        Ok(Json(json!({
            "connection_id":row.id, "service_id":row.service_id, "agent_id":row.agent_id,
            "params":parameters.values, "configured_params":parameters.configured,
        })).into_response())
    })).await
}

fn connection(row: &Metadata) -> Value {
    json!({"id":row.id,"service_id":row.service_id,"agent_id":row.agent_id,"active":row.active})
}

struct PageRequest {
    fields: BTreeMap<String, String>,
    errors: Vec<Value>,
}

impl PageRequest {
    fn new(fields: BTreeMap<String, String>) -> Self {
        Self { fields, errors: Vec::new() }
    }

    fn parse(fields: BTreeMap<String, String>, overview: bool) -> Result<Page, Vec<Value>> {
        let mut request = Self::new(fields);
        let (service_id, agent_id, active_only) = if overview {
            (None, None, false)
        } else {
            (
                request.number("service_id", None, None),
                request.number("agent_id", None, None),
                request.boolean("active_only"),
            )
        };
        let skip = request.number("skip", Some(0), None).unwrap_or(0);
        let limit = request.number("limit", Some(1), Some(reads::MAX_LIMIT)).unwrap_or(reads::DEFAULT_LIMIT);
        if request.errors.is_empty() { Ok(Page { service_id, agent_id, active_only, skip, limit }) }
        else { Err(request.errors) }
    }

    fn number(&mut self, field: &str, min: Option<i64>, max: Option<i64>) -> Option<i64> {
        let raw = self.fields.get(field)?;
        let problem = match integer(raw) {
            None => ("int_parsing", INTEGER.to_owned()),
            Some(value) => {
                if let Some(min) = min && value < min {
                    ("greater_than_equal", format!("Input should be greater than or equal to {min}"))
                } else if let Some(max) = max && value > max {
                    ("less_than_equal", format!("Input should be less than or equal to {max}"))
                } else { return Some(value) }
            }
        };
        self.errors.push(issue("query", field, problem.0, &problem.1, raw));
        None
    }

    fn boolean(&mut self, field: &str) -> bool {
        let Some(raw) = self.fields.get(field) else { return false };
        match raw.to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => true,
            "0" | "off" | "f" | "false" | "n" | "no" => false,
            _ => {
                self.errors.push(issue("query", field, "bool_parsing", BOOLEAN, raw));
                false
            }
        }
    }
}

fn integer(value: &str) -> Option<i64> {
    let value = value.trim();
    let value = match value.split_once('.') {
        Some((integer, decimal)) if !decimal.is_empty() && decimal.bytes().all(|n| n == b'0') => integer,
        Some(_) => return None,
        None => value,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(i, n)| *n == b'_' &&
        (i == 0 || !bytes[i - 1].is_ascii_digit() || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit)))
    {
        return None;
    }
    value.replace('_', "").parse().or_else(|error: std::num::ParseIntError| match error.kind() {
        std::num::IntErrorKind::PosOverflow => Ok(i64::MAX),
        std::num::IntErrorKind::NegOverflow => Ok(i64::MIN),
        _ => Err(error),
    }).ok()
}

fn invalid(errors: Vec<Value>) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":errors}))).into_response()
}

fn issue(source: &str, field: &str, kind: &str, message: &str, raw: &str) -> Value {
    let message = if raw.is_empty() { message.to_owned() } else { message.replace(raw, "<redacted>") };
    json!({"loc":[source,field],"type":kind,"msg":message})
}
