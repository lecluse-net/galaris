//! Keep the real Work handoff and Claude gateway. Only the model upstream
//! is local to the test, with a different wire protocol from dispatch.
use super::{
    Arc, AtomicUsize, Encryption, Json, OBSERVED, Ordering, PgPool, Router, State, Uuid, Value,
    embedded_anthropic, json, post,
};
use axum::{http::HeaderMap, response::IntoResponse};

pub(super) const MODEL: &str = embedded_anthropic::fixture::EXECUTOR;
pub(super) const KEY: &str = "synthetic-goal-execution-key";

pub(in crate::app::goal) async fn install(
    pool: &PgPool,
    upstream: &str,
    encryption: &Encryption,
) -> Result<i32, sqlx::Error> {
    let fixture = Uuid::new_v4().simple();
    sqlx::query_scalar(
        "WITH provider AS (
            INSERT INTO llm_providers(name,catalog_code,base_url,api_key,max_concurrent_calls)
            VALUES($1,'anthropic-api',$2,$3,1) RETURNING id
         )
         INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         SELECT id,$4,$5,'Synthetic Goal executor',2,3 FROM provider RETURNING id",
    )
    .bind(format!("Synthetic Goal executor {fixture}"))
    .bind(upstream)
    .bind(encryption.encrypt(KEY))
    .bind(format!("goal-executor-{fixture}"))
    .bind(MODEL)
    .fetch_one(pool)
    .await
}

pub(in crate::app::goal) fn provider(calls: Arc<AtomicUsize>) -> Router {
    Router::new()
        .route("/v1/messages", post(reply))
        .route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":11})) }))
        .with_state(calls)
}

async fn reply(
    State(calls): State<Arc<AtomicUsize>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["x-api-key"], KEY);
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    let step = calls.fetch_add(1, Ordering::SeqCst);
    embedded_anthropic::fixture::message(
        MODEL,
        step as u64,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":OBSERVED}),
        "end_turn",
        (11, 4),
    )
}
