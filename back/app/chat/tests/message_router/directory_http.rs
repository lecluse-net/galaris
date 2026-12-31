use super::*;
#[path = "directory_http/deep.rs"]
mod deep;
#[path = "directory_http/display.rs"]
mod display;
#[path = "directory_http/repository.rs"]
mod repository;
#[path = "directory_http/approval.rs"]
mod approval;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

// An incomplete emphasis tag must not trigger a retry for presentation.
const BODY: &str = "The directory query is complete.";
const REPLY: &str = "<p>The directory query is complete. <em>Done";

struct Provider {
    seen: mpsc::UnboundedSender<Value>,
    release: Notify,
}

async fn model_turn(State(fixture): State<Arc<Provider>>, Json(request): Json<Value>) -> Response {
    fixture.seen.send(request.clone()).unwrap();
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let follow_up = last["role"] == "tool";
    let invalid = last["content"].as_str() == Some("Check the directory schema.");
    let input = last["content"].as_str().unwrap_or_default();
    let work = input.strip_prefix("Inspect work ");
    let document = input.strip_prefix("Display document ");
    let repository = input.strip_prefix("Show repository ");
    let contact = input.strip_prefix("Inspect contact ");
    let stale = input.strip_prefix("Hang up despite stale ID ");
    let dial = input.strip_prefix("Dial through ");
    let tool = if dial.is_some() {
        "voice_call_start"
    } else if stale.is_some() {
        "voice_call_stop"
    } else if input == "List voice calls." {
        "voice_call_list"
    } else if input == "Share a window." {
        "chat_screenshot"
    } else if repository.is_some() {
        "chat_repository_show"
    } else if contact.is_some() {
        "contact_get"
    } else if input == "List personal contacts." {
        "contact_list"
    } else if document.is_some() {
        "document_show"
    } else if work.is_some() {
        "work_get"
    } else if input == "List current Work." {
        "work_list"
    } else {
        "team_list"
    };
    let arguments = if dial == Some("chat") {
        json!({"room_id":"current","service_code":"chat"}).to_string()
    } else if let Some(code) = dial {
        json!({"room_id":"test","service_code":code,"account_email":"local"}).to_string()
    } else if let Some(other) = stale {
        json!({"call_id":format!("voice-{other}"),"room_id":"other-room"}).to_string()
    } else if tool == "chat_screenshot" {
        json!({"reason":"Read the selected window."}).to_string()
    } else if let Some(uri) = repository {
        json!({"repository":uri,"file":"src/main.rs","view":"files"}).to_string()
    } else if let Some(id) = contact {
        json!({"contact_id":id}).to_string()
    } else if let Some(id) = document {
        json!({"document":format!("document://{id}")}).to_string()
    } else if let Some(uri) = work {
        json!({"work_id":uri.split_ascii_whitespace().next().unwrap()}).to_string()
    } else if tool == "work_list" {
        json!({"active_only":true,"limit":500}).to_string()
    } else if invalid {
        json!({"not_in_schema":true}).to_string()
    } else {
        "{}".into()
    };
    let control = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str())
        .find_map(|s| s.strip_prefix("Inspect work "))
        .and_then(|s| s.split_once(" then "));
    let (delta, reason) = if follow_up
        && last["tool_call_id"] == "call_directory"
        && control.is_some()
    {
        let (uri, op) = control.unwrap();
        let args = json!({"work_id":uri}).to_string();
        (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_control","type":"function",
            "function":{"name":op,"arguments":args}}]}),
            "tool_calls",
        )
    } else if follow_up {
        fixture.release.notified().await;
        (json!({"role":"assistant","content":REPLY}), "stop")
    } else {
        (
            json!({"role":"assistant","tool_calls":[{"index":0,
            "id":"call_directory","type":"function","function":{"name":tool,"arguments":arguments}}]}),
            "tool_calls",
        )
    };
    let chunk = json!({"id":"directory","object":"chat.completion.chunk","created":1,
        "model":request["model"],"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"directory","object":"chat.completion.chunk","created":1,"model":request["model"],
        "choices":[{"index":0,"delta":{},"finish_reason":reason}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [("content-type", "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_text_directory_rechecks_the_tool_before_delivery() {
    directory_journey(false).await;
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_approval_survives_worker_loss_without_repeating_the_effect() {
    directory_journey(true).await;
}

async fn directory_journey(approval_only: bool) {
    crate::subscribe_agent_events();
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    if approval_only {
        return Box::pin(exercise_directory(pool, true)).await;
    }
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "anthropic-api",
        Box::pin(exercise_directory(pool.clone(), false)),
    )
    .await;
}

async fn exercise_directory(pool: sqlx::PgPool, approval_only: bool) {
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let signing = params::auth_key(&pool, &key).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("chat-dir-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','LLM_CALL_ACCESS','LLM_API_ACCESS')")
        .bind(role).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('agent','agent','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/chat/rooms", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(key.clone()),
        shutdown: shutdown.clone(),
    };
    let router = routes()
        .merge(crate::app::inference::embedded_anthropic::routes())
        .merge(crate::app::chat::history_router::panel_routes())
        .merge(crate::app::chat::activity_router::routes())
        .merge(crate::app::inference::call_router::routes())
        .merge(crate::app::inference::run_usage::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    if approval_only {
        Box::pin(approval::journey(&state, &signing, &base, client)).await;
        shutdown.cancel();
        server.abort();
        let _ = server.await;
        return;
    }
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/v1", upstream.local_addr().unwrap());
    let (seen, mut requests) = mpsc::unbounded_channel();
    let provider = Arc::new(Provider {
        seen,
        release: Notify::new(),
    });
    let router = Router::new()
        .route("/v1/chat/completions", post(model_turn))
        .route("/v1/messages", post(deep::turn))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":7})) }),
        )
        .with_state(provider.clone());
    let model = tokio::spawn(async move { axum::serve(upstream, router).await.unwrap() });
    // The test runner mounts the disposable file store in the unit container.
    // Bind it here so screenshot consent works even when this test runs alone.
    let mut setup = pool.begin().await.unwrap();
    for reconciler in crate::core::storage::RECONCILERS {
        (reconciler.apply)(&mut setup).await.unwrap();
    }
    setup.commit().await.unwrap();
    #[derive(PartialEq)]
    enum Scenario {
        Read,
        Revoked,
        Disabled,
        BadArguments,
        DeepRead,
        DeepRevoked,
        WorkList,
        WorkGet,
        WorkRevoked,
        Pause,
        Resume,
        CancelRevoked,
        Display,
        DisplayRevoked,
        Repository,
        RepositoryRevoked,
        ContactList,
        ContactRevoked,
        Screenshot,
        Decline,
        VoiceList,
        VoiceStop,
        VoiceStart,
        VoiceInvite,
    }
    use Scenario::*;
    let mut deep_model = None;
    for scenario in [
        Read,
        Revoked,
        Disabled,
        BadArguments,
        DeepRead,
        DeepRevoked,
        WorkList,
        WorkGet,
        WorkRevoked,
        Pause,
        Resume,
        CancelRevoked,
        Display,
        DisplayRevoked,
        Repository,
        RepositoryRevoked,
        ContactList,
        ContactRevoked,
        Screenshot,
        Decline,
        VoiceList,
        VoiceStop,
        VoiceStart,
        VoiceInvite,
    ] {
        let screen = matches!(scenario, Screenshot | Decline);
        let deep = matches!(scenario, DeepRead | DeepRevoked);
        let revoked = matches!(
            scenario,
            Revoked | DeepRevoked | WorkRevoked | CancelRevoked | DisplayRevoked | ContactRevoked | RepositoryRevoked
        );
        let control = match scenario {
            Pause => Some("work_pause"),
            Resume => Some("work_resume"),
            CancelRevoked => Some("work_cancel"),
            _ => None,
        };
        let action_count = if scenario == Disabled {
            0
        } else if control.is_some() {
            2
        } else {
            1
        };
        let work = control.is_some() || matches!(scenario, WorkGet | WorkList | WorkRevoked);
        let repository = matches!(scenario, Repository | RepositoryRevoked);
        let display = repository || matches!(scenario, Display | DisplayRevoked);
        let contact = matches!(scenario, ContactList | ContactRevoked);
        let voice = matches!(scenario, VoiceList | VoiceStop | VoiceStart | VoiceInvite);
        let tool = if matches!(scenario, VoiceStart | VoiceInvite) {
            "voice_call_start"
        } else if scenario == VoiceStop {
            "voice_call_stop"
        } else if scenario == VoiceList {
            "voice_call_list"
        } else if screen {
            "chat_screenshot"
        } else if repository {
            "chat_repository_show"
        } else if scenario == ContactList {
            "contact_list"
        } else if contact {
            "contact_get"
        } else if display {
            "document_show"
        } else if scenario == WorkList {
            "work_list"
        } else if work {
            "work_get"
        } else {
            "team_list"
        };
        // Ask now opens a real native approval (exercised by approval::journey).
        // Disabled remains hidden even if the provider proposes it by name.
        let hidden = scenario == Disabled;
        let room = Uuid::new_v4();
        let (user, email) = new_user(&pool, &format!("chat-dir-{}", room.simple())).await;
        sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        let (agent, chat, _, _) = create_room(&pool, room, user, &origin).await;
        let voice_id = Uuid::new_v4();
        let other_id = Uuid::new_v4();
        if voice {
            sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CHAT_CALL' ON CONFLICT DO NOTHING")
                .bind(role).execute(&pool).await.unwrap();
        }
        let _owner = if matches!(scenario, VoiceList | VoiceStop) {
            sqlx::query("INSERT INTO voice_sessions(id,messenger_room_id,requester_user_id,started_at)
                VALUES ($1,$2,$3,now()),(gen_random_uuid(),$2,$3,now())")
                .bind(voice_id).bind(room).bind(user).execute(&pool).await.unwrap();
            Some(crate::app::voice::ownership::Ownership::acquire(&pool, voice_id).await.unwrap().unwrap())
        } else {
            None
        };
        if screen {
            sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
                .bind(room).bind(format!("chat:direct:{agent}:{user}:{room}"))
                .execute(&pool).await.unwrap();
        }
        let _other = if scenario == VoiceStop {
            let other = Uuid::new_v4();
            sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                VALUES($1,$2,'other-room','Other','direct','text')")
                .bind(other).bind(chat).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) SELECT $1,user_id,role FROM messenger_room_users WHERE room_id=$2")
                .bind(other).bind(room).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO voice_sessions(id,messenger_room_id,requester_user_id,started_at) VALUES($1,$2,$3,now())")
                .bind(other_id).bind(other).bind(user).execute(&pool).await.unwrap();
            Some(crate::app::voice::ownership::Ownership::acquire(&pool,other_id).await.unwrap().unwrap())
        } else {
            None
        };
        let item = Uuid::new_v4();
        if contact {
            sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('contact','Contact','','{}') ON CONFLICT(code) DO NOTHING")
                .execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,content_type,metadata,search_text,
                source_managed,read_only,managed_source_kind,managed_source_ref)
                VALUES ($1,$2,$3,'Contact — Synthetic Polaris',repeat('0',64),'application/json',$4,'Synthetic Polaris',
                true,true,'messenger_contact',$3)")
                .bind(item).bind(agent).bind(item.to_string())
                .bind(json!({"display_name":"Synthetic Polaris","coordinates":{"phone_numbers":[{"number":"+1 202 555 0100"}]}}))
                .execute(&pool).await.unwrap();
        }
        if work {
            sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('work','Work','','{}') ON CONFLICT(code) DO NOTHING")
                .execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO work(id,agent_id,label,objective,status,ai,cost,messenger_connection_id,message_group_id,revision,execution_result,data)
                VALUES ($1,$2,'Recent work',repeat('X',2400),'CREATE',false,0,$3,$4,7,$5,$6),
                (gen_random_uuid(),$2,'Different room','','CREATE',false,0,$3,$7,1,NULL,NULL),
                (gen_random_uuid(),$2,'Finished','','SUCCESS',false,0,$3,$4,2,NULL,NULL)")
                .bind(item).bind(agent).bind(chat).bind(room.to_string())
                .bind(json!({"result":"Y".repeat(6100)}))
                .bind(json!({"working_set":{"resources":[
                    {"role":"output","label":"Synthetic","reference":"data://one","resource_type":"artifact","state":"active","metadata":{"private":"must not leak"}},
                    {"role":"old","reference":"data://old","resource_type":"artifact","state":"superseded"},
                    {"role":"input","reference":"data://legacy","resource_type":"artifact"}
                ]}}))
                .bind(Uuid::new_v4().to_string()).execute(&pool).await.unwrap();
        }
        if control.is_some() {
            sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT' ON CONFLICT DO NOTHING").bind(role).execute(&pool).await.unwrap();
            sqlx::query("UPDATE public.work SET lease_owner='rust-task-text',requester_user_id=$2,
              messenger_connection_id=NULL,message_group_id=NULL,paused=$3,
              data=CASE WHEN $3 THEN data||jsonb_build_object('pause_reasons',jsonb_build_array('user'::text)) ELSE data END WHERE id=$1")
              .bind(item).bind(user).bind(scenario==Resume).execute(&pool).await.unwrap();
        }
        let mut listener = if repository {
            Some(repository::seed(&pool, role).await)
        } else if display {
            Some(display::seed(&pool, user, role, agent, item).await)
        } else {
            None
        };
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO connections(service_id,agent_id,active)
            SELECT id,$1,true FROM services WHERE code=$2 RETURNING id",
        )
        .bind(agent)
        .bind(if work {
            "work"
        } else if contact {
            "contact"
        } else if repository {
            "console"
        } else if display {
            "document"
        } else {
            "agent"
        })
        .fetch_one(&pool)
        .await
        .unwrap();
        if repository {
            repository::grant(&pool,user,agent,connection,item).await;
        }
        if hidden {
            sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
              VALUES ($1,'team_list',false,'disabled')")
              .bind(connection).execute(&pool).await.unwrap();
        }
        let bearer = token(user, &email, role, &signing);
        let desktop_token;
        let mut restore = None;
        let body = if matches!(scenario, VoiceStart | VoiceInvite) {
            let (_, _, source) = crate::app::voice::browser::tests::fixture(&pool).await;
            sqlx::query("UPDATE agents SET voice=(SELECT a.voice FROM agents a JOIN connections c ON c.agent_id=a.id JOIN messenger_rooms r ON r.connection_id=c.id WHERE r.id=$1) WHERE id=$2")
                .bind(source).bind(agent).execute(&pool).await.unwrap();
            if scenario == VoiceInvite {
                json!({"client_message_id":Uuid::new_v4(),"text":"Dial through chat","expected_deep":false})
            } else {
            let (code, _, _, previous) = crate::app::voice::listeners::outgoing::tests::seed(&pool, agent, &key).await;
            restore = Some(previous);
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Dial through {code}"),"expected_deep":false})
            }
        } else if scenario == VoiceStop {
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Hang up despite stale ID {other_id}"),"expected_deep":false})
        } else if scenario == VoiceList {
            json!({"client_message_id":Uuid::new_v4(),"text":"List voice calls.","expected_deep":false})
        } else if screen {
            json!({"client_message_id":Uuid::new_v4(),"text":"Share a window.","expected_deep":false})
        } else if contact {
            let text = if scenario == ContactList {
                "List personal contacts.".to_owned()
            } else {
                format!("Inspect contact {item}")
            };
            json!({"client_message_id":Uuid::new_v4(),"text":text,"expected_deep":false})
        } else if repository {
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Show repository galaris://code/{item}"),"expected_deep":false})
        } else if display {
            sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')")
                .bind(connection).execute(&pool).await.unwrap();
            // Only the tool exchange contains the document URI.
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Display document {item}"),"expected_deep":false})
        } else if work {
            let text = if let Some(op) = control {
                format!("Inspect work galaris://work/{item} then {op}")
            } else if scenario == WorkList {
                "List current Work.".to_owned()
            } else {
                format!("Inspect work galaris://work/{item}")
            };
            json!({"client_message_id":Uuid::new_v4(),"text":text,"expected_deep":false})
        } else if deep {
            // Isolate the directory allowlist from shared skill file readers.
            crate::app::skill::disable_shared_for_test(&pool, agent)
                .await
                .unwrap();
            if let Some(model) = deep_model {
                sqlx::query(
                    "UPDATE llm_profiles p SET text_standard_llm_id=$1 FROM agents a
                             WHERE a.id=$2 AND p.id=a.profile_id",
                )
                .bind(model)
                .bind(agent)
                .execute(&pool)
                .await
                .unwrap();
            } else {
                let model = seed_deep_model(&pool, agent, &origin, &key).await;
                crate::app::inference::embedded_anthropic::fixture::configure(
                    &pool, model, None, &origin, &key,
                )
                .await;
                deep_model = Some(model);
            }
            sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
              VALUES ($1,'team_list',true,'enabled'),($1,'team_members',false,'disabled'),
                     ($1,'agent_list',false,'disabled'),($1,'agent_get',false,'disabled')")
                .bind(connection).execute(&pool).await.unwrap();
            json!({"client_message_id":Uuid::new_v4(),"text":"@deep List my teams.", "text_format":"composer"})
        } else {
            let text = if scenario == BadArguments {
                "Check the directory schema."
            } else {
                "List my teams."
            };
            json!({"client_message_id":Uuid::new_v4(),"text":text,"expected_deep":false})
        };
        let endpoint = format!("{base}/{room}/messages");
        let tab = if screen {
            desktop_token = session_token(&pool, user, &email, role, &signing).await;
            let root = base.trim_end_matches("/api/chat/rooms");
            Some(desktop_http::Tab::register(client, root, &desktop_token).await)
        } else {
            None
        };
        let (status, result) = if let Some(tab) = &tab {
            tab.send(&endpoint, &body).await
        } else {
            send(client, &endpoint, Some(&bearer), &body).await
        };
        assert_eq!(status, StatusCode::CREATED, "{result:?}");
        let (round, id) = if deep {
            sqlx::query_as::<_,(Uuid,Uuid)>("SELECT d.id,d.lease_token FROM public.deep_submissions d JOIN public.deep_sessions s ON d.session_id=s.id WHERE s.room_id=$1 AND d.state='running'").bind(room).fetch_one(&pool).await.unwrap()
        } else {
            queued(&pool, room).await
        };
        if scenario == Repository {
            let mut catalog = pool.begin().await.unwrap();
            sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR SHARE")
                .bind(room).fetch_one(&mut *catalog).await.unwrap();
            crate::app::code::presentation::Scope::admit(
                &mut catalog, agent, user, room, round, None,
            ).await.unwrap();
            // A concurrent Chat reader must still be able to share the room.
            sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR SHARE NOWAIT")
                .bind(room).fetch_one(&pool).await.unwrap();
            catalog.rollback().await.unwrap();
        }
        let task = {
            let pool = pool.clone();
            let key = key.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                if deep {
                    return execution::run_deep_fixture(&pool, &key, id, &endpoint, shutdown).await;
                }
                worker::execute(
                    id,
                    &InferenceStore::new(pool.clone()),
                    &pool,
                    Some(&key),
                    &shutdown,
                )
                .await
                .unwrap()
            })
        };
        let wait = Duration::from_secs(if deep { 25 } else { 8 });
        let request = timeout(wait, requests.recv()).await.unwrap().unwrap();
        let tools = request["tools"].as_array().expect("native directory tools");
        assert_eq!(tools.iter().any(|t| t["function"]["name"] == "chat_screenshot"), screen);
        if let Some(tab) = &tab {
            tab.respond(&pool, round, scenario == Screenshot).await;
        }
        if deep {
            assert_eq!(tools.len(), 1);
            assert_eq!(
                tools[0]["name"],
                crate::app::services::team_directory::WIRE_NAME
            );
        } else if contact {
            assert!(tools.iter().any(|t| t["function"]["name"] == tool));
            assert!(!tools.iter().any(|t| matches!(
                t["function"]["name"].as_str(),
                Some("contact_create" | "contact_update")
            )));
        } else if display || screen || voice {
            assert!(
                tools
                    .iter()
                    .any(|t| t["function"]["name"] == tool)
            );
        } else if work {
            for name in ["work_list", "work_get"] {
                assert!(
                    tools.iter().any(|t| t["function"]["name"] == name),
                    "{tools:?}"
                );
            }
            assert!(!tools.iter().any(|t| t["function"]["name"] == "work_update"));
        } else {
            assert_eq!(
                tools.iter().any(|t| t["function"]["name"] == "team_list"),
                !hidden
            );
            // The ordinary Chat directory also offers an agent detail lookup.
            assert!(tools.iter().any(|t| t["function"]["name"] == "agent_get"));
            assert!(tools.iter().all(|t| matches!(
                t["function"]["name"].as_str(),
                Some("team_list" | "agent_list" | "team_members" | "agent_get")
            )
                || t["function"]["name"].as_str().is_some_and(
                    |name| name.starts_with("skill_") && name.ends_with("_read_file")
                )));
        }
        // The same server always proposes team_list, even when it is hidden.
        // Chat must neither execute it nor create a pending authorization.
        if !hidden {
            let continuation = timeout(wait, requests.recv()).await.unwrap().unwrap();
            let feedback = if deep {
                deep::feedback(&continuation)
            } else {
                let output = continuation["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(output["role"], "tool");
                assert_eq!(output["tool_call_id"], "call_directory");
                output["content"].as_str().unwrap()
            };
            assert!(!feedback.is_empty());
            if scenario == VoiceInvite {
                assert!(feedback.to_lowercase().contains("invitation"), "{feedback}");
                let active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM voice_sessions WHERE messenger_room_id=$1)")
                    .bind(room).fetch_one(&pool).await.unwrap();
                assert!(!active, "a ring cannot accept microphone access");
            }
            if scenario == VoiceStart {
                let session: Uuid = sqlx::query_scalar("SELECT id FROM voice_sessions WHERE created_by=$1 AND status='DIALING'")
                    .bind(user).fetch_one(&pool).await.unwrap();
                assert!(feedback.contains(&format!("voice-{session}, room_id=test.")), "{feedback}");
            }
            if scenario == VoiceStop {
                assert!(feedback.starts_with("1 "), "{feedback}");
                let closed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM voice_sessions WHERE id=$1 AND status='COMPLETED' AND finished_at IS NOT NULL)
                    AND EXISTS(SELECT FROM voice_sessions WHERE id=$2 AND status='ACTIVE' AND finished_at IS NULL)")
                    .bind(voice_id).bind(other_id).fetch_one(&pool).await.unwrap();
                assert!(closed);
                use crate::app::voice::ownership::{StopTarget, stop_calls};
                let mut tx = pool.begin().await.unwrap();
                let target = |connection| StopTarget::Work {
                    connection: Some(connection),
                    call: format!("voice-{other_id}"),
                    room: String::new(),
                };
                for (pinned, expected) in [(connection, false), (chat, true), (chat, false)] {
                    let reply = stop_calls(&mut tx, agent, user, target(pinned), false).await.unwrap();
                    assert_eq!(reply == "Voice call stopped.", expected, "{reply}");
                }
                tx.rollback().await.unwrap();
            }
            if scenario == VoiceList {
                assert_eq!(feedback, format!("- call_id=voice-{voice_id} room_id={room} transport=internal"));
            }
            if screen {
                let ids: Vec<Uuid> = sqlx::query_scalar("SELECT file_id FROM file_owners WHERE agent_id=$1")
                    .bind(agent).fetch_all(&pool).await.unwrap();
                if scenario == Screenshot {
                    assert_eq!(ids.len(), 1);
                    let file: Value = serde_json::from_str(feedback).expect(feedback);
                    assert_eq!(file, json!({"uri":format!("file://{}",ids[0]),"name":"screenshot.jpg","media_type":"image/jpeg"}));
                } else {
                    assert!(ids.is_empty());
                    assert!(feedback.contains("did not authorize"), "{feedback}");
                }
            }
            if contact {
                assert!(
                    feedback.contains("Synthetic Polaris") && feedback.contains(&item.to_string()),
                    "{feedback}"
                );
            }
            if let Some(listener) = listener.as_mut() && repository {
                let receipt:Value=serde_json::from_str(feedback).expect(feedback);
                assert_eq!(receipt,json!({"status":"requested","room_id":room,"uri":format!("galaris://code/{item}")}));
                repository::verify(listener, &state, &bearer, room, item, revoked).await;
            } else if let Some(listener) = listener.as_mut() {
                let receipt: Value = serde_json::from_str(feedback).expect(feedback);
                assert_eq!(
                    receipt,
                    json!({"status":"requested","room_id":room,"uri":format!("document://{item}")})
                );
                display::verify(listener, &state, &bearer, room, item, revoked).await;
            }
            if work {
                let result: Value = serde_json::from_str(feedback).expect(feedback);
                let row = if scenario == WorkList {
                    assert_eq!(result.as_array().unwrap().len(), 1);
                    assert_eq!(result[0]["conversation_scope_match"], true);
                    assert!(result[0].get("result").is_none());
                    assert_eq!(result[0]["objective"], "X".repeat(2400));
                    &result[0]
                } else {
                    assert_eq!(result["objective"], "X".repeat(2400));
                    assert_eq!(result["result"], "Y".repeat(6100));
                    &result
                };
                assert_eq!(row["revision"], 7);
                assert_eq!(row["resource_uri"], format!("galaris://work/{item}"));
                assert_eq!(row["objective_truncated"], false);
                assert_eq!(row["working_set"].as_array().unwrap().len(), 2);
                assert_eq!(row["working_set"][1], json!({"role":"input","reference":"data://legacy",
                    "resource_type":"artifact","state":"active","label":"","revision":null}));
                assert!(!feedback.contains("must not leak"));
                assert!(row["operational_state"].is_string());
            }
            if scenario == BadArguments {
                assert!(feedback.contains("Invalid tool arguments"));
                assert!(!feedback.contains("not_in_schema"));
            }
            if let Some(op) = control {
                let after = timeout(Duration::from_secs(8), requests.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let last = after["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(last["tool_call_id"], "call_control", "{op}");
                let detail = last["content"].as_str().unwrap();
                let state: Value = serde_json::from_str(detail).expect(detail);
                assert_eq!(state["revision"], 8, "{op}: {state}");
                assert_eq!(state["paused"], scenario == Pause);
                assert_eq!(
                    state["status"],
                    if scenario == CancelRevoked {
                        "ERROR"
                    } else {
                        "CREATE"
                    }
                );
            }
            if revoked && !display {
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(connection)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            provider.release.notify_one();
        }
        timeout(wait, task).await.unwrap().unwrap();
        // The dashboard and the run accounting endpoint must agree with
        // the physical calls, including a locally rejected proposal.
        let api = base.strip_suffix("/chat/rooms").unwrap();
        let bearer_ref = &bearer;
        let read = |path: String| async move {
            let response = client
                .get(path)
                .bearer_auth(bearer_ref)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
        };
        let usage = read(format!("{api}/llm/openai/runs/{round}/usage")).await;
        assert_eq!(usage["requests"], action_count + 1);
        assert_eq!(usage["tool_calls"], action_count);
        let logs = read(format!("{api}/llm-calls?agent_run_ids={round}")).await;
        if scenario == BadArguments {
            assert!(!logs.to_string().contains("not_in_schema"));
            let leaked:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id
                 WHERE c.agent_run_id=$1 AND position('not_in_schema' in e.payload::text)>0)"
            ).bind(round).fetch_one(&pool).await.unwrap();
            assert!(!leaked);
        }
        let tools: Vec<_> = logs
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|call| call["tool_calls"].as_array().unwrap())
            .collect();
        assert_eq!(tools.len(), action_count);
        if !hidden {
            if let Some(op) = control {
                assert!(
                    tools
                        .iter()
                        .any(|t| t["name"] == op && t["status"] == "completed")
                );
                assert!(
                    tools
                        .iter()
                        .any(|t| t["name"] == tool && t["status"] == "completed")
                );
                let revision: i32 = sqlx::query_scalar("SELECT revision FROM work WHERE id=$1")
                    .bind(item)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                assert_eq!(
                    revision, 8,
                    "a failed continuation must not replay the control"
                );
            } else {
                assert_eq!(tools[0]["name"], tool);
            }
            assert_eq!(
                tools[0]["status"],
                if matches!(scenario, BadArguments | Decline) {
                    "rejected"
                } else {
                    "completed"
                }
            );
            if !work {
                assert_eq!(tools[0]["arguments"], json!({}));
            }
            assert!(tools[0].get("result").is_none());
        }
        if deep {
            let tool_id = tools[0]["id"].as_str().unwrap();
            assert!(Uuid::parse_str(tool_id).is_ok());
            assert!(!tools[0].to_string().contains(deep::CALL));
            let (_, reply, state, _) = deep_status(&pool, room, &body).await;
            let calls:i64=sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE deep_submission_id=$1 AND agent_run_id=$1 AND work_id IS NULL AND purpose='conversation.deep'").bind(round).fetch_one(&pool).await.unwrap();
            assert_eq!(calls, 2);
            if revoked {
                assert!(reply.is_none());
                assert_ne!(state, "completed");
                let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.deep_events WHERE submission_id=$1 AND position($2 in payload::text)>0) OR EXISTS(SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id WHERE c.deep_submission_id=$1 AND position($2 in e.payload::text)>0)").bind(round).bind(BODY).fetch_one(&pool).await.unwrap();
                assert!(!leaked);
            } else {
                assert_eq!(state, "completed");
                let message: String =
                    sqlx::query_scalar("SELECT text FROM public.messenger_messages WHERE id=$1")
                        .bind(reply.unwrap())
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                assert_eq!(message, REPLY);
            }
            continue;
        }
        let replies:Vec<String>=sqlx::query_scalar("SELECT m.text FROM messenger_messages m JOIN conversation_round_messages r ON r.message_id=m.id
            WHERE r.round_id=$1 AND r.role='output'").bind(round).fetch_all(&pool).await.unwrap();
        let calls: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM llm_calls WHERE conversation_round_id=$1 AND agent_run_id=$1
            AND work_id IS NULL AND purpose='conversation.text'",
        )
        .bind(round)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(calls, (action_count + 1) as i64);
        if matches!(scenario, Display | DisplayRevoked) {
            Box::pin(display::check_panel(&pool, client, &base, &bearer, room, round, item, revoked))
                .await;
        }
        let result: Value =
            sqlx::query_scalar("SELECT execution_result FROM conversation_rounds WHERE id=$1")
                .bind(round)
                .fetch_one(&pool)
                .await
                .unwrap();
        if hidden {
            assert!(requests.try_recv().is_err());
            assert!(replies.is_empty());
            assert_eq!(result["success"], false);
            let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE agent_id=$1)
                OR EXISTS(SELECT FROM public.conversation_round_attempts WHERE round_id=$2 AND (inference_admission->>'tool_calls_used')::int > 0)")
                .bind(agent).bind(round).fetch_one(&pool).await.unwrap();
            assert!(!leaked);
            // A private catalogue is sealed before streaming, even without a tool.
            let attempts: Vec<Uuid> = sqlx::query_scalar(
                "SELECT inference_attempt_id FROM llm_calls WHERE conversation_round_id=$1"
            ).bind(round).fetch_all(&pool).await.unwrap();
            let mut db = pool.acquire().await.unwrap();
            for attempt in attempts {
                let receipts = execution::directory::supervised_tools(
                    &mut db, round, attempt, agent, &key,
                ).await.unwrap();
                assert!(receipts.is_empty());
            }
        } else if revoked {
            assert!(replies.is_empty());
            let status: String =
                sqlx::query_scalar("SELECT status::text FROM conversation_rounds WHERE id=$1")
                    .bind(round)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(status, "ERROR_RESOLVED");
            let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.llm_call_events e JOIN public.llm_calls c ON c.id=e.call_id
                WHERE c.conversation_round_id=$1 AND position($2 in e.payload::text)>0)")
                .bind(round).bind(BODY).fetch_one(&pool).await.unwrap();
            assert!(!leaked);
            assert!(!result.to_string().contains(BODY));
            assert_eq!(result["success"], false);
        } else {
            assert_eq!(replies, [REPLY]);
            if matches!(scenario, Read) {
                let trace = &result["metadata"]["dispatch_result"];
                assert_eq!(trace["decision"]["route"], "EXEC");
                assert_eq!(trace["decision"]["effort"], "standard");
                assert_eq!(trace["decision_inference"], Value::Null);
                let total: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM llm_calls WHERE conversation_round_id=$1",
                )
                .bind(round)
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!(total, calls);
            }
            if let Some(op) = control {
                assert_eq!(result["tools_used"], json!([tool, op]));
            } else {
                assert_eq!(result["tools_used"], json!([tool]));
            }
            assert_eq!(result["usage"]["tool_calls"], action_count);
        }
        if matches!(scenario, Revoked | Disabled | BadArguments | CancelRevoked) {
            if !hidden {
                // A later message removes the terminal round from the live slot.
                // Failed delivery must not hide a preceding committed operation.
                let later = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO public.messenger_messages
                     (id,connection_id,messenger_room_id,platform,remote_message_id,direction,status,text)
                     VALUES($1,$2,$3,'internal',$4,'outbound','accepted','Later message')",
                )
                .bind(later)
                .bind(chat)
                .bind(room)
                .bind(later.to_string())
                .execute(&pool)
                .await
                .unwrap();
            }
            let page = read(format!("{base}/{room}/activity")).await;
            if hidden {
                // A disabled proposal can still be waiting for a retry.
                if let Some(runtime) = page["runtime"].as_object() {
                    assert_eq!(runtime["result"]["tools_used"], json!([]));
                }
            } else {
                assert!(page["runtime"].is_null());
            }
            let row = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == json!(round))
                .unwrap();
            let names = match scenario {
                Disabled => json!([]),
                CancelRevoked => json!(["work_get", "work_cancel"]),
                _ => json!(["team_list"]),
            };
            assert_eq!(row["tools_used"], names, "historical Chat header");
            let detail = read(format!("{base}/{room}/activity/{round}")).await;
            assert_eq!(detail["tools_used"], names);
            let steps: Vec<_> = detail["interactions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["kind"] == "tool_call")
                .collect();
            assert_eq!(steps.len(), action_count);
            for (step, name) in steps.iter().zip(names.as_array().unwrap()) {
                assert_eq!(&step["tool_name"], name);
                assert_eq!(step["success"], scenario != BadArguments);
                assert!(step["tool_arguments"].is_null() && step["tool_result"].is_null());
            }
        }
        if let Some(previous) = restore {
            sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
                .bind(previous).execute(&pool).await.unwrap();
        }
    }
    shutdown.cancel();
    server.abort();
    model.abort();
}
