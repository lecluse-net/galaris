use std::sync::{Mutex, atomic::AtomicBool};

use tokio::sync::Semaphore;

use super::*;

const STANDARD: &str = "fixture-exec-standard";
const HIGH: &str = "fixture-exec-high";
const ANSWER: &str = "The synthetic execution is complete.";

struct Provider {
    started: Semaphore,
    release: Semaphore,
    models: Mutex<Vec<String>>,
    refuse: AtomicBool,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Attempt {
    id: Uuid,
    lease_token: Uuid,
    number: i32,
    phase: String,
    status: String,
    cost: f64,
    data: Value,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Receipt {
    purpose: String,
    model: i32,
    complete: bool,
    attempt: Uuid,
    lease: Uuid,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_explicit_exec_uses_its_effort_and_keeps_one_durable_call() {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let key = Uuid::new_v4().simple().to_string();
    let key = &key[..24];
    let (owner, email) = user(&pool, &format!("exec-owner-{key}"), "en").await;
    let (other, other_email) = user(&pool, &format!("exec-other-{key}"), "en").await;
    let editor = role(&pool, &format!("exec-editor-{key}")).await;
    let reader = role(&pool, &format!("exec-reader-{key}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'
         UNION ALL SELECT $2,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(editor)
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true),($3,$2,true),($1,$4,false)")
        .bind(owner).bind(editor).bind(other).bind(reader)
        .execute(&pool)
        .await
        .unwrap();

    let provider = Arc::new(Provider {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        models: Mutex::new(Vec::new()),
        refuse: AtomicBool::new(false),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream_app = Router::new()
        .route("/v1/chat/completions", post(model))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream_app).await.unwrap() });
    let [standard_provider, high_provider] = [
        seed_provider(
            &pool,
            owner,
            &upstream_url,
            &format!("Synthetic explicit standard {key}"),
        )
        .await,
        seed_provider(
            &pool,
            owner,
            &upstream_url,
            &format!("Synthetic explicit high {key}"),
        )
        .await,
    ];
    let standard = seed_model(&pool, standard_provider, key, STANDARD).await;
    let high = seed_model(&pool, high_provider, key, HIGH).await;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
            (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic explicit execution',now(),now(),$2,$3) RETURNING id",
    )
    .bind(format!("explicit-exec-profile-{key}"))
    .bind(standard)
    .bind(high)
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Explicit executor','internal',$4) RETURNING id",
    )
    .bind(format!("explicit-exec-agent-{key}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&pool)
    .await
    .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let other_token = token(other, &other_email, editor, &signing_key);
    let owner_token = token(owner, &email, editor, &signing_key);
    let reader_token = token(owner, &email, reader, &signing_key);
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let work_worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption),
        shutdown.clone(),
    ));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let create = |effort: Option<&str>| {
        client.post(&base).bearer_auth(&owner_token)
            .header(CONTENT_TYPE,"application/json")
            .header("X-Editorial-Profile-Version","1")
            .body(json!({
                "label":"Synthetic explicit execution","objective":"<p>Answer the synthetic explicit work in text.</p>",
                "agent_id":agent,"forced_route":"EXEC","forced_effort":effort,
            }).to_string())
    };
    assert_eq!(
        create(None).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let private_draft = response(create(Some("high")), StatusCode::CREATED).await;
    let private_work: Uuid = serde_json::from_value(private_draft["id"].clone()).unwrap();
    let private_url = format!("{base}/{private_work}/run");
    set_provider_owner(&pool, high_provider, other).await;
    let rejected = client
        .post(&private_url)
        .bearer_auth(&owner_token)
        .send()
        .await;
    set_provider_owner(&pool, high_provider, owner).await;
    assert_eq!(rejected.unwrap().status(), StatusCode::CONFLICT);
    let unchanged = response(
        client
            .get(format!("{base}/{private_work}/full"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(unchanged["status"], "CREATE");
    assert_eq!(unchanged["revision"], private_draft["revision"]);
    assert!(attempts(&pool, private_work).await.is_empty());
    assert!(receipts(&pool, private_work).await.is_empty());
    assert_eq!(physical_calls(&pool, private_work).await, 0);
    assert!(provider.models.lock().unwrap().is_empty());

    for (number, (requested, selected, model_name, profile_effort, fallback)) in [
        ("standard", standard, STANDARD, "standard", false),
        ("high", high, HIGH, "high", false),
        ("high", standard, STANDARD, "standard", true),
    ]
    .into_iter()
    .enumerate()
    {
        if fallback {
            sqlx::query("UPDATE public.llm_profiles SET text_high_llm_id=NULL WHERE id=$1")
                .bind(profile)
                .execute(&pool)
                .await
                .unwrap();
        }
        let draft = response(create(Some(requested)), StatusCode::CREATED).await;
        assert_eq!(draft["status"], "CREATE");
        assert_eq!(draft["forced_route"], "EXEC");
        assert_eq!(draft["forced_effort"], requested);
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let run_url = format!("{base}/{work}/run");
        assert_eq!(
            client.post(&run_url).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .post(&run_url)
                .bearer_auth(&other_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(attempts(&pool, work).await.is_empty());
        let launch = response(
            client.post(&run_url).bearer_auth(&owner_token),
            StatusCode::OK,
        )
        .await;
        assert_eq!(launch["id"], json!(work));
        assert_eq!(launch["status"], "EXEC");
        assert_dispatch(&launch, requested);

        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("explicit EXEC reached the proper provider")
            .unwrap()
            .forget();
        let before = attempts(&pool, work).await;
        let [dispatch, execution] = before.as_slice() else {
            panic!("expected a policy decision and an active execution: {before:?}")
        };
        assert_eq!(
            (
                dispatch.number,
                dispatch.phase.as_str(),
                dispatch.status.as_str(),
                dispatch.cost
            ),
            (1, "CREATE", "SUCCESS", 0.0)
        );
        assert_eq!(
            (
                execution.number,
                execution.phase.as_str(),
                execution.status.as_str()
            ),
            (2, "DISPATCH", "CLAIMED")
        );
        assert_ne!(dispatch.lease_token, execution.lease_token);
        assert_eq!(execution.data["agent_run"]["model_id"], selected);
        assert_eq!(execution.data["agent_run"]["effort"], requested);
        assert_eq!(
            execution.data["agent_run"]["executor_profile_effort"],
            profile_effort
        );
        let repeated = response(
            client.post(&run_url).bearer_auth(&owner_token),
            StatusCode::OK,
        )
        .await;
        assert_eq!(repeated["id"], json!(work));
        assert_eq!(repeated["status"], "EXEC");
        assert_eq!(attempts(&pool, work).await, before);
        assert_eq!(
            provider
                .models
                .lock()
                .unwrap()
                .as_slice()
                .get(number)
                .unwrap(),
            model_name
        );
        assert_eq!(provider.models.lock().unwrap().len(), number + 1);
        provider.release.add_permits(1);

        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let work = response(
                    client
                        .get(format!("{base}/{work}/full"))
                        .bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                if matches!(work["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break work;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("explicit EXEC reached a terminal result");
        assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
        assert_eq!(outcome["effort"], requested);
        assert_dispatch(&outcome, requested);
        let result = &outcome["execution_result"];
        assert_eq!(result["result"], ANSWER);
        assert_eq!(result["metadata"]["model_id"], selected);
        assert_eq!(result["metadata"]["model_fallback_used"], fallback);
        for cost in [&outcome["cost"], &result["cost"]] {
            assert!(
                (cost.as_f64().unwrap() - 0.013).abs() < 1e-9,
                "unexpected cost {cost}"
            );
        }
        let journal = receipts(&pool, work).await;
        assert_eq!(
            journal,
            [Receipt {
                purpose: "agent.exec".to_owned(),
                model: selected,
                complete: true,
                attempt: execution.id,
                lease: execution.lease_token,
            }]
        );
        assert_eq!(physical_calls(&pool, work).await, 1);
        let after = attempts(&pool, work).await;
        assert_eq!(after.len(), 2);
        assert_eq!(after[0], *dispatch);
        assert_eq!(after[1].id, execution.id);
        assert_eq!(after[1].lease_token, execution.lease_token);
        assert_eq!(after[1].status, "SUCCESS");
    }
    assert_eq!(*provider.models.lock().unwrap(), [STANDARD, HIGH, STANDARD]);

    let draft = response(create(Some("standard")), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    let url = format!("{base}/{work}");
    let retry = |token: &str, revision: &Value| {
        client
            .post(format!("{url}/retry"))
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"expected_revision":revision}).to_string())
    };
    let wait = |status: &'static str| {
        let url = url.clone();
        let client = client.clone();
        let token = owner_token.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let projection = response(
                        client.get(format!("{url}/full")).bearer_auth(&token),
                        StatusCode::OK,
                    )
                    .await;
                    if projection["status"] == status {
                        break projection;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("expected Work state {status}"))
        }
    };
    let opened = response(
        client.post(format!("{url}/run")).bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert_eq!(
        retry(&owner_token, &opened["revision"])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    provider.refuse.store(true, Ordering::SeqCst);
    provider.release.add_permits(1);
    let failed = wait("ERROR").await;
    let historical = attempts(&pool, work).await;
    assert_eq!(historical.len(), 2);
    assert_eq!(historical[1].status, "ERROR");
    let failed_run = historical[1].data["native_text"]["inference_id"].clone();
    let failed_revision = &failed["revision"];
    assert_eq!(
        retry(&reader_token, failed_revision)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        retry(&other_token, failed_revision)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        retry(&owner_token, &opened["revision"])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    // A terminal status alone is not proof of released execution authority.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE public.work SET lease_token=$2,lease_owner='rust-task-text',
                     lease_expires_at=clock_timestamp()+interval '10 seconds' WHERE id=$1",
    )
    .bind(work)
    .bind(historical[1].lease_token)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        native_text::retry::enqueue(
            &mut tx,
            Scope {
                user: owner,
                global: false
            },
            work,
            failed_revision.as_i64().unwrap() as i32
        )
        .await,
        Err(LaunchError::Unsupported)
    ));
    tx.rollback().await.unwrap();

    // This execution path cannot reopen a Goal cycle or take over its retention.
    let goal = Uuid::new_v4();
    let document = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(document)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.documents
        (id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
        VALUES ($1,$1,'document','Synthetic Goal tracking','native',$1::uuid::text,
                'synthetic',$2,'<p>Synthetic tracking</p>')",
    )
    .bind(document)
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.goals(id,agent_id,status,title,description,tracking_document_id)
                 VALUES($1,$2,'PAUSED','Synthetic Goal','<p>Goal cannot be reopened here</p>',$3)",
    )
    .bind(goal)
    .bind(agent)
    .bind(document)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE public.work SET goal_id=$2 WHERE id=$1")
        .bind(work)
        .bind(goal)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        retry(&owner_token, failed_revision)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let linked: Option<Uuid> = sqlx::query_scalar(
        "UPDATE public.work SET goal_id=NULL WHERE id=$1 AND goal_id=$2 RETURNING id",
    )
    .bind(work)
    .bind(goal)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(linked, Some(work));

    let previous_limit: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.params SET value='1' WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let blocker = response(create(Some("standard")), StatusCode::CREATED).await;
    let blocker = blocker["id"].as_str().unwrap();
    response(
        client
            .post(format!("{base}/{blocker}/run"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();

    let (a, b) = tokio::join!(
        retry(&owner_token, failed_revision).send(),
        retry(&owner_token, failed_revision).send()
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let (accepted, repeated) = if a.status() == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(accepted.status(), StatusCode::OK, "{}", accepted.status());
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    let queued: Value = serde_json::from_str(&accepted.text().await.unwrap()).unwrap();
    assert_eq!(queued["id"], json!(work));
    assert_eq!(queued["status"], "DISPATCH");
    assert!(queued["execution_result"].is_null());
    assert!(queued["data"].get("native_retry").is_none());
    assert_eq!(queued["cost"], failed["cost"]);
    assert_eq!(queued["dispatch_result"], failed["dispatch_result"]);
    assert_eq!(
        retry(&owner_token, failed_revision)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );

    let queued_at = queued["updated_at"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let deferred: bool = sqlx::query_scalar(
                "SELECT status='DISPATCH' AND lease_token IS NULL
                    AND next_attempt_at>$2::text::timestamptz FROM public.work WHERE id=$1",
            )
            .bind(work)
            .bind(queued_at)
            .fetch_one(&pool)
            .await
            .unwrap();
            if deferred {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("retry remained deferred while the owner's only slot was in use");
    assert_eq!(attempts(&pool, work).await, historical);
    assert_eq!(physical_calls(&pool, work).await, 1);
    let held = response(
        client
            .post(format!("{url}/pause"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(held["paused"], true);
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let finished = response(
                client
                    .get(format!("{base}/{blocker}/full"))
                    .bearer_auth(&owner_token),
                StatusCode::OK,
            )
            .await;
            if finished["status"] == "SUCCESS" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the owner's slot was freed while the retry remained paused");
    assert_eq!(attempts(&pool, work).await, historical);
    let released = response(
        client
            .post(format!("{url}/resume"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(released["paused"], false);

    tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let restarted = attempts(&pool, work).await;
    assert_eq!(&restarted[..2], &historical);
    assert_eq!(restarted.len(), 3);
    assert_eq!(restarted[2].status, "CLAIMED");
    assert_ne!(restarted[2].lease_token, historical[1].lease_token);
    assert_ne!(restarted[2].data["native_text"]["inference_id"], failed_run);
    assert_eq!(
        restarted[2].data["native_retry_of"],
        json!(historical[1].id)
    );
    provider.release.add_permits(1);
    let resumed = wait("SUCCESS").await;
    assert_eq!(resumed["execution_result"]["result"], ANSWER);
    assert_eq!(receipts(&pool, work).await.len(), 2);
    assert_eq!(physical_calls(&pool, work).await, 2);
    sqlx::query(
        "UPDATE public.params SET value=$1 WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'",
    )
    .bind(previous_limit)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        retry(&owner_token, &resumed["revision"])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );

    shutdown.cancel();
    work_worker.await.unwrap();
    inference_worker.await.unwrap();
    server.abort();
    upstream.abort();
}

fn assert_dispatch(work: &Value, effort: &str) {
    let dispatch = &work["dispatch_result"];
    assert_eq!(dispatch["success"], true);
    assert_eq!(dispatch["decision"]["route"], "EXEC");
    assert_eq!(dispatch["decision"]["effort"], effort);
    assert_eq!(dispatch["decision"]["organization"], "direct");
    assert_eq!(dispatch["cost"].as_f64(), Some(0.0));
    assert!(dispatch["decision_inference"].is_null());
}

async fn attempts(pool: &PgPool, work: Uuid) -> Vec<Attempt> {
    sqlx::query_as(
        "SELECT id,lease_token,attempt_number AS number,phase,status,cost,data
         FROM public.work_attempts WHERE work_id=$1 ORDER BY attempt_number",
    )
    .bind(work)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn receipts(pool: &PgPool, work: Uuid) -> Vec<Receipt> {
    sqlx::query_as(
        "SELECT i.request->>'purpose' AS purpose, (i.request->>'llm_id')::integer AS model,
                COALESCE(c.purpose=i.request->>'purpose' AND c.llm_id=(i.request->>'llm_id')::integer
                     AND c.status='completed' AND i.status='completed' AND a.result IS NOT NULL
                     AND a.final_sequence IS NOT NULL, false) AS complete,
                (i.authority#>>'{origin_claim,claim,attempt_id}')::uuid AS attempt,
                (i.authority#>>'{origin_claim,lease_token}')::uuid AS lease
         FROM public.llm_inferences i
         LEFT JOIN public.llm_inference_attempts a ON a.inference_id=i.id
         LEFT JOIN public.llm_calls c ON c.inference_attempt_id=a.id AND c.work_id=$1
         WHERE i.authority->>'source_kind'='work' AND i.authority->>'source_id'=$1::text",
    ).bind(work).fetch_all(pool).await.unwrap()
}

async fn physical_calls(pool: &PgPool, work: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE work_id=$1")
        .bind(work)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn seed_provider(pool: &PgPool, owner: i32, url: &str, name: &str) -> i32 {
    sqlx::query_scalar("INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls,user_id) VALUES($1,$2,2,$3) RETURNING id")
        .bind(name).bind(url).bind(owner).fetch_one(pool).await.unwrap()
}

async fn set_provider_owner(pool: &PgPool, provider: i32, owner: i32) {
    let changed = sqlx::query("UPDATE public.llm_providers SET user_id=$2 WHERE id=$1")
        .bind(provider)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

async fn seed_model(pool: &PgPool, provider: i32, key: &str, name: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,$3,'Synthetic text model',1000,2000) RETURNING id",
    ).bind(provider).bind(format!("{name}-{key}")).bind(name).fetch_one(pool).await.unwrap()
}

async fn model(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = request["model"].as_str().unwrap();
    assert!(matches!(model, STANDARD | HIGH));
    assert!(request["tools"].is_null() || request["tools"] == json!([]));
    assert!(
        request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Answer the synthetic explicit work")
    );
    provider.models.lock().unwrap().push(model.to_owned());
    provider.started.add_permits(1);
    provider.release.acquire().await.unwrap().forget();
    if provider.refuse.swap(false, Ordering::SeqCst) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"Synthetic execution refused.","type":"invalid_request_error"}}))).into_response();
    }
    let chunk = json!({"id":"explicit_exec_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{"role":"assistant","content":ANSWER},"finish_reason":null}]});
    let end = json!({"id":"explicit_exec_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}
