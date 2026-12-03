//! Standalone composition of the generic and personal Skill browser reads.

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{PgPool, query as sql};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_skill::standalone_catalogue_read::{
    self as skill, READ_PRIVILEGES, ReadFault, personal,
};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub fn router(reader: PgPool, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/skills",
                get(catalogue).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/categories",
                get(categories).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/agents",
                get(agents).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/personal",
                get(personal_list)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/skills/personal/{skill_id}",
                get(personal_detail)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/skills/personal/{skill_id}/content",
                get(personal_content)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route(
                "/api/skills/{skill_id}",
                get(detail).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/{skill_id}/files",
                get(files).head(reject_method).fallback(reject_method),
            )
            .route(
                "/api/skills/{skill_id}/content",
                get(content).head(reject_method).fallback(reject_method),
            )
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
            }),
    )
}

async fn catalogue(State(Context { api, .. }): State<Context>, headers: HeaderMap) -> Response {
    api.authorized(&headers, READ_PRIVILEGES, |connection| {
        Box::pin(skill::list(connection))
    })
    .await
}

async fn categories(State(Context { api, .. }): State<Context>, headers: HeaderMap) -> Response {
    api.authorized(&headers, READ_PRIVILEGES, |connection| {
        Box::pin(skill::categories(connection))
    })
    .await
}

async fn agents(State(Context { api, .. }): State<Context>, headers: HeaderMap) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, |connection, caller| {
        Box::pin(async move {
            Ok(
                Json(skill::agents(connection, caller.identity.user_id, &caller.codes).await?)
                    .into_response(),
            )
        })
    })
    .await
}

fn message(status: StatusCode, detail: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": detail.into() }))).into_response()
}

fn invalid(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": issues})),
    )
        .into_response()
}

fn integer(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let value = match raw.split_once('.') {
        Some((integer, decimal))
            if !decimal.is_empty() && decimal.bytes().all(|digit| digit == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => raw,
    };
    value.parse().ok()
}

fn issue(location: &str, key: &str, kind: &str, msg: &str, submitted: &str) -> Value {
    // Like the global FastAPI handler, omit input and ctx, and redact any
    // submitted text that happens to occur in the validation message.
    let message = if submitted.is_empty() {
        msg.to_owned()
    } else {
        msg.replace(submitted, "<redacted>")
    };
    json!({ "type": kind, "loc": [location, key], "msg": message })
}

fn invalid_integer(location: &str, key: &str, raw: &str) -> Value {
    issue(
        location,
        key,
        "int_parsing",
        "Input should be a valid integer, unable to parse string as an integer",
        raw,
    )
}

fn id(raw: &str) -> Result<i32, Value> {
    // PostgreSQL uses i32 IDs. A valid integer outside the identity space is
    // treated like a missing resource, not sent to PostgreSQL as an overflow.
    integer(raw)
        .map(|id| i32::try_from(id).unwrap_or(0))
        .ok_or_else(|| invalid_integer("path", "skill_id", raw))
}

fn result<T: Serialize>(outcome: Result<T, ReadFault>) -> Response {
    match outcome {
        Ok(value) => Json(value).into_response(),
        Err(ReadFault::NotFound(detail)) => message(StatusCode::NOT_FOUND, detail),
        Err(ReadFault::Invalid(detail)) => message(StatusCode::UNPROCESSABLE_ENTITY, detail),
    }
}

async fn detail(
    State(Context { api, .. }): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    // Legacy operations outside the standalone surface must not accidentally
    // become generic Skill IDs merely because their routes are not mounted.
    if matches!(raw.as_str(), "authorizations" | "rescan" | "import") {
        return message(StatusCode::NOT_FOUND, "Not Found");
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, _| {
        Box::pin(async move {
            let id = match id(&raw) {
                Ok(id) => id,
                Err(error) => return Ok(invalid(vec![error])),
            };
            Ok(match skill::detail(connection, id).await? {
                Some(skill) => Json(skill).into_response(),
                None => message(StatusCode::NOT_FOUND, "Compétence introuvable"),
            })
        })
    })
    .await
}

async fn files(
    State(Context { api, .. }): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    if raw == "personal" {
        return message(StatusCode::NOT_FOUND, "Not Found");
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, _| {
        Box::pin(async move {
            let id = match id(&raw) {
                Ok(id) => id,
                Err(error) => return Ok(invalid(vec![error])),
            };
            Ok(result(skill::files(connection, id).await?))
        })
    })
    .await
}

async fn content(
    State(Context { api, .. }): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    if raw == "personal" {
        return message(StatusCode::NOT_FOUND, "Not Found");
    }
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, _| {
        Box::pin(async move {
            let id = id(&raw);
            let path = query_fields(query.as_deref())
                .remove("path")
                .ok_or_else(|| issue("query", "path", "missing", "Field required", ""));
            match (id, path) {
                (Ok(id), Ok(path)) => Ok(result(skill::content(connection, id, path).await?)),
                (id, path) => Ok(invalid(id.err().into_iter().chain(path.err()).collect())),
            }
        })
    })
    .await
}

