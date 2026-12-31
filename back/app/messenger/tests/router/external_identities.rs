use super::*;
use crate::app::chat::{history_router, room_list_router};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_chat_external_identity_scope_and_history()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (viewer, token) = reader(&pool, &["CHAT_ACCESS"]).await;
    let (other, _) = reader(&pool, &["CHAT_ACCESS"]).await;
    let service:i32 = sqlx::query_scalar(
        "INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
         VALUES($1,'Synthetic Talk','',$2,$3,$4) RETURNING id")
        .bind(format!("identity-{}",Uuid::new_v4().simple()))
        .bind(json!({"params":{"account":{"type":"string"}}}))
        .bind(json!({"service":crate::modules::ROOM_PROTOCOL.expect("polling fixture"),"param_map":{"login":"account"}}))
        .bind(json!({"account":{"value":"secondary","forced":false}}))
        .fetch_one(&pool).await?;
    let mut agents = Vec::new();
    for (owner, alias) in [(viewer, "primary"), (other, "")] {
        let (agent, connection): (i32, i32) = sqlx::query_as(
            "WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id),
             agent AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
             SELECT $1,id,$2,'Synthetic','Agent' FROM title RETURNING id)
             INSERT INTO connections(service_id,agent_id,active)
             SELECT $3,id,false FROM agent RETURNING agent_id,id",
        )
        .bind(owner)
        .bind(format!("author-{}", Uuid::new_v4().simple()))
        .bind(service)
        .fetch_one(&pool)
        .await?;
        sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'account',$2)")
            .bind(connection).bind(alias).execute(&pool).await?;
        agents.push((agent, connection));
    }
    let (primary, connection) = agents[0];
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES($1,$2,'remote','Synthetic history','group','text')",
    )
    .bind(room)
    .bind(connection)
    .execute(&pool)
    .await?;
    sqlx::query(
        "WITH people AS (
        INSERT INTO messenger_users(id,service_id,external_id,display_name,galaris_user_id,is_ai)
        SELECT gen_random_uuid(),$1,name,name,CASE WHEN name='human' THEN $2::integer END,false
        FROM unnest(ARRAY['human','primary','secondary']) AS names(name) RETURNING id)
        INSERT INTO messenger_room_users(room_id,user_id) SELECT $3,id FROM people",
    )
    .bind(service)
    .bind(viewer)
    .bind(room)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
            direction,messenger_room_id,text,user_id)
            VALUES(gen_random_uuid(),$1,$2,$4,'first','inbound',$3,'Synthetic message','primary')")
            .bind(connection).bind(service).bind(room).bind(crate::modules::ROOM_PROTOCOL).execute(&pool).await?;
    // An unchanged profile link must not rewrite the identity. Neither a
    // different claimant nor an automated identity can use that fast path.
    use crate::app::messenger::native_preferences::{Link, link_identity};
    let mut tx = pool.begin().await?;
    assert!(matches!(link_identity(&mut tx, viewer, service, "human").await?, Link::Linked(_)));
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT updated_at IS NULL FROM public.messenger_users
         WHERE service_id=$1 AND external_id='human'",
    ).bind(service).fetch_one(&mut *tx).await?);
    assert!(matches!(link_identity(&mut tx, other, service, "human").await?, Link::Conflict));
    sqlx::query("UPDATE public.messenger_users SET is_ai=true WHERE service_id=$1 AND external_id='human'")
        .bind(service).execute(&mut *tx).await?;
    assert!(matches!(link_identity(&mut tx, viewer, service, "human").await?, Link::Conflict));
    tx.rollback().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/chat/rooms", listener.local_addr()?);
    let router = room_list_router::routes()
        .merge(history_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let fetch = |suffix: String| {
        let request = client.get(format!("{base}{suffix}")).bearer_auth(&token);
        async move {
            request
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await
        }
    };
    let detail = fetch(format!("/{room}")).await?;
    let members = detail["members"].as_array().unwrap();
    assert_eq!(members.len(), 2, "{detail}");
    assert!(
        members.iter().any(|m| m["external_id"] == "primary"
            && m["agent_id"] == primary
            && m["is_ai"] == true)
    );
    assert!(!members.iter().any(|m| m["external_id"] == "secondary"));
    let list = fetch("?include_external=true".into()).await?;
    let history = fetch(format!("/{room}/messages")).await?;
    for message in [
        &detail["last_message"],
        &list["items"][0]["last_message"],
        &history["items"][0],
    ] {
        assert_eq!(message["sender"]["agent_id"], primary, "{message}");
        assert_eq!(message["sender"]["is_ai"], true);
        assert_eq!(message["is_mine"], false);
    }
    sqlx::query("UPDATE agents SET user_id=$1 WHERE id=$2")
        .bind(other)
        .bind(primary)
        .execute(&pool)
        .await?;
    let revoked = fetch(format!("/{room}")).await?;
    assert_eq!(revoked["members"].as_array().unwrap().len(), 1, "{revoked}");
    // Forced global replaces both accounts. Neither external ID remains unique.
    sqlx::query("UPDATE services SET global_params=jsonb_set(global_params,'{account,forced}','true') WHERE id=$1")
        .bind(service).execute(&pool).await?;
    let ambiguous = fetch(format!("/{room}")).await?;
    let members = ambiguous["members"].as_array().unwrap();
    assert_eq!(members.len(), 3);
    assert!(
        members
            .iter()
            .all(|m| m["agent_id"].is_null() && m["is_ai"] == false)
    );
    assert!(ambiguous["last_message"]["sender"]["agent_id"].is_null());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM messenger_users WHERE service_id=$1 AND (is_ai OR agent_id IS NOT NULL)")
        .bind(service).fetch_one(&pool).await?,0);
    server.abort();
    Ok(())
}
