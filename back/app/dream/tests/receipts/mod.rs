use std::{sync::Arc, time::Duration};

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::params::{self, crypto::Encryption};

mod event_rules;
mod mail;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_dream_receipts_http_filters_previews_and_live_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, "rust_test");
    let marker = format!("dream-{}", Uuid::new_v4().simple());
    let email = format!("{marker}@example.invalid");
    let mut db = pool.begin().await?;
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(&email)
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(&marker)
        .fetch_one(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.dream_receipts
        (id, mechanism_key, subject_kind, subject_id, status, created_at, prepared_payload)
        VALUES (gen_random_uuid(), $1, 'attachment', 'Alpha', 'success', '2026-08-02 23:59:59Z',
                jsonb_build_object('source',jsonb_build_object('name',repeat('é',250)), 'secret',true)),
               (gen_random_uuid(), $1, 'file_thumbnail', 'Beta', 'running', '2026-08-02 00:00:00Z',
                '{\"uri\":\"file://sample\"}'),
               (gen_random_uuid(), $1, 'work', 'invalid', 'error', '2026-08-03 00:00:00Z', NULL)")
        .bind(&marker).execute(&mut *db).await?;
    db.commit().await?;

    let encryption = Arc::new(Encryption::from_master_key(
        Some("synthetic legacy master passphrase 01"),
        false,
    )?);
    let signing_key =
        EncodingKey::from_secret(params::auth_key(&pool, &encryption).await?.as_bytes()).expect("valid test signing key");
    let token = encode(
        &Header::default(),
        &json!({
            "user_id":user, "sub":email, "role_id":role, "exp":Utc::now().timestamp()+120,
        }),
        &signing_key,
    )?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!(
        "http://{}/api/dream/receipts?mechanism={marker}",
        listener.local_addr()?
    );
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let events = crate::app::dream::events::Engine::load(&pool).await?;
    let app = routes().merge(crate::app::messenger::mail::routes())
        .with_state(state).layer(axum::Extension(events.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let read = |suffix: &str| client.get(format!("{base}{suffix}")).bearer_auth(&token);
    let monitor = |endpoint: &str| {
        client
            .get(format!(
                "{}/{endpoint}",
                base.split("/receipts").next().unwrap()
            ))
            .bearer_auth(&token)
    };
    assert_eq!(
        client.get(&base).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    for code in ["DREAM_ACCESS", "AGENT_MANAGE_ALL"] {
        assert_eq!(read("").send().await?.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            monitor("runtime").send().await?.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            monitor("overview").send().await?.status(),
            StatusCode::FORBIDDEN
        );
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(role)
        .bind(code)
        .execute(&pool)
        .await?;
    }
    event_rules::journey(&pool, &client, &base, &token, role, user, &events, &encryption).await?;
    let publisher = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dream_monitoring(id,publisher,runtime,published_at)
        VALUES(1,$1,$2,clock_timestamp()-interval '1 minute')",
    )
    .bind(publisher)
    .bind(json!({"status":"idle","cycle_count":12}))
    .execute(&pool)
    .await?;
    assert_eq!(
        monitor("runtime")
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?["cycle_count"],
        12
    );
    let old: Value = monitor("runtime")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(old["status"], "unavailable");
    assert_eq!(old["last_published_status"], "idle");
    assert!(old["published_at"].is_string());
    sqlx::query(
        "UPDATE public.dream_monitoring SET published_at=clock_timestamp() WHERE publisher=$1",
    )
    .bind(publisher)
    .execute(&pool)
    .await?;
    let runtime: Value = monitor("runtime")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(runtime["cycle_count"], 12);
    let refresh = async {
        for _ in 0..60 {
            let result=sqlx::query("UPDATE public.dream_monitoring SET pending_requested=false,pending=$2,pending_at=clock_timestamp()
                WHERE publisher=$1 AND pending_requested").bind(publisher)
                .bind(json!([{"mechanism_key":"no-receipt","pending":2},{"mechanism_key":marker,"pending":3}]))
                .execute(&pool).await?;
            if result.rows_affected() == 1 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no pending counts requested");
    };
    let (observed, response) = tokio::join!(refresh, monitor("overview").send());
    observed?;
    let overview: Value = response?.error_for_status()?.json().await?;
    assert_eq!(overview["runtime"], runtime);
    assert_eq!(overview["pending_operations"], 6);
    assert_eq!(overview["completed_operations"], 2);
    assert_eq!(overview["total_operations"], 8);
    assert_eq!(overview["mechanisms"][1]["mechanism_key"], marker);
    // Loss of the publisher preserves the measurements, without claiming
    // that the previous worker is still running.
    sqlx::query(
        "UPDATE public.dream_monitoring SET published_at=now()-interval '1 hour',
                 pending_at=now()-interval '1 hour' WHERE publisher=$1",
    )
    .bind(publisher)
    .execute(&pool)
    .await?;
    let previous: Value = monitor("overview")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(previous["runtime"]["status"], "unavailable");
    assert_eq!(previous["pending_operations"], 6);
    assert!(previous["pending_at"].is_string());
    sqlx::query(
        "UPDATE public.dream_monitoring SET pending_requested=false,
                 published_at=clock_timestamp() WHERE publisher=$1",
    )
    .bind(publisher)
    .execute(&pool)
    .await?;
    // A grant can be removed while counts are running. Publish and revoke
    // atomically, after the reader has passed its first authorization check.
    sqlx::query("UPDATE public.dream_monitoring SET pending_at=NULL WHERE publisher=$1")
        .bind(publisher)
        .execute(&pool)
        .await?;
    let revoke = async {
        for _ in 0..60 {
            let removed = sqlx::query(
                "WITH waiting AS (
                    UPDATE public.dream_monitoring
                    SET pending_requested=false,pending_at=clock_timestamp()
                    WHERE publisher=$1 AND pending_requested RETURNING id
                 )
                 DELETE FROM public.role_privileges
                 WHERE role_id=$2 AND privilege_id=(
                    SELECT id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'
                 ) AND EXISTS(SELECT FROM waiting)",
            )
            .bind(publisher)
            .bind(role)
            .execute(&pool)
            .await?;
            if removed.rows_affected() == 1 {
                crate::app::signals::DREAM_COUNTS_READY.wake();
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no pending counts requested before revocation");
    };
    let (revoked, response) = tokio::join!(revoke, monitor("overview").send());
    revoked?;
    assert_eq!(response?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    sqlx::query("DELETE FROM public.dream_monitoring WHERE publisher=$1")
        .bind(publisher)
        .execute(&pool)
        .await?;
    // Run the actual standalone observer with the scheduler slot held elsewhere.
    // The overview request must be served even when the worker cannot claim.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris:dream:scheduler',0))")
        .execute(&mut *other)
        .await?;
    let stop = CancellationToken::new();
    let task = tokio::spawn(super::super::serve(pool.clone(), stop.clone(), events, None));
    let _stop_on_failure = stop.clone().drop_guard();
    let native: Uuid = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let Some(id) =
                sqlx::query_scalar("SELECT publisher FROM public.dream_monitoring WHERE id=1")
                    .fetch_optional(&pool)
                    .await?
            {
                return Ok::<Uuid, sqlx::Error>(id);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    let (a, b) = tokio::join!(monitor("overview").send(), monitor("overview").send());
    for response in [a?, b?] {
        let body: Value = response.error_for_status()?.json().await?;
        assert_eq!(body["runtime"]["worker_running"], true);
        assert_eq!(body["mechanisms"][0]["mechanism_key"], "contact.reconcile");
        assert!(
            body["mechanisms"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["pending"].as_u64().is_some()
                    && row["mechanism_key"] != "memory.document_structure")
        );
    }
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(4), task).await??;
    let stopped: Value = monitor("runtime")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(stopped["worker_running"], false);
    assert_eq!(stopped["status"], "stopped");
    sqlx::query("DELETE FROM public.dream_monitoring WHERE publisher=$1")
        .bind(native)
        .execute(&pool)
        .await?;
    other.rollback().await?;
    let extended: Value = read("&page_size=501")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(extended["page_size"], 501);
    assert_eq!(extended["total"], 3);
    let search = format!("&search={}", "x".repeat(201));
    let absent: Value = read(&search)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(absent["total"], 0);
    for invalid in ["&page_size=0", "&status=done", "&active=maybe", "&page=0"] {
        assert_eq!(
            read(invalid).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let history: Value = read("&active=false&date_from=2026-08-02&date_to=2026-08-02")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(history["total"], 1);
    assert_eq!(history["page_size"], 50);
    let item = &history["items"][0];
    assert_eq!(item["subject_preview"], "é".repeat(240));
    assert!(item.get("prepared_payload").is_none());
    let detail = |id: &str| {
        client
            .get(format!("{}/{id}", base.split('?').next().unwrap()))
            .bearer_auth(&token)
    };
    let id = item["id"].as_str().unwrap();
    assert_eq!(
        detail(&Uuid::new_v4().to_string()).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    let call_id = Uuid::new_v4();
    let correlation = format!("dream-receipt:{id}");
    // Include the fifty-first visible call, but never the archived one.
    sqlx::query(
        "INSERT INTO public.llm_calls(id,correlation_ref,started_at,created_at,updated_at,deleted_at,status,
        provider_name,effective_model,requested_model,stream,request_messages,prompt,system_prompt,
        response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,
        cache_read_tokens,cache_write_tokens,reasoning_tokens,duration)
        SELECT CASE WHEN n=0 THEN $1 ELSE gen_random_uuid() END,$2,now()-n*interval '1 second',
        now(),now(),CASE WHEN n=51 THEN now() END,'success','synthetic','model','model',false,'[]',
        'sample','',CASE WHEN n=0 THEN '  text  ' ELSE 'call '||n END,'','[]','{}',0,0,0,0,0,0,0
        FROM generate_series(0,51) n",
    )
    .bind(call_id)
    .bind(&correlation)
    .execute(&pool)
    .await?;
    let receipt: Value = detail(id).send().await?.error_for_status()?.json().await?;
    assert_eq!(receipt["prepared_payload"]["secret"], true);
    assert_eq!(receipt["subject_preview"], item["subject_preview"]);
    assert_eq!(receipt["llm_calls"].as_array().unwrap().len(), 51);
    assert_eq!(receipt["llm_calls"][0]["id"], json!(call_id));
    assert_eq!(receipt["llm_calls"][0]["response_text"], "text");
    assert_eq!(receipt["llm_calls"][50]["response_text"], "call 50");
    let running: Value = read("&active=1&search=bETa&page_size=500")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(running["items"][0]["subject_preview"], "file://sample");
    let beyond: Value = read("&page=4&page_size=1")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(beyond, json!({"items":[],"total":3,"page":4,"page_size":1}));
    sqlx::query(
        "DELETE FROM public.role_privileges rp USING public.privileges p
        WHERE rp.role_id=$1 AND p.id=rp.privilege_id AND p.code='DREAM_ACCESS'",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    assert_eq!(read("").send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(detail(id).send().await?.status(), StatusCode::FORBIDDEN);
    check_topic(&pool, &client, &base, &token, role, user, &marker).await?;
    server.abort();
    let mut db = pool.begin().await?;
    sqlx::query("DELETE FROM public.llm_calls WHERE correlation_ref=$1")
        .bind(&correlation)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.dream_receipts WHERE mechanism_key=$1")
        .bind(&marker)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.assignments WHERE role_id=$1")
        .bind(role)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.roles WHERE id=$1")
        .bind(role)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=$1")
        .bind(user)
        .execute(&mut *db)
        .await?;
    db.commit().await?;
    Ok(())
}

async fn check_topic(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    token: &str,
    role: i32,
    user: i32,
    marker: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut db = pool.begin().await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic Dream title','X') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        VALUES ($1,$2,$3,'Synthetic','Analyst') RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(marker)
    .fetch_one(&mut *db)
    .await?;
    let parent = Uuid::new_v4();
    let source = Uuid::new_v4();
    let child = Uuid::new_v4();
    let topic = Uuid::new_v4();
    let receipt = Uuid::new_v4();
    // A source branch can point back into the tree. Resolve both parents
    // in the same breadth and prefer the direct parent for equal evidence.
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,objective,status,ai,cost,parent_id,source_work_id)
        VALUES ($1,'Parent',$3,'<p>First objective</p>','EXEC',true,0,NULL,NULL),
               ($2,'Child',$3,'<p>Second objective</p>','EXEC',true,0,$1,$4),
               ($4,'Source',$3,'<p>Source objective</p>','EXEC',true,0,NULL,$2)",
    )
    .bind(parent)
    .bind(child)
    .bind(agent)
    .bind(source)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status,prepared_payload)
        VALUES ($1,'topic.classify_work','work',$2,'success',$3)")
        .bind(receipt).bind(parent.to_string()).bind(json!({"decision":{
            "topic_id":topic,"action":"reuse","confidence":0.86,"reason":"existing project"
        }})).execute(&mut *db).await?;
    let alternative = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status,prepared_payload)
         VALUES ($1,'topic.classify_work','work',$2,'success',$3)",
    )
    .bind(alternative)
    .bind(source.to_string())
    .bind(json!({"decision":{"topic_id":topic,"action":"reuse","confidence":0.97}}))
    .execute(&mut *db)
    .await?;
    let memory = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,content) VALUES ($1,$2,$3,repeat('a',64),'synthetic')")
        .bind(memory).bind(agent).bind(memory.to_string()).execute(&mut *db).await?;
    db.commit().await?;
    let root = base.split("/receipts").next().unwrap();
    let findings = || {
        client
            .post(format!(
                "{root}/memory/{memory}/actions/findings?agent_id={agent}"
            ))
            .bearer_auth(token)
    };
    assert_eq!(findings().send().await?.status(), StatusCode::FORBIDDEN);
    let actions = || {
        client
            .get(format!("{root}/memory/{memory}/actions?agent_id={agent}"))
            .bearer_auth(token)
    };
    assert_eq!(actions().send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='MEMORY_EDIT'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    let offered: Value = actions().send().await?.error_for_status()?.json().await?;
    assert_eq!(offered, json!({"actions":["findings"]}));
    structure_journey(pool, client, root, token, agent).await?;
    sqlx::query("UPDATE public.memory_items SET created_at=clock_timestamp()-interval '110 years',updated_at=NULL WHERE id=$1").bind(memory).execute(pool).await?;
    for count in [1, 0] {
        let result: Value = findings().send().await?.error_for_status()?.json().await?;
        assert_eq!(result["result_count"], count);
        let receipt_id: Uuid = result["receipt_id"].as_str().unwrap().parse()?;
        let stored: (String, i32) = sqlx::query_as(
            "DELETE FROM public.dream_receipts WHERE id=$1 RETURNING status,result_count",
        )
        .bind(receipt_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(stored, ("success".to_owned(), count));
    }
    let pending: String = sqlx::query_scalar(
        "SELECT status FROM public.memory_findings WHERE primary_item_id=$1 AND kind='aging'",
    )
    .bind(memory)
    .fetch_one(pool)
    .await?;
    assert_eq!(pending, "pending");
    let inspect = |id: Uuid, topic: Uuid| {
        client
            .get(format!(
                "{root}/topic-assignment?subject_kind=work&subject_id={id}&topic_id={topic}"
            ))
            .bearer_auth(token)
    };
    assert_eq!(
        inspect(child, topic).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    let audit: Value = inspect(child, topic)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(audit["origin"], "dream");
    assert_eq!(audit["dream_receipt_id"], json!(receipt));
    assert_eq!(audit["dream_subject_id"], parent.to_string());
    assert_eq!(audit["confidence"], 0.86);
    let manual: Value = inspect(child, Uuid::new_v4())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(manual["origin"], "manual");
    assert_eq!(
        inspect(Uuid::new_v4(), topic).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    let mut db = pool.begin().await?;
    sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
        .bind(memory)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.dream_receipts WHERE id IN ($1,$2)")
        .bind(receipt)
        .bind(alternative)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.work WHERE id IN ($1,$2,$3)")
        .bind(child)
        .bind(parent)
        .bind(source)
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
    db.commit().await?;
    Ok(())
}

async fn structure_journey(
    pool: &PgPool,
    client: &reqwest::Client,
    root: &str,
    token: &str,
    agent: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let share = Uuid::new_v4();
    let target = Uuid::new_v4();
    let manual = Uuid::new_v4();
    let mut db = pool.begin().await?;
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(share)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,resource_id,content,
        content_hash,media_type,size_bytes,summary_pending)
        VALUES($1,$2,'document','Synthetic source',$3,'native',$4,$5,repeat('a',64),'text/html',64,true)")
        .bind(id).bind(share).bind(agent).bind(id.to_string())
        .bind(format!("<p><a href=\"document://{target}\">Related source</a></p>")).execute(&mut *db).await?;
    for node in [id, target, manual] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,content,node_kind)
            VALUES($1,$2,$3,repeat('a',64),'existing summary','document')")
            .bind(node).bind(agent).bind(node.to_string()).execute(&mut *db).await?;
    }
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
        VALUES(gen_random_uuid(),$1,$2,'references')",
    )
    .bind(id)
    .bind(manual)
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    let thumbnail = || {
        client
            .post(format!(
                "{root}/memory/{id}/actions/thumbnail?agent_id={agent}"
            ))
            .bearer_auth(token)
    };
    assert_eq!(
        thumbnail().send().await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // A snapshot from a previous editor must never be rendered or exposed
    // through the monitoring API. Verify the lease is released for a retry.
    let response = thumbnail()
        .header("content-type", "application/json")
        .body(
            json!({"html":"<p>Synthetic private content</p>","revision":2,"lock_version":1})
                .to_string(),
        )
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let failed: (String,bool,Value) = sqlx::query_as(
        "DELETE FROM public.dream_receipts WHERE mechanism_key='manual.memory.thumbnail'
            AND starts_with(subject_id,$1) RETURNING status,lease_expires_at IS NULL,prepared_payload"
    ).bind(format!("{id}:")).fetch_one(pool).await?;
    assert_eq!(failed.0, "error");
    assert!(failed.1);
    assert!(failed.2.get("html").is_none());
    assert!(!failed.2.to_string().contains("Synthetic private content"));
    let run = || {
        client
            .post(format!(
                "{root}/memory/{id}/actions/structure?agent_id={agent}"
            ))
            .bearer_auth(token)
    };
    // Admission must honor a visible renderer lease across action types,
    // and a late success must not overwrite a terminal failure.
    let active = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.dream_receipts
         (id,mechanism_key,subject_kind,subject_id,status,lease_expires_at)
         VALUES($1,'manual.memory.thumbnail','memory_item',$2,'running',now()+interval '10 minutes')",
    )
    .bind(active)
    .bind(format!("{id}:{active}"))
    .execute(pool)
    .await?;
    assert_eq!(run().send().await?.status(), StatusCode::CONFLICT);
    assert!(Manual::finish_thumbnail(pool, active, false).await?);
    assert!(!Manual::finish_thumbnail(pool, active, true).await?);
    let terminal: (String, i32, bool) = sqlx::query_as(
        "DELETE FROM public.dream_receipts WHERE id=$1
         RETURNING status,result_count,lease_expires_at IS NULL",
    )
    .bind(active)
    .fetch_one(pool)
    .await?;
    assert_eq!(terminal, ("error".into(), 0, true));

    // Missing storage is detected after creating a companion. The savepoint
    // must discard that change and preserve just one failed receipt.
    let missing = Uuid::new_v4();
    sqlx::query("UPDATE public.documents SET metadata=$2 WHERE id=$1")
        .bind(id)
        .bind(json!({"document_attachments": [{
            "id": missing, "name": "Missing.txt", "media_type": "text/plain",
            "size_bytes": 1, "created_at": "2026-01-01T00:00:00Z"
        }]}))
        .execute(pool)
        .await?;
    assert_eq!(run().send().await?.status(), StatusCode::CONFLICT);
    let failed: Vec<(String, String, Value, bool)> = sqlx::query_as(
        "SELECT status,last_error,prepared_payload,
                NOT EXISTS(SELECT FROM public.document_attachments WHERE id=$2)
                AND NOT EXISTS(SELECT FROM public.memory_items
                    WHERE managed_source_kind='attachment' AND managed_source_ref=$2::text)
         FROM public.dream_receipts
         WHERE mechanism_key='manual.memory.structure' AND starts_with(subject_id,$1)",
    )
    .bind(format!("{id}:"))
    .bind(missing)
    .fetch_all(pool)
    .await?;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].0, "error");
    assert_eq!(failed[0].1, "MemoryMaintenanceError");
    assert_eq!(failed[0].2["item_id"], id.to_string());
    assert!(failed[0].3);
    sqlx::query("UPDATE public.documents SET metadata='{}' WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    for links in [2_i64, 2, 1] {
        if links == 1 {
            sqlx::query(
                "UPDATE public.documents SET content='<p>Reference removed</p>' WHERE id=$1",
            )
            .bind(id)
            .execute(pool)
            .await?;
        }
        let response: Value = run().send().await?.error_for_status()?.json().await?;
        assert_eq!(response["result_count"], 1);
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER(WHERE target_item_id=$2 AND projection_key IS NULL)
            FROM public.memory_links WHERE source_item_id=$1 AND deleted_at IS NULL",
        )
        .bind(id)
        .bind(manual)
        .fetch_one(pool)
        .await?;
        assert_eq!(counts, (links, 1));
    }
    let mut db = pool.begin().await?;
    sqlx::query("DELETE FROM public.dream_receipts WHERE mechanism_key='manual.memory.structure' AND starts_with(subject_id,$1)")
        .bind(format!("{id}:")).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.memory_items WHERE id=ANY($1)")
        .bind(vec![id, target, manual])
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.documents WHERE id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(&mut *db)
        .await?;
    db.commit().await?;
    Ok(())
}
