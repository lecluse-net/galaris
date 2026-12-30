use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use sqlx::PgPool;
use tokio::{net::TcpListener, sync::Notify, time::timeout};

use super::{library_state::seed_reader, *};
use crate::app::memory::indexing;

#[path = "hybrid/decision.rs"]
mod decision;
#[path = "hybrid/documents.rs"]
mod documents;
#[path = "hybrid/projections.rs"]
mod projections;

#[derive(Default)]
struct Fixture {
    calls: AtomicUsize,
    writes: AtomicUsize,
    checks: AtomicUsize,
    decisions: AtomicUsize,
    waiting: Notify,
    resume: Notify,
}

async fn embeddings(State(fixture): State<Arc<Fixture>>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["model"], "memory-test-vector");
    if body["input"]
        == json!([
            "Title: Atlas\nSection: Port\n\nPort\nUn bassin",
            "Title: Atlas\nSection: \n\nUne synthèse"
        ])
    {
        return Json(
            json!({"data":[{"index":0,"embedding":[0.0,1.0,0.0]}, {"index":1,"embedding":[0.0,0.0,1.0]}]}),
        );
    }
    if body["input"] == json!(["maritime phrase"]) || body["input"] == json!(["La synthèse"]) {
        return Json(json!({"data":[{"index":0,"embedding":[0.0,0.0,1.0]}]}));
    }
    if body["input"] == json!(["Title: Contact synthétique\n\nContact synthétique"])
        || body["input"] == json!(["Contact connu"])
    {
        return Json(json!({"data":[{"index":0,"embedding":[0.0,-1.0,0.0]}]}));
    }
    if body["input"] == json!(["Title: Astronomie\nSection: Astronomie\n\nAstronomie\nUne étoile"])
        || body["input"] == json!(["Une étoile"])
    {
        return Json(json!({"data":[{"index":0,"embedding":[0.0,0.0,-1.0]}]}));
    }
    if body["input"] == json!(["Observation validée"])
        || body["input"] == json!(["Observation à vérifier"])
    {
        return Json(json!({"data":[{"index":0,"embedding":[1.0,0.0,0.0]}]}));
    }
    if body["input"] == json!(["Le printemps approche"]) {
        fixture.checks.fetch_add(1, Ordering::SeqCst);
        return Json(json!({"data":[{"index":0,"embedding":[0.0,1.0,0.0]}]}));
    }
    if body["input"] == json!(["Title: Observation confirmée\nSection: \n\nObservation confirmée"])
    {
        if fixture.writes.fetch_add(1, Ordering::SeqCst) == 1 {
            fixture.waiting.notify_one();
            fixture.resume.notified().await;
        }
        return Json(json!({"data":[{"index":0,"embedding":[1.0,0.0,0.0]}]}));
    }
    assert_eq!(body["input"], json!(["celestial orbit"]));
    if fixture.calls.fetch_add(1, Ordering::SeqCst) >= 1 {
        fixture.waiting.notify_one();
        fixture.resume.notified().await;
    }
    Json(json!({"data":[{"index":0,"embedding":[1.0,0.0,0.0]}]}))
}

