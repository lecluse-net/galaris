//! Create and remove assignments using the live role and bound credential.

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{delete, post},
};
use galaris_authorize::{
    assignment_storage::{self, AssignmentActor, CreateOutcome, DeleteOutcome},
    role_privileges::lock_effective_privilege,
};
use galaris_database::{PgConnection, PgPool, Postgres, Transaction, query_scalar};
use galaris_params::ParamReadError;
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error},
    signup::RegistrationObserver,
    user_directory::integer,
};

const MANAGE: &[&str] = &["MANAGE_ASSIGNMENT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    observer: Option<RegistrationObserver>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    observer: Option<RegistrationObserver>,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/authorize/assignments", post(create))
            .route("/api/authorize/assignments/{id}", delete(remove))
            .with_state(Context {
                api,
                writer,
                observer,
            }),
    )
}

struct NewAssignment {
    user: i64,
    role: i64,
    is_default: bool,
}

impl NewAssignment {
    fn parse(value: &Value) -> Result<Self, Vec<Value>> {
        let fields = request_object(value)?;
        let mut errors = Vec::new();
        let mut number = |name| match fields.get(name) {
            None => {
                errors.push(issue(json!(["body", name]), "missing", "Field required"));
                0
            }
            Some(value) => {
                let result = match value {
                    Value::Number(number) => integer(&number.to_string()),
                    Value::String(number) => integer(number),
                    Value::Bool(flag) => Some(i64::from(*flag)),
                    _ => None,
                };
                result.unwrap_or_else(|| {
                    errors.push(issue(
                        json!(["body", name]),
                        "int_type",
                        "Input should be a valid integer",
                    ));
                    0
                })
            }
        };
        let user = number("user_id");
        let role = number("role_id");
        let is_default = match fields.get("is_default") {
            None => Some(false),
            Some(Value::Bool(flag)) => Some(*flag),
            Some(Value::Number(number)) if number.as_f64() == Some(1.0) => Some(true),
            Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Some(false),
            Some(Value::String(flag)) => match flag.to_ascii_lowercase().as_str() {
                "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
                "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
                _ => None,
            },
            _ => None,
        };
        if is_default.is_none() {
            errors.push(issue(
                json!(["body", "is_default"]),
                "bool_parsing",
                "Input should be a valid boolean",
            ));
        }
        if errors.is_empty() {
            Ok(Self {
                user,
                role,
                is_default: is_default.unwrap_or_default(),
            })
        } else {
            Err(errors)
        }
    }
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    let headers = req.headers().clone();
    let initial = match context.api.authorize(&headers, MANAGE).await {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    let body = match request_json(req).await {
        Ok(body) => body,
        Err(denial) => return denial,
    };
    let draft = match NewAssignment::parse(&body) {
        Ok(draft) => draft,
        Err(errors) => return validation_error(errors),
    };
    create_locked(&context, &headers, initial, draft)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn create_locked(
    context: &Context,
    headers: &HeaderMap,
    initial: AccessIdentity,
    draft: NewAssignment,
) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    let owner = i32::try_from(draft.user).ok();
    let actor = initial.user_id;
    let exists =
        assignment_storage::lock_assignment_accounts(&mut tx, actor, owner.unwrap_or(actor))
            .await?;
    let caller = match authorized(context, &mut tx, headers, &initial).await? {
        Ok(c) => c,
        Err(denial) => return Ok(denial),
    };
    let Some(owner) = owner.filter(|_| exists) else {
        return reply(
            &mut tx,
            &caller,
            StatusCode::NOT_FOUND,
            "user_api.errors.user_not_found",
        )
        .await;
    };
    let Ok(role) = i32::try_from(draft.role) else {
        return reply(
            &mut tx,
            &caller,
            StatusCode::NOT_FOUND,
            "authorize_api.errors.role_not_found",
        )
        .await;
    };
    match assignment_storage::create_assignment(&mut tx, actor, owner, role, draft.is_default)
        .await?
    {
        CreateOutcome::Created(value) => {
            tx.commit().await?;
            context.refresh(owner).await;
            Ok((StatusCode::CREATED, Json(value)).into_response())
        }
        CreateOutcome::Duplicate => {
            reply(
                &mut tx,
                &caller,
                StatusCode::BAD_REQUEST,
                "authorize_api.errors.assignment_exists",
            )
            .await
        }
        CreateOutcome::RoleMissing => {
            reply(
                &mut tx,
                &caller,
                StatusCode::NOT_FOUND,
                "authorize_api.errors.role_not_found",
            )
            .await
        }
    }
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
    remove_locked(&context, &headers, initial, i32::try_from(id).ok())
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn remove_locked(
    context: &Context,
    headers: &HeaderMap,
    initial: AccessIdentity,
    id: Option<i32>,
) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    assignment_storage::lock_administrator_change(&mut tx).await?;
    let caller = match authorized(context, &mut tx, headers, &initial).await? {
        Ok(c) => c,
        Err(denial) => return Ok(denial),
    };
    let Some(id) = id else {
        return reply(
            &mut tx,
            &caller,
            StatusCode::NOT_FOUND,
            "authorize_api.errors.assignment_not_found",
        )
        .await;
    };
    // The bound credential check already locked the caller's account for the
    // full mutation, including when a personal token supplied the authority.
    let auth_version = query_scalar("SELECT auth_version FROM public.users WHERE id=$1")
        .bind(initial.user_id)
        .fetch_one(&mut *tx)
        .await?;
    let actor = AssignmentActor {
        user_id: initial.user_id,
        auth_version,
        role_id: initial.role_id,
    };
    match assignment_storage::delete_assignment(&mut tx, id, &actor).await? {
        DeleteOutcome::Deleted { user_id } => {
            tx.commit().await?;
            context.refresh(user_id).await;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        DeleteOutcome::Forbidden => Ok(StatusCode::FORBIDDEN.into_response()),
        DeleteOutcome::NotFound => {
            reply(
                &mut tx,
                &caller,
                StatusCode::NOT_FOUND,
                "authorize_api.errors.assignment_not_found",
            )
            .await
        }
        DeleteOutcome::LastAdministrator => {
            reply(
                &mut tx,
                &caller,
                StatusCode::CONFLICT,
                "user_api.errors.last_administrator",
            )
            .await
        }
    }
}

async fn authorized(
    context: &Context,
    tx: &mut Transaction<'_, Postgres>,
    headers: &HeaderMap,
    initial: &AccessIdentity,
) -> Result<Result<AuthorizedRead, Response>, ParamReadError> {
    if !lock_bound_credential(tx, initial.user_id, initial.bound_credential()).await? {
        let response = context.api.authorize_context_on(tx, headers, MANAGE).await;
        return Ok(Err(response.err().unwrap_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
            )
                .into_response()
        })));
    }
    if !lock_effective_privilege(tx, initial.user_id, initial.role_id, MANAGE[0]).await? {
        let response = context.api.authorize_context_on(tx, headers, MANAGE).await;
        return Ok(Err(response
            .err()
            .unwrap_or_else(|| StatusCode::FORBIDDEN.into_response())));
    }
    Ok(
        match context.api.authorize_context_on(tx, headers, MANAGE).await {
            Ok(current) if &current.identity == initial => Ok(current),
            Ok(_) => Err(StatusCode::FORBIDDEN.into_response()),
            Err(denial) => Err(denial),
        },
    )
}

async fn reply(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, ParamReadError> {
    let detail = caller.message(db, key).await?;
    Ok((status, Json(json!({"detail":detail}))).into_response())
}

impl Context {
    async fn refresh(&self, user: i32) {
        let Some(observer) = self.observer else {
            return;
        };
        let refreshed = async {
            let mut tx = self.writer.begin().await.map_err(|_| ())?;
            observer(&mut tx, user).await.map_err(|_| ())?;
            tx.commit().await.map_err(|_| ())
        }
        .await;
        if refreshed.is_err() {
            eprintln!("Post-commit access projection failed after assignment change");
        }
    }
}
