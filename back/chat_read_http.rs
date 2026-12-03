//! Standalone projection of Chat's text-room opening routes.

use std::collections::BTreeMap;

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{MethodRouter, get},
};
use galaris_chat::standalone_room_read::{self as chat, Caller, ListFault, Pagination, ReadFault, RoomList};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes};
use galaris_storage::legacy_read::native_resource_id;
use serde::Serialize;
use serde_json::{Value, json};

use crate::chat_recipients_http::document_readers;

pub fn router(reader: PgPool) -> Router {
    router_with_send(reader, None)
}

pub fn router_with_send(reader: PgPool, send: Option<MethodRouter>) -> Router {
    router_with_writes(reader, send, None)
}

pub fn router_with_writes(reader: PgPool, send: Option<MethodRouter>, create: Option<MethodRouter>) -> Router {
    let api = ApplicationReads::new(reader);
    let reads = Router::new()
        .route("/api/chat/status", get(status).head(reject_method).fallback(reject_method))
        .route("/api/chat/rooms/{room_id}", get(room).head(reject_method).fallback(reject_method))
        .route("/api/chat/rooms/{room_id}/commands", get(commands).head(reject_method).fallback(reject_method))
        .with_state(api.clone());
    let mut rooms = get(list).head(reject_method).with_state(api.clone());
    if let Some(create) = create {
        rooms = rooms.merge(create);
    }
    let mut journal = get(messages).head(reject_method).with_state(api);
    if let Some(send) = send {
        journal = journal.merge(send);
    }
    secure_routes(
        reads.route("/api/chat/rooms", rooms.fallback(reject_method))
            .route("/api/chat/rooms/{room_id}/messages", journal.fallback(reject_method)),
    )
}

async fn status(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    api.authorized(&headers, chat::STATUS_PRIVILEGES, |db| Box::pin(chat::status(db))).await
}

async fn result<T: Serialize>(
    outcome: Result<T, ReadFault>,
    caller: &AuthorizedRead,
    db: &mut PgConnection,
) -> Result<Response, Error> {
    let response = match outcome {
        Ok(value) => Json(value).into_response(),
        Err(ReadFault::Denied) => message(StatusCode::FORBIDDEN, caller.message(db, "authorize_api.errors.assertion_denied").await?),
        Err(ReadFault::DocumentDenied) => message(StatusCode::FORBIDDEN, "Document access denied."),
        Err(ReadFault::Unsupported(detail)) => message(StatusCode::NOT_IMPLEMENTED, detail),
    };
    Ok(response)
}

fn message(status: StatusCode, detail: &str) -> Response {
    (status, Json(json!({ "detail": detail }))).into_response()
}

fn invalid(location: &str, field: &str, kind: &str, msg: &str, input: &str, ctx: Option<Value>) -> Response {
    let mut issue = json!({"type": kind, "loc": [location, field], "msg": msg, "input": input});
    if let Some(ctx) = ctx {
        issue["ctx"] = ctx;
    }
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "detail": [issue] }))).into_response()
}

fn id(raw: &str, location: &str, field: &str) -> Result<String, Response> {
    native_resource_id(raw).map_err(|_| invalid(location, field, "uuid_parsing", "Input should be a valid UUID", raw, None))
}

struct Query(BTreeMap<String, String>);

impl Query {
    fn new(raw: Option<&str>) -> Self {
        Self(query_fields(raw))
    }

    fn integer(&self, field: &str, max: i64) -> Result<Option<i64>, Response> {
        let Some(value) = self.0.get(field) else { return Ok(None) };
        let integer = value.trim().parse::<i64>().map_err(|_| invalid(
            "query", field, "int_parsing", "Input should be a valid integer, unable to parse string as an integer", value, None
        ))?;
        if integer < 1 {
            return Err(invalid("query", field, "greater_than_equal", "Input should be greater than or equal to 1", value, Some(json!({"ge": 1}))));
        }
        if integer > max {
            return Err(invalid("query", field, "less_than_equal", &format!("Input should be less than or equal to {max}"), value, Some(json!({"le":max}))));
        }
        Ok(Some(integer))
    }

    fn text(&self, field: &str, max: usize) -> Result<Option<&str>, Response> {
        let Some(value) = self.0.get(field) else { return Ok(None) };
        if value.chars().count() > max {
            return Err(invalid("query", field, "string_too_long", &format!("String should have at most {max} characters"), value, Some(json!({"max_length": max}))));
        }
        Ok(Some(value))
    }

