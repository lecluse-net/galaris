//! Standalone write endpoint used by the Service global-parameters editor.

use std::sync::Arc;

use axum::{
    Router,
    extract::{FromRequest, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::put,
};
use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_connection::function_configuration::lock_service;
use galaris_database::{PgConnection, PgPool};
use galaris_http::{ApplicationReads, AuthorizedRead, deployment_encryption, secure_routes};
use galaris_params::ParameterEncryption;
use galaris_services::global_params_write::{self, Outcome, Rejection, Replacement};
use galaris_user::access::{AccessIdentity, lock_bound_credential};
use serde_json::json;

const EDIT: &[&str] = &["SERVICE_EDIT"];

#[derive(Clone)]
struct StateContext {
    api: ApplicationReads,
    writer: PgPool,
    encryption: Option<Arc<ParameterEncryption>>,
}

pub fn router(api: ApplicationReads, writer: PgPool) -> Router {
    secure_routes(
        Router::new()
            // The management-read router owns GET and the method fallback.
            .route("/api/services/{service_id}/global-params", put(replace))
            .with_state(StateContext {
                api,
                writer,
                encryption: deployment_encryption(),
            }),
    )
}

fn problem(status: StatusCode, detail: impl AsRef<str>) -> Response {
    (status, Json(json!({"detail":detail.as_ref()}))).into_response()
}

fn internal() -> Response {
    problem(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

async fn replace(
    State(context): State<StateContext>,
    Path(raw): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let preliminary = match context.api.authorize(&headers, EDIT).await {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    let Ok(id) = raw.parse::<i32>() else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"detail":[{
                "type":"int_parsing", "loc":["path","service_id"],
                "msg":"Input should be a valid integer, unable to parse string as an integer",
            }]})),
        )
            .into_response();
    };
    let Ok(Json(body)) = Json::<Replacement>::from_request(request, &()).await else {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid global parameter update",
        );
    };
    update(context, headers, preliminary, id, body).await
}

async fn update(
    context: StateContext,
    headers: HeaderMap,
    preliminary: AccessIdentity,
    id: i32,
    body: Replacement,
) -> Response {
    let Ok(mut transaction) = context.writer.begin().await else {
        return internal();
    };
    // Follow the same credential, grant, then Service lock order as the
    // Connection policy writer. The grant remains valid through commit.
    let Ok(credential) = lock_bound_credential(
        &mut transaction,
        preliminary.user_id,
        preliminary.bound_credential(),
    )
    .await
    else {
        return internal();
    };
    let grant = if credential {
        let Ok(grant) = lock_effective_privilege(
            &mut transaction,
            preliminary.user_id,
            preliminary.role_id,
            EDIT[0],
        )
        .await
        else {
            return internal();
        };
        grant
    } else {
        false
    };
    let caller = match context
        .api
        .authorize_context_on(&mut transaction, &headers, EDIT)
        .await
    {
        Ok(caller) => caller,
        Err(denial) => return denial,
    };
    if !grant || caller.identity != preliminary {
        let Ok(message) = caller
            .message(&mut transaction, "authorize_api.errors.missing_privilege")
            .await
        else {
            return internal();
        };
        return problem(
            StatusCode::FORBIDDEN,
            message.replace("${privileges}", "['SERVICE_EDIT']"),
        );
    }
    let Ok(exists) = lock_service(&mut transaction, id).await else {
        return internal();
    };
    if !exists {
        let Ok(message) = caller
            .message(&mut transaction, "services.errors.tool_not_found")
            .await
        else {
            return internal();
        };
        return problem(
            StatusCode::NOT_FOUND,
            message.replace("${service_id}", &id.to_string()),
        );
    }
    match global_params_write::write_locked(
        &mut transaction,
        id,
        body,
        context.encryption.as_deref(),
    )
    .await
    {
        Ok(Outcome::Saved(reply)) => match transaction.commit().await {
            Ok(()) => Json(reply).into_response(),
            Err(_) => internal(),
        },
        Ok(Outcome::Rejected(reason)) => rejected(&mut transaction, &caller, reason).await,
        Err(_) => internal(),
    }
}

async fn rejected(
    connection: &mut PgConnection,
    caller: &AuthorizedRead,
    reason: Rejection,
) -> Response {
    let detail = match reason {
        Rejection::SystemReadOnly => {
            let Ok(message) = caller
                .message(connection, "services.errors.system_read_only")
                .await
            else {
                return internal();
            };
            message.to_owned()
        }
        Rejection::ManagementScope => "Management scope is configured per connection only".into(),
        Rejection::UnknownParameters(names) => {
            format!("Unknown connection parameter(s): {}", names.join(", "))
        }
        Rejection::NoPreviousSecret => "A masked value requires an existing secret".into(),
        Rejection::InvalidValue(message) => message.into(),
        Rejection::EncryptionUnavailable => return internal(),
    };
    problem(StatusCode::UNPROCESSABLE_ENTITY, detail)
}
