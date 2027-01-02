use super::*;
use crate::core::{crypto::Encryption, params};
use axum::{
    Json, Router,
    extract::Request,
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn stream_limit_applies_without_a_content_length() {
    crate::core::tls::install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(|| async {
        axum::body::Body::from_stream(futures_util::stream::iter([
            Ok::<_, std::io::Error>("abc"),
            Ok("def"),
        ]))
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (limit, accepted) in [(6, true), (5, false)] {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(&base)
            .send()
            .await
            .unwrap();
        assert_eq!(http.content_length(), None);
        assert_eq!(spool(http, limit, None).await.is_some(), accepted);
    }
    server.abort();
}

async fn peer(request: Request, pool: PgPool, base: String) -> Response {
    let (request, _) = request.into_parts();
    let path = request.uri.path();
    let bearer = || assert_eq!(request.headers["authorization"], "Bearer 123456:synthetic");
    match path {
        "/_matrix/client/v1/media/download/example.invalid/attachment" => {
            bearer();
            // The journal can learn a new display name while the request runs.
            sqlx::query("UPDATE messenger_files SET name=name||'.renamed'
                WHERE connection_id IN (SELECT c.id FROM connections c JOIN services s ON s.id=c.service_id
                WHERE s.messenger_config#>>'{settings,homeserver}'=$1)")
                .bind(&base).execute(&pool).await.unwrap();
            "data".into_response()
        }
        "/_matrix/client/v1/media/download/example.invalid/revoke" => {
            bearer();
            sqlx::query(
                "UPDATE connections SET active=false WHERE service_id IN
                (SELECT id FROM services WHERE messenger_config #>> '{settings,homeserver}'=$1)",
            )
            .bind(&base)
            .execute(&pool)
            .await
            .unwrap();
            "data".into_response()
        }
        "/remote.php/dav/files/demo/Talk/" => {
            assert_eq!(request.method.as_str(), "PROPFIND");
            (axum::http::StatusCode::MULTI_STATUS,r#"<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
              <d:response><d:href>/remote.php/dav/files/demo/Talk/actual.txt</d:href>
              <d:propstat><d:prop><oc:fileid>44</oc:fileid></d:prop></d:propstat></d:response></d:multistatus>"#).into_response()
        }
        "/remote.php/dav/files/demo/Talk/actual.txt" => {
            assert!(
                request.headers["authorization"]
                    .to_str()
                    .unwrap()
                    .starts_with("Basic ")
            );
            "data".into_response()
        }
        "/bot123456:synthetic/getMe" => {
            Json(json!({"ok":true,"result":{"id":123456,"first_name":"Synthetic","is_bot":true}}))
                .into_response()
        }
        "/bot123456:synthetic/getFile" => {
            Json(json!({"ok":true,"result":{"file_path":"docs/a.txt","file_size":4}}))
                .into_response()
        }
        "/file/bot123456:synthetic/docs/a.txt" => "data".into_response(),
        _ if path.ends_with("/56789") => {
            bearer();
            Json(json!({"id":"56789"})).into_response()
        }
        _ if path.ends_with("/88") => {
            bearer();
            Json(json!({"id":"88","url":format!("{base}/bytes")})).into_response()
        }
        "/bytes" => {
            bearer();
            "data".into_response()
        }
        _ => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_archived_download_follows_the_original_account_and_drops_revoked_bytes() {
    crate::core::tls::install_default();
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let origin = base.clone();
    let database = pool.clone();
    let app = Router::new()
        .fallback(move |request: Request| peer(request, database.clone(), origin.clone()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let key = std::sync::Arc::new(
        Encryption::from_master_key(Some("synthetic archive credential phrase 01"), false).unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let previous = params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS")
        .await
        .unwrap();
    let graph = params::stored_value(&pool, "MESSENGER_WHATSAPP_GRAPH_URL")
        .await
        .unwrap();
    let marker = Uuid::new_v4().simple();
    let agent:i32=sqlx::query_scalar("WITH owner AS (
        INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
    ), title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id)
    INSERT INTO agents(user_id,title_id,code,first_name,last_name) SELECT owner.id,title.id,$2,'Synthetic','Files' FROM owner,title RETURNING id")
        .bind(format!("{marker}@example.invalid")).bind(format!("media-{marker}")).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE params SET value=CASE WHEN name='MESSENGER_ENABLED_CHANNELS' THEN $1 ELSE $2 END WHERE name IN ('MESSENGER_ENABLED_CHANNELS','MESSENGER_WHATSAPP_GRAPH_URL')")
        .bind(serde_json::json!(["matrix","telegram",crate::modules::ROOM_PROTOCOL,"whatsapp"]).to_string()).bind(&base).execute(&pool).await.unwrap();

    let mut outcomes = Vec::new();
    for (kind, room, external, url, config) in [
        (
            crate::modules::ROOM_PROTOCOL.expect("polling fixture"),
            "demo",
            "44",
            "sender.txt",
            json!({"service":crate::modules::ROOM_PROTOCOL.expect("polling fixture"),"settings":{"base_url":base},"param_map":{"login":"login","password":"token"}}),
        ),
        (
            "telegram",
            "-1001",
            "telegram-file",
            "",
            json!({"service":"telegram","param_map":{"token":"token"}}),
        ),
        (
            "whatsapp",
            "1201",
            "88",
            "",
            json!({"service":"whatsapp","param_map":{"access_token":"token","phone_number_id":"user_id"}}),
        ),
        (
            "matrix",
            "!archive:example.invalid",
            "matrix-file",
            "mxc://example.invalid/attachment",
            json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"user_id","token":"token"}}),
        ),
    ] {
        let code = format!("media-{}-{marker}", kind.replace('_', "-"));
        let file = Uuid::new_v4();
        let connection:i32=sqlx::query_scalar("WITH service AS (
             INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
             VALUES($1,'Synthetic archive','',$2,$3,$4) RETURNING id)
             INSERT INTO connections(service_id,agent_id,active) SELECT id,$5,true FROM service RETURNING id")
            .bind(&code).bind(json!({"params":{"user_id":{"type":"string"},"login":{"type":"string"},"token":{"type":"password"}}}))
            .bind(config).bind(json!({"user_id":{"value":"56789","forced":true},"login":{"value":"demo","forced":true},"token":{"value":key.encrypt("123456:synthetic"),"forced":true}}))
            .bind(agent).fetch_one(&pool).await.unwrap();
        sqlx::query("WITH r AS (
            INSERT INTO messenger_rooms(id,connection_id,external_id,label,conversation_type)
            VALUES(gen_random_uuid(),$1,$2,'Synthetic archive','text') RETURNING id
        ), m AS (
            INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,room_id)
            SELECT gen_random_uuid(),$1,c.service_id,$3,'remote','inbound',r.id,$2 FROM r,connections c WHERE c.id=$1 RETURNING id
        ), f AS (
            INSERT INTO messenger_files(id,connection_id,name,external_identifier,remote_url)
            VALUES($4,$1,'demo.txt',$5,$6) RETURNING id
        )
        INSERT INTO messenger_message_files(message_id,position,file_id) SELECT m.id,0,f.id FROM m,f")
            .bind(connection).bind(room).bind(kind).bind(file).bind(external).bind(url).execute(&pool).await.unwrap();
        let uri = format!("{code}://{room}/{file}");
        if kind == "matrix" {
            let other: i32 = sqlx::query_scalar(
                "WITH mixed AS (UPDATE services SET mail_config='{}',file_share_config='{}'
                 WHERE code=$1 RETURNING id)
                 INSERT INTO connections(service_id,agent_id,active,singleton_key)
                 SELECT id,$2,true,NULL FROM mixed RETURNING id",
            )
            .bind(&code)
            .bind(agent)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(
                download_archive(&state, agent, other, &uri, 4)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let download = |limit| {
            crate::app::messenger::bridge_fixtures::archive_peer().scope(
                base.clone(),
                download_archive(&state, agent, connection, &uri, limit),
            )
        };
        let mut bytes = Vec::new();
        if let Some(mut item) = download(4).await.unwrap() {
            item.read_to_end(&mut bytes).await.unwrap();
        }
        let oversized = download(3).await.unwrap().is_none();
        let wrong = download_archive(
            &state,
            agent,
            connection,
            &format!("{code}://other/{file}"),
            4,
        )
        .await
        .unwrap()
        .is_none();
        outcomes.push((kind, bytes, oversized, wrong));
        if kind == "matrix" {
            sqlx::query(
                "UPDATE messenger_files SET remote_url='mxc://example.invalid/revoke' WHERE id=$1",
            )
            .bind(file)
            .execute(&pool)
            .await
            .unwrap();
            assert!(download(4).await.unwrap().is_none());
        }
    }
    sqlx::query("UPDATE params SET value=CASE WHEN name='MESSENGER_ENABLED_CHANNELS' THEN $1 ELSE $2 END WHERE name IN ('MESSENGER_ENABLED_CHANNELS','MESSENGER_WHATSAPP_GRAPH_URL')")
        .bind(previous).bind(graph).execute(&pool).await.unwrap();
    server.abort();
    for (kind, bytes, oversized, wrong) in outcomes {
        assert_eq!(bytes, b"data", "{kind}");
        assert!(oversized && wrong, "{kind}");
    }
}
