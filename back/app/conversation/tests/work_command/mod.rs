use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router, extract::State, http::header::CONTENT_TYPE, response::IntoResponse, routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use crate::{app::inference::embedded_anthropic, core::crypto::Encryption};

use super::{
    WorkReceipt,
    preparation::{PREPARATION_WORKER, WorkObjectiveSeal, output_schema, source_digest},
    settle_prepared_in,
};
use crate::app::{
    inference::{
        contracts::{AIResult, InferenceError, InferenceRequest, ModelParameters, Output, Usage},
    },
    dispatch::Effort,
    conversation::{inference::RoundClaim, work_notifications::publish_terminal_work_in},
    inference::{
        store::{
            CallAccounting, CallAdmission, InferenceAuthority, InferenceState, InferenceStore,
        },
    },
    conversation::execution_port::scheduler as worker,
    messenger::native_input::{self as journal, TextInput},
    conversation::execution_port::work::native_text,
};

mod http;

const COMMAND: &str = "@work @exec @standard Write a summary of the synthetic café & the sign < 4.";
const SOURCE_TEXT: &str = "Write a summary of the synthetic café & the sign < 4.";
const PREPARED_LABEL: &str = "Synthetic café summary";
const PREPARED_CONTEXT: &str = "Conclude with one clear sentence.";
const ANSWER: &str = "The synthetic café summary is ready.";
const MODEL: &str = "chat-work-fixture-model";

struct Source {
    room: Uuid,
    requester: i32,
    other: i32,
    team: i32,
    role: i32,
    agent: i32,
    provider: i32,
    model: i32,
    model_code: String,
}

impl Source {
    async fn seed(pool: &PgPool, base_url: &str) -> Self {
        let room = Uuid::new_v4();
        let key = room.simple().to_string();
        let mut tx = pool.begin().await.unwrap();
        let users: Vec<(i32, String)> = sqlx::query_as(
            "INSERT INTO public.users(email,hashed_password,is_active,language)
             VALUES ('requester-'||$1||'@example.invalid','synthetic',true,'en'),
                    ('manager-'||$1||'@example.invalid','synthetic',true,'en'),
                    ('other-'||$1||'@example.invalid','synthetic',true,'en') RETURNING id,email",
        )
        .bind(&key)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let user = |prefix: &str| {
            users
                .iter()
                .find(|(_, email)| email.starts_with(prefix))
                .unwrap()
                .0
        };
        let (requester, manager, other) = (user("requester-"), user("manager-"), user("other-"));
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
                .bind(format!("chat-work-{key}"))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let grants = sqlx::query(
            "INSERT INTO public.role_privileges (role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE code='CHAT_SEND'",
        )
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(grants.rows_affected(), 1);
        sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true),($3,$2,true)")
            .bind(requester).bind(role).bind(other).execute(&mut *tx).await.unwrap();

        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls) VALUES($1,$2,2) RETURNING id",
        ).bind(format!("Synthetic Chat Work {key}")).bind(base_url).fetch_one(&mut *tx).await.unwrap();
        let model_code = format!("chat-work-model-{key}");
        let model: i32 = sqlx::query_scalar(
            "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
             VALUES($1,$2,$3,'Synthetic Chat Work model',1000,2000) RETURNING id",
        ).bind(provider).bind(&model_code).bind(MODEL).fetch_one(&mut *tx).await.unwrap();
        let profile: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
             VALUES($1,'Synthetic Chat Work',now(),now(),$2) RETURNING id",
        )
        .bind(format!("chat-work-profile-{key}"))
        .bind(model)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
             VALUES($1,$2,$3,'Synthetic','Lighthouse agent','internal',$4) RETURNING id",
        ).bind(format!("chat-work-agent-{key}")).bind(manager).bind(title).bind(profile)
            .fetch_one(&mut *tx).await.unwrap();
        crate::app::skill::disable_shared_for_test(&mut *tx, agent).await.unwrap();
        let team: i32 = sqlx::query_scalar(
            "INSERT INTO public.agent_groups(name,manager_user_id) VALUES($1,$2) RETURNING id",
        )
        .bind(format!("Synthetic lighthouse team {key}"))
        .bind(manager)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
            .bind(agent)
            .bind(team)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2)")
            .bind(team)
            .bind(requester)
            .execute(&mut *tx)
            .await
            .unwrap();

        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING")
            .execute(&mut *tx).await.unwrap();
        let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='chat'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let connection: i32 = sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id")
            .bind(service).bind(agent).fetch_one(&mut *tx).await.unwrap();
        let human = Uuid::new_v4();
        let agent_identity = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.messenger_users(id,service_id,galaris_user_id,agent_id,external_id,display_name,is_ai)
             VALUES($1,$2,$3,NULL,$4,'Synthetic sender',false),($5,$2,NULL,$6,$7,'Synthetic assistant',true)",
        ).bind(human).bind(service).bind(requester).bind(format!("user:{requester}"))
            .bind(agent_identity).bind(agent).bind(format!("agent:{agent}")).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             VALUES($1,$2,$3,'Synthetic text room','direct','text')",
        ).bind(room).bind(connection).bind(room.to_string()).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO public.messenger_room_users(room_id,user_id,role) VALUES($1,$2,'owner'),($1,$3,'member')")
            .bind(room).bind(human).bind(agent_identity).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        Self {
            room,
            requester,
            other,
            team,
            role,
            agent,
            provider,
            model,
            model_code,
        }
    }

    async fn staged_input(&self, pool: &PgPool) -> Uuid {
        let mut tx = pool.begin().await.unwrap();
        let target = journal::lock_target(&mut tx, self.room, self.requester)
            .await
            .unwrap()
            .unwrap();
        let message = journal::insert(
            &mut tx,
            &target,
            &TextInput {
                client_id: Uuid::new_v4(),
                text: COMMAND,
                format: Some("standard"),
                expected_deep: Some(false),
                reply: None,
                language: "en",
                resource_uris: &[],
                displayed_repository: None,
                project_task_id: None,
                context_hash: None,
                context_service: None,
            },
            None,
        )
        .await
        .unwrap()
        .unwrap();
        tx.commit().await.unwrap();
        message
    }
}

