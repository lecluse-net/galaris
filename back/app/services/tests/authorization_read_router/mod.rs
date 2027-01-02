use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;

mod cancel;
mod coexist;
mod catalogue;
use crate::{
    app::{
        services::providers::conversation::{
            approval_wait::{
                TeamListCall, prepare_resume, reserve_and_park, reserve_scoped_and_park_with_tape,
            },
            inference::{DeepClaim, DeepDriver},
        },
        services::execution_port::claude::PendingToolSession,
        inference::transport::provider_transport,
        services::{
            authorization_read::deep_pending_for_viewer,
            team_directory::{PolicyScope, WIRE_NAME},
        },
    },
    core::{crypto::Encryption, params},
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_deep_authorization_review_and_answer_require_web_role_and_exact_parked_operation()
{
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
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("approval-owner-{marker}")).await;
    let manager = user(&pool, &format!("approval-manager-{marker}")).await;
    let outsider = user(&pool, &format!("approval-outsider-{marker}")).await;
    let decision = role(
        &pool,
        &format!("approval-decision-{marker}"),
        &["PERMISSION_DECIDE", "CHAT_SEND"],
    )
    .await;
    let read = role(
        &pool,
        &format!("approval-read-{marker}"),
        &["PERMISSION_ACCESS"],
    )
    .await;
    let service_only = role(
        &pool,
        &format!("approval-service-{marker}"),
        &["SERVICE_ACCESS"],
    )
    .await;
    let management = role(
        &pool,
        &format!("approval-global-{marker}"),
        &["PERMISSION_DECIDE", "AGENT_MANAGE_ALL"],
    )
    .await;
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
         VALUES($1,$2,true),($1,$3,false),($1,$4,false),($5,$6,true),($7,$2,true)",
    )
    .bind(owner.id)
    .bind(decision)
    .bind(read)
    .bind(service_only)
    .bind(manager.id)
    .bind(management)
    .bind(outsider.id)
    .execute(&pool)
    .await
    .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let decide_token = owner.token(decision, &key);
    let reader = owner.token(read, &key);
    let service_token = owner.token(service_only, &key);
    let manager_token = manager.token(management, &key);
    let outsider_token = outsider.token(decision, &key);
    let user_token = format!("ut_synthetic_approval_{marker}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic approval token','fixture',$2,true)",
    )
    .bind(owner.id)
    .bind(hex::encode(Sha256::digest(user_token.as_bytes())))
    .execute(&pool)
    .await
    .unwrap();

    let (claim, directory_connection) = seed_deep(&pool, owner.id, marker).await;
    let secret = "synthetic_private_team_search";
    let mut tx = pool.begin().await.unwrap();
    let request = reserve_and_park(
        &mut tx,
        &encryption,
        &claim,
        TeamListCall {
            provider_id: "toolu_synthetic_review".into(),
            arguments: serde_json::from_value(json!({"search":secret})).unwrap(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let different_action = duplicate(&pool, request, "file_read").await;
    let unrelated_checkpoint = duplicate(&pool, request, "team_list").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let list_url = format!(
        "http://{}/api/services/action-authorizations",
        listener.local_addr().unwrap()
    );
    let url = format!("{list_url}/{request}");
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    assert_eq!(
        client.get(&list_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for denied in [&service_token, &user_token] {
        assert_eq!(get(client, &url, denied).await.0, StatusCode::FORBIDDEN);
        assert_eq!(
            get(client, &list_url, denied).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        get(client, &url, &outsider_token).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(client, &list_url, &outsider_token).await.1,
        json!({"items":[],"total":0})
    );

    let browser = format!(
        "{list_url}?status=pending&q=TEAM_LIST&offset=0&limit=50&agent_id={}",
        claim.agent_id
    );
    let (status, page) = get(client, &browser, &reader).await;
    assert_eq!(status, StatusCode::OK, "{page:?}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], json!(request));
    assert_eq!(
        page["items"][0]["title"],
        "Consulter l’annuaire partagé des équipes"
    );
    assert_eq!(page["items"][0]["approver_user_id"], owner.id);
    assert_eq!(page["items"][0]["capability_name"], "team_list");
    for (token, can_decide) in [
        (&reader, false),
        (&decide_token, true),
        (&manager_token, false),
    ] {
        let (status, detail) = get(client, &url, token).await;
        assert_eq!(status, StatusCode::OK, "{detail:?}");
        assert_eq!(detail["id"], json!(request));
        for field in ["can_answer", "can_approve", "can_deny"] {
            assert_eq!(detail[field], can_decide);
        }
        assert_eq!(detail["can_remember"], can_decide);
        assert_eq!(detail["can_cancel"], false);
        assert_eq!(detail.get("decision_scope").is_some(), can_decide);
        assert!(!detail.to_string().contains(secret));
        for private in [
            "arguments",
            "encrypted_arguments",
            "encrypted_receipt",
            "context_key",
            "presentation",
            "fingerprint",
        ] {
            assert!(detail.get(private).is_none(), "{private} is private");
        }
    }
    for hidden in [different_action, unrelated_checkpoint] {
        assert_eq!(
            get(client, &format!("{list_url}/{hidden}"), &reader)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }
    let empty = format!("{list_url}?q={secret}");
    assert_eq!(
        get(client, &empty, &reader).await.1,
        json!({"items":[],"total":0})
    );
    assert_eq!(
        get(client, &format!("{list_url}?offset=1&limit=1"), &reader)
            .await
            .1,
        json!({"items":[],"total":1})
    );

    let answer_url = format!("{url}/answer");
    for (token, expected) in [
        (&reader, StatusCode::FORBIDDEN),
        (&service_token, StatusCode::FORBIDDEN),
        (&user_token, StatusCode::FORBIDDEN),
        (&manager_token, StatusCode::CONFLICT),
        (&outsider_token, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            post(client, &answer_url, token, json!({"approved":true}))
                .await
                .status(),
            expected
        );
    }
    for invalid in [
        json!({"remember":false}),
        json!({"approved":true,"remember":null}),
        json!({"approved":" false "}),
        json!([true, false]),
    ] {
        assert_eq!(
            post(client, &answer_url, &decide_token, invalid)
                .await
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    for hidden in [different_action, unrelated_checkpoint, Uuid::new_v4()] {
        assert_eq!(
            post(
                client,
                &format!("{list_url}/{hidden}/answer"),
                &decide_token,
                json!({"approved":true})
            )
            .await
            .status(),
            StatusCode::NOT_FOUND,
        );
    }

    let mut tx = pool.begin().await.unwrap();
    let submissions = [claim.submission_id];
    let visible = deep_pending_for_viewer(
        &mut tx,
        Some(&encryption),
        owner.id,
        claim.agent_id,
        claim.session_id,
        &submissions,
    )
    .await
    .unwrap();
    assert_eq!(visible[&claim.submission_id], [request]);
    let hidden = deep_pending_for_viewer(
        &mut tx,
        Some(&encryption),
        outsider.id,
        claim.agent_id,
        claim.session_id,
        &submissions,
    )
    .await
    .unwrap();
    assert!(hidden.is_empty());
    tx.commit().await.unwrap();

    sqlx::query("UPDATE public.connection_function_state SET state='disabled',enabled=false WHERE connection_id=$1 AND function_name='team_list'")
        .bind(directory_connection).execute(&pool).await.unwrap();
    assert_eq!(get(client, &url, &reader).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        post(client, &answer_url, &decide_token, json!({"approved":true}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE public.connection_function_state SET state='ask',enabled=true WHERE connection_id=$1 AND function_name='team_list'")
        .bind(directory_connection).execute(&pool).await.unwrap();
    assert_eq!(get(client, &url, &reader).await.0, StatusCode::OK);

    sqlx::query("UPDATE public.deep_submissions SET lease_token=gen_random_uuid(),lease_until=clock_timestamp()+interval '1 minute' WHERE id=$1")
        .bind(claim.submission_id).execute(&pool).await.unwrap();
    assert_eq!(get(client, &url, &reader).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        post(client, &answer_url, &decide_token, json!({"approved":true}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(client, &browser, &reader).await.1,
        json!({"items":[],"total":0})
    );
    sqlx::query("UPDATE public.deep_submissions SET lease_token=NULL,lease_until=NULL WHERE id=$1")
        .bind(claim.submission_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(client, &url, &reader).await.0, StatusCode::OK);

    sqlx::query("UPDATE public.service_action_authorizations SET expires_at=clock_timestamp() - interval '1 second' WHERE id=$1")
        .bind(request).execute(&pool).await.unwrap();
    assert_eq!(
        get(client, &url, &decide_token).await.1["can_answer"],
        false
    );
    assert_eq!(
        post(client, &answer_url, &decide_token, json!({"approved":true}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE public.service_action_authorizations SET expires_at=clock_timestamp() + interval '1 hour' WHERE id=$1")
        .bind(request).execute(&pool).await.unwrap();

    let (a, b) = tokio::join!(
        post(
            client,
            &answer_url,
            &decide_token,
            json!({"approved":"OFF","remember":0.0,"ignored":"synthetic"})
        ),
        post(
            client,
            &answer_url,
            &decide_token,
            json!({"approved":false,"remember":false})
        ),
    );
    let (accepted, repeated) = if a.status() == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(
        accepted.json::<Value>().await.unwrap(),
        json!({"accepted":true})
    );
    assert_eq!(repeated.status(), StatusCode::CONFLICT);
    assert_eq!(
        post(client, &answer_url, &decide_token, json!({"approved":true}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let (status, denied) = get(client, &url, &decide_token).await;
    assert_eq!(status, StatusCode::OK, "{denied:?}");
    assert_eq!(denied["status"], "denied");
    assert_eq!(denied["selected_option_id"], "deny");
    assert_eq!(denied["can_answer"], false);
    for remember in [json!(true), json!("YES")] {
        assert_eq!(
            post(
                client,
                &answer_url,
                &decide_token,
                json!({"approved":true,"remember":remember})
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
    }
    assert_decision(&pool, &claim, request, false).await;

    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
        .bind(request)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(client, &url, &reader).await.0, StatusCode::NOT_FOUND);

    let room = Uuid::new_v4();
    let (claim, directory_connection) = seed_deep(&pool, owner.id, room).await;
    let mut tx = pool.begin().await.unwrap();
    let directory_service =
        sqlx::query_scalar("SELECT service_id FROM public.connections WHERE id=$1")
            .bind(directory_connection)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let call = TeamListCall {
        provider_id: "toolu_synthetic_review_allow".into(),
        arguments: serde_json::from_value(json!({"search":secret})).unwrap(),
    };
    let tape = pending_tape(&call);
    let request = reserve_scoped_and_park_with_tape(
        &mut tx,
        &encryption,
        &claim,
        PolicyScope {
            connection_id: directory_connection,
            service_id: directory_service,
        },
        call,
        tape,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let url = format!("{list_url}/{request}");
    let answer_url = format!("{url}/answer");
    let accepted = post(client, &answer_url, &decide_token, json!({"approved":true})).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(
        accepted.json::<Value>().await.unwrap(),
        json!({"accepted":true})
    );
    assert_eq!(
        post(
            client,
            &answer_url,
            &decide_token,
            json!({"approved":false})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let (status, approved) = get(client, &url, &decide_token).await;
    assert_eq!(status, StatusCode::OK, "{approved:?}");
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["selected_option_id"], "allow");
    assert_eq!(approved["can_answer"], false);
    assert_decision(&pool, &claim, request, true).await;

    let mut resume_tx = pool.begin().await.unwrap();
    let evidence = prepare_resume(
        &mut resume_tx,
        &encryption,
        room,
        claim.submission_id,
        request,
    )
    .await
    .unwrap()
    .unwrap();
    let mut successor = claim.clone();
    successor.lease_token = Uuid::new_v4();
    let running = evidence.seal_running(&encryption, &successor).unwrap();
    sqlx::query(
        "UPDATE public.deep_submissions SET state='running', lease_token=$2,
                lease_until=clock_timestamp()+interval '1 minute', encrypted_checkpoint=$3,
                inference_admission=jsonb_set(inference_admission,'{claim}',to_jsonb($2::uuid))
         WHERE id=$1 AND encrypted_checkpoint=$4",
    )
    .bind(claim.submission_id)
    .bind(successor.lease_token)
    .bind(&running)
    .bind(evidence.waiting_checkpoint())
    .execute(&mut *resume_tx)
    .await
    .unwrap();
    // The browser refresh can see the recorded decision while the worker's
    // successor is uncommitted and must not wait for its write locks.
    let (status, during) =
        tokio::time::timeout(Duration::from_secs(3), get(client, &url, &decide_token))
            .await
            .expect("decision history should not block on resume");
    assert_eq!(status, StatusCode::OK, "{during:?}");
    assert_eq!(during["status"], "approved");
    resume_tx.commit().await.unwrap();
    for token in [&reader, &decide_token, &manager_token] {
        let (status, completed) = get(client, &url, token).await;
        assert_eq!(status, StatusCode::OK, "{completed:?}");
        assert_eq!(completed["status"], "completed");
        assert_eq!(completed["selected_option_id"], "allow");
        for field in [
            "can_answer",
            "can_approve",
            "can_deny",
            "can_remember",
            "can_cancel",
        ] {
            assert_eq!(completed[field], false);
        }
        assert!(!completed.to_string().contains(secret));
        for field in [
            "arguments",
            "encrypted_arguments",
            "encrypted_receipt",
            "context_key",
            "result",
        ] {
            assert!(completed.get(field).is_none());
        }
    }
    assert_eq!(
        get(client, &url, &outsider_token).await.0,
        StatusCode::NOT_FOUND
    );
    let mut tx = pool.begin().await.unwrap();
    let pending = deep_pending_for_viewer(
        &mut tx,
        Some(&encryption),
        owner.id,
        claim.agent_id,
        claim.session_id,
        &[claim.submission_id],
    )
    .await
    .unwrap();
    assert!(pending.is_empty());
    tx.commit().await.unwrap();

    sqlx::query("UPDATE public.deep_submissions SET encrypted_checkpoint=$2 WHERE id=$1")
        .bind(claim.submission_id)
        .bind(evidence.waiting_checkpoint())
        .execute(&pool)
        .await
        .unwrap();
    assert_hidden_decision(client, &url, &answer_url, &decide_token).await;
    sqlx::query("UPDATE public.deep_submissions SET encrypted_checkpoint=$2, state='completed', lease_token=NULL, lease_until=NULL WHERE id=$1")
        .bind(claim.submission_id).bind(&running).execute(&pool).await.unwrap();
    assert_eq!(
        get(client, &url, &decide_token).await.1["status"],
        "completed"
    );
    for token in [&decide_token, &manager_token] {
        assert_eq!(
            post(client, &answer_url, token, json!({"approved":false}))
                .await
                .status(),
            StatusCode::CONFLICT,
        );
    }
    assert_hidden_decision(client, &url, &answer_url, &outsider_token).await;
    let receipt: String = sqlx::query_scalar(
        "SELECT encrypted_receipt FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(request)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut forged: Value = serde_json::from_str(&encryption.decrypt(&receipt).unwrap()).unwrap();
    forged["content"] = json!("synthetic wrong receipt");
    sqlx::query("UPDATE public.service_action_authorizations SET encrypted_receipt=$2 WHERE id=$1")
        .bind(request)
        .bind(encryption.encrypt(&forged.to_string()))
        .execute(&pool)
        .await
        .unwrap();
    assert_hidden_decision(client, &url, &answer_url, &decide_token).await;
    sqlx::query("UPDATE public.service_action_authorizations SET encrypted_receipt=$2 WHERE id=$1")
        .bind(request)
        .bind(receipt)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, &url, &decide_token).await.1["status"],
        "completed"
    );
    sqlx::query("DELETE FROM public.messenger_room_users m USING public.messenger_users u WHERE m.room_id=$1 AND m.user_id=u.id AND u.galaris_user_id=$2")
        .bind(room).bind(owner.id).execute(&pool).await.unwrap();
    for token in [&decide_token, &manager_token] {
        assert_hidden_decision(client, &url, &answer_url, token).await;
    }
    server.abort();
}

async fn assert_hidden_decision(client: &Client, url: &str, answer_url: &str, token: &str) {
    assert_eq!(get(client, url, token).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        post(client, answer_url, token, json!({"approved":false}))
            .await
            .status(),
        StatusCode::NOT_FOUND,
    );
}

fn pending_tape(call: &TeamListCall) -> PendingToolSession {
    let scratch = PathBuf::from(
        std::env::var_os("TMPDIR").expect("container tests require an explicit scratch path"),
    )
    .join(format!("galaris-permission-history-{}", Uuid::new_v4()));
    let project: String = scratch
        .to_string_lossy()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let folder = scratch.join("projects").join(project);
    fs::create_dir_all(&folder).unwrap();
    let session = Uuid::new_v4();
    let user = Uuid::new_v4();
    let message = json!({"uuid":user,"sessionId":session,"type":"user","parentUuid":null,
        "message":{"role":"user","content":"Recherche synthétique."}});
    let tool = json!({"uuid":Uuid::new_v4(),"sessionId":session,"type":"assistant","parentUuid":user,
    "message":{"id":"msg_synthetic","role":"assistant","content":[{
        "type":"tool_use","name":WIRE_NAME,"id":call.provider_id,"input":call.arguments,
    }]}});
    fs::write(
        folder.join(format!("{session}.jsonl")),
        format!("{message}\n{tool}\n"),
    )
    .unwrap();
    let tape = PendingToolSession::capture(&scratch, session, &call.provider_id, &call.arguments);
    fs::remove_dir_all(scratch).unwrap();
    tape.unwrap()
}

async fn assert_decision(pool: &PgPool, claim: &DeepClaim, request: Uuid, approved: bool) {
    let recorded = sqlx::query_scalar::<_, bool>(
        "SELECT r.decision_source='human' AND r.decided_at IS NOT NULL
             AND r.status=CASE WHEN $3 THEN 'approved' ELSE 'denied' END
             AND (r.encrypted_arguments IS NOT NULL)=$3
             AND (r.finished_at IS NULL)=$3
             AND r.claimed_at IS NULL AND r.encrypted_receipt IS NULL
             AND d.state='waiting_approval' AND d.lease_token IS NULL AND d.lease_until IS NULL
         FROM public.service_action_authorizations r CROSS JOIN public.deep_submissions d
         WHERE r.id=$1 AND d.id=$2",
    )
    .bind(request)
    .bind(claim.submission_id)
    .bind(approved)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(recorded, "only the human decision should be recorded here");
}

struct User {
    id: i32,
    email: String,
}

impl User {
    fn token(&self, role: i32, key: &str) -> String {
        encode(&Header::default(), &json!({"sub":self.email,"user_id":self.id,"role_id":role,"exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key")).unwrap()
    }
}

async fn user(pool: &PgPool, name: &str) -> User {
    let email = format!("{name}@example.invalid");
    let id = sqlx::query_scalar("INSERT INTO public.users (email,hashed_password,is_active,language) VALUES ($1,'synthetic',true,'fr') RETURNING id")
        .bind(&email).fetch_one(pool).await.unwrap();
    User { id, email }
}

async fn role(pool: &PgPool, name: &str, privileges: &[&str]) -> i32 {
    let id = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(id).bind(privileges).execute(pool).await.unwrap();
    id
}

async fn seed_deep(pool: &PgPool, owner: i32, room: Uuid) -> (DeepClaim, i32) {
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES ('chat','Chat','','{}'), ('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let (agent, chat_connection, chat_service, directory_connection): (i32, i32, i32, i32) = sqlx::query_as(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id),
              agent AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name,agent_driver)
                        SELECT $1,id,$2,'Synthetic','Reviewer','claude_embedded' FROM title RETURNING id),
              chat AS (INSERT INTO connections(service_id,agent_id,active)
                        SELECT s.id,a.id,true FROM services s CROSS JOIN agent a WHERE s.code='chat'
                        RETURNING id,service_id,agent_id),
              directory AS (INSERT INTO connections(service_id,agent_id,active)
                        SELECT s.id,a.id,true FROM services s CROSS JOIN agent a WHERE s.code='agent'
                        RETURNING id)
         SELECT chat.agent_id,chat.id,chat.service_id,directory.id FROM chat CROSS JOIN directory",
    ).bind(owner).bind(format!("approval-agent-{}", room.simple())).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'team_list',true,'ask')")
        .bind(directory_connection).execute(pool).await.unwrap();
    let (message, session) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "WITH room AS (INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                       VALUES($1,$2,$1::uuid::text,'Synthetic','direct','text') RETURNING id),
              human AS (INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name)
                        VALUES(gen_random_uuid(),$3,$4,'user:' || $4::integer::text,'Synthetic')
                        ON CONFLICT (service_id,galaris_user_id) DO UPDATE SET display_name=EXCLUDED.display_name
                        RETURNING id,external_id),
              assistant AS (INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai)
                        VALUES(gen_random_uuid(),$3,$5,'agent:' || $5::integer::text,'Synthetic',true) RETURNING id),
              members AS (INSERT INTO messenger_room_users(room_id,user_id,role)
                        SELECT room.id,human.id,'owner' FROM room CROSS JOIN human
                        UNION ALL SELECT room.id,assistant.id,'member' FROM room CROSS JOIN assistant),
              journal AS (INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                         direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,requester_user_id,
                         room_id,user_id,status)
                        SELECT $6,$2,$3,'internal',$6::uuid::text,'inbound',room.id,human.id,human.id,$4,room.id::text,
                            human.external_id,'admitted' FROM room CROSS JOIN human)
         INSERT INTO deep_sessions(id,room_id,agent_id,requester_user_id,driver_code,target)
         SELECT $7,room.id,$5,$4,'claude_embedded',$8 FROM room",
    )
    .bind(room).bind(chat_connection).bind(chat_service).bind(owner).bind(agent).bind(message).bind(session)
    .bind(json!({"provider_code":"claude_embedded","target_ref":format!("agent:{agent}:driver:claude_embedded"),
        "transport":"embedded","ready":true,"metadata":{"rust_native_text":true}}))
    .execute(pool).await.unwrap();
    let model_code = format!("approval-model-{}", room.simple());
    let model_id = sqlx::query_scalar(
        "WITH provider AS (INSERT INTO llm_providers(name,base_url) VALUES($1,'http://fixture.invalid/v1') RETURNING id)
         INSERT INTO llms(llm_provider_id,code,llm_name,label)
         SELECT id,$1,'synthetic-model','Synthetic' FROM provider RETURNING id",
    ).bind(&model_code).fetch_one(pool).await.unwrap();
    let claim = DeepClaim {
        session_id: session,
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: agent,
        model_id,
        model_code,
        reasoning_effort: None,
        request_limit: Some(3),
        driver: DeepDriver::ClaudeEmbedded,
    };
    sqlx::query(
        "INSERT INTO deep_submissions(id,session_id,message_id,state,last_sequence,lease_token,lease_until,inference_admission)
         VALUES($1,$2,$3,'running',0,$4,clock_timestamp()+interval '45 seconds',$5)",
    )
    .bind(claim.submission_id).bind(session).bind(message).bind(claim.lease_token)
    .bind(json!({"model_id":claim.model_id,"model_code":claim.model_code,"reasoning_effort":null,
        "request_limit":claim.request_limit,"claim":claim.lease_token,"tool_call_limit":2,"tool_calls_used":0}))
    .execute(pool).await.unwrap();
    (claim, directory_connection)
}

async fn duplicate(pool: &PgPool, original: Uuid, capability: &str) -> Uuid {
    let other = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
             service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,fingerprint,
             configuration_fingerprint,policy_source,mode,policy_version,encrypted_arguments,preview,expires_at)
         SELECT $1,$1::uuid::text,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,$2,
             runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,policy_version,
             encrypted_arguments,preview,expires_at FROM public.service_action_authorizations WHERE id=$3",
    ).bind(other).bind(capability).bind(original).execute(pool).await.unwrap();
    other
}

async fn get(client: &Client, url: &str, token: &str) -> (StatusCode, Value) {
    let response = client.get(url).bearer_auth(token).send().await.unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

async fn post(client: &Client, url: &str, token: &str, decision: Value) -> reqwest::Response {
    client
        .post(url)
        .bearer_auth(token)
        .json(&decision)
        .send()
        .await
        .unwrap()
}
