//! Team writes use the browser's real role and commit their ACL projection.

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{post, put},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, Settings, query};
use galaris_http::{ApplicationReads, AuthorizedRead, secure_routes};
use galaris_team::write::{self, Fields, ProjectAccess, Rejection};
use galaris_user::access::{AccessIdentity, AccessMethod, lock_bound_credential};
use serde_json::{Map, Value, json};

const EDIT: &[&str] = &["TEAM_EDIT"];
const MEMBERS: &[&str] = &["TEAM_MEMBERS_EDIT"];
const ACCESS: &str = "TEAM_ACCESS";
const INPUT_LIMIT: usize = 64 * 1024;
const ASSERTION: &str = "authorize_api.errors.assertion_denied";
const SESSION: &str = "user_api.errors.web_session_required";
const INTEGER: &str = "Input should be a valid integer, unable to parse string as an integer";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    database: Settings,
    projection: ProjectAccess,
}

pub fn router(
    reader: PgPool,
    writer: PgPool,
    database: Settings,
    projection: ProjectAccess,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/teams", post(create))
            .route("/api/teams/{team_id}", put(update).delete(archive))
            .route("/api/teams/{team_id}/manager", put(assign))
            .route("/api/teams/{team_id}/position", put(move_team))
            .route("/api/teams/{team_id}/humans/{user_id}", put(membership))
            .with_state(Context {
                api: ApplicationReads::new(reader),
                writer,
                database,
                projection,
            }),
    )
}

enum Route {
    Create,
    Update(String),
    Assign(String),
    Member(String, String),
    Move(String),
    Archive(String),
}

impl Route {
    fn privileges(&self) -> &'static [&'static str] {
        if matches!(self, Self::Member(..)) {
            MEMBERS
        } else {
            EDIT
        }
    }

    fn parse(self, body: Value) -> Result<Mutation, Vec<Value>> {
        if let Self::Archive(ref raw) = self {
            let mut errors = Vec::new();
            return path(raw, "team_id", &mut errors)
                .map(Mutation::Archive)
                .ok_or(errors);
        }
        let Some(body) = body.as_object() else {
            return Err(vec![issue(
                "body",
                None,
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
                None,
            )]);
        };
        let mut errors = Vec::new();
        let team_id = match &self {
            Self::Create => None,
            Self::Update(id)
            | Self::Assign(id)
            | Self::Member(id, _)
            | Self::Move(id)
            | Self::Archive(id) => path(id, "team_id", &mut errors),
        };
        let mutation = match self {
            Self::Create | Self::Update(_) => {
                let create = matches!(self, Self::Create);
                let fields = fields(body, &mut errors);
                let manager = if let Some(raw) = body.get("manager_user_id") {
                    if raw.is_null() && !create {
                        Some(None)
                    } else {
                        Some(positive(raw, "manager_user_id", &mut errors))
                    }
                } else {
                    if create {
                        errors.push(issue(
                            "body",
                            Some("manager_user_id"),
                            "missing",
                            "Field required",
                            None,
                        ));
                    }
                    None
                };
                if create {
                    Mutation::Create(fields, manager.flatten().unwrap_or_default())
                } else {
                    Mutation::Update(team_id.unwrap_or_default(), fields, manager)
                }
            }
            Self::Assign(_) => {
                let manager = required(body, "user_id", &mut errors)
                    .and_then(|raw| positive(raw, "user_id", &mut errors));
                Mutation::Assign(team_id.unwrap_or_default(), manager.unwrap_or_default())
            }
            Self::Move(_) => {
                let target = required(body, "target_team_id", &mut errors)
                    .and_then(|raw| positive(raw, "target_team_id", &mut errors));
                let after = body
                    .get("after")
                    .and_then(|raw| boolean_field(raw, "after", &mut errors));
                Mutation::Move(
                    team_id.unwrap_or_default(),
                    target.unwrap_or_default(),
                    after.unwrap_or(false),
                )
            }
            Self::Member(_, raw_user) => {
                let user = path(&raw_user, "user_id", &mut errors);
                let present = required(body, "present", &mut errors)
                    .and_then(|raw| boolean_field(raw, "present", &mut errors));
                Mutation::Member(
                    team_id.unwrap_or_default(),
                    user.unwrap_or_default(),
                    present.unwrap_or_default(),
                )
            }
            Self::Archive(_) => unreachable!("archive has no request body"),
        };
        if errors.is_empty() {
            Ok(mutation)
        } else {
            Err(errors)
        }
    }
}

