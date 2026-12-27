use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    contracts::{Observation, Request, Snapshot},
    coordinator::{AuthorizedProvider, Effects, turn, turn_next},
    provider::{Provider, Transport},
    router,
    store::{self, Delivery, Lease, RunError, WorkerScope},
};
use crate::{app::llm::provider_resources, core::http::AppState};

struct Sandbox {
    kind: Provider,
    provider: String,
    journaled: std::sync::Arc<AtomicBool>,
    writes: AtomicUsize,
    refuse_write: AtomicBool,
    provider_uri: String,
    settlements: AtomicUsize,
}

impl Effects for Sandbox {
    async fn provider(
        &self,
        _lease: &Lease,
        _request: &Request,
    ) -> Result<AuthorizedProvider, RunError> {
        Ok(AuthorizedProvider {
            provider: self.kind,
            transport: Transport::new(&self.provider, "synthetic-only".into()).unwrap(),
            callback: String::new(),
        })
    }
    async fn journal_submission(
        &self,
        _tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        request: &Request,
    ) -> Result<(Uuid, AuthorizedProvider), RunError> {
        self.journaled.store(true, SeqCst);
        Ok((Uuid::new_v4(), self.provider(lease, request).await?))
    }
    async fn journal_observation(
        &self,
        _lease: &Lease,
        _call: Uuid,
        _observation: &Observation,
    ) -> Result<(), RunError> {
        Ok(())
    }
    async fn authorize_delivery_in(
        &self,
        _tx: &mut Transaction<'_, Postgres>,
        _lease: &Lease,
    ) -> Result<(), RunError> {
        Ok(())
    }
    async fn create_file(&self, _lease: &Lease, delivery: &Delivery) -> Result<String, RunError> {
        assert_eq!(delivery.content, b"ID3synthetic");
        self.writes.fetch_add(1, SeqCst);
        if self.refuse_write.load(SeqCst) {
            return Err(RunError::InvalidOutput);
        }
        Ok(self.provider_uri.clone())
    }
    async fn settle(
        &self,
        _tx: &mut Transaction<'_, Postgres>,
        _lease: &Lease,
        _outcome: &Snapshot,
    ) -> Result<(), RunError> {
        self.settlements.fetch_add(1, SeqCst);
        Ok(())
    }
}

async fn start(app: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}

