use super::*;
use crate::app::llm::{embedded_anthropic::fixture, fixture_catalog::with_catalog_slot};
use crate::app::{
    llm::worker, process::mcp::change, services::native_capabilities::ProcessChange,
    work::native_text,
};
use axum::{Json, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_process_work_admission_keeps_one_assigned_activity()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = disposable_database().await;
    for (ask, with_rest, deliver) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
        (false, true, true),
    ] {
        let exercise = Box::pin(activity(pool.clone(), ask, with_rest, deliver));
        with_catalog_slot(&pool, "anthropic-api", exercise).await?;
    }
    Ok(())
}

async fn activity(
    pool: PgPool,
    ask: bool,
    with_rest: bool,
    deliver: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("work-{marker}"), Some("PROCESS_LAUNCH")).await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic process Work integration key"),
        false,
    )?);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let app = Router::new()
        .route("/v1/messages/count_tokens", post(fixture::count_tokens))
        .route(
            "/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let calls = calls.clone();
                async move {
                    assert_eq!(headers["x-api-key"], fixture::SECRET);
                    assert_eq!(body["model"], fixture::EXECUTOR);
                    let turn = calls.fetch_add(1, Ordering::SeqCst);
                    let tools = body["tools"].as_array().expect("activity tools");
                    // After a human answer the worker issues a new, scoped turn.
                    let prefix = if ask && turn > 0 {
                        ""
                    } else {
                        "mcp__galaris__"
                    };
                    let complete = format!("{prefix}process_activity_complete");
                    let question = format!("{prefix}process_activity_question");
                    assert!(tools.iter().all(
                            |tool| tool["name"] == complete || ask && tool["name"] == question
                        ));
                    assert_eq!(tools.len(), 1 + usize::from(ask));
                    if ask && turn == 0 {
                        return fixture::propose(
                            fixture::EXECUTOR,
                            turn,
                            &question,
                            json!({"question":"How much?","variables":["amount"]}),
                        );
                    }
                    if turn == usize::from(ask) {
                        if ask {
                            assert!(body["messages"].to_string().contains("How much?"));
                        }
                        return fixture::propose(
                            fixture::EXECUTOR,
                            turn,
                            &complete,
                            json!({"output":{"amount":14}}),
                        );
                    }
                    assert!(body["messages"].to_string().contains("accepted"));
                    fixture::answer(
                        fixture::EXECUTOR,
                        turn,
                        "<p>The activity has been completed.</p>",
                    )
                }
            }),
        );
    let effects = Arc::new(AtomicUsize::new(0));
    let observed = effects.clone();
    let app = app.route(
        "/v1/lookup",
        post(move |Json(body): Json<Value>| async move {
            if body == json!({"initial":14}) {
                assert!(deliver);
                observed.fetch_add(1, Ordering::SeqCst);
                return Json(json!({"amount":16}));
            }
            assert!(with_rest);
            assert_eq!(body, json!({"initial":10}));
            observed.fetch_add(1, Ordering::SeqCst);
            Json(json!({"amount":12}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    sqlx::query("WITH provider AS(
        INSERT INTO public.llm_providers(name,catalog_code,base_url,max_concurrent_calls,user_id,api_key)
        VALUES($1,'anthropic-api',$2,2,$3,$5) RETURNING id),
        model AS(INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        SELECT id,$1,$6,'Synthetic activity',1000,2000 FROM provider RETURNING id),
        profile AS(INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
        SELECT $1,'Synthetic activity',now(),now(),id FROM model RETURNING id)
        UPDATE public.agents SET agent_driver='internal',profile_id=profile.id FROM profile WHERE agents.id=$4")
        .bind(format!("activity-{marker}")).bind(&endpoint).bind(owner.id).bind(agent)
        .bind(key.encrypt(fixture::SECRET)).bind(fixture::EXECUTOR).execute(&pool).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('process','Process','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
    sqlx::query("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='process'").bind(agent).execute(&pool).await?;
    if ask {
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(&pool).await?;
        sqlx::query("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='chat'").bind(agent).execute(&pool).await?;
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CHAT_SEND'").bind(owner.role).execute(&pool).await?;
    }
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
 <process id="Process" isExecutable="true">
 <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
 "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}</g:workflow></extensionElements>
 <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
 <task id="Check" name="Check"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["amount"]}</g:variables>
 <g:config>{"prompt":"Add two to the amount"}</g:config></extensionElements></task>
 <endEvent id="Done"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
 <sequenceFlow id="Review" sourceRef="Start" targetRef="Check"/>
 <sequenceFlow id="Finish" sourceRef="Check" targetRef="Done"/>
 </process></definitions>"#;
    let xml = if with_rest || deliver {
        let code = format!("lookup_{marker}");
        sqlx::query("WITH s AS (INSERT INTO services(code,label,description,connection_schema,rest_config)
            VALUES($1,$1,'','{}',$2) RETURNING id)
            INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s")
            .bind(&code).bind(json!({"base_url":endpoint})).bind(agent).execute(&pool).await?;
        let xml = if deliver {
            xml.replace(r#"<sequenceFlow id="Finish" sourceRef="Check" targetRef="Done"/>"#,
            &r#"<serviceTask id="Deliver"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["amount"]}</g:variables>
                    <g:config>{"activity_kind":"rest","service_code":"fixture","request":{"method":"POST","path":"lookup",
                    "json_body":{"initial":{"$expr":"input.amount"}}},"external_output":{"amount":{"$expr":"result.body.amount"}}}</g:config>
                    </extensionElements></serviceTask>
                    <sequenceFlow id="Send" sourceRef="Check" targetRef="Deliver"/>
                    <sequenceFlow id="Finish" sourceRef="Deliver" targetRef="Done"/>"#.replace("fixture",&code))
        } else {
            xml.to_owned()
        };
        if !with_rest {
            xml
        } else {
            xml.replace(r#""value":12"#,r#""value":10"#)
            .replace(r#"<sequenceFlow id="Review" sourceRef="Start" targetRef="Check"/>"#,
                &r#"<serviceTask id="Lookup"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["amount"]}</g:variables>
                    <g:config>{"activity_kind":"rest","service_code":"fixture","request":{"method":"POST","path":"lookup",
                    "json_body":{"initial":{"$expr":"input.amount"}}},"external_output":{"amount":{"$expr":"result.body.amount"}}}</g:config>
                    </extensionElements></serviceTask>
                    <sequenceFlow id="Fetch" sourceRef="Start" targetRef="Lookup"/>
                    <sequenceFlow id="Review" sourceRef="Lookup" targetRef="Check"/>"#.replace("fixture",&code))
        }
    } else {
        xml.to_owned()
    };
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(xml)
        .execute(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    let op = ProcessChange::Start;
    let operation = Uuid::new_v4();
    let args =
        json!({"workflow_id":format!("realtime-process-{marker}"),"idempotency_key":operation});
    assert!(
        change::snapshot(&mut tx, agent, "usage", op, &args, operation, Some(&key))
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'").bind(owner.role).execute(&mut *tx).await?;
    let before = change::snapshot(&mut tx, agent, "usage", op, &args, operation, Some(&key))
        .await
        .expect("admit Process after granting Work access");
    let result = change::apply(
        &mut tx,
        owner.id,
        op,
        &args,
        &before,
        None,
        operation,
        Some(&key),
    )
    .await?;
    let run: Uuid = serde_json::from_value(result["run_id"].clone())?;
    tx.commit().await?;
    if with_rest {
        let attempt: Uuid = sqlx::query_scalar(
            "SELECT a.id FROM process_node_attempts a JOIN process_node_runs n
            ON n.id=a.node_run_id WHERE n.run_id=$1 AND a.status='rest_ready'",
        )
        .bind(run)
        .fetch_one(&pool)
        .await?;
        assert!(!scheduled_worker::step_selected(&pool, Some(&key), Some(run)).await?);
        for _ in 0..3 {
            crate::app::process::rest_activities::step(&pool, attempt, Some(&key)).await?;
        }
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(scheduled_worker::step_selected(&pool, Some(&key), Some(run)).await?);
        let amount:i32=sqlx::query_scalar("SELECT (a.input#>>'{amount,value}')::int FROM process_node_attempts a
            JOIN process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND n.node_key='Check'")
            .bind(run).fetch_one(&pool).await?;
        assert_eq!(amount, 12);
    } else if deliver {
        assert!(scheduled_worker::step_selected(&pool, Some(&key), Some(run)).await?);
    } else {
        for _ in 0..3 {
            assert!(Box::pin(scheduled_worker::step_with_key(&pool, Some(&key))).await?)
        }
    }
    let rows:Vec<Uuid>=sqlx::query_scalar("SELECT a.work_id FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND a.status='accepted'").bind(run).fetch_all(&pool).await?;
    assert_eq!(rows.len(), 1);
    let stop = CancellationToken::new();
    let gateway = fixture::gateway(&pool, &key, &stop).await?;
    let work = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        stop.clone(),
    ));
    let model = tokio::spawn(worker::serve(pool.clone(), Some(key.clone()), stop.clone()));
    let mut final_state = None;
    let mut replied = false;
    for _ in 0..150 {
        if ask && !replied {
            replied = Box::pin(answer(&pool, rows[0], agent, owner.id, owner.role)).await?;
        }
        Box::pin(scheduled_worker::step_with_key(&pool, Some(&key))).await?;
        if deliver {
            let attempt:Option<Uuid>=sqlx::query_scalar("SELECT a.id FROM process_node_attempts a JOIN process_node_runs n
                ON n.id=a.node_run_id WHERE n.run_id=$1 AND n.node_key='Deliver' AND n.status='waiting'")
                .bind(run).fetch_optional(&pool).await?;
            if let Some(attempt) = attempt {
                crate::app::process::rest_activities::step(&pool, attempt, Some(&key)).await?;
            }
        }
        final_state=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('status',status,'output',output,'error',error_code) FROM public.process_runs WHERE id=$1 AND status IN ('error','success')").bind(run).fetch_optional(&pool).await?;
        if final_state.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await
    }
    stop.cancel();
    work.await?;
    model.await?;
    server.abort();
    gateway.abort();
    let _ = gateway.await;
    assert_eq!(ask, replied, "final state {final_state:?}");
    assert_eq!(
        final_state.as_ref().unwrap()["output"]["amount"]["value"],
        if deliver { 16 } else { 14 },
        "{final_state:?}"
    );
    assert_eq!(
        effects.load(Ordering::SeqCst),
        usize::from(with_rest) + usize::from(deliver)
    );
    assert_eq!(count.load(Ordering::SeqCst), 2 + usize::from(ask));
    if ask {
        native_text::input::assert_answered_run(&pool, rows[0], 3).await?;
    }
    Ok(())
}

async fn answer(
    pool: &sqlx::PgPool,
    work: Uuid,
    agent: i32,
    user: i32,
    role: i32,
) -> Result<bool, Box<dyn std::error::Error>> {
    let Some((room,reference,no_lease))=sqlx::query_as::<_,(Uuid,String,bool)>("SELECT i.room_id::uuid,i.reference,w.lease_token IS NULL AND w.paused
  FROM public.messenger_interactions i JOIN public.work w ON w.data#>'{input_request,key}'=to_jsonb(i.id)
  WHERE w.id=$1 AND w.status='DISPATCH' AND i.status='PENDING'").bind(work).fetch_optional(pool).await? else{return Ok(false)};
    assert!(no_lease);
    Box::pin(crate::app::messenger::process_choices::reminders::tests::process(pool, room, role))
        .await;
    submit(pool, agent, user, room, reference, json!({"amount":14})).await
}

pub(super) async fn submit(
    pool: &sqlx::PgPool,
    agent: i32,
    user: i32,
    room: Uuid,
    reference: String,
    output: Value,
) -> Result<bool, Box<dyn std::error::Error>> {
    use crate::app::{messenger::process_choices::Participant, process::mcp::reply::respond};
    let mut tx = pool.begin().await?;
    let participant = Participant::lock(&mut tx, agent, user, room).await?;
    let round = Uuid::new_v4();
    let message:Uuid=sqlx::query_scalar("INSERT INTO public.messenger_messages(id,messenger_room_id,connection_id,service_id,remote_message_id,direction,platform,user_id,requester_user_id,messenger_user_id,sender_messenger_user_id,text,status)
 SELECT gen_random_uuid(),r.id,r.connection_id,u.service_id,$3,'inbound','internal',u.external_id,$2,u.id,u.id,'14','admitted'
 FROM public.messenger_rooms r JOIN public.messenger_users u ON u.galaris_user_id=$2 AND u.external_id='user:'||$2::integer::text
 JOIN public.connections c ON r.connection_id=c.id AND c.service_id=u.service_id WHERE r.id=$1 RETURNING id")
 .bind(room).bind(user).bind(round.to_string()).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,status,lease_token,lease_expires_at,attempt_count)
 VALUES($1,$2,$3,'RUNNING',gen_random_uuid(),clock_timestamp()+interval '10 minutes',1)").bind(round).bind(room).bind(user).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence) VALUES($1,$2,'input',1)").bind(round).bind(message).execute(&mut *tx).await?;
    let mut args = json!({"reference":reference,"output":{"amount":"wrong"}});
    assert!(
        respond(
            &mut tx,
            &participant,
            Some(round),
            args.as_object().unwrap()
        )
        .await
        .is_err()
    );
    args["output"] = output;
    for expected in [true, false] {
        let result = respond(
            &mut tx,
            &participant,
            Some(round),
            args.as_object().unwrap(),
        )
        .await?;
        assert_eq!(result["applied"], expected);
    }
    tx.commit().await?;
    Ok(true)
}
