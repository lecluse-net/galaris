use std::sync::atomic::AtomicBool;

use axum::{extract::Request, middleware::Next, response::Response};

use super::*;
use crate::app::llm::fixture_catalog::with_catalog_slot;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_agentic_dispatch_exec_and_retry_are_independent_of_origin() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let exercise = Box::pin(run_forced_claude_work("standard", Journey::Dispatched));
    with_catalog_slot(&pool, "openrouter", with_catalog_slot(&pool, "fireworks", exercise)).await;
}

pub(super) async fn configure(tx: &mut sqlx::PgConnection, profile: i32, url: &str) {
    sqlx::query(
        r#"WITH provider AS (
             INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
             VALUES($1,'openrouter','openai_compatible',$2,'synthetic-decision-key') RETURNING id
           ), model AS (
             INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
             SELECT id,$1,'synthetic-decision','Synthetic decision','decision','["decision"]'
             FROM provider RETURNING id
           )
           UPDATE llm_profiles SET decision_llm_id=model.id,text_standard_reasoning_effort='high'
           FROM model WHERE llm_profiles.id=$3"#,
    )
    .bind(format!("dispatch-{}", Uuid::new_v4().simple()))
    .bind(format!("{}/api/v1", url.trim_end_matches("/v1")))
    .bind(profile)
    .execute(tx)
    .await
    .unwrap();
}

pub(super) async fn decide(Json(body): Json<Value>) -> Json<Value> {
    assert!(body["state"].as_str().unwrap().contains(PROMPT));
    let mut answers = json!({"dispatch":{"choice":"EXEC:standard"},
        "language":{"choice":"en"},"organization":{"choice":"tracked"}});
    if body["questions"]["work"].is_object() {
        answers["work"] = json!({"choice":"0"});
    }
    Json(json!({"model":"synthetic-decision","id":"synthetic-decision-receipt",
        "answers":answers,"usage":{"input_tokens":8,"output_tokens":2,"cost":0.01}}))
}

// Simulate a gateway rejection before the first physical call. The retry
// goes through the actual gateway and the translated provider catalogue.
pub(super) fn gateway(reject: Arc<AtomicBool>) -> Router<AppState> {
    embedded_anthropic::routes().layer(axum::middleware::from_fn_with_state(
        reject, reject_turn,
    ))
}

async fn reject_turn(
    State(reject): State<Arc<AtomicBool>>,
    request: Request,
    next: Next,
) -> Response {
    if request.uri().path().ends_with("/messages") && reject.load(Ordering::SeqCst) {
        return (StatusCode::BAD_REQUEST, Json(json!({"type":"error","error":{
            "type":"invalid_request_error","message":"Synthetic gateway rejection"
        }}))).into_response();
    }
    next.run(request).await
}

async fn check_pending_effect(pool: &PgPool, work: Uuid, revision: i32) {
    let mut tx = pool.begin().await.unwrap();
    let user = sqlx::query_scalar(
        "UPDATE work_attempts a SET data=a.data || '{\"native_pending_effect\":true}'::jsonb
         FROM work w WHERE w.id=$1 AND a.work_id=w.id AND a.attempt_number=w.attempt_count
         RETURNING w.requester_user_id",
    )
    .bind(work)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let scope = Scope { user, global: false };
    let result = native_text::retry::enqueue(&mut tx, scope, None, work, revision).await;
    assert!(matches!(result, Err(LaunchError::Unsupported)), "{result:?}");
    tx.rollback().await.unwrap();
}

pub(super) async fn journey(
    pool: &PgPool, client: &reqwest::Client, base: &str, agent: i32, bearer: &str,
    key: &Arc<Encryption>, reject: &AtomicBool,
) {
    sqlx::query("INSERT INTO work(id,agent_id,requester_user_id,label,status,ai,cost)
                 SELECT gen_random_uuid(),id,user_id,'Related synthetic report','ERROR',true,0
                 FROM agents WHERE id=$1")
        .bind(agent).execute(pool).await.unwrap();
    let stop = CancellationToken::new();
    let inference = tokio::spawn(worker::serve(pool.clone(), Some(key.clone()), stop.clone()));
    for automatic in [false, true] {
        for fail in [false, true] {
            reject.store(fail, Ordering::SeqCst);
            let work = start_agentic_work(pool, key, agent, &format!("<p>{PROMPT}</p>"), automatic).await;
            let url = format!("{base}/{work}");
            if fail {
                let failed = terminal_work(client, &url, bearer).await;
                assert_eq!(failed["status"], "ERROR", "{failed}");
                assert_eq!(failed["execution_result"]["metadata"]["inference_status"], "failed", "{failed}");
                check_pending_effect(pool, work, serde_json::from_value(failed["revision"].clone()).unwrap()).await;
                reject.store(false, Ordering::SeqCst);
                let retry = || client.post(format!("{url}/retry")).bearer_auth(bearer)
                    .json(&json!({"expected_revision":failed["revision"]}));
                response(retry(), StatusCode::OK).await;
                assert_eq!(retry().send().await.unwrap().status(), StatusCode::CONFLICT);
            }
            let done = terminal_work(client, &url, bearer).await;
            assert_eq!(done["status"], "SUCCESS", "{done}");
            assert_eq!(done["dispatch_result"]["decision"]["organization"], "tracked", "{done}");
            assert_eq!(done["execution_result"]["result"], ANSWER);
            let evidence: (bool, bool, i64, i64) = sqlx::query_as(
                "SELECT w.ai=$2 AND (w.data ? 'calendar_trigger_id')=$2,
                        (a.id=p.id OR (p.status='ERROR' AND a.data->'native_retry_of'=to_jsonb(p.id)
                          AND a.data#>'{native_text,claim,run_id}'=p.data#>'{native_text,claim,run_id}'
                          AND a.data#>'{agent_run,retry_dispatch}'=w.dispatch_result#>'{decision_inference,inference_id}')),
                        (SELECT count(*) FROM llm_calls WHERE work_id=w.id AND purpose='agent.dispatch'),
                        (SELECT count(*) FROM llm_calls WHERE work_id=w.id AND purpose='agent.exec')
                 FROM work w JOIN work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
                 JOIN work_attempts p ON p.work_id=w.id AND p.attempt_number=2
                 WHERE w.id=$1 AND a.attempt_number=$3 AND a.status='SUCCESS'",
            ).bind(work).bind(automatic).bind(if fail { 3 } else { 2 })
                .fetch_one(pool).await.unwrap();
            assert_eq!(evidence, (true, true, 1, 1));
        }
    }
    stop.cancel();
    inference.await.unwrap();
}
