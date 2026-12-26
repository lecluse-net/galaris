use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration database"]
async fn postgres_work_messenger_directory_binds_identities_without_granting_a_room()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    let ctx = Context::Work { claim, lease_token };
    without_inherited_skills(&mut tx, &ctx, agent).await?;
    let (peer, _) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let human: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(peer.agent_id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='chat' RETURNING id")
        .bind(agent).fetch_one(&mut *tx).await?;
    let catalogue = catalogue(&mut tx, &ctx).await?;
    assert!(!catalogue.iter().any(|d| d.name == "messenger_room_history"));
    let search = catalogue
        .iter()
        .find(|d| d.name == "messenger_search_users")
        .unwrap();
    let call = |query: String| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "lookup".into(),
        tool_name: search.name.clone(),
        arguments: json!({"query":query}).as_object().unwrap().clone(),
        policy: search.policy,
    };
    let lookup = call(format!("user:{human}"));
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, &search.binding, &lookup).await? else {
        panic!("Expected Chat identity")
    };
    let text = value.as_str().unwrap();
    assert!(text.contains(&format!(
        "external_id: user:{human}; service_code: chat; channel: internal; type: human"
    )));
    assert_eq!(text.lines().count(), 1);
    verify_receipt(&mut tx, &ctx, &search.binding, &lookup, &value).await?;
    let peer_call = call(format!("agent:{}", peer.agent_id));
    let Outcome::Completed(peer_value) = invoke(&mut tx, &ctx, &search.binding, &peer_call).await?
    else {
        panic!("Expected a colleague")
    };
    assert!(
        peer_value
            .as_str()
            .unwrap()
            .contains(&format!("type: agent; agent_id: {})", peer.agent_id))
    );
    let rooms: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messenger_rooms WHERE connection_id=$1")
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(rooms, 0);
    Box::pin(check_recipient(&mut tx, &ctx, agent, human, account)).await?;
    sqlx::query("UPDATE agents SET first_name='Renamed' WHERE id=$1")
        .bind(peer.agent_id)
        .execute(&mut *tx)
        .await?;
    verify_receipt(&mut tx, &ctx, &search.binding, &peer_call, &peer_value).await?;
    sqlx::query("UPDATE users SET is_active=false WHERE id=$1")
        .bind(human)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, &search.binding, &lookup, &value)
            .await
            .is_err()
    );
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, &search.binding, &peer_call, &peer_value)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}

async fn check_recipient(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &Context,
    agent: i32,
    other: i32,
    account: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut tx = tx.begin().await?;
    let owner: i32 = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?;
    let sender = Uuid::new_v4();
    let assistant = Uuid::new_v4();
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name)
      SELECT $1,service_id,$2,$3,'Requester' FROM connections WHERE id=$4",
    )
    .bind(sender)
    .bind(owner)
    .bind(format!("user:{owner}"))
    .bind(account)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai)
       SELECT $1,service_id,$2,$3,'Assistant',true FROM connections WHERE id=$4",
    )
    .bind(assistant)
    .bind(agent)
    .bind(format!("agent:{agent}"))
    .bind(account)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type) VALUES($1,$2,$3,'Fixture','direct','text')")
        .bind(room).bind(account).bind(format!("archive-{room}")).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'owner'),($1,$3,'member')")
        .bind(room).bind(sender).bind(assistant).execute(&mut *tx).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("chat-{room}"))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(owner)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CHAT_SEND'").bind(role).execute(&mut *tx).await?;
    Box::pin(check_repository(
        &mut tx, ctx, owner, agent, role, room, account,
    ))
    .await?;
    let defs = catalogue(&mut tx, ctx).await?;
    let history = defs.iter().find(|t| t.name == "messenger_room_history").unwrap();
    let read = |id: Uuid| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "history".into(),
        tool_name: history.name.clone(),
        arguments: json!({"room_id":id}).as_object().unwrap().clone(),
        policy: history.policy,
    };
    let absent = read(Uuid::new_v4());
    let Outcome::Rejected(denial) = invoke(&mut tx, ctx, &history.binding, &absent).await? else {
        panic!("An inaccessible room must return a refusal");
    };
    assert_eq!(denial, crate::app::mcp::native::READ_UNAVAILABLE);
    verify_receipt(&mut tx, ctx, &history.binding, &absent, &denial).await?;
    let own = read(room);
    let Outcome::Completed(page) = invoke(&mut tx, ctx, &history.binding, &own).await? else {
        panic!("The caller's own room must still be readable");
    };
    assert_eq!(page["messages"], json!([]));
    verify_receipt(&mut tx, ctx, &history.binding, &own, &page).await?;
    {
        let mut revoked = tx.begin().await?;
        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
            .bind(account)
            .execute(&mut *revoked)
            .await?;
        assert!(invoke(&mut revoked, ctx, &history.binding, &absent).await.is_err());
        assert!(verify_receipt(&mut revoked, ctx, &history.binding, &absent, &denial).await.is_err());
        revoked.rollback().await?;
    }
    let tool = defs
        .iter()
        .find(|t| t.name == "messenger_send_message_to_user")
        .unwrap();
    let request = |user: String, channel: &str| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "send".into(),
        tool_name: tool.name.clone(),
        arguments: json!({"user":user,"channel":channel,"message":"Synthetic test"})
            .as_object()
            .unwrap()
            .clone(),
        policy: tool.policy,
    };
    for bad in [
        request(format!("user:{other}"), "internal"),
        request(sender.to_string(), "matrix"),
        request("requester".into(), "matrix"),
    ] {
        assert!(matches!(
            invoke(&mut tx, ctx, &tool.binding, &bad).await?,
            Outcome::Rejected(_)
        ));
    }
    // Both forms resolve to the same personal Chat. Roll back the explicit
    // address so the durable delivery below uses only the requester alias.
    {
        let mut probe = tx.begin().await?;
        let explicit = request(sender.to_string(), "internal");
        let Outcome::Completed(value) = invoke(&mut probe, ctx, &tool.binding, &explicit).await? else {
            panic!("Expected explicit Chat identity to remain usable")
        };
        verify_receipt(&mut probe, ctx, &tool.binding, &explicit, &value).await?;
    }
    let valid = request("requester".into(), "internal");
    let mut wait = request("requester".into(), "internal");
    wait.arguments.insert("wait_for_reply".into(), json!(true));
    assert!(matches!(invoke(&mut tx, ctx, &tool.binding, &wait).await?, Outcome::Rejected(_)));
    let Outcome::Completed(value) = invoke(&mut tx, ctx, &tool.binding, &valid).await? else {
        panic!("Expected one accepted message")
    };
    verify_receipt(&mut tx, ctx, &tool.binding, &valid, &value).await?;
    assert!(invoke(&mut tx, ctx, &tool.binding, &valid).await.is_err());
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, ctx, &tool.binding, &valid, &value)
            .await
            .is_err()
    );
    let sent: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messenger_messages WHERE connection_id=$1 AND messenger_room_id=$2")
            .bind(account)
            .bind(room)
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(sent, 1);
    tx.rollback().await?;
    Ok(())
}

