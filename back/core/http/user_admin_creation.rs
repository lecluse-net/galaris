//! Password-based account provisioning from the browser's User administration.

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::{assignment_storage, role_privileges::lock_effective_privilege};
use galaris_database::{Error, PgConnection, PgPool, Settings, query};
use galaris_i18n::render_prompt;
use galaris_user::{
    access::{AccessIdentity, AccessMethod, lock_bound_credential},
    admin_account::{SettingError, SettingsWriter},
    admin_creation::{self, Create, InitialTeams, Operations, Rejection, TeamError},
    profile::{PreparePasswordError, PreparedPassword, prepare_password},
    registration::{RegistrationProjection, validate_password},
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

const CREATE: &str = "CREATE_USER";
const WEB: &str = "user_api.errors.web_session_required";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    teams: InitialTeams,
    project_activation: RegistrationProjection,
    write_settings: SettingsWriter,
    observer: Option<RegistrationObserver>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    teams: InitialTeams,
    project_activation: RegistrationProjection,
    write_settings: SettingsWriter,
    observer: Option<RegistrationObserver>,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/auth/users", post(create))
            .with_state(Context {
                api,
                writer,
                database,
                teams,
                project_activation,
                write_settings,
                observer,
            }),
    )
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    let headers = req.headers().clone();
    let initial = match preflight(&context, &headers).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let Input { draft, password } = match request_json(req).await.and_then(parse) {
        Ok(input) => input,
        Err(denial) => return denial,
    };
    let required = privileges(&draft);
    {
        let Ok(mut db) = context.api.pool().acquire().await else {
            return internal_error();
        };
        match check_privileges(&mut db, &initial, &draft, &required).await {
            Ok(Some(denial)) => return denial,
            Ok(None) => {}
            Err(_) => return internal_error(),
        }
    }
    let Some(password) = password else {
        // The relay transport is not yet a native operation. Allocate no
        // account, invite token, memberships or outbox rows on this branch.
        return detail(
            StatusCode::NOT_IMPLEMENTED,
            "Invitation delivery is not available on the native account creation route",
        );
    };
    let password = match prepare_password(password).await {
        Ok(password) => password,
        Err(PreparePasswordError::Invalid(problem)) => {
            return validation_error(vec![password_issue(problem)]);
        }
        Err(PreparePasswordError::Worker) => return internal_error(),
    };
    create_locked(
        &context,
        &headers,
        initial.identity,
        &draft,
        &password,
        &required,
    )
    .await
    .unwrap_or_else(|_| internal_error())
}

async fn preflight(context: &Context, headers: &HeaderMap) -> Result<AuthorizedRead, Response> {
    let mut db = context
        .api
        .pool()
        .acquire()
        .await
        .map_err(|_| internal_error())?;
    let caller = context
        .api
        .authorize_context_on(&mut db, headers, &["user"])
        .await?;
    if !matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
        return Err(localized(&mut db, &caller, StatusCode::FORBIDDEN, WEB)
            .await
            .unwrap_or_else(|_| internal_error()));
    }
    context
        .api
        .authorize_context_on(&mut db, headers, &[CREATE])
        .await
}

fn privileges(draft: &Create) -> Vec<&'static str> {
    let mut required = vec![CREATE];
    if !draft.settings.is_empty() {
        required.push("UPDATE_USER");
    }
    if !draft.roles.is_empty() {
        required.push("MANAGE_ASSIGNMENT");
    }
    if !draft.teams.is_empty() {
        required.extend(["TEAM_ACCESS", "TEAM_MEMBERS_EDIT"]);
    }
    if !draft.managed_teams.is_empty() {
        required.push("TEAM_EDIT");
    }
    required
}

async fn check_privileges(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    draft: &Create,
    required: &[&str],
) -> Result<Option<Response>, Error> {
    if !draft.teams.is_empty()
        && !matches!(
            caller.identity.method,
            AccessMethod::BrowserJwt {
                session_family: Some(_)
            }
        )
    {
        return Ok(Some(
            localized(db, caller, StatusCode::FORBIDDEN, WEB).await?,
        ));
    }
    for &privilege in required {
        if !caller.codes.iter().any(|code| code == privilege) {
            return Ok(Some(missing(db, caller, privilege).await?));
        }
    }
    Ok(None)
}