#[derive(sqlx::FromRow)]
struct Work {
    agent_id: i32,
    requester: i32,
    source_message: Uuid,
    status: String,
    forced_route: String,
    forced_effort: String,
    label: String,
    objective: String,
    cost: f64,
    result: Option<Value>,
}

#[derive(Debug, sqlx::FromRow)]
struct JournalMessage {
    id: Uuid,
    direction: String,
    text: String,
    status: String,
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_prepared_work_admission_replays_acknowledgement_and_terminal_notification() {
    // The Work catalogue resolves Process assignments and pending questions.
    crate::subscribe_process_events();
    crate::subscribe_response_events();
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
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "anthropic-api",
        prepared_work(pool.clone()),
    )
    .await;
}

async fn prepared_work(pool: PgPool) {
    let wire = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let provider = Router::new()
        .route("/v1/messages", post(model))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":7})) }),
        )
        .with_state(wire.clone());
    let provider = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let source = Source::seed(&pool, &upstream_url).await;
    let message = source.staged_input(&pool).await;
    let store = InferenceStore::new(pool.clone());
    let shutdown = CancellationToken::new();
    let master = std::env::var("ENCRYPTION_MASTER_KEY").unwrap();
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api',api_key=$2 WHERE id=$1")
        .bind(source.provider)
        .bind(encryption.encrypt(embedded_anthropic::fixture::SECRET))
        .execute(&pool)
        .await
        .unwrap();
    let gateway = embedded_anthropic::routes().with_state(crate::core::http::AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: shutdown.clone(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8000").await.unwrap();
    let gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            gateway.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let (round, preparation_id, source_lease) =
        reserve_preparation(&pool, &store, &source, message).await;

    let preparation = store.read(preparation_id).await.unwrap();
    assert_eq!(preparation.status, InferenceState::Completed);
    let [attempt] = preparation.attempts.as_slice() else {
        panic!("expected one physical preparation")
    };
    assert_eq!(attempt.call_ids.len(), 1);
    assert_eq!(
        attempt.result.as_ref().unwrap()["structured_output"]["label"],
        PREPARED_LABEL
    );
    assert!(close_cost(preparation.cost, 0.013));
    assert_eq!(wire.load(Ordering::SeqCst), 0);

    // Both users have the selected CHAT_SEND grant. The sender's live team
    // membership still controls a prepared command's Work admission.
    let mut tx = pool.begin().await.unwrap();
    assert!(
        journal::lock_target(&mut tx, source.room, source.other)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("DELETE FROM public.team_users WHERE team_id=$1 AND user_id=$2")
        .bind(source.team)
        .bind(source.requester)
        .execute(&mut *tx)
        .await
        .unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.work WHERE agent_id=$1")
            .bind(source.agent)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        0
    );
    tx.rollback().await.unwrap();
    assert_eq!(messages(&pool, source.room).await.len(), 1);

    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    // The same sender and room cannot use a second message as the prepared source.
    let different_input = journal::insert(
        &mut tx,
        &target,
        &TextInput {
            client_id: Uuid::new_v4(),
            text: COMMAND,
            format: Some("standard"),
            expected_deep: Some(false),
            reply: None,
            language: "en",
            resource_uris: &[],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        },
        None,
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE public.conversation_round_messages SET message_id=$2 WHERE round_id=$1 AND role='input'")
        .bind(round).bind(different_input).execute(&mut *tx).await.unwrap();
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();

    let completed = attempt.completed_at.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    assert!(expire_source(&mut tx, round, source_lease, completed, -1).await);
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    let successor_lease = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts
            (id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         SELECT $2,round_id,2,worker_id,$3,'CLAIMED',inference_admission
         FROM public.conversation_round_attempts WHERE round_id=$1 AND lease_token=$4",
    )
    .bind(round)
    .bind(Uuid::new_v4())
    .bind(successor_lease)
    .bind(source_lease)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.conversation_rounds SET attempt_count=2,lease_token=$2,
             lease_expires_at=clock_timestamp()+interval '1 minute' WHERE id=$1 AND lease_token=$3",
    )
    .bind(round)
    .bind(successor_lease)
    .bind(source_lease)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    // The result was accepted before this exact lease expired. Recovery may
    // consume that accepted receipt after expiry while the source is unchanged.
    assert!(expire_source(&mut tx, round, source_lease, completed, 1).await);
    tx.commit().await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE public.messenger_messages SET text=$2 WHERE id=$1")
        .bind(message)
        .bind("@work @exec @standard Write a different synthetic request.")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();

    let (accepted, repeated) = tokio::join!(
        settle(&pool, &store, &source, preparation_id, &encryption),
        settle(&pool, &store, &source, preparation_id, &encryption),
    );
    assert_eq!(repeated, accepted);
    assert!(terminal(&pool, accepted.link_id).await.is_none());
    let queued = work(&pool, accepted.work_id).await;
    assert_eq!(
        (queued.agent_id, queued.requester, queued.source_message),
        (source.agent, source.requester, message)
    );
    assert_eq!(
        (&*queued.forced_route, &*queued.forced_effort),
        ("EXEC", "standard")
    );
    assert_eq!(queued.label, PREPARED_LABEL);
    assert!(
        queued.objective.contains("café &amp; the sign &lt; 4"),
        "{}",
        queued.objective
    );
    assert!(queued.objective.contains(PREPARED_CONTEXT));
    assert!(close_cost(queued.cost, 0.013));
    let acknowledged = messages(&pool, source.room).await;
    let [inbound, acknowledgement] = acknowledged.as_slice() else {
        panic!("expected inbound and acknowledgement: {acknowledged:?}")
    };
    assert_eq!(
        (inbound.id, inbound.direction.as_str()),
        (message, "inbound")
    );
    assert_eq!(
        (acknowledgement.id, acknowledgement.direction.as_str()),
        (accepted.acknowledgement_id, "outbound")
    );
    assert!(acknowledgement.text.contains(PREPARED_LABEL));
    assert!(matches!(
        acknowledgement.status.as_str(),
        "accepted" | "sent"
    ));

    // A changed topic alone cannot rewrite the accepted preparation.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("WITH topic AS (INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Unrelated') RETURNING id)
        UPDATE conversation_rounds SET topic_id=topic.id FROM topic WHERE conversation_rounds.id=$1")
        .bind(round).execute(&mut *tx).await.unwrap();
    assert!(matches!(
        settle_prepared_in(&mut tx, &store, &target, preparation_id, Some(&encryption)).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();
    let topic = classify_input(&pool, &source, message).await;
    assert_eq!(settle(&pool, &store, &source, preparation_id, &encryption).await, accepted);

    let worker_handle = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let inference = tokio::spawn(worker::serve(
        pool.clone(),
        Some(encryption.clone()),
        shutdown.clone(),
    ));
    let final_work = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let current = work(&pool, accepted.work_id).await;
            if matches!(current.status.as_str(), "SUCCESS" | "ERROR") {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("prepared Chat Work reached terminal settlement");
    assert_eq!(final_work.status, "SUCCESS", "{:?}", final_work.result);
    assert_eq!(final_work.result.as_ref().unwrap()["result"], ANSWER);
    assert!(close_cost(final_work.cost, 0.026));
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM public.team_users WHERE team_id=$1 AND user_id=$2")
        .bind(source.team)
        .bind(source.requester)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        publish_terminal_work_in(&mut tx, accepted.link_id).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await.unwrap();
    assert_eq!(messages(&pool, source.room).await.len(), 2);

    let (notification, repeated) = tokio::join!(
        terminal(&pool, accepted.link_id),
        terminal(&pool, accepted.link_id),
    );
    let terminal_id = notification.unwrap();
    assert_ne!(terminal_id, accepted.acknowledgement_id);
    assert_eq!(repeated, Some(terminal_id));
    let subjects: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT topic_id FROM messenger_messages WHERE messenger_room_id=$1
         UNION ALL SELECT topic_id FROM work WHERE id=$2",
    )
    .bind(source.room)
    .bind(accepted.work_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(subjects, [Some(topic); 4]);
    assert_eq!(
        settle(&pool, &store, &source, preparation_id, &encryption).await,
        accepted
    );

    let delivered = messages(&pool, source.room).await;
    assert_eq!(
        delivered
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        [message, accepted.acknowledgement_id, terminal_id]
    );
    assert_eq!(delivered[2].direction, "outbound");
    assert_eq!(delivered[2].text, ANSWER);
    assert!(matches!(delivered[2].status.as_str(), "accepted" | "sent"));
    let links: Vec<(Uuid, String, Option<Uuid>, i32, String)> = sqlx::query_as(
        "SELECT work_id,notification_state,notification_message_id,notification_work_attempt_count,action_key
         FROM public.conversation_work_links WHERE round_id=$1",
    )
    .bind(round)
    .fetch_all(&pool)
    .await
    .unwrap();
    let [(linked_work, state, Some(notice), attempt, action)] = links.as_slice() else {
        panic!("expected one terminal link: {links:?}")
    };
    assert_eq!(
        (*linked_work, &**state, *notice),
        (accepted.work_id, "DELIVERED", terminal_id)
    );
    assert_eq!(*attempt, 2);
    // Python hashes the UTF-8 directive demand and policy fields in this order.
    assert_eq!(action, "direct-submit:5d5dcfb7cec7e712c6e2813065c39132");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.work WHERE agent_id=$1")
            .bind(source.agent)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    let attempts: Vec<(String, String)> = sqlx::query_as(
        "SELECT phase,status FROM public.work_attempts WHERE work_id=$1 ORDER BY attempt_number",
    )
    .bind(accepted.work_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        attempts,
        [
            ("CREATE".into(), "SUCCESS".into()),
            ("DISPATCH".into(), "SUCCESS".into())
        ]
    );
    let calls: Vec<(String, i32, Option<Uuid>, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT purpose,llm_id,conversation_round_id,work_id,status::text FROM public.llm_calls
         WHERE conversation_round_id=$1 OR work_id=$2 ORDER BY started_at,id",
    )
    .bind(round)
    .bind(accepted.work_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        calls,
        [
            (
                "conversation.work_objective".into(),
                source.model,
                Some(round),
                None,
                "completed".into()
            ),
            (
                "agent.exec".into(),
                source.model,
                None,
                Some(accepted.work_id),
                "completed".into()
            ),
        ]
    );
    assert_eq!(wire.load(Ordering::SeqCst), 1);
    let reservations: Vec<String> = sqlx::query_scalar(
        "SELECT request->>'purpose' FROM public.llm_inferences
         WHERE request#>>'{origin,round_id}'=$1 OR request#>>'{origin,work_id}'=$2
         ORDER BY created_at,id",
    )
    .bind(round.to_string())
    .bind(accepted.work_id.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reservations, ["conversation.work_objective", "agent.exec"]);
    shutdown.cancel();
    inference.await.unwrap();
    worker_handle.await.unwrap();
    gateway.abort();
    provider.abort();
}

// Supply the result of the separate Dream inference after the Chat effect
// has committed, with the original Work still pending.
async fn classify_input(pool: &PgPool, source: &Source, message: Uuid) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let topic: Uuid = sqlx::query_scalar(
        "INSERT INTO topics(id,title) VALUES(gen_random_uuid(),'Synthetic museum') RETURNING id",
    )
    .fetch_one(&mut *tx).await.unwrap();
    use crate::app::{conversation, messenger};
    let rounds = conversation::apply_live_topic(&mut tx, message, source.agent, source.requester, topic)
        .await.unwrap();
    assert_eq!(rounds.len(), 1);
    messenger::apply_live_topic(&mut tx, message, topic).await.unwrap();
    messenger::apply_round_output_topic(&mut tx, &rounds, topic).await.unwrap();
    sqlx::query(
        "INSERT INTO dream_receipts(id,mechanism_key,subject_kind,subject_id,status,attempts,result_count,prepared_payload)
         VALUES(gen_random_uuid(),'topic.classify_message','message',$1,'success',1,1,$2)",
    )
    .bind(message.to_string())
    .bind(json!({"classification_trigger":"message_admission","topic_id":topic,"round_ids":rounds}))
    .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    topic
}

/// Stage an accepted result from the upstream preparation owner using the
/// actual inference journal and settlement APIs, with no Work effects yet.
async fn reserve_preparation(
    pool: &PgPool,
    store: &InferenceStore,
    source: &Source,
    message: Uuid,
) -> (Uuid, Uuid, Uuid) {
    let round = Uuid::new_v4();
    let inference = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let round_claim = RoundClaim {
        round_id: round,
        attempt_id: inference,
        lease_token: lease,
        agent_id: source.agent,
        model_id: source.model,
        model_code: source.model_code.clone(),
        reasoning_effort: None,
        request_limit: Some(3),
    };
    let request = InferenceRequest {
        run_id: round,
        llm_id: source.model,
        origin: round_claim.origin(),
        prompt: SOURCE_TEXT.into(),
        system_prompt: "Prepare the structured objective for a synthetic Work.".into(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            ..Default::default()
        },
        output: Output::ToolJson {
            name: "final_result".into(),
            schema: output_schema(),
        },
        purpose: "conversation.work_objective".into(),
        deadline_seconds: None,
    };
    let mut stored = serde_json::to_value(&request).unwrap();
    stored["agent_id"] = json!(source.agent);
    stored["api_request"] = json!({"request_limit":3,"output_retries":2});
    let authority = InferenceAuthority {
        requester_user_id: Some(source.requester),
        source_kind: Some("conversation".into()),
        source_id: Some(format!("round:{round}:attempt:{inference}")),
        origin_claim: Some(
            serde_json::to_value(WorkObjectiveSeal {
                topic_id: None,
                contact: None,
                external_target: None,
                kind: "work_objective".into(),
                round: round_claim,
                input_id: message,
                source_digest: source_digest(COMMAND),
                role_id: Some(source.role),
                effort: Some(Effort::Standard),
                reasoning_effort_override: None,
            })
            .unwrap(),
        ),
        conversation_input_id: Some(message),
        ..Default::default()
    };
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,language,driver_code,status,
            lease_owner,lease_token,lease_expires_at,attempt_count)
         VALUES($1,$2,$3,'en','internal','RUNNING',$4,$5,clock_timestamp()+interval '3 minutes',1)",
    ).bind(round).bind(source.room).bind(source.requester).bind(PREPARATION_WORKER).bind(lease)
        .execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence) VALUES($1,$2,'input',1)",
    ).bind(round).bind(message).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts(id,round_id,attempt_number,worker_id,lease_token,status,inference_admission)
         VALUES($1,$2,1,$3,$4,'CLAIMED',$5)",
    ).bind(inference).bind(round).bind(PREPARATION_WORKER).bind(lease)
        .bind(json!({"model_id":source.model,"model_code":source.model_code,"reasoning_effort":null,"request_limit":3}))
        .execute(&mut *tx).await.unwrap();
    store
        .create_in(&mut tx, inference, &stored, &authority, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let claim = store.claim(inference).await.unwrap().unwrap();
    let call = store
        .start_call(
            &claim.lease,
            &CallAdmission {
                llm_id: source.model,
                provider_id: source.provider,
                provider_code: None,
                provider_name: "Synthetic Chat Work",
                model: MODEL,
                priority: 1,
                run_id: round,
                work_id: None,
                work_attempt_id: None,
                conversation_round_id: Some(round),
                deep_session_id: None,
                deep_submission_id: None,
                agent_id: Some(source.agent),
                purpose: &request.purpose,
                codex: None,
            },
        )
        .await
        .unwrap();
    let fields = json!({"label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]});
    let mut result = AIResult::new(&request);
    result.structured_output = Some(fields);
    result.usage = Usage {
        input_tokens: 7,
        output_tokens: 3,
        requests: 1,
        ..Usage::default()
    };
    result.cost = 0.013;
    let accounting = CallAccounting {
        cost: 0.013,
        inference_cost: 0.013,
        finish_reason: Some("tool_calls".into()),
        cost_estimated: false,
        ..CallAccounting::default()
    };
    assert_eq!(
        store
            .settle_call(&claim.lease, call, &result, accounting, false)
            .await
            .unwrap(),
        InferenceState::Completed
    );
    (round, inference, lease)
}

async fn expire_source(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    round: Uuid,
    lease: Uuid,
    completed: chrono::DateTime<chrono::Utc>,
    microseconds: i32,
) -> bool {
    sqlx::query_scalar(
        "UPDATE public.conversation_rounds SET lease_expires_at=$3::timestamptz+($4::integer * interval '1 microsecond')
         WHERE id=$1 AND lease_token=$2 AND attempt_count=1 AND status='RUNNING'
         RETURNING lease_expires_at<clock_timestamp()",
    )
    .bind(round)
    .bind(lease)
    .bind(completed)
    .bind(microseconds)
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

async fn settle(
    pool: &PgPool,
    store: &InferenceStore,
    source: &Source,
    id: Uuid,
    encryption: &Encryption,
) -> WorkReceipt {
    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, source.room, source.requester)
        .await
        .unwrap()
        .unwrap();
    let receipt = settle_prepared_in(&mut tx, store, &target, id, Some(encryption))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    receipt
}

async fn terminal(pool: &PgPool, link: Uuid) -> Option<Uuid> {
    let mut tx = pool.begin().await.unwrap();
    let receipt = publish_terminal_work_in(&mut tx, link).await.unwrap();
    tx.commit().await.unwrap();
    receipt
}

async fn messages(pool: &PgPool, room: Uuid) -> Vec<JournalMessage> {
    sqlx::query_as(
        "SELECT id,direction,text,status FROM public.messenger_messages
         WHERE messenger_room_id=$1 AND deleted_at IS NULL ORDER BY created_at,id",
    )
    .bind(room)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn work(pool: &PgPool, id: Uuid) -> Work {
    sqlx::query_as(
        "SELECT agent_id,requester_user_id AS requester,messenger_message_id AS source_message,status::text,
                forced_route,forced_effort,label,objective,cost,execution_result AS result
         FROM public.work WHERE id=$1",
    ).bind(id).fetch_one(pool).await.unwrap()
}

fn close_cost(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-9
}

async fn model(
    State(wire): State<Arc<AtomicUsize>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["x-api-key"], embedded_anthropic::fixture::SECRET);
    assert_eq!(request["model"], MODEL);
    assert!(request["tools"].is_null() || request["tools"] == json!([]));
    let messages = request["messages"].as_array().unwrap();
    let prompt = embedded_anthropic::fixture::prompt(&messages.last().unwrap()["content"]);
    assert!(prompt.contains(SOURCE_TEXT), "{prompt}");
    assert!(prompt.contains(PREPARED_CONTEXT));
    let step = wire.fetch_add(1, Ordering::SeqCst);
    embedded_anthropic::fixture::message(
        MODEL,
        step as u64,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":ANSWER}),
        "end_turn",
        (7, 3),
    )
}
