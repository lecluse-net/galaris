//! Browser-only inference budget projections for Estimation and the sidebar.

use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_authorize::role_privileges::effective_codes;
use galaris_database::PgPool;
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_llm::budget_read;
use galaris_user::access::AccessMethod;
use serde_json::{Value, json};

const WEB_SESSION: &str = "user_api.errors.web_session_required";

pub fn router(reader: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/llm-budget/me",
                get(own).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/llm-budget/managed",
                get(managed).head(reject_method).fallback(reject_method),
            )
            .with_state(ApplicationReads::new(reader)),
    )
}

async fn own(State(api): State<ApplicationReads>, headers: HeaderMap) -> Response {
    view(api, headers, View::Own).await
}

async fn managed(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Response {
    view(api, headers, View::Managed(raw)).await
}

enum View {
    Own,
    Managed(Option<String>),
}

async fn view(api: ApplicationReads, headers: HeaderMap, view: View) -> Response {
    api.authorized_response(&headers, &["user"], move |db, caller| {
        Box::pin(async move {
            let identity = &caller.identity;
            if !matches!(
                identity.method,
                AccessMethod::BrowserJwt {
                    session_family: Some(_)
                }
            ) {
                return Ok(detail(
                    StatusCode::FORBIDDEN,
                    caller.message(db, WEB_SESSION).await?,
                ));
            }
            let codes = effective_codes(db, identity.user_id, identity.role_id).await?;
            let admin = codes.iter().any(|code| code == budget_read::ADMIN);
            match view {
                View::Own => {
                    let can_configure =
                        admin || codes.iter().any(|code| code == budget_read::EDIT_OWN);
                    Ok(
                        Json(budget_read::own(db, identity.user_id, can_configure).await?)
                            .into_response(),
                    )
                }
                View::Managed(raw) => {
                    let page = match Page::parse(raw.as_deref()) {
                        Ok(page) => page,
                        Err(rejection) => return Ok(rejection),
                    };
                    if page.configure == Some(true) && !admin {
                        return Ok(detail(StatusCode::FORBIDDEN, "Forbidden"));
                    }
                    Ok(Json(
                        budget_read::managed(
                            db,
                            identity.user_id,
                            admin,
                            page.configure == Some(false),
                            page.offset,
                            page.limit,
                        )
                        .await?,
                    )
                    .into_response())
                }
            }
        })
    })
    .await
}

struct Page {
    offset: i64,
    limit: i64,
    configure: Option<bool>,
}

impl Page {
    fn parse(raw: Option<&str>) -> Result<Self, Response> {
        let fields = query_fields(raw);
        let mut errors = Vec::new();
        let mut number = |name: &str, default: i64, min: i64, max: Option<i64>| {
            fields.get(name).map_or(default, |raw| {
                let candidate = raw.trim();
                let candidate = candidate
                    .split_once('.')
                    .filter(|(_, fractional)| {
                        !fractional.is_empty() && fractional.bytes().all(|c| c == b'0')
                    })
                    .map_or(candidate, |(integer, _)| integer);
                match candidate.parse::<i64>() {
                    Ok(value) if value < min => errors.push(issue(
                        name,
                        "greater_than_equal",
                        format!("Input should be greater than or equal to {min}"),
                        raw,
                        Some(("ge", min)),
                    )),
                    Ok(value) if max.is_some_and(|max| value > max) => {
                        let max = max.unwrap_or_default();
                        errors.push(issue(
                            name,
                            "less_than_equal",
                            format!("Input should be less than or equal to {max}"),
                            raw,
                            Some(("le", max)),
                        ));
                    }
                    Ok(value) => return value,
                    Err(_) => errors.push(issue(
                        name,
                        "int_parsing",
                        "Input should be a valid integer, unable to parse string as an integer"
                            .into(),
                        raw,
                        None,
                    )),
                }
                default
            })
        };
        let page: i64 = number("page", 1, 1, None);
        let limit: i64 = number("page_size", 50, 10, Some(500));
        let configure =
            fields
                .get("configure")
                .and_then(|raw| match raw.to_ascii_lowercase().as_str() {
                    "1" | "true" | "t" | "yes" | "y" | "on" => Some(true),
                    "0" | "false" | "f" | "no" | "n" | "off" => Some(false),
                    _ => {
                        errors.push(issue(
                            "configure",
                            "bool_parsing",
                            "Input should be a valid boolean, unable to interpret input".into(),
                            raw,
                            None,
                        ));
                        None
                    }
                });
        if !errors.is_empty() {
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"detail": errors})),
            )
                .into_response());
        }
        if ![10, 20, 50, 100, 500].contains(&limit) {
            return Err(detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Unprocessable Content",
            ));
        }
        Ok(Self {
            offset: (page - 1).saturating_mul(limit),
            limit,
            configure,
        })
    }
}

fn issue(
    field: &str,
    kind: &str,
    message: String,
    raw: &str,
    constraint: Option<(&str, i64)>,
) -> Value {
    let mut value = json!({"loc": ["query", field], "type": kind, "msg": message, "input": raw});
    if let Some((operator, boundary)) = constraint {
        value["ctx"] = json!({operator: boundary});
    }
    value
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}
