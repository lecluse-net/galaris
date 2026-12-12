use super::*;
mod display;
mod repository;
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
    let tool = if repository.is_some() {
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
    let arguments = if let Some(uri) = repository {
        json!({"repository":uri,"file":"src/main.rs","view":"files"}).to_string()
    } else if let Some(id) = contact {
        json!({"contact_id":id}).to_string()
    } else if let Some(uri) = document {
        json!({"document":uri}).to_string()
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
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_text_directory_rechecks_the_tool_before_delivery() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
        .merge(crate::app::llm::call_router::routes())
        .merge(crate::app::llm::run_usage::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/v1", upstream.local_addr().unwrap());
    let (seen, mut requests) = mpsc::unbounded_channel();
    let provider = Arc::new(Provider {
        seen,
        release: Notify::new(),
    });
    let router = Router::new()
        .route("/v1/chat/completions", post(model_turn))
        .with_state(provider.clone());
    let model = tokio::spawn(async move { axum::serve(upstream, router).await.unwrap() });
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    #[derive(PartialEq)]
    enum Scenario {
        Read,
        Revoked,
        Ask,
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
    }
    use Scenario::*;
    for scenario in [
        Read,
        Revoked,
        Ask,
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
    ] {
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
        let action_count = if scenario == Ask {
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
        let tool = if repository {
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
        let ask = scenario == Ask;
        let room = Uuid::new_v4();
        let (user, email) = new_user(&pool, &format!("chat-dir-{}", room.simple())).await;
        sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        let (agent, chat, _, _) = create_room(&pool, room, user, &origin).await;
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
                    {"role":"old","reference":"data://old","state":"discarded"}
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
        if ask {
            sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
              VALUES ($1,'team_list',true,'ask')")
              .bind(connection).execute(&pool).await.unwrap();
        }
        let bearer = token(user, &email, role, &signing);
        let body = if contact {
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
            json!({"client_message_id":Uuid::new_v4(),"text":format!("Display document document://{item}"),"expected_deep":false})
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
            seed_deep_model(&pool, agent, &origin, &key).await;
            json!({"client_message_id":Uuid::new_v4(),"text":"@deep List my teams.", "text_format":"composer"})
        } else {
            let text = if scenario == BadArguments {
                "Check the directory schema."
            } else {
                "List my teams."
            };
            json!({"client_message_id":Uuid::new_v4(),"text":text,"expected_deep":false})
        };
        let (status, result) = send(
            client,
            &format!("{base}/{room}/messages"),
            Some(&bearer),
            &body,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{result:?}");
        let (round, id) = if deep {
            sqlx::query_as::<_,(Uuid,Uuid)>("SELECT d.id,d.lease_token FROM public.deep_submissions d JOIN public.deep_sessions s ON d.session_id=s.id WHERE s.room_id=$1 AND d.state='running'").bind(room).fetch_one(&pool).await.unwrap()
        } else {
            queued(&pool, room).await
        };
        let task = {
            let pool = pool.clone();
            let key = key.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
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
        let request = timeout(Duration::from_secs(8), requests.recv())
            .await
            .unwrap()
            .unwrap();
        let tools = request["tools"].as_array().expect("native directory tools");
        if contact {
            assert!(tools.iter().any(|t| t["function"]["name"] == tool));
            assert!(!tools.iter().any(|t| matches!(
                t["function"]["name"].as_str(),
                Some("contact_create" | "contact_update")
            )));
        } else if display {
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
                !ask
            );
            // Direct Chat and internal Deep share authorized directory reads.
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
        if !ask {
            let continuation = timeout(Duration::from_secs(8), requests.recv())
                .await
                .unwrap()
                .unwrap();
            let output = continuation["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(output["role"], "tool");
            assert_eq!(output["tool_call_id"], "call_directory");
            let feedback = output["content"].as_str().unwrap();
            assert!(!feedback.is_empty());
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
                    assert_eq!(result[0]["objective"].as_str().unwrap().len(), 500);
                    &result[0]
                } else {
                    assert_eq!(result["objective"].as_str().unwrap().len(), 2000);
                    assert_eq!(result["result"].as_str().unwrap().len(), 6000);
                    &result
                };
                assert_eq!(row["revision"], 7);
                assert_eq!(row["resource_uri"], format!("galaris://work/{item}"));
                assert_eq!(row["objective_truncated"], true);
                assert_eq!(row["working_set"].as_array().unwrap().len(), 1);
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
        timeout(Duration::from_secs(8), task)
            .await
            .unwrap()
            .unwrap();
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
        if !ask {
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
                if scenario == BadArguments {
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
        let result: Value =
            sqlx::query_scalar("SELECT execution_result FROM conversation_rounds WHERE id=$1")
                .bind(round)
                .fetch_one(&pool)
                .await
                .unwrap();
        if ask {
            assert!(requests.try_recv().is_err());
            assert!(replies.is_empty());
            assert_eq!(result["success"], false);
            let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE agent_id=$1)
                OR EXISTS(SELECT FROM public.conversation_round_attempts WHERE round_id=$2 AND inference_admission ? 'native_directory')")
                .bind(agent).bind(round).fetch_one(&pool).await.unwrap();
            assert!(!leaked);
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
    }
    shutdown.cancel();
    server.abort();
    model.abort();
}
