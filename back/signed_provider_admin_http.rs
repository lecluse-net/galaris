//! Administer compiled or verified provider settings without opening an endpoint.

use std::sync::Arc;

use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::{get, post, put},
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgConnection, PgPool, Postgres, Transaction};
use galaris_http::{ApplicationReads, AuthorizedRead, reject_method, secure_routes};
use galaris_llm::{
    provider_catalogue_write as builtin,
    provider_profile::{SignedChatProfile, validate_definition},
    standalone_signed_provider_admin::{self as admin, Configure, ModelDraft, Rejection},
};
use galaris_params::ParameterEncryption;
use galaris_plugin::{
    admin::{CatalogueRevocations, LockedInstallation},
    document_projection::HostPolicy,
    provider_projection,
};
use galaris_user::access::lock_bound_credential;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const PROVIDER_EDIT: &str = "LLM_PROVIDER_EDIT";
const MODEL_EDIT: &str = "LLM_MODEL_EDIT";
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(
    api: ApplicationReads,
    writer: PgPool,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
    encryption: Option<Arc<ParameterEncryption>>,
) -> Router {
    secure_routes(
        Router::new()
            .route("/api/llm-providers/catalog/{code}", put(configure))
            .route(
                "/api/llm-providers/{id}",
                get(builtin_detail)
                    .head(reject_method)
                    .fallback(reject_method),
            )
            .route("/api/llm-providers/llms", post(create_model))
            .with_state(Context {
                api,
                writer,
                policy,
                revocations,
                encryption,
            }),
    )
}

async fn request<T: DeserializeOwned>(
    context: &Context,
    req: Request,
    privilege: &'static str,
) -> Result<(HeaderMap, T), Response> {
    context.api.authorize(req.headers(), &[privilege]).await?;
    let (parts, bytes) = req.into_parts();
    let bytes = to_bytes(bytes, MAX_BODY_BYTES)
        .await
        .map_err(|_| detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large."))?;
    // Neither serde's diagnostic nor an input snippet may echo a credential.
    let draft = serde_json::from_slice(&bytes)
        .map_err(|_| detail(StatusCode::UNPROCESSABLE_ENTITY, "Invalid request fields."))?;
    Ok((parts.headers, draft))
}

async fn authorize<'a>(
    context: &'a Context,
    headers: &HeaderMap,
    privilege: &'static str,
) -> Result<(Tx<'a>, AuthorizedRead), Response> {
    let mut tx = context.writer.begin().await.map_err(|_| internal())?;
    // Match installation and withdrawal: registry before human/role proof,
    // before Provider or LLM rows. Dropping the wrapper does not release the
    // transaction-scoped installation lock.
    let caller = {
        let mut locked = LockedInstallation::acquire(&mut tx)
            .await
            .map_err(|_| internal())?;
        context
            .api
            .authorize_context_on(locked.connection(), headers, &[privilege])
            .await?
    };
    if !lock_effective_privilege(
        &mut tx,
        caller.identity.user_id,
        caller.identity.role_id,
        privilege,
    )
    .await
    .map_err(|_| internal())?
    {
        return Err(detail(
            StatusCode::FORBIDDEN,
            "The active role no longer authorizes this write.",
        ));
    }
    if !lock_bound_credential(
        &mut tx,
        caller.identity.user_id,
        caller.identity.bound_credential(),
    )
    .await
    .map_err(|_| internal())?
    {
        return Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"detail":"The credential is no longer active."})),
        )
            .into_response());
    }
    Ok((tx, caller))
}

async fn selected(
    context: &Context,
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<SignedChatProfile>, Response> {
    let Some(found) = provider_projection::resolve(
        db,
        &context.policy,
        &context.revocations,
        code,
        validate_definition,
    )
    .await
    .map_err(|_| internal())?
    else {
        return Ok(None);
    };
    SignedChatProfile::from_verified_source(
        &found.profile.code,
        &found.digest,
        &found.profile.label_en,
        &found.profile.source,
    )
    .map(Some)
    .map_err(|_| internal())
}

async fn configure(
    State(context): State<Context>,
    Path(code): Path<String>,
    req: Request,
) -> Response {
    if code == builtin::CODE {
        return configure_builtin(&context, req).await;
    }
    let (headers, draft): (_, Configure) = match request(&context, req, PROVIDER_EDIT).await {
        Ok(draft) => draft,
        Err(denial) => return denial,
    };
    let (mut tx, caller) = match authorize(&context, &headers, PROVIDER_EDIT).await {
        Ok(authority) => authority,
        Err(denial) => return denial,
    };
    let profile = match selected(&context, &mut tx, &code).await {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            return detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "No active signed provider has that catalogue code.",
            );
        }
        Err(error) => return error,
    };
    let Some(encryption) = &context.encryption else {
        return detail(
            StatusCode::SERVICE_UNAVAILABLE,
            "Credential storage is unavailable.",
        );
    };
    let result = match draft.seal(|key| encryption.seal_legacy_credential(&key).unwrap_or(key)) {
        Ok(draft) => admin::configure(&mut tx, &profile, caller.identity.user_id, draft).await,
        Err(error) => Err(error),
    };
    finish(tx, caller, StatusCode::OK, result, None, None).await
}

