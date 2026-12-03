//! Existing administration reads, distinct from profile or SMTP operations.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_database::{Error, PgConnection, PgPool};
use galaris_i18n::render_prompt;
use galaris_params::ParameterEncryption;
use galaris_user::admin_directory::{self, Page, Sort};
use serde_json::{Value, json};

use crate::{
    application_route::{
        ApplicationReads, AuthorizedRead, query_fields, reject_method, secure_routes,
    },
    browser_login::{issue, validation_error},
};

const LIST: &[&str] = &["READ_USER", "CREATE_USER", "UPDATE_USER", "DELETE_USER"];
const DETAIL: &[&str] = &["READ_USER", "UPDATE_USER", "DELETE_USER"];
const ASSIGNMENTS: &[&str] = &["READ_ASSIGNMENT", "MANAGE_ASSIGNMENT"];
const TEAMS: &[&str] = &["TEAM_ACCESS"];
const INT_ERROR: &str = "Input should be a valid integer, unable to parse string as an integer";

pub(crate) fn router(reader: PgPool, encryption: Option<Arc<ParameterEncryption>>) -> Router {
    let routes = Router::new()
        .route(
            "/api/auth/users",
            get(list).head(reject_method).fallback(reject_method),
        )
        .route(
            "/api/auth/users/{user_id}",
            get(detail).head(reject_method).fallback(reject_method),
        )
        .with_state(ApplicationReads::with_encryption(reader, encryption));
    secure_routes(routes)
}

async fn list(State(api): State<ApplicationReads>, headers: HeaderMap, uri: Uri) -> Response {
    api.authorized_response(&headers, LIST, move |connection, caller| {
        Box::pin(async move {
            let (page, include_access) = match parse_page(query_fields(uri.query())) {
                Ok(page) => page,
                Err(errors) => return Ok(validation_error(errors)),
            };
            let roles = has_any(&caller, ASSIGNMENTS);
            let teams = has_any(&caller, TEAMS);
            if page.role_id.is_some() && !roles {
                return forbidden(connection, &caller, ASSIGNMENTS).await;
            }
            if page.team_id.is_some() && !teams {
                return forbidden(connection, &caller, TEAMS).await;
            }
            let (total, entries) = admin_directory::list(
                connection,
                page,
                include_access && roles,
                include_access && teams,
            )
            .await?;
            Ok(([("X-Total-Count", total.to_string())], Json(entries)).into_response())
        })
    })
    .await
}

