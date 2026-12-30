use axum::http::StatusCode;
use serde_json::Value;
use tokio::time::{Duration, timeout};

use super::*;
use crate::app::voice::ownership::Ownership;

mod notices;

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_voice_hangup_fences_exact_contexts_and_closes_calls_before_owner_ack() {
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
    let code = format!("voice-hangup-{}", Uuid::new_v4().simple());
    let owner = user(&pool, &code).await;
    let outsider = user(&pool, &format!("{code}-out")).await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic hangup','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent = seed_agent(&pool, owner, title, &code).await;
    let foreign_agent = seed_agent(&pool, outsider, title, &format!("{code}-out")).await;
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic Voice hangup','','{}') RETURNING id",
    )
    .bind(&code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&pool).await.unwrap();
    let room = Uuid::new_v4();
    let text_room = Uuid::new_v4();
    let session = Uuid::new_v4();
    let target = Uuid::new_v4();
    let sibling = Uuid::new_v4();
    let completed = Uuid::new_v4();
    let text = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES($1,$2,'synthetic-hangup','Synthetic hangup','direct','audio'),
               ($3,$2,'synthetic-text','Synthetic text','direct','text')")
        .bind(room).bind(connection).bind(text_room).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.voice_sessions(id,messenger_room_id,started_at) VALUES($1,$2,now())",
    )
    .bind(session)
    .bind(room)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.conversation_rounds (id,room_id,voice_session_id,sequence,status,
           encrypted_checkpoint,lease_token,lease_owner,lease_expires_at,execution_result)
         VALUES ($1,$5,$6,3,'WAITING_APPROVAL','synthetic',gen_random_uuid(),'fixture',now()+interval '30 seconds',NULL),
                ($2,$5,$6,4,'RUNNING','synthetic',gen_random_uuid(),'fixture',now()+interval '30 seconds',NULL),
                ($3,$5,$6,2,'COMPLETED',NULL,NULL,NULL,NULL,'{\"result\":\"Keep audit\"}'),
                ($4,$7,NULL,1,'RUNNING',NULL,NULL,NULL,NULL,NULL)",
    ).bind(target).bind(sibling).bind(completed).bind(text).bind(room).bind(session).bind(text_room).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
            (id,round_id,attempt_number,worker_id,lease_token,status,finished_at)
         SELECT gen_random_uuid(),id,1,'synthetic',coalesce(lease_token,gen_random_uuid()),status,
                CASE WHEN status='COMPLETED' THEN now() END
         FROM public.conversation_rounds WHERE id=ANY($1)",
    )
    .bind(&[target, sibling, completed, text][..])
    .execute(&pool)
    .await
    .unwrap();
    let context = |round| format!("voice:{session}:round:{round}");
    let approval = authorization(&pool, owner, agent, &context(target), "approved").await;
    let pending = authorization(&pool, owner, agent, &format!("round:{sibling}"), "pending").await;
    let terminal_round_approval =
        authorization(&pool, owner, agent, &context(completed), "approved").await;
    let other = authorization(
        &pool,
        owner,
        agent,
        &format!("{}:other", context(target)),
        "pending",
    )
    .await;
    let wrong = authorization(&pool, outsider, foreign_agent, &context(target), "approved").await;
    let executing =
        authorization(&pool, owner, agent, &format!("round:{target}"), "executing").await;

    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url) VALUES($1,'http://synthetic.invalid') RETURNING id",
    ).bind(&code).fetch_one(&pool).await.unwrap();
    let inference = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.llm_inferences(id,request,authority,status,generation,event_sequence,created_at)
         VALUES($1,'{\"schema_version\":\"galaris.rust-inference-request/v1\",\"prompt\":\"Synthetic\"}',
           $2,'running',1,1,now())",
    ).bind(inference).bind(json!({"source_kind":"voice_session","source_id":session})).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.llm_inference_attempts(id,inference_id,number,status) VALUES($1,$2,1,'running')")
        .bind(attempt).bind(inference).execute(&pool).await.unwrap();
    let physical = call(
        &pool,
        target,
        agent,
        Some((inference, attempt)),
        provider,
        "running",
    )
    .await;
    let detached = call(&pool, completed, agent, None, provider, "running").await;
    let preserved = call(&pool, completed, agent, None, provider, "completed").await;
    let unrelated = call(&pool, text, agent, None, provider, "running").await;
    let mismatched = call(&pool, target, foreign_agent, None, provider, "running").await;

    let mut clients = notices::Clients::attach(&pool, owner, outsider).await;
    let mut live = Ownership::acquire(&pool, session).await.unwrap().unwrap();
    clients.assert_unauthenticated(target).await;
    clients.stop(target, StatusCode::FORBIDDEN).await;
    let mut denied = pool.begin().await.unwrap();
    assert!(
        fence(&mut denied, outsider, false, target)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fence(&mut denied, owner, false, text)
            .await
            .unwrap()
            .is_none()
    );
    denied.rollback().await.unwrap();
    let mut abandoned = pool.begin().await.unwrap();
    assert!(
        fence(&mut abandoned, owner, false, target)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(session_status(&pool, session).await, "ACTIVE");
    clients.assert_silent().await;
    abandoned.rollback().await.unwrap();
    assert_eq!(session_status(&pool, session).await, "ACTIVE");
    assert_eq!(
        call_state(&pool, physical).await,
        ("running".into(), 1, true)
    );

    clients.assert_silent().await;
    clients.revoke_global_scope(&pool).await;
    clients.assert_outside_scope(target).await;
    clients.allow_control(&pool).await;
    clients.stop(text, StatusCode::NOT_FOUND).await;
    let (first, second) = tokio::join!(
        clients.stop(target, StatusCode::OK),
        clients.stop(sibling, StatusCode::OK),
    );
    clients.assert_owner_update(session).await;
    for r in [&first, &second] {
        assert_eq!(r["session_id"], json!(session));
        assert_eq!(r["revoked"], true);
        assert_eq!(r["audio_stopped"], false);
        assert_eq!(r["local_audio_stopped"], false);
    }
    let mut actual: Vec<Value> = [&first, &second]
        .into_iter()
        .flat_map(|r| r["interrupted_round_ids"].as_array().unwrap().clone())
        .collect();
    actual.sort_by_key(Value::to_string);
    let mut expected = vec![json!(target), json!(sibling)];
    expected.sort_by_key(Value::to_string);
    assert_eq!(actual, expected);
    timeout(Duration::from_secs(2), live.revoked())
        .await
        .unwrap();
    assert!(!audio_stopped(&pool, session).await.unwrap());
    drop(live);
    assert!(Ownership::acquire(&pool, session).await.unwrap().is_none());
    timeout(Duration::from_secs(2), async {
        while !audio_stopped(&pool, session).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let replay = clients.stop(target, StatusCode::OK).await;
    assert_eq!(replay["audio_stopped"], true);
    assert_eq!(replay["local_audio_stopped"], true);
    assert_eq!(replay["interrupted_round_ids"], json!([]));
    clients.revoke_control(&pool).await;
    clients.stop(target, StatusCode::FORBIDDEN).await;
    clients.assert_silent().await;
    assert_eq!(session_status(&pool, session).await, "CANCELLED");
    let correct: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.conversation_rounds WHERE id=ANY($1) AND status='INTERRUPTED'
         AND encrypted_checkpoint IS NULL AND lease_token IS NULL AND lease_owner IS NULL AND lease_expires_at IS NULL
         AND finished_at=interrupted_at",
    ).bind(&[target,sibling][..]).fetch_one(&pool).await.unwrap();
    assert_eq!(correct, 2);
    let attempts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.conversation_round_attempts
         WHERE (round_id=ANY($1) AND status='INTERRUPTED' AND finished_at IS NOT NULL)
            OR (round_id=$2 AND status='COMPLETED' AND finished_at IS NOT NULL)
            OR (round_id=$3 AND status='RUNNING' AND finished_at IS NULL)",
    )
    .bind(&[target, sibling][..])
    .bind(completed)
    .bind(text)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(attempts, 4);
    let kept: bool = sqlx::query_scalar(
        "SELECT status='COMPLETED' AND execution_result->>'result'='Keep audit'
         FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(completed)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(kept);
    let revoked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.service_action_authorizations WHERE id=ANY($1)
           AND status='invalidated' AND encrypted_arguments IS NULL AND notification_due_at IS NULL
           AND wake_due_at=finished_at AND finished_at IS NOT NULL",
    )
    .bind(&[approval, pending, terminal_round_approval][..])
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(revoked, 3);
    for (id, status) in [
        (other, "pending"),
        (wrong, "approved"),
        (executing, "executing"),
    ] {
        let state: (String, bool) = sqlx::query_as(
            "SELECT status,encrypted_arguments IS NOT NULL FROM public.service_action_authorizations WHERE id=$1",
        ).bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(state, (status.into(), true));
    }
    for id in [physical, detached] {
        assert_eq!(call_state(&pool, id).await, ("cancelled".into(), 2, false));
    }
    for id in [unrelated, mismatched] {
        assert_eq!(call_state(&pool, id).await, ("running".into(), 1, true));
    }
    assert_eq!(
        call_state(&pool, preserved).await,
        ("completed".into(), 1, false)
    );
    let stopped: bool = sqlx::query_scalar(
        "SELECT i.status='stopped' AND a.status='stopped' AND a.final_sequence IS NOT NULL
         FROM public.llm_inferences i JOIN public.llm_inference_attempts a ON a.inference_id=i.id
         WHERE a.id=$1",
    )
    .bind(attempt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(stopped);
    clients.finish().await;
}

async fn user(pool: &PgPool, code: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("{code}@example.invalid")).fetch_one(pool).await.unwrap()
}

