use std::{sync::Arc, time::Duration};

use axum::http::{HeaderValue, header};
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::Client;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::core::{crypto::Encryption, params};

use super::*;

mod analysis;
mod control;
mod lab;
mod realtime;
use crate::app::process::scheduled_admission::PROFILE;

#[test]
fn summaries_use_the_requested_language() {
    let mut headers = HeaderMap::new();
    assert_eq!(summary("waiting", &headers), "The process is waiting for an external or human event.");
    headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fr-FR"));
    assert_eq!(summary("queued", &headers), "Le processus est en file d’attente.");
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_run_detail_applies_live_scope_and_never_exposes_execution_secrets() {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, format!("process-owner-{marker}"), Some("PROCESS_READ")).await;
    let reader = user(&pool, format!("process-reader-{marker}"), Some("PROCESS_READ")).await;
    let admin = user(&pool, format!("process-admin-{marker}"), Some("PROCESS_ADMIN")).await;
    let denied = user(&pool, format!("process-denied-{marker}"), None).await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id",
    )
    .bind(format!("process-agent-{marker}"))
    .bind(owner.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let work_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work (id,label,ai,cost,agent_id) VALUES($1,'Synthetic',false,0,$2)")
        .bind(work_id)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let (_, external) = seed_run(&pool, agent, work_id, false).await;
    let (native_share, native) = seed_run(&pool, agent, work_id, true).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/processes", listener.local_addr().unwrap());
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        let routes = crate::app::process::routes()
            .merge(crate::app::chat::history_router::panel_routes());
        axum::serve(listener, routes.with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let read = |prefix: &str, run, principal: &User| {
        client
            .get(format!("{base}/{prefix}/{run}"))
            .bearer_auth(principal.token(&key))
            .header(header::ACCEPT_LANGUAGE, "fr-FR")
            .send()
    };
    let get = |run, principal: &User| read("runs", run, principal);

    let profile_label = format!("Process profile {marker}");
    let profile: i32 = sqlx::query_scalar("INSERT INTO public.llm_profiles(code,label,created_at,updated_at)
        VALUES($1,$2,now(),now()) RETURNING id")
        .bind(format!("p{marker}")).bind(&profile_label).fetch_one(&pool).await.unwrap();
    let provider_label = format!("Process provider {marker}");
    let provider: i32 = sqlx::query_scalar("INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
        VALUES($1,'openai-api','https://invalid.example','synthetic-private-key') RETURNING id")
        .bind(&provider_label).fetch_one(&pool).await.unwrap();
    let label = format!("process-model-{marker}");
    let model: i32 = sqlx::query_scalar("INSERT INTO public.llms(llm_provider_id,code,llm_name,label,service_capabilities)
        VALUES($1,$2,'synthetic',$2,'[\"chat\",\"decision\"]') RETURNING id")
        .bind(provider).bind(&label).fetch_one(&pool).await.unwrap();
    let options = |root:&str, path:&str, actor:&User| client.get(format!("{root}/internal/{path}"))
        .bearer_auth(actor.token(&key)).send();
    crate::app::process::catalogue::verify(
        &pool, &client, &base, agent,
        [&owner.token(&key), &reader.token(&key), &denied.token(&key), &admin.token(&key)],
    ).await;
    {
        let root = &base;
        for path in ["decision-models","llm-profiles"] {
            assert_eq!(options(root,path,&denied).await.unwrap().status(),StatusCode::FORBIDDEN);
        }
        let payload = options(root,"llm-profiles",&reader).await.unwrap().json::<Value>().await.unwrap();
        assert!(payload.get("current_profile_id").is_some());
        assert!(payload.get("default_fallback_profile_id").is_some());
        assert!(payload["profiles"].as_array().unwrap().contains(&json!({"id":profile,"label":profile_label})));
        let models = options(root,"decision-models",&reader).await.unwrap().json::<Vec<Value>>().await.unwrap();
        assert!(models.contains(&json!({"id":model,"label":label,"provider":provider_label,"chat":true,"decision":true})));
    }
    sqlx::query("UPDATE public.llm_providers SET is_active=false WHERE id=$1")
        .bind(provider).execute(&pool).await.unwrap();
    let models = options(&base,"decision-models",&reader).await.unwrap().json::<Vec<Value>>().await.unwrap();
    assert!(models.iter().all(|m|m["id"]!=model));

    // The provider's persisted total may differ from input plus output.
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id, process_run_id, work_id, started_at, created_at, updated_at, status,
            provider_name, effective_model, requested_model, stream, request_messages,
            prompt, system_prompt, response_text, reasoning, tool_calls, usage,
            input_tokens, output_tokens, total_tokens, cache_read_tokens,
            cache_write_tokens, reasoning_tokens, duration
         ) VALUES (
            $1, $2, $3, now(), now(), now(), 'completed', 'Synthetic', 'model', 'model',
            false, '[]', 'private prompt', '', '', '', '[]', '{}', 7, 3, 12, 2, 0, 0, 1
         )",
    )
    .bind(Uuid::new_v4())
    .bind(external)
    .bind(work_id)
    .execute(&pool)
    .await
    .unwrap();
    // The Work dossier contains two independently authorized runs. Ensure
    // external provenance and model calls never bleed into the native one.
    let actor = Actor {
        user: crate::core::user::profile(&pool, owner.id).await.unwrap(),
        role_id: Some(owner.role),
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let mut tx = pool.begin().await.unwrap();
    let evidence = work_evidence(&mut tx, &actor, &[work_id]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(evidence.len(), 2);
    assert_eq!(evidence[0]["id"], json!(external));
    assert_eq!(evidence[0]["events"][0]["event_type"], "run.inputs.provenance");
    assert_eq!(evidence[0]["llm_calls"][0]["total_tokens"], 12);
    assert!(evidence[0]["llm_calls"][0].get("process_run_id").is_none());
    assert_eq!(evidence[1]["id"], json!(native));
    assert_eq!(evidence[1]["events"], json!([]));
    assert_eq!(evidence[1]["llm_calls"], json!([]));
    crate::app::process::operations::verify(
        &pool, &client, &base, agent, external,
        &owner.token(&key), &reader.token(&key), &denied.token(&key),
    ).await;
    assert_eq!(get(external, &denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(get(external, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(get(external, &admin).await.unwrap().status(), StatusCode::NOT_FOUND);
    let detail = get(external, &owner).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(detail["fresh"], false);
    assert_eq!(detail["service_code"], "fixture");
    let removed = format!("{}/runs/{external}", base.replace("/processes", "/processus"));
    let response = client.get(removed).bearer_auth(owner.token(&key)).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(detail["summary"], "Le processus est en cours.");
    assert_eq!(detail["work_ids"], json!([work_id]));
    assert_eq!(detail["llm_calls"][0]["total_tokens"], 12);
    assert!(detail["llm_calls"][0].get("prompt").is_none());
    assert_eq!(detail["events"][0]["event_type"], "run.inputs.provenance");
    for private in ["callback_token", "launch_snapshot", "raw_snapshot", "execution_state"] {
        assert!(detail.get(private).is_none());
    }
    let list = |query: &str, principal: &User| {
        client
            .get(format!("{base}/runs?{query}"))
            .bearer_auth(principal.token(&key))
            .header(header::ACCEPT_LANGUAGE, "fr-FR")
            .send()
    };
    assert_eq!(list("", &denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    for query in ["page_size=0", "page=0", "sort_by=input", "created_before=bad", "active=bad"] {
        assert_eq!(list(query, &owner).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let filter = format!("agent_id={agent}&sort_by=status&descending=0&page_size=1");
    assert_eq!(list(&filter, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    let first = list(&filter, &owner).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(first["total"], 2);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let item = &first["items"][0];
    assert_eq!(item["id"], json!(external));
    assert_eq!(item["fresh"], true);
    assert_eq!(item["summary"], detail["summary"]);
    for field in ["events", "llm_calls", "callback_token", "launch_snapshot", "raw_snapshot", "execution_state"] {
        assert!(item.get(field).is_none());
    }
    let second = list(&format!("{filter}&page=2"), &owner)
        .await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(second["items"][0]["id"], json!(native));
    let empty = list(&format!("{filter}&page=3"), &owner)
        .await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(empty, json!({"total":2, "items":[], "page":3, "page_size":1}));
    let history = list(&format!("active=no&search={native}&page_size=500"), &owner)
        .await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(history["total"], 1);
    assert_eq!(history["items"][0]["id"], json!(native));

    assert_eq!(get(native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(read("internal/runs", native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(get(native, &admin).await.unwrap().status(), StatusCode::OK);
    let grant_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant_id)
        .bind(native_share)
        .bind(reader.id)
        .execute(&pool)
        .await
        .unwrap();
    let detail = get(native, &reader).await.unwrap().json::<Value>().await.unwrap();
    // Sharing authorizes inspection, but this list also scopes the launcher.
    let shared = list("", &reader).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(shared, json!({"total":0, "items":[], "page":1, "page_size":50}));
    assert_eq!(detail["service_code"], "galaris");
    assert_eq!(detail["output"], json!({"answer":42}));
    assert_eq!(detail["fresh"], true);
    assert_eq!(detail["events"], json!([]));
    let report = analysis::request(&client, &base, native, &reader.token(&key), StatusCode::OK).await;
    assert_eq!(report["success"], true);
    assert_eq!(report["summary"], "Le processus s’est terminé avec succès.");
    assert!(report["duration_seconds"].is_null());
    crate::app::process::provenance::verify(
        &pool, &client, &base, native,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    let inspected = read("internal/runs", native, &reader).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(inspected["output"], detail["output"]);
    assert_eq!(inspected["label"], detail["process_label"]);
    crate::app::process::children::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    crate::app::process::scheduled_run_router::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    let (room, anchor) = linked_external_room(&pool, native, [owner.id, reader.id, denied.id]).await;
    let chat = base.trim_end_matches("/processes");
    let panel = |user: &User, message: Uuid, extra: &str| client
        .get(format!("{chat}/chat/rooms/{room}/processes?from_message_id={message}{extra}"))
        .bearer_auth(user.token(&key))
        .send();
    // Neither membership alone nor a Process administrator outside this room suffices.
    for user in [&denied, &admin] {
        assert_eq!(panel(user, anchor, "").await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(panel(&owner, anchor, "&page_size=501").await.unwrap().status(),
               StatusCode::OK);
    let empty = panel(&owner, Uuid::new_v4(), "").await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(empty, json!({"page":1,"page_size":50,"items":[],"total":0}));
    let both = panel(&owner, anchor, "&page_size=500").await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(both["total"], 2);
    let items = both["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let indirect = items.iter().find(|row| row["id"] == json!(external)).unwrap();
    assert_eq!(indirect["fresh"], true);
    assert_eq!(indirect["status"], "running");
    assert!(indirect.get("callback_token").is_none());
    // The native run remains visible through its direct round link alone.
    sqlx::query("DELETE FROM public.conversation_work_links l USING public.conversation_rounds r
                 WHERE r.id=l.round_id AND r.room_id=$1")
        .bind(room).execute(&pool).await.unwrap();
    let visible = panel(&reader, anchor, "&page_size=1").await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(visible["total"], 1);
    assert_eq!(visible["items"][0]["id"], json!(native));
    crate::app::process::internal_activities::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    analysis::revoke_during_read(&pool, &client, &base, native, grant_id, &reader.token(&key)).await;
    let revoked = panel(&reader, anchor, "").await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(revoked, empty);
    analysis::request(&client, &base, native, &reader.token(&key), StatusCode::NOT_FOUND).await;
    assert_eq!(get(native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(read("internal/runs", native, &reader).await.unwrap().status(), StatusCode::NOT_FOUND);

    crate::app::process::run_list::verify(
        &pool, &client, &base, native,
        [owner.token(&key), reader.token(&key), denied.token(&key), admin.token(&key)],
    ).await;
    crate::app::process::resource_options::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    crate::app::process::variable_history::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    crate::app::process::internal_metrics::verify(
        &pool, &client, &base, native, agent, work_id,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    #[cfg(target_os = "linux")]
    crate::app::process::variable_content::verify(
        &pool, &client, &base, native, agent,
        [owner.token(&key), reader.token(&key), denied.token(&key)],
    ).await;
    analysis::verify(
        &pool, &client, &base, external,
        [owner.token(&key), reader.token(&key), denied.token(&key), admin.token(&key)],
    ).await;
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

async fn linked_external_room(pool: &PgPool, run: Uuid, users: [i32; 3]) -> (Uuid, Uuid) {
    let room = Uuid::new_v4();
    let anchor = Uuid::new_v4();
    sqlx::query(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
            VALUES($1::uuid::text,'Synthetic bridge','','{}','{}') RETURNING id
         ), connection AS (
            INSERT INTO public.connections(agent_id,service_id,active)
            SELECT launcher_agent_id,service.id,true FROM public.process_runs CROSS JOIN service
            WHERE process_runs.id=$3 RETURNING id,service_id
         ), room AS (
            INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,conversation_type)
            SELECT $1,id,'synthetic','Synthetic room','text' FROM connection RETURNING id
         ), identities AS (
            INSERT INTO public.messenger_users(id,service_id,galaris_user_id,external_id)
            SELECT gen_random_uuid(),service.id,uid,uid::text
            FROM service CROSS JOIN unnest($4::integer[]) uid RETURNING id
         ), members AS (
            INSERT INTO public.messenger_room_users(room_id,user_id)
            SELECT room.id,identities.id FROM room CROSS JOIN identities
         ), message AS (
            INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,
                remote_message_id,direction,messenger_room_id)
            SELECT $2,connection.id,connection.service_id,'synthetic','first','inbound',room.id
            FROM connection CROSS JOIN room RETURNING id
         ), round AS (
            INSERT INTO public.conversation_rounds(id,room_id,status)
            SELECT gen_random_uuid(),id,'COMPLETED' FROM room RETURNING id
         ), inputs AS (
            INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
            SELECT round.id,message.id,'input',1 FROM round CROSS JOIN message
         ), work_link AS (
            INSERT INTO public.conversation_work_links(id,round_id,work_id,action_key)
            SELECT gen_random_uuid(),round.id,r.work_id,'work' FROM round
            CROSS JOIN public.process_runs r WHERE r.id=$3
         )
         INSERT INTO public.conversation_process_links(id,round_id,process_run_id,action_key)
         SELECT gen_random_uuid(),round.id,$3,'process' FROM round",
    )
    .bind(room)
    .bind(anchor)
    .bind(run)
    .bind(users.to_vec())
    .execute(pool)
    .await
    .unwrap();
    (room, anchor)
}

struct User {
    id: i32,
    email: String,
    role: i32,
}

impl User {
    fn token(&self, key: &str) -> String {
        encode(
            &Header::default(),
            &json!({"sub":self.email, "user_id":self.id, "role_id":self.role,
                     "exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )
        .unwrap()
    }
}

pub(in crate::app::process) async fn operation_fixture(pool: &PgPool) -> (i32, i32, i32, i32) {
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(pool, format!("broker-{marker}"), Some("PROCESS_LAUNCH")).await;
    let (agent, definition, _) = realtime::seed_definition(pool, owner.id, &marker).await;
    crate::app::skill::disable_shared_for_test(pool, agent)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='WORK_EDIT'",
    )
    .bind(owner.role)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    (owner.id, owner.role, agent, definition)
}

async fn user(pool: &PgPool, name: String, privilege: Option<&str>) -> User {
    let email = format!("{name}@example.invalid");
    let (id, role): (i32, i32) = sqlx::query_as(
        "WITH usr AS (
             INSERT INTO public.users (email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), test_role AS (
             INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), assignment AS (
             INSERT INTO public.assignments (user_id,role_id,is_default)
             SELECT usr.id,test_role.id,true FROM usr CROSS JOIN test_role
         ), role_privilege AS (
             INSERT INTO public.role_privileges (role_id,privilege_id)
             SELECT test_role.id,p.id FROM test_role JOIN public.privileges p ON p.code=$3
         )
         SELECT usr.id,test_role.id FROM usr CROSS JOIN test_role",
    )
    .bind(&email)
    .bind(name)
    .bind(privilege)
    .fetch_one(pool)
    .await
    .unwrap();
    User { id, email, role }
}

pub(in crate::app::process) async fn seed_run(pool: &PgPool, agent: i32, work: Uuid, native: bool) -> (Uuid, Uuid) {
    let (share, run) = (Uuid::new_v4(), Uuid::new_v4());
    let code = format!("process-fixture-{run}");
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic','','{}') RETURNING id",
    )
    .bind(&code)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH sharing AS (
             INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), definition AS (
             INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
             SELECT $3,$4,$5,'Fixture',CASE WHEN $6 THEN $5 END,id,'process' FROM sharing RETURNING id
         ), run AS (
             INSERT INTO public.process_runs(id,process_id,launcher_agent_id,work_id,engine_code,correlation_id,
                                             callback_token,status,output,engine_metadata,raw_snapshot,launch_snapshot)
             SELECT $2,id,$3,$7,CASE WHEN $6 THEN 'galaris' ELSE 'fixture' END,$5,
                    'synthetic-callback-token',CASE WHEN $6 THEN 'success' ELSE 'running' END,
                    '{\"answer\":42}',
                    jsonb_build_object('last_refresh_error','Synthetic timeout',
                                       'native',jsonb_build_object('execution_profile',$8::text)),
                    '{\"opaque\":true}',
                    jsonb_build_object('calendar_dispatch_runtime','rust','process_label','Fixture')
             FROM definition RETURNING id
         )
         INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         SELECT id,'fixture','run.inputs.provenance','{}' FROM run",
    )
    .bind(share)
    .bind(run)
    .bind(agent)
    .bind(service)
    .bind(code)
    .bind(native)
    .bind(work)
    .bind(PROFILE)
    .execute(pool)
    .await
    .unwrap();
    (share, run)
}