async fn actor(pool: &PgPool, privilege: Option<&str>) -> (i32, String) {
    let marker = Uuid::new_v4();
    let user = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("media-{marker}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("media-{marker}"))
        .fetch_one(pool)
        .await
        .unwrap();
    if let Some(privilege) = privilege {
        assert_eq!(
            sqlx::query(
                "INSERT INTO role_privileges(role_id,privilege_id)
          SELECT $1,id FROM privileges WHERE code=$2"
            )
            .bind(role)
            .bind(privilege)
            .execute(pool)
            .await
            .unwrap()
            .rows_affected(),
            1
        );
    }
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_{marker}");
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic multimedia test','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

async fn insert_agent(pool: &PgPool, owner: i32) -> i32 {
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES($1,'M') RETURNING id")
            .bind(format!("Synthetic {}", Uuid::new_v4()))
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,first_name,last_name,code)
         VALUES($1,$2,'Synthetic','Agent',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("test-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_run(pool: &PgPool, owner: i32, checkpoint: Value) -> Uuid {
    let agent = insert_agent(pool, owner).await;
    let run = Uuid::new_v4();
    sqlx::query("INSERT INTO multimedia_generations(id,agent_id,input,checkpoint,callback_token,status,created_at,updated_at)
        VALUES($1,$2,$3,$4,'synthetic-callback','queued',now(),now())")
        .bind(run).bind(agent).bind(json!({"request":{
            "model":"eleven_text_to_sound_v2","operation":"sound_generate","prompt":"Illustrative bird song","duration":2,
        }})).bind(checkpoint).execute(pool).await.unwrap();
    run
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_multimedia_submission_delivery_and_repair_never_repeat_an_uncertain_effect() {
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
    let (owner, token) = actor(&pool, Some("SERVICE_EDIT")).await;
    let (_, outsider) = actor(&pool, Some("SERVICE_EDIT")).await;
    let (_, unprivileged) = actor(&pool, None).await;
    let run = insert_run(&pool, owner, json!({})).await;
    let journaled = std::sync::Arc::new(AtomicBool::new(false));
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let (base, provider) = start(
        Router::new()
            .route(
                "/v1/sound-generation",
                post(
                    |State((journaled, calls)): State<(
                        std::sync::Arc<AtomicBool>,
                        std::sync::Arc<AtomicUsize>,
                    )>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        assert!(journaled.load(SeqCst));
                        calls.fetch_add(1, SeqCst);
                        assert_eq!(headers["xi-api-key"], "synthetic-only");
                        assert_eq!(body["text"], "Illustrative bird song");
                        assert_eq!(body["duration_seconds"], 2);
                        ([("content-type", "audio/mpeg")], b"ID3synthetic".as_slice())
                    },
                ),
            )
            .with_state((journaled.clone(), calls.clone())),
    )
    .await;
    let effects = Sandbox {
        kind: Provider::ElevenLabs,
        provider: format!("{base}/v1"),
        journaled,
        writes: AtomicUsize::new(0),
        refuse_write: AtomicBool::new(true),
        provider_uri: format!("file://{}", Uuid::new_v4()),
        settlements: AtomicUsize::new(0),
    };
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let (base, api) = start(router::routes().with_state(state)).await;
    let client = provider_resources::client().unwrap();
    let callback = format!("{base}/api/multimedia/callback/{run}");
    let status = |value: &'static str| {
        client
            .post(format!("{callback}/{value}"))
            .body("not a JSON body")
            .send()
    };
    assert_eq!(status("bad").await.unwrap().status(), StatusCode::NOT_FOUND);
    let unknown = Uuid::new_v4();
    assert_eq!(
        client
            .post(format!(
                "{base}/api/multimedia/callback/{unknown}/synthetic-callback"
            ))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for _ in 0..2 {
        let response = status("synthetic-callback").await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap(),
            json!({"received": true})
        );
    }
    assert_eq!(calls.load(SeqCst), 0);
    assert!(store::list_receipts(&pool, run).await.unwrap().is_empty());
    let list = format!("{base}/api/multimedia/runs/{run}/deliveries");
    assert_eq!(
        client
            .get(&list)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&list)
            .bearer_auth(&unprivileged)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client.get(&list).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    let pending = store::list_receipts(&pool, run).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].delivery_started);
    assert_eq!(effects.writes.load(SeqCst), 0);
    turn(&pool, run, &effects).await.unwrap();
    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(effects.writes.load(SeqCst), 1);
    let receipt = pending[0].id;
    let resolve = format!("{list}/{receipt}/resolve");
    let repair = |bearer: &str, reason: &str| {
        client
            .post(&resolve)
            .bearer_auth(bearer)
            .header("content-type", "application/json")
            .body(
                json!({"attempt_number":1,"decision":"retry_absent","evidence":reason}).to_string(),
            )
            .send()
    };
    assert_eq!(
        repair(&token, "Checked the synthetic destination")
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE multimedia_output_receipts SET delivery_lease_until=now()-interval '1 second' WHERE id=$1")
        .bind(receipt).execute(&pool).await.unwrap();
    assert_eq!(
        client
            .post(&resolve)
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        repair(&unprivileged, "Checked by an unprivileged user")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let empty = repair(&token, " ").await.unwrap();
    assert_eq!(empty.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let detail: Value = serde_json::from_slice(&empty.bytes().await.unwrap()).unwrap();
    assert_eq!(detail["detail"][0]["loc"], json!(["body", "evidence"]));
    for (id, attempt, uri, status) in [
        (Uuid::new_v4(), 1, None, StatusCode::NOT_FOUND),
        (receipt, 2, None, StatusCode::CONFLICT),
        (
            receipt,
            1,
            Some("console://wrong.mp3"),
            StatusCode::CONFLICT,
        ),
    ] {
        let response = client
            .post(format!("{list}/{id}/resolve"))
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .body(
                json!({"attempt_number":attempt,"decision":"retry_absent","uri":uri,
                "evidence":"Checked the synthetic destination"})
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
    assert_eq!(
        repair(&outsider, "Checked the synthetic destination")
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (first, duplicate) = tokio::join!(
        repair(&token, "Checked"),
        repair(&token, "Checked")
    );
    for response in [first, duplicate] {
        let response = response.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap(),
            json!({"resolved":true})
        );
    }
    let audit: Vec<(i32, i32, String)> = sqlx::query_as(
        "SELECT actor_user_id,attempt_number,decision
         FROM multimedia_delivery_resolutions WHERE receipt_id=$1",
    )
    .bind(receipt)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, vec![(owner, 1, String::from("retry_absent"))]);
    assert_eq!(
        repair(&token, "Conflicting synthetic evidence")
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    effects.refuse_write.store(false, SeqCst);
    turn(&pool, run, &effects).await.unwrap();
    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(effects.writes.load(SeqCst), 2);
    assert_eq!(calls.load(SeqCst), 1);
    let (status, result): (String, Value) =
        sqlx::query_as("SELECT status,output FROM multimedia_generations WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "success");
    assert_eq!(result["files"][0]["uri"], effects.provider_uri);
    let redacted: Value = serde_json::from_slice(
        &client
            .get(&list)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(redacted[0].get("content").is_none());
    assert_eq!(redacted[0]["delivery_attempts"], 2);
    assert_eq!(redacted[0]["uri"], effects.provider_uri);
    assert_eq!(
        repair(&token, "Checked the synthetic destination")
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let (new_owner, reader) = actor(&pool, Some("SERVICE_ACCESS")).await;
    sqlx::query(
        "UPDATE agents SET user_id=$1
         WHERE id=(SELECT agent_id FROM multimedia_generations WHERE id=$2)",
    )
    .bind(new_owner)
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    for (bearer, expected) in [(&token, StatusCode::NOT_FOUND), (&reader, StatusCode::OK)] {
        assert_eq!(
            client
                .get(&list)
                .bearer_auth(bearer)
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    assert_eq!(
        repair(&reader, "Checked the synthetic destination")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    let interrupted = insert_run(
        &pool,
        owner,
        json!({"multimedia_version":1,"submission":"started","call_id":Uuid::new_v4()}),
    )
    .await;
    turn(&pool, interrupted, &effects).await.unwrap();
    turn(&pool, interrupted, &effects).await.unwrap();
    let (status, error): (String, Value) =
        sqlx::query_as("SELECT status,error FROM multimedia_generations WHERE id=$1")
            .bind(interrupted)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "unknown");
    assert_eq!(error["code"], "submission_unknown");
    assert_eq!(calls.load(SeqCst), 1);
    provider.abort();
    api.abort();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_multimedia_visible_lookup_requires_current_policy_and_exact_run_owner() {
    use super::admission::{visible_lookup_available_in, visible_lookup_in};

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
    let (owner, _) = actor(&pool, None).await;
    let run = insert_run(&pool, owner, json!({})).await;
    let another_run = insert_run(&pool, owner, json!({})).await;
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM multimedia_generations WHERE id=$1")
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('multimedia','Multimedia','','{\"params\":{}}')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true)
         ON CONFLICT ON CONSTRAINT uq_connection_agent_service DO UPDATE SET active=true RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    assert!(!visible_lookup_available_in(&mut tx, agent).await.unwrap());
    assert!(
        visible_lookup_in(&mut tx, agent, run)
            .await
            .unwrap()
            .is_none()
    );
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    crate::app::connection::capabilities::write(
        &mut tx,
        connection,
        service,
        crate::app::services::native_capabilities::MULTIMEDIA_GET_RUN.capability(),
        crate::app::connection::capabilities::Level::Connection,
        crate::app::connection::capabilities::State::Enabled,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    assert!(visible_lookup_available_in(&mut tx, agent).await.unwrap());
    let result = visible_lookup_in(&mut tx, agent, run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({
            "generation_id":run,"run_id":run,"status":"queued","error":null,"output":null
        })
    );
    assert!(
        visible_lookup_in(&mut tx, agent, another_run)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        visible_lookup_in(&mut tx, agent, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    tx.commit().await.unwrap();

    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(!visible_lookup_available_in(&mut tx, agent).await.unwrap());
    assert!(
        visible_lookup_in(&mut tx, agent, run)
            .await
            .unwrap()
            .is_none()
    );
    let untouched = sqlx::query_scalar::<_, bool>(
        "SELECT status='queued' AND lease_token IS NULL AND checkpoint='{}'::jsonb
         FROM multimedia_generations WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(untouched);
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_multimedia_scheduler_recovers_and_tracks_confirmed_cancellation_once() {
    use axum::extract::Query;
    use std::sync::Arc;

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
    let (owner, _) = actor(&pool, None).await;
    let legacy = insert_run(
        &pool,
        owner,
        json!({"multimedia_version":1,"provider_state":"waiting"}),
    )
    .await;
    let mut native_checkpoint = store::initial_checkpoint();
    native_checkpoint["submission"] = json!("accepted");
    native_checkpoint["external_id"] = json!("synthetic-track");
    let run = insert_run(&pool, owner, native_checkpoint).await;
    sqlx::query("UPDATE multimedia_generations SET updated_at='2000-01-01' WHERE id=$1")
        .bind(legacy)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE multimedia_generations SET updated_at='2000-01-02',status='cancelling',
         input=jsonb_set(input,'{request}', $2) WHERE id=$1",
    )
    .bind(run)
    .bind(json!({"operation":"music_generate","model":"V5","prompt":"Synthetic melody",
        "resolution":null,"aspect_ratio":null}))
    .execute(&pool)
    .await
    .unwrap();
    let stale = store::claim_next(&pool, WorkerScope::RustFixtures)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stale.id, run);
    assert!(store::claim(&pool, run).await.unwrap().is_none());
    sqlx::query(
        "UPDATE multimedia_generations SET lease_expires_at=now()+interval '1 minute' WHERE id=$1",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO multimedia_output_receipts
         (id,generation_id,ordinal,external_id,media_type,delivery_started,delivery_lease_until)
         SELECT gen_random_uuid(),id,n,n::text,'audio/mpeg',true,
                CASE WHEN n=0 THEN now()-interval '1 minute' ELSE lease_expires_at END
         FROM multimedia_generations CROSS JOIN generate_series(0,4) n WHERE id=$1",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    store::renew(&pool, &stale).await.unwrap();
    let receipts = store::list_receipts(&pool, run).await.unwrap();
    assert_eq!(receipts.len(), 5);
    assert!(receipts[0].delivery_lease_until.unwrap() < chrono::Utc::now());
    assert!(receipts[1..].iter().all(
        |r| r.delivery_lease_until.unwrap() > chrono::Utc::now() + chrono::Duration::minutes(1)
    ));
    sqlx::query("DELETE FROM multimedia_output_receipts WHERE generation_id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let expire = async || {
        sqlx::query("UPDATE multimedia_generations SET lease_expires_at=now()-interval '1 second',updated_at='2000-01-02' WHERE id=$1")
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
    };
    expire().await;
    let live = store::claim_next(&pool, WorkerScope::RustFixtures)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.id, run);
    assert_ne!(stale.token, live.token);
    assert!(matches!(
        store::renew(&pool, &stale).await,
        Err(RunError::LostLease)
    ));
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        store::lock(&mut tx, &stale).await,
        Err(RunError::LostLease)
    ));
    tx.rollback().await.unwrap();
    store::release(&pool, &stale, false, false).await.unwrap();
    assert!(store::claim(&pool, run).await.unwrap().is_none());
    store::release(&pool, &live, false, false).await.unwrap();

    let polls = Arc::new(AtomicUsize::new(0));
    let (endpoint, remote) = start(
        Router::new()
            .route(
                "/generate/record-info",
                get(
                    |State(polls): State<Arc<AtomicUsize>>, Query(query): Query<std::collections::HashMap<String, String>>| async move {
                        assert_eq!(query["taskId"], "synthetic-track");
                        let code = if polls.fetch_add(1, SeqCst) == 0 {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::OK
                        };
                        (code, Json(json!({"code":200,"data":{"status":"PENDING"}})))
                    },
                ),
            )
            .with_state(polls.clone()),
    )
    .await;
    let effects = Sandbox {
        kind: Provider::SunoApi,
        provider: endpoint,
        journaled: Arc::new(AtomicBool::new(false)),
        writes: AtomicUsize::new(0),
        refuse_write: AtomicBool::new(false),
        provider_uri: String::new(),
        settlements: AtomicUsize::new(0),
    };
    assert_eq!(
        turn_next(&pool, &effects, WorkerScope::RustFixtures)
            .await
            .unwrap(),
        Some(run)
    );
    let retrying: (String, bool, Value) = sqlx::query_as(
        "SELECT status,lease_expires_at > now()+interval '10 seconds',error
         FROM multimedia_generations WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retrying.0, "cancelling");
    assert!(retrying.1);
    assert_eq!(retrying.2["code"], "provider_retrying");
    assert!(store::claim(&pool, run).await.unwrap().is_none());
    expire().await;
    assert_eq!(
        turn_next(&pool, &effects, WorkerScope::RustFixtures)
            .await
            .unwrap(),
        Some(run)
    );
    let pending: (String, bool, bool) = sqlx::query_as(
        "SELECT status,lease_token IS NULL,lease_expires_at > now() FROM multimedia_generations WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending, ("cancelling".into(), true, true));
    assert_eq!(polls.load(SeqCst), 2);
    assert!(store::claim(&pool, run).await.unwrap().is_none());
    expire().await;
    // Recover a confirmed cancellation already persisted by a previous worker.
    // The remaining audio provider does not report remote cancellation.
    let lease = store::claim(&pool, run).await.unwrap().unwrap();
    store::observe(&pool, &lease, None, super::contracts::Status::Cancelled, None, None)
        .await
        .unwrap();
    store::release(&pool, &lease, false, false).await.unwrap();
    assert_eq!(
        turn_next(&pool, &effects, WorkerScope::RustFixtures)
            .await
            .unwrap(),
        Some(run)
    );
    let terminal: (String, Value, bool) = sqlx::query_as(
        "SELECT status,output,authorization_settled AND lease_token IS NULL AND lease_expires_at IS NULL
         FROM multimedia_generations WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        terminal,
        (
            "cancelled".into(),
            json!({"cost":null,"cost_quality":"unknown"}),
            true
        )
    );
    assert_eq!(
        store::claim(&pool, run)
            .await
            .unwrap()
            .map(|lease| lease.id),
        None
    );
    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(polls.load(SeqCst), 2);
    assert_eq!(effects.settlements.load(SeqCst), 1);
    assert_eq!(effects.writes.load(SeqCst), 0);
    assert!(!effects.journaled.load(SeqCst));
    let legacy_untouched: bool = sqlx::query_scalar(
        "SELECT status='queued' AND lease_token IS NULL FROM multimedia_generations WHERE id=$1",
    )
    .bind(legacy)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(legacy_untouched);
    remote.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database and file store"]
async fn postgres_multimedia_managed_files_publish_once_and_prove_recovered_content() {
    use crate::{app::file_share::managed, core::storage};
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
    let root = storage::configured_file_root().expect("isolated managed storage root");
    let store_id: Uuid = sqlx::query_scalar(
        "INSERT INTO public.file_stores(id,code) VALUES($1,'disk')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .bind(Uuid::new_v4())
    .fetch_one(&pool)
    .await
    .unwrap();
    tokio::fs::create_dir_all(&root).await.unwrap();
    tokio::fs::write(root.join(".store-uuid"), store_id.to_string())
        .await
        .unwrap();
    let (owner, token) = actor(&pool, Some("SERVICE_EDIT")).await;
    let (stranger, _) = actor(&pool, Some("SERVICE_EDIT")).await;
    let seed = |owner| {
        insert_run(
            &pool,
            owner,
            json!({"provider_state":"success","output_count":1}),
        )
    };
    let run = seed(owner).await;
    let crashed = seed(owner).await;
    let shared = seed(owner).await;
    let other = seed(stranger).await;
    let bytes = b"ID3synthetic managed content";
    async fn prepared(pool: &PgPool, run: Uuid, lost: bool, bytes: &[u8]) -> (Uuid, i32) {
        let agent=sqlx::query_scalar::<_, i32>(
            "UPDATE multimedia_generations SET input=input||'{\"destination\":\"file://\"}', status='waiting'
             WHERE id=$1 RETURNING agent_id",
        ).bind(run).fetch_one(pool).await.unwrap();
        let receipt = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO multimedia_output_receipts(id,generation_id,ordinal,external_id,media_type,
                content,delivery_started,delivery_attempts,delivery_lease_until)
             VALUES($1,$2,0,'synthetic','audio/mpeg',$3,$4,CASE WHEN $4 THEN 1 ELSE 0 END,
                 CASE WHEN $4 THEN now()- interval '1 minute' ELSE NULL END)",
        ).bind(receipt).bind(run).bind(bytes).bind(lost).execute(pool).await.unwrap();
        (receipt, agent)
    }
    let (receipt, agent) = prepared(&pool, run, false, bytes).await;
    let (lost, crashed_agent) = prepared(&pool, crashed, true, bytes).await;
    let (unconfirmed, recipient) = prepared(&pool, shared, true, bytes).await;
    let (_, other_agent) = prepared(&pool, other, false, bytes).await;
    let effects = Sandbox {
        kind: Provider::ElevenLabs,
        provider: String::new(),
        journaled: Default::default(),
        writes: AtomicUsize::new(0),
        refuse_write: AtomicBool::new(true),
        provider_uri: String::new(),
        settlements: AtomicUsize::new(0),
    };
    turn(&pool, run, &effects).await.unwrap();
    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(effects.writes.load(SeqCst), 0);
    let read = tokio::fs::read(root.join(storage::file_key(receipt)))
        .await
        .unwrap();
    assert_eq!(read, bytes);
    let (status, result): (String, Value) =
        sqlx::query_as("SELECT status,output FROM multimedia_generations WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "success");
    assert_eq!(result["files"][0]["uri"], format!("file://{receipt}"));
    let owner: i32 = sqlx::query_scalar("SELECT agent_id FROM file_owners WHERE file_id=$1")
        .bind(receipt)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner, agent);
    let alias: String = sqlx::query_scalar("SELECT uri FROM file_aliases WHERE file_id=$1")
        .bind(receipt)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(alias, format!("agent-file://{agent}/{receipt}"));
    assert_eq!(
        store::list_receipts(&pool, run).await.unwrap()[0].delivery_attempts,
        1
    );

    // Bytes and registry survived the external call, but the prior runner did not confirm delivery.
    let other_file = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let allowed_uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: lost,
            agent_id: crashed_agent,
            name: "Recovered synthetic.mp3",
            media_type: "audio/mpeg",
            content: bytes.to_vec(),
        },
    )
    .await
    .unwrap();
    let other_uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: other_file,
            agent_id: other_agent,
            name: "Other synthetic.mp3",
            media_type: "audio/mpeg",
            content: bytes.to_vec(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (base, api) = start(router::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    }))
    .await;
    let client = provider_resources::client().unwrap();
    let attach = |uri: &str| {
        client.post(format!("{base}/api/multimedia/runs/{crashed}/deliveries/{lost}/resolve"))
        .bearer_auth(&token).header("content-type","application/json")
        .body(json!({"attempt_number":1,"decision":"attach","uri":uri,"evidence":"Matched the synthetic destination bytes."}).to_string())
        .send()
    };
    assert_eq!(
        attach(&other_uri).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let path = root.join(storage::file_key(lost));
    tokio::fs::write(&path, vec![0; bytes.len()]).await.unwrap();
    assert_eq!(
        attach(&allowed_uri).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    tokio::fs::write(&path, bytes).await.unwrap();
    let supplied = allowed_uri.to_ascii_uppercase();
    for _ in 0..2 {
        assert_eq!(attach(&supplied).await.unwrap().status(), StatusCode::OK);
    }
    let submitted: String =
        sqlx::query_scalar("SELECT uri FROM multimedia_delivery_resolutions WHERE receipt_id=$1")
            .bind(lost)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(submitted, supplied);
    turn(&pool, crashed, &effects).await.unwrap();
    let (status, result): (String, Value) =
        sqlx::query_as("SELECT status,output FROM multimedia_generations WHERE id=$1")
            .bind(crashed)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "success");
    assert_eq!(result["files"][0]["uri"], allowed_uri);
    assert_eq!(effects.writes.load(SeqCst), 0);

    // Sharing the parent authorizes its attachment, without transferring file ownership.
    let doc = Uuid::new_v4();
    let share: Uuid = sqlx::query_scalar(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
             resource_id,content,content_hash,content_profile_version,search_text,
             summary_resource_id,summary_content,summary_content_hash,summary_size_bytes,metadata)
         SELECT $1,id,'document','Synthetic recording',$2,'native',$1::uuid::text,'',
             encode(sha256(''::bytea),'hex'),1,'','summary','',encode(sha256(''::bytea),'hex'),0,$3
         FROM config RETURNING share_id",
    )
    .bind(doc)
    .bind(other_agent)
    .bind(
        json!({"document_attachments":[{"id":other_file,"name":"Other synthetic.mp3",
        "media_type":"audio/mpeg","size_bytes":bytes.len(),"created_at":"2026-02-02T09:30:15Z"}]}),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.document_attachments(id,document_id,active) VALUES($1,$2,true)",
    )
    .bind(other_file)
    .bind(doc)
    .execute(&pool)
    .await
    .unwrap();
    let reference = format!("document://{doc}/attachments/{other_file}");
    journal_delivery::exercise(
        &pool,
        shared,
        unconfirmed,
        recipient,
        other_file,
        bytes.len(),
    )
    .await;
    let recover = |uri: &str| {
        client
            .post(format!(
                "{base}/api/multimedia/runs/{shared}/deliveries/{unconfirmed}/resolve"
            ))
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .body(
                json!({"attempt_number":1,"decision":"attach","uri":uri,
                "evidence":"Verified the shared recording."})
                .to_string(),
            )
            .send()
    };
    for denied in [
        reference.clone(),
        format!("chat://{doc}/{other_file}"),
        format!("galaris://processes/runs/{doc}/attachments/{other_file}"),
        format!("data://{doc}/attachments/{other_file}"),
    ] {
        assert_eq!(
            recover(&denied).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(share)
    .bind(recipient)
    .execute(&pool)
    .await
    .unwrap();
    let path = root.join(storage::file_key(other_file));
    tokio::fs::write(&path, vec![0; bytes.len()]).await.unwrap();
    assert_eq!(
        recover(&reference).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    tokio::fs::write(&path, bytes).await.unwrap();
    for _ in 0..2 {
        assert_eq!(recover(&reference).await.unwrap().status(), StatusCode::OK);
    }
    let proof: (String, bool, i64) = sqlx::query_as(
        "SELECT uri,content IS NULL,
                (SELECT count(*) FROM multimedia_delivery_resolutions WHERE receipt_id=r.id)
         FROM multimedia_output_receipts r WHERE id=$1",
    )
    .bind(unconfirmed)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(proof, (reference, true, 1));
    api.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database and file store"]
async fn postgres_multimedia_native_provider_revalidates_route_and_journals_before_dispatch() {
    native_provider_flow(None).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database and writable plus read-only aliases of one isolated volume"]
async fn multimedia_managed_store_mounts_gate_admission_startup_and_physical_calls() {
    let read_only = std::env::var_os("GALARIS_FILE_TEST_READ_ONLY_ROOT")
        .map(std::path::PathBuf::from)
        .expect("configure a real read-only alias of GALARIS_FILE_ROOT");
    native_provider_flow(Some(&read_only)).await;
}

#[cfg(target_os = "linux")]
async fn native_provider_flow(read_only: Option<&std::path::Path>) {
    use super::{
        admission::{self, AdmissionRuntime, Caller, Intent},
        contracts::Operation,
        durable_principal::{ManagedPrincipal, serve_managed_at},
        native_effects::NativeEffects,
        permit,
    };
    use crate::{
        app::{llm::store::InferenceAuthority, services::deferred::Context},
        core::{params::crypto::Encryption, storage},
    };
    struct Allowed {
        requester: i32,
        permit: Uuid,
        encryption: Encryption,
        context_key: String,
        configuration: Value,
    }

    impl Allowed {
        fn context(&self) -> Context<'_> {
            Context {
                runtime: "internal",
                context_key: &self.context_key,
                runtime_grant: None,
                configuration: &self.configuration,
            }
        }
    }

    impl AdmissionRuntime for Allowed {
        async fn authorize_generation(
            &self,
            _tx: &mut Transaction<'_, Postgres>,
            _caller: Caller<'_>,
            _operation: Operation,
        ) -> Result<InferenceAuthority, RunError> {
            Ok(InferenceAuthority {
                requester_user_id: Some(self.requester),
                ..Default::default()
            })
        }
        async fn authorize_lookup(
            &self,
            _tx: &mut Transaction<'_, Postgres>,
            _caller: Caller<'_>,
        ) -> Result<(), RunError> {
            Ok(())
        }
        async fn prepare_destination(
            &self,
            _tx: &mut Transaction<'_, Postgres>,
            _caller: Caller<'_>,
            destination: &str,
        ) -> Result<String, RunError> {
            assert_eq!(destination, "file://");
            Ok(destination.to_owned())
        }
        async fn bind_dispatch(
            &self,
            tx: &mut Transaction<'_, Postgres>,
            caller: Caller<'_>,
            dispatch: &Value,
        ) -> Result<Uuid, RunError> {
            assert_eq!(dispatch["input"]["destination"], "file://");
            assert!(dispatch["input"].get("credential").is_none());
            permit::bind_in(
                tx,
                &self.encryption,
                caller.agent_id,
                &self.context(),
                self.permit,
                dispatch,
            )
            .await?;
            Ok(self.permit)
        }
    }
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
    let root = storage::configured_file_root().expect("isolated managed storage root");
    let store_id: Uuid = sqlx::query_scalar(
        "INSERT INTO file_stores(id,code) VALUES($1,'disk')
        ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .bind(Uuid::new_v4())
    .fetch_one(&pool)
    .await
    .unwrap();
    tokio::fs::create_dir_all(&root).await.unwrap();
    tokio::fs::write(root.join(".store-uuid"), store_id.to_string())
        .await
        .unwrap();
    let (owner, _) = actor(&pool, Some("FILE_EDIT")).await;
    let agent = insert_agent(&pool, owner).await;
    let unmanaged = if read_only.is_some() {
        let run = insert_run(&pool, owner, store::initial_checkpoint()).await;
        sqlx::query("UPDATE multimedia_generations SET updated_at='2000-01-01' WHERE id=$1")
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
        Some(run)
    } else {
        None
    };

    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let (url,remote)=start(Router::new().route("/v1/sound-generation",post(
        |State((pool,agent,calls)): State<(PgPool,i32,std::sync::Arc<AtomicUsize>)>,
            headers:HeaderMap,Json(body):Json<Value>|async move{
                let (state,prompt,permit,checkpoint):(String,String,bool,Value)=sqlx::query_as(
                    "SELECT c.status,c.prompt,EXISTS(SELECT 1 FROM llm_provider_permits p WHERE p.call_id=c.id),g.checkpoint
                     FROM llm_calls c JOIN multimedia_generations g ON g.id=c.media_generation_id WHERE g.agent_id=$1"
                ).bind(agent).fetch_one(&pool).await.unwrap();
                assert_eq!(state,"running");
                assert!(prompt.is_empty());
                assert!(permit);
                assert_eq!(checkpoint["submission"],"started");
                assert_eq!(headers["xi-api-key"],"synthetic-only");
                assert_eq!(body["text"],"Illustrative bird song");
                calls.fetch_add(1,SeqCst);
                ([("content-type","audio/mpeg")],b"ID3native sound".as_slice())
            })).with_state((pool.clone(),agent,calls.clone()))).await;
    let base = format!("{url}/v1");
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
        VALUES($1,'elevenlabs','elevenlabs',$2,'synthetic-only',true) RETURNING id",
    )
    .bind(format!("Synthetic {}", Uuid::new_v4()))
    .bind(&base)
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability)
        VALUES($1,$2,'eleven_text_to_sound_v2','Synthetic sound','sound_generation') RETURNING id",
    )
    .bind(provider)
    .bind(format!("synthetic-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,sound_generation_llm_id)
        VALUES($1,'Synthetic sound',now(),now(),$2) RETURNING id",
    )
    .bind(format!("synthetic-{}", Uuid::new_v4()))
    .bind(model)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    let service:i32=sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema) VALUES('multimedia','Multimedia','','{}')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    let connection:i32=sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true)
         ON CONFLICT ON CONSTRAINT uq_connection_agent_service DO UPDATE SET active=true RETURNING id",
    ).bind(service).bind(agent).fetch_one(&pool).await.unwrap();
    let files: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES('file_sharing','Synthetic files','','{}') ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id)
         INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$1,true FROM service
         ON CONFLICT ON CONSTRAINT uq_connection_agent_service DO UPDATE SET active=true RETURNING id",
    ).bind(agent).fetch_one(&pool).await.unwrap();
    {
        use crate::app::connection::capabilities::{self, Level, State};
        use super::analysis::{Read, available};

        let mut tx = pool.begin().await.unwrap();
        let visible = |rows: &[Value], op: Read| rows.iter().any(|row| row["name"] == op.tool().name);
        let all = available(&mut tx, agent).await.unwrap();
        assert!(visible(&all, Read::Transcribe));
        assert!(visible(&all, Read::Image));
        for op in [Read::Image, Read::Video] {
            capabilities::write(
                &mut tx,
                connection,
                service,
                op.tool().capability(),
                Level::Connection,
                State::Disabled,
            )
            .await
            .unwrap();
        }
        // Speech is available to this principal, but cannot confer video access.
        assert!(Read::Transcribe.work_access(&mut tx, agent, owner, None).await.is_ok());
        assert!(Read::Video.work_access(&mut tx, agent, owner, None).await.is_err());
        sqlx::query("UPDATE role_privileges SET privilege_id=(SELECT id FROM privileges WHERE code='FILE_ACCESS')
                     WHERE role_id IN (SELECT role_id FROM assignments WHERE user_id=$1)
                       AND privilege_id=(SELECT id FROM privileges WHERE code='FILE_EDIT')")
            .bind(owner).execute(&mut *tx).await.unwrap();
        let filtered = available(&mut tx, agent).await.unwrap();
        assert!(visible(&filtered, Read::Audio));
        assert!(!visible(&filtered, Read::Image));
        assert!(!visible(&filtered, Read::Transcribe));
        tx.rollback().await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(available(&mut tx, agent).await.unwrap(), all);
        tx.commit().await.unwrap();
    }
    let token_hash = hex::encode(Sha256::digest(Uuid::new_v4().as_bytes()));
    let principal: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_mcp_tokens(agent_id,label,token_encrypted,token_hash,enabled,hidden)
         VALUES($1,'Synthetic agent token','synthetic',$2,true,false) RETURNING id",
    )
        .bind(agent)
        .bind(&token_hash)
        .fetch_one(&pool)
        .await
        .unwrap();
    let can_disable: bool = sqlx::query_scalar("SELECT can_disable FROM services WHERE id=$1")
        .bind(service)
        .fetch_one(&pool)
        .await
        .unwrap();
    let runtime = Allowed {
        requester: owner,
        permit: Uuid::new_v4(),
        encryption: Encryption::from_master_key(Some("synthetic multimedia master key 01"), false)
            .unwrap(),
        context_key: format!("principal:{principal}"),
        configuration: json!({
            "classification":"ask", "context_snapshot":{"token_id":principal,"token_hash":token_hash}, "params":{}, "runtime_grant":null,
            "reason":"Mutation, disclosure, paid processing or execution requires one-action approval",
            "tool":{"calendar":null,"can_disable":can_disable,"code":"multimedia","connection":{"params":{}},
                "file_share":null,"has_api":false,"has_calendar":false,"has_mail":false,"listener":null,
                "mail":null,"mcp":null,"messenger":null,"rest":null,"work":null}
        }),
    };
    let mut canonical = runtime.configuration.clone();
    canonical.sort_all_objects();
    let fingerprint = hex::encode(
        runtime
            .encryption
            .authenticate(b"galaris-action-v1:", canonical.to_string().as_bytes()),
    );
    sqlx::query(
        "INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
         service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,fingerprint,
         configuration_fingerprint,policy_source,mode,status,decision_source,policy_version,preview,claimed_at,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,'mcp','tool','sound_generate','internal',$7,$2,$8,'software','ask',
         'executing','human',0,'Synthetic approved sound',now(),now()+interval '10 minutes')",
    ).bind(runtime.permit).bind(Uuid::new_v4().simple().to_string()).bind(agent).bind(owner).bind(service)
      .bind(connection).bind(&runtime.context_key).bind(fingerprint).execute(&pool).await.unwrap();
    let caller = Caller {
        agent_id: agent,
        work_id: None,
        runtime: "internal",
    };
    let intent = |prompt| Intent {
        request: serde_json::from_value(json!({"operation":"sound_generate",
        "model":"ignored-caller-override","prompt":prompt,"duration":2}))
        .unwrap(),
        destination: "file://".into(),
        invocation_key: Some("synthetic-key".into()),
    };
    if let Some(read_only) = read_only {
        let expected = tokio::fs::read(root.join(".store-uuid")).await.unwrap();
        assert_eq!(
            tokio::fs::read(read_only.join(".store-uuid"))
                .await
                .unwrap(),
            expected
        );
        let mut tx = pool.begin().await.unwrap();
        let ro = storage::DiskIdentity::select(&mut tx, read_only)
            .await
            .unwrap();
        assert!(matches!(ro.check_writable().await,
            Err(storage::DiskError::Io(error)) if error.raw_os_error() == Some(libc::EROFS)));
        storage::DiskIdentity::select(&mut tx, &root)
            .await
            .unwrap()
            .check_writable()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            tokio::fs::read(root.join(".store-uuid")).await.unwrap(),
            expected
        );
        let mut files = tokio::fs::read_dir(&root).await.unwrap();
        assert_eq!(
            files.next_entry().await.unwrap().unwrap().file_name(),
            ".store-uuid"
        );
        assert!(files.next_entry().await.unwrap().is_none());
        assert!(matches!(
            admission::admit_with_managed_root(
                &pool,
                None,
                &runtime,
                caller,
                intent("Illustrative bird song"),
                Some(read_only)
            )
            .await,
            Err(RunError::StorageUnavailable)
        ));
        let unbound: bool = sqlx::query_scalar(
            "SELECT NOT dispatch_expected AND dispatch_claimed_at IS NULL
             FROM service_action_authorizations WHERE id=$1",
        )
        .bind(runtime.permit)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(unbound);
    }
    {
        // Both supported generators can share one provider.
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "WITH music AS (
               INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability)
               VALUES($1,$2,'music_v1','Synthetic music','music_generation') RETURNING id
             )
             UPDATE llm_profiles SET music_generation_llm_id=music.id
             FROM music WHERE llm_profiles.id=$3",
        )
        .bind(provider)
        .bind(format!("synthetic-{}", Uuid::new_v4()))
        .bind(profile)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            super::generation_offers_in(&mut tx, &runtime.encryption, agent, principal)
                .await
                .unwrap(),
            [Operation::SoundGenerate, Operation::MusicGenerate]
        );
        assert!(
            super::generation_offers_in(&mut tx, &runtime.encryption, agent, -1)
                .await
                .unwrap()
                .is_empty()
        );
        tx.rollback().await.unwrap();
    }
    let mut wakes = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    wakes.listen(crate::core::websocket::CHANNEL).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let writer: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let requested = intent("Illustrative bird song");
    // Nothing from discovery survives the rollback.
    assert_eq!(
        super::generation_offers_in(&mut tx, &runtime.encryption, agent, principal)
            .await
            .unwrap(),
        [Operation::SoundGenerate]
    );
    assert!(
        super::generation_available_in(
            &mut tx,
            &runtime.encryption,
            agent,
            principal,
            requested.request.operation
        )
        .await
        .unwrap()
    );
    let first = super::admit_managed_in(
        &mut tx,
        &runtime.encryption,
        agent,
        principal,
        runtime.permit,
        requested.request,
        requested.invocation_key,
    )
    .await
    .unwrap();
    let run = first.generation_id;
    assert_eq!(
        super::replay_managed_in(
            &mut tx,
            &runtime.encryption,
            agent,
            principal,
            runtime.permit
        )
        .await
        .unwrap()
        .generation_id,
        run
    );
    tx.commit().await.unwrap();
    let notice = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let message = wakes.recv().await.unwrap();
            if message.process_id() as i32 == writer {
                let event: Value = serde_json::from_str(message.payload()).unwrap();
                if event["name"] == "multimedia.wake" {
                    break event;
                }
            }
        }
    })
    .await
    .expect("committed admission should wake a sleeping worker");
    drop(wakes);
    assert_eq!(notice, json!({"name":"multimedia.wake","room":null,"data":null}));
    let due = store::next_due(&pool, WorkerScope::ManagedPrincipal)
        .await
        .unwrap()
        .expect("the newly admitted run is eligible for recovery");
    let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(due <= now);
    let mut altered = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE multimedia_generations SET
           input=jsonb_set(input,'{request,prompt}',to_jsonb('substitute'::text)),
           dispatch=jsonb_set(dispatch,'{input,request,prompt}',to_jsonb('substitute'::text))
         WHERE id=$1",
    )
    .bind(run)
    .execute(&mut *altered)
    .await
    .unwrap();
    assert!(matches!(
        super::replay_managed_in(
            &mut altered,
            &runtime.encryption,
            agent,
            principal,
            runtime.permit
        )
        .await,
        Err(RunError::Unauthorized)
    ));
    altered.rollback().await.unwrap();
    if let Some(read_only) = read_only {
        let stopping = CancellationToken::new();
        assert!(matches!(
            serve_managed_at(
                &pool,
                &runtime.encryption,
                "https://synthetic.example.invalid",
                read_only,
                &stopping
            )
            .await,
            Err(RunError::StorageUnavailable)
        ));
        let blocked = ManagedPrincipal {
            encryption: &runtime.encryption,
            root: read_only,
        };
        let blocked = NativeEffects {
            pool: &pool,
            encryption: None,
            callback_base: "https://synthetic.example.invalid",
            runtime: &blocked,
        };
        assert!(matches!(
            turn(&pool, run, &blocked).await,
            Err(RunError::StorageUnavailable)
        ));
        assert_eq!(calls.load(SeqCst), 0);
        let unfenced: bool = sqlx::query_scalar(
            "SELECT status='queued' AND NOT (checkpoint ? 'submission') AND lease_token IS NULL
             FROM multimedia_generations WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(unfenced);
    }
    let again = admission::admit(
        &pool,
        None,
        &runtime,
        caller,
        intent("Illustrative bird song"),
    )
    .await
    .unwrap();
    assert_eq!(again.generation_id, run);
    let (permit_bound,dispatch): (bool,bool)=sqlx::query_as(
        "SELECT dispatch_expected, dispatch_claimed_at IS NOT NULL FROM service_action_authorizations WHERE id=$1",
    ).bind(runtime.permit).fetch_one(&pool).await.unwrap();
    assert!(permit_bound && !dispatch);
    assert!(matches!(
        admission::admit(&pool, None, &runtime, caller, intent("Different arguments")).await,
        Err(RunError::IdempotencyConflict)
    ));
    let another_agent = insert_agent(&pool, owner).await;
    assert!(matches!(
        admission::lookup(
            &pool,
            &runtime,
            Caller {
                agent_id: another_agent,
                ..caller
            },
            run
        )
        .await,
        Err(RunError::Unauthorized)
    ));
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let detached = ManagedPrincipal {
        encryption: &runtime.encryption,
        root: &root,
    };
    let effects = NativeEffects {
        pool: &pool,
        encryption: None,
        callback_base: "https://synthetic.example.invalid",
        runtime: &detached,
    };
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Unauthorized)
    ));
    assert_eq!(calls.load(SeqCst), 0);
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(files)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Unauthorized)
    ));
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(files)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agent_mcp_tokens SET token_hash=$2 WHERE id=$1")
        .bind(principal)
        .bind(hex::encode(Sha256::digest(Uuid::new_v4().as_bytes())))
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Unauthorized)
    ));
    sqlx::query("UPDATE public.agent_mcp_tokens SET token_hash=$2 WHERE id=$1")
        .bind(principal)
        .bind(&token_hash)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agent_mcp_tokens SET enabled=false WHERE id=$1")
        .bind(principal)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Unauthorized)
    ));
    assert_eq!(calls.load(SeqCst), 0);
    sqlx::query("UPDATE public.agent_mcp_tokens SET enabled=true WHERE id=$1")
        .bind(principal)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.llms SET cost_per_input_token=0.25 WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Unauthorized)
    ));
    sqlx::query("UPDATE public.llms SET cost_per_input_token=NULL WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE llm_providers SET base_url='https://substitute.example.invalid' WHERE id=$1",
    )
    .bind(provider)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        turn(&pool, run, &effects).await,
        Err(RunError::Admission(_))
    ));
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM llm_calls WHERE media_generation_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    sqlx::query("UPDATE llm_providers SET base_url=$2 WHERE id=$1")
        .bind(provider)
        .bind(base)
        .execute(&pool)
        .await
        .unwrap();
    {
        // A real worker on the writable alias can publish, then shut down with
        // its original receipt complete. Expedite only the persisted retry clock.
        use std::time::Duration;
        let stopping = CancellationToken::new();
        let observe = async {
            let mut expedited = false;
            loop {
                let ready: bool = sqlx::query_scalar(
                    "SELECT authorization_settled AND lease_token IS NULL
                     FROM multimedia_generations WHERE id=$1",
                )
                .bind(run)
                .fetch_one(&pool)
                .await
                .unwrap();
                if ready {
                    stopping.cancel();
                    break;
                }
                if !expedited {
                    expedited = sqlx::query(
                        "UPDATE multimedia_generations SET lease_expires_at=now()
                         WHERE id=$1 AND status='waiting' AND lease_token IS NULL AND lease_expires_at>now()",
                    ).bind(run).execute(&pool).await.unwrap().rows_affected() > 0;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let key =
            Encryption::from_master_key(Some("synthetic multimedia master key 01"), false).unwrap();
        let serve = tokio::spawn(super::serve_generations(
            pool.clone(),
            std::sync::Arc::new(key),
            "https://synthetic.example.invalid".into(),
            stopping.clone(),
        ));
        let (served, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(serve, observe)
        })
        .await
        .unwrap();
        served.unwrap();
    }
    turn(&pool, run, &effects).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    if let Some(unmanaged) = unmanaged {
        let unclaimed: bool = sqlx::query_scalar(
            "SELECT status='queued' AND updated_at='2000-01-01' AND lease_token IS NULL
             FROM multimedia_generations WHERE id=$1",
        )
        .bind(unmanaged)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(unclaimed);
    }
    let (journal,requester,permit):(String,i32,bool)=sqlx::query_as(
        "SELECT c.status,c.requester_user_id,EXISTS(SELECT 1 FROM llm_provider_permits p WHERE p.call_id=c.id)
         FROM llm_calls c WHERE c.media_generation_id=$1"
    ).bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(
        (journal.as_str(), requester, permit),
        ("completed", owner, false)
    );
    let (status,cipher):(String,String)=sqlx::query_as(
        "SELECT status,encrypted_receipt FROM service_action_authorizations WHERE id=$1 AND dispatch_claimed_at IS NOT NULL"
    ).bind(runtime.permit).fetch_one(&pool).await.unwrap();
    let receipt: Value =
        serde_json::from_str(&runtime.encryption.decrypt(&cipher).unwrap()).unwrap();
    assert_eq!(status, "completed");
    assert_eq!(receipt["generation_id"], json!(run));
    let uri = store::list_receipts(&pool, run)
        .await
        .unwrap()
        .remove(0)
        .uri
        .unwrap();
    let file = crate::app::file_share::managed::file_id(&uri).unwrap();
    assert_eq!(
        tokio::fs::read(root.join(storage::file_key(file)))
            .await
            .unwrap(),
        b"ID3native sound"
    );

    for (submitted, retired) in [(false, false), (true, false), (false, true), (true, true)] {
        let revoked = Allowed {
            requester: runtime.requester,
            permit: Uuid::new_v4(),
            encryption: Encryption::from_master_key(
                Some("synthetic multimedia master key 01"),
                false,
            )
            .unwrap(),
            context_key: runtime.context_key.clone(),
            configuration: runtime.configuration.clone(),
        };
        sqlx::query(
        "INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
         service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,fingerprint,
         configuration_fingerprint,policy_source,mode,status,decision_source,policy_version,preview,claimed_at,expires_at)
         SELECT $2,$3,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,capability_name,
               runtime,context_key,$3,configuration_fingerprint,policy_source,mode,'executing',decision_source,
               policy_version,preview,now(),now()+interval '10 minutes'
         FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(runtime.permit)
    .bind(revoked.permit)
    .bind(revoked.permit.simple().to_string())
    .execute(&pool)
    .await
    .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let denied_run = super::admit_managed_in(
            &mut tx,
            &revoked.encryption,
            agent,
            principal,
            revoked.permit,
            intent("Illustrative bird song").request,
            Some(format!("synthetic-revoked-{submitted}-{retired}")),
        )
        .await
        .unwrap()
        .run_id;
        if submitted && !retired {
            sqlx::query("UPDATE public.service_action_authorizations SET dispatch_claimed_at=now() WHERE id=$1")
            .bind(revoked.permit).execute(&mut *tx).await.unwrap();
            sqlx::query("UPDATE public.multimedia_generations SET status='waiting',
            checkpoint=checkpoint||jsonb_build_object('submission','accepted','external_id','synthetic-track')
            WHERE id=$1").bind(denied_run).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let expected = if retired {
            historical_generation(&pool, &effects, &revoked.encryption, denied_run, submitted).await;
            "operation_retired"
        } else {
            sqlx::query("UPDATE public.agent_mcp_tokens SET enabled=false WHERE id=$1")
                .bind(principal)
                .execute(&pool)
                .await
                .unwrap();
            "authorization_unavailable"
        };
        assert_eq!(
            turn_next(&pool, &effects, WorkerScope::ManagedPrincipal)
                .await
                .unwrap(),
            Some(denied_run)
        );
        let (state, error, settled): (String, Value, bool) = sqlx::query_as(
            "SELECT status,error,authorization_settled FROM multimedia_generations WHERE id=$1",
        )
        .bind(denied_run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, "error");
        assert_eq!(error["code"], expected);
        assert!(settled);
        let failed_receipt: (String, Option<String>, bool) = sqlx::query_as(
            "SELECT status,encrypted_receipt,dispatch_claimed_at IS NULL
         FROM service_action_authorizations WHERE id=$1",
        )
        .bind(revoked.permit)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(failed_receipt.0, "failed");
        assert_eq!(failed_receipt.2, !submitted);
        let receipt: Value = serde_json::from_str(
            &revoked
                .encryption
                .decrypt(&failed_receipt.1.unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["generation_id"], json!(denied_run));
        assert_eq!(receipt["error"]["code"], expected);
        assert!(store::claim(&pool, denied_run).await.unwrap().is_none());
        assert_eq!(calls.load(SeqCst), 1);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM llm_calls WHERE media_generation_id=$1"
            )
            .bind(denied_run)
            .fetch_one(&pool)
            .await
            .unwrap(),
            i64::from(retired && submitted)
        );
        if retired && submitted {
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT c.status='failed' AND c.finish_reason='submission_unknown'
                    AND g.checkpoint->>'external_id'='synthetic-track'
                    AND NOT EXISTS(SELECT FROM llm_provider_permits WHERE call_id=c.id)
                 FROM llm_calls c JOIN multimedia_generations g ON g.id=c.media_generation_id
                 WHERE g.id=$1",
            )
            .bind(denied_run)
            .fetch_one(&pool)
            .await
            .unwrap());
        }
        sqlx::query("UPDATE public.agent_mcp_tokens SET enabled=true WHERE id=$1")
            .bind(principal)
            .execute(&pool)
            .await
            .unwrap();
    }
    remote.abort();
}

