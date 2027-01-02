use super::*;
use crate::app::contact::acquisition::{
    Failure, Job, Owner, Provider, Source, Status, enqueue, process,
};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Models {
    pool: sqlx::PgPool,
    owners: AtomicUsize,
    decisions: AtomicUsize,
}

impl Provider for Models {
    async fn budget_blocked(&self, _: &mut PgConnection, _: &Job) -> Result<bool, Failure> {
        Ok(false)
    }

    async fn owner(&self, job: &Job, _: &str, prompt: Value) -> Result<(Owner, f64), Failure> {
        self.owners.fetch_add(1, Ordering::SeqCst);
        assert!(
            prompt["conversation"]["current"]
                .as_str()
                .unwrap()
                .contains(prompt["coordinate"]["value"].as_str().unwrap())
        );
        if job.source_ref == "large" {
            let history = prompt["conversation"]["history"].as_array().unwrap();
            assert_eq!(history.len(), 53);
            assert_eq!(history[0]["text"], "Synthetic Person");
            assert!(prompt["conversation"]["current"].as_str().unwrap().len() > 32000);
            sqlx::query(
                "UPDATE public.contact_discovery_jobs SET lease_expires_at=now()+interval '10 seconds'
                  WHERE id=$1"
            ).bind(job.id).execute(&self.pool).await?;
            job.renew(&self.pool).await?;
            let held: bool = sqlx::query_scalar(
                "SELECT lease_expires_at > now()+interval '4 minutes' FROM public.contact_discovery_jobs
                  WHERE id=$1 AND lease_token=$2"
            ).bind(job.id).bind(job.token).fetch_one(&self.pool).await?;
            assert!(held);
        }
        let name = if job.source_ref == "invented" {
            "Invented"
        } else {
            "Synthetic Person"
        };
        Ok((
            Owner {
                status: Status::Identified,
                display_name: name.into(),
                evidence_quotes: vec![name.into(), "unobserved".into()],
                messaging_platform: Some("telegram".into()),
            },
            0.1,
        ))
    }

