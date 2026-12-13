use std::sync::{
    Mutex,
    atomic::{AtomicU8, Ordering},
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::{net::TcpListener, sync::Notify};

use super::super::{
    Corpus,
    corpus::load_root,
    search::{EmbeddingQuery, SearchFilters, index_status, search, synchronize},
    tests::Sources,
};
use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SUCCEED: u8 = 0;
const STALL: u8 = 1;
const FAIL: u8 = 2;

#[derive(Default)]
struct Provider {
    mode: AtomicU8,
    requests: Mutex<Vec<Vec<String>>>,
    started: Notify,
    release: Notify,
}

async fn embeddings(
    State(provider): State<Arc<Provider>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(body["model"], "documentation-worker-fixture");
    let input: Vec<String> = serde_json::from_value(body["input"].clone()).unwrap();
    provider.requests.lock().unwrap().push(input.clone());
    // Interactive, one-text queries remain independent of maintenance.
    if input.len() > 1 {
        match provider.mode.load(Ordering::SeqCst) {
            STALL => {
                provider.started.notify_one();
                provider.release.notified().await;
            }
            FAIL => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"error":"test outage"})),
                );
            }
            _ => {}
        }
    }
    let data = (0..input.len())
        .map(|index| json!({"index":index,"embedding":[1.0,0.0]}))
        .collect::<Vec<_>>();
    (StatusCode::OK, Json(json!({"data":data})))
}

async fn set_profile(pool: &PgPool, value: Option<&str>) -> Result<(), sqlx::Error> {
    assert_eq!(
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
            .bind(value)
            .execute(pool)
            .await?
            .rows_affected(),
        1
    );
    Ok(())
}

async fn indexed(pool: &PgPool, corpus: &Corpus, key: &str) -> TestResult<i64> {
    let mut db = pool.acquire().await?;
    let status = index_status(corpus, Some(key), &mut db).await?;
    assert_eq!(status.indexed_passages as usize, corpus.passage_count());
    Ok(status.embedded_passages)
}

#[tokio::test]
#[ignore = "requires PostgreSQL 17/pgvector initialized by Rust DbAdmin"]
async fn postgres_documentation_worker_is_bounded_nonblocking_and_resumes_batches() -> TestResult {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, "rust_test");
    let original_profile: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='llm_profile_id'")
            .fetch_one(&pool)
            .await?;
    // Eligibility is installation-wide. The shared harness may already have
    // provisioned active Galaris accounts for another test. Scope this one to
    // its fixture, then restore exactly the accounts that were active before.
    let other_accounts: Vec<i32> = sqlx::query_scalar(
        "UPDATE public.connections c SET active=false FROM public.services s
         WHERE s.id=c.service_id AND s.code='galaris' AND c.active RETURNING c.id",
    )
    .fetch_all(&pool)
    .await?;
    let outcome = tokio::spawn(exercise_worker(pool.clone())).await;
    sqlx::query("UPDATE public.connections SET active=true WHERE id=ANY($1)")
        .bind(other_accounts)
        .execute(&pool)
        .await?;
    set_profile(&pool, original_profile.as_deref()).await?;
    outcome?
}

