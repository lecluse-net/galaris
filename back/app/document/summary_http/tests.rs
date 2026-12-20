use std::time::Duration;

use axum::response::IntoResponse;
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::websocket;

type Pending = (Value, oneshot::Sender<String>);

async fn provider(State(pending): State<mpsc::UnboundedSender<Pending>>, Json(body): Json<Value>) -> impl IntoResponse {
    let (respond, receive) = oneshot::channel();
    pending.send((body, respond)).unwrap();
    let output = receive.await.unwrap();
    let first = json!({
        "id":"summary_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"fixture-document-summary", "choices":[{"index":0,"delta":{
            "role":"assistant", "tool_calls":[{"index":0,"id":"summary_0","type":"function",
                "function":{"name":"final_result","arguments":json!({"description":output}).to_string()}}]
        },"finish_reason":null}]
    });
    let end = json!({
        "id":"summary_fixture", "object":"chat.completion.chunk", "created":1,
        "model":"fixture-document-summary", "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}
    });
    ([("content-type","text/event-stream")], format!("data: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n"))
}

async fn test_editor(pool: &PgPool, suffix: &str) -> (i32, String) {
    let user: i32 = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id")
        .bind(format!("document-summary-editor-{suffix}@example.invalid")).fetch_one(pool).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("document-summary-editor-{suffix}")).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('DOCUMENT_ACCESS','DOCUMENT_EDIT')")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user).bind(role).execute(pool).await.unwrap();
    let token = format!("ut_synthetic_document_editor_{suffix}");
    sqlx::query("INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic summary HTTP','synthetic',$2,true)")
        .bind(user).bind(hex::encode(Sha256::digest(token.as_bytes()))).execute(pool).await.unwrap();
    (user, token)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_summary_http_preserves_source_and_rejects_late_changes() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await.unwrap(), "rust_test");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let suffix = Uuid::new_v4().simple().to_string();
    let (author, _) = test_editor(&pool, &format!("author-{suffix}")).await;
    let (editor, token) = test_editor(&pool, &suffix).await;
    let llm_provider: i32 = sqlx::query_scalar("INSERT INTO public.llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id")
        .bind(format!("Document summary HTTP {suffix}")).bind(format!("{origin}/v1")).fetch_one(&pool).await.unwrap();
    let model: i32 = sqlx::query_scalar("INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'fixture-document-summary','Synthetic summary',1,2) RETURNING id")
        .bind(llm_provider).bind(format!("summary-http-{suffix}")).fetch_one(&pool).await.unwrap();
    let profile: i32 = sqlx::query_scalar("INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_ultra_low_llm_id)
        VALUES($1,'Synthetic summary HTTP',now(),now(),$2) RETURNING id")
        .bind(format!("summary-http-{suffix}")).bind(model).fetch_one(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'X') RETURNING id")
        .bind(format!("Synthetic summary HTTP {suffix}")).fetch_one(&pool).await.unwrap();
    let agent: i32 = sqlx::query_scalar("INSERT INTO public.agents(user_id,title_id,first_name,last_name,code,profile_id)
        VALUES($1,$2,'Synthetic','Summary',$3,$4) RETURNING id")
        .bind(author).bind(title).bind(format!("summary-http-{suffix}")).bind(profile).fetch_one(&pool).await.unwrap();
    let id = Uuid::new_v4();
    let share = Uuid::new_v4();
    let grant = Uuid::new_v4();
    let raw = "<p>Mesures &amp; échéances.</p><script>hiddenFragment()</script>";
    let digest = hex::encode(Sha256::digest(raw.as_bytes()));
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(share).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,resource_id,content,
        content_hash,media_type,size_bytes,summary_pending,keywords)
        VALUES($1,$2,'document','Synthetic inventory',$3,'native',$4,$5,$6,'text/html',$7,true,'[\"preserved\"]')")
        .bind(id).bind(share).bind(agent).bind(id.to_string()).bind(raw).bind(&digest).bind(raw.len() as i64)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,
        content_hash,content_type,media_type,title) VALUES($1,$2,1,'native',$3,$4,$5,'text','text/html','Synthetic inventory')")
        .bind(Uuid::new_v4()).bind(id).bind(id.to_string()).bind(raw).bind(&digest).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id,can_write) VALUES($1,$2,$3,true)")
        .bind(grant).bind(share).bind(editor).execute(&pool).await.unwrap();

    let state = AppState { pool: pool.clone(), encryption: None, secure_cookies: false, shutdown: CancellationToken::new() };
    let (send, mut pending) = mpsc::unbounded_channel();
    let app = Router::new().route("/v1/chat/completions", post(provider)).with_state(send)
        .merge(crate::app::document::routes().with_state(state.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker = tokio::spawn(crate::app::llm::worker::serve(pool.clone(), None, state.shutdown.clone()));
    let transport = crate::app::llm::rig::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let url = format!("{origin}/api/documents/{id}/summary");
    let regenerate = |version| client.post(format!("{url}/regenerate")).bearer_auth(&token)
        .timeout(Duration::from_secs(10))
        .header("content-type", "application/json")
        .body(json!({"expected_lock_version":version}).to_string());

    assert_eq!(regenerate(2).send().await.unwrap().status(), StatusCode::CONFLICT);
    assert!(pending.try_recv().is_err(), "stale requests must not spend an inference");
    let in_flight = tokio::spawn(regenerate(1).send());
    let (request, completion) = tokio::time::timeout(Duration::from_secs(8), pending.recv()).await.unwrap().unwrap();
    let prompt = request["messages"].to_string();
    assert!(prompt.contains("Mesures & échéances."));
    assert!(!prompt.contains("hiddenFragment"));
    completion.send("Synthèse <utile>.".into()).unwrap();
    let response = in_flight.await.unwrap().unwrap();
    let status = response.status();
    let response = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{response}");
    let result: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(result["revision"], 1);
    assert_eq!(result["lock_version"], 2);
    assert_eq!(result["keywords"], json!(["preserved"]));
    assert_eq!(result["payload"]["text"], "<p>Synthèse &lt;utile&gt;.</p>");
    let opened = client.get(&url).bearer_auth(&token).timeout(Duration::from_secs(10)).send().await.unwrap();
    assert_eq!(opened.status(), StatusCode::OK);
    let opened: Value = serde_json::from_str(&opened.text().await.unwrap()).unwrap();
    assert_eq!(opened, result);

    let in_flight = tokio::spawn(regenerate(2).send());
    let (_, completion) = tokio::time::timeout(Duration::from_secs(8), pending.recv()).await.unwrap().unwrap();
    sqlx::query("UPDATE public.documents SET summary_content='<p>Édition concurrente.</p>',lock_version=3 WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    completion.send("Résultat périmé.".into()).unwrap();
    assert_eq!(in_flight.await.unwrap().unwrap().status(), StatusCode::CONFLICT);

    let in_flight = tokio::spawn(regenerate(3).send());
    let (_, completion) = tokio::time::timeout(Duration::from_secs(8), pending.recv()).await.unwrap().unwrap();
    sqlx::query("UPDATE public.share_grants SET can_write=false WHERE id=$1").bind(grant).execute(&pool).await.unwrap();
    completion.send("Résultat sans accord actuel.".into()).unwrap();
    assert_eq!(in_flight.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(regenerate(3).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(pending.try_recv().is_err(), "read-only users must not reach the provider");

    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE id=$1").bind(grant).execute(&pool).await.unwrap();
    let in_flight = tokio::spawn(regenerate(3).send());
    let (_, completion) = tokio::time::timeout(Duration::from_secs(8), pending.recv()).await.unwrap().unwrap();
    completion.send("Password: SyntheticOnly".into()).unwrap();
    assert_eq!(in_flight.await.unwrap().unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    let (current, summary, revision, lock): (String, String, i32, i32) = sqlx::query_as(
        "SELECT content,summary_content,revision,lock_version FROM public.documents WHERE id=$1"
    ).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!((current.as_str(), summary.as_str(), revision, lock), (raw, "<p>Édition concurrente.</p>", 1, 3));
    let versions: Vec<String> = sqlx::query_scalar("SELECT content FROM public.document_revisions WHERE document_id=$1")
        .bind(id).fetch_all(&pool).await.unwrap();
    assert_eq!(versions, [raw]);
    state.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(10), worker).await.unwrap().unwrap();
    server.abort();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_summary_manual_coexistence() {
    use sqlx::postgres::PgListener;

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
    let id = Uuid::new_v4();
    let share = Uuid::new_v4();
    let (owner, token) = test_editor(&pool, &id.simple().to_string()).await;
    let (_, stranger) = test_editor(&pool, &share.simple().to_string()).await;
    let source = r#"{"z": 1, "a": 2}"#;
    let digest = hex::encode(Sha256::digest(source.as_bytes()));
    sqlx::query("WITH config AS (
         INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document') RETURNING id
       )
       INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,
         content,content_hash,media_type,size_bytes,document_format,search_text)
       SELECT $2,config.id,'document','Synthetic data',$3,'native',$4,$5,$6,'application/json',$7,'data','stale' FROM config")
        .bind(share).bind(id).bind(owner).bind(id.to_string()).bind(source).bind(&digest).bind(source.len() as i64)
        .execute(&pool).await.unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let router = crate::app::document::coexist_routes().with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/documents/{id}/summary",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let put = |bearer: &str, data: Value| {
        client
            .put(&url)
            .bearer_auth(bearer)
            .header("x-editorial-profile-version", "1")
            .json(&data)
            .send()
    };
    let meta = json!({"expected_lock_version":1,"keywords":[" Café ", "café"]});
    let incompatible = client.put(&url).bearer_auth(&token)
        .json(&json!({"payload":{"text":"<p>Old client</p>"}}))
        .send().await.unwrap();
    assert_eq!(incompatible.status(), StatusCode::CONFLICT);
    for (body, status) in [
        (json!({"expected_revision":2}), StatusCode::CONFLICT),
        (json!({"title":"Not a summary field"}), StatusCode::FORBIDDEN),
        (json!({"media_type":"application/json"}), StatusCode::CONFLICT),
        (json!({"content_type":"x".repeat(51)}), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        assert_eq!(put(&token, body).await.unwrap().status(), status);
    }
    assert_eq!(
        put(&stranger, meta.clone()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let response: Value = put(&token, meta)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["keywords"], json!(["Café"]));
    let search: String = sqlx::query_scalar("SELECT search_text FROM public.documents WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(search, source);
    let mut notifications = PgListener::connect_with(&pool).await.unwrap();
    notifications.listen(websocket::CHANNEL).await.unwrap();
    let edit = json!({"expected_lock_version":2, "payload":{"text":"<p>Synthèse.</p>"}});
    let (a, b) = tokio::join!(put(&token, edit.clone()), put(&token, edit));
    assert!(matches!(
        (a.unwrap().status(), b.unwrap().status()),
        (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
    ));
    let notice = tokio::time::timeout(Duration::from_secs(5), notifications.recv())
        .await
        .unwrap()
        .unwrap();
    let update: Value = serde_json::from_str(notice.payload()).unwrap();
    assert_eq!(update["name"], "document.update");
    assert_eq!(update["data"]["id"], json!(id));
    assert_eq!(update["data"]["lock_version"], 3);
    let reopened: Value = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reopened["payload"]["text"], "<p>Synthèse.</p>");
    assert_eq!(reopened["revision"], 1);
    let stored:(String,String,String,i64)=sqlx::query_as(
        "SELECT content,summary_source_text,search_text,(SELECT count(*) FROM public.memory_automation_jobs
         WHERE kind='document_projection' AND payload->>'identity'=$2) FROM public.documents WHERE id=$1"
    ).bind(id).bind(id.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        stored,
        (
            source.into(),
            r#"{"a":2,"z":1}"#.into(),
            format!("{source}\nSynthèse."),
            4
        )
    );
    let repeat = put(&token, json!({"expected_lock_version":3, "payload":{"text":"<p>Synthèse.</p>"}}))
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(repeat["lock_version"], 3);

    // A changed source may predate the current automatic refresh policy.
    // Metadata edits re-evaluate generated summaries without rewriting them.
    let revised = json!({"body":"a".repeat(4096)}).to_string();
    sqlx::query("UPDATE public.documents SET content=$2,content_hash=$3,size_bytes=octet_length($2::text),
        summary_generated=true,summary_pending=false WHERE id=$1")
        .bind(id).bind(&revised).bind(hex::encode(Sha256::digest(revised.as_bytes())))
        .execute(&pool).await.unwrap();
    let stale = put(&token, json!({"expected_lock_version":3,"keywords":["Reassessed"]}))
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(stale["summary_outdated"], true);
    assert_eq!(stale["payload"]["text"], "<p>Synthèse.</p>");
    let baseline: String = sqlx::query_scalar("SELECT summary_source_text FROM public.documents WHERE id=$1")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(baseline, r#"{"a":2,"z":1}"#);

    #[cfg(target_os = "linux")]
    unavailable_file_format(&pool, &client, &url, id, owner, &token, &stranger).await;
    let headers = HeaderMap::new();
    let authenticated = Actor::authenticate(&state, &headers, &token).await.unwrap();
    sqlx::query("UPDATE public.user_tokens SET enabled=false WHERE user_id=$1")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let denied = lock_summary_write(&state, &authenticated, &headers, id)
        .await
        .err()
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    server.abort();
}

#[cfg(target_os = "linux")]
async fn unavailable_file_format(
    pool: &PgPool,
    client: &reqwest::Client,
    url: &str,
    source: Uuid,
    owner: i32,
    token: &str,
    stranger: &str,
) {
    let id = Uuid::new_v4();
    let file = Uuid::new_v4();
    let url = url.replace(&source.to_string(), &id.to_string());
    // Only the metadata is available. The synthesis belongs to Document and
    // remains readable independently of the plugin and its binary source.
    let summary = "<p>Existing synthesis</p>";
    sqlx::query("WITH config AS (
         INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'document') RETURNING id
       ), binary_file AS (
         INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES($1,'synthetic.bin','application/octet-stream',1,$2,'disk',$3) RETURNING id
       )
       INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,
         storage_kind,file_id,content_hash,content_type,media_type,size_bytes,document_format,search_text,
         summary_content,summary_resource_id,summary_size_bytes,summary_content_hash)
       SELECT $4,config.id,'document','Synthetic file',$5,'native',binary_file.id::text,
         'file',binary_file.id,$2,'binary','application/octet-stream',1,'synthetic.disabled','Original index',
         $6,gen_random_uuid()::text,octet_length($6::text),$7 FROM config,binary_file")
        .bind(file).bind(hex::encode(Sha256::digest([0xff])))
        .bind(crate::core::storage::file_key(file)).bind(id).bind(owner).bind(summary)
        .bind(hex::encode(Sha256::digest(summary.as_bytes())))
        .execute(pool).await.unwrap();
    let put = |bearer: &str, body: Value| client.put(&url).bearer_auth(bearer)
        .header("x-editorial-profile-version", "1").json(&body).send();
    let edit = json!({"expected_lock_version":1,"payload":{"text":"<p>Replacement</p>"}});
    assert_eq!(put(stranger, edit.clone()).await.unwrap().status(), StatusCode::FORBIDDEN);
    for body in [edit, json!({"keywords":["Replacement"]})] {
        let response = put(token, body).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.json::<Value>().await.unwrap()["detail"],
            "Document format unavailable: synthetic.disabled");
    }
    let reopened = client.get(&url).bearer_auth(token).send().await.unwrap()
        .error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(reopened["lock_version"], 1);
    assert_eq!(reopened["payload"]["text"], summary);
    assert_eq!(reopened["keywords"], json!([]));
    let persisted: (String, i64) = sqlx::query_as(
        "SELECT search_text, (SELECT count(*) FROM public.memory_automation_jobs
         WHERE kind='document_projection' AND payload->>'identity'=$2) FROM public.documents WHERE id=$1"
    ).bind(id).bind(id.to_string()).fetch_one(pool).await.unwrap();
    assert_eq!(persisted, ("Original index".into(), 0));
}
