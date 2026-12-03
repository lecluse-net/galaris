//! Standalone adapter for the editor's authenticated document reading endpoint.

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::post,
};
use galaris_database::{PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_llm::standalone_speech::{self as speech, ChunkFault, Selection, Voice};
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};

const USER: &[&str] = &["user"];
const MAX_HTML: usize = 2_000_000;
// Even one accepted astral scalar can occupy twelve bytes represented by two
// JSON escapes. Bound transport independently of the decoded character limit.
const MAX_BODY: usize = MAX_HTML * 12 + 4096;

#[derive(Clone)]
struct Context {
    auth: ApplicationReads,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(reader: PgPool) -> Router {
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY").ok().filter(|master| {
        std::env::var("APP_ENV").as_deref() == Ok("dev") || master.trim().chars().count() >= 32
    }).and_then(|master| ParameterEncryption::new(&master).ok()).map(Arc::new);
    secure_routes(Router::new()
        .route("/api/llm/me/speech", post(read).fallback(reject_method))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(Context { auth: ApplicationReads::new(reader), encryption }))
}

fn detail(status: StatusCode, reason: &str) -> Response {
    (status, Json(json!({"detail":reason}))).into_response()
}

fn unavailable() -> Response {
    detail(StatusCode::INTERNAL_SERVER_ERROR, "Personal speech is unavailable.")
}

async fn localized(caller: &AuthorizedRead, db: &mut PgConnection, status: StatusCode, key: &'static str) -> Response {
    match caller.message(db, key).await {
        Ok(message) => detail(status, message),
        Err(_) => unavailable(),
    }
}

async fn current_error(ctx: &Context, headers: &HeaderMap, status: StatusCode, key: &'static str) -> Response {
    let Ok(mut db) = ctx.auth.pool().acquire().await else { return unavailable() };
    match ctx.auth.authorize_context_on(&mut db, headers, USER).await {
        Ok(caller) => localized(&caller, &mut db, status, key).await,
        Err(denial) => denial,
    }
}

fn invalid(field: &str, ty: &str, message: &str, context: Option<Value>) -> Response {
    let mut issue = json!({"type":ty,"loc":["body",field],"msg":message});
    if let Some(context) = context { issue["ctx"] = context; }
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[issue]}))).into_response()
}

async fn payload(request: Request) -> Result<(String, usize), Response> {
    let Json(mut data) = Json::<Value>::from_request(request, &()).await.map_err(|error| {
        detail(error.status(), "There was an error parsing the body")
    })?;
    let Some(fields) = data.as_object_mut() else {
        return Err(invalid("html", "model_attributes_type", "Input should be an object", None));
    };
    let html = match fields.remove("html") {
        Some(Value::String(html)) => html,
        Some(_) => return Err(invalid("html", "string_type", "Input should be a valid string", None)),
        None => return Err(invalid("html", "missing", "Field required", None)),
    };
    if html.chars().count() > MAX_HTML {
        return Err(invalid("html", "string_too_long", "String should have at most 2000000 characters", Some(json!({"max_length":MAX_HTML}))));
    }
    let offset = match fields.get("offset") {
        None => 0,
        Some(value) => {
            if value.as_i64().is_some_and(|offset| offset < 0) {
                return Err(invalid("offset", "greater_than_equal", "Input should be greater than or equal to 0", Some(json!({"ge":0}))));
            }
            let Some(number) = value.as_u64() else {
                return Err(invalid("offset", "int_type", "Input should be a valid integer", None));
            };
            usize::try_from(number).unwrap_or(usize::MAX)
        }
    };
    Ok((html, offset))
}