enum Mutation {
    Create(Fields, i64),
    Update(i64, Fields, Option<Option<i64>>),
    Assign(i64, i64),
    Member(i64, i64, bool),
    Move(i64, i64, bool),
    Archive(i64),
}

impl Mutation {
    fn requires_active_web_session(&self) -> bool {
        matches!(
            self,
            Self::Create(..) | Self::Update(_, _, Some(_)) | Self::Assign(..) | Self::Member(..)
        )
    }

    fn invalidates(&self) -> bool {
        matches!(self, Self::Create(..) | Self::Member(..) | Self::Archive(_))
    }
}

async fn create(State(context): State<Context>, req: Request) -> Response {
    mutate(context, Route::Create, req).await
}

async fn update(
    State(context): State<Context>,
    Path(team): Path<String>,
    req: Request,
) -> Response {
    mutate(context, Route::Update(team), req).await
}

async fn assign(
    State(context): State<Context>,
    Path(team): Path<String>,
    req: Request,
) -> Response {
    mutate(context, Route::Assign(team), req).await
}

async fn membership(
    State(context): State<Context>,
    Path((team, user)): Path<(String, String)>,
    req: Request,
) -> Response {
    mutate(context, Route::Member(team, user), req).await
}

async fn move_team(
    State(context): State<Context>,
    Path(team): Path<String>,
    req: Request,
) -> Response {
    mutate(context, Route::Move(team), req).await
}

async fn archive(
    State(context): State<Context>,
    Path(team): Path<String>,
    req: Request,
) -> Response {
    mutate(context, Route::Archive(team), req).await
}

async fn mutate(context: Context, route: Route, req: Request) -> Response {
    let privileges = route.privileges();
    let preflight = context
        .api
        .authorized_response(req.headers(), privileges, |db, caller| {
            Box::pin(async move {
                if caller.codes.iter().any(|code| code == ACCESS) {
                    Ok(StatusCode::NO_CONTENT.into_response())
                } else {
                    Ok((
                        StatusCode::FORBIDDEN,
                        Json(json!({"detail": caller.message(db, ASSERTION).await?})),
                    )
                        .into_response())
                }
            })
        })
        .await;
    if preflight.status() != StatusCode::NO_CONTENT {
        return preflight;
    }
    let (parts, body) = req.into_parts();
    let value = if matches!(&route, Route::Archive(_)) {
        Value::Null
    } else {
        let bytes = match to_bytes(body, INPUT_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => return detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"),
        };
        match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(_) => {
                return invalid(vec![issue(
                    "body",
                    None,
                    "json_invalid",
                    "Invalid JSON request body",
                    None,
                )]);
            }
        }
    };
    let mutation = match route.parse(value) {
        Ok(mutation) => mutation,
        Err(errors) => return invalid(errors),
    };
    let headers = parts.headers;
    let Ok(mut tx) = context.writer.begin().await else {
        return internal();
    };
    let needs_session = mutation.requires_active_web_session();
    if (needs_session || matches!(mutation, Mutation::Archive(_)))
        && write::lock_sharing(&mut tx).await.is_err()
    {
        return internal();
    }
    let identity = match context
        .api
        .authorize_on(&mut tx, &headers, privileges)
        .await
    {
        Ok(identity) => identity,
        Err(denial) => return denial,
    };
    if needs_session
        && !matches!(
            &identity.method,
            AccessMethod::BrowserJwt {
                session_family: Some(_)
            }
        )
    {
        return localized(&mut tx, identity, SESSION, StatusCode::FORBIDDEN).await;
    }
    let actor = identity.user_id;
    let role = identity.role_id;
    match lock_bound_credential(&mut tx, actor, identity.bound_credential()).await {
        Ok(true) => {}
        Ok(false) => {
            return revoked(
                &context.api,
                &mut tx,
                &headers,
                privileges,
                StatusCode::UNAUTHORIZED,
            )
            .await;
        }
        Err(_) => return internal(),
    }
    match lock_effective_privilege(&mut tx, actor, role, privileges[0]).await {
        Ok(true) => {}
        Ok(false) => {
            return revoked(
                &context.api,
                &mut tx,
                &headers,
                privileges,
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        Err(_) => return internal(),
    }
    match lock_effective_privilege(&mut tx, actor, role, ACCESS).await {
        Ok(true) => {}
        Ok(false) => {
            return localized(&mut tx, identity, ASSERTION, StatusCode::FORBIDDEN).await;
        }
        Err(_) => return internal(),
    }
    let send_invalidation = mutation.invalidates();
    let creating = matches!(mutation, Mutation::Create(..));
    let result = match mutation {
        Mutation::Create(fields, manager) => write::create(
            &mut tx,
            &context.database,
            actor,
            fields,
            manager,
            context.projection,
        )
        .await
        .map(|row| (StatusCode::CREATED, Json(row)).into_response()),
        Mutation::Update(id, fields, manager) => write::update(&mut tx, actor, id, fields, manager)
            .await
            .map(|row| Json(row).into_response()),
        Mutation::Assign(id, manager) => write::assign_manager(&mut tx, actor, id, manager)
            .await
            .map(|()| StatusCode::NO_CONTENT.into_response()),
        Mutation::Member(id, user, present) => write::set_membership(
            &mut tx,
            &context.database,
            actor,
            id,
            user,
            present,
            context.projection,
        )
        .await
        .map(|()| StatusCode::NO_CONTENT.into_response()),
        Mutation::Move(id, target, after) => write::move_team(&mut tx, actor, id, target, after)
            .await
            .map(|()| StatusCode::NO_CONTENT.into_response()),
        Mutation::Archive(id) => {
            write::archive(&mut tx, &context.database, actor, id, context.projection)
                .await
                .map(|()| StatusCode::NO_CONTENT.into_response())
        }
    };
    let response = match result {
        Ok(response) => response,
        Err(error) => return rejection(error, creating, &context.database),
    };
    // NOTIFY is delivered only after this transaction commits. These signals
    // carry no identity or resource: recipients re-read current permissions.
    if send_invalidation
        && query(
            "SELECT pg_catalog.pg_notify('galaris_document_update',''),
                pg_catalog.pg_notify('galaris_memory_invalidation','')",
        )
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return internal();
    }
    match tx.commit().await {
        Ok(()) => response,
        Err(_) => internal(),
    }
}