async fn exercise_worker(pool: PgPool) -> TestResult {
    let title_tag = uuid::Uuid::new_v4().simple().to_string();
    let provider = Arc::new(Provider::default());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new()
        .route("/v1/embeddings", post(embeddings))
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let model_provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,provider_type,base_url)
         VALUES($1,'openai_compatible',$2) RETURNING id",
    )
    .bind(&title_tag)
    .bind(&endpoint)
    .fetch_one(&pool)
    .await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'documentation-worker-fixture','Synthetic worker model','embedding','[\"embedding\"]') RETURNING id",
    ).bind(model_provider).bind(&title_tag).fetch_one(&pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
         VALUES($1,'Documentation worker fixture',now(),now(),$2) RETURNING id",
    )
    .bind(&title_tag)
    .bind(model)
    .fetch_one(&pool)
    .await?;
    set_profile(&pool, Some(&profile.to_string())).await?;

    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("worker-{title_tag}@example.invalid")).fetch_one(&pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id")
            .bind(format!("W-{title_tag}"))
            .fetch_one(&pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         VALUES($1,$2,$3,'Fixture','Worker') RETURNING id",
    )
    .bind(format!("worker-{title_tag}"))
    .bind(user)
    .bind(title)
    .fetch_one(&pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='galaris' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'documentation_catalog',true,'ask')",
    )
    .bind(connection)
    .execute(&pool)
    .await?;

    let sources = Sources::new();
    let guide = format!(
        "# Observatoires {title_tag}\n\n{}",
        (0..30)
            .map(|i| format!("## Station {i}\n\nPartager les cartes de l’observatoire {i}.\n\n"))
            .collect::<String>()
    );
    sources.write("docs/fr/README.md", &guide);
    let corpus = || load_root(&sources.0, "synthetic-worker".into());
    let snapshot = corpus()?;
    let mut db = pool.acquire().await?;
    synchronize(&snapshot, &mut db).await?;
    let key = configured_embeddings::current(&mut db)
        .await?
        .unwrap()
        .key();
    drop(db);

    let snapshots = Snapshots::fixture(sources.0.clone(), false);
    let mut worker = Indexer::new(snapshots.clone());
    let mut competitor = Indexer::new(snapshots);
    let mut now = Instant::now();
    assert_eq!(worker.tick(&pool, None, || now).await?, Outcome::Idle);
    assert!(provider.requests.lock().unwrap().is_empty());
    sqlx::query("UPDATE public.connection_function_state SET state='enabled' WHERE connection_id=$1 AND function_name='documentation_catalog'")
        .bind(connection).execute(&pool).await?;

    provider.mode.store(STALL, Ordering::SeqCst);
    {
        let pending = worker.tick(&pool, None, || now);
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("Worker did not wait for HTTP: {result:?}"),
            ready = time::timeout(Duration::from_secs(3), provider.started.notified()) => ready?,
        }
        assert_eq!(
            time::timeout(Duration::from_secs(2), competitor.tick(&pool, None, || now)).await??,
            Outcome::Busy,
        );
        assert_eq!(provider.requests.lock().unwrap().len(), 1);
        time::timeout(Duration::from_secs(2), async {
            let mut db = pool.acquire().await?;
            let active = configured_embeddings::current(&mut db).await?.unwrap();
            let query = "partager";
            let vector = active
                .embed(None, vec![query.into()], Duration::from_secs(2))
                .await?;
            let response = search(
                &snapshot,
                query,
                SearchFilters {
                    language: "fr",
                    ..SearchFilters::default()
                },
                EmbeddingQuery::Vector {
                    model_key: &key,
                    value: &vector[0],
                },
                &mut db,
            )
            .await?;
            assert_eq!(response.mode, "lexical");
            assert_eq!(
                response.degradation_reason,
                Some("semantic_index_incomplete")
            );
            assert_eq!(
                response.hits[0].uri,
                "galaris://documentation/docs/fr/README.md"
            );
            TestResult::Ok(())
        })
        .await??;
        provider.release.notify_one();
        assert_eq!(
            time::timeout(Duration::from_secs(3), pending).await??,
            Outcome::Indexed(8)
        );
    }
    assert_eq!(indexed(&pool, &snapshot, &key).await?, 8);

    // Cancel a request while the provider holds it. Its transaction lock must
    // be released without publishing a partial batch or pausing other workers.
    {
        let cancelled = worker.tick(&pool, None, || now);
        tokio::pin!(cancelled);
        tokio::select! {
            result = &mut cancelled => panic!("Worker did not wait for HTTP: {result:?}"),
            ready = time::timeout(Duration::from_secs(3), provider.started.notified()) => ready?,
        }
    }
    provider.release.notify_one();
    assert_eq!(indexed(&pool, &snapshot, &key).await?, 8);
    provider.mode.store(FAIL, Ordering::SeqCst);
    let expected_failed_batch = provider.requests.lock().unwrap().last().unwrap().clone();
    for secs in [60, 120, 240, 480, 600, 600] {
        let retry =
            time::timeout(Duration::from_secs(3), competitor.tick(&pool, None, || now)).await??;
        assert_eq!(retry, Outcome::RetryAfter(Duration::from_secs(secs)));
        let count = provider.requests.lock().unwrap().len();
        assert_eq!(
            provider.requests.lock().unwrap()[count - 1],
            expected_failed_batch
        );
        now += Duration::from_secs(secs - 1);
        assert_eq!(
            competitor.tick(&pool, None, || now).await?,
            Outcome::CoolingDown
        );
        assert_eq!(provider.requests.lock().unwrap().len(), count);
        assert_eq!(indexed(&pool, &snapshot, &key).await?, 8);
        now += Duration::from_secs(1);
    }
    provider.mode.store(SUCCEED, Ordering::SeqCst);
    assert_eq!(
        competitor.tick(&pool, None, || now).await?,
        Outcome::Indexed(8)
    );
    assert_eq!(
        *provider.requests.lock().unwrap().last().unwrap(),
        expected_failed_batch
    );
    assert_eq!(
        competitor.tick(&pool, None, || now).await?,
        Outcome::Indexed(8)
    );
    assert_eq!(indexed(&pool, &snapshot, &key).await?, 24);

    let mut db = pool.begin().await?;
    let fingerprints = snapshot
        .passages
        .iter()
        .map(|passage| passage.fingerprint.as_str())
        .collect::<Vec<_>>();
    sqlx::query("DELETE FROM public.documentation_passages WHERE fingerprint=ANY($1)")
        .bind(fingerprints)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1")
        .bind(connection)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id=$1")
        .bind(agent)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=$1")
        .bind(user)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(profile)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.llm_providers WHERE id=$1")
        .bind(model_provider)
        .execute(&mut *db)
        .await?;
    db.commit().await?;
    upstream.abort();
    Ok(())
}