async fn detail(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Response {
    api.authorized_response(&headers, DETAIL, move |connection, caller| {
        Box::pin(async move {
            let Some(id) = integer(&raw) else {
                return Ok(validation_error(vec![input_error(
                    "path",
                    "user_id",
                    "int_parsing",
                    INT_ERROR,
                    &raw,
                )]));
            };
            if let Ok(id) = i32::try_from(id)
                && let Some(account) = admin_directory::detail(connection, id).await?
            {
                return Ok(Json(account).into_response());
            }
            let message = caller
                .message(connection, "user_api.errors.user_not_found")
                .await?;
            Ok((StatusCode::NOT_FOUND, Json(json!({"detail": message}))).into_response())
        })
    })
    .await
}

fn has_any(caller: &AuthorizedRead, required: &[&str]) -> bool {
    required.iter().any(|code| {
        caller
            .codes
            .iter()
            .any(|available| available.as_str() == *code)
    })
}

async fn forbidden(
    connection: &mut PgConnection,
    caller: &AuthorizedRead,
    required: &[&str],
) -> Result<Response, Error> {
    let template = caller
        .message(connection, "authorize_api.errors.missing_privilege")
        .await?;
    let required = format!(
        "[{}]",
        required
            .iter()
            .map(|code| format!("'{code}'"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let message = render_prompt(template, &[], &[("privileges", Some(&required))]);
    Ok((StatusCode::FORBIDDEN, Json(json!({"detail": message}))).into_response())
}

struct Query {
    fields: BTreeMap<String, String>,
    errors: Vec<Value>,
}

fn parse_page(fields: BTreeMap<String, String>) -> Result<(Page, bool), Vec<Value>> {
    let mut query = Query {
        fields,
        errors: Vec::new(),
    };
    let skip = query
        .number(
            "skip",
            0,
            "greater_than_equal",
            "Input should be greater than or equal to 0",
            None,
        )
        .unwrap_or(0);
    let limit = query
        .number(
            "limit",
            1,
            "greater_than_equal",
            "Input should be greater than or equal to 1",
            Some(500),
        )
        .unwrap_or(50);
    let search = query.fields.remove("search");
    if let Some(raw) = &search
        && raw.chars().count() > 200
    {
        query.errors.push(input_error(
            "query",
            "search",
            "string_too_long",
            "String should have at most 200 characters",
            raw,
        ));
    }
    let sort = match query.fields.get("sort_by").map(String::as_str) {
        None | Some("id") => Sort::Id,
        Some("email") => Sort::Email,
        Some("display_name") => Sort::DisplayName,
        Some("is_active") => Sort::Active,
        Some("created_at") => Sort::Created,
        Some(raw) => {
            query.errors.push(input_error(
                "query",
                "sort_by",
                "literal_error",
                "Input should be 'id', 'email', 'display_name', 'is_active' or 'created_at'",
                raw,
            ));
            Sort::Id
        }
    };
    let descending = query.boolean("descending").unwrap_or(false);
    let include_access = query.boolean("include_access").unwrap_or(false);
    let role_id = query.number(
        "role_id",
        1,
        "greater_than",
        "Input should be greater than 0",
        None,
    );
    let team_id = query.number(
        "team_id",
        1,
        "greater_than",
        "Input should be greater than 0",
        None,
    );
    let active = query.boolean("is_active");
    if !query.errors.is_empty() {
        return Err(query.errors);
    }
    Ok((
        Page {
            skip,
            limit,
            search,
            sort,
            descending,
            role_id,
            team_id,
            active,
        },
        include_access,
    ))
}

impl Query {
    fn number(
        &mut self,
        field: &str,
        min: i64,
        lower_code: &str,
        lower_message: &str,
        max: Option<i64>,
    ) -> Option<i64> {
        let raw = self.fields.get(field)?;
        let (kind, message) = match integer(raw) {
            None => ("int_parsing", INT_ERROR.to_owned()),
            Some(value) if value < min => (lower_code, lower_message.to_owned()),
            Some(value) => {
                if let Some(max) = max
                    && value > max
                {
                    (
                        "less_than_equal",
                        format!("Input should be less than or equal to {max}"),
                    )
                } else {
                    return Some(value);
                }
            }
        };
        self.errors
            .push(input_error("query", field, kind, &message, raw));
        None
    }

    fn boolean(&mut self, field: &str) -> Option<bool> {
        let raw = self.fields.get(field)?;
        match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
            _ => {
                self.errors.push(input_error(
                    "query",
                    field,
                    "bool_parsing",
                    "Input should be a valid boolean, unable to interpret input",
                    raw,
                ));
                None
            }
        }
    }
}

pub(crate) fn input_error(source: &str, field: &str, kind: &str, message: &str, raw: &str) -> Value {
    let message = if raw.is_empty() {
        message.to_owned()
    } else {
        message.replace(raw, "<redacted>")
    };
    issue(json!([source, field]), kind, message)
}

pub(crate) fn integer(raw: &str) -> Option<i64> {
    let value = raw.trim();
    let value = match value.split_once('.') {
        Some((integer, decimal))
            if !decimal.is_empty() && decimal.bytes().all(|byte| byte == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => value,
    };
    let bytes = value.as_bytes();
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'_'
            && (index == 0
                || !bytes[index - 1].is_ascii_digit()
                || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
    }) {
        return None;
    }
    // Pydantic accepts values larger than PostgreSQL's ID and OFFSET types.
    // They cannot match any row, and still fail a bounded limit if oversized.
    let normalized = value.replace('_', "");
    match normalized.parse::<i64>() {
        Ok(number) => Some(number),
        Err(error) => match error.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i64::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}
