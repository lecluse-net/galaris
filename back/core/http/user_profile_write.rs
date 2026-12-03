//! The browser account's own profile and password update.

use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_user::{
    access::{AccessMethod, lock_bound_credential},
    profile::{self, PreparePasswordError, ProfilePatch, ProfileWriteError},
    registration::validate_password,
};
use serde_json::{Map, Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error, value},
    readiness::HttpError,
    signup::{RegistrationObserver, password_issue},
};

const USER: &[&str] = &["user"];
const WEB: &str = "user_api.errors.web_session_required";

#[derive(Clone)]
struct Context {
    reads: ApplicationReads,
    writer: PgPool,
    observer: Option<RegistrationObserver>,
}

pub fn router(
    reads: ApplicationReads,
    writer: PgPool,
    observer: Option<RegistrationObserver>,
) -> Router {
    // Merge just the PUT method with the existing Core GET and its fallback.
    secure_routes(
        Router::new()
            .route("/api/auth/me", put(update))
            .with_state(Context {
                reads,
                writer,
                observer,
            }),
    )
}

async fn update(State(context): State<Context>, request: Request) -> Response {
    let headers = request.headers().clone();
    let initial = match context.reads.authorize(&headers, USER).await {
        Ok(actor) => actor,
        Err(denial) => return denial,
    };
    if !matches!(initial.method, AccessMethod::BrowserJwt { .. }) {
        let Ok(mut db) = context.reads.pool().acquire().await else {
            return internal_error();
        };
        let actor = AuthorizedRead {
            identity: initial,
            codes: Vec::new(),
        };
        return web_required(&mut db, &actor).await;
    }
    let input = match request_json(request).await.and_then(parse) {
        Ok(input) => input,
        Err(denial) => return denial,
    };
    // Bcrypt is intentionally outside the account lock. Losing the browser
    // session while hashing still denies the write under the live owner lock.
    let password = match input.password {
        Some(raw) => match profile::prepare_password(raw).await {
            Ok(password) => Some(password),
            Err(PreparePasswordError::Invalid(problem)) => {
                return validation_error(vec![password_issue(problem)]);
            }
            Err(PreparePasswordError::Worker) => return internal_error(),
        },
        None => None,
    };
    let Ok(mut tx) = context.writer.begin().await else {
        return internal_error();
    };
    let locked = match profile::lock_current(&mut tx, initial.user_id).await {
        Ok(locked) => locked,
        Err(error) => return database_error(&error),
    };
    let live = if locked {
        match lock_bound_credential(&mut tx, initial.user_id, initial.bound_credential()).await {
            Ok(live) => live,
            Err(error) => return database_error(&error),
        }
    } else {
        false
    };
    // Logout and account changes can win the owner lock while the request
    // waits. A preliminary check on the reader is never a write capability.
    let current = match context
        .reads
        .authorize_context_on(&mut tx, &headers, USER)
        .await
    {
        Ok(current) => current,
        Err(denial) => return denial,
    };
    if !live
        || current.identity.user_id != initial.user_id
        || current.identity.bound_credential() != initial.bound_credential()
        || !matches!(current.identity.method, AccessMethod::BrowserJwt { .. })
    {
        return web_required(&mut tx, &current).await;
    }
    let projection = match profile::update_locked(
        &mut tx,
        current.identity.user_id,
        &input.patch,
        password.as_ref(),
    )
    .await
    {
        Ok(projection) => projection,
        Err(ProfileWriteError::Database(error)) => return database_error(&error),
        Err(ProfileWriteError::PendingInvitation) => {
            return match current
                .message(&mut tx, "user_api.errors.invitation_pending")
                .await
            {
                Ok(message) => detail(StatusCode::BAD_REQUEST, message),
                Err(error) => database_error(&error),
            };
        }
    };
    if let Err(error) = tx.commit().await {
        return database_error(&error);
    }
    if input.patch.language.is_some()
        && let Some(observer) = context.observer
    {
        // The legacy callback only sees committed profile state and a failed
        // observer cannot undo a successful profile save.
        match context.writer.acquire().await {
            Ok(mut connection) => {
                if observer(&mut connection, projection.id).await.is_err() {
                    eprintln!("Native profile access observer failed");
                }
            }
            Err(_) => eprintln!("Native profile access observer could not acquire a connection"),
        }
    }
    Json(projection).into_response()
}

async fn web_required(db: &mut PgConnection, caller: &AuthorizedRead) -> Response {
    match caller.message(db, WEB).await {
        Ok(message) => detail(StatusCode::FORBIDDEN, message),
        Err(error) => database_error(&error),
    }
}

struct Update {
    patch: ProfilePatch,
    password: Option<String>,
}

fn parse(raw: Value) -> Result<Update, Response> {
    let object = request_object(&raw).map_err(validation_error)?;
    let submitted = |key| object.get(key).is_some_and(|value| !value.is_null());
    if submitted("email") || submitted("is_active") {
        return Err(detail(
            StatusCode::NOT_IMPLEMENTED,
            "Email and account activation cannot be changed through standalone profile editing",
        ));
    }
    let mut errors = Vec::new();
    let display_name = value(object, "display_name", false, false, &mut errors).map(str::to_owned);
    if let Some(name) = display_name.as_deref() {
        if name.chars().count() > 100 {
            errors.push(issue(
                json!(["body", "display_name"]),
                "string_too_long",
                "String should have at most 100 characters",
            ));
        } else if name.contains('\0') {
            errors.push(issue(
                json!(["body", "display_name"]),
                "value_error",
                "Value error, invalid display name",
            ));
        }
    }
    let password = value(object, "password", false, false, &mut errors).map(str::to_owned);
    if let Some(password) = password.as_deref()
        && let Err(problem) = validate_password(password)
    {
        errors.push(password_issue(problem));
    }
    let language = choice(
        object,
        "language",
        &["en", "fr", "zh"],
        "'en', 'fr' or 'zh'",
        &mut errors,
    );
    let document_open_mode = choice(
        object,
        "document_open_mode",
        &["split", "dialog"],
        "'split' or 'dialog'",
        &mut errors,
    );
    let document_library_mode = choice(
        object,
        "document_library_mode",
        &["folders", "topics", "agents"],
        "'folders', 'topics' or 'agents'",
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(validation_error(errors));
    }
    Ok(Update {
        patch: ProfilePatch {
            display_name,
            language,
            document_open_mode,
            document_library_mode,
        },
        password,
    })
}

fn choice(
    object: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
    alternatives: &str,
    errors: &mut Vec<Value>,
) -> Option<String> {
    let raw = object.get(field)?;
    if raw.is_null() {
        return None;
    }
    if let Some(value) = raw.as_str().filter(|value| allowed.contains(value)) {
        return Some(value.to_owned());
    }
    let message = format!("Input should be {alternatives}");
    let message = raw.as_str().filter(|value| !value.is_empty()).map_or_else(
        || message.clone(),
        |value| message.replace(value, "<redacted>"),
    );
    errors.push(issue(json!(["body", field]), "literal_error", message));
    None
}

fn detail(status: StatusCode, detail: &'static str) -> Response {
    (status, Json(HttpError { detail })).into_response()
}

fn database_error(error: &Error) -> Response {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!(
        "Native profile write failed ({})",
        code.as_deref().unwrap_or("unknown")
    );
    internal_error()
}
