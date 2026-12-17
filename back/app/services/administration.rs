//! HTTP composition of the native Service catalogue and write-only defaults.

use std::collections::{BTreeMap, HashMap};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use super::{definition_update as definitions, management_read as management};

pub(crate) mod catalogue;
mod deletion;
mod exchange;
#[cfg(test)]
mod tests;
use crate::{
    app::connection::{
        capabilities::lock_service,
        parameters::{self, GlobalParams, GlobalUpdate},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

pub(crate) fn coexist_routes() -> Router<AppState> {
    Router::new()
        .route("/api/services", get(list).post(create))
        .route("/api/services/catalog", get(catalogue::read))
        .route("/api/services/{id}/deletion-impact", get(deletion::impact))
        .route(
            "/api/services/catalog/refresh",
            axum::routing::post(catalogue::refresh),
        )
        .route("/api/services/{id}/export", get(exchange::export))
        .route(
            "/api/services/import",
            axum::routing::post(exchange::import),
        )
        .route(
            "/api/services/{id}",
            get(detail).put(update).delete(deletion::remove),
        )
        .route(
            "/api/services/{id}/global-params",
            get(read_globals).put(write_globals),
        )
}

pub(super) fn routes() -> Router<AppState> {
    coexist_routes()
}

fn definition_result(
    outcome: definitions::Outcome,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    use definitions::{Outcome, Rejection};
    match outcome {
        Outcome::Updated { definition, .. } => Ok(definition),
        Outcome::Rejected(reason) => Err(match reason {
            Rejection::ReadOnly => ApiError::new(
                StatusCode::FORBIDDEN,
                localized(
                    headers,
                    [
                        "System Service is read-only",
                        "Le service système est en lecture seule",
                        "系统服务为只读",
                    ],
                ),
            ),
            Rejection::AlreadyExists => ApiError::new(
                StatusCode::CONFLICT,
                localized(
                    headers,
                    [
                        "Service code already exists",
                        "Ce code de service existe déjà",
                        "服务代码已存在",
                    ],
                ),
            ),
            Rejection::AuthConfirmation => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Confirm the current MCP authentication type before changing it",
            ),
            Rejection::PasswordDefaults(names) => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Password parameters cannot have defaults ({names})"),
            ),
            Rejection::MissingSecret(field) => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("A masked value requires an existing secret ({field})"),
            ),
            Rejection::Invalid(message) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message),
            Rejection::EncryptionUnavailable => ApiError::internal(),
        }),
    }
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
    }
    let definition = definition_result(
        definitions::create_locked(&mut tx, body, state.encryption.as_deref()).await?,
        &headers,
    )?;
    crate::core::events::Fact::ServiceCreated.commit(tx).await?;
    Ok((StatusCode::CREATED, Json(definition)))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
    }
    if !lock_service(&mut tx, id).await? {
        return Err(not_found(&headers));
    }
    let outcome = definitions::write_locked(&mut tx, id, body, state.encryption.as_deref()).await?;
    let changed = matches!(&outcome, definitions::Outcome::Updated { changed: true, .. });
    let definition = definition_result(outcome, &headers)?;
    crate::core::events::Fact::ServiceUpdated.commit_if(tx, changed).await?;
    Ok(Json(definition))
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Service not found", "Service introuvable", "服务不存在"],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, management::READ_PRIVILEGES).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let services = management::list(&mut tx).await?;
    let counts = sqlx::query_as::<_, (i32, i64)>(
        "SELECT service_id,count(*) FROM public.connections GROUP BY service_id",
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect::<HashMap<_, _>>();
    let result = services
        .into_iter()
        .map(|mut service| {
            service.public["connection_count"] =
                json!(counts.get(&service.id).copied().unwrap_or_default());
            service.public
        })
        .collect();
    tx.commit().await?;
    Ok(Json(result))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, management::READ_PRIVILEGES).await?;
    let mut db = state.pool.acquire().await?;
    Ok(Json(
        management::detail(&mut db, id)
            .await?
            .ok_or_else(|| not_found(&headers))?
            .public,
    ))
}

async fn read_globals(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, management::READ_PRIVILEGES).await?;
    let mut db = state.pool.acquire().await?;
    Ok(Json(
        management::globals(&mut db, id)
            .await?
            .ok_or_else(|| not_found(&headers))?,
    ))
}

#[derive(Deserialize)]
struct GlobalReplacements {
    #[serde(default)]
    params: BTreeMap<String, GlobalUpdate>,
}

async fn write_globals(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<GlobalReplacements>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                &headers,
                ["Missing privilege", "Privilège manquant", "缺少权限"],
            ),
        ));
    }
    if !lock_service(&mut tx, id).await? {
        return Err(not_found(&headers));
    }
    let record = sqlx::query(&format!("{} WHERE id=$1", management::COLUMNS))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !record.try_get::<bool, _>("can_disable")? {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                &headers,
                [
                    "System Service is read-only",
                    "Le service système est en lecture seule",
                    "系统服务为只读",
                ],
            ),
        ));
    }
    let schema = management::effective_parameter_schema(&record)?;
    let stored = management::field(&record, "global_params")?;
    let params: GlobalParams = if stored.is_null() {
        GlobalParams::new()
    } else {
        serde_json::from_value(stored).map_err(|_| ApiError::internal())?
    };
    let next =
        parameters::update_globals(&schema, &params, body.params, state.encryption.as_deref())
            .map_err(|error| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, error))?;
    let changed = parameters::globals_changed(&schema, &params, &next, state.encryption.as_deref());
    let result = persist_globals(&mut tx, id, &schema, next).await?;
    crate::core::events::Fact::ServiceGlobalParametersChanged.commit_if(tx, changed).await?;
    Ok(Json(result))
}

pub(super) async fn persist_globals(
    db: &mut sqlx::PgConnection,
    id: i32,
    schema: &Value,
    next: GlobalParams,
) -> Result<Value, ApiError> {
    let next = serde_json::to_value(next).map_err(|_| ApiError::internal())?;
    sqlx::query(
        "UPDATE public.services SET global_params=$2, updated_at=clock_timestamp()
                 WHERE id=$1 AND global_params IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(&next)
    .execute(db)
    .await?;
    Ok(json!({"service_id":id,"params":management::global_params(schema,&next)}))
}
