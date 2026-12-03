use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use galaris_database::{Error, PgPool, query};
use galaris_user::registration::RegistrationStatus;

use crate::readiness::{method_not_allowed, security_headers};

pub(crate) fn router(pool: PgPool) -> Router {
    Router::new()
        .route(
            "/api/auth/registration-status",
            get(registration_status)
                .head(method_not_allowed)
                .fallback(method_not_allowed),
        )
        .layer(middleware::map_response(security_headers))
        .with_state(pool)
}

async fn registration_status(State(pool): State<PgPool>) -> Response {
    let result: Result<RegistrationStatus, Error> = async {
        let mut transaction = pool.begin().await?;
        // The preference and the first-account decision must describe the
        // same committed state even if an administrator signs up concurrently.
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let allowed = galaris_params::registration_enabled(&mut transaction).await?;
        let status = galaris_user::registration::status(&mut transaction, allowed).await?;
        transaction.commit().await?;
        Ok(status)
    }.await;
    let mut response = match result {
        Ok(status) => Json(status).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