async fn check_repository(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &Context,
    owner: i32,
    agent: i32,
    role: i32,
    room: Uuid,
    account: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let Context::Work { claim, .. } = ctx else {
        panic!()
    };
    let mut tx = tx.begin().await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CODE_ACCESS'").bind(role).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('console','Console','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let console:i32=sqlx::query_scalar("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='console' RETURNING id")
        .bind(agent).fetch_one(&mut *tx).await?;
    let repo = Uuid::new_v4();
    sqlx::query("INSERT INTO code_workspaces(id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,generation,connection_fingerprint)
      VALUES($1,$2,$3,$4,'Sample','/home/example/sample','/home/example','[]','generation','fingerprint')")
       .bind(repo).bind(console).bind(agent).bind(owner).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO code_grants(id,workspace_id,user_id,agent_id,mode)
      VALUES(gen_random_uuid(),$1,$2,NULL,'read'),(gen_random_uuid(),$1,NULL,$3,'read')",
    )
    .bind(repo)
    .bind(owner)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let name = "chat_repository_show";
    assert!(
        !catalogue(&mut tx, ctx)
            .await?
            .iter()
            .any(|d| d.name == name)
    );
    let round = Uuid::new_v4();
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,requester_user_id,status,created_at) VALUES($1,$2,$3,'SUCCEEDED',now()-interval '1 minute')").bind(round).bind(room).bind(owner).execute(&mut *tx).await?;
    sqlx::query("UPDATE work SET messenger_connection_id=$2,message_platform='internal',message_group_id=$3 WHERE id=$1")
        .bind(claim.work_id).bind(account).bind(room.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO conversation_work_links(id,round_id,work_id,action_key) VALUES(gen_random_uuid(),$1,$2,'submit:example')").bind(round).bind(claim.work_id).execute(&mut *tx).await?;
    let defs = catalogue(&mut tx, ctx).await?;
    let tool = defs.iter().find(|t| t.name == name).expect("Linked Work");
    let request = |file: &str| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "present".into(),
        tool_name: tool.name.clone(),
        arguments: json!({"repository":format!("galaris://code/{repo}"),"file":file})
            .as_object()
            .unwrap()
            .clone(),
        policy: tool.policy,
    };
    for file in ["../secret", "/tmp/secret", "..\\secret"] {
        assert!(matches!(
            invoke(&mut tx, ctx, &tool.binding, &request(file)).await?,
            Outcome::Rejected(_)
        ));
    }
    // A newer round makes this a historical reference, never a request to
    // replace what the user is currently looking at.
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,requester_user_id) VALUES(gen_random_uuid(),$1,$2)").bind(room).bind(owner).execute(&mut *tx).await?;
    let valid = request("src/main.rs");
    let Outcome::Completed(value) = invoke(&mut tx, ctx, &tool.binding, &valid).await? else {
        panic!()
    };
    assert_eq!(value["status"], "referenced");
    verify_receipt(&mut tx, ctx, &tool.binding, &valid, &value).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM code_display_requests WHERE workspace_id=$1 AND work_id=$2",
    )
    .bind(repo)
    .bind(claim.work_id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(count, 1);
    sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1 AND agent_id=$2")
        .bind(repo)
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, ctx, &tool.binding, &valid, &value)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}
