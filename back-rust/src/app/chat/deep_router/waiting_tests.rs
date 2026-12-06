use std::sync::Arc;

use serde_json::{Map, Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::{tests::role, *};
use crate::{
    app::{
        chat::message_router::{
            self,
            tests::{create_room, new_user, token},
        },
        conversation::{
            approval_wait::{TeamListCall, reserve_and_park, resolve_waiting},
            execution,
            inference::{DeepClaim, DeepDriver},
        },
        llm::{rig::provider_transport, store::InferenceStore},
    },
    core::params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_deep_waiting_approval_is_private_and_stop_invalidates_exact_request() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let room_id = Uuid::new_v4();
    let unique = room_id.simple();
    let (owner, owner_email) = new_user(&pool, &format!("waiting-owner-{unique}")).await;
    let (peer, peer_email) = new_user(&pool, &format!("waiting-requester-{unique}")).await;
    let (agent, connection, service, owner_sender) =
        create_room(&pool, room_id, owner, "http://fixture.invalid/v1").await;
    let manage = role(&pool, &format!("waiting-send-{unique}"), SEND).await;
    let read = role(&pool, &format!("waiting-read-{unique}"), ACCESS).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_ACCESS','PERMISSION_DECIDE')",
    )
    .bind(manage)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default)
         VALUES ($1,$2,true),($1,$3,false),($4,$3,true)",
    )
    .bind(owner)
    .bind(manage)
    .bind(read)
    .bind(peer)
    .execute(&pool)
    .await
    .unwrap();
    let team_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups (name, description) VALUES ($1,'Synthetic collaboration') RETURNING id",
    ).bind(format!("Team {unique}")).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.team_users (team_id,user_id) VALUES ($1,$2)")
        .bind(team_id)
        .bind(peer)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.agent_teams (team_id,agent_id) VALUES ($1,$2)")
        .bind(team_id)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver = 'claude_embedded' WHERE id = $1")
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema)
         VALUES ('agent','Agent','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let directory: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code = 'agent' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
         VALUES ($1,'team_list',true,'ask')",
    )
    .bind(directory)
    .execute(&pool)
    .await
    .unwrap();
    let other_room = Uuid::new_v4();
    let peer_sender = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_users (id,service_id,galaris_user_id,external_id,display_name)
         VALUES ($1,$2,$3,$4,'Fixture requester')",
    ).bind(peer_sender).bind(service).bind(peer).bind(format!("user:{peer}"))
     .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
         VALUES ($1,$2,$3,'Second fixture','direct','text')",
    ).bind(other_room).bind(connection).bind(other_room.to_string()).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.messenger_room_users (room_id,user_id,role)
         SELECT $1,user_id,'member' FROM public.messenger_room_users WHERE room_id=$2 AND role='member'
         UNION ALL SELECT $1,$3,'owner'",
    ).bind(other_room).bind(room_id).bind(peer_sender).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let auth_key = params::auth_key(&pool, &encryption).await.unwrap();
    let owner_token = token(owner, &owner_email, manage, &auth_key);
    let reader = token(owner, &owner_email, read, &auth_key);
    let peer_token = token(peer, &peer_email, read, &auth_key);
    let mut db = pool.begin().await.unwrap();
    let (submission, approval) = park(
        &mut db,
        &encryption,
        room_id,
        agent,
        connection,
        service,
        owner_sender,
        owner,
    )
    .await;
    db.commit().await.unwrap();
    let mut db = pool.begin().await.unwrap();
    let (other_submission, other_approval) = park(
        &mut db,
        &encryption,
        other_room,
        agent,
        connection,
        service,
        peer_sender,
        peer,
    )
    .await;
    db.commit().await.unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/chat/rooms", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes().merge(message_router::routes()).with_state(state),
        )
        .await
        .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let own = format!("{base}/{room_id}/deep");
    let other = format!("{base}/{other_room}/deep");
    let waiting = client
        .get(&own)
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(waiting["submissions"][0]["state"], "running");
    assert_eq!(waiting["submissions"][0]["approvals"], json!([approval]));
    let planning_model: i32 = sqlx::query_scalar(
        "UPDATE public.llm_profiles p SET text_standard_llm_id=text_low_llm_id
         FROM public.agents a WHERE a.id=$1 AND a.profile_id=p.id RETURNING p.text_standard_llm_id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.llm_providers p SET catalog_code='anthropic-api',api_key=$2
         FROM public.llms m WHERE m.id=$1 AND m.llm_provider_id=p.id",
    )
    .bind(planning_model)
    .bind(encryption.encrypt("synthetic-waiting-queue-key"))
    .execute(&pool)
    .await
    .unwrap();
    let queued = client.post(format!("{base}/{room_id}/messages")).bearer_auth(&owner_token)
        .header("content-type","application/json")
        .body(json!({"client_message_id":Uuid::new_v4(),"text":"@deep Attends la décision en cours."}).to_string())
        .send().await.unwrap();
    let status = queued.status();
    let queued: Value = queued.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{queued:?}");
    let queued_id: Uuid = serde_json::from_value(queued["id"].clone()).unwrap();
    let store = InferenceStore::new(pool.clone());
    execution::recover_terminal(&pool, &store, Some(&encryption))
        .await
        .unwrap();
    let queued_state: (Uuid, String, bool) = sqlx::query_as(
        "SELECT id,state,lease_token IS NULL AND lease_until IS NULL FROM public.deep_submissions WHERE message_id=$1",
    ).bind(queued_id).fetch_one(&pool).await.unwrap();
    assert_eq!((queued_state.1.as_str(), queued_state.2), ("queued", true));
    let inference_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.llm_inferences WHERE request->>'run_id'=$1",
    )
    .bind(queued_state.0.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inference_count, 0);
    assert_eq!(
        client
            .post(format!("{own}/{}/stop", queued_state.0))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    sqlx::query(
        "UPDATE public.llm_providers p SET catalog_code=NULL,api_key=NULL
         FROM public.llms m WHERE m.id=$1 AND m.llm_provider_id=p.id",
    )
    .bind(planning_model)
    .execute(&pool)
    .await
    .unwrap();
    let peer_view = client
        .get(&other)
        .bearer_auth(&peer_token)
        .send()
        .await
        .unwrap();
    assert_eq!(peer_view.status(), StatusCode::OK);
    let peer_view = peer_view.json::<Value>().await.unwrap();
    assert_eq!(peer_view["submissions"][0]["id"], json!(other_submission));
    assert_eq!(peer_view["submissions"][0]["state"], "running");
    assert_eq!(peer_view["submissions"][0]["approvals"], json!([]));
    let stop = format!("{own}/{submission}/stop");
    assert_eq!(
        client
            .post(&stop)
            .bearer_auth(&reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("{own}/{other_submission}/stop"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    // A possible-effect row contradicts the sealed pre-dispatch wait. It must
    // remain untouched until the effect owner can reconcile it.
    sqlx::query("UPDATE public.service_action_authorizations SET status='executing' WHERE id=$1")
        .bind(approval)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .post(&stop)
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        authorization(&pool, approval).await,
        ("executing".into(), true, false)
    );
    sqlx::query("UPDATE public.service_action_authorizations SET status='pending' WHERE id=$1")
        .bind(approval)
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            client
                .post(&stop)
                .bearer_auth(&owner_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let cancelled = client
        .get(&own)
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cancelled["submissions"][0]["state"], "cancelled");
    assert_eq!(cancelled["submissions"][0]["approvals"], json!([]));
    assert_eq!(
        authorization(&pool, approval).await,
        ("invalidated".into(), false, false)
    );
    assert_eq!(
        authorization(&pool, other_approval).await,
        ("pending".into(), true, false)
    );
    let untouched: String =
        sqlx::query_scalar("SELECT state FROM public.deep_submissions WHERE id=$1")
            .bind(other_submission)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(untouched, "waiting_approval");

    // A verified, already local receipt stays immutable if Stop wins before
    // the next Claude turn can be admitted.
    let mut db = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE public.service_action_authorizations
         SET status='approved',decision_source='human',decided_at=clock_timestamp()
         WHERE id=$1",
    )
    .bind(other_approval)
    .execute(&mut *db)
    .await
    .unwrap();
    assert!(
        resolve_waiting(
            &mut db,
            &encryption,
            other_room,
            other_submission,
            other_approval,
        )
        .await
        .unwrap()
        .is_some()
    );
    db.commit().await.unwrap();
    let receipt: String = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(other_approval)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='CHAT_SEND'",
    )
    .bind(read)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        client
            .post(format!("{other}/{other_submission}/stop"))
            .bearer_auth(&peer_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let settled: (String, String, String) = sqlx::query_as(
        "SELECT a.status,a.encrypted_receipt,d.state FROM public.service_action_authorizations a
         CROSS JOIN public.deep_submissions d WHERE a.id=$1 AND d.id=$2",
    )
    .bind(other_approval)
    .bind(other_submission)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(settled, ("completed".into(), receipt, "cancelled".into()));

    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM public.llm_calls WHERE agent_id=$1")
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 0);
    server.abort();
}

