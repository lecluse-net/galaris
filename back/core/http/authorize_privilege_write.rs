//! Write routes for privilege definitions and their presentation groups.

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{delete, post, put},
};
use galaris_authorize::privilege_write::{self, Direction, Mutation, Outcome};
use galaris_database::PgPool;
use galaris_params::ParamReadError;
use galaris_user::access::AccessIdentity;
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, secure_routes},
    authorize_role_write::{bounded, localized, lock_administration_write},
    browser_login::{internal_error, issue, request_json, request_object, validation_error},
    user_directory::integer,
};

const MANAGE: &str = "MANAGE_PRIVILEGE";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
}

pub(crate) fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            .route("/api/authorize/privileges", post(create_privilege))
            .route("/api/authorize/privileges/{id}", delete(delete_privilege))
            .route("/api/authorize/privilege-lists", post(create_list))
            .route(
                "/api/authorize/privilege-lists/{id}",
                put(rename_list).delete(delete_list),
            )
            .route(
                "/api/authorize/privilege-lists/{id}/privileges",
                post(add_members).delete(remove_members),
            )
            .with_state(Context { api, writer }),
    )
}

enum RequestKind {
    CreatePrivilege,
    CreateList,
    RenameList(String),
    Members(String, Direction),
}

fn int_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => integer(&number.to_string()),
        Value::String(number) => integer(number),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }
}

fn required(field: &str) -> Vec<Value> {
    vec![issue(json!(["body", field]), "missing", "Field required")]
}

fn int_error(location: Value) -> Vec<Value> {
    vec![issue(
        location,
        "int_parsing",
        "Input should be a valid integer",
    )]
}

fn path_id(raw: &str) -> Result<Option<i32>, Vec<Value>> {
    Ok(integer(raw)
        .ok_or_else(|| int_error(json!(["path", "id"])))?
        .try_into()
        .ok())
}

impl RequestKind {
    fn parse(self, body: &Value) -> Result<Option<Mutation>, Vec<Value>> {
        let fields = request_object(body)?;
        let label = |value| bounded(value, "display_name", 255);
        Ok(Some(match self {
            Self::CreatePrivilege => {
                let code = bounded(
                    fields.get("code").ok_or_else(|| required("code"))?,
                    "code",
                    100,
                )?;
                let name = fields
                    .get("display_name")
                    .filter(|value| !value.is_null())
                    .map(label)
                    .transpose()?;
                let list = fields
                    .get("privilege_list_id")
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        int_value(value)
                            .ok_or_else(|| int_error(json!(["body", "privilege_list_id"])))
                    })
                    .transpose()?;
                let list = match list {
                    Some(id) => match i32::try_from(id) {
                        Ok(id) => Some(id),
                        Err(_) => return Ok(None),
                    },
                    None => None,
                };
                Mutation::CreatePrivilege { code, name, list }
            }
            Self::CreateList => Mutation::CreateList(label(
                fields
                    .get("display_name")
                    .ok_or_else(|| required("display_name"))?,
            )?),
            Self::RenameList(raw) => {
                let id = path_id(&raw)?;
                let name = fields.get("display_name").map(label).transpose()?;
                let Some(id) = id else {
                    return Ok(None);
                };
                Mutation::RenameList(id, name)
            }
            Self::Members(raw, direction) => {
                let id = path_id(&raw)?;
                let values = fields
                    .get("privilege_ids")
                    .ok_or_else(|| required("privilege_ids"))?;
                let values = values.as_array().ok_or_else(|| {
                    vec![issue(
                        json!(["body", "privilege_ids"]),
                        "list_type",
                        "Input should be a valid list",
                    )]
                })?;
                let ids = values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        int_value(value)
                            .ok_or_else(|| int_error(json!(["body", "privilege_ids", index])))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let Some(list) = id else {
                    return Ok(None);
                };
                Mutation::Move {
                    list,
                    ids,
                    direction,
                }
            }
        }))
    }
}

