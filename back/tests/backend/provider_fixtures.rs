//! Shared synthetic accounts, provider HTTP requests and metered model calls.
use crate::app::inference::contracts::{
    InferenceOrigin, InferenceRequest, ModelParameters, Output,
};
pub(crate) use crate::app::inference::worker::tests::stream_answer;
use crate::app::inference::{
    store::{InferenceAuthority, InferenceStore},
    worker::execute,
};
use crate::core::http::AppState;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

pub(crate) async fn token(pool: &PgPool, name: &str, manager: bool) -> (i32, String) {
    let marker = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("inference-{name}-{marker}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("inference-{name}-{marker}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='LLM_API_ACCESS' OR ($2 AND code='AGENT_MANAGE_ALL')",
    )
    .bind(role)
    .bind(manager)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_{name}_{marker}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic inference test','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

pub(crate) async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

/// Hold the assignment or registry fence until the authenticated writer queues, then
/// revoke its exact privilege before the mutation can acquire the fence.
pub(crate) async fn deny_queued_writer(
    pool: &PgPool,
    user: i32,
    privilege: &str,
    fence: &'static str,
    request: reqwest::RequestBuilder,
) {
    let mut tx = pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query(fence).execute(&mut *tx).await.unwrap();
    let update = tokio::spawn(async move { json_response(request, StatusCode::FORBIDDEN).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let queued: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='advisory' AND NOT granted
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            if queued {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the authenticated HTTP write must reach the held fence");
    let (role, grant): (i32, i32) = sqlx::query_as(
        "DELETE FROM public.role_privileges rp USING public.assignments a, public.privileges p
         WHERE rp.role_id=a.role_id AND rp.privilege_id=p.id AND a.user_id=$1 AND p.code=$2
         RETURNING rp.role_id,rp.privilege_id",
    )
    .bind(user)
    .bind(privilege)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    update.await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) VALUES ($1,$2)")
        .bind(role)
        .bind(grant)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn priced_call(state: &AppState, user: i32, llm_id: i32) {
    let run_id = Uuid::new_v4();
    let request = InferenceRequest {
        run_id,
        llm_id,
        origin: InferenceOrigin::Standalone,
        prompt: "Synthetic price check".into(),
        system_prompt: String::new(),
        history: vec![],
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "inference.fixture".into(),
        deadline_seconds: Some(10.0),
    };
    let authority = InferenceAuthority {
        requester_user_id: Some(user),
        authenticated_direct: true,
        ..Default::default()
    };
    let store = InferenceStore::new(state.pool.clone());
    crate::app::inference::submission::submit_owned(
        &store,
        run_id,
        &json!(request),
        &authority,
        false,
    )
    .await
    .unwrap();
    execute(run_id, &store, &state.pool, None, &state.shutdown)
        .await
        .unwrap();
}

pub(crate) async fn completed_costs(pool: &PgPool, model: i32) -> Vec<(i32, f64, f64)> {
    sqlx::query_as(
        "SELECT total_tokens, round(cost::numeric,9)::float8, (usage#>>'{_galaris_cost,input_rate}')::float8
         FROM public.llm_calls WHERE llm_id=$1 AND status='completed' ORDER BY started_at"
    ).bind(model).fetch_all(pool).await.unwrap()
}

/// Route the real provider through the local Hub and inference endpoints.
pub(crate) fn huggingface_route(
    origin: &url::Url,
    model: &str,
    token: &str,
) -> impl crate::app::inference::embedding::EmbeddingRoute + use<> {
    crate::bridge::huggingface::HuggingFaceEmbeddings::fixture(
        model.into(),
        token,
        crate::app::inference::transport::provider_transport().unwrap(),
        origin,
    )
}
