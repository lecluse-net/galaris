use std::sync::Arc;

use reqwest::Client;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::{
        chat::message_router::tests::{new_user, token},
        llm::rig::provider_transport,
    },
    core::params::{self, crypto::Encryption},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_recipient_search_uses_contact_scope_and_current_channel_status() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let stamp = Uuid::new_v4().simple().to_string()[..12].to_owned();
    let (owner, owner_email) = new_user(&pool, &format!("catalogue-owner-{stamp}")).await;
    let (stranger, stranger_email) = new_user(&pool, &format!("catalogue-stranger-{stamp}")).await;
    let read = role(&pool, &format!("catalogue-read-{stamp}"), &["CHAT_ACCESS"]).await;
    let wide = role(
        &pool,
        &format!("catalogue-wide-{stamp}"),
        &["CHAT_ACCESS", "AGENT_MANAGE_ALL"],
    )
    .await;
    let config = role(
        &pool,
        &format!("catalogue-config-{stamp}"),
        &["MESSAGING_CONFIG_EDIT"],
    )
    .await;
    let call = role(&pool, &format!("catalogue-call-{stamp}"), &["CHAT_CALL"]).await;
    sqlx::query(
        "INSERT INTO assignments (user_id,role_id,is_default)
         VALUES($1,$2,true),($1,$3,false),($1,$4,false),($1,$5,false),($6,$5,true)",
    )
    .bind(owner)
    .bind(read)
    .bind(wide)
    .bind(config)
    .bind(call)
    .bind(stranger)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO services (code,label,description,connection_schema)
         VALUES ('chat','Chat','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar("SELECT id FROM services WHERE code = 'chat'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles (label,gender) VALUES ('Fixture','N') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (personal, private_connection) = candidate(
        &pool,
        service,
        owner,
        title,
        "Alpha",
        &format!("chat-{stamp}-alpha"),
        true,
    )
    .await;
    let (shared, _) = candidate(
        &pool,
        service,
        stranger,
        title,
        "Beta%",
        &format!("chat-{stamp}-shared"),
        true,
    )
    .await;
    let (unrelated, _) = candidate(
        &pool,
        service,
        stranger,
        title,
        "Hidden",
        &format!("chat-{stamp}-hidden"),
        true,
    )
    .await;
    let (offline, _) = candidate(
        &pool,
        service,
        owner,
        title,
        "Offline",
        &format!("chat-{stamp}-offline"),
        false,
    )
    .await;
    let (disabled, disabled_connection) = candidate(
        &pool,
        service,
        owner,
        title,
        "Paused",
        &format!("chat-{stamp}-paused"),
        true,
    )
    .await;
    sqlx::query(
        "INSERT INTO connection_params (connection_id,param_name,param_value) VALUES
        ($1,'chat.channel_enabled','false'),($2,'chat.channel_enabled','true')",
    )
    .bind(disabled_connection)
    .bind(private_connection)
    .execute(&pool)
    .await
    .unwrap();
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Catalogue fixture {stamp}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(shared)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_users(team_id,user_id) VALUES($1,$2)")
        .bind(team)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let room = seed_room_label(&pool, service, owner, personal, private_connection).await;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api/chat", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let worker_handle = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state))
            .await
            .unwrap()
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let authorized = token(owner, &owner_email, read, &key);
    let global_role = token(owner, &owner_email, wide, &key);
    let config_role = token(owner, &owner_email, config, &key);
    let call_role = token(owner, &owner_email, call, &key);
    let stranger_call = token(stranger, &stranger_email, call, &key);
    let catalogue = format!("{endpoint}/recipients");
    let status_url = format!("{endpoint}/status");

    assert_eq!(
        client.get(&catalogue).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&client, &catalogue, &config_role).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&client, &status_url, &config_role).await.0,
        StatusCode::OK
    );
    let (status, page) = get(&client, &catalogue, &authorized).await;
    assert_eq!(status, StatusCode::OK, "{page:?}");
    assert_eq!(page["total"], 2);
    assert_eq!(ids(&page), vec![personal, shared]);
    assert_eq!(page["agents"][0]["active"], true);
    assert_eq!(page["agents"][0]["display_name"], "Alpha Catalogue");
    assert_eq!(
        page["agents"][0]["suggested_room_label"],
        "Alpha Catalogue (2)"
    );
    let (status, second) = get(
        &client,
        &format!("{catalogue}?page=2&page_size=1"),
        &authorized,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["total"], 2);
    assert_eq!(ids(&second), vec![shared]);
    let (_, by_name) = get(
        &client,
        &format!("{catalogue}?search=%20bETA%25%20"),
        &authorized,
    )
    .await;
    assert_eq!(ids(&by_name), vec![shared]);
    let (_, by_code) = get(
        &client,
        &format!("{catalogue}?search=CHAT-{stamp}-SHARED"),
        &authorized,
    )
    .await;
    assert_eq!(ids(&by_code), vec![shared]);
    let (_, wildcard) = get(&client, &format!("{catalogue}?search=%25A"), &authorized).await;
    assert!(ids(&wildcard).is_empty());
    let (_, global) = get(
        &client,
        &format!("{catalogue}?search=chat-{stamp}"),
        &global_role,
    )
    .await;
    assert_eq!(ids(&global), vec![personal, shared, unrelated]);
    assert!(!ids(&global).contains(&offline));
    assert!(!ids(&global).contains(&disabled));
    assert_eq!(
        get(
            &client,
            &format!("{catalogue}?document_id={}", Uuid::new_v4()),
            &authorized
        )
        .await
        .0,
        StatusCode::FORBIDDEN,
    );
    assert_eq!(
        get(&client, &format!("{catalogue}?page_size=501"), &authorized)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("DELETE FROM team_users WHERE team_id = $1 AND user_id = $2")
        .bind(team)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let (_, revoked) = get(&client, &catalogue, &authorized).await;
    assert_eq!(ids(&revoked), vec![personal]);

    let previous: Option<Value> =
        sqlx::query_scalar("SELECT global_params FROM services WHERE id=$1")
            .bind(service)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE services SET global_params=jsonb_set(coalesce(global_params,'{}'),
          '{chat.channel_enabled}', '{\"forced\":true,\"value\":\"false\"}') WHERE id=$1",
    )
    .bind(service)
    .execute(&pool)
    .await
    .unwrap();
    let forced = get(&client, &catalogue, &authorized).await;
    sqlx::query("UPDATE services SET global_params=$2 WHERE id=$1")
        .bind(service)
        .bind(previous)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(forced.0, StatusCode::OK);
    assert!(ids(&forced.1).is_empty());

    let (_, ready) = get(&client, &status_url, &authorized).await;
    assert_eq!(ready["enabled"], true);
    assert_eq!(ready["chat_enabled"], true);
    assert_eq!(ready["page_sizes"], json!([10, 20, 50, 100, 500]));

    let calls = format!("{endpoint}/rooms/{room}/calls");
    let voice_status = format!("{calls}/status");
    let active_call = format!("{calls}/active");
    assert_eq!(
        get(&client, &voice_status, &call_role).await,
        (
            StatusCode::OK,
            json!({"available": false, "ice_servers": []})
        ),
    );
    assert_eq!(
        get(&client, &active_call, &call_role).await,
        (StatusCode::OK, Value::Null)
    );
    assert_eq!(
        get(&client, &voice_status, &authorized).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&client, &active_call, &stranger_call).await.0,
        StatusCode::NOT_FOUND
    );
    let commands = format!("{endpoint}/rooms/{room}/commands");
    assert_eq!(
        get(&client, &commands, &call_role).await.0,
        StatusCode::FORBIDDEN
    );
    assert_commands(
        &pool,
        &client,
        &commands,
        &authorized,
        room,
        personal,
        &stamp,
    )
    .await;

    let params = ["MESSENGER_ENABLED_CHANNELS", "MESSENGER_CONTENT_MAX_MB"];
    let previous: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT name,value FROM params WHERE name=ANY($1)")
            .bind(&params[..])
            .fetch_all(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO params(name,value) VALUES($1,'[]'),($2,'9')
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(params[0])
    .bind(params[1])
    .execute(&pool)
    .await
    .unwrap();
    let stopped = get(&client, &status_url, &config_role).await;
    let closed = get(&client, &catalogue, &authorized).await;
    for parameter in params {
        if let Some((_, value)) = previous.iter().find(|(name, _)| name == parameter) {
            sqlx::query("UPDATE params SET value=$2 WHERE name=$1")
                .bind(parameter)
                .bind(value)
                .execute(&pool)
                .await
                .unwrap();
        } else {
            sqlx::query("DELETE FROM params WHERE name=$1")
                .bind(parameter)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    assert_eq!(stopped.0, StatusCode::OK);
    assert_eq!(stopped.1["enabled"], true);
    assert_eq!(stopped.1["chat_enabled"], false);
    assert_eq!(stopped.1["max_attachment_bytes"], 9_000_000);
    assert_eq!(closed.0, StatusCode::SERVICE_UNAVAILABLE);
    worker_handle.abort();
}

async fn role(pool: &PgPool, code: &str, privileges: &[&str]) -> i32 {
    let role = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_privileges (role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(pool)
    .await
    .unwrap();
    role
}

async fn candidate(
    pool: &PgPool,
    service: i32,
    manager: i32,
    title: i32,
    display: &str,
    code: &str,
    active: bool,
) -> (i32, i32) {
    let agent = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,first_name,last_name,code)
        VALUES($1,$2,$3,'Catalogue',$4) RETURNING id",
    )
    .bind(manager)
    .bind(title)
    .bind(display)
    .bind(code)
    .fetch_one(pool)
    .await
    .unwrap();
    let connection = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        VALUES($1,$2,$3) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .bind(active)
    .fetch_one(pool)
    .await
    .unwrap();
    (agent, connection)
}

async fn seed_room_label(
    pool: &PgPool,
    service: i32,
    owner: i32,
    agent: i32,
    connection: i32,
) -> Uuid {
    let room: Uuid = sqlx::query_scalar(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Archived fixture','direct','text') RETURNING id",
    ).bind(connection).fetch_one(pool).await.unwrap();
    let identity: Uuid = sqlx::query_scalar(
        "INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id)
         VALUES(gen_random_uuid(),$1,$2,'user:' || $2::integer::text) RETURNING id",
    )
    .bind(service)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    let agent_identity: Uuid = sqlx::query_scalar(
        "INSERT INTO messenger_users(id,service_id,agent_id,external_id,is_ai)
         VALUES(gen_random_uuid(),$1,$2,'agent:' || $2::integer::text,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_room_users(room_id,user_id,role,archived,custom_label)
        VALUES($1,$2,'owner',true,'Alpha Catalogue'),($1,$3,'member',false,NULL)",
    )
    .bind(room)
    .bind(identity)
    .bind(agent_identity)
    .execute(pool)
    .await
    .unwrap();
    room
}

async fn assert_commands(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    owner: &str,
    room: Uuid,
    agent: i32,
    stamp: &str,
) {
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at)
         VALUES($1,'Catalogue fixture',now(),now()) RETURNING id",
    )
    .bind(format!("catalogue-{stamp}"))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": []}))
    );

    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url)
         VALUES($1,'http://fixture.invalid/v1') RETURNING id",
    )
    .bind(format!("Catalogue fixture {stamp}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'catalogue-model','Catalogue fixture') RETURNING id",
    )
    .bind(provider)
    .bind(format!("catalogue-model-{stamp}"))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llm_profiles SET text_standard_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(model)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["deep"]}))
    );
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=$2,text_high_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(model)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["deep"]}))
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
         WHERE r.code=$1 AND p.code='CHAT_SEND'",
    )
    .bind(format!("catalogue-read-{stamp}"))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=NULL WHERE id=$1")
        .bind(profile)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["deep"]}))
    );
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(model)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["work", "deep"]}))
    );
    sqlx::query("INSERT INTO deep_room_modes(room_id,enabled) VALUES($1,true)")
        .bind(room)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["deep"]}))
    );
    sqlx::query("UPDATE deep_room_modes SET enabled=false WHERE room_id=$1")
        .bind(room)
        .execute(pool)
        .await
        .unwrap();

    sqlx::query("UPDATE agents SET agent_driver='hermes' WHERE id=$1")
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": []}))
    );
    sqlx::query("UPDATE deep_room_modes SET enabled=true WHERE room_id=$1")
        .bind(room)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, endpoint, owner).await,
        (StatusCode::OK, json!({"commands": ["deep"]}))
    );
}

async fn get(client: &Client, url: &str, bearer: &str) -> (StatusCode, Value) {
    let response = client.get(url).bearer_auth(bearer).send().await.unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

fn ids(page: &Value) -> Vec<i32> {
    page["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| i32::try_from(agent["agent_id"].as_i64().unwrap()).unwrap())
        .collect()
}
