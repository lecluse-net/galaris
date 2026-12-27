use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::chat::push_delivery::tests::{Fixture, test_pool},
    core::http::AppState,
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_chat_participants_respect_identity_and_management_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM messenger_users WHERE id=$1")
        .bind(fixture.sender)
        .fetch_one(&pool)
        .await?;
    let token = format!("ut_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
         VALUES ($1,'synthetic',$2,true)",
    )
    .bind(fixture.viewer)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE messenger_users SET display_name='Local viewer' WHERE galaris_user_id=$1")
        .bind(fixture.viewer)
        .execute(&pool)
        .await?;

    let external = Uuid::new_v4();
    let peer = Uuid::new_v4();
    sqlx::query(
        r#"WITH service AS (
             INSERT INTO services(code,label,description,connection_schema,messenger_config)
             VALUES($1,'Synthetic bridge','','{}','{"service":"matrix"}') RETURNING id
           ), account AS (
             INSERT INTO connections(agent_id,service_id,active)
             SELECT $2,id,false FROM service RETURNING id
           ), room AS (
             INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
             SELECT gen_random_uuid(),id,'remote','External','group','text' FROM account RETURNING id
           ), members AS (
             INSERT INTO messenger_users(id,service_id,external_id,display_name)
             SELECT $3::uuid,id,$4::text,'External viewer' FROM service UNION ALL
             SELECT $5::uuid,id,'remote-peer','Peer 100%' FROM service RETURNING id
           )
           INSERT INTO messenger_room_users(room_id,user_id)
           SELECT room.id,members.id FROM room,members"#,
    )
    .bind(format!("remote-{}", external.simple()))
    .bind(agent)
    .bind(external)
    .bind(format!("user:{}", fixture.viewer))
    .bind(peer)
    .execute(&pool).await?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!(
        "http://{}/api/chat/rooms/participants",
        listener.local_addr()?
    );
    let router = super::routes()
        .merge(crate::app::chat::profile_routes())
        .merge(crate::app::chat::history_router::history_routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let read = |query: &str| {
        client
            .get(format!("{url}{query}"))
            .bearer_auth(&token)
            .send()
    };
    let as_agent = format!("?agent_id={agent}");
    let rooms = url.strip_suffix("/participants").unwrap();
    let lookup = |suffix: &str| {
        client
            .get(format!("{rooms}{suffix}"))
            .bearer_auth(&token)
            .send()
    };
    let remote_room: Uuid =
        sqlx::query_scalar("SELECT room_id FROM messenger_room_users WHERE user_id=$1")
            .bind(external)
            .fetch_one(&pool)
            .await?;
    let detail = format!("/{remote_room}");
    assert_eq!(lookup(&detail).await?.status(), StatusCode::FORBIDDEN);
    let remote_history = format!("{detail}/messages");
    assert_eq!(
        lookup(&remote_history).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(lookup(&as_agent).await?.status(), StatusCode::FORBIDDEN);
    let mut db = pool.begin().await?;
    let prompt = fixture.append(&mut db, fixture.sender, true).await;
    sqlx::query("INSERT INTO messenger_interactions
        (id,reference,kind,agent_id,connection_id,service_id,room_id,title,options,metadata,prompt_message_id)
        SELECT gen_random_uuid(),$2,'process_human_activity',c.agent_id,c.id,c.service_id,
               r.id::text,'Synthetic question','[]','{}',$3
        FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$1")
        .bind(fixture.room).bind(&prompt.simple().to_string()[..12]).bind(prompt.to_string())
        .execute(&mut *db).await?;
    db.commit().await?;
    let page: Value = lookup("").await?.error_for_status()?.json().await?;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["pending_question_without_deadline"], true);
    let local = format!("/{}", fixture.room);
    let managed_history = format!("{local}/messages{as_agent}");
    assert_eq!(
        lookup(&managed_history).await?.status(),
        StatusCode::FORBIDDEN
    );
    let cursor = "x".repeat(513);
    let history: Value = lookup(&format!("{local}/messages?history_cursor={cursor}"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(history["items"][0]["id"], json!(prompt));
    assert_eq!(history["provider_history"], false);
    assert_eq!(
        lookup(&format!("{remote_history}?history_cursor={cursor}"))
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    for query in ["page=0", "page_size=bad", "page_size=0", "agent_id=-1"] {
        assert_eq!(
            lookup(&format!("{local}/messages?{query}")).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let selected: Value = lookup(&local).await?.error_for_status()?.json().await?;
    assert_eq!(selected["pending_question_without_deadline"], true);
    assert_eq!(selected["unread_count"], 1);
    assert_eq!(
        read("?agent_id=bad").await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(read(&as_agent).await?.status(), StatusCode::FORBIDDEN);
    let personal = read("").await?.error_for_status()?.json::<Value>().await?;
    assert_eq!(
        personal,
        json!([{"value":format!("agent:{agent}"),"label":"Synthetic Push agent"}])
    );
    sqlx::query("UPDATE messenger_users SET galaris_user_id=$2 WHERE id=$1")
        .bind(external)
        .bind(fixture.viewer)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO messenger_messages
        (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
         sender_messenger_user_id,counts_as_unread,text)
        SELECT gen_random_uuid(),r.connection_id,c.service_id,'matrix','sample','inbound',
            r.id,$2,true,'External sample' FROM messenger_rooms r
            JOIN connections c ON c.id=r.connection_id WHERE r.id=$1",
    )
    .bind(remote_room)
    .bind(peer)
    .execute(&pool)
    .await?;
    let remote: Value = lookup(&detail).await?.error_for_status()?.json().await?;
    assert_eq!(remote["members"].as_array().unwrap().len(), 2);
    assert_eq!(remote["source"], "matrix");
    assert_eq!(remote["messenger_label"], "Matrix");
    assert_eq!(remote["writable"], false);
    assert_eq!(remote["messenger_active"], false);
    assert_eq!(remote["unread_count"], 1);
    assert_eq!(remote["last_message"]["text"], "External sample");
    let history: Value = lookup(&format!(
        "{remote_history}?page_size=bad&page_size=1&history_cursor=old"
    ))
    .await?
    .error_for_status()?
    .json()
    .await?;
    assert_eq!(history["total"], 1);
    assert_eq!(history["page_size"], 1);
    assert_eq!(history["provider_history"], false);
    assert_eq!(history["items"][0]["id"], remote["last_message"]["id"]);
    assert_eq!(history["items"][0]["is_mine"], false);
    assert_eq!(history["items"][0]["sender"]["id"], json!(peer));
    let remote_filter = format!("?participant=member:{peer}");
    let page: Value = lookup(&remote_filter)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], json!(remote_room));
    assert_eq!(page["items"][0]["last_message"], remote["last_message"]);
    for query in ["?include_external=0", "?unread_only=YES"] {
        let page: Value = lookup(query).await?.error_for_status()?.json().await?;
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], json!(fixture.room));
    }
    let matched = read("?search=%25")
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(
        matched,
        json!([{"value":format!("member:{peer}"),"label":"Peer 100%"}])
    );

    fixture.grant("CHAT_IMPERSONATE", true).await;
    let history: Value = lookup(&managed_history)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(history["items"][0]["id"], json!(prompt));
    assert_eq!(history["items"][0]["is_mine"], true);
    let own: Value = lookup(&format!("{local}/messages"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(own["items"][0]["is_mine"], false);
    assert_eq!(
        lookup(&format!("{remote_history}{as_agent}"))
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let agent_detail = format!("{local}{as_agent}");
    let managed_room: Value = lookup(&agent_detail)
        .await?
        .error_for_status()?
        .json()
        .await?;
    let page: Value = lookup(&as_agent).await?.error_for_status()?.json().await?;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["pending_question_without_deadline"], false);
    assert_eq!(page["items"][0]["role"], "member");
    assert_eq!(managed_room["members"].as_array().unwrap().len(), 1);
    assert_eq!(managed_room["members"][0]["agent_id"], agent);
    assert_eq!(managed_room["pending_question_without_deadline"], false);
    assert_eq!(managed_room["unread_count"], 0);
    assert_eq!(
        lookup(&format!("{detail}{as_agent}")).await?.status(),
        StatusCode::FORBIDDEN
    );
    let managed = read(&as_agent)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(
        managed,
        json!([{"value":format!("user:{}", fixture.viewer),"label":"Local viewer"}])
    );
    fixture.grant("AGENT_MANAGE_ALL", false).await;
    assert_eq!(
        lookup(&managed_history).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(lookup(&as_agent).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(lookup(&agent_detail).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(read(&as_agent).await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE agents SET user_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(fixture.viewer)
        .execute(&pool)
        .await?;
    assert_eq!(
        read(&as_agent)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        managed
    );
    sqlx::query(
        "WITH peers AS (
           INSERT INTO messenger_users(id, service_id, external_id, display_name)
           SELECT gen_random_uuid(),viewer.service_id,'peer-'||n,'Participant '||lpad(n::text,2,'0')
           FROM messenger_users viewer CROSS JOIN generate_series(1,51) n WHERE viewer.id=$1
           RETURNING id
         )
         INSERT INTO messenger_room_users(room_id,user_id) SELECT $2,id FROM peers",
    )
    .bind(external)
    .bind(remote_room)
    .execute(&pool)
    .await?;
    let participants = read("?search=Participant")
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(participants.as_array().unwrap().len(), 51);
    assert_eq!(participants[50]["label"], "Participant 51");
    let hidden = read(&format!("{as_agent}&search=Participant"))
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(hidden, json!([]));
    fixture.grant("CHAT_ACCESS", false).await;
    assert_eq!(
        read("?search=Participant").await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(read(&as_agent).await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
