use super::*;
use crate::app::inference::transport::provider_transport;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod external_identities;

#[test]
fn discovery_filters_invalid_duplicate_and_unknown_channels_in_registration_order() {
    assert_eq!(catalogue::enabled(None), ["internal"]);
    assert!(catalogue::enabled(Some("bad")).is_empty());
    assert_eq!(
        catalogue::enabled(Some(
            r#"["telegram", 12, "unknown", "internal", "telegram"]"#
        )),
        ["internal", "telegram"]
    );
    let bridges = serde_json::to_value(catalogue::bridges()).unwrap();
    let matrix = bridges
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["service"] == "matrix")
        .unwrap();
    assert_eq!(matrix["settings"][0]["key"], "homeserver");
    assert_eq!(matrix["params"][1]["type"], "password");
    assert_eq!(matrix["params"][1]["required"], false);
}

async fn reader(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let code = format!("messenger-{}", Uuid::new_v4().simple());
    let token = format!("ut_{}", Uuid::new_v4().simple());
    let id = sqlx::query_scalar(
        "WITH account AS (INSERT INTO users(email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id),
         membership AS (INSERT INTO roles(code) VALUES ($2) RETURNING id),
         rights AS (INSERT INTO role_privileges(role_id,privilege_id)
             SELECT m.id,p.id FROM membership m CROSS JOIN privileges p WHERE p.code=ANY($3)),
         assignment AS (INSERT INTO assignments(user_id,role_id,is_default)
             SELECT a.id,m.id,true FROM account a CROSS JOIN membership m)
         INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
             SELECT id,'synthetic',$4,true FROM account RETURNING user_id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(code)
    .bind(privileges)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .fetch_one(pool)
    .await
    .unwrap();
    (id, token)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_messenger_discovery_and_permission_scope() {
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
    let (owner, token) = reader(
        &pool,
        &[
            "SERVICE_EDIT",
            "CONNECTION_ACCESS",
            "PERMISSION_ACCESS",
            "PERMISSION_DECIDE",
            "PERMISSION_REVOKE",
            "MESSAGING_CONFIG_EDIT",
            "CHAT_ACCESS",
        ],
    )
    .await;
    let (_, denied) = reader(&pool, &["CHAT_ACCESS"]).await;
    let (_, other) = reader(
        &pool,
        &["PERMISSION_DECIDE", "PERMISSION_REVOKE", "CONNECTION_EDIT"],
    )
    .await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Synthetic','N') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
             SELECT $1,id,$2,'Synthetic','Messenger' FROM title RETURNING id",
    )
    .bind(owner)
    .bind(format!("reader-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH prompt AS (INSERT INTO messenger_interactions(id,reference,kind,agent_id,title,body,options,metadata)
         VALUES($1,$2,'remembered_permission',$3,'Request','Current prompt',$4,'{}') RETURNING id)
         INSERT INTO permission_decisions(id,agent_id,permission_key,question,allowed,approver_user_id,interaction_id)
         VALUES ($5,$3,'literal%key','Pending',NULL,$6,(SELECT id FROM prompt)),
                ($7,$3,'other%key','Allowed',true,$6,NULL),
                ($8,$3,'unrelated','Excluded',false,$6,NULL)",
    ).bind(Uuid::new_v4()).bind(&Uuid::new_v4().simple().to_string()[..12]).bind(agent)
        .bind(json!([{"id":"allow","label":"Allow","private":"hidden"}]))
        .bind(Uuid::new_v4()).bind(owner).bind(Uuid::new_v4()).bind(Uuid::new_v4())
        .execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = std::sync::Arc::new(
        crate::core::crypto::Encryption::from_master_key(Some(&master), false).unwrap(),
    );
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let (email, role): (String, i32) = sqlx::query_as(
        "SELECT email,role_id FROM users u JOIN assignments a ON u.id=a.user_id WHERE u.id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    let web = jsonwebtoken::encode(&jsonwebtoken::Header::default(), &json!({"sub":email,"user_id":owner,"role_id":role,"exp":chrono::Utc::now().timestamp()+120}),&jsonwebtoken::EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/messenger", listener.local_addr().unwrap());
    let router = routes().merge(crate::app::chat::room_list_router::routes()).merge(crate::app::chat::history_router::routes()).with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema,messenger_config)
         VALUES ('chat','Chat','','{}',$1) ON CONFLICT(code) DO NOTHING",
    )
    .bind(json!({"service":"internal","settings":{},"param_map":{}}))
    .execute(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    // Live and revoked routes in one transaction must not leak between
    // agents or survive a rollback. A duplicate request is one address.
    let mut routes = pool.begin().await.unwrap();
    let requested = [connection, -1, connection];
    let live = directory::active_messenger_routes(&mut routes, agent, &requested).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[&connection].1, "internal");
    assert!(directory::active_messenger_routes(&mut routes, -1, &requested).await.unwrap().is_empty());
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES($1,'chat.channel_enabled','false')
         ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value='false'",
    ).bind(connection).execute(&mut *routes).await.unwrap();
    assert!(directory::active_messenger_routes(&mut routes, agent, &requested).await.unwrap().is_empty());
    routes.rollback().await.unwrap();
    let directory = format!("{url}/users?agent_id={agent}&query=user%3A{owner}");
    assert_eq!(
        client
            .get(&directory)
            .bearer_auth(&other)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let users = client
        .get(&directory)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(users[0]["messaging_id"], connection);
    assert_eq!(users[0]["external_id"], format!("user:{owner}"));
    assert_eq!(users[0]["user_id"], users[0]["id"]);
    let test_url = format!("{url}/configuration/test?provider=internal");
    assert_eq!(
        client
            .post(&test_url)
            .bearer_auth(&other)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let probes = client
        .post(&test_url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let connected = probes["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["connection_id"] == connection)
        .unwrap();
    assert_eq!(connected["ok"], true);
    assert_eq!(connected["identity"], format!("agent:{agent}"));
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    let probes = client
        .post(&test_url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        probes["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["connection_id"] != connection)
    );
    for path in ["bridges", "channels", "permissions"] {
        let endpoint = format!("{url}/{path}");
        assert_eq!(
            client.get(&endpoint).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(&endpoint)
                .bearer_auth(&denied)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(&endpoint)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let endpoint = format!("{url}/permissions?agent_id={agent}&q=%25&pending=1");
    let result = client
        .get(&endpoint)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(
        result["counts"],
        json!({"pending":1,"allowed":1,"denied":0})
    );
    assert_eq!(result["items"][0]["question"], "Current prompt");
    assert_eq!(
        result["items"][0]["options"],
        json!([{"id":"allow","label":"Allow"}])
    );
    let invisible = client
        .get(endpoint)
        .bearer_auth(&other)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(invisible["total"], 0);
    assert_eq!(
        invisible["counts"],
        json!({"pending":0,"allowed":0,"denied":0})
    );
    let request_id = result["items"][0]["id"].as_str().unwrap();
    let endpoint = format!("{url}/permissions/{request_id}");
    sqlx::query(
        "UPDATE messenger_interactions SET room_id=$1,user_id=$2,metadata=$3
        WHERE id=(SELECT interaction_id FROM permission_decisions WHERE id=$4)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(format!("user:{owner}"))
    .bind(json!({"permission_decision_id":request_id}))
    .bind(Uuid::parse_str(request_id).unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let answer = |auth: &str, option: &str| {
        client
            .post(format!("{endpoint}/answer"))
            .bearer_auth(auth)
            .json(&json!({"option_id":option}))
    };
    assert_eq!(
        answer(&token, "allow").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        answer(&web, "allow_always").send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        answer(&web, "allow").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        answer(&web, "allow").send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let change = || {
        client
            .put(&endpoint)
            .bearer_auth(&web)
            .json(&json!({"allowed":false}))
    };
    assert_eq!(change().send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        change().send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let (old, resolution, replacement, allowed): (bool,String,Uuid,bool) = sqlx::query_as(
        "SELECT original.allowed,i.resolution->>'option_id',replacement.id,replacement.allowed
         FROM permission_decisions original JOIN messenger_interactions i ON original.interaction_id=i.id
         JOIN permission_decisions replacement USING (permission_key)
         WHERE original.agent_id=$1 AND replacement.agent_id=$1 AND original.deleted_at IS NOT NULL
           AND replacement.deleted_at IS NULL AND i.status='RESOLVED'")
         .bind(agent).fetch_one(&pool).await.unwrap();
    assert!(old && !allowed);
    assert_eq!(resolution, "allow");
    let remove = |auth: &str| {
        client
            .delete(format!("{url}/permissions/{replacement}"))
            .bearer_auth(auth)
    };
    assert_eq!(
        remove(&other).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        remove(&token).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        remove(&token).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    remote_directory(&pool, agent, &token, &url, client, &encryption).await;
    server.abort();
}

async fn remote_directory(
    pool: &PgPool,
    agent: i32,
    token: &str,
    url: &str,
    client: &reqwest::Client,
    key: &crate::core::crypto::Encryption,
) {
    use axum::routing::post;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let talk = crate::app::messenger::unread::tests::Talk::default();
    let peer=Router::new()
        .route("/_matrix/client/v3/user_directory/search",post(|headers:HeaderMap,Json(body):Json<Value>|async move{
            assert_eq!(headers["authorization"],"Bearer synthetic-matrix-access");
            assert_eq!(body["search_term"],"person");
            Json(json!({"results":[{"user_id":"@bot:example.invalid"},{"user_id":"@person:example.invalid","display_name":"Synthetic Matrix"}]}))
        }))
        .route("/_matrix/client/v3/account/whoami",get(||async{Json(json!({"user_id":"@bot:example.invalid"}))}))
        .route("/_matrix/client/v3/sync",get(||async{Json(json!({"rooms":{"join":{}}}))}))
        .route("/ocs/v2.php/apps/files_sharing/api/v1/sharees",get(|headers:HeaderMap|async move{
            assert_eq!(headers["ocs-apirequest"],"true");
            Json(json!({"ocs":{"data":{"users":[{"value":{"shareWith":"person"},"label":"Synthetic Talk"},{"value":{"shareWith":"person"},"label":"Synthetic Talk"}]}}}))
        }))
        .merge(talk.routes(pool.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, peer).await.unwrap() });
    let mut connections = Vec::new();
    for (kind, setting, identity, login, secret) in [
        (
            "matrix",
            "homeserver",
            "user_id",
            "@bot:example.invalid",
            "token",
        ),
        (crate::modules::ROOM_PROTOCOL.expect("polling fixture"), "base_url", "login", "bot", "password"),
    ] {
        let id:i32=sqlx::query_scalar("WITH service AS (
            INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
             VALUES ($1,'Synthetic directory','',$2,$3,$4) RETURNING id)
             INSERT INTO connections(service_id,agent_id,active) SELECT id,$5,true FROM service RETURNING id")
            .bind(format!("directory-{}",Uuid::new_v4().simple()))
            .bind(json!({"params":{"account":{"type":"string"},"credential":{"type":"password"}}}))
            .bind(json!({"service":kind,"settings":{(setting):base},"param_map":{(identity):"account",(secret):"credential"}}))
            .bind(json!({"account":{"value":login,"forced":true},"credential":{"value":key.encrypt("synthetic-matrix-access"),"forced":true}}))
            .bind(agent).fetch_one(pool).await.unwrap();
        connections.push(id);
    }
    let previous = params::stored_value(pool, "MESSENGER_ENABLED_CHANNELS")
        .await
        .unwrap();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(serde_json::json!(["internal","matrix",crate::modules::ROOM_PROTOCOL]).to_string())
        .execute(pool)
        .await
        .unwrap();
    let directory = format!("{url}/users?agent_id={agent}&query=person");
    let mut results = Vec::new();
    let mut observed = Vec::new();
    for _ in 0..2 {
        results.push(
            client
                .get(&directory)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
        );
        let versions: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT u.id,u.xmin::text FROM public.messenger_users u
             JOIN public.connections c ON c.service_id=u.service_id
             WHERE c.id=ANY($1) ORDER BY u.id",
        ).bind(&connections).fetch_all(pool).await.unwrap();
        observed.push(versions);
    }
    let diagnostics = client
        .post(format!("{url}/configuration/test"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    // Restore the shared channel setting even if an HTTP assertion fails.
    use futures_util::FutureExt;
    let listing = std::panic::AssertUnwindSafe(talk.verify(pool, connections[1], token, url, client))
        .catch_unwind()
        .await;
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(previous)
        .execute(pool)
        .await
        .unwrap();
    server.abort();
    if let Err(failure) = listing {
        std::panic::resume_unwind(failure);
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(observed[0].len(), 2);
    assert_eq!(observed[0], observed[1], "repeated discovery rewrote unchanged identities");
    let users = results[0].as_array().unwrap();
    assert_eq!(users.len(), 2, "{users:?}");
    assert_eq!(users[0]["external_id"], "@person:example.invalid");
    assert_eq!(users[1]["external_id"], "person");
    assert_eq!(diagnostics["provider"], "multi");
    for id in connections {
        assert!(
            diagnostics["connections"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["connection_id"] == id && row["ok"] == true)
        );
    }
}