    async fn decision(
        &self,
        job: &Job,
        _: &str,
        prompt: &Value,
        choices: &[String],
    ) -> Result<(String, Value, f64), Failure> {
        self.decisions.fetch_add(1, Ordering::SeqCst);
        if job.source_ref == "initial" && self.decisions.load(Ordering::SeqCst) == 1 {
            return Err(Failure::Provider);
        }
        if job.source_ref == "large" {
            assert_eq!(prompt["contacts"].as_array().unwrap().len(), 43);
            assert_eq!(choices.len(), 46);
            assert_eq!(
                prompt["proposed_owner"]["evidence_quotes"],
                json!(["Synthetic Person"])
            );
        }
        let choice = if job.source_ref == "enrich" {
            prompt["contacts"][0]["id"].as_str().unwrap()
        } else {
            "create"
        };
        assert!(choices.iter().any(|key| key == choice));
        Ok((
            choice.into(),
            json!({"answers":{"owner":{"choice":choice}}}),
            0.2,
        ))
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_capture_recovers_owner_deduplicates_and_preserves_observations()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let agent = account(&mut *pool.acquire().await?, "CONTACT_EDIT")
        .await?
        .agent;
    let source = |key: &str, kind: &str, literal: &str| Source {
        agent_id: agent,
        source_kind: "conversation_round".into(),
        source_ref: key.into(),
        current_text: literal.into(),
        messages: vec![json!({"text":"Synthetic Person"})],
        coordinates: vec![
            json!({"type":kind,"value":literal,"normalized_value":literal,
            "start":0,"end":literal.chars().count()}),
        ],
    };
    let initial = || source("initial", "email", "initial@example.org");
    assert_eq!(enqueue(&pool, initial()).await.unwrap(), 1);
    assert_eq!(enqueue(&pool, initial()).await.unwrap(), 0);
    let models = Models {
        pool: pool.clone(),
        owners: AtomicUsize::new(0),
        decisions: AtomicUsize::new(0),
    };
    let stop = CancellationToken::new();
    let run = || process(&pool, &models, &stop);
    assert_eq!(run().await.unwrap(), 1);
    let prepared: (String,Option<String>,f64) = sqlx::query_as(
        "SELECT status,prepared->>'stage',cost FROM public.contact_discovery_jobs WHERE agent_id=$1"
    ).bind(agent).fetch_one(&pool).await?;
    assert_eq!(prepared, ("retry".into(), Some("owner".into()), 0.1));
    sqlx::query("UPDATE public.contact_discovery_jobs SET available_at=now() WHERE agent_id=$1")
        .bind(agent)
        .execute(&pool)
        .await?;
    assert_eq!(run().await.unwrap(), 1);
    let first: (String, Option<Uuid>, f64) = sqlx::query_as(
        "SELECT status,contact_item_id,cost FROM public.contact_discovery_jobs WHERE agent_id=$1",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    assert_eq!(first.0, "success");
    assert!((first.2 - 0.3).abs() < 1e-10);
    enqueue(&pool, source("known", "email", "initial@example.org"))
        .await
        .unwrap();
    assert_eq!(run().await.unwrap(), 1);
    assert_eq!(models.owners.load(Ordering::SeqCst), 1);
    assert_eq!(models.decisions.load(Ordering::SeqCst), 2);
    for (key, kind, literal, expected) in [
        ("enrich", "postal_address", "2 rue Synthétique", "success"),
        ("invented", "email", "invented@example.org", "unresolved"),
        (
            "unsupported",
            "instant_messaging",
            "@synthetic",
            "unresolved",
        ),
    ] {
        enqueue(&pool, source(key, kind, literal)).await.unwrap();
        assert_eq!(run().await.unwrap(), 1);
        let status: String = sqlx::query_scalar(
            "SELECT status FROM public.contact_discovery_jobs WHERE agent_id=$1 AND source_ref=$2",
        )
        .bind(agent)
        .bind(key)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, expected);
    }
    let mut db = pool.acquire().await?;
    let page = directory::list(&mut db, agent, "", 500, 0).await?;
    assert_eq!(page.total, 1);
    let contact = &page.items[0].card;
    assert_eq!(Some(contact.memory_item_id), first.1);
    assert_eq!(contact.identities[0].external_id, "initial@example.org");
    assert_eq!(
        contact.coordinates.postal_addresses[0].street,
        "2 rue Synthétique"
    );
    drop(db);
    enqueue(&pool, source("cancel", "email", "cancel@example.org"))
        .await
        .unwrap();
    // Subscribe after enqueue so the only wake is the early release of the
    // running attempt. Another instance can then resume before lease expiry.
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
    listener.listen(crate::core::websocket::CHANNEL).await?;
    stop.cancel();
    assert_eq!(run().await, Err(Failure::Interrupted));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let notice = listener.recv().await?;
            if serde_json::from_str::<Value>(notice.payload())?["name"] == "contact.wake" {
                return Ok::<(), Box<dyn std::error::Error>>(());
            }
        }
    }).await??;
    drop(listener);
    let interrupted:(String,i32,String) = sqlx::query_as(
        "SELECT status,attempts,last_error FROM public.contact_discovery_jobs WHERE agent_id=$1 AND source_ref='cancel'"
    ).bind(agent).fetch_one(&pool).await?;
    assert_eq!(interrupted, ("retry".into(), 0, "Interrupted".into()));
    assert!(crate::app::contact::acquisition::next_due(&pool).await?
        .is_some_and(|at| at <= Utc::now()));
    sqlx::query(
        "UPDATE public.contact_discovery_jobs SET attempts=5,status='running',lease_token=gen_random_uuid(),
         lease_expires_at=now()-interval '10 seconds' WHERE agent_id=$1 AND source_ref='cancel'"
    ).bind(agent).execute(&pool).await?;
    assert_eq!(
        process(&pool, &models, &CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    let recovered: (String, i32) = sqlx::query_as(
        "SELECT status,attempts FROM public.contact_discovery_jobs
          WHERE agent_id=$1 AND source_ref='cancel'",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    assert_eq!(recovered, ("success".into(), 6));
    // A bad coordinate can be skipped without losing its valid neighbour,
    // the beginning of a long message, the full history or a late candidate.
    sqlx::query(
        "INSERT INTO public.memory_items
           (id,owner_agent_id,resource_id,title,content_hash,read_only,source_managed,
            managed_source_kind,managed_source_ref)
         SELECT gen_random_uuid(),$1,gen_random_uuid()::text,'Different name',repeat('0',64),
                true,true,'messenger_contact',gen_random_uuid()::text
         FROM generate_series(1,41)",
    )
    .bind(agent)
    .execute(&pool)
    .await?;
    let mut batch = source("large", "email", "long@example.org");
    batch.current_text.push_str(&" ".repeat(33000));
    batch
        .messages
        .extend((0..52).map(|_| json!({"text":"x".repeat(900)})));
    let mut bogus = batch.coordinates[0].clone();
    bogus["start"] = json!(1);
    bogus["end"] = json!(bogus["end"].as_u64().unwrap() + 1);
    batch.coordinates.insert(0, bogus);
    assert_eq!(enqueue(&pool, batch).await.unwrap(), 1);
    assert_eq!(
        process(&pool, &models, &CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.contact_discovery_jobs WHERE agent_id=$1 AND source_ref='large'"
    ).bind(agent).fetch_one(&pool).await?;
    assert_eq!(status, "success");
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a loopback provider"]
async fn postgres_capture_uses_rig_and_rechecks_permission_before_decision() {
    use crate::app::llm::fixture_catalog;
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    fixture_catalog::with_catalog_slot(&pool, "openrouter", async {
        tokio::time::timeout(std::time::Duration::from_secs(22), exercise_rig(&pool))
            .await
            .expect("Contact inference stalled")
            .unwrap();
    })
    .await;
}

async fn exercise_rig(pool: &sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::inference::{store::InferenceStore, worker};
    let owner = account(&mut *pool.acquire().await?, "CONTACT_EDIT").await?;
    let nonce = Uuid::new_v4().simple().to_string();
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", upstream.local_addr()?);
    async fn text(Json(body): Json<Value>) -> impl axum::response::IntoResponse {
        assert_eq!(body["model"], "contact-text");
        assert_eq!(body["tools"][0]["function"]["name"], "final_result");
        let args = json!({"status":"identified","display_name":"Synthetic Person","evidence_quotes":["Synthetic Person"]});
        let delta = json!({
            "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
            "model":"contact-text", "choices":[{"index":0,"delta":{
                "role":"assistant", "tool_calls":[{"index":0,"id":"owner_0","type":"function",
                    "function":{"name":"final_result","arguments":args.to_string()}}]
            },"finish_reason":null}]
        });
        let finish = json!({
            "id":"completion_fixture", "object":"chat.completion.chunk", "created":1,
            "model":"contact-text", "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
        });
        (
            [("content-type", "text/event-stream")],
            format!("data: {delta}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
        )
    }
    async fn decision(Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(body["model"], "contact-choice");
        assert!(body["questions"]["owner"]["criteria"]["create"].is_string());
        Json(json!({"model":"contact-choice","id":"contact-receipt",
            "answers":{"owner":{"choice":"create"}},"usage":{"input_tokens":8,"output_tokens":2,"cost":0.02}}))
    }
    let provider = Router::new()
        .route("/text/v1/chat/completions", post(text))
        .route("/api/alpha/decisions", post(decision));
    let server = tokio::spawn(async move { axum::serve(upstream, provider).await.unwrap() });
    let profile:i32 = sqlx::query_scalar(
        r#"WITH decision_provider AS (
             INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key)
             VALUES($1,'openrouter','openai_compatible',$2,'synthetic') RETURNING id
           ), text_provider AS (
             INSERT INTO public.llm_providers(name,provider_type,base_url,api_key)
             VALUES('Text ' || $1,'openai_compatible',$3,'synthetic') RETURNING id
           ), decision_model AS (
             INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
             SELECT id,$1 || '-decision','contact-choice','Decision fixture','decision','["decision"]'
             FROM decision_provider RETURNING id
           ), text_model AS (
             INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
             SELECT id,$1 || '-text','contact-text','Text fixture',1000,2000 FROM text_provider RETURNING id
           )
           INSERT INTO public.llm_profiles(code,label,created_at,updated_at,decision_llm_id,text_ultra_low_llm_id)
           SELECT $1,'Contact fixture',now(),now(),decision_model.id,text_model.id
           FROM decision_model CROSS JOIN text_model RETURNING id"#
    ).bind(format!("contact-{nonce}")).bind(format!("{url}/api/v1")).bind(format!("{url}/text/v1"))
        .fetch_one(pool).await?;
    sqlx::query("UPDATE public.agents SET profile_id=$1 WHERE id=$2")
        .bind(profile)
        .bind(owner.agent)
        .execute(pool)
        .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,label,ai,cost,agent_id,requester_user_id)
        VALUES ($1,'Synthetic Contact source',false,0,$2,$3)",
    )
    .bind(work)
    .bind(owner.agent)
    .bind(owner.user)
    .execute(pool)
    .await?;
    let stop = CancellationToken::new();
    let _stop_on_drop = stop.clone().drop_guard();
    let store = InferenceStore::new(pool.clone());
    let capture = tokio::spawn(crate::app::contact::acquisition::serve(pool.clone(), None, stop.clone()));
    for (literal, revoke) in [
        ("contact1@example.org", false),
        ("contact2@example.org", true),
    ] {
        let mut tx = pool.begin().await?;
        let source =
            format!("<p>Synthetic Person: <a href=\"mailto:noise@example.org\">{literal}</a>.</p>");
        let inserted = crate::app::contact::acquisition::capture_in(
            &mut tx,
            owner.agent,
            "work",
            work,
            &source,
            &[],
            ("", ""),
        )
        .await?;
        assert_eq!(inserted, 1);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.contact_discovery_jobs WHERE agent_id=$1
                AND coordinate->>'value'=$2 AND status='pending')"
            )
            .bind(owner.agent)
            .bind(literal)
            .fetch_one(&mut *tx)
            .await?
        );
        tx.commit().await?;
        for decision in [false, true] {
            let id = loop {
                let pending = sqlx::query_scalar::<_,Uuid>(
                    "SELECT id FROM public.llm_inferences WHERE status='queued'
                     AND request->>'agent_id'=$1 AND request->'private_contact_capture'='true'::jsonb"
                ).bind(owner.agent.to_string()).fetch_optional(pool).await?;
                if let Some(id) = pending {
                    break id;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            };
            let denied = decision && revoke;
            if denied {
                sqlx::query(
                    "UPDATE public.contact_discovery_jobs SET status='ignored',lease_token=NULL,
                    lease_expires_at=NULL WHERE agent_id=$1 AND status='running'",
                )
                .bind(owner.agent)
                .execute(pool)
                .await?;
            }
            worker::execute(id, &store, pool, None, &stop).await?;
            let calls:i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.llm_calls WHERE agent_run_id=$1 AND user_id=$2 AND agent_id=$3"
            ).bind(id).bind(owner.user).bind(owner.agent).fetch_one(pool).await?;
            assert_eq!(
                calls,
                if denied { 0 } else { 1 },
                "inference {id}, decision={decision}, revoked={revoke}"
            );
        }
        let status = loop {
            let status:String = sqlx::query_scalar(
                "SELECT status FROM public.contact_discovery_jobs WHERE agent_id=$1 AND coordinate->>'value'=$2"
            ).bind(owner.agent).bind(literal).fetch_one(pool).await?;
            if status != "running" {
                break status;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        };
        assert_eq!(status, if revoke { "ignored" } else { "success" });
        assert_eq!(
            crate::app::contact::is_known_mail_contact(
                &mut *pool.acquire().await?,
                owner.agent,
                literal
            )
            .await?,
            !revoke
        );
    }
    stop.cancel();
    capture.await?;
    server.abort();
    Ok(())
}
