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
        objective: "Verify the synthetic sequence revision.",
        result: "Synthetic verification evidence.",
        output_tokens: 9,
        cost: 0.025,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Dispatch,
    Planning,
    Leaf(usize),
    Synthesis,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Success,
    FailSecond,
}

struct Sequence {
    pool: PgPool,
    root: OnceLock<Uuid>,
    outcome: Outcome,
    first_started: Semaphore,
    release_first: Semaphore,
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
    task_worker: JoinHandle<()>,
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
async fn postgres_task_http_plan_sequence_runs_ordered_leaves() {
    let fixture = Fixture::new(Outcome::Success).await;
    let root = fixture.start().await;
    let child_ids @ [first, second, third, fourth] = fixture.while_first_runs(root).await;
    let task = fixture.terminal(root).await;
    assert_eq!(task["status"], "SUCCESS", "{task}");
    assert_eq!(task["plan"]["cursor"], json!(STEPS.len()));
    assert_eq!(task["execution_result"]["result"], FINAL_RESULT);
    assert_cost(
        task["plan"]["accounted_child_cost"].as_f64().unwrap(),
        0.076,
    );
    assert_cost(task["cost"].as_f64().unwrap(), 0.113);
    assert_cost(task["execution_result"]["cost"].as_f64().unwrap(), 0.087);
    assert_eq!(
        task["execution_result"]["metadata"]["child_task_ids"],
        json!(child_ids)
    );
    let (low, standard, high) = fixture.models;
    assert_eq!(
        receipts(
            &fixture.sequence.pool,
            &[root, first, second, third, fourth]
        )
        .await,
        [
            receipt(root, "agent.dispatch", low, "completed"),
            receipt(root, "agent.planning", high, "completed"),
            receipt(first, "agent.exec", standard, "completed"),
            receipt(second, "agent.exec", standard, "completed"),
            receipt(third, "agent.exec", standard, "completed"),
            receipt(fourth, "agent.exec", standard, "completed"),
            receipt(root, "agent.synthesis", high, "completed"),
        ]
    );
    let leaves = leaves(&fixture.sequence.pool, root).await;
    assert_eq!(leaves.len(), STEPS.len());
    for (ordinal, (leaf, step)) in leaves.iter().zip(&STEPS).enumerate() {
        assert_eq!(leaf.result.as_ref().unwrap()["result"], step.result);
        assert_eq!((leaf.attempts, leaf.calls), (1, 1));
        assert_eq!(leaf.data["plan_path"], json!([ordinal]));
        assert_cost(leaf.cost, step.cost);
    }
    assert_eq!(
        *fixture.sequence.observed.lock().unwrap(),
        [
            Stage::Dispatch,
            Stage::Planning,
            Stage::Leaf(0),
            Stage::Leaf(1),
            Stage::Leaf(2),
            Stage::Leaf(3),
            Stage::Synthesis
        ]
    );
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_task_http_plan_sequence_failed_leaf_closes_unused_suffix() {
    let fixture = Fixture::new(Outcome::FailSecond).await;
    let root = fixture.start().await;
    let [first, second, third, fourth] = fixture.while_first_runs(root).await;
    let task = fixture.terminal(root).await;
    assert_eq!(task["status"], "ERROR", "{task}");
    assert_eq!(task["plan"]["cursor"], 1);
    assert_eq!(task["plan"]["failure_task_id"], json!(second));
    assert_eq!(task["execution_result"]["success"], false);
    assert_cost(
        task["plan"]["accounted_child_cost"].as_f64().unwrap(),
        0.013,
    );
    assert_cost(task["cost"].as_f64().unwrap(), 0.039);
    assert_cost(task["execution_result"]["cost"].as_f64().unwrap(), 0.013);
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
    assert_eq!((failed.attempts, failed.calls), (1, 1));
    assert_eq!(failed.cost, 0.0);
    assert_eq!(
        suffix.iter().map(|leaf| leaf.id).collect::<Vec<_>>(),
        [third, fourth]
    );
    for skipped in suffix {
        assert_eq!(skipped.status, "ERROR");
        assert!(!skipped.paused);
        assert!(skipped.lease_token.is_none());
        assert_eq!(skipped.cost, 0.0);
        assert_eq!(skipped.data["plan_skipped"], true);
        assert_eq!(skipped.data["plan_skipped_after_task_id"], json!(second));
        let result = skipped.result.as_ref().expect("skipped execution result");
        assert_eq!(result["schema_version"], "galaris.execution-result/v1");
        assert_eq!(result["success"], false);
        assert_eq!(result["cost"].as_f64(), Some(0.0));
        assert_eq!((skipped.attempts, skipped.calls), (0, 0));
    }
    let unused: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_inferences
         WHERE authority->>'source_kind'='task' AND authority->>'source_id'=ANY($1)",
    )
    .bind([third.to_string(), fourth.to_string()].as_slice())
    .fetch_one(&fixture.sequence.pool)
    .await
    .unwrap();
    assert_eq!(unused, 0);
    let (low, standard, high) = fixture.models;
    assert_eq!(
        receipts(
            &fixture.sequence.pool,
            &[root, first, second, third, fourth]
        )
        .await,
        [
            receipt(root, "agent.dispatch", low, "completed"),
            receipt(root, "agent.planning", high, "completed"),
            receipt(first, "agent.exec", standard, "completed"),
            receipt(second, "agent.exec", standard, "failed"),
        ]
    );
    assert_eq!(
        *fixture.sequence.observed.lock().unwrap(),
        [
            Stage::Dispatch,
            Stage::Planning,
            Stage::Leaf(0),
            Stage::Leaf(1)
        ]
    );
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
            "SELECT value FROM public.params WHERE name='TASK_PLAN_MAX_LEAVES'",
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
             SELECT $1,id FROM public.privileges WHERE code='TASK_EDIT'",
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
        let base = format!("http://{}/api/tasks", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, routes().with_state(state))
                .await
                .unwrap()
        });
        let task_worker = tokio::spawn(native_text::serve(
            pool.clone(),
            Some(encryption.clone()),
            shutdown.clone(),
        ));
        let inference_worker =
            tokio::spawn(worker::serve(pool, Some(encryption), shutdown.clone()));
        Self {
            sequence,
            models,
            previous_max_leaves,
            base,
            token,
            agent,
            shutdown,
            task_worker,
            inference_worker,
            server,
            upstream,
        }
    }

    async fn start(&self) -> Uuid {
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        let draft = json_response(
            client
                .post(&self.base)
                .bearer_auth(&self.token)
                .header(CONTENT_TYPE, "application/json")
                .header("X-Editorial-Profile-Version", "1")
                .body(json!({"label":"Synthetic ordered plan", "objective":"<p>Complete the synthetic ordered plan.</p>", "agent_id":self.agent}).to_string()),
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
        tokio::time::timeout(
            Duration::from_secs(25),
            self.sequence.first_started.acquire(),
        )
        .await
        .expect("the first leaf must reach its provider")
        .unwrap()
        .forget();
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
        assert_eq!(
            *self.sequence.observed.lock().unwrap(),
            [Stage::Dispatch, Stage::Planning, Stage::Leaf(0)]
        );
        let frozen_cap: Value = sqlx::query_scalar(
            "SELECT data#>'{agent_run,planning_limits,max_leaves}' FROM public.task_attempts
             WHERE task_id=$1 AND data#>>'{agent_run,task_step}'='planning'",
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
                let task = json_response(
                    client
                        .get(format!("{}/{root}/full", self.base))
                        .bearer_auth(&self.token),
                    StatusCode::OK,
                )
                .await;
                if matches!(task["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break task;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the parent must reach its durable terminal result")
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task_worker.await.unwrap();
        self.inference_worker.await.unwrap();
        self.server.abort();
        self.upstream.abort();
        if let Some(value) = self.previous_max_leaves {
            set_max_leaves(&self.sequence.pool, value.as_deref()).await;
        } else {
            sqlx::query("DELETE FROM public.params WHERE name='TASK_PLAN_MAX_LEAVES'")
                .execute(&self.sequence.pool)
                .await
                .unwrap();
        }
    }
}

async fn set_max_leaves(pool: &PgPool, value: Option<&str>) {
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('TASK_PLAN_MAX_LEAVES',$1)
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
                (SELECT count(*) FROM public.task_attempts a WHERE a.task_id=t.id) AS attempts,
                (SELECT count(*) FROM public.llm_calls c WHERE c.task_id=t.id) AS calls
         FROM public.tasks t WHERE t.parent_id=$1 AND t.deleted_at IS NULL
         ORDER BY t.data->'plan_step' NULLS LAST,t.id",
    )
    .bind(root)
    .fetch_all(pool)
    .await
    .unwrap()
}

type Receipt = (Uuid, String, i32, String, Option<String>, bool);

fn receipt(task: Uuid, purpose: &str, model: i32, state: &str) -> Receipt {
    (
        task,
        purpose.into(),
        model,
        state.into(),
        Some(state.into()),
        true,
    )
}

async fn receipts(pool: &PgPool, tasks: &[Uuid]) -> Vec<Receipt> {
    sqlx::query_as(
        "SELECT c.task_id,c.purpose,c.llm_id,c.status::text,i.status::text,
                (a.result IS NOT NULL AND a.final_sequence IS NOT NULL)
         FROM public.llm_calls c
         LEFT JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
         LEFT JOIN public.llm_inferences i ON i.id=a.inference_id
         WHERE c.task_id=ANY($1)
         ORDER BY c.started_at,c.id",
    )
    .bind(tasks)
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
        assert_held(held);
    }
    let system = system_text(messages);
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
        let previous_receipt: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM public.llm_calls c
             JOIN public.llm_inference_attempts a ON a.id=c.inference_attempt_id
             JOIN public.llm_inferences i ON i.id=a.inference_id
             WHERE c.task_id=$1 AND c.status='completed' AND i.status='completed'
               AND a.final_sequence IS NOT NULL AND a.result->>'result'=$2)",
        )
        .bind(previous.id)
        .bind(step.result)
        .fetch_one(&sequence.pool)
        .await
        .unwrap();
        assert!(previous_receipt);
        let expected = format!(
            "### {} (galaris://task/{}; SUCCESS)\n{}",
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
                "steps":STEPS.iter().map(leaf).collect::<Vec<_>>(),
            }),
        ),
        Stage::Leaf(ordinal) => {
            assert_leaf_context(&sequence, ordinal, messages).await;
            if ordinal == 0 {
                sequence.first_started.add_permits(1);
                sequence.release_first.acquire().await.unwrap().forget();
            }
            if ordinal == 1 && sequence.outcome == Outcome::FailSecond {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error":{"message":"Synthetic review provider refusal"},
                    })),
                )
                    .into_response();
            }
            assert!(ordinal < 2 || sequence.outcome == Outcome::Success);
            (
                json!({"role":"assistant","content":STEPS[ordinal].result}),
                "stop",
            )
        }
        Stage::Synthesis => {
            assert!(sequence.outcome == Outcome::Success);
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

fn tool_delta(request: &Value, arguments: Value) -> (Value, &'static str) {
    let name = request["tools"][0]["function"]["name"].as_str().unwrap();
    assert_eq!(name, "final_result");
    (
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"sequence_fixture_tool",
            "type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}),
        "tool_calls",
    )
}