fn personal_page(query: Option<&str>) -> Result<personal::Page, Vec<Value>> {
    let mut fields = query_fields(query);
    let owner = fields
        .remove("owner_agent_id")
        .map(|value| {
            let key = "owner_agent_id";
            match integer(&value) {
                Some(owner) if owner > 0 => Ok(i32::try_from(owner).unwrap_or(0)),
                Some(_) => Err(issue(
                    "query",
                    key,
                    "greater_than",
                    "Input should be greater than 0",
                    &value,
                )),
                None => Err(invalid_integer("query", key, &value)),
            }
        })
        .transpose();
    let search = fields.remove("search").unwrap_or_default();
    let search = if search.chars().count() > 255 {
        Err(issue(
            "query",
            "search",
            "string_too_long",
            "String should have at most 255 characters",
            &search,
        ))
    } else {
        Ok(search)
    };
    fn amount(
        raw: Option<String>,
        key: &str,
        default: i64,
        maximum: Option<i64>,
    ) -> Result<i64, Value> {
        let Some(raw) = raw else {
            return Ok(default);
        };
        match integer(&raw) {
            Some(value) if value < 1 => Err(issue(
                "query",
                key,
                "greater_than_equal",
                "Input should be greater than or equal to 1",
                &raw,
            )),
            Some(value) if maximum.is_some_and(|max| value > max) => Err(issue(
                "query",
                key,
                "less_than_equal",
                "Input should be less than or equal to 500",
                &raw,
            )),
            Some(value) => Ok(value),
            None => Err(invalid_integer("query", key, &raw)),
        }
    }
    let page = amount(fields.remove("page"), "page", 1, None);
    let size = amount(fields.remove("page_size"), "page_size", 50, Some(500));
    match (owner, search, page, size) {
        (Ok(owner), Ok(search), Ok(page), Ok(limit)) => Ok(personal::Page {
            owner,
            search,
            offset: (page - 1).saturating_mul(limit),
            limit,
        }),
        (owner, search, page, size) => Err([owner.err(), search.err(), page.err(), size.err()]
            .into_iter()
            .flatten()
            .collect()),
    }
}

async fn personal_list(
    State(Context { api, .. }): State<Context>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let page = match personal_page(query.as_deref()) {
                Ok(page) => page,
                Err(errors) => return Ok(invalid(errors)),
            };
            let manager = personal::Manager::from_live_role(caller.identity.user_id, &caller.codes);
            Ok(match personal::list(connection, manager, page).await? {
                Some(list) => Json(list).into_response(),
                None => message(StatusCode::NOT_FOUND, "Agent introuvable"),
            })
        })
    })
    .await
}

async fn personal_detail(
    State(Context { api, .. }): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, READ_PRIVILEGES, move |connection, caller| {
        Box::pin(async move {
            let id = match id(&raw) {
                Ok(id) => id,
                Err(error) => return Ok(invalid(vec![error])),
            };
            let manager = personal::Manager::from_live_role(caller.identity.user_id, &caller.codes);
            Ok(match personal::detail(connection, manager, id).await? {
                Some(skill) => Json(skill).into_response(),
                None => message(StatusCode::NOT_FOUND, "Compétence introuvable"),
            })
        })
    })
    .await
}

async fn personal_content(
    State(Context { api, writer }): State<Context>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    // Personal text must match the locked row's revision. The Python owner
    // takes the same row lock before modifying the package on disk.
    let Ok(mut tx) = writer.begin().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if sql("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let caller = match api
        .authorize_context_on(&mut tx, &headers, READ_PRIVILEGES)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let id = match id(&raw) {
        Ok(id) => id,
        Err(error) => return invalid(vec![error]),
    };
    let manager = personal::Manager::from_live_role(caller.identity.user_id, &caller.codes);
    let locked = match personal::lock_preview(&mut tx, manager, id).await {
        Ok(Some(locked)) => locked,
        Ok(None) => return message(StatusCode::NOT_FOUND, "Compétence introuvable"),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    // Suspension, role revocation or a changed Agent manager while awaiting
    // the lock may not allow delivery of the now-current file.
    let caller = match api
        .authorize_context_on(&mut tx, &headers, READ_PRIVILEGES)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let manager = personal::Manager::from_live_role(caller.identity.user_id, &caller.codes);
    let path = query_fields(query.as_deref())
        .remove("path")
        .unwrap_or_else(|| "SKILL.md".into());
    let output = personal::read_locked(&mut tx, manager, locked, path).await;
    match (output, tx.commit().await) {
        (Ok(output), Ok(())) => result(output),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