async fn create_locked(
    context: &Context,
    headers: &HeaderMap,
    initial: AccessIdentity,
    draft: &Create,
    password: &PreparedPassword,
    required: &[&str],
) -> Result<Response, Error> {
    let mut tx = context.writer.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    assignment_storage::lock_administrator_change(&mut tx).await?;
    admin_creation::lock_sharing(&mut tx, draft).await?;
    let bound = lock_bound_credential(&mut tx, initial.user_id, initial.bound_credential()).await?;
    let mut unheld = None;
    if bound {
        for &privilege in required {
            if !lock_effective_privilege(&mut tx, initial.user_id, initial.role_id, privilege)
                .await?
            {
                unheld = Some(privilege);
                break;
            }
        }
    }
    let caller = match context
        .api
        .authorize_context_on(&mut tx, headers, &[CREATE])
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return Ok(denial),
    };
    if !bound || caller.identity != initial {
        let message = caller
            .message(&mut tx, "authorize_api.errors.not_authenticated")
            .await?;
        return Ok((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":message})),
        )
            .into_response());
    }
    if let Some(denial) = check_privileges(&mut tx, &caller, draft, required).await? {
        return Ok(denial);
    }
    if let Some(privilege) = unheld {
        return missing(&mut tx, &caller, privilege).await;
    }
    let operations = Operations {
        roles: |tx, actor, user, roles, default| {
            Box::pin(assignment_storage::create_initial_roles(
                tx, actor, user, roles, default,
            ))
        },
        teams: context.teams,
        project_activation: context.project_activation,
        write_settings: context.write_settings,
    };
    let account = match admin_creation::apply(
        &mut tx,
        &context.database,
        initial.user_id,
        draft,
        password,
        &operations,
    )
    .await
    {
        Ok(account) => account,
        Err(Rejection::EmailRegistered) => {
            let template = caller
                .message(&mut tx, "user_api.errors.email_registered")
                .await?;
            let message = render_prompt(template, &[], &[("email", Some(draft.email.as_str()))]);
            return Ok(detail(StatusCode::BAD_REQUEST, message));
        }
        Err(Rejection::MissingRole) => {
            return localized(
                &mut tx,
                &caller,
                StatusCode::NOT_FOUND,
                "authorize_api.errors.role_not_found",
            )
            .await;
        }
        Err(Rejection::Team(TeamError::Missing)) => {
            return Ok(detail(StatusCode::NOT_FOUND, "Team not found"));
        }
        Err(Rejection::Team(TeamError::InvalidManager)) => {
            return Ok(detail(
                StatusCode::BAD_REQUEST,
                "The team manager must be an active or invited human member of this team",
            ));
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
            return localized(&mut tx, &caller, StatusCode::BAD_REQUEST, key).await;
        }
        Err(
            Rejection::Database(error)
            | Rejection::Setting(SettingError::Database(error))
            | Rejection::Team(TeamError::Database(error)),
        ) => return Err(error),
    };
    if !draft.teams.is_empty() {
        query(
            "SELECT pg_catalog.pg_notify('galaris_document_update',''),
                      pg_catalog.pg_notify('galaris_memory_invalidation','')",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if let Some(observer) = context.observer {
        match context.writer.acquire().await {
            Ok(mut connection) => {
                if observer(&mut connection, account.id).await.is_err() {
                    eprintln!("Native administrative account creation observer failed");
                }
            }
            Err(_) => {
                eprintln!("Native administrative account creation observer could not connect")
            }
        }
    }
    Ok((StatusCode::CREATED, Json(account)).into_response())
}

async fn localized(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
) -> Result<Response, Error> {
    Ok(detail(status, caller.message(db, key).await?))
}

async fn missing(
    db: &mut PgConnection,
    caller: &AuthorizedRead,
    privilege: &str,
) -> Result<Response, Error> {
    let template = caller
        .message(db, "authorize_api.errors.missing_privilege")
        .await?;
    let name = format!("['{privilege}']");
    Ok(detail(
        StatusCode::FORBIDDEN,
        render_prompt(template, &[], &[("privileges", Some(&name))]),
    ))
}

fn detail(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"detail": message.into()}))).into_response()
}

struct Input {
    draft: Create,
    password: Option<String>,
}