async fn park(
    db: &mut Transaction<'_, Postgres>,
    encryption: &Encryption,
    room_id: Uuid,
    agent: i32,
    connection: i32,
    service: i32,
    sender: Uuid,
    requester: i32,
) -> (Uuid, Uuid) {
    let message_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_messages
            (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
             sender_messenger_user_id,requester_user_id,user_id,status,text)
         VALUES ($1,$2,$3,'internal',$4,'inbound',$5,$6,$7,$8,'admitted','Fixture question')",
    )
    .bind(message_id)
    .bind(connection)
    .bind(service)
    .bind(message_id.to_string())
    .bind(room_id)
    .bind(sender)
    .bind(requester)
    .bind(format!("user:{requester}"))
    .execute(&mut **db)
    .await
    .unwrap();
    let claim = DeepClaim {
        session_id: Uuid::new_v4(),
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: agent,
        model_id: 17,
        model_code: "synthetic-model".into(),
        request_limit: Some(5),
        reasoning_effort: None,
        driver: DeepDriver::ClaudeEmbedded,
    };
    sqlx::query(
        "INSERT INTO public.deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target)
         VALUES ($1,$2,$3,$4,'claude_embedded',$5)",
    ).bind(claim.session_id).bind(room_id).bind(agent).bind(requester)
     .bind(json!({
        "provider_code":"claude_embedded","target_ref":format!("agent:{agent}:driver:claude_embedded"),
        "transport":"embedded","ready":true,"revision":"","metadata":{"rust_native_text":true},
     })).execute(&mut **db).await.unwrap();
    sqlx::query(
        "INSERT INTO public.deep_submissions
            (id,session_id,message_id,state,last_sequence,lease_token,lease_until,inference_admission)
         VALUES ($1,$2,$3,'running',0,$4,clock_timestamp()+interval '2 minutes',$5)",
    ).bind(claim.submission_id).bind(claim.session_id).bind(message_id).bind(claim.lease_token)
     .bind(json!({
        "model_id":claim.model_id,"model_code":claim.model_code,"request_limit":5,"reasoning_effort":null,
        "claim":claim.lease_token,"tool_call_limit":2,"tool_calls_used":0,
     })).execute(&mut **db).await.unwrap();
    let approval = reserve_and_park(
        db,
        encryption,
        &claim,
        TeamListCall {
            provider_id: "toolu_fixture_round".into(),
            arguments: Map::new(),
        },
    )
    .await
    .unwrap();
    (claim.submission_id, approval)
}

async fn authorization(pool: &PgPool, request_id: Uuid) -> (String, bool, bool) {
    sqlx::query_as(
        "SELECT status, encrypted_arguments IS NOT NULL, encrypted_receipt IS NOT NULL
         FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(request_id)
    .fetch_one(pool)
    .await
    .unwrap()
}
