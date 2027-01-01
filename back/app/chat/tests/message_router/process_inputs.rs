use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::{Duration, timeout};

const BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
 <process id="Process" isExecutable="true">
 <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
 "variables":[{"name":"amount","type":"int","nullable":false}]}</g:workflow></extensionElements>
 <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
 <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
 <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
 <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
 <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
 </process></definitions>"#;

// A document thumbnail can hold the requester while Chat also reads the
// room. The process inference must leave the room free until it has the user.
async fn requester_before_room(
    pool: &sqlx::PgPool,
    room: Uuid,
    user: i32,
    round_id: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{
        conversation::inference::lock_directory_room, inference::contracts::InferenceOrigin,
    };

    let mut thumbnail = pool.begin().await?;
    let mut admission = pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *admission)
        .await?;
    sqlx::query("SELECT id FROM public.users WHERE id=$1 FOR UPDATE")
        .bind(user)
        .fetch_one(&mut *thumbnail)
        .await?;
    let locking = lock_directory_room(&mut admission, InferenceOrigin::Conversation { round_id });
    tokio::pin!(locking);
    tokio::select! {
        result = &mut locking => panic!("Expected to wait for the requester, got {result:?}"),
        blocked = wait_for_lock(&mut thumbnail, pid) => blocked?,
    }
    let read_room = "SELECT id FROM public.messenger_rooms WHERE id=$1 FOR SHARE SKIP LOCKED";
    sqlx::query(read_room)
        .bind(room)
        .fetch_one(&mut *thumbnail)
        .await?;
    thumbnail.rollback().await?;
    locking.await.unwrap();
    assert!(
        sqlx::query(read_room)
            .bind(room)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_chat_process_inputs_only_launch_the_assessed_dossier()
-> Result<(), Box<dyn std::error::Error>> {
    Box::pin(process_inputs_journey()).await
}

async fn process_inputs_journey() -> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_string());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let signing = params::auth_key(&pool, &key).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("chat-process-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','LLM_CALL_ACCESS','LLM_API_ACCESS','PROCESS_LAUNCH')").bind(role).execute(&pool).await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('process','Process','','{}'),('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    let shutdown = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/chat/rooms", listener.local_addr()?);
    let router = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(key.clone()),
        shutdown: shutdown.clone(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    // An approval-gated action is discoverable, but preparation alone must
    // never schedule it. Only the enabled scenario requests an immediate start.
    for policy in ["disabled", "ask", "enabled"] {
        let enabled = policy == "enabled";
        let room = Uuid::new_v4();
        let code = format!("local-{}", room.simple());
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/v1", upstream.local_addr()?);
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let workflow = code.clone();
        let app=Router::new().route("/v1/chat/completions",post(move |Json(request):Json<Value>|{
      let calls=calls.clone();
      let workflow=workflow.clone();
      async move{
       let model="chat-fixture-model";
       let turn=calls.fetch_add(1,Ordering::SeqCst);
       if turn==1{
         assert!(request["messages"].to_string().contains("amount 17"));
         assert!(!request["tools"].as_array().is_some_and(|v|!v.is_empty()));
         return worker::tests::stream_answer(model,r#"{"action":"collect","launch_requested":true,"single_launch":true,"values":{"amount":17}}"#).into_response()
       }
       let tools=request["tools"].as_array().unwrap();
       assert!(tools.iter().any(|t|t["function"]["name"]=="process_prepare"));
       assert_eq!(tools.iter().any(|t|t["function"]["name"]=="process_start_conversation"),policy != "disabled");
       if turn==2+usize::from(enabled){return worker::tests::stream_answer(model,"<p>Processed.</p>").into_response()}
       let name=if turn==0{"process_prepare"}else{"process_start_conversation"};
       let chunk=json!({"id":"prepare","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":format!("call_{turn}"),"type":"function",
          "function":{"name":name,"arguments":json!({"workflow_id":workflow}).to_string()}}]},"finish_reason":null}]});
       let end=json!({"id":"prepare","object":"chat.completion.chunk","created":1,"model":model,
         "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
       ([("content-type","text/event-stream")],format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n")).into_response()
      }
   }));
        let provider = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
        let (user, email) = new_user(&pool, &code).await;
        sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await?;
        let (agent, _, _, _) = create_room(&pool, room, user, &endpoint).await;
        let account:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='process' RETURNING id").bind(agent).fetch_one(&pool).await?;
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
                     VALUES($1,'process_start_conversation',$2,$3)")
            .bind(account)
            .bind(policy != "disabled")
            .bind(policy)
            .execute(&pool)
            .await?;
        sqlx::query("WITH sharing AS (INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
   INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
   SELECT $1,s.id,$2,'Synthetic live process',$2,$3,c.id,'process' FROM sharing c CROSS JOIN public.services s WHERE s.code='galaris'")
   .bind(agent).bind(&code).bind(BPMN).execute(&pool).await?;
        let bearer = token(user, &email, role, &signing);
        let (status,result)=send(client,&format!("{base}/{room}/messages"),Some(&bearer),
   &json!({"client_message_id":Uuid::new_v4(),"text":"Launch the local process once with amount 17.","expected_deep":false})).await;
        assert_eq!(status, StatusCode::CREATED, "{result:?}");
        let (round, id) = queued(&pool, room).await;
        if enabled {
            requester_before_room(&pool, room, user, round).await?;
        }
        // The parent no longer executes a nested inference on its own stack.
        // Start the queue after admission so the round cannot finish before queued().
        let stop = shutdown.child_token();
        let runner = tokio::spawn(Box::pin(worker::serve(pool.clone(), Some(key.clone()), stop.clone())));
        let status = timeout(Duration::from_secs(20), async {
            loop {
                let state: String = sqlx::query_scalar(
                    "SELECT status::text FROM public.llm_inferences WHERE id=$1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
                if !matches!(state.as_str(), "queued" | "running" | "prepared") {
                    break state;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        stop.cancel();
        runner.await?;
        assert_eq!(status, "completed");
        let (assessment, request, proof, answer): (Uuid, Value, Value, Value) = sqlx::query_as(
            "SELECT i.id,i.request,i.authority->'origin_claim',a.result
             FROM public.llm_inferences i
             JOIN public.llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
             WHERE i.authority->>'source_kind'='conversation_process_inputs'
               AND i.authority->'source_id'=to_jsonb($1::uuid) AND i.status='completed'",
        )
        .bind(round)
        .fetch_one(&pool)
        .await?;
        assert!(request["run_file"].is_string() && answer["run_file"].is_string());
        assert!(request.get("prompt").is_none() && answer.get("structured_output").is_none());
        assert_eq!(proof["parent"], json!(id));
        assert!(!proof.to_string().contains(&code));
        let store = crate::app::inference::store::InferenceStore::new(pool.clone());
        assert!(!store.can_access(assessment, Some(user), None).await?);
        let launches=sqlx::query_as::<_,(String,Value,bool)>("SELECT r.status,r.input,EXISTS(SELECT FROM public.process_start_jobs j WHERE j.run_id=r.id)
     FROM public.process_runs r JOIN public.conversation_process_links l ON l.process_run_id=r.id WHERE l.round_id=$1").bind(round).fetch_all(&pool).await?;
        assert_eq!(
            launches,
            vec![(
                if enabled {
                    "queued".to_owned()
                } else {
                    "waiting".to_owned()
                },
                json!({"amount":{"type":"int","value":17}}),
                enabled
            )],
            "calls={}",
            count.load(Ordering::SeqCst)
        );
        assert_eq!(count.load(Ordering::SeqCst), 3 + usize::from(enabled));
        assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.conversation_round_messages WHERE round_id=$1 AND role='output')").bind(round).fetch_one(&pool).await?);
        if enabled {
            // Recreate the final Chat turn just before its input is consumed.
            // A worker must still be able to lock the committed run when the
            // turn holds the room and has verified its launch receipt.
            let mut chat = pool.begin().await?;
            sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR NO KEY UPDATE")
                .bind(room)
                .execute(&mut *chat)
                .await?;
            sqlx::query("UPDATE conversation_round_messages SET consumed_at=NULL WHERE round_id=$1 AND role='input'")
                .bind(round).execute(&mut *chat).await?;
            let run: Uuid = sqlx::query_scalar(
                "SELECT process_run_id FROM conversation_process_links WHERE round_id=$1",
            )
            .bind(round)
            .fetch_one(&mut *chat)
            .await?;
            let prepared = Box::pin(crate::app::process::mcp::preparation::inputs(
                &mut chat,
                agent,
                user,
                room,
                round,
                json!({"workflow_id":code}),
            ))
            .await?;
            Box::pin(prepared.verify(&mut chat, true, &json!({"run_id":run}))).await?;
            assert!(
                Box::pin(prepared.verify(&mut chat, true, &json!({"run_id":Uuid::new_v4()}))).await
                    .is_err()
            );
            // An editor save cannot change the contract of an admitted run,
            // including when the original Chat receipt is replayed.
            sqlx::query("UPDATE process_definitions SET revision=revision+1,label='Later edition' WHERE code=$1")
                .bind(&code).execute(&mut *chat).await?;
            let replay = Box::pin(crate::app::process::mcp::preparation::inputs(
                &mut chat,
                agent,
                user,
                room,
                round,
                json!({"workflow_id":code}),
            ))
            .await?;
            assert_eq!(replay.prompt, prepared.prompt);
            Box::pin(replay.verify(&mut chat, true, &json!({"run_id":run}))).await?;
            let mut worker = pool.begin().await?;
            sqlx::query("SELECT id FROM process_runs WHERE id=$1 FOR UPDATE NOWAIT")
                .bind(run)
                .fetch_one(&mut *worker)
                .await?;
            worker.rollback().await?;
            sqlx::query("UPDATE process_definitions SET archived=true WHERE code=$1")
                .bind(&code)
                .execute(&mut *chat)
                .await?;
            assert!(matches!(
                Box::pin(crate::app::process::mcp::preparation::inputs(
                    &mut chat,
                    agent,
                    user,
                    room,
                    round,
                    json!({"workflow_id":code}),
                ))
                .await,
                Err(crate::app::process::capabilities::CapabilityError::Forbidden)
            ));
            chat.rollback().await?;
        } else if policy == "disabled" {
            // Read the dossier, release all locks during inference, then
            // race its answer against a manual correction in another request.
            let mut first = pool.begin().await?;
            sqlx::query("UPDATE conversation_round_messages SET consumed_at=NULL WHERE round_id=$1 AND role='input'")
                .bind(round).execute(&mut *first).await?;
            let run: Uuid = sqlx::query_scalar(
                "SELECT process_run_id FROM conversation_process_links WHERE round_id=$1",
            )
            .bind(round)
            .fetch_one(&mut *first)
            .await?;
            let old = Box::pin(crate::app::process::mcp::preparation::inputs(
                &mut first,
                agent,
                user,
                room,
                round,
                json!({"workflow_id":code}),
            ))
            .await?;
            first.rollback().await?;

            let mut next = pool.begin().await?;
            sqlx::query("UPDATE conversation_round_messages SET consumed_at=NULL WHERE round_id=$1 AND role='input'")
                .bind(round).execute(&mut *next).await?;
            let manual = json!({"amount":{"type":"int","value":0}});
            let revision: i32 = sqlx::query_scalar("UPDATE process_runs SET input=$2,data=$2,
                data_revision=data_revision+1,launch_snapshot=jsonb_set(launch_snapshot,'{input}',$2)
                WHERE id=$1 AND status='waiting' RETURNING data_revision")
                .bind(run).bind(&manual).fetch_one(&mut *next).await?;
            let current = Box::pin(crate::app::process::mcp::preparation::inputs(
                &mut next,
                agent,
                user,
                room,
                round,
                json!({"workflow_id":code}),
            ))
            .await?;
            let prompt: Value = serde_json::from_str(&current.prompt)?;
            assert_ne!(old.prompt, current.prompt);
            assert_eq!(prompt["known_values"], manual);
            assert_eq!(prompt["current_run_revision"], revision);
            let late = json!({"action":"collect","launch_requested":true,"single_launch":true,"values":{"amount":17}});
            assert!(matches!(
                Box::pin(old.apply(&mut next, &late, &Default::default())).await,
                Err(crate::app::process::capabilities::CapabilityError::Forbidden)
            ));
            let persisted: (Value, i32, bool) = sqlx::query_as("SELECT input,data_revision,
                EXISTS(SELECT FROM process_start_jobs WHERE run_id=$1) FROM process_runs WHERE id=$1")
                .bind(run).fetch_one(&mut *next).await?;
            assert_eq!(persisted, (manual, revision, false));
            next.rollback().await?;
        }
        provider.abort();
    }
    // A human Process reply must reach the Chat interpreter. The Work
    // clarification handler cannot own or consume this interaction.
    let room = Uuid::new_v4();
    let (user, email) = new_user(&pool, &format!("reply-{}", room.simple())).await;
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&pool)
        .await?;
    let (agent, connection, service, _) =
        create_room(&pool, room, user, "http://127.0.0.1:99/v1").await;
    let interaction = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,title,body,options,metadata,free_text)
     VALUES($1,$2,'process_human_activity',$3,$4,$5,$6,$7,'Review','Instructions','[]',$8,true)")
     .bind(interaction).bind(interaction.simple().to_string()[..10].to_ascii_uppercase()).bind(agent).bind(connection).bind(service).bind(room.to_string()).bind(format!("user:{user}"))
     .bind(json!({"interpretation_required":true,"assigned_user_id":user,"attempt_id":Uuid::new_v4(),"run_id":Uuid::new_v4()})).execute(&pool).await?;
    let bearer = token(user, &email, role, &signing);
    let (status,result)=send(client,&format!("{base}/{room}/messages"),Some(&bearer),
        &json!({"client_message_id":Uuid::new_v4(),"text":"The answer is 14.","expected_deep":false})).await;
    assert_eq!(status, StatusCode::CREATED, "{result:?}");
    let _ = queued(&pool, room).await;
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM public.messenger_interactions WHERE id=$1"
        )
        .bind(interaction)
        .fetch_one(&pool)
        .await?,
        "PENDING"
    );
    server.abort();
    Ok(())
}
