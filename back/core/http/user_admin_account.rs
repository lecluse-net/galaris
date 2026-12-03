//! Browser administration of existing accounts under live User privileges.

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_authorize::{
    assignment_storage::{
        lock_administrator_change, preserves_administrator_after_user_deactivation,
    },
    role_privileges::lock_effective_privilege,
};
use galaris_database::{Error, PgConnection, PgPool, query};
use galaris_i18n::{default_language, render_prompt, t};
use galaris_user::{
    access::{AccessMethod, lock_bound_credential},
    admin_account::{
        self, AccountPatch, ActivationProjection, Rejection, SettingError, SettingsWriter,
    },
    profile::{self, PreparePasswordError, PreparedPassword, ProfilePatch},
    registration::validate_password,
};
use serde_json::{Map, Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{
        internal_error, issue, normalize_email, request_json, request_object, validation_error,
        value,
    },
    signup::{RegistrationObserver, password_issue},
    user_directory::integer,
};

const UPDATE: &str = "UPDATE_USER";
const NOT_FOUND: &str = "user_api.errors.user_not_found";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    project: ActivationProjection,
    observe: Option<RegistrationObserver>,
    write_settings: SettingsWriter,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    project: ActivationProjection,
    observe: Option<RegistrationObserver>,
    write_settings: SettingsWriter,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/auth/users/{user_id}", put(update))
            .with_state(Context {
                api,
                writer,
                project,
                observe,
                write_settings,
            }),
    )
}

async fn preflight(context: &Context, headers: &HeaderMap) -> Result<AuthorizedRead, Response> {
    let mut db = context
        .api
        .pool()
        .acquire()
        .await
        .map_err(|error| database_error(&error))?;
    let caller = context
        .api
        .authorize_context_on(&mut db, headers, &["user"])
        .await?;
    if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
        return Err(localized(
            &mut db,
            &caller,
            StatusCode::FORBIDDEN,
            "user_api.errors.web_session_required",
        )
        .await
        .unwrap_or_else(|error| database_error(&error)));
    }
    context
        .api
        .authorize_context_on(&mut db, headers, &[UPDATE])
        .await
}

async fn update(
    State(context): State<Context>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let initial = match preflight(&context, &headers).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let Some(id) = integer(&raw) else {
        return validation_error(vec![issue(
            json!(["path", "user_id"]),
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        )]);
    };
    let input = match request_json(request).await.and_then(parse) {
        Ok(input) => input,
        Err(denial) => return denial,
    };
    let Ok(target) = i32::try_from(id) else {
        let Ok(mut db) = context.api.pool().acquire().await else {
            return internal_error();
        };
        return localized(&mut db, &initial, StatusCode::NOT_FOUND, NOT_FOUND)
            .await
            .unwrap_or_else(|error| database_error(&error));
    };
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
    effect(&context, &initial, &headers, target, input.patch, password)
        .await
        .unwrap_or_else(|error| database_error(&error))
}

async fn effect(
    context: &Context,
    initial: &AuthorizedRead,
    headers: &HeaderMap,
    target: i32,
    patch: AccountPatch,
    password: Option<PreparedPassword>,
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    if patch.active.is_some() {
        lock_administrator_change(&mut tx).await?;
    }
    let identity = &initial.identity;
    let found =
        admin_account::lock_accounts(&mut tx, identity.user_id, target, patch.active.is_some())
            .await?;
    let bound =
        lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await?;
    let grant = bound
        && lock_effective_privilege(&mut tx, identity.user_id, identity.role_id, UPDATE).await?;
    // Preliminary authorization does not survive a wait on the account or
    // sharing policy. Check the original Bearer again, including expiry.
    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, &[UPDATE])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    if !bound || &caller.identity != identity {
        let configured = galaris_params::instance_default_language(&mut tx).await?;
        let language = default_language(configured.as_deref());
        let message = t("authorize_api.errors.not_authenticated", language, language);
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":message})),
        )
            .into_response());
    }
    if !grant {
        let template = caller
            .message(&mut tx, "authorize_api.errors.missing_privilege")
            .await?;
        return Ok(detail(
            StatusCode::FORBIDDEN,
            render_prompt(template, &[], &[("privileges", Some("['UPDATE_USER']"))]),
        ));
    }
    if !found {
        return localized(&mut tx, &caller, StatusCode::NOT_FOUND, NOT_FOUND).await;
    }
    if patch.active == Some(false)
        && !preserves_administrator_after_user_deactivation(&mut tx, target).await?
    {
        return localized(
            &mut tx,
            &caller,
            StatusCode::CONFLICT,
            "user_api.errors.last_administrator",
        )
        .await;
    }
    // A concurrent unique-index conflict aborts the transaction, so resolve
    // the locale before the write rather than query the failed transaction.
    let email_error = if let Some(email) = patch.email.as_deref() {
        let template = caller
            .message(&mut tx, "user_api.errors.email_in_use")
            .await?;
        Some(render_prompt(template, &[], &[("email", Some(email))]))
    } else {
        None
    };
    let account = match admin_account::update_locked(
        &mut tx,
        target,
        &patch,
        password.as_ref(),
        context.project,
        context.write_settings,
    )
    .await
    {
        Ok(account) => account,
        Err(Rejection::EmailInUse) => {
            return Ok(detail(
                StatusCode::BAD_REQUEST,
                email_error.unwrap_or_else(|| "Email is already in use".to_owned()),
            ));
        }
        Err(Rejection::PendingInvitation) => {
            return localized(
                &mut tx,
                &caller,
                StatusCode::CONFLICT,
                "user_api.errors.invitation_pending",
            )
            .await;
        }
        Err(Rejection::Setting(SettingError::UnknownSection)) => {
            return Ok(detail(
                StatusCode::BAD_REQUEST,
                "Unknown user settings section",
            ));
        }
        Err(Rejection::Setting(SettingError::Invalid(message))) => {
            return Ok(detail(StatusCode::BAD_REQUEST, message));
        }
        Err(Rejection::Setting(SettingError::Localized(key))) => {
            // A form can also change the actor's language or eligibility.
            // Roll back before localizing against the unchanged account.
            tx.rollback().await?;
            let mut reader = context.api.pool().acquire().await?;
            return localized(&mut reader, &caller, StatusCode::BAD_REQUEST, key).await;
        }
        Err(Rejection::Database(error) | Rejection::Setting(SettingError::Database(error))) => {
            return Err(error);
        }
    };
    tx.commit().await?;
    if patch.notify_access()
        && let Some(observe) = context.observe
    {
        match context.writer.acquire().await {
            Ok(mut connection) => {
                if observe(&mut connection, account.id).await.is_err() {
                    eprintln!("Native administrative account access observer failed");
                }
            }
            Err(_) => eprintln!("Native administrative account observer could not connect"),
        }
    }
    Ok(Json(account).into_response())
}

