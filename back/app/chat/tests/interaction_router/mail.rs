use super::*;
use crate::app::chat::message_router::tests::{session_token, wait_for_lock};

async fn dialogue_during_approval(
    pool: &sqlx::PgPool,
    viewer: i32,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let mut approval = pool.begin().await?;
    let mut chat = pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *chat)
        .await?;
    sqlx::query("SELECT id FROM public.users WHERE id=$1 FOR UPDATE")
        .bind(viewer)
        .fetch_one(&mut *approval)
        .await?;
    let check = crate::app::agent::dialogue::lock_human_dialogue(&mut chat, agent, viewer);
    tokio::pin!(check);
    tokio::select! {
        result = &mut check => panic!("Expected to wait for the approver, got {result:?}"),
        blocked = wait_for_lock(&mut approval, pid) => blocked?,
    }
    // The approval must still be able to lock the agent before it commits.
    let lock_agent = "SELECT id FROM public.agents WHERE id=$1 FOR NO KEY UPDATE SKIP LOCKED";
    sqlx::query(lock_agent)
        .bind(agent)
        .fetch_one(&mut *approval)
        .await?;
    approval.rollback().await?;
    assert!(check.await?);
    assert!(
        sqlx::query(lock_agent)
            .bind(agent)
            .fetch_optional(pool)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_mail_approval_reviews_once_and_preserves_uncertain_delivery() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    member.grant("CHAT_SEND", true).await;
    member.grant("PERMISSION_DECIDE", true).await;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    dialogue_during_approval(&pool, member.viewer, agent)
        .await
        .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO services(code,label,description,connection_schema)
        VALUES($1,'Synthetic mail','','{}') RETURNING id",
    )
    .bind(format!("mail-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = session_token(&pool, member.viewer, &email, member.role, &key).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/interactions",
        listener.local_addr().unwrap(),
        member.room
    );
    let app = crate::app::chat::history_router::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();

    for (option, status) in [
        ("reject", "pending_approval"),
        ("approve", "pending_approval"),
        ("approve", "uncertain"),
        ("reject", "rebound"),
    ] {
        let rebound = status == "rebound";
        let status = if rebound { "pending_approval" } else { status };
        let mut tx = pool.begin().await.unwrap();
        let prompt = member.append(&mut tx, member.sender, false).await;
        let id = Uuid::new_v4();
        let delivery = Uuid::new_v4();
        let authorization = if status == "pending_approval" && option == "approve" {
            let permit = Uuid::new_v4();
            sqlx::query("INSERT INTO service_action_authorizations
                (id,operation_key,agent_id,approver_user_id,connection_id,service_id,source,capability_kind,capability_name,
                runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,encrypted_arguments,preview,expires_at)
                VALUES($1,$2,$3,$4,$5,$6,'domain','tool','mail_send','internal',$2,'fixture','fixture','software','ask','pending',1,
                'synthetic','synthetic',now()+interval '1 hour')")
                .bind(permit).bind(permit.to_string()).bind(agent).bind(member.viewer)
                .bind(connection).bind(service).execute(&mut *tx).await.unwrap();
            Some(permit)
        } else {
            None
        };
        sqlx::query("INSERT INTO mail_outbound_deliveries
            (id,connection_id,agent_id,idempotency_key,payload_fingerprint,rfc_message_id,ai_disclosure_version,
             status,approval_required,authorization_id,approver_user_id,accepted_recipients,rejected_recipients)
            VALUES($1,$2,$3,$4,'synthetic','synthetic@example.test','1',$5,true,$6,$7,0,0)")
            .bind(delivery).bind(connection).bind(agent).bind(delivery.to_string())
            .bind(status).bind(authorization).bind(member.viewer).execute(&mut *tx).await.unwrap();
        let metadata =
            json!({"delivery_id":delivery,"idempotency_key":format!("mail-approval:{delivery}")});
        sqlx::query("INSERT INTO messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,
            room_id,user_id,title,body,options,metadata,prompt_message_id)
            SELECT $1,$2,'mail_approval',c.agent_id,c.id,c.service_id,r.id::text,
            'user:'||$4::integer::text,'Mail','Synthetic review',$5,$6,$7
            FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$3")
            .bind(id).bind(&id.simple().to_string()[..12]).bind(member.room).bind(member.viewer)
            .bind(json!([{"id":"approve","label":"Approve"},{"id":"reject","label":"Reject"}]))
            .bind(&metadata).bind(prompt.to_string()).execute(&mut *tx).await.unwrap();
        if status == "uncertain" || rebound {
            // Recover after the journal committed, before the interaction settled.
            let mut captured = metadata.clone();
            if rebound {
                let other = Uuid::new_v4();
                captured =
                    json!({"delivery_id":other,"idempotency_key":format!("mail-approval:{other}")});
            }
            sqlx::query("UPDATE messenger_interactions SET status='PROCESSING', processing_token=gen_random_uuid(),
                processing_expires_at=now()-interval '1 minute',resolution=$2 WHERE id=$1")
                .bind(id).bind(json!({"option_id":option,"metadata":captured,"kind":"mail_approval","interaction_id":id}))
                .execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let answer = || {
            client
                .post(format!("{base}/{id}/answer"))
                .bearer_auth(&bearer)
                .json(&json!({"option_id":option}))
                .send()
        };
        if rebound {
            assert_eq!(answer().await.unwrap().status(), StatusCode::CONFLICT);
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT status='pending_approval' AND reviewed_at IS NULL
                 FROM mail_outbound_deliveries WHERE id=$1",
                )
                .bind(delivery)
                .fetch_one(&pool)
                .await
                .unwrap()
            );
            sqlx::query("DELETE FROM messenger_interactions WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("DELETE FROM mail_outbound_deliveries WHERE id=$1")
                .bind(delivery)
                .execute(&pool)
                .await
                .unwrap();
            continue;
        }
        if option == "reject" {
            assert_eq!(answer().await.unwrap().status(), StatusCode::CONFLICT);
            member.grant("MAIL_EDIT", true).await;
        }
        for _ in 0..2 {
            let response = answer()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(response["status"], "RESOLVED");
            assert_eq!(response["selected_option_id"], option);
        }
        let (current, reviewer): (String, Option<i32>) = sqlx::query_as(
            "SELECT status,reviewed_by_user_id FROM mail_outbound_deliveries WHERE id=$1",
        )
        .bind(delivery)
        .fetch_one(&pool)
        .await
        .unwrap();
        if option == "reject" {
            assert_eq!(current, "rejected");
            assert_eq!(reviewer, Some(member.viewer));
        } else {
            assert_eq!(current, status);
            assert!(reviewer.is_none());
        }
        if let Some(permit) = authorization {
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT status='approved' AND wake_due_at IS NOT NULL
                FROM service_action_authorizations WHERE id=$1"
                )
                .bind(permit)
                .fetch_one(&pool)
                .await
                .unwrap()
            );
            sqlx::query("DELETE FROM mail_outbound_deliveries WHERE id=$1")
                .bind(delivery)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
                .bind(permit)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    server.abort();
    let _ = server.await;
}
