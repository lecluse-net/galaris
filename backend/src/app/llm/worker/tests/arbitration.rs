use super::*;
use crate::app::llm::store::InferenceAction;
use tokio::sync::{Semaphore, mpsc};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_provider_waiters_rotate_requesters_and_follow_live_capacity() {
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
    let _ = rustls::crypto::ring::default_provider().install_default();
    let gates = Arc::new(Semaphore::new(0));
    let block = gates.clone();
    let (observed, mut arrivals) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let block = block.clone();
            let observed = observed.clone();
            async move {
                observed
                    .send(body["messages"][0]["content"].as_str().unwrap().to_string())
                    .unwrap();
                block.acquire().await.unwrap().forget();
                answer("fixture-shared")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let marker = Uuid::new_v4().simple().to_string();
    let users: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true),($2,'synthetic',true) RETURNING id",
    )
    .bind(format!("a{marker}@example.invalid"))
    .bind(format!("b{marker}@example.invalid"))
    .fetch_all(&pool)
    .await
    .unwrap();
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id")
        .bind(&marker).bind(endpoint).fetch_one(&pool).await.unwrap();
    let models:Vec<i32>=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'fixture-shared','Model A',1,1),($1,$3,'fixture-shared-b','Model B',1,1) RETURNING id")
        .bind(provider).bind(format!("a{marker}")).bind(format!("b{marker}")).fetch_all(&pool).await.unwrap();
    let store = InferenceStore::new(pool.clone());
    let mut tasks = tokio::task::JoinSet::new();
    for (name, user, model) in [
        ("A:current", 0, 0),
        ("A:next", 0, 0),
        ("B:first", 1, 1),
        ("A:cancel", 0, 0),
    ] {
        let id = Uuid::new_v4();
        let request = InferenceRequest {
            run_id: id,
            llm_id: models[model],
            origin: InferenceOrigin::Standalone,
            prompt: name.to_owned(),
            system_prompt: String::new(),
            history: vec![],
            parameters: ModelParameters::default(),
            output: Output::Text,
            purpose: "inference.fixture".into(),
            deadline_seconds: Some(20.),
        };
        let authority = InferenceAuthority {
            requester_user_id: Some(users[user]),
            authenticated_direct: true,
            ..Default::default()
        };
        store
            .create(id, &json!(request), &authority, false)
            .await
            .unwrap();
        let db = pool.clone();
        tasks.spawn(async move {
            execute(
                id,
                &InferenceStore::new(db.clone()),
                &db,
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        });
        if name == "A:current" {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), arrivals.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                name
            );
        } else {
            tokio::time::timeout(Duration::from_secs(3), async {
                while store.read(id).await.unwrap().status != InferenceState::Running {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            if name == "A:cancel" {
                store
                    .command(id, InferenceAction::Stop, Uuid::new_v4(), None)
                    .await
                    .unwrap();
            } else {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
    }
    assert!(arrivals.try_recv().is_err());
    gates.add_permits(1);
    let next = tokio::time::timeout(Duration::from_secs(5), arrivals.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        next, "B:first",
        "a requester that just consumed the single slot must yield to another requester"
    );
    assert!(arrivals.try_recv().is_err());
    sqlx::query("UPDATE llm_providers SET max_concurrent_calls=4 WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), arrivals.recv())
            .await
            .unwrap()
            .unwrap(),
        "A:next"
    );
    gates.add_permits(2);
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(join) = tasks.join_next().await {
            join.unwrap()
        }
    })
    .await
    .unwrap();
    assert!(arrivals.try_recv().is_err());
    let permits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_provider_permits WHERE provider_id=$1")
            .bind(provider)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(permits, 0);
    let accounted: (i64, i64) = sqlx::query_as(
        "SELECT count(*), coalesce(sum(total_tokens),0) FROM llm_calls WHERE llm_id = ANY($1)",
    )
    .bind(models)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        accounted,
        (3, 30),
        "a cancelled waiter must not start a billable call"
    );
    server.abort();
}
