use super::super::*;
use crate::app::inference::worker;
use crate::{
    app::inference::{
        contracts::InferenceRequest,
        structured_output::{StructuredMode, StructuredOutputSpec},
    },
    core::{database, settings::Settings},
};
use axum::{Json, Router, extract::State, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_inference_historical_owned() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                |State(calls): State<Arc<AtomicUsize>>, Json(body): Json<Value>| async move {
                    assert_eq!(body["model"], "frozen-model");
                    let index = calls.fetch_add(1, Ordering::SeqCst);
                    worker::tests::stream_answer(
                        "frozen-model",
                        if index == 2 {
                            r#"{"route":"END","language":"fr"}"#
                        } else {
                            "Synthetic answer"
                        },
                    )
                },
            ),
        )
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id")
        .bind(format!("Frozen fixture {}",Uuid::new_v4())).bind(base).fetch_one(&pool).await.unwrap();
    let llm:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'frozen-model','Frozen fixture',1000,2000) RETURNING id")
        .bind(provider).bind(format!("frozen-{}",Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    let owner:i32=sqlx::query_scalar("INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id")
        .bind(format!("historical-{}@example.invalid",Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    let authority = json!({"requester_user_id":owner,"source_kind":null,"source_id":null,"messenger_origin":false,"api_token_label":"fixture"});
    let mut request = json!({"llm_id":llm,"prompt":"Synthetic request","purpose":"test.history","work_id":null,"agent_id":null,
        "parameters":{"max_tokens":40,"top_p":0.8},"model_field":null,"agent_run_id":null,"request_limit":3,"system_prompt":"",
        "process_run_id":null,"schema_version":"galaris.text-inference-request/v1","correlation_ref":"example","deadline_seconds":45.0,
        "profile_fallback":null,"reasoning_effort":"low","conversation_round_id":null,"allow_profile_fallback":true,
        "profile_fallback_llm_id":null,"profile_fallback_resolved":true,"count_tokens_before_request":false,"profile_fallback_reasoning_effort":null});
    use InferenceAction::*;
    for (action, unsupported) in [
        (Start, true),
        (Start, false),
        (Resume, false),
        (Replay, false),
    ] {
        if !unsupported {
            request["parameters"] = json!({"max_tokens":40});
            request["reasoning_effort"] = Value::Null;
        }
        let id = Uuid::new_v4();
        if action == Replay {
            request["schema_version"] = json!("galaris.structured-inference-request/v1");
            request["output"] = json!(
                StructuredOutputSpec::specification(
                    "galaris.dispatcher.conversation/v2",
                    StructuredMode::Prompted,
                    Default::default()
                )
                .unwrap()
            );
            request["output_retries"] = json!(1);
        }
        let mut tx = pool.begin().await.unwrap();
        insert_operation(
            &mut tx,
            id,
            &request,
            &authority,
            Some(owner),
            Some(45.0),
            None,
            None,
            InferenceState::Prepared,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        if action != Start {
            store
                .command_owned(id, Pause, Uuid::new_v4(), None, Some((owner, None)))
                .await
                .unwrap();
        }
        let before = store.read(id).await.unwrap();
        assert_eq!(before.request, request);
        let cmd = Uuid::new_v4();
        let rev = Some(before.revision);
        assert!(
            store
                .command_owned(id, action, cmd, rev, Some((owner + 1, None)))
                .await
                .is_err()
        );
        assert!(
            store
                .command_owned(
                    id,
                    action,
                    cmd,
                    Some(before.revision + 1),
                    Some((owner, None))
                )
                .await
                .is_err()
        );
        assert!(store.command(id, action, cmd, rev).await.is_err());
        assert_eq!(store.read(id).await.unwrap().request, request);
        let submit = || store.command_owned(id, action, cmd, rev, Some((owner, None)));
        let (one, two) = tokio::join!(submit(), submit());
        let target = one.unwrap().replay_id.unwrap_or(id);
        assert_eq!(target, two.unwrap().replay_id.unwrap_or(id));
        let after = store.read(target).await.unwrap();
        assert_eq!(after.status, InferenceState::Queued);
        assert_eq!(after.attempts.len(), if action == Resume { 2 } else { 1 });
        assert_eq!(after.cost, 0.0);
        if action == Replay {
            assert_ne!(target, id);
            assert_eq!(store.read(id).await.unwrap().request, request);
            assert_eq!(after.replay_of_id, Some(id));
        } else {
            assert_eq!(after.deadline_at, before.deadline_at);
        }
        if action == Resume {
            assert_eq!(before.attempts[0].result, after.attempts[0].result);
        }
        let op = load_operation(&mut *pool.acquire().await.unwrap(), target)
            .await
            .unwrap();
        let admitted = op.authority().unwrap();
        assert_eq!(op.request["api_request"], request);
        assert!(admitted.authenticated_direct);
        assert_eq!(admitted.requester_user_id, Some(owner));
        assert_eq!(admitted.api_token_label.as_deref(), Some("fixture"));
        let frozen: InferenceRequest = serde_json::from_value(op.request).unwrap();
        assert_eq!(frozen.run_id, target);
        assert_eq!(frozen.parameters.max_output_tokens, Some(40));
        if unsupported {
            assert_eq!(frozen.parameters.additional["reasoning_effort"], "low");
            assert_eq!(frozen.parameters.top_p, Some(0.8));
        }
        let initial = calls.load(Ordering::SeqCst);
        let stop = CancellationToken::new();
        let execute = || worker::execute(target, &store, &pool, None, &stop);
        let (one, two) = tokio::join!(execute(), execute());
        one.unwrap();
        two.unwrap();
        let done = store.read(target).await.unwrap();
        if unsupported {
            assert_eq!(done.status, InferenceState::Failed);
            assert_eq!(done.cost, 0.0);
            assert!(done.attempts[0].call_ids.is_empty());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            continue;
        }
        assert_eq!(done.status, InferenceState::Completed, "{done:?}");
        let last = done.attempts.last().unwrap();
        assert_eq!(last.call_ids.len(), 1);
        if action == Replay {
            assert_eq!(
                last.result.as_ref().unwrap()["structured_output"]["route"],
                "END"
            );
        }
        assert!((done.cost - 0.013).abs() < 1e-8);
        submit().await.unwrap();
        execute().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), initial + 1);
    }
    for (field, invalid) in [
        ("parameters", json!({"api_key":"not-a-credential"})),
        ("work_id", json!(Uuid::new_v4())),
        (
            "output",
            json!({"contract":"galaris.dispatcher.conversation/v2","mode":"prompted","json_schema":{}}),
        ),
        (
            "schema_version",
            json!("galaris.protocol-inference-request/v1"),
        ),
    ] {
        let id = Uuid::new_v4();
        let mut rejected = request.clone();
        rejected[field] = invalid;
        let mut tx = pool.begin().await.unwrap();
        insert_operation(
            &mut tx,
            id,
            &rejected,
            &authority,
            Some(owner),
            Some(45.0),
            None,
            None,
            InferenceState::Prepared,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(
            store
                .command_owned(id, Start, Uuid::new_v4(), None, Some((owner, None)))
                .await
                .is_err()
        );
        let preserved = store.read(id).await.unwrap();
        assert_eq!(preserved.request, rejected);
        assert_eq!(preserved.status, InferenceState::Prepared);
        assert_eq!(preserved.revision, 1);
        assert_eq!(preserved.cost, 0.0);
    }
    // The owner could send this request before handing the agent over.
    // A transfer while the request waits for the worker must still win.
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Fixture','N') RETURNING id)
        INSERT INTO agents(user_id,title_id,first_name,last_name,code)
        SELECT $1,id,'Synthetic','Assistant',$2 FROM title RETURNING id",
    )
    .bind(owner)
    .bind(format!("historical-{}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    request["agent_id"] = json!(agent);
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    insert_operation(
        &mut tx,
        id,
        &request,
        &authority,
        Some(owner),
        Some(45.0),
        None,
        None,
        InferenceState::Prepared,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    store
        .command_owned(id, Start, Uuid::new_v4(), None, Some((owner, None)))
        .await
        .unwrap();
    sqlx::query("WITH new_owner AS (INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id)
        UPDATE agents SET user_id=(SELECT id FROM new_owner) WHERE id=$2")
        .bind(format!("transfer-{}@example.invalid",Uuid::new_v4())).bind(agent).execute(&pool).await.unwrap();
    worker::execute(id, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let refused = store.read(id).await.unwrap();
    assert_eq!(refused.status, InferenceState::Failed);
    assert!(refused.attempts[0].call_ids.is_empty());
    assert_eq!(refused.cost, 0.0);
    server.abort();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_inference_historical_owned_expiry() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let store = InferenceStore::new(pool.clone());
    let owner:i32=sqlx::query_scalar("INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',TRUE) RETURNING id")
        .bind(format!("expiry-{}@example.invalid",Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    let authority = json!({"requester_user_id":owner,"source_kind":null,"source_id":null,"messenger_origin":false,"api_token_label":null});
    let request = json!({"llm_id":10,"prompt":"Synthetic request","purpose":"test.history","parameters":{},
        "schema_version":"galaris.text-inference-request/v1","profile_fallback_resolved":true,"allow_profile_fallback":false});
    // Older, externally stored Responses cannot be adopted. They must not
    // monopolize the first cleanup page and strand the expired requests below.
    let remote = json!({"schema_version":"galaris.protocol-inference-request/v1","purpose":"",
        "llm_id":10,"protocol":"responses","body":{"input":"Synthetic request","store":true},
        "parameters":{},"managed_runtime_request":false,"sdk_request":false,
        "unwrap_deferred_tools":false,"preserve_message_history":false});
    sqlx::query("WITH blocked AS (
        INSERT INTO llm_inferences(id,request,requester_user_id,authority,status,generation,revision,event_sequence,created_at)
        SELECT gen_random_uuid(),$1,$2,$3,'running',1,1,0,now()-interval '2 hours'
        FROM generate_series(1,100) RETURNING id)
        INSERT INTO llm_inference_attempts(id,inference_id,number,status,lease_token,started_at,lease_expires_at)
        SELECT gen_random_uuid(),id,1,'running',gen_random_uuid(),now()-interval '2 hours',now()-interval '1 hour' FROM blocked")
        .bind(remote).bind(owner).bind(&authority).execute(&pool).await.unwrap();
    for with_call in [false, true] {
        let id = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        insert_operation(
            &mut tx,
            id,
            &request,
            &authority,
            Some(owner),
            None,
            None,
            None,
            InferenceState::Running,
        )
        .await
        .unwrap();
        let attempt: Uuid = sqlx::query_scalar(
            "UPDATE llm_inference_attempts SET lease_token=gen_random_uuid(),started_at=now(),
            lease_expires_at=now()+interval '60 seconds' WHERE inference_id=$1 RETURNING id",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let call = Uuid::new_v4();
        if with_call {
            sqlx::query("INSERT INTO llm_calls(id,inference_attempt_id,requester_user_id,started_at,created_at,updated_at,status,provider_name,
                effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,
                usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,cost)
                VALUES($1,$2,$3,now(),now(),now(),'running','Fixture','model','model',true,'[]','Synthetic request','','','','[]',
                       '{}',3,2,5,0,0,0,0,0.015)").bind(call).bind(attempt).bind(owner).execute(&mut *tx).await.unwrap();
            sqlx::query("UPDATE llm_inferences SET event_sequence=2 WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("INSERT INTO llm_call_events(id,call_id,sequence,inference_id,inference_sequence,payload,created_at)
                VALUES(gen_random_uuid(),$1,0,$2,1,$3,now()),(gen_random_uuid(),$1,1,$2,2,$4,now())")
                .bind(call).bind(id).bind(json!({"kind":"request","request":request})).bind(json!({"kind":"message","message":{"type":"text","content":"Partial text"}})).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        assert!(
            store
                .command_owned(
                    id,
                    InferenceAction::Replay,
                    Uuid::new_v4(),
                    None,
                    Some((owner, None))
                )
                .await
                .is_err()
        );
        store.recover_expired().await.unwrap();
        assert_eq!(
            store.read(id).await.unwrap().status,
            InferenceState::Running
        );
        sqlx::query("UPDATE llm_inference_attempts SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
            .bind(attempt).execute(&pool).await.unwrap();
        InferenceStore::for_pilot(pool.clone())
            .recover_expired()
            .await
            .unwrap();
        assert_eq!(
            store.read(id).await.unwrap().status,
            InferenceState::Running
        );
        let (one, two) = tokio::join!(store.recover_expired(), store.recover_expired());
        assert_eq!(one.unwrap() + two.unwrap(), 1);
        let interrupted = store.read(id).await.unwrap();
        assert_eq!(interrupted.status, InferenceState::Interrupted);
        assert_eq!(interrupted.request, request);
        let resume = store
            .command_owned(
                id,
                InferenceAction::Resume,
                Uuid::new_v4(),
                None,
                Some((owner, None)),
            )
            .await;
        if with_call {
            assert!(resume.is_err());
            assert!(
                store
                    .command_owned(
                        id,
                        InferenceAction::Replay,
                        Uuid::new_v4(),
                        None,
                        Some((owner, None))
                    )
                    .await
                    .is_err()
            );
            let result = interrupted.attempts[0].result.as_ref().unwrap();
            assert_eq!(result["metadata"]["provider_outcome"], "unknown");
            assert_eq!(result["result"], "Partial text");
            assert!((interrupted.cost - 0.015).abs() < 1e-8);
            assert_eq!(store.read(id).await.unwrap().attempts.len(), 1);
        } else {
            resume.unwrap();
            let resumed = store.read(id).await.unwrap();
            assert_eq!(resumed.status, InferenceState::Queued);
            assert_eq!(resumed.attempts.len(), 2);
            store
                .command_owned(
                    id,
                    InferenceAction::Stop,
                    Uuid::new_v4(),
                    None,
                    Some((owner, None)),
                )
                .await
                .unwrap();
        }
    }
}

#[test]
fn historical_profile_selection_keeps_the_frozen_model_and_billing_origin() {
    let mut op = Operation {
        id: Uuid::new_v4(),
        replay_of_id: None,
        request: json!({"llm_id":33,"agent_id":4,"prompt":"Synthetic question","purpose":"test.history",
            "parameters":{},"schema_version":"galaris.text-inference-request/v1",
            "allow_profile_fallback":true,"profile_fallback_resolved":true,
            "profile_fallback":{"profile_id":15,"reason":null,"from_llm_id":null},
            "profile_fallback_llm_id":41,"profile_fallback_reasoning_effort":"medium"}),
        authority: json!({"requester_user_id":7,"messenger_origin":false}),
        requester_user_id: Some(7),
        status: InferenceState::Prepared,
        revision: 1,
        generation: 1,
        deadline_at: None,
    };
    let (primary, authority) = super::convert(&op).unwrap();
    assert_eq!(primary["llm_id"], 33);
    assert_eq!(
        authority["profile_fallback"],
        json!({"llm_id":41,"profile_id":15,"reasoning_effort":"medium"})
    );
    assert_ne!(authority["connection_fallback_prepared"], true);

    op.request["profile_fallback"] =
        json!({"profile_id":15,"from_llm_id":33,"reason":"Subscription access denied"});
    assert!(super::convert(&op).is_err());
    op.request["profile_fallback_llm_id"] = Value::Null;
    op.request["profile_fallback_reasoning_effort"] = Value::Null;
    op.request["llm_id"] = json!(41);
    op.request["reasoning_effort"] = json!("medium");
    let (route, authority) = super::convert(&op).unwrap();
    assert_eq!(route["api_request"], op.request);
    assert_eq!(route["llm_id"], 33);
    assert_eq!(authority["connection_fallback_prepared"], true);
    assert!(authority.get("subscription_fallback_prepared").is_none());
    let previous: crate::app::inference::store::InferenceAuthority = serde_json::from_value(
        json!({"subscription_fallback_prepared":true}),
    ).unwrap();
    assert!(previous.connection_fallback_prepared);
    assert_eq!(
        authority["profile_fallback"],
        json!({"llm_id":41,"profile_id":15,"reasoning_effort":"medium"})
    );
    op.authority["requester_user_id"] = json!(8);
    assert!(super::convert(&op).is_err());
}

mod protocol;
