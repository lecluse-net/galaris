//! Renew a browser access JWT in another assigned role, without rotating its cookie.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_authorize::role_privileges::lock_selected_role;
use galaris_database::{PgConnection, PgPool};
use galaris_i18n::t;
use galaris_params::{ParamReadError, ParameterEncryption};
use galaris_user::{
    access::{
        AccessAuthenticator, AccessIdentity, AccessMethod, AccessSurface, IssuedRole,
        lock_bound_credential,
    },
    admin_directory,
};
use serde_json::{Value, json};

use crate::{
    application_route::{ApplicationReads, AuthorizedRead, secure_routes},
    browser_login::{internal_error, issue, request_json, request_object, validation_error},
    browser_sessions::ACCESS_LIFETIME,
    protected_routes::{bearer, instance_language},
    user_directory::integer,
};

const WEB_SESSION: &str = "user_api.errors.web_session_required";
const ROLE_NOT_OWNED: &str = "authorize_api.errors.role_not_owned";

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/authorize/switch-role",
                post(switch).fallback(method_not_allowed),
            )
            .with_state(Context {
                api: ApplicationReads::with_encryption(reader, encryption.clone()),
                writer,
                encryption,
            }),
    )
}

async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(json!({"detail":"Method Not Allowed"})),
    )
        .into_response()
}

async fn switch(State(context): State<Context>, request: Request) -> Response {
    // Like the historical endpoint this is Bearer-only. The refresh cookie is
    // not read, even when supplied. Refresh/logout keep their own Origin gate.
    let preflight = context
        .api
        .authorized_response(request.headers(), &["user"], |db, caller| {
            Box::pin(async move {
                if matches!(caller.identity.method, AccessMethod::BrowserJwt { .. }) {
                    Ok(StatusCode::NO_CONTENT.into_response())
                } else {
                    Ok(forbidden(caller.message(db, WEB_SESSION).await?))
                }
            })
        })
        .await;
    if preflight.status() != StatusCode::NO_CONTENT {
        return preflight;
    }

    let headers = request.headers().clone();
    let body = match request_json(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let role = match request_role(&body) {
        Ok(role) => role,
        Err(errors) => return validation_error(errors),
    };
    issue_for(&context, &headers, role)
        .await
        .unwrap_or_else(|_| internal_error())
}

async fn issue_for(
    context: &Context,
    headers: &HeaderMap,
    role_id: i64,
) -> Result<Response, ParamReadError> {
    let mut tx = context.writer.begin().await?;
    let encryption = context
        .encryption
        .as_ref()
        .ok_or(ParamReadError::InvalidEncryptionKey)?;
    let signing_key = encryption.auth_signing_key(&mut tx).await?;
    let verifier =
        AccessAuthenticator::new(&signing_key).map_err(|_| ParamReadError::InvalidSecret)?;
    let Some(token) = bearer(headers) else {
        return unauthorized(&mut tx).await;
    };
    let Some(identity) = verifier
        .authenticate_bearer(&mut tx, token, AccessSurface::Http)
        .await?
    else {
        return unauthorized(&mut tx).await;
    };
    if !matches!(identity.method, AccessMethod::BrowserJwt { .. }) {
        return denied(&mut tx, identity, WEB_SESSION).await;
    }
    if !lock_bound_credential(&mut tx, identity.user_id, identity.bound_credential()).await? {
        return unauthorized(&mut tx).await;
    }
    let Ok(role_id) = i32::try_from(role_id) else {
        return denied(&mut tx, identity, ROLE_NOT_OWNED).await;
    };
    let role = lock_selected_role(&mut tx, identity.user_id, role_id).await?;
    // Recheck the bearer after locking the account, family and target role:
    // expiry or a committed revocation while waiting must not yield a JWT.
    let Some(identity) = verifier
        .authenticate_bearer(&mut tx, token, AccessSurface::Http)
        .await?
    else {
        return unauthorized(&mut tx).await;
    };
    let Some(role) = role else {
        return denied(&mut tx, identity, ROLE_NOT_OWNED).await;
    };
    let Some(account) = admin_directory::detail(&mut tx, identity.user_id).await? else {
        return unauthorized(&mut tx).await;
    };
    let token = verifier
        .issue_browser_role_switch(
            &identity,
            account.display_name,
            IssuedRole {
                role_id: role.role_id,
                role_code: &role.role_code,
                role_name: role.role_name.as_deref(),
                assignment_id: role.assignment_id,
            },
            ACCESS_LIFETIME,
        )
        .map_err(|_| ParamReadError::InvalidSecret)?;
    tx.commit().await?;
    Ok(Json(json!({"access_token":token,"token_type":"bearer"})).into_response())
}

async fn denied(
    db: &mut PgConnection,
    identity: AccessIdentity,
    key: &'static str,
) -> Result<Response, ParamReadError> {
    let caller = AuthorizedRead {
        identity,
        codes: Vec::new(),
    };
    Ok(forbidden(caller.message(db, key).await?))
}

fn forbidden(message: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({"detail":message}))).into_response()
}

async fn unauthorized(db: &mut PgConnection) -> Result<Response, ParamReadError> {
    let language = instance_language(db).await?;
    Ok((
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({"detail":t("authorize_api.errors.not_authenticated", language, language)})),
    )
        .into_response())
}

fn request_role(raw: &Value) -> Result<i64, Vec<Value>> {
    let body = request_object(raw)?;
    let location = json!(["body", "role_id"]);
    let Some(raw) = body.get("role_id") else {
        return Err(vec![issue(location, "missing", "Field required")]);
    };
    let role = raw
        .as_str()
        .and_then(integer)
        .or_else(|| raw.as_i64())
        .or_else(|| {
            raw.as_u64()
                .map(|number| i64::try_from(number).unwrap_or(i64::MAX))
        })
        .or_else(|| raw.as_bool().map(i64::from))
        .or_else(|| {
            raw.as_f64()
                .filter(|number| number.fract() == 0.0)
                .map(|number| number as i64)
        });
    if let Some(role) = role {
        return Ok(role);
    }
    let (kind, message) = if raw.is_string() {
        (
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        )
    } else if raw.is_f64() {
        (
            "int_from_float",
            "Input should be a valid integer, got a number with a fractional part",
        )
    } else {
        ("int_type", "Input should be a valid integer")
    };
    let message = raw.as_str().filter(|input| !input.is_empty()).map_or_else(
        || message.to_owned(),
        |input| message.replace(input, "<redacted>"),
    );
    Err(vec![issue(location, kind, message)])
}