fn parse(raw: Value) -> Result<Input, Response> {
    let fields = request_object(&raw).map_err(validation_error)?;
    let mut errors = Vec::new();
    let email = value(fields, "email", false, true, &mut errors).and_then(|email| {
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
    let language = match fields.get("language") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if ["en", "fr", "zh"].contains(&raw.as_str()) => Some(raw.clone()),
        _ => {
            errors.push(issue(
                json!(["body", "language"]),
                "literal_error",
                "Input should be 'en', 'fr' or 'zh'",
            ));
            None
        }
    };
    let password = value(fields, "password", false, false, &mut errors).map(str::to_owned);
    if let Some(password) = password.as_deref()
        && let Err(problem) = validate_password(password)
    {
        errors.push(password_issue(problem));
    }
    let active = boolean(fields, "is_active", true, &mut errors);
    let invite = boolean(fields, "invite", false, &mut errors);
    let roles = id_list(fields, "role_ids", &mut errors);
    let default_role = fields
        .get("default_role_id")
        .filter(|value| !value.is_null())
        .and_then(|value| positive_id(value, json!(["body", "default_role_id"]), &mut errors));
    let teams = id_list(fields, "team_ids", &mut errors);
    let managed_teams = id_list(fields, "managed_team_ids", &mut errors);
    let settings = settings(fields, &mut errors);
    if errors.is_empty() {
        let issue_text = if invite == password.is_some() {
            Some("Provide either a password or an invitation")
        } else if default_role.is_some_and(|id| !roles.contains(&id)) {
            Some("The default role must be one of the assigned roles")
        } else if managed_teams.iter().any(|id| !teams.contains(id)) {
            Some("Managed teams must be among the assigned teams")
        } else {
            None
        };
        if let Some(message) = issue_text {
            errors.push(issue(
                json!(["body"]),
                "value_error",
                format!("Value error, {message}"),
            ));
        }
    }
    if let (true, Some(email)) = (errors.is_empty(), email) {
        Ok(Input {
            draft: Create {
                email,
                display_name,
                language,
                active,
                roles,
                default_role,
                teams,
                managed_teams,
                settings,
            },
            password,
        })
    } else {
        Err(validation_error(errors))
    }
}

fn boolean(fields: &Map<String, Value>, key: &str, default: bool, errors: &mut Vec<Value>) -> bool {
    let Some(raw) = fields.get(key) else {
        return default;
    };
    let result = match raw {
        Value::Bool(flag) => Some(*flag),
        Value::String(raw) => galaris_params::mutation::parse_bool(raw),
        Value::Number(raw) if raw.as_f64() == Some(1.0) => Some(true),
        Value::Number(raw) if raw.as_f64() == Some(0.0) => Some(false),
        _ => None,
    };
    result.unwrap_or_else(|| {
        let (kind, message) = if raw.is_string() || raw.is_number() {
            (
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            )
        } else {
            ("bool_type", "Input should be a valid boolean")
        };
        errors.push(issue(json!(["body", key]), kind, message));
        default
    })
}

fn id_list(fields: &Map<String, Value>, key: &str, errors: &mut Vec<Value>) -> Vec<i64> {
    let Some(value) = fields.get(key) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        errors.push(issue(
            json!(["body", key]),
            "list_type",
            "Input should be a valid list",
        ));
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| positive_id(item, json!(["body", key, index]), errors))
        .collect()
}

fn positive_id(value: &Value, loc: Value, errors: &mut Vec<Value>) -> Option<i64> {
    let parsed = match value {
        Value::Number(number) => integer(&number.to_string()),
        Value::String(raw) => integer(raw),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    };
    match parsed {
        Some(number) if number > 0 => Some(number),
        Some(_) => {
            errors.push(issue(loc, "greater_than", "Input should be greater than 0"));
            None
        }
        None => {
            errors.push(issue(loc, "int_type", "Input should be a valid integer"));
            None
        }
    }
}

fn settings(
    fields: &Map<String, Value>,
    errors: &mut Vec<Value>,
) -> Vec<(String, Map<String, Value>)> {
    let Some(settings) = fields.get("settings") else {
        return Vec::new();
    };
    let Some(settings) = settings.as_object() else {
        errors.push(issue(
            json!(["body", "settings"]),
            "dict_type",
            "Input should be a valid dictionary",
        ));
        return Vec::new();
    };
    settings
        .iter()
        .filter_map(|(name, section)| {
            if let Some(fields) = section.as_object() {
                Some((name.clone(), fields.clone()))
            } else {
                errors.push(issue(
                    json!(["body", "settings", name]),
                    "dict_type",
                    "Input should be a valid dictionary",
                ));
                None
            }
        })
        .collect()
}
