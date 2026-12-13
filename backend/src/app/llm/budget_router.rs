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
use sqlx::{PgConnection, Postgres, Transaction, types::Json as SqlJson};
use uuid::Uuid;

use crate::core::{
    authorize::check_any_in,
    http::{ApiError, AppState, localized, query_flag},
    user::{Actor, LocalizedAccount},
};

mod credit;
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

async fn has_manager(db: &mut PgConnection, user: i32, manager: Option<i32>) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM team_users m JOIN agent_groups t ON t.id=m.team_id
        JOIN users u ON u.id=t.manager_user_id WHERE m.user_id=$1 AND t.deleted_at IS NULL
        AND u.is_active AND u.id<>$1 AND ($2::integer IS NULL OR u.id=$2))",
    )
    .bind(user)
    .bind(manager)
    .fetch_one(db)
    .await?)
}

#[derive(Default, Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
    configure: Option<String>,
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
    let limit = page.page_size.unwrap_or(50);
    let offset = page
        .page
        .unwrap_or(1)
        .checked_sub(1)
        .and_then(|n| n.checked_mul(limit))
        .ok_or_else(invalid)?;
    if offset < 0 || !matches!(limit, 10 | 20 | 50 | 100 | 500) {
        return Err(invalid());
    }
    let configure = query_flag(page.configure.as_deref())?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let admin = check_any_in(&mut *tx, &actor, &["LLM_BUDGET_ADMIN"]).await?;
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
        let edit = admin || check_any_in(&mut *tx, &actor, &["LLM_BUDGET_EDIT_OWN"]).await?;
        let request = has_manager(&mut tx, actor.user.id, None).await?;
        json!({"account":account,"can_configure_own":edit,"can_request_credit":request})
    } else {
        json!({"items":items,"total":total})
    };
    tx.commit().await?;
    Ok(Json(result))
}

enum Permission {
    Policy,
    Request,
    Manage,
}
async fn write(
    state: &AppState,
    Account(actor, headers): &Account,
    user: i32,
    permission: Permission,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = state.pool.begin().await?;
    // Team edits take the exclusive counterpart. Model admission and Python serialize
    // policy changes, period starts and grants with this same per-account lock.
    sqlx::query("SELECT pg_advisory_xact_lock_shared(1195656264,0)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(119618005,$1)")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT id FROM users WHERE id IN ($1,$2) ORDER BY id FOR UPDATE")
        .bind(actor.user.id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    actor.lock_web_session(&mut tx, headers).await?;
    match permission {
        Permission::Policy => {
            let admin = check_any_in(&mut *tx, actor, &["LLM_BUDGET_ADMIN"]).await?;
            if !admin {
                let allowed = if user == actor.user.id {
                    check_any_in(&mut *tx, actor, &["LLM_BUDGET_EDIT_OWN"]).await?
                } else {
                    has_manager(&mut tx, user, Some(actor.user.id)).await?
                };
                if !allowed {
                    return Err(forbidden());
                }
            }
        }
        Permission::Request => {
            if !has_manager(&mut tx, user, None).await? {
                return Err(conflict());
            }
        }
        Permission::Manage => {
            if !has_manager(&mut tx, user, Some(actor.user.id)).await? {
                return Err(missing());
            }
        }
    }
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM users WHERE id=$1 AND is_active)")
        .bind(user)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(missing());
    }
    sqlx::query("INSERT INTO llm_user_budgets(user_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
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
    let (session, weekly, monthly) = (session?, weekly?, monthly?);
    let mut tx = write(&state, &account, user, Permission::Policy).await?;
    sqlx::query("UPDATE llm_user_budgets SET session_limit=$2::text::numeric, weekly_limit=$3::text::numeric, monthly_limit=$4::text::numeric WHERE user_id=$1")
        .bind(user).bind(session).bind(weekly).bind(monthly).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn request_credit(
    State(state): State<AppState>,
    account: Account,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let request = input(body)?;
    let amount = money(&request.amount, true)?;
    let user = account.0.user.id;
    let mut tx = write(&state, &account, user, Permission::Request).await?;
    let response = credit::request(&mut tx, user, request.period.code(), amount).await?;
    tx.commit().await?;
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
    let mut tx = write(&state, &account, user, Permission::Manage).await?;
    credit::apply(&mut tx, &account, user, grant, amount, None).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn review(
    State(state): State<AppState>,
    account: Account,
    Path(id): Path<Uuid>,
    body: Result<Json<Review>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let review = input(body)?;
    let user: i32 = sqlx::query_scalar("SELECT user_id FROM llm_credit_requests WHERE id=$1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(missing)?;
    let mut tx = write(&state, &account, user, Permission::Manage).await?;
    credit::review(&mut tx, &account, user, id, review).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
