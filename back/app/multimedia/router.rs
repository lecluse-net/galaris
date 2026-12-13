use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::store::{self, ReceiptInfo, RepairError};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const READ: &[&str] = &["SERVICE_ACCESS", "SERVICE_EDIT"];
const EDIT: &[&str] = &["SERVICE_EDIT"];
const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];

pub(crate) use routes as coexist_routes;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/multimedia/callback/{run}/{token}", post(callback))
        .route("/api/multimedia/runs/{run}/deliveries", get(deliveries))
        .route(
            "/api/multimedia/runs/{run}/deliveries/{receipt}/resolve",
            post(resolve).layer(DefaultBodyLimit::max(80_000)),
        )
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Not Found")
}

async fn callback(
    State(state): State<AppState>,
    Path((run, token)): Path<(Uuid, String)>,
) -> Result<Json<Value>, ApiError> {
    let saved: Option<String> =
        sqlx::query_scalar("SELECT callback_token FROM multimedia_generations WHERE id=$1")
            .bind(run)
            .fetch_optional(&state.pool)
            .await?;
    let actual = Sha256::digest(token.as_bytes());
    let expected = Sha256::digest(saved.as_deref().unwrap_or("").as_bytes());
    if !bool::from(actual.ct_eq(&expected)) || saved.as_deref().is_none_or(str::is_empty) {
        return Err(missing());
    }
    // A vendor body is neither authenticated state nor an instruction to fetch URLs.
    Ok(Json(json!({"received":true})))
}

async fn scoped(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    actor: &Actor,
) -> Result<(), ApiError> {
    let owner: Option<(Option<i32>,)> = sqlx::query_as(
        "SELECT a.user_id FROM multimedia_generations g JOIN agents a ON a.id=g.agent_id
         WHERE g.id=$1 FOR SHARE OF a",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((owner,)) = owner else {
        return Err(missing());
    };
    if owner == Some(actor.user.id)
        || authorize::lock_any(tx, actor.user.id, actor.role_id, MANAGE_ALL).await?
    {
        return Ok(());
    }
    Err(missing())
}

async fn deliveries(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(run): Path<Uuid>,
) -> Result<Json<Vec<ReceiptInfo>>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, READ).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Forbidden"));
    }
    scoped(&mut tx, run, &actor).await?;
    let receipts = store::list_receipts(&mut *tx, run).await?;
    tx.commit().await?;
    Ok(Json(receipts))
}

#[derive(Deserialize)]
struct Repair {
    attempt_number: i32,
    decision: Decision,
    evidence: String,
    uri: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Attach,
    RetryAbsent,
}

async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((run, receipt)): Path<(Uuid, Uuid)>,
    body: Result<Json<Repair>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Json(repair) = body.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Delivery resolution exceeds the size limit",
            )
        } else {
            ApiError::invalid_body("value_error", "Invalid delivery resolution")
        }
    })?;
    if repair.attempt_number < 0 {
        return Err(ApiError::body_validation(
            "attempt_number",
            "greater_than_equal",
            "Input should be greater than or equal to 0",
        ));
    }
    if !(10..=4000).contains(&repair.evidence.chars().count()) || repair.evidence.contains('\0') {
        return Err(ApiError::body_validation(
            "evidence",
            "value_error",
            "Evidence must contain between 10 and 4000 characters",
        ));
    }
    if repair
        .uri
        .as_ref()
        .is_some_and(|uri| uri.chars().count() > 2048 || uri.contains('\0'))
    {
        return Err(ApiError::body_validation(
            "uri",
            "value_error",
            "Invalid resource URI",
        ));
    }
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, EDIT).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Forbidden"));
    }
    scoped(&mut tx, run, &actor).await?;
    let decision = match (repair.decision, repair.uri.as_deref()) {
        (Decision::Attach, Some(uri)) => store::Repair::Attach(uri),
        (Decision::RetryAbsent, None) => store::Repair::RetryAbsent,
        (Decision::Attach, None) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "A resource URI is required.",
            ));
        }
        (Decision::RetryAbsent, Some(_)) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Absence confirmation must not attach a destination URI",
            ));
        }
    };
    store::resolve_delivery(
        &mut tx,
        run,
        receipt,
        actor.user.id,
        repair.attempt_number,
        &repair.evidence,
        decision,
        &state,
    )
    .await
    .map_err(|error| match error {
        RepairError::Missing => ApiError::new(StatusCode::NOT_FOUND, "Output receipt not found"),
        RepairError::Rejected(reason) => ApiError::new(StatusCode::CONFLICT, reason),
        RepairError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            "The selected file does not match the durable output",
        ),
        RepairError::Database(error) => ApiError::from(error),
        RepairError::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "File verification is unavailable",
        ),
    })?;
    tx.commit().await?;
    Ok(Json(json!({"resolved":true})))
}