struct Update {
    patch: AccountPatch,
    password: Option<String>,
}

fn parse(raw: Value) -> Result<Update, Response> {
    let fields = request_object(&raw).map_err(validation_error)?;
    let mut errors = Vec::new();
    let email = value(fields, "email", false, false, &mut errors).and_then(|email| {
        match normalize_email(email) {
            Ok(email) => Some(email),
            Err(message) => {
                errors.push(issue(
                    json!(["body", "email"]),
                    "value_error",
                    format!("value is not a valid email address: {message}"),
                ));
                None
            }
        }
    });
    let display_name = value(fields, "display_name", false, false, &mut errors).map(str::to_owned);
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
    let password = value(fields, "password", false, false, &mut errors).map(str::to_owned);
    if let Some(password) = password.as_deref()
        && let Err(problem) = validate_password(password)
    {
        errors.push(password_issue(problem));
    }
    let active = boolean(fields.get("is_active"), &mut errors);
    let language = choice(
        fields,
        "language",
        &["en", "fr", "zh"],
        "'en', 'fr' or 'zh'",
        &mut errors,
    );
    let document_open_mode = choice(
        fields,
        "document_open_mode",
        &["split", "dialog"],
        "'split' or 'dialog'",
        &mut errors,
    );
    let document_library_mode = choice(
        fields,
        "document_library_mode",
        &["folders", "topics", "agents"],
        "'folders', 'topics' or 'agents'",
        &mut errors,
    );
    let mut settings = Vec::new();
    match fields.get("settings") {
        None => {}
        Some(Value::Object(sections)) => {
            for (section, value) in sections {
                if let Some(fields) = value.as_object() {
                    settings.push((section.clone(), fields.clone()));
                } else {
                    errors.push(issue(
                        json!(["body", "settings", section]),
                        "dict_type",
                        "Input should be a valid dictionary",
                    ));
                }
            }
        }
        _ => {
            errors.push(issue(
                json!(["body", "settings"]),
                "dict_type",
                "Input should be a valid dictionary",
            ));
        }
    };
    if !errors.is_empty() {
        return Err(validation_error(errors));
    }
    Ok(Update {
        patch: AccountPatch {
            email,
            active,
            settings,
            profile: ProfilePatch {
                display_name,
                language,
                document_open_mode,
                document_library_mode,
            },
        },
        password,
    })
}

fn boolean(value: Option<&Value>, errors: &mut Vec<Value>) -> Option<bool> {
    let (kind, message) = match value {
        None | Some(Value::Null) => return None,
        Some(Value::Bool(active)) => return Some(*active),
        Some(Value::String(raw)) => match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => return Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => return Some(false),
            _ => (
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            ),
        },
        Some(Value::Number(raw)) => match raw.as_f64() {
            Some(0.0) => return Some(false),
            Some(1.0) => return Some(true),
            _ => (
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            ),
        },
        _ => ("bool_type", "Input should be a valid boolean"),
    };
    errors.push(issue(json!(["body", "is_active"]), kind, message));
    None
}

fn choice(
    fields: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
    alternatives: &str,
    errors: &mut Vec<Value>,
) -> Option<String> {
    let raw = fields.get(key)?;
    if raw.is_null() {
        return None;
    }
    if let Some(raw) = raw.as_str().filter(|value| allowed.contains(value)) {
        return Some(raw.to_owned());
    }
    errors.push(issue(
        json!(["body", key]),
        "literal_error",
        format!("Input should be {alternatives}"),
    ));
    None
}

async fn localized(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, Error> {
    Ok(detail(status, caller.message(db, key).await?))
}

fn detail(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"detail": message.into()}))).into_response()
}

fn database_error(error: &Error) -> Response {
    let code = error.as_database_error().and_then(|error| error.code());
    eprintln!(
        "Native administrative account transaction failed (SQLSTATE: {})",
        code.as_deref().unwrap_or("unknown")
    );
    internal_error()
}