async fn decide(State(fixture): State<Arc<Fixture>>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["model"], "memory-choice");
    assert!(body["questions"]["duplicate"]["criteria"]["merge"].is_string());
    let data: Value = serde_json::from_str(
        body["state"]
            .as_str()
            .unwrap()
            .split_once("\n\n")
            .unwrap()
            .1,
    )
    .unwrap();
    let document = data["proposed_fact"] == "<p>La synthèse</p>";
    assert_eq!(
        data["candidate"]["excerpt"],
        if document {
            "Une synthèse"
        } else if data["proposed_fact"] == "<p>Contact connu</p>" {
            "Contact synthétique"
        } else if data["proposed_fact"] == "<p>Une étoile</p>" {
            "Astronomie Une étoile"
        } else {
            "Observation confirmée"
        }
    );
    let choice = match data["proposed_fact"].as_str().unwrap() {
        "<p>Observation validée</p>"
        | "<p>La synthèse</p>"
        | "<p>Contact connu</p>"
        | "<p>Une étoile</p>" => "merge",
        "<p>Observation à vérifier</p>" => "separate",
        _ => panic!("Unexpected proposed fact"),
    };
    fixture.decisions.fetch_add(1, Ordering::SeqCst);
    Json(
        json!({"model":"memory-choice","id":"memory-synthetic","answers":{"duplicate":{"choice":choice}},
        "usage":{"input_tokens":8,"output_tokens":2,"cost":0.02}}),
    )
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_hybrid_rechecks_authorization_after_embedding()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let upstream = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", upstream.local_addr()?);
    let endpoint = format!("http://{}/api/memory/browse", listener.local_addr()?);

    let mut db = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut db).await?;
    let role = seed_reader(&mut db, owner, &["MEMORY_EDIT"]).await?;
    let tag = Uuid::new_v4().simple().to_string();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,provider_type,base_url)
         VALUES($1,'openai_compatible',$2) RETURNING id",
    )
    .bind(&tag)
    .bind(base)
    .fetch_one(&mut *db)
    .await?;
    let model: i32 = sqlx::query_scalar(
        r#"INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
           VALUES($1,$2,'memory-test-vector','Synthetic model','embedding','["embedding"]') RETURNING id"#,
    ).bind(provider).bind(&tag).fetch_one(&mut *db).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,vector_llm_id)
         VALUES($1,'Memory fixture',now(),now(),$2) RETURNING id",
    )
    .bind(&tag)
    .bind(model)
    .fetch_one(&mut *db)
    .await?;
    let original: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='llm_profile_id' FOR UPDATE",
    )
    .fetch_one(&mut *db)
    .await?;
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id'")
        .bind(profile.to_string())
        .execute(&mut *db)
        .await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let auth = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(auth.as_bytes()).expect("valid test signing key"),
    )?;
    crate::core::tls::install_default();
    let fixture = Arc::new(Fixture::default());
    let routes = Router::new()
        .route("/v1/embeddings", post(embeddings))
        .route("/alpha/decisions", post(decide))
        .with_state(fixture.clone());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    db.commit().await?;
    let service = tokio::spawn(async move { axum::serve(upstream, routes).await });
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    // Restore the installation-wide profile even when an HTTP assertion panics.
    let outcome = tokio::spawn(exercise(
        pool.clone(),
        agent,
        role,
        endpoint,
        token,
        fixture,
    ))
    .await;
    server.abort();
    service.abort();
    let mut db = pool.begin().await?;
    let restored =
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='llm_profile_id' AND value=$2")
            .bind(original)
            .bind(profile.to_string())
            .execute(&mut *db)
            .await?;
    assert_eq!(restored.rows_affected(), 1);
    sqlx::query("DELETE FROM public.llm_profiles WHERE id=$1")
        .bind(profile)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.llms WHERE id=$1")
        .bind(model)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.llm_providers WHERE id=$1")
        .bind(provider)
        .execute(&mut *db)
        .await?;
    db.commit().await?;
    outcome?;
    Ok(())
}