async fn revoked(
    api: &ApplicationReads,
    db: &mut PgConnection,
    headers: &HeaderMap,
    privileges: &[&str],
    status: StatusCode,
) -> Response {
    match api.authorize_on(db, headers, privileges).await {
        Err(response) => response,
        Ok(identity) => {
            let key = if status == StatusCode::UNAUTHORIZED {
                "authorize_api.errors.not_authenticated"
            } else {
                ASSERTION
            };
            localized(db, identity, key, status).await
        }
    }
}

async fn localized(
    db: &mut PgConnection,
    identity: AccessIdentity,
    key: &'static str,
    status: StatusCode,
) -> Response {
    match (AuthorizedRead {
        identity,
        codes: Vec::new(),
    })
    .message(db, key)
    .await
    {
        Ok(message) => detail(status, message),
        Err(_) => internal(),
    }
}

fn rejection(error: Rejection, creating: bool, database: &Settings) -> Response {
    let (status, message) = match error {
        Rejection::MissingTeam => (StatusCode::NOT_FOUND, "Team not found"),
        Rejection::MissingUser if creating => (StatusCode::UNPROCESSABLE_ENTITY, "User not found"),
        Rejection::MissingUser => (StatusCode::NOT_FOUND, "User not found"),
        Rejection::MissingManager => (StatusCode::UNPROCESSABLE_ENTITY, "Choose a team manager"),
        Rejection::InvalidManager => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "The team manager must be an active or invited human member of this team",
        ),
        Rejection::ManagerMustRemainMember => (
            StatusCode::CONFLICT,
            "Choose another team manager before removing this member",
        ),
        Rejection::EmptyName => (StatusCode::UNPROCESSABLE_ENTITY, "Team name is required"),
        Rejection::Database(error) => {
            let code = error.as_database_error().and_then(|error| error.code());
            eprintln!(
                "Native Team mutation database error ({})",
                code.as_deref().unwrap_or("unknown")
            );
            return internal();
        }
        Rejection::Projection(error) => {
            eprintln!(
                "Native Team membership projection failed: {}",
                database.scrub_secrets(&error)
            );
            return internal();
        }
    };
    detail(status, message)
}

fn fields(body: &Map<String, Value>, errors: &mut Vec<Value>) -> Fields {
    let name = required(body, "name", errors)
        .and_then(|raw| string(raw, "name", 255, true, errors))
        .unwrap_or_default();
    let description = body
        .get("description")
        .and_then(|raw| string(raw, "description", 4000, false, errors))
        .unwrap_or_default();
    let order = body.get("order").and_then(|raw| {
        let value = integer_value(raw).and_then(|value| i32::try_from(value).ok());
        if value.is_none() {
            integer_issue(raw, "order", errors);
        }
        value
    });
    Fields {
        name,
        description,
        order,
    }
}

