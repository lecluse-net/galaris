//! Standalone browser catalogue for private Chat recipients.

use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_chat::{
    standalone_recipients::{
        self as recipients, DocumentRejection, DocumentResult, Filter, Rejection,
    },
    standalone_room_read::{Caller, READ_PRIVILEGES},
};
use galaris_database::{PgConnection, PgPool};
use galaris_document::conversation_access::{DocumentAccess, Verdict};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_storage::legacy_read::native_resource_id;
use serde_json::{Value, json};

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/chat/recipients",
                get(catalogue).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn catalogue(
    State(api): State<ApplicationReads>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    let mut response = api
        .authorized_response(&headers, READ_PRIVILEGES, move |db, caller| {
            Box::pin(async move {
                let fields = query_fields(raw.as_deref());
                let mut issues = Vec::new();
                let search = fields.get("search").map_or("", String::as_str);
                if search.chars().count() > 200 {
                    issues.push(issue(
                        "search",
                        search,
                        "string_too_long",
                        "String should have at most 200 characters",
                        Some(json!({"max_length": 200})),
                    ));
                }
                let page = integer(fields.get("page"), "page", None, &mut issues).unwrap_or(1);
                let page_size =
                    integer(fields.get("page_size"), "page_size", Some(500), &mut issues);
                let document =
                    fields
                        .get("document_id")
                        .and_then(|raw| match native_resource_id(raw) {
                            Ok(id) => Some(id),
                            Err(_) => {
                                issues.push(issue(
                                    "document_id",
                                    raw,
                                    "uuid_parsing",
                                    "Input should be a valid UUID",
                                    None,
                                ));
                                None
                            }
                        });
                if !issues.is_empty() {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"detail": issues})),
                    )
                        .into_response());
                }
                let caller = Caller {
                    user: caller.identity.user_id,
                    codes: &caller.codes,
                };
                let filter = Filter {
                    search,
                    page,
                    page_size,
                    document_id: document.as_deref(),
                };
                Ok(
                    match recipients::project(db, caller, filter, document_readers).await? {
                        Ok(catalogue) => Json(catalogue).into_response(),
                        Err(Rejection::Disabled) => {
                            message(StatusCode::SERVICE_UNAVAILABLE, "Chat is disabled.")
                        }
                        Err(Rejection::Document(DocumentRejection::Missing)) => {
                            message(StatusCode::NOT_FOUND, "Document not found.")
                        }
                        Err(Rejection::Document(DocumentRejection::Denied)) => {
                            message(StatusCode::FORBIDDEN, "Document access denied.")
                        }
                    },
                )
            })
        })
        .await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub(super) fn document_readers<'a>(
    db: &'a mut PgConnection,
    requester: i32,
    manages_all: bool,
    candidates: &'a [i32],
    document: &'a str,
) -> DocumentResult<'a> {
    Box::pin(async move {
        Ok(
            DocumentAccess::recipient_agents(db, requester, manages_all, candidates, document)
                .await?
                .map_err(|verdict| match verdict {
                    Verdict::Missing => DocumentRejection::Missing,
                    _ => DocumentRejection::Denied,
                }),
        )
    })
}

fn integer(
    value: Option<&String>,
    field: &str,
    max: Option<i64>,
    issues: &mut Vec<Value>,
) -> Option<i64> {
    let value = value?;
    let Ok(number) = value.trim().parse::<i64>() else {
        issues.push(issue(
            field,
            value,
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
            None,
        ));
        return None;
    };
    if number < 1 {
        issues.push(issue(
            field,
            value,
            "greater_than_equal",
            "Input should be greater than or equal to 1",
            Some(json!({"ge": 1})),
        ));
        return None;
    }
    if let Some(max) = max.filter(|max| number > *max) {
        issues.push(issue(
            field,
            value,
            "less_than_equal",
            &format!("Input should be less than or equal to {max}"),
            Some(json!({"le": max})),
        ));
        return None;
    }
    Some(number)
}

fn issue(field: &str, value: &str, kind: &str, message: &str, context: Option<Value>) -> Value {
    let mut result = json!({"loc": ["query", field], "input": value, "type": kind, "msg": message});
    if let Some(context) = context {
        result["ctx"] = context;
    }
    result
}

fn message(status: StatusCode, detail: &'static str) -> Response {
    (status, Json(json!({"detail": detail}))).into_response()
}
