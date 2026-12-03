//! Standalone local Service definition editor.

use std::{future::Future, pin::Pin, sync::Arc};

use axum::{
    Router,
    extract::{FromRequest, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_connection::function_configuration::lock_service;
use galaris_database::{PgConnection, PgPool, Postgres, Settings, Transaction};
use galaris_http::{ApplicationReads, AuthorizedRead, deployment_encryption, secure_routes};
use galaris_params::ParameterEncryption;
use galaris_services::definition_update::{self, Outcome, Rejection};
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde_json::{Value, json};

const EDIT: &[&str] = &["SERVICE_EDIT"];

/// File Share borrows the exact Service transaction. The composing route,
/// not the publisher, owns authorization, commit and rollback.
pub type PublishServiceRoots =
    for<'a, 'db> fn(
        &'a mut Transaction<'db, Postgres>,
        &'a Settings,
        i32,
    ) -> Pin<Box<dyn Future<Output = Result<usize, String>> + Send + 'a>>;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    publish_roots: PublishServiceRoots,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    publish_roots: PublishServiceRoots,
) -> Router {
    secure_routes(
        Router::new()
            // The corresponding GET router owns the fallback.
            .route("/api/services/{service_id}", put(update))
            .with_state(Context {
                api,
                writer,
                database,
                publish_roots,
                encryption: deployment_encryption(),
            }),
    )
}

async fn update(
    State(context): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let Ok(mut reader) = context.api.pool().acquire().await else {
        return internal();
    };
    let caller = match context
        .api
        .authorize_context_on(&mut reader, &headers, EDIT)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let Ok(id) = raw.parse::<i32>() else {
        return assertion_denial(&mut reader, &caller).await;
    };
    match definition_update::can_edit(&mut reader, id).await {
        Ok(Some(false)) => return assertion_denial(&mut reader, &caller).await,
        Ok(_) => (),
        Err(_) => return internal(),
    }
    drop(reader);
    let body = match Json::<Value>::from_request(request, &()).await {
        Ok(Json(value)) if value.is_object() => value,
        Err(fault) if fault.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return problem(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Service definition is too large",
            );
        }
        _ => {
            return problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid Service definition",
            );
        }
    };
    write(context, headers, caller.identity, id, body).await
}

async fn write(
    context: Context,
    headers: HeaderMap,
    admission: AccessIdentity,
    id: i32,
    body: Value,
) -> Response {
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let Ok(credential) =
        lock_bound_credential(&mut tx, admission.user_id, admission.bound_credential()).await
    else {
        return internal();
    };
    let grant = if credential {
        let Ok(grant) =
            lock_effective_privilege(&mut tx, admission.user_id, admission.role_id, EDIT[0]).await
        else {
            return internal();
        };
        grant
    } else {
        false
    };
    let caller = match context
        .api
        .authorize_context_on(&mut tx, &headers, EDIT)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if !grant || caller.identity != admission {
        return assertion_denial(&mut tx, &caller).await;
    }
    let Ok(exists) = lock_service(&mut tx, id).await else {
        return internal();
    };
    if !exists {
        return message(
            &mut tx,
            &caller,
            StatusCode::NOT_FOUND,
            "services.errors.tool_not_found",
            Some(("${service_id}", id.to_string())),
        )
        .await;
    }
    match definition_update::write_locked(&mut tx, id, body, context.encryption.as_deref()).await {
        Ok(Outcome::Updated {
            definition,
            publish_roots,
        }) => {
            if publish_roots
                && let Err(cause) = (context.publish_roots)(&mut tx, &context.database, id).await
            {
                // Owner diagnostics use stages and redacted SQLSTATE, never
                // publish the failure details or note values to the editor.
                eprintln!("Service catalogue root publication failed: {cause}");
                if let Err(rollback) = tx.rollback().await {
                    eprintln!(
                        "Service catalogue root publication rollback failed: {}",
                        context.database.diagnostic(&rollback)
                    );
                }
                return internal();
            }
            match tx.commit().await {
                Ok(()) => Json(definition).into_response(),
                Err(_) => internal(),
            }
        }
        Ok(Outcome::Rejected(reason)) => rejected(&mut tx, &caller, reason).await,
        Err(_) => internal(),
    }
}

fn problem(status: StatusCode, detail: impl AsRef<str>) -> Response {
    (status, Json(json!({"detail":detail.as_ref()}))).into_response()
}

fn internal() -> Response {
    problem(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

async fn message(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
    value: Option<(&'static str, String)>,
) -> Response {
    let Ok(template) = caller.message(db, key).await else {
        return internal();
    };
    match value {
        Some((variable, value)) => problem(status, template.replace(variable, &value)),
        None => problem(status, template),
    }
}

async fn assertion_denial(db: &mut PgConnection, caller: &AuthorizedRead) -> Response {
    message(
        db,
        caller,
        StatusCode::FORBIDDEN,
        "authorize_api.errors.assertion_denied",
        None,
    )
    .await
}

async fn rejected(db: &mut PgConnection, caller: &AuthorizedRead, reason: Rejection) -> Response {
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    match reason {
        Rejection::ReadOnly => assertion_denial(db, caller).await,
        Rejection::AuthConfirmation => {
            message(
                db,
                caller,
                invalid,
                "services.errors.mcp_auth_change_confirmation",
                None,
            )
            .await
        }
        Rejection::MissingSecret(field) => {
            message(
                db,
                caller,
                invalid,
                "services.errors.secret_placeholder_without_value",
                Some(("${field}", field)),
            )
            .await
        }
        Rejection::PasswordDefaults(fields) => {
            message(
                db,
                caller,
                invalid,
                "services.errors.password_default_forbidden",
                Some(("${fields}", fields)),
            )
            .await
        }
        Rejection::Invalid(detail) => problem(invalid, detail),
        Rejection::Unsupported(detail) => problem(StatusCode::NOT_IMPLEMENTED, detail),
        Rejection::EncryptionUnavailable => internal(),
    }
}
