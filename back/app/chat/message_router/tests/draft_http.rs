use axum::http::Method;

use super::*;

pub(super) struct Fixture<'a> {
    pub endpoint: &'a str,
    pub owner: i32,
    pub owner_email: &'a str,
    pub role: i32,
    pub auth_key: &'a str,
    pub legacy: &'a str,
    pub reader: &'a str,
    pub outsider: &'a str,
    pub client_id: Uuid,
    pub connection_id: i32,
}

pub(super) struct DraftJourney {
    pub primary: String,
    pub sent_revision: i32,
    pub followup_id: Uuid,
    pub followup_revision: i32,
    endpoint: String,
    pub(super) another_browser: String,
    newer: Value,
}

pub(super) async fn prepare(
    pool: &PgPool,
    client: &reqwest::Client,
    fixture: Fixture<'_>,
) -> DraftJourney {
    let endpoint = format!(
        "{}/draft",
        fixture.endpoint.strip_suffix("/messages").unwrap()
    );
    let first = json!({"expected_revision":0, "mutation_key":Uuid::new_v4(),
        "content":{"client_message_id":fixture.client_id,"text":" Sample greeting. "}});
    for unauthorized in [fixture.reader, fixture.outsider] {
        assert_eq!(
            request(client, &endpoint, unauthorized, None).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(client, &endpoint, unauthorized, Some(&first))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let original = request(client, &endpoint, fixture.legacy, Some(&first)).await;
    assert_eq!(original.0, StatusCode::OK, "{:?}", original.1);
    assert_eq!(original.1["revision"], 1);
    assert_eq!(original.1["content"]["effort"], 2);
    assert_eq!(original.1["content"]["files"], json!([]));
    assert_eq!(
        request(client, &endpoint, fixture.legacy, Some(&first)).await,
        original
    );
    let primary = browser(pool, &fixture).await;
    let another_browser = browser(pool, &fixture).await;
    assert_eq!(request(client, &endpoint, &primary, None).await, original);
    assert_eq!(
        request(client, &endpoint, &another_browser, None).await.1,
        json!({"revision":0,"content":null})
    );
    assert_eq!(
        request(client, &endpoint, fixture.legacy, None).await.1,
        json!({"revision":0,"content":null})
    );

    let rejected_send = json!({"client_message_id":fixture.client_id, "text":"Sample greeting.",
        "draft_revision":1,"reply_to_message_id":Uuid::new_v4()});
    assert_eq!(
        send(client, fixture.endpoint, Some(&primary), &rejected_send)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(request(client, &endpoint, &primary, None).await, original);

    sqlx::query("UPDATE connections SET active = false WHERE id = $1")
        .bind(fixture.connection_id)
        .execute(pool)
        .await
        .unwrap();
    let followup_id = Uuid::new_v4();
    let followup = json!({"expected_revision":1, "mutation_key":Uuid::new_v4(),
        "content":{"client_message_id":followup_id,"text":"Précise.","effort":4}});
    let mut stale = first.clone();
    stale["mutation_key"] = json!(Uuid::new_v4());
    assert_eq!(
        request(client, &endpoint, &primary, Some(&stale)).await.0,
        StatusCode::CONFLICT
    );
    let saved = request(client, &endpoint, &primary, Some(&followup)).await;
    assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
    assert_eq!(saved.1["revision"], 2);
    assert_eq!(saved.1["content"]["effort"], 4);
    assert_eq!(request(client, &endpoint, &primary, None).await, saved);
    sqlx::query("UPDATE connections SET active = true WHERE id = $1")
        .bind(fixture.connection_id)
        .execute(pool)
        .await
        .unwrap();
    DraftJourney {
        endpoint,
        primary,
        another_browser,
        sent_revision: 1,
        followup_id,
        followup_revision: 2,
        newer: saved.1,
    }
}

impl DraftJourney {
    pub(super) async fn assert_newer_present(&self, client: &reqwest::Client) {
        assert_eq!(
            request(client, &self.endpoint, &self.primary, None).await,
            (StatusCode::OK, self.newer.clone())
        );
    }

    pub(super) async fn assert_cleared(&self, client: &reqwest::Client) {
        assert_eq!(
            request(client, &self.endpoint, &self.primary, None).await,
            (StatusCode::OK, json!({"revision":3,"content":null}))
        );
    }

    pub(super) async fn assert_autosave_cannot_restore_sent_message(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        before: i32,
        autosave_first: bool,
    ) -> i32 {
        let browser = &self.another_browser;
        let local = Uuid::new_v4();
        // Leaving Deep journals the message without requiring a new inference
        // or a model that can still enter Deep.
        let send_body = json!({"client_message_id":local,"text":"@deep","expected_deep":true,
            "draft_revision":before,"draft_file_keys":[]});
        let mut save = json!({"expected_revision":before,"mutation_key":Uuid::new_v4(),
            "content":{"client_message_id":local,"text":"@deep"}});
        if autosave_first {
            // The save commits, but the client posts with its old cursor.
            let saved = request(client, &self.endpoint, browser, Some(&save)).await;
            assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
            assert_eq!(saved.1["revision"], before + 1);
        }
        let first = send(client, endpoint, Some(browser), &send_body).await;
        assert_eq!(first.0, StatusCode::CREATED, "{:?}", first.1);
        assert_eq!(first.1["external_id"], json!(local));
        assert_eq!(send(client, endpoint, Some(browser), &send_body).await, first);
        let cleared = before + if autosave_first { 2 } else { 1 };
        let empty = (StatusCode::OK, json!({"revision":cleared,"content":null}));
        assert_eq!(request(client, &self.endpoint, browser, None).await, empty);
        assert_eq!(
            request(client, &self.endpoint, browser, Some(&save)).await.0,
            StatusCode::CONFLICT
        );
        // A retry rebased against the current draft revision still refers
        // to the already-published identity and must not restore it.
        save["expected_revision"] = json!(cleared);
        save["mutation_key"] = json!(Uuid::new_v4());
        assert_eq!(
            request(client, &self.endpoint, browser, Some(&save)).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(request(client, &self.endpoint, browser, None).await, empty);
        self.assert_cleared(client).await;
        cleared
    }
}

pub(super) async fn browser(pool: &PgPool, fixture: &Fixture<'_>) -> String {
    session_token(pool, fixture.owner, fixture.owner_email, fixture.role, fixture.auth_key).await
}

pub(in crate::app::chat) async fn session_token(pool: &PgPool, owner: i32, email: &str, role: i32, key: &str) -> String {
    let family = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO user_refresh_sessions (user_id,family_id,token_hash,expires_at,created_at)
         VALUES ($1,$2,$3,clock_timestamp() + interval '10 minute',clock_timestamp())",
    )
    .bind(owner)
    .bind(family.to_string())
    .bind(family.simple().to_string())
    .execute(pool)
    .await
    .unwrap();
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,
        "role_id":role,"session_family":family,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

pub(super) async fn request(
    client: &reqwest::Client,
    endpoint: &str,
    bearer: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let method = if body.is_some() {
        Method::PUT
    } else {
        Method::GET
    };
    let request = client.request(method, endpoint).bearer_auth(bearer);
    let request = if let Some(body) = body {
        request
            .header("content-type", "application/json")
            .body(body.to_string())
    } else {
        request
    };
    let result = request.send().await.unwrap();
    let status = result.status();
    let bytes = result.bytes().await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin and the synthetic file store"]
async fn postgres_chat_draft_keeps_historical_snapshots_private_and_serializes_saves() {
    use crate::app::chat::push_delivery::tests::{Fixture as RoomFixture, test_pool};
    use crate::app::messenger::native_resources::image_fixture::store_image;
    use crate::core::storage::{configured_file_root, file_key};

    let pool = test_pool().await;
    let room = RoomFixture::new(&pool).await;
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(room.viewer)
        .fetch_one(&pool)
        .await
        .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let first = session_token(&pool, room.viewer, &email, room.role, &key).await;
    let second = session_token(&pool, room.viewer, &email, room.role, &key).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/chat/rooms/{}/draft", listener.local_addr().unwrap(), room.room);
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let router = draft::routes().with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap()
    });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let root = configured_file_root().unwrap();
    let file = Uuid::new_v4();
    let upload = Uuid::new_v4();
    let mut db = pool.begin().await.unwrap();
    store_image(&mut db, &root, file).await;
    let path = root.join(file_key(file));
    let content = json!({
        "client_message_id":Uuid::new_v4(), "text":"Brouillon privé", "effort":4,
        "files":[{"key":upload,"name":"synthetic.png","size":path.metadata().unwrap().len(),
            "mime":"image/png","uploaded":true}],
        "resources":[{"name":"Sample","uri":format!("document://{}", Uuid::new_v4())}],
        "topic_id":null,"reply_to_message_id":null
    });
    sqlx::query("INSERT INTO file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(format!("chat-draft://{}/{}/{upload}", room.viewer, room.room))
        .bind(file)
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO chat_draft_files(id,user_id,room_id,file_id) VALUES($1,$2,$3,$4)")
        .bind(upload).bind(room.viewer).bind(room.room).bind(file)
        .execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO chat_drafts(user_id,room_id,revision,payload) VALUES($1,$2,7,$3)")
        .bind(room.viewer).bind(room.room).bind(content.to_string())
        .execute(&mut *db).await.unwrap();
    // Historical owners may have only the internal user:<id> alias.
    sqlx::query("UPDATE messenger_users SET galaris_user_id=NULL WHERE galaris_user_id=$1")
        .bind(room.viewer).execute(&mut *db).await.unwrap();
    db.commit().await.unwrap();
    assert_eq!(request(&client, &url, &first, None).await.0, StatusCode::FORBIDDEN);
    room.grant("CHAT_SEND", true).await;
    let saved = (StatusCode::OK, json!({"revision":7,"content":content}));
    assert_eq!(request(&client, &url, &first, None).await, saved);
    assert_eq!(request(&client, &url, &second, None).await,
        (StatusCode::OK, json!({"revision":0,"content":null})));
    let invalid = json!({"expected_revision":7, "mutation_key":Uuid::new_v4()});
    assert_eq!(request(&client, &url, &first, Some(&invalid)).await.0,
        StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(request(&client, &url, &first, None).await, saved);

    let clear = json!({"expected_revision":7,"mutation_key":Uuid::new_v4(),"content":null});
    let mut competing = clear.clone();
    competing["mutation_key"] = json!(Uuid::new_v4());
    let (a, b) = tokio::join!(
        request(&client, &url, &first, Some(&clear)),
        request(&client, &url, &first, Some(&competing)),
    );
    let (winner, loser, replay) = if a.0 == StatusCode::OK { (a,b,clear) } else { (b,a,competing) };
    assert_eq!(winner, (StatusCode::OK, json!({"revision":8,"content":null})));
    assert_eq!(loser.0, StatusCode::CONFLICT);
    assert_eq!(request(&client, &url, &first, Some(&replay)).await, winner);
    assert!(!path.exists());
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT deleted_at IS NOT NULL AND purged_at IS NOT NULL
           AND NOT EXISTS (SELECT FROM chat_draft_files WHERE file_id=$1)
           AND NOT EXISTS (SELECT FROM file_aliases WHERE file_id=$1)
         FROM files WHERE id=$1",
    ).bind(file).fetch_one(&pool).await.unwrap());
    let extra = Uuid::new_v4();
    let endpoint = format!("{url}/files/{extra}");
    let bytes = b"Synthetic private attachment";
    let post = |bearer: &str| {
        let part = reqwest::multipart::Part::bytes(bytes.as_slice())
            .file_name("sample.txt")
            .mime_str("text/plain")
            .unwrap();
        client.post(&endpoint).bearer_auth(bearer)
            .multipart(reqwest::multipart::Form::new().part("file", part))
            .send()
    };
    let discard = |bearer: &str| client.delete(&endpoint).bearer_auth(bearer).send();
    // Exceed the shared quota without exceeding the individual file limit.
    sqlx::query("INSERT INTO params(name,value) VALUES
        ('GALARIS_INTERNAL_MESSENGER_MAX_BYTES','1000000'),('MESSENGER_CONTENT_MAX_MB','2')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .execute(&pool).await.unwrap();
    let oversized = reqwest::multipart::Part::bytes(vec![b'x'; 1_000_001]).file_name("large.txt");
    let rejected = client.post(&endpoint).bearer_auth(&first)
        .multipart(reqwest::multipart::Form::new().part("file", oversized))
        .send().await.unwrap();
    assert_eq!(rejected.status(), StatusCode::INSUFFICIENT_STORAGE);
    let (a, b) = tokio::join!(post(&first), post(&first));
    for reply in [a, b] {
        let result = reply.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(result, json!({"key":extra,"name":"sample.txt","size":bytes.len(),
            "mime":"text/plain","uploaded":true}));
    }
    // A different browser cannot claim or retire this private file.
    let (file, storage_key): (Uuid, String) = sqlx::query_as(
        "SELECT f.id,f.storage_key FROM chat_draft_files d
         JOIN files f ON f.id=d.file_id AND f.created_by=d.user_id
         JOIN file_aliases a ON a.file_id=f.id
         WHERE d.id=$1 AND d.user_id=$2 AND d.room_id=$3 AND a.uri=$4 AND d.session_key<>''",
    )
    .bind(extra)
    .bind(room.viewer)
    .bind(room.room)
    .bind(format!("chat-draft://{}/{}/{extra}", room.viewer, room.room))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(storage_key, file_key(file));
    assert_eq!(post(&second).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(discard(&second).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(std::fs::read(root.join(&storage_key)).unwrap(), bytes.as_slice());
    room.grant("CHAT_SEND", false).await;
    assert_eq!(post(&first).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(discard(&first).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(request(&client, &url, &first, Some(&replay)).await.0, StatusCode::FORBIDDEN);
    room.grant("CHAT_SEND", true).await;
    assert_eq!(discard(&first).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(discard(&first).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert!(!root.join(storage_key).exists());
    server.abort();
}
