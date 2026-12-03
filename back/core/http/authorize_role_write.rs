//! Write routes for role identity and its grants under a live MANAGE_ROLE.

use std::{future::Future, pin::Pin};

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{post, put},
};
use galaris_authorize::{
    assignment_storage::lock_administrator_change,
    role_privileges::lock_effective_privilege,
    role_write::{self, GrantChange, Outcome, Patch},
};
use galaris_database::{PgConnection, PgPool, Postgres, Transaction};
use galaris_params::ParamReadError;
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error},
    user_directory::integer,
};

pub type RoleAccessObserver =
    for<'a> fn(
        &'a mut PgConnection,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
const MANAGE: &[&str] = &["MANAGE_ROLE"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    observer: Option<RoleAccessObserver>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    observer: Option<RoleAccessObserver>,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/authorize/roles", post(create))
            .route("/api/authorize/roles/{id}", put(update).delete(remove))
            .route(
                "/api/authorize/roles/{role_id}/privileges",
                post(add_grants).delete(remove_grants),
            )
            .with_state(Context {
                api,
                writer,
                observer,
            }),
    )
}

enum RequestKind {
    Create,
    Update(String),
    Grants(String, GrantChange),
}
enum Mutation {
    Create {
        code: String,
        display: Option<String>,
    },
    Update(i32, Patch),
    Delete(i32),
    Grants(i32, Vec<i64>, GrantChange),
    MissingRole,
}

impl RequestKind {
    fn parse(self, body: &Value) -> Result<Mutation, Vec<Value>> {
        let fields = request_object(body)?;
        let (target, field) = match &self {
            Self::Create => (None, ""),
            Self::Update(raw) => (Some(raw), "id"),
            Self::Grants(raw, _) => (Some(raw), "role_id"),
        };
        let id = match target {
            Some(raw) => Some(integer(raw).ok_or_else(|| {
                vec![issue(
                    json!(["path", field]),
                    "int_parsing",
                    "Input should be a valid integer, unable to parse string as an integer",
                )]
            })?),
            None => None,
        };
        if matches!(&self, Self::Create) && !fields.contains_key("code") {
            return Err(vec![issue(
                json!(["body", "code"]),
                "missing",
                "Field required",
            )]);
        }
        if let Self::Grants(_, change) = self {
            let list = fields.get("privilege_ids").ok_or_else(|| {
                vec![issue(
                    json!(["body", "privilege_ids"]),
                    "missing",
                    "Field required",
                )]
            })?;
            let list = list.as_array().ok_or_else(|| {
                vec![issue(
                    json!(["body", "privilege_ids"]),
                    "list_type",
                    "Input should be a valid list",
                )]
            })?;
            let mut ids = Vec::new();
            for (index, value) in list.iter().enumerate() {
                let id = match value {
                    Value::Number(number) => integer(&number.to_string()),
                    Value::String(number) => integer(number),
                    Value::Bool(flag) => Some(i64::from(*flag)),
                    _ => None,
                }
                .ok_or_else(|| {
                    vec![issue(
                        json!(["body", "privilege_ids", index]),
                        "int_parsing",
                        "Input should be a valid integer",
                    )]
                })?;
                ids.push(id);
            }
            return Ok(id
                .and_then(|id| i32::try_from(id).ok())
                .map_or(Mutation::MissingRole, |id| {
                    Mutation::Grants(id, ids, change)
                }));
        }
        let code = fields
            .get("code")
            .map(|value| bounded(value, "code", 100))
            .transpose()?;
        let name = fields
            .get("display_name")
            .map(|value| {
                if value.is_null() {
                    Ok(None)
                } else {
                    bounded(value, "display_name", 150).map(Some)
                }
            })
            .transpose()?;
        if let Self::Create = self {
            return Ok(Mutation::Create {
                code: code.unwrap_or_default(),
                display: name.flatten(),
            });
        }
        Ok(id
            .and_then(|id| i32::try_from(id).ok())
            .map_or(Mutation::MissingRole, |id| {
                Mutation::Update(
                    id,
                    Patch {
                        code,
                        display_name: name,
                    },
                )
            }))
    }
}

pub(crate) fn bounded(value: &Value, field: &str, max: usize) -> Result<String, Vec<Value>> {
    let text = value.as_str().ok_or_else(|| {
        vec![issue(
            json!(["body", field]),
            "string_type",
            "Input should be a valid string",
        )]
    })?;
    if text.chars().count() > max {
        return Err(vec![issue(
            json!(["body", field]),
            "string_too_long",
            format!("String should have at most {max} characters"),
        )]);
    }
    Ok(text.into())
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    edit(context, req, RequestKind::Create).await
}

async fn update(State(context): State<Context>, Path(raw): Path<String>, req: Request) -> Response {
    edit(context, req, RequestKind::Update(raw)).await
}

