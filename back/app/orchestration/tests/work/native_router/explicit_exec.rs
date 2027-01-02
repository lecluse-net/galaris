use std::sync::{Mutex, atomic::AtomicBool};

use tokio::sync::Semaphore;

use super::*;
use crate::app::inference::store::approvals::tests as approval_checks;
use crate::app::orchestration::work::execution::checkpoint::{self, Kind};

fn compact_checkpoint(value: &Value, field: &str) {
    let token = value[field].as_str().expect("checkpoint reference");
    let prefix = format!("run_file:v1:{field}:");
    assert_eq!(token.strip_prefix(&prefix).unwrap().len(), 64);
}
#[path = "explicit_exec/external.rs"]
mod external;
#[path = "explicit_exec/delegation.rs"]
mod delegation;
#[path = "explicit_exec/direct.rs"]
mod direct;
#[path = "explicit_exec/choice.rs"]
mod choice;
#[path = "explicit_exec/files.rs"]
mod files;
#[path = "explicit_exec/mixed_media.rs"]
mod mixed_media;
#[path = "explicit_exec/process_wait.rs"]
mod process_wait;
#[path = "explicit_exec/questions.rs"]
mod questions;
#[path = "explicit_exec/parallel_questions.rs"]
mod parallel_questions;
#[path = "explicit_exec/browser.rs"]
mod browser;
#[path = "explicit_exec/recovery.rs"]
mod recovery;
#[path = "explicit_exec/summary.rs"]
mod summary;

#[derive(Clone, Copy, PartialEq)]
enum Journey {
    Direct,
    Delegation { dispatched: bool },
    Choice,
    Files,
    MixedMedia,
    ProcessWait,
    Question,
    ClaudeQuestion,
    ParallelQuestions(parallel_questions::Case),
    Browser,
    Summary(Uuid),
    RigHistory,
    ProjectRetry,
    SignalRecovery,
}

impl Journey {
    fn uses_claude(self) -> bool {
        matches!(self, Self::Direct | Self::ClaudeQuestion | Self::Delegation { .. } | Self::Files)
    }
}

const STANDARD: &str = "fixture-exec-standard";
const HIGH: &str = "fixture-exec-high";
// Presentation-only defects must not cause another model call or tool effect.
const ANSWER_BODY: &str = "The synthetic execution is complete.";
const ANSWER: &str = "<p>The synthetic execution is complete. <em>Done";