/// Recreate a pre-upgrade dispatch and its signed permit without sending a
/// request. In the submitted case, retain a real physical call and event log.
#[cfg(target_os = "linux")]
async fn historical_generation(
    pool: &PgPool,
    effects: &impl Effects,
    encryption: &crate::core::params::crypto::Encryption,
    run: Uuid,
    submitted: bool,
) {
    let lease = store::claim(pool, run).await.unwrap().unwrap();
    let mut tx = pool.begin().await.unwrap();
    if submitted {
        let request = serde_json::from_value(lease.input["request"].clone()).unwrap();
        let (call, _) = effects.journal_submission(&mut tx, &lease, &request).await.unwrap();
        store::begin_submission(&mut tx, &lease, call).await.unwrap();
        sqlx::query("UPDATE llm_calls SET purpose='multimedia.video_generate' WHERE id=$1")
            .bind(call).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE multimedia_generations SET status='waiting',
            checkpoint=checkpoint||jsonb_build_object('submission','accepted','external_id','synthetic-track')
            WHERE id=$1").bind(run).execute(&mut *tx).await.unwrap();
    }
    let mut input = lease.input.clone();
    input["request"]["operation"] = json!("video_generate");
    input["request"]["resolution"] = json!("720p");
    let mut payload = json!({"input":input});
    payload.sort_all_objects();
    let digest = hex::encode(encryption.authenticate(b"galaris-action-v1:", payload.to_string().as_bytes()));
    sqlx::query("UPDATE multimedia_generations SET input=$2,
                 dispatch=jsonb_set(dispatch,'{input}',$2) WHERE id=$1")
        .bind(run).bind(input).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE service_action_authorizations SET capability_name='video_generate',
                 deferred_payload_fingerprint=$2 WHERE id=$1::text::uuid")
        .bind(lease.dispatch["authorization_permit"].as_str().unwrap())
        .bind(digest).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    store::release(pool, &lease, false, false).await.unwrap();
}

mod connected_delivery;
#[cfg(target_os = "linux")]
mod journal_delivery;
mod transcript;