async fn remove(
    State(context): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    let initial = match context.api.authorize(&headers, MANAGE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let Some(id) = integer(&raw) else {
        return validation_error(vec![issue(
            json!(["path", "id"]),
            "int_parsing",
            "Input should be a valid integer",
        )]);
    };
    let edit = i32::try_from(id).map_or(Mutation::MissingRole, Mutation::Delete);
    apply(&context, &headers, initial, edit)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn add_grants(
    State(context): State<Context>,
    Path(raw): Path<String>,
    req: Request,
) -> Response {
    edit(context, req, RequestKind::Grants(raw, GrantChange::Add)).await
}

async fn remove_grants(
    State(context): State<Context>,
    Path(raw): Path<String>,
    req: Request,
) -> Response {
    edit(context, req, RequestKind::Grants(raw, GrantChange::Remove)).await
}

async fn edit(context: Context, req: Request, kind: RequestKind) -> Response {
    let headers = req.headers().clone();
    let initial = match context.api.authorize(&headers, MANAGE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let body = match request_json(req).await {
        Ok(body) => body,
        Err(denial) => return denial,
    };
    let mutation = match kind.parse(&body) {
        Ok(mutation) => mutation,
        Err(errors) => return validation_error(errors),
    };
    apply(&context, &headers, initial, mutation)
        .await
        .unwrap_or_else(|_| internal_error())
}

pub(crate) async fn lock_administration_write(
    api: &ApplicationReads,
    writer: &PgPool,
    headers: &HeaderMap,
    initial: &AccessIdentity,
    required: &'static str,
) -> Result<Result<(Transaction<'static, Postgres>, AuthorizedRead), Response>, ParamReadError> {
    let mut tx = writer.begin().await?;
    lock_administrator_change(&mut tx).await?;
    let credential =
        lock_bound_credential(&mut tx, initial.user_id, initial.bound_credential()).await?;
    let privilege = credential
        && lock_effective_privilege(&mut tx, initial.user_id, initial.role_id, required).await?;
    let caller = match api
        .authorize_context_on(&mut tx, headers, &[required])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(Err(denial)),
    };
    if !credential {
        return Ok(Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response()));
    }
    if !privilege || &caller.identity != initial {
        return Ok(Err(StatusCode::FORBIDDEN.into_response()));
    }
    Ok(Ok((tx, caller)))
}

async fn apply(
    ctx: &Context,
    headers: &HeaderMap,
    initial: AccessIdentity,
    edit: Mutation,
) -> Result<Response, ParamReadError> {
    let (mut tx, caller) =
        match lock_administration_write(&ctx.api, &ctx.writer, headers, &initial, MANAGE[0]).await?
        {
            Ok(locked) => locked,
            Err(denial) => return Ok(denial),
        };
    let (result, success, refresh) = match edit {
        Mutation::Create { code, display } => (
            map(role_write::create(&mut tx, &code, display.as_deref()).await?)?,
            StatusCode::CREATED,
            false,
        ),
        Mutation::Update(id, patch) => (
            map(role_write::update(&mut tx, id, patch).await?)?,
            StatusCode::OK,
            false,
        ),
        Mutation::Delete(id) => (
            map(role_write::remove(&mut tx, id).await?)?,
            StatusCode::NO_CONTENT,
            true,
        ),
        Mutation::Grants(id, privileges, change) => (
            role_write::grants(&mut tx, id, &privileges, change).await?,
            StatusCode::OK,
            true,
        ),
        Mutation::MissingRole => (Outcome::Missing, StatusCode::OK, false),
    };
    let message = match result {
        Outcome::Saved(value) => {
            tx.commit().await?;
            if refresh {
                ctx.refresh_after_commit().await;
            }
            if success == StatusCode::NO_CONTENT {
                return Ok(success.into_response());
            }
            return Ok((success, Json(value)).into_response());
        }
        Outcome::Missing => (StatusCode::NOT_FOUND, "authorize_api.errors.role_not_found"),
        Outcome::Duplicate => (
            StatusCode::BAD_REQUEST,
            "authorize_api.errors.role_code_exists",
        ),
        Outcome::Protected => (StatusCode::CONFLICT, "user_api.errors.protected_admin_role"),
        Outcome::Assigned => {
            return Ok((StatusCode::CONFLICT, Json(json!({"detail":"Conflict"}))).into_response());
        }
    };
    localized(&mut tx, &caller, message.0, message.1).await
}

fn map<T: Serialize>(outcome: Outcome<T>) -> Result<Outcome<Value>, ParamReadError> {
    Ok(match outcome {
        Outcome::Saved(value) => Outcome::Saved(
            serde_json::to_value(value)
                .map_err(|error| galaris_database::Error::Protocol(error.to_string()))?,
        ),
        Outcome::Missing => Outcome::Missing,
        Outcome::Duplicate => Outcome::Duplicate,
        Outcome::Protected => Outcome::Protected,
        Outcome::Assigned => Outcome::Assigned,
    })
}

pub(crate) async fn localized(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, ParamReadError> {
    let detail = caller.message(db, key).await?;
    Ok((status, Json(json!({"detail":detail}))).into_response())
}

impl Context {
    async fn refresh_after_commit(&self) {
        let Some(observer) = self.observer else {
            return;
        };
        let result = async {
            let mut tx = self.writer.begin().await.map_err(|_| ())?;
            observer(&mut tx).await.map_err(|_| ())?;
            tx.commit().await.map_err(|_| ())
        }
        .await;
        if result.is_err() {
            eprintln!("Post-commit access projection failed after role grant change");
        }
    }
}