    fn switch(&self, field: &str, default: bool) -> Result<bool, Response> {
        let Some(value) = self.0.get(field) else { return Ok(default) };
        match value.to_ascii_lowercase().as_str() {
            "true" | "1" | "t" | "y" | "yes" | "on" => Ok(true),
            "false" | "0" | "f" | "n" | "no" | "off" => Ok(false),
            _ => Err(invalid("query", field, "bool_parsing", "Input should be a valid boolean, unable to interpret input", value, None)),
        }
    }

    fn page(&self) -> Result<Pagination, Response> {
        Ok(Pagination {
            page: self.integer("page", i64::MAX)?.unwrap_or(1),
            page_size: self.integer("page_size", 500)?.unwrap_or(50),
        })
    }

    fn agent(&self) -> Result<Option<i32>, Response> {
        self.integer("agent_id", i32::MAX.into()).map(|value| value.map(|value| value as i32))
    }

    fn document(&self) -> Result<Option<String>, Response> {
        self.0.get("document_id").map(|raw| id(raw, "query", "document_id")).transpose()
    }

    fn filter(&self) -> Result<RoomList, Response> {
        Ok(RoomList {
            pagination: self.page()?,
            search: self.text("search", 200)?.unwrap_or("").to_owned(),
            include_external: self.switch("include_external", true)?,
            include_archived: self.switch("include_archived", false)?,
            recent_days: self.integer("recent_days", 365)?.map(|value| value as i32),
            unread_only: self.switch("unread_only", false)?,
        })
    }
}

fn caller(verified: &AuthorizedRead) -> Caller<'_> {
    Caller { user: verified.identity.user_id, codes: &verified.codes }
}

async fn commands(
    State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, chat::READ_PRIVILEGES, move |db, verified| Box::pin(async move {
        let room = match id(&raw, "path", "room_id") {
            Ok(room) => room,
            Err(error) => return Ok(error),
        };
        let response = chat::commands(db, caller(&verified), &room).await?;
        result(response, &verified, db).await
    })).await
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    let query = Query::new(query.as_deref());
    let scoped = query.0.contains_key("document_id");
    let mut response = api.authorized_response(&headers, chat::READ_PRIVILEGES, move |db, verified| Box::pin(async move {
        let (agent, document, filters) = match (|| Ok((query.agent()?, query.document()?, query.filter()?)))() {
            Ok(values) => values,
            Err(error) => return Ok(error),
        };
        let response = chat::list(db, caller(&verified), agent, document.as_deref(), filters, document_readers).await?;
        match response {
            Ok(page) => Ok(Json(page).into_response()),
            Err(ListFault::MissingDocument) => Ok(message(StatusCode::NOT_FOUND, "Document not found.")),
            Err(ListFault::Room(fault)) => result::<()>(Err(fault), &verified, db).await,
        }
    })).await;
    if scoped {
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    }
    response
}

async fn room(
    State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>, RawQuery(query): RawQuery,
) -> Response {
    api.authorized_response(&headers, chat::READ_PRIVILEGES, move |db, verified| Box::pin(async move {
        let query = Query::new(query.as_deref());
        let (id, agent, document) = match (|| Ok((id(&raw, "path", "room_id")?, query.agent()?, query.document()?)))() {
            Ok(values) => values,
            Err(error) => return Ok(error),
        };
        let response = chat::room(db, caller(&verified), &id, agent, document.as_deref()).await?;
        result(response, &verified, db).await
    })).await
}

async fn messages(
    State(api): State<ApplicationReads>, headers: HeaderMap, Path(raw): Path<String>, RawQuery(query): RawQuery,
) -> Response {
    api.authorized_response(&headers, chat::READ_PRIVILEGES, move |db, verified| Box::pin(async move {
        let query = Query::new(query.as_deref());
        let parsed = || {
            // Only bridges own a remote cursor. Native history is locally paginated.
            query.text("history_cursor", 512)?;
            Ok((id(&raw, "path", "room_id")?, query.agent()?, query.page()?))
        };
        let (id, agent, page) = match parsed() {
            Ok(values) => values,
            Err(error) => return Ok(error),
        };
        let response = chat::messages(db, caller(&verified), &id, agent, page).await?;
        result(response, &verified, db).await
    })).await
}