async fn create_privilege(State(ctx): State<Context>, req: Request) -> Response {
    with_body(ctx, req, RequestKind::CreatePrivilege, StatusCode::CREATED).await
}

async fn create_list(State(ctx): State<Context>, req: Request) -> Response {
    with_body(ctx, req, RequestKind::CreateList, StatusCode::CREATED).await
}

async fn rename_list(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    req: Request,
) -> Response {
    with_body(ctx, req, RequestKind::RenameList(raw), StatusCode::OK).await
}

async fn add_members(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    req: Request,
) -> Response {
    with_body(
        ctx,
        req,
        RequestKind::Members(raw, Direction::Add),
        StatusCode::OK,
    )
    .await
}

async fn remove_members(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    req: Request,
) -> Response {
    with_body(
        ctx,
        req,
        RequestKind::Members(raw, Direction::Remove),
        StatusCode::OK,
    )
    .await
}

async fn delete_privilege(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    remove(
        ctx,
        raw,
        headers,
        Mutation::DeletePrivilege,
        Outcome::MissingPrivilege,
    )
    .await
}

async fn delete_list(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    remove(
        ctx,
        raw,
        headers,
        Mutation::DeleteList,
        Outcome::MissingList,
    )
    .await
}

async fn remove(
    ctx: Context,
    raw: String,
    headers: HeaderMap,
    make: fn(i32) -> Mutation,
    missing: Outcome,
) -> Response {
    let actor = match ctx.api.authorize(&headers, &[MANAGE]).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    let path = match path_id(&raw) {
        Ok(path) => path,
        Err(errors) => return validation_error(errors),
    };
    execute(
        ctx,
        &headers,
        actor,
        path.map(make).ok_or(missing),
        StatusCode::NO_CONTENT,
    )
    .await
    .unwrap_or_else(|_| internal_error())
}

async fn with_body(ctx: Context, req: Request, kind: RequestKind, success: StatusCode) -> Response {
    let headers = req.headers().clone();
    let actor = match ctx.api.authorize(&headers, &[MANAGE]).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    let body = match request_json(req).await {
        Ok(body) => body,
        Err(denial) => return denial,
    };
    let command = match kind.parse(&body) {
        Ok(command) => command.ok_or(Outcome::MissingList),
        Err(errors) => return validation_error(errors),
    };
    execute(ctx, &headers, actor, command, success)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn execute(
    ctx: Context,
    headers: &HeaderMap,
    actor: AccessIdentity,
    command: Result<Mutation, Outcome>,
    success: StatusCode,
) -> Result<Response, ParamReadError> {
    let (mut tx, caller) =
        match lock_administration_write(&ctx.api, &ctx.writer, headers, &actor, MANAGE).await? {
            Ok(locked) => locked,
            Err(denial) => return Ok(denial),
        };
    let outcome = match command {
        Ok(command) => privilege_write::apply(&mut tx, command).await?,
        Err(missing) => missing,
    };
    let (status, key) = match outcome {
        Outcome::Saved(value) => {
            tx.commit().await?;
            return Ok(if success == StatusCode::NO_CONTENT {
                success.into_response()
            } else {
                (success, Json(value)).into_response()
            });
        }
        Outcome::MissingPrivilege => (
            StatusCode::NOT_FOUND,
            "authorize_api.errors.privilege_not_found",
        ),
        Outcome::MissingList => (StatusCode::NOT_FOUND, "authorize_api.errors.list_not_found"),
        Outcome::DuplicatePrivilege => (
            StatusCode::BAD_REQUEST,
            "authorize_api.errors.privilege_code_exists",
        ),
        Outcome::DuplicateList => (StatusCode::BAD_REQUEST, "authorize_api.errors.list_exists"),
        Outcome::Protected => (StatusCode::CONFLICT, "user_api.errors.protected_admin_role"),
    };
    localized(&mut tx, &caller, status, key).await
}