async fn configure_builtin(context: &Context, req: Request) -> Response {
    let (headers, draft): (_, builtin::Configure) = match request(context, req, PROVIDER_EDIT).await
    {
        Ok(draft) => draft,
        Err(denial) => return denial,
    };
    let (mut tx, caller) = match authorize(context, &headers, PROVIDER_EDIT).await {
        Ok(authority) => authority,
        Err(denial) => return denial,
    };
    let Some(encryption) = &context.encryption else {
        return detail(
            StatusCode::SERVICE_UNAVAILABLE,
            "Credential storage is unavailable.",
        );
    };
    let result = match draft.seal(|key| {
        encryption
            .seal_legacy_credential(key)
            .unwrap_or_else(|| key.to_owned())
    }) {
        Ok(draft) => builtin::configure(&mut tx, caller.identity.user_id, draft).await,
        Err(error) => Err(error),
    };
    finish(tx, caller, StatusCode::OK, result, None, None).await
}

async fn builtin_detail(
    State(context): State<Context>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Response {
    context
        .api
        .authorized_response(&headers, builtin::DETAIL_PRIVILEGES, move |db, caller| {
            Box::pin(async move {
                let Ok(id) = raw.parse::<i32>() else {
                    return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":[{
                    "type":"int_parsing","loc":["path","provider_id"],
                    "msg":"Input should be a valid integer, unable to parse string as an integer",
                }]}))).into_response());
                };
                if let Some(value) = builtin::detail(db, id).await? {
                    return Ok(Json(value).into_response());
                }
                Ok(localized(
                    db,
                    &caller,
                    StatusCode::NOT_FOUND,
                    "llm_api.errors.provider_not_found",
                    Some(("${provider_id}", &raw)),
                )
                .await)
            })
        })
        .await
}

async fn create_model(State(context): State<Context>, req: Request) -> Response {
    let (headers, draft): (_, ModelDraft) = match request(&context, req, MODEL_EDIT).await {
        Ok(draft) => draft,
        Err(denial) => return denial,
    };
    if let Err(Rejection::Invalid(reason)) = draft.validate() {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, reason);
    }
    let (mut tx, caller) = match authorize(&context, &headers, MODEL_EDIT).await {
        Ok(authority) => authority,
        Err(denial) => return denial,
    };
    let provider = draft.llm_provider_id;
    let code = draft.code.clone();
    let result = match admin::provider_code(&mut tx, provider).await {
        Ok(profile_code) => match selected(&context, &mut tx, &profile_code).await {
            Ok(Some(profile)) => {
                admin::create_model(&mut tx, &profile, caller.identity.user_id, draft).await
            }
            Ok(None) => Err(Rejection::MissingProvider),
            Err(error) => return error,
        },
        Err(error) => Err(error),
    };
    finish(
        tx,
        caller,
        StatusCode::CREATED,
        result,
        Some(provider),
        Some(&code),
    )
    .await
}

async fn finish(
    mut tx: Tx<'_>,
    caller: AuthorizedRead,
    status: StatusCode,
    result: Result<Value, Rejection>,
    provider: Option<i32>,
    code: Option<&str>,
) -> Response {
    match result {
        Ok(value) => match tx.commit().await {
            Ok(()) => (status, Json(value)).into_response(),
            Err(_) => internal(),
        },
        Err(Rejection::Invalid(key)) if key.starts_with("llm_api.") => {
            localized(
                &mut tx,
                &caller,
                StatusCode::UNPROCESSABLE_ENTITY,
                key,
                None,
            )
            .await
        }
        Err(Rejection::Invalid(reason)) => detail(StatusCode::UNPROCESSABLE_ENTITY, reason),
        Err(Rejection::MissingProvider) => {
            let id = provider
                .map(|number| number.to_string())
                .unwrap_or_default();
            localized(
                &mut tx,
                &caller,
                StatusCode::NOT_FOUND,
                "llm_api.errors.provider_not_found",
                Some(("${provider_id}", &id)),
            )
            .await
        }
        Err(Rejection::CodeInUse) => {
            localized(
                &mut tx,
                &caller,
                StatusCode::CONFLICT,
                "llm_api.errors.code_in_use",
                Some(("${code}", code.unwrap_or_default())),
            )
            .await
        }
        Err(Rejection::ModelInUse) => detail(
            StatusCode::CONFLICT,
            "The model is already configured for this provider.",
        ),
        Err(Rejection::ProviderConflict) => detail(
            StatusCode::CONFLICT,
            "A provider configuration changed concurrently.",
        ),
        Err(Rejection::Reconfigure) => detail(
            StatusCode::CONFLICT,
            "Configure the current signed provider profile first.",
        ),
        Err(Rejection::Database(error)) => {
            let code = error.as_database_error().and_then(|error| error.code());
            eprintln!(
                "Signed provider administration failed (SQLSTATE {})",
                code.as_deref().unwrap_or("unknown")
            );
            internal()
        }
    }
}

async fn localized(
    tx: &mut PgConnection,
    caller: &AuthorizedRead,
    status: StatusCode,
    key: &'static str,
    replacement: Option<(&str, &str)>,
) -> Response {
    match caller.message(tx, key).await {
        Ok(message) => match replacement {
            Some((needle, value)) => detail(status, &message.replace(needle, value)),
            None => detail(status, message),
        },
        Err(_) => internal(),
    }
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn internal() -> Response {
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