fn required<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    errors: &mut Vec<Value>,
) -> Option<&'a Value> {
    let value = body.get(field);
    if value.is_none() {
        errors.push(issue(
            "body",
            Some(field),
            "missing",
            "Field required",
            None,
        ));
    }
    value
}

fn string(
    raw: &Value,
    field: &str,
    limit: usize,
    nonempty: bool,
    errors: &mut Vec<Value>,
) -> Option<String> {
    let value = raw.as_str();
    let (kind, message) = match value {
        None => ("string_type", "Input should be a valid string".to_owned()),
        Some(value) if nonempty && value.is_empty() => (
            "string_too_short",
            "String should have at least 1 character".to_owned(),
        ),
        Some(value) if value.chars().count() > limit => (
            "string_too_long",
            format!("String should have at most {limit} characters"),
        ),
        Some(value) => return Some(value.to_owned()),
    };
    errors.push(issue("body", Some(field), kind, &message, value));
    None
}

fn positive(raw: &Value, field: &str, errors: &mut Vec<Value>) -> Option<i64> {
    match integer_value(raw) {
        Some(value) if value > 0 => Some(value),
        Some(_) => {
            errors.push(issue(
                "body",
                Some(field),
                "greater_than",
                "Input should be greater than 0",
                raw.as_str(),
            ));
            None
        }
        None => {
            integer_issue(raw, field, errors);
            None
        }
    }
}

fn integer_issue(raw: &Value, field: &str, errors: &mut Vec<Value>) {
    let (kind, message) = if raw.is_string() {
        ("int_parsing", INTEGER)
    } else if raw.is_f64() && raw.as_f64().is_some_and(|number| number.fract() != 0.0) {
        (
            "int_from_float",
            "Input should be a valid integer, got a number with a fractional part",
        )
    } else {
        ("int_type", "Input should be a valid integer")
    };
    errors.push(issue("body", Some(field), kind, message, raw.as_str()));
}

fn integer_value(raw: &Value) -> Option<i64> {
    raw.as_str()
        .and_then(super::team_read_http::integer)
        .or_else(|| raw.as_i64())
        .or_else(|| {
            raw.as_u64()
                .map(|value| i64::try_from(value).unwrap_or(i64::MAX))
        })
        .or_else(|| raw.as_bool().map(i64::from))
        .or_else(|| {
            raw.as_f64()
                .filter(|value| value.fract() == 0.0)
                .map(|value| value as i64)
        })
}

fn path(raw: &str, field: &str, errors: &mut Vec<Value>) -> Option<i64> {
    let parsed = super::team_read_http::integer(raw);
    if parsed.is_none() {
        errors.push(issue(
            "path",
            Some(field),
            "int_parsing",
            INTEGER,
            Some(raw),
        ));
    }
    parsed
}

fn boolean_field(raw: &Value, field: &str, errors: &mut Vec<Value>) -> Option<bool> {
    let value = boolean(raw);
    if value.is_none() {
        let (kind, message) = if raw.is_null() || !raw.is_string() && !raw.is_number() {
            ("bool_type", "Input should be a valid boolean")
        } else {
            (
                "bool_parsing",
                "Input should be a valid boolean, unable to interpret input",
            )
        };
        errors.push(issue("body", Some(field), kind, message, raw.as_str()));
    }
    value
}

fn boolean(raw: &Value) -> Option<bool> {
    raw.as_bool().or_else(|| match raw.as_str() {
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
            _ => None,
        },
        None => match raw.as_f64() {
            Some(1.0) => Some(true),
            Some(0.0) => Some(false),
            _ => None,
        },
    })
}

fn issue(source: &str, field: Option<&str>, kind: &str, message: &str, raw: Option<&str>) -> Value {
    let location = field.map_or_else(|| json!([source]), |field| json!([source, field]));
    let message = raw.filter(|raw| !raw.is_empty()).map_or_else(
        || message.to_owned(),
        |raw| message.replace(raw, "<redacted>"),
    );
    json!({"loc": location, "type": kind, "msg": message})
}

fn invalid(issues: Vec<Value>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail": issues})),
    )
        .into_response()
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail": message}))).into_response()
}

fn internal() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