async fn selected(ctx: &Context, headers: &HeaderMap) -> Result<(i32, Voice, String), Response> {
    let mut db = ctx.auth.pool().acquire().await.map_err(|_| unavailable())?;
    let caller = ctx.auth.authorize_context_on(&mut db, headers, USER).await?;
    let user = caller.identity.user_id;
    if let Some(budget) = speech::budget_denial(&mut db, user).await.map_err(|_| unavailable())? {
        return Err((StatusCode::TOO_MANY_REQUESTS, Json(json!({"detail":budget}))).into_response());
    }
    let voice = match speech::selection(&mut db, user).await.map_err(|_| unavailable())? {
        Selection::Voice(voice) => voice,
        Selection::Unavailable => return Err(localized(&caller, &mut db, StatusCode::BAD_REQUEST, "personal_speech.voice_unavailable").await),
        Selection::Unsupported => return Err(detail(StatusCode::NOT_IMPLEMENTED, "This personal speech resource requires its provider bridge.")),
    };
    let key = ctx.encryption.as_ref().and_then(|encryption| encryption.decrypt_credential(voice.encrypted_key()).ok());
    match key {
        Some(key) if !key.trim().is_empty() => Ok((user, voice, key)),
        _ => Err(localized(&caller, &mut db, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await),
    }
}

async fn recheck(ctx: &Context, headers: &HeaderMap, user: i32, original: &Voice) -> Result<(), Response> {
    let mut db = ctx.auth.pool().acquire().await.map_err(|_| unavailable())?;
    let caller = ctx.auth.authorize_context_on(&mut db, headers, USER).await?;
    if caller.identity.user_id != user {
        return Err(detail(StatusCode::FORBIDDEN, "Personal speech access changed."));
    }
    match speech::selection(&mut db, user).await.map_err(|_| unavailable())? {
        Selection::Voice(current) if &current == original => Ok(()),
        _ => Err(localized(&caller, &mut db, StatusCode::BAD_REQUEST, "personal_speech.voice_unavailable").await),
    }
}

async fn read(State(ctx): State<Context>, request: Request) -> Response {
    let headers = request.headers().clone();
    if let Err(denial) = ctx.auth.authorize(&headers, USER).await {
        return denial;
    }
    let (html, offset) = match payload(request).await {
        Ok(payload) => payload,
        Err(denial) => return denial,
    };
    // Match the buffered media slot count and wait of the editor's previous
    // transport. The provider receipt and upstream connection are request-owned.
    let Some(slot) = speech::speech_buffer().await else {
        return current_error(&ctx, &headers, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await;
    };
    // A disconnected listener can drop this handler, but it does not free
    // the buffer slot while its bounded parser still owns the input.
    let prepared = tokio::task::spawn_blocking(move || {
        let chunk = galaris_editorial::visible_text(&html, false).map_err(|_| "personal_speech.provider_failed")
            .and_then(|visible| speech::chunk(&visible, offset).map_err(|fault| match fault {
                ChunkFault::Empty => "personal_speech.empty_document",
                ChunkFault::Offset => "personal_speech.invalid_offset",
            }));
        (slot, chunk)
    }).await;
    let (user, voice, key) = match selected(&ctx, &headers).await {
        Ok(selection) => selection,
        Err(denial) => return denial,
    };
    let (_slot, chunk) = match prepared {
        Ok((slot, Ok(chunk))) => (slot, chunk),
        Ok((_, Err(key))) if key != "personal_speech.provider_failed" => {
            return current_error(&ctx, &headers, StatusCode::BAD_REQUEST, key).await;
        }
        _ => return current_error(&ctx, &headers, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await,
    };
    let audio = voice.mp3(&key, &chunk.text).await;
    if let Err(denial) = recheck(&ctx, &headers, user, &voice).await {
        return denial;
    }
    let Ok(audio) = audio else {
        return current_error(&ctx, &headers, StatusCode::BAD_GATEWAY, "personal_speech.provider_failed").await;
    };
    Response::builder().header(header::CONTENT_TYPE, "audio/mpeg").header(header::CACHE_CONTROL, "no-store")
        .header("X-Next-Offset", chunk.offset.to_string())
        .header("X-Speech-Done", if chunk.done { "true" } else { "false" })
        .body(Body::from(audio)).unwrap_or_else(|_| unavailable())
}