async fn exercise(
    pool: PgPool,
    agent: i32,
    role: i32,
    endpoint: String,
    token: String,
    fixture: Arc<Fixture>,
) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let create = |text: &str| {
        client
            .post(endpoint.replace("/browse", "/items"))
            .bearer_auth(&token)
            .header("x-editorial-profile-version", "1")
            .json(
                &json!({"owner_agent_id":agent,"media_type":"text/html","node_kind":"memory",
                      "payload":{"text":text}}),
            )
            .send()
    };
    let created: Value = create("<p>Observation confirmée</p>")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let item: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    let job: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.memory_automation_jobs
         WHERE kind='semantic_index' AND status='pending' AND payload->>'item_id'=$1",
    )
    .bind(item.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    indexing::tick(&pool, None, &CancellationToken::new(), Some(job))
        .await
        .unwrap();
    assert_eq!(fixture.writes.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE public.agents SET deleted_at=NULL WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    // The background worker must skip older catalogue entries and recover a
    // stale claim without consuming another attempt or losing the other job.
    let catalogue: Uuid = sqlx::query_scalar(
        "WITH entry AS (
            INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,node_kind,
                source_managed,managed_source_kind,managed_source_ref,deletion_protected)
            VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Example folder',repeat('0',64),'directory',
                true,'file_catalogue',gen_random_uuid()::text,true)
            RETURNING id
         )
         INSERT INTO public.memory_automation_jobs(id,kind,idempotency_key,payload,available_at)
         SELECT gen_random_uuid(),'semantic_index',id::text,jsonb_build_object('item_id',id),
                now()-interval '1 day' FROM entry RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.memory_automation_jobs SET status='running',attempts=1,
         locked_at=now()-interval '6 minutes' WHERE id=$1",
    )
    .bind(job)
    .execute(&pool)
    .await
    .unwrap();
    indexing::tick(&pool, None, &CancellationToken::new(), None)
        .await
        .unwrap();
    for (id, status, attempts) in [(job, "success", 1), (catalogue, "pending", 0)] {
        let state: (String, i32) = sqlx::query_as(
            "SELECT status,attempts FROM public.memory_automation_jobs WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (status.to_owned(), attempts));
    }
    assert_eq!(fixture.writes.load(Ordering::SeqCst), 1);
    let send = |hybrid| {
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({
                "agent_id":agent,"query":"celestial   orbit","node_kinds":["memory"],"hybrid":hybrid,
                "exclude_source_managed":true
            }))
            .send()
    };
    let plain: Value = send(false)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plain["total"], 0);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
    let page: Value = send(true)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["degradation_reason"], Value::Null);
    assert_eq!(page["total"], 1);
    assert_eq!(page["hits"][0]["item"]["id"], json!(item));
    assert_eq!(page["hits"][0]["excerpt"], "Observation confirmée");

    // The public search may embed a different query, but it never publishes
    // the ranking score, passages or the full administrative item.
    let ranked: Value = client
        .post(endpoint.replace("/browse", "/search"))
        .bearer_auth(&token)
        .json(&json!({
            "agent_id":agent,"query":"unrelated","semantic_query":"Observation validée",
            "node_kinds":["memory"]
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ranked[0]["id"], json!(item));
    assert_eq!(ranked[0]["excerpt"], "Observation confirmée");
    for private in ["score", "passages", "item"] {
        assert!(ranked[0].get(private).is_none());
    }

    // Similarity alone is never evidence of equivalence. With no Decision
    // companion, only a byte-identical body acquires another source.
    let duplicate: Value = create("<p>Observation confirmée</p>")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(duplicate["id"], created["id"]);
    assert_eq!(duplicate["revision"], created["revision"]);
    let distinct: Value = create("<p>Observation infirmée</p>")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(distinct["id"], created["id"]);
    let partial: Value = client
        .post(&endpoint)
        .bearer_auth(&token)
        .json(
            &json!({"query":"Observation validée","agent_id":agent,"hybrid":true,
            "exclude_source_managed":true,"node_kinds":["memory"]}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(partial["degradation_reason"], "semantic_index_partial");
    assert!(
        partial["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["item"]["id"] == json!(item))
    );
    let receipts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.memory_sources WHERE item_id=$1),
                (SELECT count(*) FROM public.memory_automation_jobs
                 WHERE kind='semantic_index' AND payload->>'item_id'=$1::uuid::text)",
    )
    .bind(item)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, (2, 1));

    // The agent's explicit profile controls Decision, while the shared
    // vector index still uses the installation-wide embedding provider.
    sqlx::query(
        "UPDATE public.agents SET profile_id=(
        SELECT id FROM public.llm_profiles WHERE decision_llm_id IS NOT NULL
          AND text_ultra_low_llm_id IS NOT NULL ORDER BY id LIMIT 1
    ) WHERE id=$1",
    )
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let remote: Value = create("<p>Le printemps approche</p>")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(remote["id"], created["id"]);
    assert_eq!(fixture.checks.load(Ordering::SeqCst), 1);

    let document = documents::exercise(&pool, agent, &client, &endpoint, &token).await;
    let projections = projections::exercise(&pool, agent).await;
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "openrouter",
        decision::exercise(
            &pool,
            agent,
            role,
            create,
            &fixture,
            item,
            document,
            projections,
        ),
    )
    .await;
    projections::topic_ranking(&pool, agent, &client, &endpoint, &token, projections.1).await;

    // The operator still has their role, but this individual token is no
    // longer active when the provider finishes processing the request.
    use sha2::{Digest, Sha256};
    let api_token = format!("ut_fixture-{}", Uuid::new_v4().simple());
    let hash = hex::encode(Sha256::digest(api_token.as_bytes()));
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled)
        SELECT user_id,'synthetic',$2,true FROM public.agents WHERE id=$1",
    )
    .bind(agent)
    .bind(&hash)
    .execute(&pool)
    .await
    .unwrap();
    let pending = tokio::spawn(client.post(&endpoint).bearer_auth(api_token)
        .json(&json!({"agent_id":agent,"query":"celestial orbit","node_kinds":["memory"],"hybrid":true}))
        .send());
    timeout(Duration::from_secs(3), fixture.waiting.notified())
        .await
        .unwrap();
    let disabled = timeout(
        Duration::from_secs(2),
        sqlx::query("UPDATE public.user_tokens SET enabled=false WHERE token_hash=$1")
            .bind(hash)
            .execute(&pool),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(disabled.rows_affected(), 1);
    fixture.resume.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let pending = tokio::spawn(send(true));
    timeout(Duration::from_secs(3), fixture.waiting.notified())
        .await
        .unwrap();
    let revoked = timeout(
        Duration::from_secs(2),
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(role)
            .execute(&pool),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(revoked.rows_affected(), 1);
    fixture.resume.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 3);

    // Drop the projection during a forced reindex. The late response must
    // never recreate the chunks or manifest of a forgotten note.
    let refresh = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
                 VALUES ($1,'semantic_index',$2,$3)",
    )
    .bind(refresh)
    .bind(refresh.to_string())
    .bind(json!({"item_id":item,"force":true}))
    .execute(&pool)
    .await
    .unwrap();
    let worker = pool.clone();
    let pending = tokio::spawn(async move {
        indexing::tick(&worker, None, &CancellationToken::new(), Some(refresh)).await
    });
    timeout(Duration::from_secs(3), fixture.waiting.notified())
        .await
        .unwrap();
    let mut db = pool.begin().await.unwrap();
    for statement in [
        "UPDATE public.memory_items SET deleted_at=now() WHERE id=$1",
        "DELETE FROM public.memory_embedding_chunks WHERE item_id=$1",
        "DELETE FROM public.memory_embedding_manifests WHERE item_id=$1",
    ] {
        let changed = timeout(
            Duration::from_secs(2),
            sqlx::query(statement).bind(item).execute(&mut *db),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(changed.rows_affected(), 1);
    }
    db.commit().await.unwrap();
    fixture.resume.notify_one();
    pending.await.unwrap().unwrap();
    let gone: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.memory_embedding_chunks WHERE item_id=$1)
            AND NOT EXISTS(SELECT FROM public.memory_embedding_manifests WHERE item_id=$1)
            AND EXISTS(SELECT FROM public.memory_automation_jobs WHERE id=$2 AND status='success')",
    )
    .bind(item)
    .bind(refresh)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(gone);
}