struct Provider {
    started: Semaphore,
    release: Semaphore,
    models: Mutex<Vec<String>>,
    refuse: AtomicBool,
    invalid_arguments: AtomicBool,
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

async fn work_notices(pool: &PgPool) -> sqlx::postgres::PgListener {
    let mut listener = sqlx::postgres::PgListener::connect_with(pool).await.unwrap();
    listener.listen(crate::core::websocket::CHANNEL).await.unwrap();
    listener
}

async fn expect_notice(listener: &mut sqlx::postgres::PgListener, name: &str, work: Uuid) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notice = listener.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == name && event["data"]["id"] == json!(work) {
                // Readers receive the authorized projection after commit.
                // The shared database channel carries only its identifier.
                assert_eq!(event["data"], json!({"id":work}));
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing committed {name} for {work}"));
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_http_explicit_exec_uses_its_effort_and_keeps_one_durable_call() {
    explicit_journey(Journey::Direct).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_explicit_exec_reopens_historical_rig_turns() {
    explicit_journey(Journey::RigHistory).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_project_retry_rechecks_authority_before_the_next_call() {
    explicit_journey(Journey::ProjectRetry).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_http_internal_delegation_waits_for_one_proven_contribution() {
    for dispatched in [false, true] {
        explicit_journey(Journey::Delegation { dispatched }).await;
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_live_pause_resume_and_restart_from_committed_receipt() {
    explicit_journey(Journey::SignalRecovery).await
}

async fn explicit_journey(journey: Journey) {
    // The Work catalogue probes the Process assignment before offering its tools.
    crate::subscribe_process_events();
    crate::subscribe_response_events();
    crate::core::tls::install_default();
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
    let exercise = Box::pin(exercise_journey(pool.clone(), journey));
    if journey.uses_claude() {
        crate::app::llm::fixture_catalog::with_catalog_slot(&pool, "anthropic-api", exercise).await;
    } else if journey == Journey::MixedMedia {
        crate::app::llm::fixture_catalog::with_catalog_slot(&pool, "openrouter", exercise).await;
    } else {
        exercise.await;
    }
}

async fn exercise_journey(pool: PgPool, journey: Journey) {
    let key = Uuid::new_v4().simple().to_string();
    let key = &key[..24];
    let (owner, email) = user(&pool, &format!("exec-owner-{key}"), "en").await;
    let (other, other_email) = user(&pool, &format!("exec-other-{key}"), "en").await;
    let editor = role(&pool, &format!("exec-editor-{key}")).await;
    let reader = role(&pool, &format!("exec-reader-{key}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('WORK_EDIT','PROJECT_EDIT','PERMISSION_DECIDE')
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
        invalid_arguments: AtomicBool::new(false),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let slot = Arc::new(Mutex::new(String::new()));
    let upstream_app = if matches!(journey, Journey::Question | Journey::ClaudeQuestion | Journey::ParallelQuestions(_)) {
        Router::new()
            .route("/v1/chat/completions", post(questions::serve))
            .route("/v1/messages", post(questions::claude))
            .route("/v1/systemone", post(questions::decide))
    } else if journey == Journey::ProcessWait {
        Router::new()
            .route("/v1/chat/completions", post(process_wait::serve))
            .with_state(pool.clone())
    } else if journey == Journey::Browser {
        Router::new()
            .route("/v1/chat/completions", post(browser::serve))
            .with_state((pool.clone(), slot.clone()))
    } else if journey == Journey::MixedMedia {
        Router::new()
            .route("/v1/chat/completions", post(mixed_media::serve))
            .route("/v1/images/generations", post(mixed_media::generate))
    } else if journey == Journey::Files {
        Router::new()
            .route("/v1/messages", post(files::serve))
            .with_state(slot.clone())
    } else if journey == Journey::Choice {
        Router::new()
            .route("/v1/chat/completions", post(choice::serve))
            .with_state(slot.clone())
    } else if let Journey::Summary(room) = journey {
        Router::new()
            .route("/v1/chat/completions", post(summary::serve))
            .with_state((provider.clone(), room, slot.clone()))
    } else {
        let messages = if matches!(journey, Journey::Delegation { .. }) {
            post(delegation::serve)
        } else {
            post(direct::serve)
        };
        Router::new()
            .route("/v1/chat/completions", post(model))
            .route("/v1/messages", messages)
            .with_state(provider.clone())
    }.route("/v1/messages/count_tokens", post(|| async { Json(json!({"input_tokens":7})) }));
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
    crate::app::skill::disable_shared_for_test(&pool, agent)
        .await
        .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    if matches!(journey, Journey::Delegation { .. }) {
        crate::app::inference::embedded_anthropic::fixture::configure(
            &pool, standard, None, &upstream_url, &encryption,
        ).await;
    } else if journey.uses_claude() {
        direct::configure(&pool, high_provider, standard, &encryption).await;
    }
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
    if journey == Journey::SignalRecovery {
        crate::signal_integration::test_work_listener(state.clone()).await;
    }
    let operator = crate::core::user::Actor::authenticate(
        &state, &axum::http::HeaderMap::new(), &owner_token,
    ).await.unwrap();
    let execution = crate::app::orchestration::execution::Context {
        pool: &pool, actor: &operator, key: Some(&encryption),
    };
    let viewer = crate::core::user::Actor::authenticate(
        &state, &axum::http::HeaderMap::new(), &reader_token,
    ).await.unwrap();
    let read_only = crate::app::orchestration::execution::Context {
        pool: &pool, actor: &viewer, key: Some(&encryption),
    };
    let port = if journey.uses_claude() { 8000 } else { 0 };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let question_state = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .merge(crate::app::services::authorization_read_router::routes())
                .merge(crate::app::harnesses::routes())
                .merge(crate::app::chat::message_router::routes())
                .merge(crate::app::inference::embedded_anthropic::routes())
                .with_state(state)
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let start_workers = || {
        let stop = shutdown.child_token();
        let settle = stop.child_token();
        let key = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let work = tokio::spawn(native_text::serve(
            pool.clone(),
            Some(key.clone()),
            settle.clone(),
        ));
        let inference = tokio::spawn(worker::serve(pool.clone(), Some(key), stop.clone()));
        (stop, settle, work, inference)
    };
    let (mut stop, mut settle, mut work_worker, mut inference_worker) = start_workers();
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    if matches!(journey, Journey::Question | Journey::ClaudeQuestion | Journey::ParallelQuestions(_)) {
        let restart = async {
            stop.cancel();
            work_worker.await.unwrap();
            inference_worker.await.unwrap();
            start_workers()
        };
        let (_, _, work, inference) = Box::pin(questions::journey(
            &question_state, &operator, client, &base, agent, editor, &owner_token, standard_provider, journey, &other_token, restart,
        )).await;
        shutdown.cancel();
        work.await.unwrap();
        inference.await.unwrap();
        server.abort();
        upstream.abort();
        return;
    }
    let tool_journey: Option<futures_util::future::LocalBoxFuture<'_, ()>> = match journey {
        Journey::Question | Journey::ClaudeQuestion | Journey::ParallelQuestions(_) => unreachable!(),
        Journey::ProcessWait => Some(Box::pin(process_wait::journey(
            &pool,
            client,
            &base,
            agent,
            editor,
            &owner_token,
            standard_provider,
        ))),
        Journey::Browser => Some(Box::pin(browser::journey(
            &pool, client, &base, agent, owner, &owner_token, slot,
        ))),
        Journey::Files => Some(Box::pin(files::journey(
            &pool, client, &base, agent, owner, editor, &owner_token, slot,
        ))),
        Journey::MixedMedia => Some(Box::pin(mixed_media::journey(
            &pool,
            client,
            &base,
            agent,
            editor,
            &owner_token,
            standard,
            standard_provider,
        ))),
        Journey::Choice => Some(Box::pin(choice::journey(
            &pool, client, &base, agent, owner, editor, &owner_token, &email, &signing_key, slot,
        ))),
        Journey::Summary(room) => Some(Box::pin(summary::journey(
            &pool, &provider, &base, &owner_token, agent, owner, room, &encryption, slot,
        ))),
        Journey::Direct | Journey::RigHistory | Journey::ProjectRetry | Journey::SignalRecovery | Journey::Delegation { .. } => None,
    };
    if let Some(exercise) = tool_journey {
        exercise.await;
        shutdown.cancel();
        work_worker.await.unwrap();
        inference_worker.await.unwrap();
        server.abort();
        upstream.abort();
        return;
    }
    if let Journey::Delegation { dispatched } = journey {
        if dispatched {
            let dispatcher =
                seed_model(&pool, standard_provider, key, "fixture-work-dispatch-model").await;
            sqlx::query("UPDATE public.llm_profiles SET text_low_llm_id=$2 WHERE id=$1")
                .bind(profile)
                .bind(dispatcher)
                .execute(&pool)
                .await
                .unwrap();
        }
        let peer: i32 = sqlx::query_scalar(
            "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
            VALUES($1,$2,$3,'Synthetic','Peer','internal',$4) RETURNING id",
        )
        .bind(format!("delegate-{key}"))
        .bind(owner)
        .bind(title)
        .bind(profile)
        .fetch_one(&pool)
        .await
        .unwrap();
        crate::app::skill::disable_shared_for_test(&pool, peer)
            .await
            .unwrap();
        sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('work','Work','','{}') ON CONFLICT(code) DO NOTHING")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='work'")
            .bind(agent).execute(&pool).await.unwrap();
        let team: i32 =
            sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
                .bind(format!("Delegation {key}"))
                .fetch_one(&pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO agent_teams(team_id,agent_id) VALUES($1,$2),($1,$3)")
            .bind(team)
            .bind(agent)
            .bind(peer)
            .execute(&pool)
            .await
            .unwrap();
        for revoke in [false, true] {
            let mut input = json!({"label":"Synthetic parent","objective":format!("<p>Answer the synthetic explicit work. Delegate to {peer}</p>"),"agent_id":agent});
            if !dispatched {
                input["forced_route"] = json!("EXEC");
                input["forced_effort"] = json!("standard");
            }
            let created = response(
                client
                    .post(&base)
                    .bearer_auth(&owner_token)
                    .header(CONTENT_TYPE, "application/json")
                    .header("X-Editorial-Profile-Version", "1")
                    .json(&input),
                StatusCode::CREATED,
            )
            .await;
            let parent: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
            response(
                client
                    .post(format!("{base}/{parent}/run"))
                    .bearer_auth(&owner_token),
                StatusCode::OK,
            )
            .await;
            let started = || async {
                tokio::time::timeout(Duration::from_secs(40), provider.started.acquire())
                    .await
                    .unwrap()
                    .unwrap()
                    .forget();
            };
            started().await;
            let history = attempts(&pool, parent).await;
            assert_eq!(history[1].status, "WAITING_CHILDREN");
            let children: Vec<Uuid> =
                serde_json::from_value(history[1].data["native_children"].clone()).unwrap();
            assert_eq!(children.len(), 1);
            assert_eq!(
                physical_calls(&pool, parent).await,
                1 + i64::from(dispatched)
            );
            provider.release.add_permits(1);
            started().await;
            assert_eq!(attempts(&pool, children[0]).await[0].status, "SUCCESS");
            if revoke {
                let removed =
                    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
                        .bind(team)
                        .bind(peer)
                        .execute(&pool)
                        .await
                        .unwrap();
                assert_eq!(removed.rows_affected(), 1);
            }
            provider.release.add_permits(1);
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let full = response(
                        client
                            .get(format!("{base}/{parent}/full"))
                            .bearer_auth(&owner_token),
                        StatusCode::OK,
                    )
                    .await;
                    if full["status"] != "EXEC" {
                        if revoke {
                            assert_eq!(full["status"], "ERROR", "{full}");
                            assert!(!full["execution_result"].to_string().contains(ANSWER_BODY));
                            let history = attempts(&pool, parent).await;
                            assert_eq!(history.len(), 3);
                            assert_eq!(history[2].status, "CANCELLED");
                        } else {
                            assert_eq!(full["status"], "SUCCESS", "{full}");
                            assert_eq!(full["execution_result"]["result"], ANSWER);
                        }
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await
                }
            })
            .await
            .unwrap();
            assert_eq!(
                physical_calls(&pool, parent).await,
                2 + i64::from(dispatched)
            );
            assert_eq!(physical_calls(&pool, children[0]).await, 1);
        }
        shutdown.cancel();
        work_worker.await.unwrap();
        inference_worker.await.unwrap();
        server.abort();
        upstream.abort();
        return;
    }
    let task: i32 = sqlx::query_scalar(
        "WITH policy AS (
           INSERT INTO public.share_configs(id,resource_kind)
           VALUES (gen_random_uuid(),'project_task') RETURNING id
         ), project_policy AS (
           INSERT INTO public.share_configs(id,resource_kind)
           VALUES (gen_random_uuid(),'project') RETURNING id
         ), workspace AS (
           INSERT INTO public.projects(label,owner_user_id,share_id)
           SELECT 'Synthetic project',$2,id FROM project_policy RETURNING id
         )
         INSERT INTO public.project_tasks(title,owner_user_id,share_id,status_id,tracker_id,project_id)
         SELECT 'Synthetic launch',$1,p.id,s.id,t.id,w.id FROM policy p CROSS JOIN workspace w
         CROSS JOIN public.project_task_status s CROSS JOIN public.project_trackers t
         WHERE s.is_default AND t.is_default RETURNING id",
    )
    .bind(owner)
    .bind(if journey == Journey::ProjectRetry { other } else { owner })
    .fetch_one(&pool)
    .await
    .unwrap();
    let submit = |effort: Option<&str>, project: Option<i32>| {
        client.post(&base).bearer_auth(&owner_token)
            .header(CONTENT_TYPE,"application/json")
            .header("X-Editorial-Profile-Version","1")
            .body(json!({
                "label":"Synthetic explicit execution","objective":"<p>Answer the synthetic explicit work in text.</p>",
                "agent_id":agent,"forced_route":"EXEC","forced_effort":effort,
                "project_task_uri":project.map(|id|format!("galaris://task/{id}")),
            }).to_string())
    };
    if journey == Journey::SignalRecovery {
        let create = || async {
            let item = response(submit(Some("standard"), None), StatusCode::CREATED).await;
            let id = serde_json::from_value::<Uuid>(item["id"].clone()).unwrap();
            native_text::historical::forced(&pool, id).await;
            id
        };
        recovery::pause_active(
            &pool, client, &base, &owner_token, &provider, create().await,
            recovery::PausedTurn::Native,
        ).await;
        assert!(crate::app::signals::online());
        let interrupted = create().await;
        recovery::interrupt_projection(
            &pool, client, &base, &owner_token, &provider, interrupted, work_worker,
        ).await;
        let restarted = tokio::spawn(native_text::serve(
            pool.clone(), Some(encryption.clone()), shutdown.clone(),
        ));
        recovery::check_restarted(&pool, client, &base, &owner_token, interrupted).await;
        assert!(crate::app::signals::online());
        shutdown.cancel();
        restarted.await.unwrap();
        inference_worker.await.unwrap();
        server.abort();
        upstream.abort();
        return;
    }
    if journey == Journey::ProjectRetry {
        settle.cancel();
        work_worker.await.unwrap();
        // The agent owner edits this task through a revocable project grant.
        sqlx::query(
            "INSERT INTO share_grants(id,share_id,user_id,can_write)
             SELECT gen_random_uuid(),p.share_id,$2,true FROM project_tasks t
             JOIN projects p ON p.id=t.project_id WHERE t.id=$1",
        )
        .bind(task)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        let draft = response(submit(None, Some(task)), StatusCode::CREATED).await;
        let work = serde_json::from_value(draft["id"].clone()).unwrap();
        Box::pin(recovery::project_retry(
            &pool, client, &base, &encryption, &provider, &owner_token, &reader_token,
            &other_token, editor, task, work,
        )).await;
        shutdown.cancel();
        inference_worker.await.unwrap();
        server.abort();
        upstream.abort();
        return;
    }
    let create = |effort: Option<&str>| submit(effort, None);
    assert_eq!(
        create(Some("unsupported")).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let route_only = response(create(None), StatusCode::CREATED).await;
    assert_eq!(route_only["forced_route"], "EXEC");
    assert!(route_only["forced_effort"].is_null());
    if journey == Journey::Direct {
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

    // A grant on the same user's other role cannot revive the authority
    // selected at submission. The rejected draft remains manually resumable.
    let move_edit = "UPDATE public.role_privileges SET role_id=$2 WHERE role_id=$1
        AND privilege_id=(SELECT id FROM public.privileges WHERE code='WORK_EDIT')";
    sqlx::query(move_edit).bind(editor).bind(reader).execute(&pool).await.unwrap();
    let denied = native_text::initial::claim(&pool, private_work, Some(&encryption)).await;
    sqlx::query(move_edit).bind(reader).bind(editor).execute(&pool).await.unwrap();
    assert!(!denied.unwrap());
    assert!(attempts(&pool, private_work).await.is_empty());
    let held = response(
        client.get(format!("{base}/{private_work}/full")).bearer_auth(&owner_token),
        StatusCode::OK,
    ).await;
    assert_eq!(held["status"], "CREATE");
    assert_eq!(held["paused"], true);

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
        let mut notices = work_notices(&pool).await;
        let draft = response(submit(Some(requested), Some(task)), StatusCode::CREATED).await;
        assert_eq!(draft["status"], "CREATE");
        assert_eq!(draft["forced_route"], "EXEC");
        assert_eq!(draft["forced_effort"], requested);
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        expect_notice(&mut notices, "task.create", work).await;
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
        if number == 0 {
            let (left,right) = tokio::join!(
                native_text::initial::claim(&pool,work,Some(&encryption)),
                native_text::initial::claim(&pool,work,Some(&encryption)),
            );
            assert_ne!(left.unwrap(),right.unwrap());
            assert_eq!(attempts(&pool,work).await.len(),2);
        } else if number == 1 {
            sqlx::query("UPDATE public.project_tasks SET archived_at=now() WHERE id=$1")
                .bind(task).execute(&pool).await.unwrap();
            let rejected = native_text::initial::claim(&pool,work,Some(&encryption)).await;
            let manual = client.post(&run_url).bearer_auth(&owner_token).send().await.unwrap();
            sqlx::query("UPDATE public.project_tasks SET archived_at=NULL WHERE id=$1")
                .bind(task).execute(&pool).await.unwrap();
            assert!(!rejected.unwrap());
            assert_eq!(manual.status(),StatusCode::FORBIDDEN);
            assert!(attempts(&pool,work).await.is_empty());
            expect_notice(&mut notices, "task.update", work).await;
        }
        let launch = response(
            client.post(&run_url).bearer_auth(&owner_token),
            StatusCode::OK,
        )
        .await;
        assert_eq!(launch["id"], json!(work));
        assert_eq!(launch["status"], "EXEC");
        assert_dispatch(&launch, requested);
        expect_notice(&mut notices, "task.update", work).await;
        drop(notices);

        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("explicit EXEC reached the proper provider")
            .unwrap()
            .forget();
        let before = attempts(&pool, work).await;
        if number == 0 {
            let run = serde_json::from_value(before.last().unwrap().data["native_text"]["inference_id"].clone()).unwrap();
            Box::pin(recovery::read_only_controls(&execution, &read_only, run)).await;
        }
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
        // A replayed launch notice cannot satisfy terminal delivery.
        let mut completion = work_notices(&pool).await;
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
        expect_notice(&mut completion, "task.update", work).await;
        drop(completion);
        assert_eq!(outcome["effort"], requested);
        assert_dispatch(&outcome, requested);
        let result = &outcome["execution_result"];
        assert_eq!(result["result"], ANSWER);
        assert_eq!(result["metadata"]["model_id"], selected);
        assert_eq!(result["metadata"]["model_fallback_used"], fallback);
        assert_eq!(execution.data["native_text"]["claim"]["driver"], "claude_embedded");
        check_terminal_events(&pool, execution, result).await;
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
    let mut tx = pool.begin().await.unwrap();
    let report = crate::app::orchestration::work::project_report(&mut tx, Some(owner), None, task, true, false)
        .await
        .unwrap();
    assert_eq!(report["works"].as_array().unwrap().len(), 3);
    for item in report["works"].as_array().unwrap() {
        assert!(item["created_at"].is_string());
        assert!(item["revision"].is_number());
        assert!(item["outcome"].is_string());
        assert!(item["data"].get("_agent_run_identity").is_none());
    }
    assert!(report["duration_seconds"].as_f64().unwrap() >= 0.0);
    assert!((report["inference_cost"].as_f64().unwrap() - 0.039).abs() < 1e-9);
    let hidden = crate::app::orchestration::work::project_report(&mut tx, Some(other), None, task, true, false)
        .await
        .unwrap();
    assert_eq!(hidden["works"], json!([]));
    let state: String = sqlx::query_scalar(
        "SELECT s.code FROM project_tasks t JOIN project_task_status s ON s.id=t.status_id WHERE t.id=$1"
    ).bind(task).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(state, "NEW");
    tx.commit().await.unwrap();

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
    Box::pin(assert_fresh_submission(&pool, work, &opened["revision"])).await;
    provider.refuse.store(true, Ordering::SeqCst);
    provider.release.add_permits(1);
    let failed = wait("ERROR").await;
    provider.refuse.store(false, Ordering::SeqCst);
    let historical = attempts(&pool, work).await;
    assert_eq!(historical.len(), 2);
    assert_eq!(historical[1].status, "ERROR");
    let failed_calls = physical_calls(&pool, work).await;
    assert!(failed_calls > 0);
    assert_eq!(provider.models.lock().unwrap().len(), 3 + failed_calls as usize);
    let failed_receipts = receipts(&pool, work).await;
    assert_eq!(failed_receipts.len(), failed_calls as usize);
    assert!(failed_receipts.iter().all(|receipt|
        !receipt.complete && receipt.attempt == historical[1].id
            && receipt.lease == historical[1].lease_token
    ));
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
    // The failed inference is still present, but the old Work lacks the
    // organization required to continue. Only a fresh dispatch can proceed.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE work SET data=data-'organization' WHERE id=$1")
        .bind(work).execute(&mut *tx).await.unwrap();
    let scope = Scope { user: owner, global: false };
    let revision = failed_revision.as_i64().unwrap() as i32;
    assert!(matches!(
        native_text::retry::enqueue(&mut tx, scope, Some(editor), work, revision).await,
        Err(LaunchError::Unsupported)
    ));
    Box::pin(native_text::retry::manual(
        &pool, &mut tx, scope, Some(editor), work, revision, Some(&encryption),
    )).await.unwrap();
    let restarted: bool = sqlx::query_scalar(
        "SELECT status='EXEC' AND attempt_count=4 AND data->'native_dispatch_number'='3'::jsonb
         FROM work WHERE id=$1",
    ).bind(work).fetch_one(&mut *tx).await.unwrap();
    assert!(restarted);
    tx.rollback().await.unwrap();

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
            Some(editor),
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
    Box::pin(assert_fresh_submission(&pool, work, failed_revision)).await;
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
    assert_eq!(physical_calls(&pool, work).await, failed_calls);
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
    let settled = receipts(&pool, work).await;
    assert_eq!(settled.len(), failed_receipts.len() + 1);
    assert_eq!(settled.iter().filter(|receipt| receipt.complete).count(), 1);
    assert!(settled.iter().any(|receipt| receipt.complete
        && receipt.attempt == restarted[2].id && receipt.lease == restarted[2].lease_token));
    assert_eq!(physical_calls(&pool, work).await, failed_calls + 1);
    sqlx::query(
        "UPDATE public.params SET value=$1 WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'",
    )
    .bind(previous_limit)
    .execute(&pool)
    .await
    .unwrap();
    Box::pin(assert_fresh_submission(&pool, work, &resumed["revision"])).await;

    } else {
    // Pausing a pre-migration high-tier execution must preserve its Rig driver.
    let fresh = response(create(Some("high")), StatusCode::CREATED).await;
    assert!(provider.models.lock().unwrap().is_empty());
    let high_work = serde_json::from_value(fresh["id"].clone()).unwrap();
    native_text::historical::legacy_turn(&pool, high_work, Some(crate::app::dispatch::Effort::High)).await;
    recovery::pause_active(
        &pool, client, &base, &owner_token, &provider,
        high_work, recovery::PausedTurn::Native,
    ).await;
    assert_eq!(*provider.models.lock().unwrap(), [HIGH, HIGH]);
    let recovery_work = response(create(None), StatusCode::CREATED).await;
    let recovery_id = serde_json::from_value(recovery_work["id"].clone()).unwrap();
    native_text::historical::forced(&pool, recovery_id).await;
    recovery::exercise(
        &pool,
        client,
        &base,
        &owner_token,
        &reader_token,
        &other_token,
        &provider,
        recovery_id,
    )
    .await;
    let pause_work = response(submit(None, Some(task)), StatusCode::CREATED).await;
    let decided = response(create(None), StatusCode::CREATED).await;
    for (paused, kind) in [
        (&pause_work, recovery::PausedTurn::Project { task, agent, editor, fallback: reader }),
        (&route_only, recovery::PausedTurn::Text),
        (&decided, recovery::PausedTurn::Dispatched),
    ] {
        let id = serde_json::from_value(paused["id"].clone()).unwrap();
        provider.release.forget_permits(usize::MAX);
        if matches!(kind, recovery::PausedTurn::Dispatched) {
            let dispatcher =
                seed_model(&pool, standard_provider, key, "fixture-work-dispatch-model").await;
            sqlx::query("UPDATE public.llm_profiles SET text_low_llm_id=$2 WHERE id=$1")
                .bind(profile)
                .bind(dispatcher)
                .execute(&pool)
                .await
                .unwrap();
            recovery::queue_dispatch(&pool, &encryption, id, &stop, &mut settle, &mut work_worker).await;
        } else if matches!(kind, recovery::PausedTurn::Project { .. }) {
            native_text::historical::forced(&pool, id).await;
        } else {
            native_text::historical::legacy_turn(&pool, id, None).await;
        }
        recovery::pause_active(
            &pool,
            client,
            &base,
            &owner_token,
            &provider,
            id,
            kind,
        )
        .await;
    }
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES ('agent','agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES ('project','project','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let project: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='project' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();

    let old_limit: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='WORK_AGENT_MAX_TOOL_CALLS'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let old_requests: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='WORK_AGENT_MAX_REQUESTS'")
            .fetch_one(&pool)
            .await
            .unwrap();
    #[derive(Clone, Copy, PartialEq)]
    enum Scenario {
        Read,
        BadArguments,
        Ask(bool),
        Cancel,
        TerminatePaused,
        RevokeModel,
        Expire,
        RevokeDescription,
        Revoke,
        Create,
        FailAfterCreate,
        LeaseAfterCreate,
        BothLeasesAfterCreate,
        DispatchedLeaseAfterCreate,
        DispatchedPauseAfterCreate,
        PauseAfterCreate,
        RestartAfterCreate,
    }
    use Scenario::*;
    let contact_count = || async {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM public.memory_contact_identities
            WHERE owner_agent_id=$1 AND namespace='mail' AND external_id LIKE 'synthetic-tool-%@example.org'")
            .bind(agent).fetch_one(&pool).await.unwrap()
    };
    'scenario: for scenario in [
        Read,
        BadArguments,
        Ask(true),
        Ask(false),
        Cancel,
        TerminatePaused,
        RevokeModel,
        Expire,
        RevokeDescription,
        Revoke,
        Create,
        FailAfterCreate,
        LeaseAfterCreate,
        BothLeasesAfterCreate,
        DispatchedLeaseAfterCreate,
        DispatchedPauseAfterCreate,
        PauseAfterCreate,
        RestartAfterCreate,
    ] {
        provider
            .invalid_arguments
            .store(scenario == BadArguments, Ordering::SeqCst);
        let ask = match scenario {
            Ask(first) => Some(first),
            Cancel | TerminatePaused | RestartAfterCreate | RevokeModel => Some(true),
            Expire => Some(false),
            _ => None,
        };
        let revoked = matches!(scenario, RevokeDescription | Revoke);
        let restart = scenario == RestartAfterCreate;
        let dispatched = matches!(
            scenario,
            DispatchedLeaseAfterCreate | DispatchedPauseAfterCreate
        );
        let mutation = matches!(
            scenario,
            Create
                | FailAfterCreate
                | LeaseAfterCreate
                | BothLeasesAfterCreate
                | DispatchedLeaseAfterCreate
                | DispatchedPauseAfterCreate
                | PauseAfterCreate
                | RestartAfterCreate
        );
        if restart {
            sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
                .bind(service)
                .execute(&pool)
                .await
                .unwrap();
        }
        let fail_after_mutation = scenario == FailAfterCreate;
        let previous_contacts = contact_count().await;
        if scenario == Create {
            sqlx::query(
                "INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES ('contact','contact','','{}') ON CONFLICT(code) DO NOTHING",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO public.connections(service_id,agent_id,active)
                SELECT id,$1,true FROM public.services WHERE code='contact'",
            )
            .bind(agent)
            .execute(&pool)
            .await
            .unwrap();
        }
        if ask.is_some() {
            sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
              VALUES ($1,'team_list',true,'ask') ON CONFLICT DO NOTHING")
                .bind(service).execute(&pool).await.unwrap();
        } else {
            sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='team_list'")
                .bind(service).execute(&pool).await.unwrap();
        }
        let draft = response(create(None), StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let url = format!("{base}/{work}");
        provider.started.forget_permits(usize::MAX);
        provider.release.forget_permits(usize::MAX);
        if dispatched {
            recovery::queue_dispatch(&pool, &encryption, work, &stop, &mut settle, &mut work_worker).await;
        } else {
            native_text::historical::forced(&pool, work).await;
        }
        response(
            client.post(format!("{url}/run")).bearer_auth(&owner_token),
            StatusCode::OK,
        )
        .await;
        let mut decisions = Vec::new();
        let mut approval_root = None;
        let mut approval_cursor = None;
        if let Some(approved) = ask {
            for choice in [approved, !approved] {
                let approvals = base.replace("/work", "/services/action-authorizations");
                let id = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let list = response(
                            client
                                .get(format!("{approvals}?agent_id={agent}&status=pending"))
                                .bearer_auth(&owner_token),
                            StatusCode::OK,
                        )
                        .await;
                        if let Some(id) = list["items"][0]["id"].as_str() {
                            break id.to_owned();
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .expect("Missing pending service authorization");
                let detail = response(
                    client
                        .get(format!("{approvals}/{id}"))
                        .bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(detail["can_answer"], true, "{detail}");
                assert_eq!(detail["can_remember"], true);
                assert_eq!(physical_calls(&pool, work).await, 1);
                let held = attempts(&pool, work).await;
                let paused = held.last().unwrap();
                assert_eq!(paused.status, "WAITING_APPROVAL");
                assert_eq!(paused.number, decisions.len() as i32 + 2);
                let full = response(
                    client.get(format!("{url}/full")).bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(full["paused"], true, "{full}");
                assert_eq!(full["status"], "DISPATCH");
                assert_eq!(
                    full["execution_result"]["disposition"],
                    "waiting_for_authorization"
                );
                assert_eq!(
                    full["execution_result"]["authorization_requests"],
                    json!([id])
                );
                assert!(
                    !paused.data["native_wait"]
                        .to_string()
                        .contains("call_directory")
                );
                assert_eq!(paused.data["native_wait"]["request_id"], id);
                compact_checkpoint(&paused.data["native_wait"], "record");
                // Simulate an upgrade while the first action is waiting.
                // The second wait of the same run uses the new Rig envelope.
                if scenario == Ask(true) && decisions.is_empty() {
                    let sealed = paused.data["native_wait"]["record"].as_str().unwrap();
                    let mut tx = pool.begin().await.unwrap();
                    let proof = checkpoint::read(
                        &mut tx, work, paused.id, Kind::Wait, &paused.data["native_wait"],
                    ).await.unwrap();
                    // Even a valid blob digest cannot be attached to a different
                    // operation in SQL. Roll back before simulating a legacy wait.
                    let mut changed_wait = paused.data["native_wait"].clone();
                    changed_wait["operation_id"] = json!(Uuid::new_v4());
                    sqlx::query("UPDATE public.work_attempts SET data=jsonb_set(data,'{native_wait}',$2) WHERE id=$1")
                        .bind(paused.id).bind(&changed_wait).execute(&mut *tx).await.unwrap();
                    assert!(checkpoint::read(&mut tx, work, paused.id, Kind::Wait, &changed_wait).await.is_err());
                    tx.rollback().await.unwrap();
                    let mut record: Value =
                        serde_json::from_str(&encryption.decrypt(proof["record"].as_str().unwrap()).unwrap()).unwrap();
                    let resume = &mut record["continuation"];
                    let snapshot = resume
                        .as_object_mut()
                        .unwrap()
                        .remove("checkpoint")
                        .unwrap();
                    resume["journal"] = snapshot["data"]["effect_journal"].clone();
                    resume["version"] = json!(1);
                    let legacy = encryption.encrypt(&record.to_string());
                    let changed = sqlx::query("UPDATE public.work_attempts
                        SET data=jsonb_set(data,'{native_wait,record}',to_jsonb($2::text))
                        WHERE id=$1 AND status='WAITING_APPROVAL' AND data#>>'{native_wait,record}'=$3")
                        .bind(paused.id).bind(legacy).bind(sealed).execute(&pool).await.unwrap();
                    assert_eq!(changed.rows_affected(), 1);
                }
                let parked:bool=sqlx::query_scalar("SELECT i.status='paused' AND a.lease_token IS NULL
                AND EXISTS (SELECT FROM public.work w WHERE w.id=c.work_id AND w.paused AND w.lease_token IS NULL AND w.lease_expires_at IS NULL)
                AND NOT EXISTS(SELECT FROM public.llm_provider_permits p WHERE p.call_id=c.id)
                FROM public.llm_calls c JOIN public.llm_inference_attempts a ON c.inference_attempt_id=a.id
                JOIN public.llm_inferences i ON i.id=a.inference_id WHERE c.work_id=$1")
                .bind(work).fetch_one(&pool).await.unwrap();
                assert!(parked);
                assert_eq!(
                    client
                        .post(format!("{url}/resume"))
                        .bearer_auth(&owner_token)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::CONFLICT
                );
                if scenario == Expire && decisions.is_empty() {
                    sqlx::query("UPDATE public.service_action_authorizations SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
                        .bind(Uuid::parse_str(&id).unwrap()).execute(&pool).await.unwrap();
                    decisions.push(id);
                    continue;
                }
                let manual_hold =
                    matches!(scenario, Ask(false) | RevokeModel) && decisions.is_empty();
                if manual_hold {
                    let frozen = response(
                        client
                            .post(format!("{url}/pause"))
                            .bearer_auth(&owner_token),
                        StatusCode::OK,
                    )
                    .await;
                    assert_eq!(frozen["paused"], true);
                    assert_eq!(frozen["data"]["pause_reasons"], json!(["approval", "user"]));
                    let repeated = response(
                        client.post(format!("{url}/pause")).bearer_auth(&owner_token),
                        StatusCode::OK,
                    ).await;
                    assert_eq!(repeated["revision"], frozen["revision"]);
                    assert_eq!(repeated["updated_at"], frozen["updated_at"]);
                    assert_eq!(repeated["data"]["pause_reasons"], frozen["data"]["pause_reasons"]);
                }
                if matches!(scenario, Cancel | TerminatePaused) {
                    let stopped = if scenario == TerminatePaused {
                        let harnesses = base.replace("/work", "/harnesses");
                        let terminate = client
                            .post(format!("{harnesses}/agents/{agent}/work-blockers/terminate-paused"))
                            .bearer_auth(&owner_token);
                        let remaining = Box::pin(recovery::during_approval_poll(
                            &pool, work, Uuid::parse_str(&id).unwrap(),
                            response(terminate, StatusCode::OK),
                        )).await;
                        assert_eq!(remaining["paused_work_items"], json!([]));
                        response(
                            client.get(format!("{url}/full")).bearer_auth(&owner_token),
                            StatusCode::OK,
                        ).await
                    } else {
                        response(
                            client
                                .post(format!("{url}/cancel"))
                                .bearer_auth(&owner_token)
                                .header(CONTENT_TYPE, "application/json")
                                .body(json!({"expected_revision":full["revision"]}).to_string()),
                            StatusCode::OK,
                        ).await
                    };
                    assert_eq!(stopped["status"], "ERROR");
                    assert_eq!(stopped["paused"], false);
                    let late = client
                        .post(format!("{approvals}/{id}/answer"))
                        .bearer_auth(&owner_token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(json!({"approved":true,"remember":false}).to_string())
                        .send()
                        .await
                        .unwrap();
                    assert!(matches!(
                        late.status(),
                        StatusCode::NOT_FOUND | StatusCode::CONFLICT
                    ));
                    let closed:bool=sqlx::query_scalar("SELECT status='invalidated' AND encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1")
                         .bind(Uuid::parse_str(&id).unwrap()).fetch_one(&pool).await.unwrap();
                    assert!(closed);
                    assert_eq!(held, attempts(&pool, work).await);
                    assert_eq!(physical_calls(&pool, work).await, 1);
                    continue 'scenario;
                }
                if restart {
                    // A change in the defaults applies only to new runs. This
                    // continuation must keep both of the original allowances.
                    let initial = paused.data["native_text"]["claim"]["request_limit"]
                        .as_u64()
                        .unwrap();
                    assert!(initial >= 2);
                    sqlx::query(
                        "UPDATE public.params SET value=$1 WHERE name='WORK_AGENT_MAX_REQUESTS'",
                    )
                    .bind(if initial == 500 {
                        "499".to_owned()
                    } else {
                        (initial + 1).to_string()
                    })
                    .execute(&pool)
                    .await
                    .unwrap();
                    sqlx::query(
                        "UPDATE public.params SET value='1' WHERE name='WORK_AGENT_MAX_TOOL_CALLS'",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                    stop.cancel();
                    (&mut work_worker).await.unwrap();
                    (&mut inference_worker).await.unwrap();
                    assert!(paused.data.get("native_mutations").is_some());
                    assert_eq!(contact_count().await, previous_contacts + 1);
                }
                if matches!(scenario, Ask(true) | RestartAfterCreate) {
                    let root = *approval_root.get_or_insert_with(|| {
                        serde_json::from_value(paused.data["native_text"]["inference_id"].clone()).unwrap()
                    });
                    if restart && approval_cursor.is_none() {
                        approval_cursor = Some(Box::pin(approval_checks::snapshot(&execution, root))
                            .await["cursor"].clone());
                    }
                    let wait = Uuid::parse_str(&id).unwrap();
                    let decide = approval_checks::decide(&execution, root, wait, choice);
                    if scenario == Ask(true) && !decisions.is_empty() {
                        Box::pin(recovery::during_approval_poll(&pool, work, wait, decide)).await;
                    } else {
                        Box::pin(decide).await;
                    }
                } else {
                    let reply = response(
                        client
                            .post(format!("{approvals}/{id}/answer"))
                            .bearer_auth(&owner_token)
                            .header(CONTENT_TYPE, "application/json")
                            .body(json!({"approved":choice,"remember":false}).to_string()),
                        StatusCode::OK,
                    )
                    .await;
                    assert_eq!(reply["accepted"], true, "{reply}");
                }
                if manual_hold {
                    // This choice came from the existing Services API. The
                    // execution facade must see the decision during the hold.
                    let run = serde_json::from_value(
                        paused.data["native_text"]["inference_id"].clone(),
                    ).unwrap();
                    let held_view = Box::pin(approval_checks::snapshot(&execution, run)).await;
                    assert_eq!(held_view["status"]["state"], "paused");
                    assert_eq!(held_view["status"]["waits"], json!([]));
                    native_text::retry::wake_approvals(&pool, &mut None)
                        .await
                        .unwrap();
                    assert_eq!(attempts(&pool, work).await, held);
                    if scenario == RevokeModel {
                        set_provider_owner(&pool, standard_provider, other).await;
                    }
                    let release = response(
                        client
                            .post(format!("{url}/resume"))
                            .bearer_auth(&owner_token),
                        StatusCode::OK,
                    )
                    .await;
                    assert_ne!(
                        release["data"]["pause_reasons"],
                        json!(["approval", "user"])
                    );
                }
                if scenario == RevokeModel {
                    tokio::time::timeout(Duration::from_secs(10), async {
                        loop {
                            let failed = response(
                                client.get(format!("{url}/full")).bearer_auth(&owner_token),
                                StatusCode::OK,
                            )
                            .await;
                            if failed["status"] == "ERROR" {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    })
                    .await
                    .expect("admission without the original provider must close");
                    set_provider_owner(&pool, standard_provider, owner).await;
                    let decision:(String,bool)=sqlx::query_as("SELECT status,encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1")
                        .bind(Uuid::parse_str(&id).unwrap()).fetch_one(&pool).await.unwrap();
                    assert_eq!(
                        decision,
                        ("invalidated".into(), true),
                        "a failed resumption must release unconsumed authority"
                    );
                    assert_eq!(held, attempts(&pool, work).await);
                    assert_eq!(physical_calls(&pool, work).await, 1);
                    continue 'scenario;
                }
                assert!(!decisions.contains(&id));
                decisions.push(id);
                if restart {
                    (stop, settle, work_worker, inference_worker) = start_workers();
                    break;
                }
            }
        }
        let continuation =
            tokio::time::timeout(Duration::from_secs(10), provider.started.acquire()).await;
        if restart {
            sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_AGENT_MAX_REQUESTS'")
                .bind(&old_requests)
                .execute(&pool)
                .await
                .unwrap();
        }
        continuation
            .expect("Missing native tool continuation")
            .unwrap()
            .forget();
        // Interrupt the generation *after* contact_create was committed.
        // The replacement must see the previous tool response and must not
        // ask the model to propose the effect again.
        let interrupted = scenario == Create;
        if interrupted {
            let held = attempts(&pool, work).await;
            let turn = held.last().unwrap();
            compact_checkpoint(&turn.data["native_tools"], "record");
            compact_checkpoint(&turn.data["native_tools"], "recovery");
            let command = json!({"run_id":turn.data["agent_run"]["request_run_id"],"request_id":Uuid::new_v4(),"expected_control_version":0});
            let interrupt = || {
                response(
                    client
                        .post(format!("{url}/recover-call"))
                        .bearer_auth(&owner_token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(command.to_string()),
                    StatusCode::OK,
                )
            };
            assert_eq!(interrupt().await["state"], "requested");
            tokio::time::timeout(Duration::from_secs(12), provider.started.acquire())
                .await
                .expect("missed continuation after contact creation")
                .unwrap()
                .forget();
            assert_eq!(interrupt().await["state"], "accepted");
            provider.release.add_permits(1);
        }
        let paused_after_tool = matches!(scenario, PauseAfterCreate | DispatchedPauseAfterCreate);
        let restored_turn = paused_after_tool
            || dispatched
            || restart
            || matches!(scenario, LeaseAfterCreate | BothLeasesAfterCreate);
        if restored_turn {
            let held = attempts(&pool, work).await;
            let turn = held.last().unwrap();
            let inference: Uuid =
                serde_json::from_value(turn.data["native_text"]["inference_id"].clone()).unwrap();
            if paused_after_tool {
                let paused = response(
                    client
                        .post(format!("{url}/pause"))
                        .bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(paused["paused"], true);
            } else {
                let mut lost = pool.begin().await.unwrap();
                if scenario == BothLeasesAfterCreate {
                    let expired=sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp() WHERE id=$1 AND lease_token=$2 AND status='EXEC'").bind(work).bind(turn.lease_token).execute(&mut *lost).await.unwrap();
                    assert_eq!(expired.rows_affected(), 1);
                }
                let updated=sqlx::query("UPDATE public.llm_inference_attempts SET lease_expires_at=clock_timestamp() WHERE inference_id=$1 AND status='running'")
                .bind(inference).execute(&mut *lost).await.unwrap();
                assert_eq!(updated.rows_affected(), 1);
                lost.commit().await.unwrap();
                let store = crate::app::inference::store::InferenceStore::new(pool.clone());
                store.recover_expired().await.unwrap();
            }
            if !paused_after_tool {
                provider.release.add_permits(1);
            }
            let failed = tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    let body = response(
                        client.get(format!("{url}/full")).bearer_auth(&owner_token),
                        StatusCode::OK,
                    )
                    .await;
                    if body["status"] != "EXEC" {
                        break body;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap();
            if paused_after_tool {
                assert_eq!(failed["status"], "DISPATCH", "{failed}");
                assert_eq!(failed["paused"], true);
                provider.release.add_permits(1);
                response(
                    client
                        .post(format!("{url}/resume"))
                        .bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
            } else {
                assert_eq!(failed["status"], "ERROR", "{failed}");

                let state: String =
                    sqlx::query_scalar("SELECT status FROM llm_inferences WHERE id=$1")
                        .bind(inference)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                assert_eq!(state, "interrupted");
                response(
                    client
                        .post(format!("{url}/retry"))
                        .bearer_auth(&owner_token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(json!({"expected_revision":failed["revision"]}).to_string()),
                    StatusCode::OK,
                )
                .await;
            }
            if tokio::time::timeout(Duration::from_secs(12), provider.started.acquire())
                .await
                .map(|p| p.unwrap().forget())
                .is_err()
            {
                let body = response(
                    client.get(format!("{url}/full")).bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                panic!(
                    "No replacement generation after settled tool, status {}, feedback {}",
                    body["status"], body["feedback"]
                );
            }
            let resumed = attempts(&pool, work).await;
            assert_eq!(resumed.len(), held.len() + 1);
            let restored = resumed.last().unwrap();
            assert_eq!(restored.data["native_restore_from"], json!(turn.id));
            assert_ne!(restored.lease_token, turn.lease_token);
            assert_eq!(
                restored.data["native_tools"]["effects"],
                turn.data["native_tools"]["effects"]
            );
            assert_ne!(
                restored.data["native_tools"]["record"],
                turn.data["native_tools"]["record"]
            );
            compact_checkpoint(&restored.data["native_tools"], "record");
            compact_checkpoint(&restored.data["native_tools"], "recovery");
            assert_eq!(
                restored.data["agent_run"]["request_run_id"],
                turn.data["agent_run"]["request_run_id"]
            );
        }
        let call_count = if interrupted || restored_turn { 3 } else { 2 };
        if fail_after_mutation {
            provider.refuse.store(true, Ordering::SeqCst);
        }
        let pending = if scenario == Revoke {
            // Let the paid worker succeed while the Work publisher is offline.
            settle.cancel();
            (&mut work_worker).await.unwrap();
            let turn = attempts(&pool, work).await.pop().unwrap();
            let run = serde_json::from_value(turn.data["native_text"]["inference_id"].clone()).unwrap();
            provider.release.add_permits(1);
            Some((run, Box::pin(recovery::await_publication(&read_only, run)).await))
        } else {
            None
        };
        if revoked {
            // project_list contributes a description to the prompt even
            // when the model only calls team_list.
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                .bind(if scenario == RevokeDescription {
                    project
                } else {
                    service
                })
                .execute(&pool)
                .await
                .unwrap();
        }
        if pending.is_some() {
            settle = stop.child_token();
            work_worker = tokio::spawn(native_text::serve(
                pool.clone(), Some(encryption.clone()), settle.clone(),
            ));
        } else {
            provider.release.add_permits(1);
        }
        let full = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let body = response(
                    client.get(format!("{url}/full")).bearer_auth(&owner_token),
                    StatusCode::OK,
                )
                .await;
                if body["status"] != "EXEC" {
                    break body;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        let audit = attempts(&pool, work).await;
        assert_eq!(
            audit.len(),
            2 + decisions.len() + usize::from(restored_turn)
        );
        let final_attempt = audit.last().unwrap();
        for (index, id) in decisions.iter().enumerate() {
            let previous = &audit[index + 1];
            assert_eq!(previous.status, "WAITING_APPROVAL");
            assert_eq!(previous.data["native_wait"]["request_id"], *id);
            assert_eq!(
                previous.data["native_text"]["claim"]["request_limit"],
                final_attempt.data["native_text"]["claim"]["request_limit"]
            );
            assert_eq!(
                previous.data["native_text"]["claim"]["run_id"],
                final_attempt.data["native_text"]["claim"]["run_id"]
            );
            assert_ne!(previous.lease_token, final_attempt.lease_token);
        }
        let effects = &final_attempt.data["native_tools"]["effects"];
        if let Some(root) = approval_root {
            let finished = Box::pin(approval_checks::snapshot(&execution, root)).await;
            assert_eq!(finished["status"]["state"], "completed", "{finished:?}");
            assert_eq!(finished["status"]["waits"], json!([]));
            if let Some(after) = approval_cursor {
                Box::pin(approval_checks::reconnect_after_restore(&execution, root, after, &finished)).await;
            }
            let projected = finished["latest"]["result"]["effects"].as_array().unwrap();
            assert_eq!(projected.len(), effects.as_array().unwrap().len());
            for (record, proof) in effects.as_array().unwrap().iter().zip(projected) {
                assert_eq!(proof["operation_id"], record["operation_id"]);
                if record["rejected"] == true {
                    assert_eq!(proof["status"], "rejected");
                } else {
                    assert_eq!(proof["status"], "confirmed");
                    assert!(proof["receipt_ref"].is_string());
                }
            }
        }
        assert_eq!(
            effects.as_array().unwrap().len(),
            if mutation && !restart { 1 } else { 2 },
            "{effects}"
        );
        assert_eq!(
            physical_calls(&pool, work).await,
            call_count + i64::from(dispatched)
        );
        if fail_after_mutation {
            assert_eq!(full["status"], "ERROR", "{full}");
            assert_eq!(full["execution_result"]["failure"]["effects"], "possible");
            Box::pin(assert_fresh_submission(&pool, work, &full["revision"])).await;
            assert_eq!(contact_count().await, previous_contacts + 1);
        } else if revoked {
            assert_eq!(full["status"], "ERROR", "{full}");
            assert!(!full.to_string().contains(ANSWER_BODY));
            if let Some((run, cursor)) = pending {
                Box::pin(recovery::refused_publication(&read_only, run, cursor)).await;
            }
            let leaked:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id
                 WHERE c.work_id=$1 AND position($2 in e.payload::text)>0)",
            ).bind(work).bind(ANSWER_BODY).fetch_one(&pool).await.unwrap();
            assert!(!leaked);
        } else {
            assert_eq!(full["status"], "SUCCESS", "{full}");
            assert_eq!(full["execution_result"]["result"], ANSWER);
            let expected = if mutation {
                "contact_create"
            } else {
                "team_list"
            };
            let expected_tools = if restart {
                json!([expected, "team_list"])
            } else {
                json!([expected])
            };
            assert_eq!(full["execution_result"]["tools_used"], expected_tools);
            assert_eq!(
                full["execution_result"]["usage"]["tool_calls"],
                effects.as_array().unwrap().len()
            );
            assert_eq!(
                full["dispatch_result"]["decision_inference"].is_object(),
                dispatched
            );
            let total = 0.026 + audit[0].cost;
            assert!((full["cost"].as_f64().unwrap() - total).abs() < 1e-9);
            assert!((audit.iter().map(|a| a.cost).sum::<f64>() - total).abs() < 1e-9);
            let result = &full["execution_result"];
            assert_eq!(result["usage"]["requests"], call_count, "{result}");
            assert_eq!(result["usage"]["input_tokens"], 14);
            assert_eq!(result["usage"]["output_tokens"], 6);
            assert!((result["cost"].as_f64().unwrap() - 0.026).abs() < 1e-9);
            assert_eq!(result["usage"]["cost"], result["cost"]);
            let calls = result["metadata"]["llm_call_ids"].as_array().unwrap();
            assert_eq!(calls.len(), call_count as usize);
            assert_ne!(calls[0], calls[1]);
            let reports: Vec<Value> = sqlx::query_scalar(
                "SELECT tool_calls FROM public.llm_calls WHERE work_id=$1 AND purpose='agent.exec'
                    ORDER BY started_at,id",
            )
            .bind(work)
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(reports.len(), call_count as usize);
            assert_eq!(
                reports[0].as_array().unwrap().len(),
                effects.as_array().unwrap().len()
            );
            for report in &reports[1..] {
                assert_eq!(report, &json!([]));
            }
            for report in reports[0].as_array().unwrap() {
                assert!(report.get("arguments").is_none());
                assert!(report.get("result").is_none());
            }
            assert_eq!(effects[0]["tool_name"], expected);
            assert_eq!(
                effects[0]["rejected"],
                ask == Some(false) || scenario == BadArguments
            );
            if scenario == BadArguments {
                assert_eq!(effects[1]["rejected"], false);
            }
            if matches!(scenario, Read | BadArguments | Ask(_)) {
                let incidents: Vec<Value> = sqlx::query_scalar(
                    "SELECT jsonb_build_object(
                        'linked', i.work_attempt_id=c.work_attempt_id AND i.run_uuid=c.agent_run_id,
                        'recovered', i.recovered_at>=i.occurred_at, 'driver',i.driver_code,
                        'call',i.llm_call_id,'tool',i.tool_name,'external',i.tool_call_external_id,
                        'category',i.category,'code',i.error_code,'trace',t.payload)
                     FROM public.failure_incidents i
                     LEFT JOIN public.llm_calls c ON c.id=i.llm_call_id
                     LEFT JOIN public.failure_incident_traces t ON t.incident_id=i.id
                     WHERE i.work_id=$1 AND i.kind='tool' AND i.phase='tool_execution'",
                )
                .bind(work)
                .fetch_all(&pool)
                .await
                .unwrap();
                // The approval decision remains in the receipts, not in the failure journal.
                assert_eq!(incidents.len(), usize::from(scenario == BadArguments));
                if let Some(incident) = incidents.first() {
                    assert_eq!(incident["linked"], true);
                    assert_eq!(incident["recovered"], true);
                    assert_eq!(incident["driver"], "internal");
                    assert_eq!(incident["call"], calls[0]);
                    assert_eq!(incident["tool"], expected);
                    assert!(incident["external"].is_null());
                    assert_eq!(
                        incident["trace"],
                        json!({"source":"agent_driver.tool_event",
                               "operation_id":reports[0][0]["id"]})
                    );
                    assert_eq!(incident["category"], "validation");
                    assert_eq!(incident["code"], "invalid_arguments");
                }
            }
            if restart {
                assert_eq!(effects[1]["tool_name"], "team_list");
                assert_eq!(effects[1]["request_id"], decisions[0]);
                assert_eq!(effects[1]["rejected"], false);
            } else if ask.is_some() {
                assert_eq!(effects[1]["rejected"], ask == Some(true));
                assert_eq!(effects[0]["request_id"], decisions[0]);
                assert_eq!(effects[1]["request_id"], decisions[1]);
            }
            if scenario == Expire {
                let expired:bool=sqlx::query_scalar("SELECT status='expired' AND encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1")
                    .bind(Uuid::parse_str(&decisions[0]).unwrap()).fetch_one(&pool).await.unwrap();
                assert!(expired);
            }
            if !mutation {
                let proof = final_attempt.data["native_context"]
                    .as_str()
                    .expect("sealed project grant");
                assert!(!proof.contains("project_list"));
            }
            assert!(final_attempt.data.get("native_wait").is_none());
            if mutation {
                assert_eq!(contact_count().await, previous_contacts + 1);
                assert_eq!(
                    final_attempt.data.get("native_mutations").is_some(),
                    !restart && !restored_turn
                );
                assert!(
                    !final_attempt.data["native_tools"]
                        .to_string()
                        .contains("synthetic-tool-")
                );
            }
        }
    }

    // The full proposal must fit before the first tool is dispatched. A
    // partially approved batch would leave an extra contact behind.
    let before_limit = contact_count().await;
    let limited = response(create(None), StatusCode::CREATED).await;
    let id: Uuid = serde_json::from_value(limited["id"].clone()).unwrap();
    native_text::historical::forced(&pool, id).await;
    let url = format!("{base}/{id}");
    response(
        client.post(format!("{url}/run")).bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    let limited = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let item = response(
                client.get(format!("{url}/full")).bearer_auth(&owner_token),
                StatusCode::OK,
            )
            .await;
            if item["status"] != "EXEC" {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("tool budget must reject a whole oversized batch");
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='WORK_AGENT_MAX_TOOL_CALLS'")
        .bind(old_limit)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        limited["status"], "ERROR",
        "Tool limit must apply before the first mutation"
    );
    assert_eq!(physical_calls(&pool, id).await, 1);
    assert_eq!(contact_count().await, before_limit);
    }
    shutdown.cancel();
    work_worker.await.unwrap();
    inference_worker.await.unwrap();
    server.abort();
    upstream.abort();
}

async fn check_terminal_events(pool: &PgPool, execution: &Attempt, result: &Value) {
    use crate::app::inference::store::{EventData, InferenceStore};

    let producer = &result["metadata"]["producer"];
    let claim = &execution.data["native_text"]["claim"];
    assert_eq!(producer["level"], "agent_call");
    assert_eq!(producer["call_id"], claim["run_id"]);
    let attempt = serde_json::from_value(producer["attempt_id"].clone()).unwrap();
    let inference =
        serde_json::from_value(execution.data["native_text"]["inference_id"].clone()).unwrap();
    let store = InferenceStore::new(pool.clone());
    let batch = store.read_events(inference, attempt, 0, 100).await.unwrap();
    let (last, messages) = batch.events.split_last().expect("terminal event");
    for event in &batch.events {
        assert_eq!(json!(event.producer), *producer);
    }
    assert!(
        messages
            .iter()
            .all(|event| matches!(event.data, EventData::Message { .. }))
    );
    let EventData::Result { result: stored } = &last.data else {
        panic!("the final inference event must carry the result");
    };
    assert_eq!(stored["result"], result["result"]);
    assert_eq!(stored["metadata"]["producer"], *producer);
    assert_eq!(
        stored["metadata"]["sequence"],
        result["metadata"]["sequence"]
    );
    if claim["driver"] == "internal" {
        assert_eq!(result["metadata"]["sequence"], last.sequence);
    } else {
        // Claude stamps the live SDK stream. Its private deltas are not
        // replayed as inference events. Resume at the durable cursor.
        assert_eq!(claim["driver"], "claude_embedded");
        assert!(messages.is_empty());
        assert_eq!(last.sequence, 1);
        assert!(result["metadata"]["sequence"].as_u64().unwrap() > 1);
    }
    let tail = store
        .read_events(inference, attempt, last.sequence, 100)
        .await
        .unwrap();
    assert!(tail.events.is_empty());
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
         LEFT JOIN public.llm_calls c ON c.work_id=$1 AND (
             c.inference_attempt_id=a.id OR (
                i.authority->>'manual_driver'='true' AND c.inference_attempt_id IS NULL
                AND c.work_attempt_id=(i.authority#>>'{origin_claim,claim,attempt_id}')::uuid
                AND c.agent_run_id=(i.request->>'run_id')::uuid))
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
    if model == "fixture-work-dispatch-model" {
        return super::dispatcher_reply(Json(request)).await.into_response();
    }
    assert!(matches!(model, STANDARD | HIGH));
    let mutation = request["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "contact_create")
    });
    let invalid = provider.invalid_arguments.load(Ordering::SeqCst);
    let (name, arguments) = if invalid {
        ("team_list", json!({"not_in_schema":true}))
    } else if mutation {
        (
            "contact_create",
            json!({"display_name":"Synthetic tool","email":format!("synthetic-tool-{}@example.org",Uuid::new_v4())}),
        )
    } else {
        ("team_list", json!({}))
    };
    let tools = request["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name));
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let team_list = request["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "team_list")
    });
    if tools && last["role"] == "user" {
        let mut proposal = json!({"id":"tool_turn","object":"chat.completion.chunk","created":1,
            "model":model,"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,
                "id":"call_directory","type":"function","function":{"name":name,"arguments":arguments.to_string()}}]},"finish_reason":null}]});
        if team_list {
            proposal["choices"][0]["delta"]["tool_calls"].as_array_mut().unwrap().push(json!({"index":1,"id":"second_page","type":"function","function":{"name":"team_list","arguments":json!({"limit":1}).to_string()}}));
        }
        let end = json!({"id":"tool_turn","object":"chat.completion.chunk","created":1,
            "model":model,"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
        return (
            [(CONTENT_TYPE, "text/event-stream")],
            format!("data: {proposal}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
        )
            .into_response();
    }
    if tools {
        assert_eq!(last["role"], "tool");
        if team_list {
            let calls = request["messages"].as_array().unwrap();
            assert_eq!(calls[calls.len() - 2]["tool_call_id"], "call_directory");
            if invalid {
                let feedback = calls[calls.len() - 2]["content"].as_str().unwrap();
                assert!(feedback.contains("Invalid tool arguments"));
                assert!(!feedback.contains("not_in_schema"));
            }
            assert_eq!(last["tool_call_id"], "second_page");
        } else {
            assert_eq!(last["tool_call_id"], "call_directory");
        }
        assert!(!last["content"].as_str().unwrap().is_empty());
    } else {
        assert!(request["tools"].is_null() || request["tools"] == json!([]));
        assert!(
            request["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("Answer the synthetic explicit work")
        );
    }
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
