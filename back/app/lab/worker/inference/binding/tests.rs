use super::*;
use crate::app::{
    harness::contracts::Output,
    llm::{
        fixture_catalog,
        store::{InferenceState, InferenceStore},
        worker,
    },
};
use axum::{Json, Router, routing::post};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_decision_preserves_correlation_and_rejects_replaced_lease() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    fixture_catalog::with_catalog_slot(&pool, "openrouter", exercise(&pool)).await;
}

async fn exercise(pool: &PgPool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let app = Router::new().route("/api/alpha/decisions",post(move |Json(body):Json<Value>| {
        let observed = observed.clone();
        async move {
            observed.fetch_add(1,Ordering::SeqCst);
            assert_eq!(body["model"],"lab-decision");
            Json(json!({
                "id":"synthetic-lab-call","model":"lab-decision",
                "answers":{"route":{"choice":"go","probabilities":{"go":0.8,"wait":0.2},"confidence":0.8}},
                "usage":{"input_tokens":8,"output_tokens":2,"cost":0.02}
            }))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let run_id = Uuid::new_v4();
    let name = format!("lab-decision-{}", run_id.simple());
    let requester:i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
        .bind(format!("{name}@example.invalid")).fetch_one(pool).await.unwrap();
    let model:i32 = sqlx::query_scalar(
        "WITH provider AS (
            INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
            VALUES($1,'openrouter','openai_compatible',$2,'synthetic-lab-key') RETURNING id)
         INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         SELECT id,$1,'lab-decision','Synthetic decision','decision','[\"decision\"]' FROM provider RETURNING id")
        .bind(&name).bind(base).fetch_one(pool).await.unwrap();
    let (snapshot, _) = binding_model(&mut *pool.acquire().await.unwrap(), model, "dispatcher")
        .await
        .unwrap()
        .unwrap();
    let token = Uuid::new_v4();
    let case = Uuid::new_v4();
    let frozen = json!({"id":case,"repetition":1});
    sqlx::query(
        "WITH dataset AS (INSERT INTO lab_evaluation_datasets(id,name,mechanism,created_by)
            VALUES(gen_random_uuid(),$1,'dispatcher',$2) RETURNING id),
         item AS (INSERT INTO lab_evaluation_cases(id,dataset_id,name)
            SELECT $3,id,'Synthetic case' FROM dataset RETURNING dataset_id)
         INSERT INTO lab_evaluation_runs(id,dataset_id,created_by,llm_id,llm_snapshot,case_snapshots,
            status,total_cases,lease_token,lease_expires_at)
         SELECT $4,dataset_id,$2,$5,$6,$7,'running',1,$8,now()+interval '10 minutes' FROM item")
        .bind(&name).bind(requester).bind(case).bind(run_id).bind(model).bind(&snapshot)
        .bind(json!([frozen])).bind(token).execute(pool).await.unwrap();
    let run = RunClaim {
        run_id,
        token,
        mechanism: "dispatcher".into(),
        phase: "execution".into(),
        created_by: Some(requester),
        llm_id: Some(model),
        llm_snapshot: Some(snapshot),
        case_snapshot: Some(frozen),
        ..Default::default()
    };
    let store = InferenceStore::new(pool.clone());
    for stale in [false, true] {
        let questions = serde_json::from_value(json!({
            "route":{"instructions":"Decide whether to proceed.","criteria":{"go":"Proceed","wait":"Hold"}}
        })).unwrap();
        let mut request = super::super::request(
            &run,
            "Classify the synthetic request.",
            "Choose an available route.",
            Output::Decision { questions },
        );
        let id = request.run_id;
        let mut tx = pool.begin().await.unwrap();
        let (stored, authority) = prepare(&mut tx, &run, &mut request).await.unwrap();
        submit_owned_in(&store, &mut tx, id, &stored, &authority, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        if stale {
            // Same valid lease. Neither a lost MCP grant nor a model substitution
            // should survive the physical admission check.
            let mut probe = pool.begin().await.unwrap();
            assert!(
                authorize_inference(&mut probe, id, &request, &authority)
                    .await
                    .unwrap()
            );
            sqlx::query(
                "UPDATE lab_evaluation_runs SET requester_action='lab_run_start',
                        requester_agent_id=NULL WHERE id=$1",
            )
            .bind(run_id)
            .execute(&mut *probe)
            .await
            .unwrap();
            assert!(
                !authorize_inference(&mut probe, id, &request, &authority)
                    .await
                    .unwrap()
            );
            sqlx::query(
                "UPDATE lab_evaluation_runs SET requester_action=NULL,
                        llm_snapshot=llm_snapshot-'binding' WHERE id=$1",
            )
            .bind(run_id)
            .execute(&mut *probe)
            .await
            .unwrap();
            assert!(
                !authorize_inference(&mut probe, id, &request, &authority)
                    .await
                    .unwrap()
            );
            probe.rollback().await.unwrap();
            sqlx::query("UPDATE lab_evaluation_runs SET lease_token=gen_random_uuid() WHERE id=$1")
                .bind(run_id)
                .execute(pool)
                .await
                .unwrap();
        }
        Box::pin(worker::execute(
            id,
            &store,
            pool,
            None,
            &CancellationToken::new(),
        ))
        .await
        .unwrap();
        let outcome = store.read(id).await.unwrap();
        assert!(matches_owned_input(&outcome.request, &stored));
        let attempt = &outcome.attempts[0];
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{:?}", attempt.result);
        if stale {
            assert_eq!(outcome.status, InferenceState::Failed);
            assert!(attempt.call_ids.is_empty());
        } else {
            assert_eq!(
                outcome.status,
                InferenceState::Completed,
                "{:?}",
                attempt.result
            );
            assert_eq!(attempt.call_ids.len(), 1);
            let trace: (String, i32) = sqlx::query_as(
                "SELECT correlation_ref,requester_user_id FROM llm_calls WHERE id=$1",
            )
            .bind(attempt.call_ids[0])
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(
                trace,
                (
                    format!("lab://run/{run_id}/candidate/{case}/1/{token}"),
                    requester
                )
            );
        }
    }
    sqlx::query("DELETE FROM lab_evaluation_datasets WHERE name=$1")
        .bind(&name)
        .execute(pool)
        .await
        .unwrap();
    server.abort();
}
