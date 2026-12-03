//! Browser-only replacement/removal of the current account's profile photo.

use std::sync::Arc;

use axum::{
    Router,
    body::to_bytes,
    extract::{
        DefaultBodyLimit, FromRequest, Multipart, Request, State, multipart::MultipartError,
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::{Connection, PgPool};
use galaris_i18n::{render_prompt, t};
use galaris_params::ParameterEncryption;
use galaris_user::{
    access::{AccessIdentity, AccessMethod},
    avatar_mutation::{self, InvalidAvatar, MAX_BYTES, Replacement},
};
use serde_json::json;

use crate::{
    application_route::{ApplicationReads, query_fields, reject_method, secure_routes},
    browser_login::{internal_error, issue, validation_error},
    readiness::HttpError,
};

// Bound the request as well as the avatar so multipart envelope data does
// not exhaust the listener before the file's normal 5 MB check runs.
const MAX_BODY_BYTES: usize = MAX_BYTES + 1024 * 1024;

#[derive(Clone)]
struct Context {
    reads: ApplicationReads,
    writer: PgPool,
}

pub(crate) fn router(
    reader: PgPool,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route(
                "/api/auth/me/avatar",
                post(upload).delete(remove).fallback(reject_method),
            )
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            .with_state(Context {
                reads: ApplicationReads::with_encryption(reader, encryption),
                writer,
            }),
    )
}

async fn upload(State(context): State<Context>, headers: HeaderMap, request: Request) -> Response {
    let identity = match browser(&context, &headers).await {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    match read_avatar(request).await {
        Ok(avatar) => update(&context, &headers, identity, Some(avatar)).await,
        Err(error) => rejected_upload(&context, &headers, error).await,
    }
}

async fn remove(State(context): State<Context>, headers: HeaderMap) -> Response {
    match browser(&context, &headers).await {
        Ok(identity) => update(&context, &headers, identity, None).await,
        Err(response) => response,
    }
}

async fn browser(context: &Context, headers: &HeaderMap) -> Result<AccessIdentity, Response> {
    let identity = context.reads.authorize(headers, &["user"]).await?;
    if matches!(identity.method, AccessMethod::BrowserJwt { .. }) {
        Ok(identity)
    } else {
        Err(localized(
            context,
            headers,
            StatusCode::FORBIDDEN,
            "user_api.errors.web_session_required",
            &[],
        )
        .await)
    }
}

async fn update(
    context: &Context,
    headers: &HeaderMap,
    actor: AccessIdentity,
    replacement: Option<Replacement>,
) -> Response {
    let Ok(mut writer) = context.writer.acquire().await else {
        return internal_error();
    };
    let Ok(mut tx) = writer
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
    else {
        return internal_error();
    };
    let locked = match avatar_mutation::lock_owner(&mut tx, actor.user_id).await {
        Ok(locked) => locked,
        Err(_) => return internal_error(),
    };
    // The body is already bounded and valid. Recheck the JWT after waiting
    // for the account lock so an expired/revoked session cannot write.
    match context
        .reads
        .authorize_on(&mut tx, headers, &["user"])
        .await
    {
        Ok(current)
            if locked
                && current.user_id == actor.user_id
                && matches!(current.method, AccessMethod::BrowserJwt { .. }) =>
        {
            ()
        }
        Ok(_) => return internal_error(),
        Err(denial) => return denial,
    }
    let Ok(profile) = avatar_mutation::save(&mut tx, actor.user_id, replacement).await else {
        return internal_error();
    };
    if tx.commit().await.is_err() {
        return internal_error();
    }
    Json(profile).into_response()
}

enum UploadError {
    Missing,
    Text(String),
    BadBody,
    Invalid(InvalidAvatar),
}

async fn read_avatar(request: Request) -> Result<Replacement, UploadError> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if content_type == "application/x-www-form-urlencoded" {
        let body = to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| UploadError::BadBody)?;
        let body = String::from_utf8_lossy(&body);
        return Err(query_fields(Some(&body))
            .remove("file")
            .map(UploadError::Text)
            .unwrap_or(UploadError::Missing));
    }
    if content_type != "multipart/form-data" {
        return Err(UploadError::Missing);
    }
    let mut parts = Multipart::from_request(request, &())
        .await
        .map_err(|_| UploadError::BadBody)?;
    let mut file = Err(UploadError::Missing);
    while let Some(mut part) = parts.next_field().await.map_err(multipart_error)? {
        if part.name() != Some("file") {
            continue;
        }
        if part.file_name().is_none() {
            file = Err(UploadError::Text(
                part.text().await.map_err(multipart_error)?,
            ));
            continue;
        }
        let declared = part
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut bytes = Vec::new();
        while let Some(chunk) = part.chunk().await.map_err(multipart_error)? {
            let remaining = (MAX_BYTES + 1).saturating_sub(bytes.len());
            bytes.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        }
        file = Replacement::new(bytes, declared.as_deref()).map_err(UploadError::Invalid);
    }
    file
}

fn multipart_error(error: MultipartError) -> UploadError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        UploadError::Invalid(InvalidAvatar::TooLarge)
    } else {
        UploadError::BadBody
    }
}

async fn rejected_upload(context: &Context, headers: &HeaderMap, error: UploadError) -> Response {
    match error {
        UploadError::Missing => validation_error(vec![issue(
            json!(["body", "file"]),
            "missing",
            "Field required",
        )]),
        UploadError::Text(value) => {
            let message = "Value error, Expected UploadFile, received: <class 'str'>";
            let message = if value.is_empty() {
                message.to_owned()
            } else {
                message.replace(&value, "<redacted>")
            };
            validation_error(vec![issue(json!(["body", "file"]), "value_error", message)])
        }
        UploadError::BadBody => (
            StatusCode::BAD_REQUEST,
            Json(HttpError {
                detail: "There was an error parsing the body",
            }),
        )
            .into_response(),
        UploadError::Invalid(invalid) => {
            let (status, key) = match invalid {
                InvalidAvatar::MediaType => (
                    StatusCode::BAD_REQUEST,
                    "user_api.errors.invalid_avatar_type",
                ),
                InvalidAvatar::TooLarge => (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "user_api.errors.avatar_too_large",
                ),
                InvalidAvatar::Content => (
                    StatusCode::BAD_REQUEST,
                    "user_api.errors.invalid_avatar_content",
                ),
            };
            let types = avatar_mutation::MEDIA_TYPES.join(", ");
            localized(context, headers, status, key, &[("types", Some(&types))]).await
        }
    }
}

async fn localized(
    context: &Context,
    headers: &HeaderMap,
    status: StatusCode,
    key: &str,
    values: &[(&str, Option<&str>)],
) -> Response {
    let Ok(mut connection) = context.reads.pool().acquire().await else {
        return internal_error();
    };
    let (language, default) = context
        .reads
        .public_language(&mut connection, headers)
        .await;
    let detail = render_prompt(t(key, language, default), &[], values);
    (status, Json(json!({"detail": detail}))).into_response()
}
