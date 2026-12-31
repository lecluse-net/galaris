//! Human administration of the same UTC spending windows used by model admission.
use axum::{
    Json, Router,
    extract::{
        FromRequestParts, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode, request::Parts},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::types::Json as SqlJson;
use uuid::Uuid;

use crate::core::{
    authorize::granted_codes_in,
    http::{ApiError, AppState, localized, query_flag},
    user::{Actor, LocalizedAccount},
};

mod credit;
#[cfg(test)]
#[path = "tests/budget_router/mod.rs"]
mod tests;
use credit::{Grant, Policy, Request, Review, money};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/llm-budget/me", get(mine))
        .route("/api/llm-budget/managed", get(managed))
        .route("/api/llm-budget/policies/{user}", put(set_policy))
        .route("/api/llm-budget/requests", post(request_credit))
        .route("/api/llm-budget/grants/{user}", post(grant))
        .route("/api/llm-budget/requests/{id}/review", post(review))
}

struct Account(Actor, HeaderMap);
impl FromRequestParts<AppState> for Account {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let LocalizedAccount(actor, headers) = LocalizedAccount::from_request_parts(parts, state).await?;
        actor.require_active_web_session(&headers)?;
        Ok(Self(actor, headers))
    }
}
fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Unprocessable Entity")
}
fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Forbidden")
}
fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Not Found")
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Conflict")
}
fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(x)| x).map_err(|_| invalid())
}

#[derive(Default, Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
    configure: Option<String>,
}

impl Page {
    fn bounds(&self) -> Result<(i64, i64), ApiError> {
        let limit = self.page_size.unwrap_or(50);
        let page = self.page.unwrap_or(1);
        if page < 1 || limit < 1 {
            return Err(invalid());
        }
        let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
        Ok((limit, offset))
    }
}

async fn mine(State(state): State<AppState>, account: Account) -> Result<Json<Value>, ApiError> {
    directory(state, account, None).await
}
async fn managed(
    State(state): State<AppState>,
    account: Account,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    directory(state, account, Some(query.map_err(|_| invalid())?.0)).await
}

async fn directory(
    state: AppState,
    Account(actor, _): Account,
    page: Option<Page>,
) -> Result<Json<Value>, ApiError> {
    let own = page.is_none();
    let page = page.unwrap_or_default();
    let (limit, offset) = page.bounds()?;
    let configure = query_flag(page.configure.as_deref())?;
    let mut tx = state.pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    let grants = granted_codes_in(
        &mut *tx,
        &actor,
        &["LLM_BUDGET_ADMIN", "LLM_BUDGET_EDIT_OWN"],
    ).await?;
    let admin = grants.contains("LLM_BUDGET_ADMIN");
    if configure == Some(true) && !admin {
        return Err(forbidden());
    }
    let (total, SqlJson(mut items)): (i64, SqlJson<Vec<Value>>) =
        sqlx::query_as(include_str!("budget_router/page.sql"))
            .bind(actor.user.id)
            .bind(own)
            .bind(admin && configure != Some(false))
            .bind(limit)
            .bind(offset)
            .fetch_one(&mut *tx)
            .await?;
    let result = if own {
        let account = items.pop().ok_or_else(missing)?;
        let edit = admin || grants.contains("LLM_BUDGET_EDIT_OWN");
        let request = crate::core::user::team::has_active_manager(&mut tx, actor.user.id, None).await?;
        json!({"account":account,"can_configure_own":edit,"can_request_credit":request})
    } else {
        json!({"items":items,"total":total})
    };
    tx.commit().await?;
    Ok(Json(result))
}

async fn set_policy(
    State(state): State<AppState>,
    account: Account,
    Path(user): Path<i32>,
    body: Result<Json<Policy>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let p = input(body)?;
    let limits = [p.session_limit, p.weekly_limit, p.monthly_limit].map(|v| {
        if v.is_null() {
            Ok(None)
        } else {
            money(&v, false).map(Some)
        }
    });
    let [session, weekly, monthly] = limits;
    credit::set_policy(&state.pool, &account, user, [session?, weekly?, monthly?]).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn request_credit(
    State(state): State<AppState>,
    account: Account,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request = input(body)?;
    let amount = money(&request.amount, true)?;
    let response = credit::request(&state.pool, &account, request.period.code(), amount).await?;
    Ok((StatusCode::CREATED, Json(response)))
}

async fn grant(
    State(state): State<AppState>,
    account: Account,
    Path(user): Path<i32>,
    body: Result<Json<Grant>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let grant = input(body)?;
    let amount = money(&grant.amount, true)?;
    credit::grant(&state.pool, &account, user, grant, amount).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn review(
    State(state): State<AppState>,
    account: Account,
    Path(id): Path<Uuid>,
    body: Result<Json<Review>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let review = input(body)?;
    credit::review(&state.pool, &account, id, review).await?;
    Ok(StatusCode::NO_CONTENT)
}