async fn seed_agent(pool: &PgPool, owner: i32, title: i32, code: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Voice Control') RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(code)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn authorization(pool: &PgPool, user: i32, agent: i32, key: &str, status: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
            source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
            policy_source,mode,status,policy_version,encrypted_arguments,notification_due_at,preview)
         VALUES(gen_random_uuid(),gen_random_uuid()::text,$1,$2,'runtime','tool','synthetic','internal',
            $3,'synthetic','synthetic','agent','ask',$4,1,'Synthetic encrypted args',now(),'Synthetic')
         RETURNING id",
    ).bind(agent).bind(user).bind(key).bind(status).fetch_one(pool).await.unwrap()
}

async fn call(
    pool: &PgPool,
    turn: Uuid,
    agent: i32,
    parent: Option<(Uuid, Uuid)>,
    provider: i32,
    status: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    let (inference, attempt) = parent.map(|(i, a)| (Some(i), Some(a))).unwrap_or_default();
    sqlx::query(
        "INSERT INTO public.llm_calls(id,conversation_round_id,agent_id,inference_attempt_id,purpose,
           provider_name,requested_model,effective_model,status,stream,request_messages,prompt,system_prompt,
           response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
           cache_write_tokens,reasoning_tokens,started_at,duration,created_at,updated_at)
         VALUES($1,$2,$3,$4,'conversation.audio','Synthetic','stub','stub',$5,false,'[]','Fixture','',
           '','','[]','{}',1,2,3,0,0,0,now(),0,now(),now())",
    ).bind(id).bind(turn).bind(agent).bind(attempt).bind(status).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.llm_call_events(id,call_id,sequence,inference_id,inference_sequence,payload,created_at)
         VALUES(gen_random_uuid(),$1,1,$2,CASE WHEN $2 IS NOT NULL THEN 1 END,$3,now())",
    ).bind(id).bind(inference).bind(json!({"kind":if status=="completed" {"result"} else {"request"}}))
        .execute(pool).await.unwrap();
    if status == "running" {
        sqlx::query(
            "INSERT INTO public.llm_provider_permits(call_id,provider_id,priority,expires_at)
                     VALUES($1,$2,0,now()+interval '30 seconds')",
        )
        .bind(id)
        .bind(provider)
        .execute(pool)
        .await
        .unwrap();
    }
    id
}

async fn session_status(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM public.voice_sessions WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn call_state(pool: &PgPool, id: Uuid) -> (String, i64, bool) {
    sqlx::query_as(
        "SELECT c.status,(SELECT count(*) FROM public.llm_call_events e WHERE e.call_id=c.id),
            EXISTS(SELECT FROM public.llm_provider_permits p WHERE p.call_id=c.id)
         FROM public.llm_calls c WHERE c.id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}
