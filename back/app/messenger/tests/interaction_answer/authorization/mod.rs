use super::*;
use crate::{
    app::{messenger::choices, services::team_directory::approval},
    core::user,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgPool};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_authorization_requires_the_linked_live_action_and_settles_once() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut db = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *db)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4().simple().to_string();
    let key = Encryption::from_master_key(Some("synthetic chat approval test key"), false).unwrap();
    let (agent, owner): (i32,i32) = sqlx::query_as(
        "WITH person AS (
           INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO titles(label,gender) VALUES('Fixture','N') RETURNING id)
         INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver)
         SELECT $2,person.id,title.id,'Chat','Approval','internal' FROM person CROSS JOIN title
         RETURNING id,user_id",
    ).bind(format!("approval-{marker}@example.invalid")).bind(format!("chat-{marker}"))
        .fetch_one(&mut *db).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("chat-{marker}"))
        .fetch_one(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','PERMISSION_DECIDE')",
    )
    .bind(role)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *db)
        .await
        .unwrap();
    let mut actor = Actor {
        user: user::profile(&mut *db, owner).await.unwrap(),
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
        VALUES ('agent','Agent','','{}'),('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code IN ('agent','chat')",
    )
    .bind(agent)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT c.id,'team_list',true,'ask' FROM connections c JOIN services s ON s.id=c.service_id
        WHERE s.code='agent' AND c.agent_id=$1",
    )
    .bind(agent)
    .execute(&mut *db)
    .await
    .unwrap();
    let token: i32 = sqlx::query_scalar(
        "INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,$2,$3,true,false) RETURNING id",
    )
    .bind(agent)
    .bind(key.encrypt(&marker))
    .bind(hex::encode(Sha256::digest(marker.as_bytes())))
    .fetch_one(&mut *db)
    .await
    .unwrap();

    // Reserve a real, sealed operation and deliver the exact private prompt.
    let proposal = approval::principal::propose(
        &mut db,
        agent,
        token,
        approval::Action::List,
        Uuid::new_v4(),
        json!({"search": "synthetic"}),
    )
    .await
    .unwrap();
    let request = approval::reserve(&mut db, &key, &proposal)
        .await
        .unwrap()
        .id;
    let parallel = approval::principal::propose(
        &mut db,
        agent,
        token,
        approval::Action::List,
        Uuid::new_v4(),
        json!({"search":"another topic"}),
    )
    .await
    .unwrap();
    let second = approval::reserve(&mut db, &key, &parallel)
        .await
        .unwrap()
        .id;
    let mut rolled_back = db.begin().await.unwrap();
    choices::notify(
        &mut rolled_back,
        agent,
        owner,
        request,
        "Synthetic directory read",
        None,
    )
    .await
    .unwrap();
    rolled_back.rollback().await.unwrap();
    sqlx::query("UPDATE users SET language='fr' WHERE id=$1")
        .bind(owner)
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();
    crate::app::services::authorization_read::notifications::verify(
        &pool, &key, request, second, role, token,
    )
    .await;
    let mut db = pool.begin().await.unwrap();
    let (id, metadata): (Uuid, Value) = sqlx::query_as(
        "SELECT i.id,i.metadata FROM messenger_interactions i JOIN service_action_authorizations a
         ON a.interaction_id=i.id WHERE a.id=$1 AND i.status='PENDING' FOR UPDATE OF i",
    )
    .bind(request)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    for (linked, option) in [
        (Uuid::new_v4(), "allow"),
        (Uuid::new_v4(), "allow_always"),
        (id, "other"),
    ] {
        assert_eq!(
            apply(
                &mut db,
                Some(&key),
                &actor,
                agent,
                linked,
                &metadata,
                option
            )
            .await
            .unwrap_err()
            .status(),
            StatusCode::CONFLICT
        );
    }
    actor.web_session = false;
    assert_eq!(
        apply(&mut db, Some(&key), &actor, agent, id, &metadata, "allow")
            .await
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );
    actor.web_session = true;
    let mut disabled = db.begin().await.unwrap();
    sqlx::query("UPDATE agent_mcp_tokens SET enabled=false WHERE id=$1")
        .bind(token)
        .execute(&mut *disabled)
        .await
        .unwrap();
    assert_eq!(
        apply(
            &mut disabled,
            Some(&key),
            &actor,
            agent,
            id,
            &metadata,
            "allow"
        )
        .await
        .unwrap_err()
        .status(),
        StatusCode::CONFLICT
    );
    disabled.rollback().await.unwrap();

    // Each decision and its connection policy must roll back with the Chat writer.
    for (option, status, retained, state) in [
        ("allow", "approved", true, "ask"),
        ("deny", "denied", false, "ask"),
        ("allow_always", "approved", true, "enabled"),
        ("deny_always", "denied", false, "disabled"),
    ] {
        let mut answer = db.begin().await.unwrap();
        apply(
            &mut answer,
            Some(&key),
            &actor,
            agent,
            id,
            &metadata,
            option,
        )
        .await
        .unwrap();
        assert_eq!(
            apply(
                &mut answer,
                Some(&key),
                &actor,
                agent,
                id,
                &metadata,
                "deny"
            )
            .await
            .unwrap_err()
            .status(),
            StatusCode::CONFLICT
        );
        let outcome: (String, bool, bool) = sqlx::query_as(
            "SELECT status,encrypted_arguments IS NOT NULL,
                    decision_source='human' AND decided_at IS NOT NULL AND wake_due_at IS NOT NULL
                    AND claimed_at IS NULL AND encrypted_receipt IS NULL
             FROM service_action_authorizations WHERE id=$1",
        )
        .bind(request)
        .fetch_one(&mut *answer)
        .await
        .unwrap();
        assert_eq!(outcome, (status.into(), retained, true));
        let policy: String = sqlx::query_scalar(
            "SELECT p.state FROM connection_function_state p
             JOIN service_action_authorizations a ON a.connection_id=p.connection_id
               AND a.capability_name=p.function_name AND a.capability_kind=p.capability_kind
             WHERE a.id=$1 AND a.mode=p.state",
        )
        .bind(request)
        .fetch_one(&mut *answer)
        .await
        .unwrap();
        assert_eq!(policy, state);

        // A decision made on the Permissions page may also settle a prompt
        // originally delivered with only one-time options.
        if option.ends_with("_always") {
            sqlx::query("UPDATE messenger_interactions SET options=options - 3 - 2 WHERE id=$1")
                .bind(id)
                .execute(&mut *answer)
                .await
                .unwrap();
        }
        choices::sync_authorizations(&mut answer, Some(request))
            .await
            .unwrap();
        let choice: (String, bool) = sqlx::query_as(
            "SELECT resolution->>'option_id',length(resolution->>'text')>0
             FROM messenger_interactions WHERE id=$1 AND status='RESOLVED'",
        )
        .bind(id)
        .fetch_one(&mut *answer)
        .await
        .unwrap();
        assert_eq!(choice, (option.into(), true));
        answer.rollback().await.unwrap();
    }
    apply(&mut db, Some(&key), &actor, agent, id, &metadata, "deny")
        .await
        .unwrap();
    choices::sync_authorizations(&mut db, Some(request))
        .await
        .unwrap();
    db.commit().await.unwrap();
}
