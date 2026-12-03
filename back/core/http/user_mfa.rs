//! Browser-only MFA changes on the live account that owns the credentials.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
};
use galaris_database::{PgConnection, PgPool, Postgres, Transaction, query};
use galaris_i18n::t;
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::{
    access::{AccessMethod, lock_bound_credential},
    mfa_enrollment::{self, Fault},
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, reject_method, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error, value},
    protected_routes::instance_language,
};

const WEB_SESSION: &str = "user_api.errors.web_session_required";

#[derive(Clone)]
struct Context {
    reads: ApplicationReads,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
    issuer: Arc<str>,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/auth/mfa/status",
                get(status).head(reject_method).fallback(reject_method),
            )
            .route("/api/auth/mfa/setup", post(setup).fallback(reject_method))
            .route(
                "/api/auth/mfa/confirm",
                post(confirm).fallback(reject_method),
            )
            .route(
                "/api/auth/mfa/recovery-codes",
                post(regenerate).fallback(reject_method),
            )
            .route(
                "/api/auth/mfa/disable",
                post(disable).fallback(reject_method),
            )
            .with_state(Context {
                reads: ApplicationReads::with_encryption(reader, encryption.clone()),
                writer,
                encryption,
                issuer: std::env::var("APP_NAME")
                    .unwrap_or_else(|_| "galaris".to_owned())
                    .into(),
            }),
    )
}

fn detail(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"detail":message})),
    )
        .into_response()
}

