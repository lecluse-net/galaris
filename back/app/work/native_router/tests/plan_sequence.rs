use std::sync::{Mutex, OnceLock};

use tokio::{sync::Semaphore, task::JoinHandle};

use super::*;

const FINAL_RESULT: &str = "Synthetic sequence final answer.";

struct LeafSpec {
    label: &'static str,
    objective: &'static str,
    result: &'static str,
    output_tokens: i32,
    cost: f64,
}

const STEPS: [LeafSpec; 4] = [
    LeafSpec {
        label: "Synthetic sequence draft",
        objective: "Produce the synthetic sequence draft.",
        result: "Synthetic draft evidence.",
        output_tokens: 3,
        cost: 0.013,
    },
    LeafSpec {
        label: "Synthetic sequence review",
        objective: "Review the synthetic sequence draft.",
        result: "Synthetic review evidence.",
        output_tokens: 5,
        cost: 0.017,
    },
    LeafSpec {
        label: "Synthetic sequence revision",
        objective: "Revise the synthetic sequence draft.",
        result: "Synthetic revision evidence.",
        output_tokens: 7,
        cost: 0.021,
    },
    LeafSpec {
        label: "Synthetic sequence verification",
        objective: "Verify both supplied synthetic markers in the sequence revision.",
        result: "Synthetic verification evidence.",
        output_tokens: 9,
        cost: 0.025,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Inspect,
    Dispatch,
    Planning,
    Milestone,
    Leaf(usize),
    Synthesis,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Success,
    Grouped,
    FailSecond,
    FailAfterUpdate,
    Closing,
    RetryClosing,
}

impl Outcome {
    fn closing(self) -> bool {
        matches!(self, Self::Closing | Self::RetryClosing)
    }

    fn tracked(self) -> Option<usize> {
        match self {
            Self::Grouped => Some(2),
            Self::FailAfterUpdate | Self::Closing => Some(1),
            _ => None,
        }
    }
}

struct Sequence {
    pool: PgPool,
    root: OnceLock<Uuid>,
    outcome: Outcome,
    first_started: Semaphore,
    release_first: Semaphore,
    middle_started: Semaphore,
    release_middle: Semaphore,
    observed: Mutex<Vec<Stage>>,
}

struct Fixture {
    sequence: Arc<Sequence>,
    models: (i32, i32, i32),
    previous_max_leaves: Option<Option<String>>,
    base: String,
    token: String,
    agent: i32,
    shutdown: CancellationToken,
    work_shutdown: CancellationToken,
    encryption: Arc<Encryption>,
    work_worker: JoinHandle<()>,
    inference_worker: JoinHandle<()>,
    server: JoinHandle<()>,
    upstream: JoinHandle<()>,
}

#[derive(sqlx::FromRow)]
struct Leaf {
    id: Uuid,
    label: String,
    status: String,
    paused: bool,
    lease_token: Option<Uuid>,
    cost: f64,
    data: Value,
    result: Option<Value>,
    attempts: i64,
    calls: i64,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_sequence_runs_ordered_leaves() {
    for outcome in [Outcome::Success, Outcome::Grouped] {
        successful_sequence(outcome).await;
    }
}

async fn successful_sequence(outcome: Outcome) {
    let mut fixture = Fixture::new(outcome).await;
    let root = fixture.start().await;
    let child_ids @ [first, second, third, fourth] = fixture.while_first_runs(root).await;
    if outcome == Outcome::Grouped {
        tokio::time::timeout(
            Duration::from_secs(25),
            fixture.sequence.middle_started.acquire(),
        )
        .await
        .expect("second group reached")
        .unwrap()
        .forget();
        fixture.work_shutdown.cancel();
        (&mut fixture.work_worker).await.unwrap();
        fixture.sequence.release_middle.add_permits(1);
        fixture.work_shutdown = fixture.shutdown.child_token();
        fixture.work_worker = tokio::spawn(native_text::serve(
            fixture.sequence.pool.clone(),
            Some(fixture.encryption.clone()),
            fixture.work_shutdown.clone(),
        ));
    }
    let work = fixture.terminal(root).await;
    assert_eq!(work["status"], "SUCCESS", "{work}");
    assert_eq!(work["plan"]["cursor"], json!(STEPS.len()));
    assert_eq!(work["execution_result"]["result"], FINAL_RESULT);
    let update_cost = if outcome == Outcome::Grouped {
        0.026
    } else {
        0.0
    };
    assert_cost(
        work["plan"]["accounted_child_cost"].as_f64().unwrap(),
        0.076 + update_cost,
    );
    assert_cost(work["cost"].as_f64().unwrap(), 0.113 + update_cost);
    assert_cost(
        work["execution_result"]["cost"].as_f64().unwrap(),
        0.087 + update_cost,
    );
    assert_eq!(
        work["execution_result"]["metadata"]["child_work_ids"],
        json!(child_ids)
    );
    let (low, standard, high) = fixture.models;
    let mut expected = vec![
        receipt(root, "agent.dispatch", low, "completed"),
        receipt(root, "agent.planning", high, "completed"),
        receipt(first, "agent.exec", standard, "completed"),
        receipt(second, "agent.exec", standard, "completed"),
        receipt(third, "agent.exec", standard, "completed"),
        receipt(fourth, "agent.exec", standard, "completed"),
        receipt(root, "agent.synthesis", high, "completed"),
    ];
    if outcome == Outcome::Grouped {
        expected.insert(4, receipt(third, "agent.exec", standard, "completed"));
        expected.insert(4, receipt(third, "agent.exec", standard, "completed"));
    }
    assert_eq!(
        receipts(
            &fixture.sequence.pool,
            &[root, first, second, third, fourth]
        )
        .await,
        expected
    );
    let leaves = leaves(&fixture.sequence.pool, root).await;
    assert_eq!(leaves.len(), STEPS.len());
    for (ordinal, (leaf, step)) in leaves.iter().zip(&STEPS).enumerate() {
        assert_eq!(leaf.result.as_ref().unwrap()["result"], step.result);
        if outcome == Outcome::Grouped && ordinal == 2 {
            assert_eq!((leaf.attempts, leaf.calls), (1, 3));
            assert_eq!(leaf.data["work_plan_revision"], 1);
            let milestones = leaf.data["work_plan"]["milestones"].as_array().unwrap();
            assert_eq!(milestones.len(), 1);
            assert_eq!(milestones[0]["key"], "revision");
            assert_eq!(milestones[0]["state"], "done");
            assert_eq!(
                leaf.result.as_ref().unwrap()["tools_used"],
                json!(["work_get", "work_update"])
            );
        } else {
            assert_eq!((leaf.attempts, leaf.calls), (1, 1));
        }
        if outcome == Outcome::Grouped {
            assert_eq!(leaf.data["plan_path"], json!([ordinal / 2, ordinal % 2]));
            if ordinal == 3 {
                assert_eq!(leaf.data["plan_root_steps"][1]["steps"][1]["item_count"], 2);
            }
            assert_eq!(
                leaf.data["plan_root_steps"][ordinal / 2]["steps"][ordinal % 2]["label"],
                step.label
            );
        } else {
            assert_eq!(leaf.data["plan_path"], json!([ordinal]));
        }
        assert_cost(
            leaf.cost,
            step.cost + if ordinal == 2 { update_cost } else { 0.0 },
        );
    }
    let mut stages = vec![
        Stage::Dispatch,
        Stage::Planning,
        Stage::Leaf(0),
        Stage::Leaf(1),
        Stage::Leaf(2),
        Stage::Leaf(3),
        Stage::Synthesis,
    ];
    if outcome == Outcome::Grouped {
        stages.insert(4, Stage::Milestone);
        stages.insert(4, Stage::Inspect);
    }
    assert_eq!(*fixture.sequence.observed.lock().unwrap(), stages);
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_sequence_failed_leaf_closes_unused_suffix() {
    for outcome in [
        Outcome::FailSecond,
        Outcome::FailAfterUpdate,
        Outcome::Closing,
    ] {
        failed_sequence(outcome).await;
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_plan_sequence_retries_failure_before_closing_report() {
    failed_sequence(Outcome::RetryClosing).await;
}

async fn failed_sequence(outcome: Outcome) {
    let fixture = Fixture::new(outcome).await;
    let updated = outcome.tracked().is_some();
    let closing = outcome.closing();
    let closing_cost = if closing { STEPS[3].cost } else { 0.0 };
    let update_cost = if updated { 0.013 } else { 0.0 };
    let root = fixture.start().await;
    let [first, second, third, fourth] = fixture.while_first_runs(root).await;
    let work = fixture.terminal(root).await;
    assert_eq!(work["status"], "ERROR", "{work}");
    assert_eq!(work["plan"]["cursor"], if closing { 3 } else { 1 });
    assert_eq!(work["plan"]["failure_work_id"], json!(second));
    assert_eq!(work["execution_result"]["success"], false);
    assert_cost(
        work["plan"]["accounted_child_cost"].as_f64().unwrap(),
        0.013 + update_cost + closing_cost,
    );
    let planning_cost = if closing { 0.013 } else { 0.026 };
    assert_cost(
        work["cost"].as_f64().unwrap(),
        planning_cost + 0.013 + update_cost + closing_cost,
    );
    assert_cost(
        work["execution_result"]["cost"].as_f64().unwrap(),
        0.013 + update_cost + closing_cost,
    );
    let leaves = leaves(&fixture.sequence.pool, root).await;
    let [completed, failed, suffix @ ..] = leaves.as_slice() else {
        panic!("the failed plan is missing its executed prefix")
    };
    assert_eq!(completed.status, "SUCCESS");
    assert_eq!(
        completed.result.as_ref().unwrap()["result"],
        STEPS[0].result
    );
    assert_cost(completed.cost, STEPS[0].cost);
    assert_eq!(failed.status, "ERROR");
    assert_eq!(failed.result.as_ref().unwrap()["success"], false);
    assert_eq!(
        (failed.attempts, failed.calls),
        (1, if updated { 2 } else { 1 })
    );
    assert_cost(failed.cost, update_cost);
    if updated {
        assert_eq!(failed.data["work_plan_revision"], 1);
        assert_eq!(
            failed.result.as_ref().unwrap()["failure"]["effects"],
            "possible"
        );
    }
    assert_eq!(
        suffix.iter().map(|leaf| leaf.id).collect::<Vec<_>>(),
        [third, fourth]
    );
    let unstarted = if closing {
        let last = &suffix[1];
        assert_eq!(last.status, "SUCCESS");
        assert_eq!((last.attempts, last.calls), (1, 1));
        assert!(
            work["execution_result"]["result"]
                .as_str()
                .unwrap()
                .contains(STEPS[3].result)
        );
        &suffix[..1]
    } else {
        suffix
    };
    for skipped in unstarted {
        assert_eq!(skipped.status, "ERROR");
        assert!(!skipped.paused);
        assert!(skipped.lease_token.is_none());
        assert_eq!(skipped.cost, 0.0);
        assert_eq!(skipped.data["plan_skipped"], true);
        assert_eq!(skipped.data["plan_skipped_after_work_id"], json!(second));
        let result = skipped.result.as_ref().expect("skipped execution result");
        assert_eq!(result["schema_version"], "galaris.execution-result/v1");
        assert_eq!(result["success"], false);
        assert_eq!(result["cost"].as_f64(), Some(0.0));
        assert_eq!((skipped.attempts, skipped.calls), (0, 0));
    }
    let unused: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_inferences
         WHERE authority->>'source_kind'='work' AND authority->>'source_id'=ANY($1)",
    )
    .bind(
        unstarted
            .iter()
            .map(|l| l.id.to_string())
            .collect::<Vec<_>>(),
    )
    .fetch_one(&fixture.sequence.pool)
    .await
    .unwrap();
    assert_eq!(unused, 0);
    let (low, standard, high) = fixture.models;
    let mut expected = vec![
        receipt(root, "agent.dispatch", low, "completed"),
        receipt(root, "agent.planning", high, "completed"),
        receipt(first, "agent.exec", standard, "completed"),
        receipt(second, "agent.exec", standard, "failed"),
    ];
    let mut stages = vec![
        Stage::Dispatch,
        Stage::Planning,
        Stage::Leaf(0),
        Stage::Leaf(1),
    ];
    if updated {
        let mut first_turn = receipt(second, "agent.exec", standard, "completed");
        first_turn.4 = Some("failed".into());
        expected.insert(3, first_turn);
        stages.insert(3, Stage::Milestone);
    }
    if closing {
        assert_eq!(work["forced_route"], "PLAN");
        assert!(work["dispatch_result"]["decision_inference"].is_null());
        expected.remove(0);
        stages.remove(0);
        expected.push(receipt(fourth, "agent.exec", standard, "completed"));
        stages.push(Stage::Leaf(3));
    }
    assert_eq!(
        receipts(
            &fixture.sequence.pool,
            &[root, first, second, third, fourth]
        )
        .await,
        expected
    );
    assert_eq!(*fixture.sequence.observed.lock().unwrap(), stages);
    if closing {
        let transport = provider_transport().unwrap();
        let retry = transport
            .inner()
            .unwrap()
            .post(format!("{}/{root}/retry", fixture.base))
            .bearer_auth(&fixture.token)
            .json(&json!({"expected_revision": work["revision"]}));
        if updated {
            // An acknowledged milestone must not silently run again.
            json_response(retry, StatusCode::CONFLICT).await;
            assert_eq!(*fixture.sequence.observed.lock().unwrap(), stages);
        } else {
            json_response(retry, StatusCode::OK).await;
            let current = fixture.terminal(root).await;
            assert_eq!(current["status"], "SUCCESS", "{current}");
            assert_eq!(current["execution_result"]["result"], FINAL_RESULT);
            assert!(current["plan"]["failure_work_id"].is_null());
            assert_cost(current["cost"].as_f64().unwrap(), 0.125);
            assert_cost(
                current["plan"]["accounted_child_cost"].as_f64().unwrap(),
                0.101,
            );
            let children = self::leaves(&fixture.sequence.pool, root).await;
            assert_eq!(children.len(), 4);
            for ((leaf, id), calls) in children
                .iter()
                .zip([first, second, third, fourth])
                .zip([1, 2, 1, 2])
            {
                assert_eq!(leaf.id, id);
                assert_eq!(leaf.status, "SUCCESS");
                assert_eq!((leaf.attempts, leaf.calls), (calls, calls));
                assert!(leaf.data["plan_skipped"].is_null());
            }
            stages.extend([
                Stage::Leaf(1),
                Stage::Leaf(2),
                Stage::Leaf(3),
                Stage::Synthesis,
            ]);
            assert_eq!(*fixture.sequence.observed.lock().unwrap(), stages);
        }
    }
    fixture.stop().await;
}

fn assert_cost(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

impl Fixture {
    async fn new(outcome: Outcome) -> Self {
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
        let previous_max_leaves = sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        set_max_leaves(&pool, Some(&STEPS.len().to_string())).await;
        let key = Uuid::new_v4().simple();
        let (owner, email) = user(&pool, &format!("sequence-owner-{key}"), "en").await;
        let role = role(&pool, &format!("sequence-editor-{key}")).await;
        sqlx::query(
            "INSERT INTO public.role_privileges (role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
        )
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();

        let sequence = Arc::new(Sequence {
            pool: pool.clone(),
            root: OnceLock::new(),
            outcome,
            first_started: Semaphore::new(0),
            release_first: Semaphore::new(0),
            middle_started: Semaphore::new(0),
            release_middle: Semaphore::new(0),
            observed: Mutex::new(Vec::new()),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let upstream_app = Router::new()
            .route("/v1/chat/completions", post(model))
            .with_state(sequence.clone());
        let upstream =
            tokio::spawn(async move { axum::serve(listener, upstream_app).await.unwrap() });
        let (agent, models) = seed_models(&pool, owner, &upstream_url, &key.to_string()).await;
        if outcome.tracked().is_some() {
            // These tools are available to the agent, but the text leaves
            // inherit no authority to explore its directory or contacts.
            for code in ["agent", "work", "contact"] {
                sqlx::query(
                    "INSERT INTO public.services(code,label,description,connection_schema)
                    VALUES($1,$1,'','{}') ON CONFLICT(code) DO NOTHING",
                )
                .bind(code)
                .execute(&pool)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO public.connections(service_id,agent_id,active)
                    SELECT id,$1,true FROM public.services WHERE code=$2",
                )
                .bind(agent)
                .bind(code)
                .execute(&pool)
                .await
                .unwrap();
            }
        }

        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
        let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
        let token = token(owner, &email, role, &signing_key);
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
        let work_shutdown = shutdown.child_token();
        let work_worker = tokio::spawn(native_text::serve(
            pool.clone(),
            Some(encryption.clone()),
            work_shutdown.clone(),
        ));
        let inference_worker = tokio::spawn(worker::serve(
            pool,
            Some(encryption.clone()),
            shutdown.clone(),
        ));
        Self {
            sequence,
            models,
            previous_max_leaves,
            base,
            token,
            agent,
            shutdown,
            work_shutdown,
            encryption,
            work_worker,
            inference_worker,
            server,
            upstream,
        }
    }

    async fn start(&self) -> Uuid {
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        let objective = if self.sequence.outcome.closing() {
            "<p>@plan Complete the synthetic ordered plan. Report verified markers even after failure.</p>"
        } else {
            "<p>Complete the synthetic ordered plan.</p>"
        };
        let draft = json_response(
            client
                .post(&self.base)
                .bearer_auth(&self.token)
                .header(CONTENT_TYPE, "application/json")
                .header("X-Editorial-Profile-Version", "1")
                .body(json!({"label":"Synthetic ordered plan", "objective":objective, "agent_id":self.agent}).to_string()),
            StatusCode::CREATED,
        )
        .await;
        let root = serde_json::from_value(draft["id"].clone()).unwrap();
        self.sequence.root.set(root).unwrap();
        json_response(
            client
                .post(format!("{}/{root}/run", self.base))
                .bearer_auth(&self.token),
            StatusCode::OK,
        )
        .await;
        root
    }

    async fn while_first_runs(&self, root: Uuid) -> [Uuid; STEPS.len()] {
        let started = tokio::time::timeout(
            Duration::from_secs(25),
            self.sequence.first_started.acquire(),
        )
        .await;
        let Ok(started) = started else {
            let state: (String, i32, Option<String>) = sqlx::query_as(
                "SELECT status::text,attempt_count,last_error FROM public.work WHERE id=$1",
            )
            .bind(root)
            .fetch_one(&self.sequence.pool)
            .await
            .unwrap();
            panic!(
                "First leaf did not reach provider, parent {state:?}, calls {:?}",
                self.sequence.observed.lock().unwrap()
            );
        };
        started.unwrap().forget();
        let leaves = leaves(&self.sequence.pool, root).await;
        assert_eq!(leaves.len(), STEPS.len());
        let first = &leaves[0];
        assert_eq!((&*first.label, &*first.status), (STEPS[0].label, "EXEC"));
        assert_eq!((first.attempts, first.calls), (1, 1));
        assert!(first.result.is_none());
        for (held, step) in leaves[1..].iter().zip(&STEPS[1..]) {
            assert_eq!(held.label, step.label);
            assert_held(held);
        }
        let expected = [Stage::Dispatch, Stage::Planning, Stage::Leaf(0)];
        let start = usize::from(self.sequence.outcome.closing());
        assert_eq!(*self.sequence.observed.lock().unwrap(), expected[start..]);
        let frozen_cap: Value = sqlx::query_scalar(
            "SELECT data#>'{agent_run,planning_limits,max_leaves}' FROM public.work_attempts
             WHERE work_id=$1 AND data#>>'{agent_run,work_step}'='planning'",
        )
        .bind(root)
        .fetch_one(&self.sequence.pool)
        .await
        .unwrap();
        assert_eq!(frozen_cap, json!(STEPS.len()));
        set_max_leaves(&self.sequence.pool, Some("1")).await;
        self.sequence.release_first.add_permits(1);
        std::array::from_fn(|index| leaves[index].id)
    }

    async fn terminal(&self, root: Uuid) -> Value {
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let work = json_response(
                    client
                        .get(format!("{}/{root}/full", self.base))
                        .bearer_auth(&self.token),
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
        .expect("the parent must reach its durable terminal result")
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.work_worker.await.unwrap();
        self.inference_worker.await.unwrap();
        self.server.abort();
        self.upstream.abort();
        if let Some(value) = self.previous_max_leaves {
            set_max_leaves(&self.sequence.pool, value.as_deref()).await;
        } else {
            sqlx::query("DELETE FROM public.params WHERE name='WORK_PLAN_MAX_LEAVES'")
                .execute(&self.sequence.pool)
                .await
                .unwrap();
        }
    }
}

async fn set_max_leaves(pool: &PgPool, value: Option<&str>) {
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('WORK_PLAN_MAX_LEAVES',$1)
         ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
    )
    .bind(value)
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_models(pool: &PgPool, owner: i32, url: &str, key: &str) -> (i32, (i32, i32, i32)) {
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls)
         VALUES($1,$2,2) RETURNING id",
    )
    .bind(format!("Synthetic ordered plan {key}"))
    .bind(url)
    .fetch_one(pool)
    .await
    .unwrap();
    let models: Vec<(i32, String)> = sqlx::query_as(
        "INSERT INTO public.llms
            (llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'sequence-low','Synthetic low',1000,2000),
               ($1,$3,'sequence-standard','Synthetic standard',1000,2000),
               ($1,$4,'sequence-high','Synthetic high',1000,2000) RETURNING id,llm_name",
    )
    .bind(provider)
    .bind(format!("sequence-low-{key}"))
    .bind(format!("sequence-standard-{key}"))
    .bind(format!("sequence-high-{key}"))
    .fetch_all(pool)
    .await
    .unwrap();
    let id = |wanted: &str| models.iter().find(|(_, name)| name == wanted).unwrap().0;
    let models = (
        id("sequence-low"),
        id("sequence-standard"),
        id("sequence-high"),
    );
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles
            (code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id,text_high_llm_id)
         VALUES($1,'Synthetic sequence',now(),now(),$2,$3,$4) RETURNING id",
    )
    .bind(format!("sequence-profile-{key}"))
    .bind(models.0)
    .bind(models.1)
    .bind(models.2)
    .fetch_one(pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Sequence','internal',$4) RETURNING id",
    )
    .bind(format!("sequence-agent-{key}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(pool)
    .await
    .unwrap();
    (agent, models)
}

async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn leaves(pool: &PgPool, root: Uuid) -> Vec<Leaf> {
    sqlx::query_as(
        "SELECT t.id,t.label,t.status::text,t.paused,t.lease_token,t.cost,t.data,t.execution_result AS result,
                (SELECT count(*) FROM public.work_attempts a WHERE a.work_id=t.id) AS attempts,
                (SELECT count(*) FROM public.llm_calls c WHERE c.work_id=t.id) AS calls
         FROM public.work t WHERE t.parent_id=$1 AND t.deleted_at IS NULL
         ORDER BY t.data->'plan_step' NULLS LAST,t.id",
    )
    .bind(root)
    .fetch_all(pool)
    .await
    .unwrap()
}

type Receipt = (Uuid, String, i32, String, Option<String>, bool);

fn receipt(work: Uuid, purpose: &str, model: i32, state: &str) -> Receipt {
    (
        work,
        purpose.into(),
        model,
        state.into(),
        Some(state.into()),
        true,
    )
}

async fn receipts(pool: &PgPool, work: &[Uuid]) -> Vec<Receipt> {
    sqlx::query_as(
        "SELECT c.work_id,c.purpose,c.llm_id,c.status::text,i.status::text,
                (a.result IS NOT NULL AND a.final_sequence IS NOT NULL)
         FROM public.llm_calls c
         LEFT JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
         LEFT JOIN public.llm_inferences i ON i.id=a.inference_id
         WHERE c.work_id=ANY($1)
         ORDER BY c.started_at,c.id",
    )
    .bind(work)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn leaf(step: &LeafSpec) -> Value {
    let LeafSpec {
        label, objective, ..
    } = step;
    json!({
        "requirement_ids":["demand"],"label":label,"objective":format!("<p>{objective}</p>"),
        "effort":"standard","tools":[],"steps":[],"item_count":1,
        "item_work":"substantial","collection":null,
    })
}

fn assert_held(leaf: &Leaf) {
    assert_eq!(leaf.status, "DISPATCH");
    assert!(leaf.paused);
    assert!(leaf.lease_token.is_none());
    assert_eq!((leaf.attempts, leaf.calls), (0, 0));
}

async fn assert_leaf_context(sequence: &Sequence, ordinal: usize, messages: &[Value]) {
    let root = *sequence.root.get().unwrap();
    let current = leaves(&sequence.pool, root).await;
    assert_eq!(current.len(), STEPS.len());
    assert_eq!(current[ordinal].status, "EXEC");
    for held in &current[ordinal + 1..] {
        if sequence.outcome == Outcome::RetryClosing && held.attempts == 1 {
            assert_eq!(held.label, STEPS[3].label);
            assert_eq!(held.status, "DISPATCH");
            assert!(held.paused && held.result.is_none());
            assert_eq!(held.calls, 1);
        } else {
            assert_held(held);
        }
    }
    let system = system_text(messages);
    if sequence.outcome.closing() && ordinal == 3 && current[3].attempts == 1 {
        assert_eq!(current[1].status, "ERROR");
        assert_eq!(current[2].data["plan_skipped"], true);
        assert!(
            system.contains(&format!("galaris://work/{}; ERROR", current[1].id)),
            "{system}"
        );
        assert!(
            system.contains(&format!("galaris://work/{}; SKIPPED", current[2].id)),
            "{system}"
        );
        assert!(system.contains(STEPS[0].result));
        assert!(!system.contains(STEPS[2].result));
        return;
    }
    if sequence.outcome == Outcome::Grouped {
        let objective = if ordinal < 2 {
            "Prepare the first pair."
        } else {
            "Check the second pair."
        };
        assert!(system.contains(objective), "{system}");
    }
    assert!(
        system.contains(&format!("<current_step>\nNumber: {}", ordinal + 1)),
        "{system}"
    );
    if ordinal == 0 {
        assert!(!system.contains("<previous_steps_results>"), "{system}");
        return;
    }
    let (_, block) = system
        .split_once("<previous_steps_results>")
        .expect(&system);
    let (mut previous_results, _) = block
        .split_once("</previous_steps_results>")
        .expect(&system);
    for (previous, step) in current[..ordinal].iter().zip(&STEPS) {
        assert_eq!(previous.status, "SUCCESS");
        assert!(previous.lease_token.is_none());
        assert_eq!(previous.result.as_ref().unwrap()["result"], step.result);
        // The next leaf must see the exact committed answer before it starts.
        // A preview on Work is not evidence that the final receipt is readable.
        let (run, attempt, receipt): (Uuid, Uuid, Value) = sqlx::query_as(
            "SELECT i.id, a.id, a.result FROM public.llm_calls c
             JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
             JOIN public.llm_inferences i ON i.id=a.inference_id AND i.generation=a.number
             WHERE c.work_id=$1 AND c.status='completed' AND i.status='completed'
               AND i.request->>'purpose'='agent.exec' AND a.final_sequence IS NOT NULL
             ORDER BY a.completed_at DESC LIMIT 1",
        )
        .bind(previous.id)
        .fetch_one(&sequence.pool)
        .await
        .unwrap();
        assert!(receipt["run_file"].is_string());
        let answer = crate::app::llm::store::hydrate_result(run, attempt, receipt)
            .await
            .unwrap();
        assert_eq!(answer["result"], step.result);
        let expected = format!(
            "### {} (galaris://work/{}; SUCCESS)\n{}",
            step.label, previous.id, step.result
        );
        (_, previous_results) = previous_results.split_once(&expected).expect(&system);
    }
    assert_eq!(block.matches("; SUCCESS)").count(), ordinal, "{system}");
}

async fn model(
    State(sequence): State<Arc<Sequence>>,
    Json(request): Json<Value>,
) -> axum::response::Response {
    let model = request["model"].as_str().unwrap();
    let messages = request["messages"].as_array().unwrap();
    let prompt = messages.last().unwrap()["content"].as_str().unwrap();
    let stage = match model {
        "sequence-low" => Stage::Dispatch,
        "sequence-high" if request["tools"][0]["function"]["name"].is_string() => Stage::Planning,
        "sequence-high" => Stage::Synthesis,
        "sequence-standard" if messages.last().unwrap()["role"] == "tool" => {
            if messages.last().unwrap()["tool_call_id"] == "revision_read" {
                let view: Value = serde_json::from_str(prompt).expect(prompt);
                assert_eq!(view["progress"]["done"], 2);
                assert_eq!(view["progress"]["total"], 4);
                assert_eq!(view["progress"]["percent"], 50);
                assert_eq!(view["progress"]["current"], STEPS[2].label);
                assert_eq!(view["work_plan_revision"], 0);
                assert!(view.get("lease_token").is_none());
                Stage::Milestone
            } else {
                assert_eq!(messages.last().unwrap()["tool_call_id"], "revision_update");
                assert!(prompt.contains("recorded"), "{prompt}");
                Stage::Leaf(sequence.outcome.tracked().unwrap())
            }
        }
        "sequence-standard"
            if sequence
                .outcome
                .tracked()
                .is_some_and(|i| prompt.contains(STEPS[i].objective)) =>
        {
            if sequence.outcome == Outcome::Grouped {
                Stage::Inspect
            } else {
                Stage::Milestone
            }
        }
        "sequence-standard" => Stage::Leaf(
            STEPS
                .iter()
                .position(|step| prompt.contains(step.objective))
                .expect(prompt),
        ),
        _ => panic!("unrecognized synthetic stage for {model}: {prompt}"),
    };
    sequence.observed.lock().unwrap().push(stage);
    let (delta, reason) = match stage {
        Stage::Dispatch => tool_delta(
            &request,
            json!({
                "route":"PLAN","effort":"high","organization":"direct","language":"en",
            }),
        ),
        Stage::Planning => tool_delta(
            &request,
            json!({
                "brief":{"objective":"<p>Complete the synthetic ordered plan.</p>"},
                "steps": if sequence.outcome==Outcome::Grouped {
                    let mut tracked = leaf(&STEPS[2]);
                    tracked["organization"] = json!("tracked");
                    let mut batch = leaf(&STEPS[3]);
                    batch["item_count"] = json!(2);
                    batch["item_work"] = json!("mechanical");
                    json!([
                        {"label":"Preparation","objective":"Prepare the first pair.","requirement_ids":["demand"],
                            "effort":"standard","tools":[],"item_count":2,"item_work":"substantial","collection":null,
                            "steps":[leaf(&STEPS[0]),leaf(&STEPS[1])]},
                        {"label":"Checks","objective":"Check the second pair.","requirement_ids":["demand"],
                            "effort":"standard","tools":[],"item_count":3,"item_work":"substantial","collection":null,
                            "steps":[tracked,batch]}
                    ])
                } else {
                    let mut steps=STEPS.iter().map(leaf).collect::<Vec<_>>();
                    if let Some(i)=sequence.outcome.tracked() {
                        steps[i]["organization"]=json!("tracked");
                    }
                    if sequence.outcome.closing(){
                        steps[3]["run_after_failure"]=json!(true);
                    }
                    json!(steps)
                },
            }),
        ),
        Stage::Inspect => {
            assert_tracking_tools(&request);
            let current = leaves(&sequence.pool, *sequence.root.get().unwrap()).await;
            let args = json!({"work_id":format!("galaris://work/{}",current[2].id)});
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"revision_read",
                "type":"function","function":{"name":"work_get","arguments":args.to_string()}}]}),
                "tool_calls",
            )
        }
        Stage::Milestone => {
            assert_leaf_context(&sequence, sequence.outcome.tracked().unwrap(), messages).await;
            assert_tracking_tools(&request);
            let args = json!({"plan":{"key":"revision","label":"Review draft","state":"done",
                "observation":"Applied the synthetic corrections."}});
            (
                json!({"role":"assistant","tool_calls":[{"index":0,"id":"revision_update",
                "type":"function","function":{"name":"work_update","arguments":args.to_string()}}]}),
                "tool_calls",
            )
        }
        Stage::Leaf(ordinal) => {
            if sequence.outcome.tracked() == Some(ordinal) {
                assert_tracking_tools(&request);
            } else {
                assert!(request["tools"].is_null() || request["tools"] == json!([]));
            }
            assert_leaf_context(&sequence, ordinal, messages).await;
            if ordinal == 0 {
                sequence.first_started.add_permits(1);
                sequence.release_first.acquire().await.unwrap().forget();
            }
            if ordinal == 1
                && (matches!(
                    sequence.outcome,
                    Outcome::FailSecond | Outcome::FailAfterUpdate | Outcome::Closing
                ) || (sequence.outcome == Outcome::RetryClosing
                    && sequence
                        .observed
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|s| **s == Stage::Leaf(1))
                        .count()
                        == 1))
            {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error":{"message":"Synthetic review provider refusal"},
                    })),
                )
                    .into_response();
            }
            assert!(ordinal < 2 || sequence.outcome != Outcome::FailSecond);
            if ordinal == 2 && sequence.outcome == Outcome::Grouped {
                sequence.middle_started.add_permits(1);
                sequence.release_middle.acquire().await.unwrap().forget();
            }
            (
                json!({"role":"assistant","content":STEPS[ordinal].result}),
                "stop",
            )
        }
        Stage::Synthesis => {
            assert!(sequence.outcome != Outcome::FailSecond);
            let root = *sequence.root.get().unwrap();
            let completed = leaves(&sequence.pool, root).await;
            assert_eq!(completed.len(), STEPS.len());
            assert!(completed.iter().all(|leaf| leaf.status == "SUCCESS"));
            assert_eq!(request["temperature"], 0.2);
            assert!(request["tools"].is_null() || request["tools"] == json!([]));
            let mut ordered = prompt;
            for step in &STEPS {
                let expected = format!("### {}\n{}", step.label, step.result);
                (_, ordered) = ordered.split_once(&expected).expect(prompt);
            }
            (json!({"role":"assistant","content":FINAL_RESULT}), "stop")
        }
    };
    let first = json!({"id":"sequence_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let output_tokens = match stage {
        Stage::Leaf(ordinal) => STEPS[ordinal].output_tokens,
        Stage::Synthesis => 2,
        _ => 3,
    };
    let end = json!({"id":"sequence_fixture","object":"chat.completion.chunk","created":1,
        "model":model,"choices":[{"index":0,"delta":{},"finish_reason":reason}],
        "usage":{"prompt_tokens":7,"completion_tokens":output_tokens,"total_tokens":7+output_tokens}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

fn system_text(messages: &[Value]) -> String {
    messages
        .iter()
        .filter(|message| message["role"] == "system")
        .flat_map(|message| match &message["content"] {
            Value::String(text) => vec![text.as_str()],
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect(),
            _ => Vec::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_tracking_tools(request: &Value) {
    let mut names = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(names, ["work_get", "work_update"]);
}

fn tool_delta(request: &Value, arguments: Value) -> (Value, &'static str) {
    let name = request["tools"][0]["function"]["name"].as_str().unwrap();
    assert_eq!(name, "final_result");
    (
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"sequence_fixture_tool",
            "type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}),
        "tool_calls",
    )
}
