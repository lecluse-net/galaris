use super::*;
mod gateway;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_external_text_keeps_one_call_and_discards_revoked_answers() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    let id = Uuid::new_v4();
    let (owner, email) = user(&pool, &format!("external-{id}"), "en").await;
    let role = role(&pool, &format!("external-{id}")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('PERMISSION_DECIDE','PERMISSION_REVOKE','WORK_EDIT','AGENT_EDIT','HARNESS_CONFIG_EDIT','AGENT_API_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let auth = token(owner, &email, role, &signing_key);
    let provider = Arc::new(Provider {
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        models: Mutex::new(Vec::new()),
        refuse: AtomicBool::new(false),
        invalid_arguments: AtomicBool::new(false),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (secret_tx, mut secret_rx) = tokio::sync::mpsc::channel::<String>(1);
    let managed = provider.clone();
    let starts = provider.clone();
    let parked = Arc::new(Mutex::new(None::<Uuid>));
    let resume = parked.clone();
    let wait = parked.clone();
    let children = Arc::new(AtomicBool::new(true));
    let child_wait = Arc::new(Mutex::new(None::<Uuid>));
    let drain = child_wait.clone();
    let synthesis = Arc::new(AtomicBool::new(false));
    let received = synthesis.clone();
    let (cancelled_tx, mut cancelled_rx) = tokio::sync::mpsc::channel::<String>(1);
    let cancel_state = provider.clone();
    let app = Router::new()
        .route("/v1/galaris/capabilities",axum::routing::get(||async{Json(json!({"authorization_protocol":"galaris.runtime-authorization/v1","resumable_runs":true,"run_scoped_llm":true}))}))
        .route("/v1/galaris/runs",post(move |headers:HeaderMap,Json(body):Json<Value>|{
            let starts=starts.clone();
            let received=received.clone();
            let secret_tx=secret_tx.clone();
            async move{
            use sha2::{Digest,Sha256};
            assert_eq!(body["model"],"synthetic-external");
            if body["messages"][1]["content"].as_str().unwrap().contains(ANSWER_BODY){
                assert!(!received.swap(true,std::sync::atomic::Ordering::AcqRel));
            }
            assert_eq!(headers["authorization"],"Bearer synthetic-external-secret");
            assert_eq!(body["messages"][0]["role"],"system");
            if !headers.contains_key("x-galaris-work-id"){
               assert!(body["messages"][1]["content"].as_str().unwrap().contains("synthetic question"));
               if starts.models.lock().unwrap().is_empty(){
                   let text=body["messages"][1]["content"].as_str().unwrap();
                   assert!(text.starts_with("<galaris_message_context>\n{\"platform\":\"openai\"}\n</galaris_message_context>\n"));
               }
               starts.models.lock().unwrap().push(body["model"].as_str().unwrap().to_string());
               return Json(json!({"runtime_run_id":hex::encode(Sha256::digest(headers["x-galaris-run-context"].as_bytes()))}))
            }
            for name in ["x-galaris-agent-run-id","x-galaris-work-id"]{
                assert!(Uuid::parse_str(headers[name].to_str().unwrap()).is_ok());
            }
            assert_eq!(headers["x-galaris-model-code"],"synthetic-external");
            assert_eq!(headers["x-galaris-approval-action"],"ask");
            assert!(body["galaris_network_retry"]["max_attempts"].is_number());
            let secret=headers["x-galaris-run-context"].to_str().unwrap().to_owned();
            let id=hex::encode(Sha256::digest(secret.as_bytes()));
            secret_tx.send(secret).await.unwrap();
            Json(json!({"runtime_run_id":id}))}
        }))
        .route("/v1/galaris/runs/{actor}/resume",post(move |axum::extract::Path(actor):axum::extract::Path<String>,headers:HeaderMap,Json(body):Json<Value>|{
           let resume=resume.clone();
           async move{
              use sha2::{Digest,Sha256};
              assert_eq!(actor,hex::encode(Sha256::digest(headers["x-galaris-run-context"].as_bytes())));
              assert_eq!(body["model"],"synthetic-external");
              assert!(resume.lock().unwrap().take().is_some());
              Json(json!({"runtime_run_id":actor}))
           }
        }))
        .route("/v1/galaris/runs/{actor}/cancel",post(move |axum::extract::Path(actor):axum::extract::Path<String>,headers:HeaderMap|{
            let cancel_state=cancel_state.clone();
            let cancelled_tx=cancelled_tx.clone();
            async move{
                use sha2::{Digest,Sha256};
                assert_eq!(actor,hex::encode(Sha256::digest(headers["x-galaris-run-context"].as_bytes())));
                if !headers.contains_key("x-galaris-work-id"){cancel_state.refuse.store(true,std::sync::atomic::Ordering::Release);return Json(json!({}))}
                cancel_state.refuse.store(true,std::sync::atomic::Ordering::Release);
                cancelled_tx.send(actor).await.unwrap();
                Json(json!({}))
            }
        }))
        .route("/v1/galaris/runs/{actor}",axum::routing::get(move |axum::extract::Path(actor):axum::extract::Path<String>,headers:HeaderMap|{
            let managed=managed.clone();
            let children=children.clone();
            let drain=drain.clone();
            let wait=wait.clone();
            async move{
                use sha2::{Digest,Sha256};
                assert_eq!(actor,hex::encode(Sha256::digest(headers["x-galaris-run-context"].as_bytes())));
                if !headers.contains_key("x-galaris-work-id"){
                    if managed.refuse.swap(false,std::sync::atomic::Ordering::AcqRel){return Json(json!({"status":"cancelled","stopped":true}))}
                    managed.started.add_permits(1);
                    managed.release.acquire().await.unwrap().forget();
                    return Json(json!({"status":"completed","runtime_run_id":actor,"result":ANSWER,"usage":{"input_tokens":7,"output_tokens":9},"execution_time":1.25,
                      "messages":[{"type":"tool","tool_name":"mcp__galaris__file_read","content":"synthetic trace"}],
                      "metadata":{"producer":"untrusted","authorization":"untrusted"}}))
                }
                if managed.refuse.load(std::sync::atomic::Ordering::Acquire){return Json(json!({"status":"cancelled","stopped":true}))}
                if children.swap(false,std::sync::atomic::Ordering::AcqRel){
                   return Json(json!({"status":"waiting_for_children","runtime_run_id":actor,"stopped":false}))
                }
                if wait.lock().unwrap().is_none(){
                  managed.started.add_permits(1);
                  managed.release.acquire().await.unwrap().forget();
                }
                if let Some(child)=drain.lock().unwrap().take(){
                    return Json(json!({"status":"waiting_for_children","stopped":true,"success":false,"messages":[{"type":"tool","tool_name":"work_run","content":format!("galaris://work/{child}")}]}))
                }
                if let Some(ticket)=*wait.lock().unwrap(){
                    return Json(json!({"status":"waiting_for_authorization","stopped":true,"approval_parked":true,"authorization_requests":[ticket]}))
                }
                if managed.invalid_arguments.swap(false,std::sync::atomic::Ordering::AcqRel){
                   return Json(json!({"status":"failed","runtime_run_id":actor}))
                }
                Json(json!({"status":"completed","runtime_run_id":actor,"result":ANSWER,"usage":{"input_tokens":11}}))
            }
        }))
        .route(
            "/v1/models",
            axum::routing::get(|| async { Json(json!({"data":[{"id":"synthetic-external"}]})) }),
        )
        .with_state(provider.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let code = format!("external-{id}");
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents
        (code,user_id,title_id,first_name,last_name,agent_driver)
        VALUES ($1,$2,$3,'Synthetic','Worker','internal') RETURNING id",
    )
    .bind(&code)
    .bind(owner)
    .bind(title)
    .fetch_one(&pool)
    .await
    .unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    };
    let operator =
        crate::core::user::Actor::authenticate(&state, &axum::http::HeaderMap::new(), &auth)
            .await
            .unwrap();
    let execution = crate::app::agent::execution::Context {
        pool: &pool,
        actor: &operator,
        key: Some(&encryption),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/work", listener.local_addr().unwrap());
    let harnesses = format!("http://{}/api/harnesses", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .merge(native_text::openai::routes())
                .merge(crate::app::mcp::routes(
                    "http://localhost",
                    crate::app::documentation::Snapshots::new(false),
                ))
                .merge(crate::app::harnesses::routes())
                .merge(crate::app::services::authorization_read_router::routes())
                .merge(crate::app::services::runtime_authorizations::routes())
                .merge(crate::app::llm::profile_admin::routes())
                .merge(crate::app::llm::inference_router::routes())
                .merge(crate::app::llm::embedded_anthropic::routes())
                .with_state(state),
        )
        .await
        .unwrap()
    });
    let initial = shutdown.child_token();
    let workers = (0..2)
        .map(|_| {
            tokio::spawn(native_text::serve(
                pool.clone(),
                Some(encryption.clone()),
                initial.clone(),
            ))
        })
        .collect::<Vec<_>>();
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let created = response(
        client
            .post(format!("{harnesses}/catalog"))
            .bearer_auth(&auth)
            .header(CONTENT_TYPE, "application/json")
            .body(
                json!({
                    "provider_code":"openai_messages","name":format!("Synthetic {id}"),"enabled":true,
                    "base_url":url,"model":"synthetic-external","token":"synthetic-external-secret"
                })
                .to_string(),
            ),
        StatusCode::CREATED,
    )
    .await;
    let id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(created["selectable"], true);
    assert_eq!(created["capabilities"], json!(["execute", "streaming"]));
    let selected = response(
        client
            .put(format!("{harnesses}/agents/{agent}"))
            .bearer_auth(&auth)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"harness_id":id}).to_string()),
        StatusCode::ACCEPTED,
    )
    .await;
    assert_eq!(selected["capabilities"], json!(["execute", "streaming"]));
    assert!(!format!("{created}{selected}").contains("synthetic-external-secret"));
    // A public models endpoint alone does not grant Work execution.
    let unbound=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Missing runtime principal","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let unbound = unbound["id"].as_str().unwrap();
    assert_eq!(
        client
            .post(format!("{base}/{unbound}/run"))
            .bearer_auth(&auth)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(provider.started.available_permits(), 0);
    let system_token = crate::app::mcp::system::ensure_system_token(&pool, agent, &encryption)
        .await
        .unwrap();
    // The provider can finish after the caller lost the API grant. Neither the
    // stream nor the durable Work may expose that late answer.
    let mut stream = client
        .post(base.replace("/work","/agent/openai/chat/completions"))
        .bearer_auth(&auth)
        .timeout(Duration::from_secs(30))
        .json(&json!({"model":code,"stream":true,"user_message":{"content":"Answer a synthetic question."}}))
        .send().await.unwrap().error_for_status().unwrap();
    let first = stream.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("assistant"));
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
        AND privilege_id=(SELECT id FROM public.privileges WHERE code='AGENT_API_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    provider.release.add_permits(1);
    let suffix = stream.text().await.unwrap();
    assert!(
        suffix.contains("permission_denied") && suffix.ends_with("data: [DONE]\n\n"),
        "{suffix}"
    );
    assert!(!suffix.contains(ANSWER_BODY));
    tokio::time::timeout(Duration::from_secs(8),async{
        loop {
            let (status,result):(String,Option<Value>)=sqlx::query_as(
                "SELECT status::text,execution_result FROM public.work WHERE agent_id=$1 AND message_platform='openai'")
                .bind(agent).fetch_one(&pool).await.unwrap();
            if status!="EXEC" {
                assert_eq!(status,"ERROR");
                assert!(!format!("{result:?}").contains(ANSWER_BODY));
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.unwrap();
    for revoked in [false, true] {
        let draft=response(client.post(&base).bearer_auth(&auth)
            .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
            .body(json!({"label":"Synthetic external","objective":"<p>Answer a synthetic question.</p>",
                "agent_id":agent,"forced_route":revoked.then_some("EXEC"),"forced_effort":revoked.then_some("standard")}).to_string()), StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let launch = || client.post(format!("{base}/{work}/run")).bearer_auth(&auth);
        response(launch(), StatusCode::OK).await;
        tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        response(launch(), StatusCode::OK).await;
        if !revoked {
            // A live send can cross the original lease without a second POST.
            sqlx::query("UPDATE public.work SET lease_expires_at=clock_timestamp()+interval '8 seconds' WHERE id=$1")
                .bind(work).execute(&pool).await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while !sqlx::query_scalar::<_, bool>(
                    "SELECT lease_expires_at > clock_timestamp()+interval '10 seconds' FROM public.work WHERE id=$1",
                ).bind(work).fetch_one(&pool).await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }).await.expect("lease was not renewed");
        }
        if revoked {
            sqlx::query("UPDATE public.harnesses SET enabled=false WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
        provider.release.add_permits(1);
        let full = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let body = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(&auth),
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
        let expected = if revoked { "ERROR" } else { "SUCCESS" };
        assert_eq!(full["status"], expected, "{full}");
        let records = attempts(&pool, work).await;
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].status, expected);
        assert_eq!(physical_calls(&pool, work).await, 0);
        let run =
            serde_json::from_value(records[1].data["agent_run"]["request_run_id"].clone()).unwrap();
        let snapshot = Box::pin(approval_checks::snapshot(&execution, run)).await;
        assert_eq!(
            snapshot["status"]["state"],
            if revoked { "failed" } else { "completed" }
        );
        let (input, receipt, projection): (Value, Value, Value) = sqlx::query_as(
            "SELECT i.request,a.result,w.execution_result FROM public.llm_inferences i
             JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
             JOIN public.work w ON w.id=$2 WHERE i.id=$1 AND i.authority->'source_id'=to_jsonb(w.id)"
        ).bind(run).bind(work).fetch_one(&pool).await.unwrap();
        assert!(input["run_file"].is_string() && receipt["run_file"].is_string());
        for value in [
            &input,
            &receipt,
            &projection,
            &records[1].data["native_external"],
        ] {
            for key in ["prompt", "system", "system_prompt", "messages"] {
                assert!(value.get(key).is_none());
            }
        }
        assert!(!format!("{records:?}{full}").contains("synthetic-external-secret"));
        if revoked {
            assert!(!format!("{records:?}{full}").contains(ANSWER_BODY));
            assert!(!snapshot.to_string().contains(ANSWER_BODY));
            let failed = &full["execution_result"];
            assert_eq!(failed["metadata"]["error_code"], "forbidden");
            assert_eq!(failed["usage"]["input_tokens"], 7);
            assert_eq!(failed["usage"]["output_tokens"], 9);
            assert_eq!(failed["messages"], json!([]));
            assert_eq!(failed["prompt"], "");
            assert_eq!(failed["system_prompt"], "");
        } else {
            assert_eq!(snapshot["latest"]["result"]["parts"][0]["text"], ANSWER);
            assert_eq!(projection["native_result"]["inference"], json!(run));
            assert_eq!(full["execution_result"]["result"], ANSWER);
            assert_eq!(full["execution_result"]["usage"]["input_tokens"], 7);
            let result = &full["execution_result"];
            assert_eq!(result["messages"][0]["tool_name"], "file_read");
            assert_eq!(result["messages"][1]["content"], ANSWER);
            assert_eq!(result["execution_time"], 1.25);
            assert_eq!(
                result["metadata"]["runtime_run_id"],
                records[1].data["agent_checkpoint"]["runtime_run_id"]
            );
            assert_ne!(result["metadata"]["producer"], "untrusted");
            assert!(result["metadata"].get("authorization").is_none());
            let metadata = &full["execution_result"]["metadata"];
            assert_eq!(metadata["sequence"], 1);
            assert_eq!(
                metadata["producer"],
                json!({
                    "level":"agent_call",
                    "call_id":records[1].data["agent_run"]["request_run_id"],
                    "attempt_id":records[1].id
                })
            );
            assert!(
                !metadata
                    .to_string()
                    .contains(&records[1].lease_token.to_string())
            );
        }
    }
    // A managed principal requires an isolated runtime grant. Repeated
    // launch must observe the original actor, even if delivery is delayed.
    sqlx::query("UPDATE public.harnesses SET enabled=true WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agent_harnesses SET provider_metadata='{\"galaris_extensions\":true,\"model_gateway\":\"galaris\",\"run_scoped_llm\":true}', revision=revision+1 WHERE agent_id=$1").bind(agent).execute(&pool).await.unwrap();
    let principal = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agent_mcp_tokens WHERE agent_id=$1 AND hidden",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let draft=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Synthetic managed","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    let launch = || client.post(format!("{base}/{work}/run")).bearer_auth(&auth);
    response(launch(), StatusCode::OK).await;
    let credential = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    response(launch(), StatusCode::OK).await;
    use crate::app::services::runtime_grants;
    let catalogues = |surface: &str| {
        client
            .get(format!(
                "{}/{surface}/models",
                base.strip_suffix("/work").unwrap()
            ))
            .bearer_auth(&system_token)
    };
    for surface in [
        "profile",
        "llm/openai",
        "profile/openai",
        "llm/anthropic/v1",
        "profile/anthropic/v1",
    ] {
        let response = catalogues(surface)
            .header("x-galaris-run-context", &credential)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{surface}");
        let data: Value = response.json().await.unwrap();
        assert!(data["data"].is_array());
        assert!(!data.to_string().contains(&credential));
        assert_eq!(
            catalogues(surface)
                .header("x-galaris-run-context", "not-the-run")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        catalogues("llm/openai").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        runtime_grants::resolve(&mut tx, &encryption, &credential, agent, principal)
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("UPDATE public.work SET objective='changed' WHERE id=$1")
        .bind(work)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        runtime_grants::resolve(&mut tx, &encryption, &credential, agent, principal)
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();
    // Lose the first observer while a GET is waiting. A second worker may
    // poll the existing actor but must never create another remote run.
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let previous = attempts(&pool, work).await;
    assert_eq!(previous[1].data["agent_checkpoint"]["status"], "running");
    assert!(!format!("{previous:?}").contains(&credential));
    let run: Uuid =
        serde_json::from_value(previous[1].data["agent_run"]["request_run_id"].clone()).unwrap();
    // Eight paid calls (one withheld after revocation) outrank remote usage, even
    // when the observer changes between execution and delivery.
    gateway::exercise(
        &pool,
        &base,
        &system_token,
        &credential,
        work,
        run,
        owner,
        agent,
        principal,
        encryption.clone(),
    )
    .await;
    sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
    )
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .expect("managed actor was not observed again")
        .unwrap()
        .forget();
    let current = attempts(&pool, work).await;
    assert_eq!(previous[1].id, current[1].id);
    assert_ne!(previous[1].lease_token, current[1].lease_token);
    provider.release.add_permits(2);
    let full = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let full = response(
                client.get(format!("{base}/{work}/full")).bearer_auth(&auth),
                StatusCode::OK,
            )
            .await;
            if full["status"] != "EXEC" {
                break full;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(full["status"], "SUCCESS");
    assert_eq!(full["execution_result"]["usage"]["input_tokens"], 24);
    assert_eq!(full["execution_result"]["usage"]["requests"], 8);
    assert_eq!(
        full["execution_result"]["metadata"]["usage_source"],
        "galaris_llm_calls"
    );
    assert_eq!(full["execution_result"]["metadata"]["inference_cost"], 2.0);
    assert_eq!(full["execution_result"]["cost"], 2.0);
    let expired = client
        .post(format!("{}/llm/openai/chat/completions",base.strip_suffix("/work").unwrap()))
        .bearer_auth(&system_token)
        .header("x-galaris-run-context",&credential)
        .json(&json!({"model":"synthetic-external","messages":[{"role":"user","content":"after settlement"}]}))
        .send().await.unwrap();
    assert_eq!(expired.status(), StatusCode::FORBIDDEN);
    assert_eq!(physical_calls(&pool, work).await, 8);
    let completed = attempts(&pool, work).await;
    assert_eq!(completed[1].data["agent_checkpoint"]["status"], "completed");
    assert!(
        completed[1].data["agent_checkpoint"]["data"]
            .get("run_context")
            .is_none()
    );
    assert!(!format!("{full}{:?}", attempts(&pool, work).await).contains(&credential));
    assert_eq!(
        catalogues("llm/openai")
            .header("x-galaris-run-context", &credential)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        runtime_grants::resolve(&mut tx, &encryption, &credential, agent, principal)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.runtime_run_grants WHERE agent_id=$1 AND NOT active AND context_key=$2"
        )
        .bind(agent).bind(format!("work:{work}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        1
    );
    assert!(secret_rx.try_recv().is_err());
    tx.rollback().await.unwrap();
    // The superseded observer can disconnect before the two GETs are released.
    // Its unused permit must not finish the next, unrelated run while its
    // live authorization is being checked under a concurrent heartbeat.
    let surplus = provider.release.forget_permits(2);
    if surplus > 0 {
        eprintln!("Discarded {surplus} unused observer permit after lease replacement");
    }
    // With delegated model selection, both HTTP calls and resumed actors
    // must use the profile's standard model, never the runtime alias.
    let profile:i32=sqlx::query_scalar("INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
        SELECT $1,'Synthetic runtime',now(),now(),id FROM llms WHERE code='synthetic-external' RETURNING id")
        .bind(format!("remote-{agent}")).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE agents SET profile_id=$1 WHERE id=$2")
        .bind(profile)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_harnesses SET runtime_model='unused-alias',provider_metadata=provider_metadata||'{\"model_passthrough\":true}',revision=revision+1 WHERE agent_id=$1")
        .bind(agent).execute(&pool).await.unwrap();
    // An immediate decision does not authorize dispatch by the original
    // observer. The server parks, re-admits and resumes the same actor.
    let draft=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Synthetic permission","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let waiting: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    response(
        client
            .post(format!("{base}/{waiting}/run"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let grant = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let control = base.replace("/work", "/services/runtime-authorizations");
    // A concurrent heartbeat can briefly own the same row. The subsequent
    // request must still revalidate the profile under its own row locks.
    let mut heartbeat = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR NO KEY UPDATE")
        .bind(waiting)
        .fetch_one(&mut *heartbeat)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let start = std::time::Instant::now();
    let ((binding, checked), released) = tokio::join!(
        async {
            let result = runtime_grants::runtime_gateway(
                &mut tx,
                &encryption,
                &grant,
                agent,
                principal,
                false,
            )
            .await;
            (result, start.elapsed())
        },
        async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            heartbeat.commit().await.unwrap();
            start.elapsed()
        }
    );
    let Some(binding) = binding.unwrap() else {
        let current: Option<(String, bool, bool, bool, bool, bool)> = sqlx::query_as(
            "SELECT w.status::text,w.cancel_requested,w.paused,
                    coalesce(w.lease_expires_at>clock_timestamp(),false),
                    EXISTS(SELECT 1 FROM public.work_attempts a WHERE a.work_id=w.id
                      AND a.lease_token=w.lease_token AND a.status='CLAIMED'
                      AND a.finished_at IS NULL AND a.data ? 'external_sent'),
                    EXISTS(SELECT 1 FROM public.runtime_run_grants g WHERE g.context_key='work:'||w.id::text
                      AND g.active AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp()))
               FROM public.work w WHERE w.id=$1"
        ).bind(waiting).fetch_optional(&mut *tx).await.unwrap();
        let revalidated =
            runtime_grants::runtime_gateway(&mut tx, &encryption, &grant, agent, principal, false)
                .await
                .unwrap()
                .is_some();
        panic!(
            "a short lease renewal must not deny a live grant. Check took {checked:?}, release took {released:?}, (status,cancel,paused,lease,attempt,grant)={current:?}, authorized on fresh read={revalidated}"
        );
    };
    assert_eq!(binding.model, "synthetic-external");
    sqlx::query("UPDATE llm_profiles SET text_standard_llm_id=NULL WHERE id=$1")
        .bind(profile)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(!binding.valid(&mut tx, &encryption).await.unwrap());
    tx.rollback().await.unwrap();
    let approvals = base.replace("/work", "/services/action-authorizations");
    let check = |path: &str| {
        client
            .get(format!("{control}/{path}"))
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &grant)
    };
    assert_eq!(
        response(check("context"), StatusCode::OK).await["active"],
        true
    );
    assert_eq!(
        client
            .get(format!("{control}/context"))
            .bearer_auth(&system_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let args = json!({"name":"file_store","session":"demo","callback_key":"save","arguments":{"value":"synthetic-private-value"}});
    let submit = |data: &Value| {
        client
            .post(&control)
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &grant)
            .json(data)
    };
    let mut echoed = args.clone();
    echoed["arguments"][&grant] = json!(true);
    assert_eq!(
        submit(&echoed).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let pending = response(submit(&args), StatusCode::OK).await;
    assert_eq!(pending["status"], "pending");
    let ticket = pending["request_id"].as_str().unwrap();
    assert_eq!(response(submit(&args), StatusCode::OK).await, pending);
    let mut altered = args.clone();
    altered["arguments"]["value"] = json!("changed");
    assert_eq!(
        submit(&altered).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let view = response(
        client
            .get(format!("{approvals}/{ticket}"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    assert_eq!(view["source"], "runtime");
    assert!(view["can_answer"] == true && !view.to_string().contains("synthetic-private-value"));
    assert_eq!(view["can_remember"], true);
    response(
        client
            .post(format!("{approvals}/{ticket}/answer"))
            .bearer_auth(&auth)
            .json(&json!({"approved":true,"remember":true})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        response(check(ticket), StatusCode::OK).await["status"],
        "pending"
    );
    *parked.lock().unwrap() = Some(ticket.parse().unwrap());
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(10), provider.started.acquire())
        .await
        .expect("runtime not resumed")
        .unwrap()
        .forget();
    let records = attempts(&pool, waiting).await;
    assert_eq!(records.len(), 3);
    assert_eq!(records[1].status, "WAITING_APPROVAL");
    assert_eq!(
        records[2].data["agent_run"]["request_run_id"],
        records[1].data["agent_run"]["request_run_id"]
    );
    assert_eq!(
        response(check(ticket), StatusCode::OK).await["status"],
        "approved"
    );
    // Another capability parks the same actor before the first approval
    // has been claimed. No effect is allowed until admission resumes.
    let second = json!({"name":"file_write","session":"demo","callback_key":"write","arguments":{"value":"second"}});
    let next = response(submit(&second), StatusCode::OK).await;
    assert_eq!(next["status"], "pending");
    let other = next["request_id"].as_str().unwrap();
    *parked.lock().unwrap() = Some(other.parse().unwrap());
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while attempts(&pool, waiting).await[2].status != "WAITING_APPROVAL" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        response(submit(&args), StatusCode::OK).await["status"],
        "pending"
    );
    response(
        client
            .post(format!("{approvals}/{other}/answer"))
            .bearer_auth(&auth)
            .json(&json!({"approved":false,"remember":false})),
        StatusCode::OK,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert_eq!(
        response(check(other), StatusCode::OK).await["status"],
        "denied"
    );
    assert_eq!(
        response(submit(&args), StatusCode::OK).await["claimed"],
        true
    );
    assert_eq!(
        response(submit(&args), StatusCode::OK).await["claimed"],
        false
    );
    for outcome in ["completed", "failed"] {
        response(
            client
                .post(format!("{control}/receipt"))
                .bearer_auth(&system_token)
                .header("X-Galaris-Run-Context", &grant)
                .json(&json!({"request_id":ticket,"outcome":outcome,"receipt":{"ok":true}})),
            StatusCode::OK,
        )
        .await;
    }
    assert_eq!(
        response(check(ticket), StatusCode::OK).await["status"],
        "completed"
    );
    // Reuse is scoped to the named capability. A second operation still
    // requires an individual claim, and the manager can revoke it.
    let mut again = args.clone();
    again["callback_key"] = json!("second-save");
    let claimed = response(submit(&again), StatusCode::OK).await;
    assert_eq!(claimed["claimed"], true);
    assert_eq!(
        response(submit(&again), StatusCode::OK).await["claimed"],
        false
    );
    response(
        client
            .post(format!("{control}/receipt"))
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &grant)
            .json(&json!({"request_id":claimed["request_id"],"outcome":"completed"})),
        StatusCode::OK,
    )
    .await;
    let permissions = format!("{approvals}/runtime-permissions");
    let policies = format!("{approvals}/runtime-policies");
    let list = response(
        client
            .get(format!("{permissions}?agent_id={agent}"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["active"], true);
    let get_policy = || {
        client
            .get(format!("{policies}?agent_id={agent}"))
            .bearer_auth(&auth)
    };
    assert_eq!(
        response(get_policy(), StatusCode::OK).await[0]["allowed"],
        true
    );
    let set = |name: &str| {
        client.put(&policies).bearer_auth(&auth).json(&json!({
        "agent_id":agent,"runtime":"openai_messages","capability_name":name,"allowed":false}))
    };
    assert_eq!(
        set("never_observed").send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    response(set("file_store"), StatusCode::OK).await;
    again["callback_key"] = json!("third-save");
    assert_eq!(
        submit(&again).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let denied = response(get_policy(), StatusCode::OK).await;
    assert_eq!(denied[0]["allowed"], false);
    let policy_id = denied[0]["id"].as_str().unwrap();
    response(
        client
            .delete(format!("{permissions}/{policy_id}"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        response(get_policy(), StatusCode::OK).await[0]["remembered"],
        false
    );
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while attempts(&pool, waiting).await[3].status == "CLAIMED" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(attempts(&pool, waiting).await[3].status, "SUCCESS");
    let run =
        serde_json::from_value(records[1].data["agent_run"]["request_run_id"].clone()).unwrap();
    let final_view = Box::pin(approval_checks::snapshot(&execution, run)).await;
    assert_eq!(final_view["status"]["state"], "completed");
    assert_eq!(
        check("context").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // A drained actor can request a wait, but only a real child and
    // Work's durable consolidation can authorize the next synthesis.
    let parent=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Synthetic parent","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let parent: Uuid = serde_json::from_value(parent["id"].clone()).unwrap();
    response(
        client
            .post(format!("{base}/{parent}/run"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let initial_grant = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let peer_provider = Arc::new(Provider {
        started: Semaphore::new(0),
        release: Semaphore::new(1),
        models: Mutex::new(Vec::new()),
        refuse: AtomicBool::new(false),
        invalid_arguments: AtomicBool::new(false),
    });
    let peer_app = Router::new()
        .route("/v1/chat/completions", post(super::model))
        .with_state(peer_provider.clone());
    let peer_server = tokio::spawn(async move { axum::serve(listener, peer_app).await.unwrap() });
    let provider_id = seed_provider(&pool, owner, &peer_url, &format!("Peer {parent}")).await;
    let model_id = seed_model(&pool, provider_id, &agent.to_string(), STANDARD).await;
    let peer_profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
        VALUES($1,'Synthetic peer',now(),now(),$2) RETURNING id",
    )
    .bind(format!("peer-{agent}"))
    .bind(model_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (peer_owner, _) = user(&pool, &format!("peer-manager-{agent}"), "fr").await;
    let peer: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
        VALUES($1,$2,$3,'Synthetic','Peer','internal',$4) RETURNING id",
    )
    .bind(format!("peer-{agent}"))
    .bind(peer_owner)
    .bind(title)
    .bind(peer_profile)
    .fetch_one(&pool)
    .await
    .unwrap();
    crate::app::skill::disable_shared_for_test(&pool, peer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='work'")
        .bind(agent).execute(&pool).await.unwrap();
    let op = Uuid::new_v4();
    use crate::app::mcp::test_response as mcp_response;
    let delegate = |target: i32, label: &str| {
        client.post(format!("{}/mcp/{code}",base.strip_suffix("/work").unwrap()))
        .bearer_auth(&system_token).header("X-Galaris-Run-Context",&initial_grant)
        .header("Accept","application/json, text/event-stream").header("MCP-Protocol-Version","2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"work_run",
           "_meta":{"galaris.execution/v1":{"operation_id":op}},
           "arguments":{"label":label,"agent_id":target,"objective":"<p>Answer the synthetic explicit work.</p>"}}}))
    };
    let refused = mcp_response(delegate(peer, "Synthetic child"), StatusCode::OK).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Synthetic peers {agent}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$3),($2,$3)")
        .bind(agent)
        .bind(peer)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    // Delegation grants no access to the peer manager's private provider.
    set_provider_owner(&pool, provider_id, peer_owner).await;
    let private = mcp_response(delegate(peer, "Synthetic child"), StatusCode::OK).await;
    assert_eq!(private["result"]["isError"], true, "{private}");
    set_provider_owner(&pool, provider_id, owner).await;
    let result = mcp_response(delegate(peer, "Synthetic child"), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(
        mcp_response(delegate(peer, "Synthetic child"), StatusCode::OK).await,
        result
    );
    assert_eq!(
        mcp_response(delegate(peer, "Different"), StatusCode::OK).await["result"]["isError"],
        true
    );
    let child: Uuid = result["result"]["structuredContent"]["result"]
        .as_str()
        .unwrap()
        .strip_prefix("galaris://work/")
        .unwrap()
        .parse()
        .unwrap();
    let children: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM work WHERE parent_id=$1")
        .bind(parent)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(children, [child]);
    let lineage: (i32, i32, i32, Uuid) = sqlx::query_as(
        "SELECT requester_user_id,requester_agent_id,agent_id,source_work_id FROM work WHERE id=$1",
    )
    .bind(child)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(lineage, (owner, agent, peer, parent));
    let progress_call = Uuid::new_v4();
    let progress = |label: &str| {
        client.post(format!("{}/mcp/{code}",base.strip_suffix("/work").unwrap()))
        .bearer_auth(&system_token).header("X-Galaris-Run-Context",&initial_grant)
        .header("Accept","application/json, text/event-stream").header("MCP-Protocol-Version","2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"work_update",
           "_meta":{"galaris.execution/v1":{"operation_id":progress_call}},
           "arguments":{"plan":{"key":"checks","label":label,"state":"doing"}}}}))
    };
    let receipt = mcp_response(progress("Review delegated output"), StatusCode::OK).await;
    assert_eq!(
        receipt["result"]["structuredContent"]["work_plan_revision"], 1,
        "{receipt}"
    );
    assert_eq!(
        mcp_response(progress("Review delegated output"), StatusCode::OK).await,
        receipt
    );
    assert_eq!(
        mcp_response(progress("Changed operation"), StatusCode::OK).await["result"]["isError"],
        true
    );
    let inspect = |id: Uuid| {
        client.post(format!("{}/mcp/{code}",base.strip_suffix("/work").unwrap()))
        .bearer_auth(&system_token).header("X-Galaris-Run-Context",&initial_grant)
        .header("Accept","application/json, text/event-stream").header("MCP-Protocol-Version","2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"work_get","arguments":{"work_id":format!("galaris://work/{id}")}}}))
    };
    for target in [parent, child] {
        let reply = mcp_response(inspect(target), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let record = &reply["result"]["structuredContent"];
        assert_eq!(record["id"], json!(target));
        if target == parent {
            assert_eq!(record["work_plan_revision"], 1);
            assert_eq!(record["operational_state"], "WAITING");
            assert_eq!(record["amendment_application"], "after_children");
            assert_eq!(
                record["waits"],
                json!([{
                    "kind":"DELEGATED_WORK","status":"PENDING","coordination_work_id":child,
                    "target_agent_id":peer,"response_work_id":null,
                    "question":"Answer the synthetic explicit work."
                }])
            );
        }
        assert_eq!(record["resource_uri"], format!("galaris://work/{target}"));
    }
    let target = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id,requester_user_id,status,lease_owner,data,paused)
        VALUES($1,'Synthetic personal target',false,0,$2,$3,'CREATE',$4,'{}',false)")
        .bind(target).bind(agent).bind(owner).bind(crate::app::work::native_text::WORKER).execute(&pool).await.unwrap();
    let command = |name: &str, id: Uuid, op: Uuid| {
        client
            .post(format!(
                "{}/mcp/{code}",
                base.strip_suffix("/work").unwrap()
            ))
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &initial_grant)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(
                &json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":name,
           "_meta":{"galaris.execution/v1":{"operation_id":op}},
           "arguments":{"work_id":format!("galaris://work/{id}")}}}),
            )
    };
    for denied in [parent, child] {
        assert_eq!(
            mcp_response(
                command("work_cancel", denied, Uuid::new_v4()),
                StatusCode::OK
            )
            .await["result"]["isError"],
            true
        );
    }
    let stop = Uuid::new_v4();
    for (name, expected) in [
        ("work_pause", "paused"),
        ("work_resume", "resumed"),
        ("work_cancel", "stopped"),
    ] {
        let op = if name == "work_cancel" {
            stop
        } else {
            Uuid::new_v4()
        };
        let reply = mcp_response(command(name, target, op), StatusCode::OK).await;
        let payload = &reply["result"]["structuredContent"];
        assert_eq!(payload["id"], json!(target), "{reply}");
        if expected == "stopped" {
            assert_eq!(payload["stopped"], true);
        } else {
            assert_eq!(payload["action"], expected);
        }
        assert_eq!(
            mcp_response(command(name, target, op), StatusCode::OK).await,
            reply
        );
    }
    assert_eq!(
        mcp_response(command("work_pause", target, stop), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(peer)
        .execute(&pool)
        .await
        .unwrap();
    let hidden = mcp_response(inspect(child), StatusCode::OK).await;
    assert_eq!(hidden["result"]["isError"], true, "{hidden}");
    assert!(!hidden.to_string().contains("Synthetic child"));
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(peer)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
       SELECT c.id,'work_get',false,'disabled' FROM public.connections c JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='work'")
       .bind(agent).execute(&pool).await.unwrap();
    assert_eq!(
        mcp_response(command("work_cancel", target, stop), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        mcp_response(inspect(parent), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connection_function_state f USING public.connections c WHERE c.agent_id=$1 AND c.id=f.connection_id AND f.function_name='work_get'").bind(agent).execute(&pool).await.unwrap();

    *child_wait.lock().unwrap() = Some(child);
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while attempts(&pool, parent).await[1].status != "WAITING_CHILDREN" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(secret_rx.try_recv().is_err());
    assert_eq!(
        client
            .get(format!("{control}/context"))
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &initial_grant)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    response(
        client
            .post(format!("{base}/{parent}/pause"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let finish = shutdown.child_token();
    let delegated_worker = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        finish.clone(),
    ));
    let revision = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (status, revision, error): (String, i32, Option<String>) =
                sqlx::query_as("SELECT status::text,revision,last_error FROM work WHERE id=$1")
                    .bind(child)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if status != "EXEC" {
                assert_eq!(status, "SUCCESS", "{error:?}");
                break revision;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    finish.cancel();
    delegated_worker.await.unwrap();
    peer_server.abort();
    assert_eq!(peer_provider.models.lock().unwrap().len(), 1);
    crate::app::work::collaboration::apply_terminal(&pool, child, revision)
        .await
        .unwrap();
    let held = response(
        client
            .get(format!("{base}/{parent}/full"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    assert_eq!(held["data"]["pause_reasons"], json!(["child", "user"]));
    assert!(secret_rx.try_recv().is_err());
    let released = response(
        client
            .post(format!("{base}/{parent}/resume"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    assert!(
        !released["data"]["pause_reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.contains(&json!("user")))
    );
    let next = tokio::time::timeout(Duration::from_secs(15), secret_rx.recv())
        .await
        .expect("Work never consolidated the child")
        .unwrap();
    assert_ne!(initial_grant, next);
    assert!(synthesis.load(std::sync::atomic::Ordering::Acquire));
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    // The restarted actor's grant cannot disclose a contribution after
    // the peer has left the team, even when the child already finished.
    let mut tx = pool.begin().await.unwrap();
    assert!(
        runtime_grants::runtime_gateway(&mut tx, &encryption, &next, agent, principal, false)
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("DELETE FROM agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        runtime_grants::runtime_gateway(&mut tx, &encryption, &next, agent, principal, false)
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while attempts(&pool, parent).await[2].status == "CLAIMED" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let history = attempts(&pool, parent).await;
    assert_eq!(history[2].status, "SUCCESS");
    assert_ne!(
        history[2].data["agent_run"]["request_run_id"],
        history[1].data["agent_run"]["request_run_id"]
    );
    // Forced termination after parking must retire the grant without a
    // live lease. No subsequent human response may resume the actor.
    let draft=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Park and stop","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let paused: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    response(
        client
            .post(format!("{base}/{paused}/run"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let paused_secret = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let action = response(
        client
            .post(&control)
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &paused_secret)
            .json(&args),
        StatusCode::OK,
    )
    .await;
    let ticket: Uuid = serde_json::from_value(action["request_id"].clone()).unwrap();
    *parked.lock().unwrap() = Some(ticket);
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(8), async {
        while attempts(&pool, paused).await[1].status != "WAITING_APPROVAL" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let before = response(
        client
            .get(format!("{base}/{paused}/full"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    response(
        client
            .post(format!("{base}/{paused}/force-terminate"))
            .bearer_auth(&auth)
            .json(&json!({"expected_revision":before["revision"]})),
        StatusCode::OK,
    )
    .await;
    let history = attempts(&pool, paused).await;
    assert_eq!(history.len(), 2);
    assert!(
        history[1].data["agent_checkpoint"]["data"]
            .get("run_context")
            .is_none()
    );
    assert_eq!(
        client
            .get(format!("{control}/{ticket}"))
            .bearer_auth(&system_token)
            .header("X-Galaris-Run-Context", &paused_secret)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM public.service_action_authorizations WHERE id=$1"
        )
        .bind(ticket)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "invalidated"
    );
    *parked.lock().unwrap() = None;
    // A user retry is a fresh operation. It can only follow a confirmed
    // remote stop. Duplicate requests using the old revision cannot race it.
    provider.release.forget_permits(2);
    provider
        .invalid_arguments
        .store(true, std::sync::atomic::Ordering::Release);
    let draft=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Synthetic retry","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let failed: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    response(
        client
            .post(format!("{base}/{failed}/run"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let original = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    provider.release.add_permits(1);
    let stopped = tokio::time::timeout(Duration::from_secs(8), cancelled_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let previous = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let records = attempts(&pool, failed).await;
            if records[1].data["external_stopped"] == true {
                break records;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        previous[1].data["agent_checkpoint"]["runtime_run_id"],
        stopped
    );
    provider
        .refuse
        .store(false, std::sync::atomic::Ordering::Release);
    let current = response(
        client
            .get(format!("{base}/{failed}/full"))
            .bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let failed_run =
        serde_json::from_value(previous[1].data["agent_run"]["request_run_id"].clone()).unwrap();
    let failure = Box::pin(approval_checks::snapshot(&execution, failed_run)).await;
    assert_eq!(failure["status"]["state"], "failed");
    assert_eq!(failure["latest"]["result"]["problem"]["code"], "protocol");
    assert!(failure["latest"]["result"].get("parts").is_none());
    assert_eq!(current["execution_result"]["failure"]["retry"], "reconcile");
    assert_eq!(
        current["execution_result"]["metadata"]["error_code"],
        "protocol"
    );
    let retry = || {
        client
            .post(format!("{base}/{failed}/retry"))
            .bearer_auth(&auth)
            .json(&json!({"expected_revision":current["revision"]}))
    };
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE public.work_attempts SET data=data-'external_stopped' WHERE id=$1")
            .bind(previous[1].id)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(matches!(
            native_text::retry_external(
                &mut tx,
                &crate::app::llm::store::InferenceStore::new(pool.clone()),
                crate::app::work::native_read::Scope {
                    user: owner,
                    global: false
                },
                Some(role),
                failed,
                current["revision"].as_i64().unwrap() as i32,
                Some(&encryption)
            )
            .await,
            Err(crate::app::work::native_text::LaunchError::Conflict)
        ));
        tx.rollback().await.unwrap();
    }
    response(retry(), StatusCode::OK).await;
    assert_eq!(retry().send().await.unwrap().status(), StatusCode::CONFLICT);
    let replacement = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(replacement != original);
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    provider.release.add_permits(1);
    let records = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let records = attempts(&pool, failed).await;
            if records[2].status != "CLAIMED" {
                break records;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[1].status, "ERROR");
    assert_eq!(records[2].status, "SUCCESS");
    // The endpoint, role and original prompts survive retry. The new
    // inference deliberately has a different Work attempt and lease.
    let mut inputs = Vec::new();
    for row in &records[1..] {
        let marker = &row.data["native_external"];
        assert_eq!(marker["attempt_id"], json!(row.id));
        assert_eq!(marker["lease_token"], json!(row.lease_token));
        let run: Uuid =
            serde_json::from_value(row.data["agent_run"]["request_run_id"].clone()).unwrap();
        let input: Value =
            sqlx::query_scalar("SELECT request FROM public.llm_inferences WHERE id=$1")
                .bind(run)
                .fetch_one(&pool)
                .await
                .unwrap();
        let frozen = crate::app::llm::store::hydrate_input(run, input)
            .await
            .unwrap();
        assert_eq!(&frozen["managed_work"], marker);
        inputs.push(json!([
            marker["context"],
            marker["target"],
            frozen["prompt"],
            frozen["system_prompt"],
            frozen["contributions"]
        ]));
    }
    assert_eq!(inputs[0], inputs[1]);
    assert_ne!(
        records[2].data["agent_run"]["request_run_id"],
        records[1].data["agent_run"]["request_run_id"]
    );
    // Stop while the remote actor is in flight. Its authority must be
    // revoked before the server requests cancellation on the original URL.
    provider.release.forget_permits(2);
    let draft=response(client.post(&base).bearer_auth(&auth)
        .header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .json(&json!({"label":"Synthetic cancellation","objective":"<p>Answer a synthetic question.</p>","agent_id":agent})), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    response(
        client.post(format!("{base}/{work}/run")).bearer_auth(&auth),
        StatusCode::OK,
    )
    .await;
    let secret = tokio::time::timeout(Duration::from_secs(8), secret_rx.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    initial.cancel();
    for worker in workers {
        worker.await.unwrap();
    }
    let interrupted = attempts(&pool, work).await;
    assert_eq!(
        interrupted[1].data["agent_checkpoint"]["status"],
        "interrupted"
    );
    assert!(cancelled_rx.try_recv().is_err());
    let workers = [tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ))];
    tokio::time::timeout(Duration::from_secs(8), provider.started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let resumed = attempts(&pool, work).await;
    assert_eq!(resumed[1].id, interrupted[1].id);
    assert_ne!(resumed[1].lease_token, interrupted[1].lease_token);
    let run =
        serde_json::from_value(resumed[1].data["agent_run"]["request_run_id"].clone()).unwrap();
    let active = Box::pin(approval_checks::snapshot(&execution, run)).await;
    assert_eq!(active["status"]["state"], "running");
    assert_eq!(active["status"]["actions"], json!(["stop"]));
    let stale = crate::app::agent::execution::wire::Command::try_from(json!({
        "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":active["revision"].as_i64().unwrap() - 1,"action":"stop"
    }))
    .unwrap();
    assert_eq!(
        Box::pin(crate::app::agent::execution::command(&execution, stale))
            .await
            .unwrap_err()["problem"]["code"],
        "stale_revision"
    );
    assert!(secret_rx.try_recv().is_err());
    response(
        client
            .post(format!("{base}/{work}/force-terminate"))
            .bearer_auth(&auth)
            .json(&json!({"expected_revision":1})),
        StatusCode::OK,
    )
    .await;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.runtime_run_grants WHERE agent_id=$1 AND active)"
        )
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let cancelled = tokio::time::timeout(Duration::from_secs(8), cancelled_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let records = attempts(&pool, work).await;
    assert_eq!(records[1].data["agent_checkpoint"]["status"], "cancelled");
    let stopped = Box::pin(approval_checks::snapshot(&execution, run)).await;
    assert_eq!(stopped["status"]["state"], "cancelled");
    assert_eq!(
        records[1].data["agent_checkpoint"]["runtime_run_id"],
        cancelled
    );
    assert!(!format!("{records:?}").contains(&secret));
    assert!(
        records[1].data["agent_checkpoint"]["data"]
            .get("run_context")
            .is_none()
    );
    provider.release.add_permits(1);
    shutdown.cancel();
    for worker in workers {
        worker.await.unwrap();
    }
    assert_eq!(*provider.models.lock().unwrap(), ["synthetic-external"; 3]);
    server.abort();
    upstream.abort();
}