fn no_store(value: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

async fn web_session(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
) -> Result<Response, galaris_database::Error> {
    if matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(detail(
        StatusCode::FORBIDDEN,
        caller.message(db, WEB_SESSION).await?,
    ))
}

async fn status(State(context): State<Context>, headers: HeaderMap) -> Response {
    context
        .reads
        .authorized_response(&headers, &["user"], |db, caller| {
            Box::pin(async move {
                let admission = web_session(db, &caller).await?;
                if admission.status() != StatusCode::NO_CONTENT {
                    return Ok(admission);
                }
                let result = mfa_enrollment::status(db, caller.identity.user_id).await?;
                Ok(no_store(result))
            })
        })
        .await
}

async fn setup(State(context): State<Context>, headers: HeaderMap) -> Response {
    write(&context, &headers, Mutation::Setup)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn confirm(State(context): State<Context>, request: Request) -> Response {
    verify_and_write(context, request, Action::Confirm).await
}

async fn regenerate(State(context): State<Context>, request: Request) -> Response {
    verify_and_write(context, request, Action::Regenerate).await
}

async fn disable(State(context): State<Context>, request: Request) -> Response {
    verify_and_write(context, request, Action::Disable).await
}

#[derive(Clone, Copy)]
enum Action {
    Confirm,
    Regenerate,
    Disable,
}

enum Mutation<'a> {
    Setup,
    Confirm(&'a str),
    Regenerate(&'a str),
    Disable { code: &'a str, password: &'a str },
}

async fn verify_and_write(context: Context, request: Request, action: Action) -> Response {
    let admission = context
        .reads
        .authorized_response(request.headers(), &["user"], |db, caller| {
            Box::pin(async move { web_session(db, &caller).await })
        })
        .await;
    if admission.status() != StatusCode::NO_CONTENT {
        return admission;
    }
    let headers = request.headers().clone();
    let body = match request_json(request).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mutation = match parse_mutation(&body, action) {
        Ok(mutation) => mutation,
        Err(errors) => return validation_error(errors),
    };
    write(&context, &headers, mutation)
        .await
        .unwrap_or_else(|_| internal_error())
}

fn parse_mutation(body: &Value, action: Action) -> Result<Mutation<'_>, Vec<Value>> {
    let object = request_object(body)?;
    let mut errors = Vec::new();
    let code = value(object, "code", false, true, &mut errors);
    if let Some(code) = code {
        let loc = json!(["body", "code"]);
        match code.chars().count() {
            ..=5 => errors.push(issue(
                loc,
                "string_too_short",
                "String should have at least 6 characters",
            )),
            33.. => errors.push(issue(
                loc,
                "string_too_long",
                "String should have at most 32 characters",
            )),
            _ => {}
        }
    }
    let password = if matches!(action, Action::Disable) {
        value(object, "password", false, true, &mut errors)
    } else {
        None
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    let code = code.expect("the validated code is required");
    Ok(match action {
        Action::Confirm => Mutation::Confirm(code),
        Action::Regenerate => Mutation::Regenerate(code),
        Action::Disable => Mutation::Disable {
            code,
            password: password.expect("the validated password is required"),
        },
    })
}

async fn effect(
    tx: &mut Transaction<'_, Postgres>,
    mutation: Mutation<'_>,
    account: mfa_enrollment::LockedAccount,
    encryption: &ParameterEncryption,
    issuer: &str,
    family: Option<&str>,
) -> Result<Result<Response, Fault>, ParamReadError> {
    if matches!(mutation, Mutation::Setup) {
        return Ok(mfa_enrollment::begin(tx, account, issuer, |secret| {
            encryption.fernet().encrypt(secret.as_bytes())
        })
        .await
        .map(no_store));
    }
    let key = encryption.auth_signing_key(tx).await?;
    let decrypt = |encoded: &str| encryption.decrypt_credential(encoded).ok();
    let result = match mutation {
        Mutation::Setup => unreachable!("setup does not use a proof"),
        Mutation::Confirm(code) => {
            mfa_enrollment::confirm(tx, account, code, &key, family, decrypt)
                .await
                .map(no_store)
        }
        Mutation::Regenerate(code) => {
            mfa_enrollment::regenerate(tx, account, code, &key, family, decrypt)
                .await
                .map(no_store)
        }
        Mutation::Disable { code, password } => {
            mfa_enrollment::disable(tx, account, password, code, &key, family, decrypt)
                .await
                .map(|()| {
                    (
                        StatusCode::NO_CONTENT,
                        [(header::CACHE_CONTROL, "no-store")],
                    )
                        .into_response()
                })
        }
    };
    Ok(result)
}

async fn write(
    context: &Context,
    headers: &HeaderMap,
    mutation: Mutation<'_>,
) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    let caller = match context
        .reads
        .authorize_context_on(&mut tx, headers, &["user"])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    let admitted = web_session(&mut tx, &caller).await?;
    if admitted.status() != StatusCode::NO_CONTENT {
        return Ok(admitted);
    }
    let identity = &caller.identity;
    let locked = mfa_enrollment::lock_account(&mut tx, identity.user_id).await?;
    let Some(account) = locked else {
        return rejected(&mut tx).await;
    };
    if !lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await? {
        return rejected(&mut tx).await;
    }
    let caller = match context
        .reads
        .authorize_context_on(&mut tx, headers, &["user"])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    let AccessMethod::BrowserJwt { session_family } = &caller.identity.method else {
        return web_session(&mut tx, &caller).await.map_err(Into::into);
    };
    let encryption = context
        .encryption
        .as_ref()
        .ok_or(ParamReadError::InvalidEncryptionKey)?;
    match effect(
        &mut tx,
        mutation,
        account,
        encryption,
        &context.issuer,
        session_family.as_deref(),
    )
    .await?
    {
        Ok(response) => {
            tx.commit().await?;
            Ok(response)
        }
        Err(fault) => refusal(fault),
    }
}

async fn rejected(db: &mut PgConnection) -> Result<Response, ParamReadError> {
    let language = instance_language(db).await?;
    let mut response = detail(
        StatusCode::UNAUTHORIZED,
        t("authorize_api.errors.not_authenticated", language, language),
    );
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer"),
    );
    Ok(response)
}

fn refusal(fault: Fault) -> Result<Response, ParamReadError> {
    Ok(match fault {
        Fault::AlreadyEnabled => detail(StatusCode::CONFLICT, "MFA is already enabled"),
        Fault::NotConfigured => detail(StatusCode::BAD_REQUEST, "MFA setup has not been started"),
        Fault::InvalidCode => detail(
            StatusCode::BAD_REQUEST,
            "Invalid or already used authentication code",
        ),
        Fault::InvalidPasswordOrCode => detail(
            StatusCode::BAD_REQUEST,
            "Invalid password or authentication code",
        ),
        Fault::Database(error) => return Err(error.into()),
        Fault::InvalidCredentialRecord | Fault::PasswordWorker | Fault::Entropy | Fault::Clock => {
            internal_error()
        }
    })
}
