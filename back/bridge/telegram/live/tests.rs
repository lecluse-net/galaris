use std::sync::Mutex;

use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::core::settings::Settings;

const TOKEN: &str = "123456:synthetic_old_token";
const ROTATED: &str = "123456:synthetic_rotated_token";

struct Fixture {
    pool: PgPool,
    connection: i32,
    sealed_next_token: String,
    offsets: Mutex<Vec<Option<i64>>>,
    sends: Mutex<Vec<Value>>,
}

fn event(update: i64, message: i64, content: &str) -> Value {
    json!({
        "update_id":update,
        "message":{
            "message_id":message,
            "date": Utc::now().timestamp(),
            "chat":{"id":20,"type":"private","first_name":"Synthetic"},
            "from":{"id":20,"first_name":"Synthetic","is_bot":false},
            "text":content
        }
    })
}

async fn remote(
    State(fixture): State<Arc<Fixture>>,
    request: Request,
) -> (StatusCode, Json<Value>) {
    let path = request.uri().path().to_owned();
    assert!(
        path.starts_with(&format!("/bot{TOKEN}/")) || path.starts_with(&format!("/bot{ROTATED}/"))
    );
    let body = axum::body::to_bytes(request.into_body(), 32 * 1024)
        .await
        .unwrap();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    let result = if path.ends_with("/sendMessage") {
        assert!(path.starts_with(&format!("/bot{ROTATED}/")));
        assert_eq!(payload["chat_id"], 20);
        let sequence = {
            let mut sends = fixture.sends.lock().unwrap();
            sends.push(payload.clone());
            sends.len()
        };
        if payload["text"] == "Unconfirmed synthetic outcome." {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"ok":false})));
        }
        if payload["text"] == "Synthetic denial after rate limit." {
            sqlx::query(
                "UPDATE public.permission_decisions p SET allowed=false FROM public.connections c
                 WHERE c.id=$1 AND c.agent_id=p.agent_id AND p.permission_key LIKE 'messenger-contact:%'",
            )
            .bind(fixture.connection)
            .execute(&fixture.pool)
            .await
            .unwrap();
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"ok":false,
                "error_code":429,"parameters":{"retry_after":0}})),
            );
        }
        if payload["text"] == "Synthetic revocation during send." {
            sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                .bind(fixture.connection)
                .execute(&fixture.pool)
                .await
                .unwrap();
        }
        json!({"chat":{"id":20}, "date": Utc::now().timestamp(),
               "message_id":49 + sequence, "from":{"id":123456,"is_bot":true}})
    } else if path.ends_with("/getMe") {
        json!({"id":123456,"first_name":"Synthetic bot","is_bot":true,"username":"ProofBot"})
    } else if path.ends_with("/getFile") {
        assert!(path.starts_with(&format!("/bot{ROTATED}/")));
        assert_eq!(payload["file_id"], "photo");
        json!({"file_path":"photos/first.jpg","file_size":10})
    } else {
        assert!(path.ends_with("/getUpdates"));
        let offset = payload["offset"].as_i64();
        fixture.offsets.lock().unwrap().push(offset);
        match offset {
            None => json!([event(10, 17, "@ProofBot: first")]),
            Some(11) => json!([event(11, 17, "earlier text must not be overwritten")]),
            Some(12) if path.starts_with(&format!("/bot{TOKEN}/")) => {
                sqlx::query("UPDATE public.connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='bot_credential'")
                    .bind(fixture.connection).bind(&fixture.sealed_next_token)
                    .execute(&fixture.pool).await.unwrap();
                json!([event(12, 18, "credential changed during HTTP")])
            }
            Some(12) => {
                let mut photo = event(12, 18, "");
                photo["message"]["media_group_id"] = json!("album");
                photo["message"]["photo"] = json!([
                    {"file_id":"photo","file_unique_id":"first","file_size":10}
                ]);
                let mut document = event(13, 19, "");
                document["message"]["media_group_id"] = json!("album");
                document["message"]["caption"] = json!("Album caption");
                document["message"]["document"] = json!({
                    "file_id":"document","file_unique_id":"second",
                    "mime_type":"application/pdf","file_name":"report.pdf","file_size":25
                });
                json!([photo, document, event(14, 20, "Following text")])
            }
            Some(15) => {
                // Replay the same messages under fresh update IDs. An edit
                // must not replace the original caption or either file link.
                let mut photo = event(15, 18, "");
                photo["message"]["media_group_id"] = json!("album");
                photo["message"]["photo"] = json!([{"file_id":"photo","file_unique_id":"first"}]);
                let mut replay = event(16, 19, "");
                replay["message"]["media_group_id"] = json!("album");
                replay["message"]["caption"] = json!("Changed replay");
                replay["message"]["document"] =
                    json!({"file_id":"replacement","file_unique_id":"changed"});
                let mut voice = event(17, 21, "");
                voice["message"]["voice"] =
                    json!({"file_id":"voice","file_unique_id":"third"});
                json!([photo, replay, voice])
            }
            _ => panic!("unexpected cursor"),
        }
    };
    (StatusCode::OK, Json(json!({"ok":true,"result":result})))
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_telegram_authenticates_and_journals_loopback_with_cas_and_credential_recheck() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic Telegram test master key only"), false)
            .unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let mut db = pool.begin().await.unwrap();
    let channels: String = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS' FOR UPDATE",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    sqlx::query("UPDATE public.params SET value='[\"internal\",\"telegram\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *db).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id),
              title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Telegram' FROM owner CROSS JOIN title RETURNING id",
    ).bind(format!("tg-{suffix}@example.test")).bind(format!("tg-{suffix}"))
        .fetch_one(&mut *db).await.unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic Telegram','',
            '{\"params\":{\"bot_credential\":{\"type\":\"password\"}}}',
            '{\"service\":\"telegram\",\"param_map\":{\"token\":\"bot_credential\"}}') RETURNING id",
    ).bind(format!("tg-{suffix}")).fetch_one(&mut *db).await.unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    ).bind(agent).bind(service).fetch_one(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'bot_credential',$2)")
        .bind(connection).bind(encryption.encrypt(TOKEN)).execute(&mut *db).await.unwrap();
    db.commit().await.unwrap();

    let scope = Scope {
        connection_id: connection,
        service_id: service,
        agent_id: agent,
        protocol: "telegram",
    };
    let fixture = Arc::new(Fixture {
        pool: pool.clone(),
        connection,
        sealed_next_token: encryption.encrypt(ROTATED),
        offsets: Mutex::default(),
        sends: Mutex::default(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/", listener.local_addr().unwrap());
    let router = Router::new()
        .route(
            &format!("/file/bot{ROTATED}/photos/first.jpg"),
            get(|| async { "image data" }),
        )
        .fallback(post(remote))
        .with_state(fixture.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let (journal, token) = setup(&state, scope).await.unwrap();
    let api = BotApi::at(&origin, &token).unwrap();
    let bot = api.get_me(&journal).await.unwrap();
    let start = journal.bind_bot(&bot.id().to_string()).await.unwrap();
    assert_eq!(start, None);
    let now = || Utc::now().timestamp();
    let cursor = poll_once(
        &api,
        &journal,
        &bot,
        &journal.authority.policy,
        start,
        1,
        now,
    )
    .await
    .unwrap();
    assert_eq!(cursor, Some(11));
    let cursor = poll_once(
        &api,
        &journal,
        &bot,
        &journal.authority.policy,
        cursor,
        1,
        now,
    )
    .await
    .unwrap();
    assert_eq!(cursor, Some(12));
    assert_eq!(
        poll_once(
            &api,
            &journal,
            &bot,
            &journal.authority.policy,
            cursor,
            1,
            now
        )
        .await,
        Err(Error::NoLongerAuthorized)
    );
    let rows = sqlx::query_as::<_, (String,String,String)>(
        "SELECT remote_message_id,text,status FROM public.messenger_messages WHERE connection_id=$1",
    ).bind(connection).fetch_all(&pool).await.unwrap();
    assert_eq!(
        rows,
        vec![(
            "20:17".to_owned(),
            "first".to_owned(),
            "received".to_owned()
        )]
    );
    assert_eq!(sqlx::query_scalar::<_, String>(
        "SELECT protocol_cursors->>'telegram' FROM public.messenger_listener_state WHERE connection_id=$1",
    ).bind(connection).fetch_one(&pool).await.unwrap(),"12");

    let (journal, new_token) = setup(&state, scope).await.unwrap();
    assert_eq!(new_token, ROTATED);
    let api = BotApi::at(&origin, &new_token).unwrap();
    let bot = api.get_me(&journal).await.unwrap();
    let cursor = journal.bind_bot(&bot.id().to_string()).await.unwrap();
    assert_eq!(cursor, Some(12));
    assert_eq!(
        poll_once(
            &api,
            &journal,
            &bot,
            &journal.authority.policy,
            cursor,
            1,
            now
        )
        .await,
        Ok(Some(15))
    );
    let cursor = journal.bind_bot(&bot.id().to_string()).await.unwrap();
    assert_eq!(cursor, Some(15));
    assert_eq!(
        poll_once(&api, &journal, &bot, &journal.authority.policy, cursor, 1, now).await,
        Ok(Some(18))
    );
    assert_eq!(journal.bind_bot(&bot.id().to_string()).await.unwrap(), Some(18));
    assert_eq!(
        *fixture.offsets.lock().unwrap(),
        vec![None, Some(11), Some(12), Some(12), Some(12), Some(15), Some(15)]
    );
    assert_received_media(&state, scope, origin, &format!("tg-{suffix}")).await;
    assert_delivery_lifecycle(&fixture, &api, &journal).await;
    server.abort();
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(channels)
        .execute(&pool)
        .await
        .unwrap();
}

async fn assert_received_media(state: &AppState, scope: Scope, origin: String, service: &str) {
    let pool = &state.pool;
    let connection = scope.connection_id;
    let rows = sqlx::query_as::<_, (String, String, i32)>(
        "SELECT remote_message_id,text,jsonb_array_length(attachments)
         FROM messenger_messages WHERE connection_id=$1 AND status='received'
         ORDER BY journal_position",
    ).bind(connection).fetch_all(pool).await.unwrap();
    assert_eq!(rows, vec![
        ("20:17".into(), "first".into(), 0),
        ("20:19".into(), "Album caption".into(), 2),
        ("20:20".into(), "Following text".into(), 0),
        ("20:21".into(), String::new(), 1),
    ]);
    let files = sqlx::query_as::<_, (String, i32, String, String, String, Option<i64>)>(
        "SELECT m.remote_message_id,l.position,f.external_identifier,f.name,f.mime_type,f.size_bytes
         FROM messenger_messages m JOIN messenger_message_files l ON l.message_id=m.id
         JOIN messenger_files f ON f.id=l.file_id AND f.connection_id=m.connection_id
         WHERE m.connection_id=$1 AND f.external_identifier=m.attachments->l.position->>'id'
           AND f.remote_url IS NULL ORDER BY m.journal_position,l.position",
    ).bind(connection).fetch_all(pool).await.unwrap();
    assert_eq!(files, vec![
        ("20:19".into(), 0, "photo".into(), "photo-first.jpg".into(), "image/jpeg".into(), Some(10)),
        ("20:19".into(), 1, "document".into(), "report.pdf".into(), "application/pdf".into(), Some(25)),
        ("20:21".into(), 0, "voice".into(), "voice-third.ogg".into(), "audio/ogg".into(), None),
    ]);
    let uris: Vec<String> = sqlx::query_scalar(
        "SELECT payload#>>'{result,uri}' FROM file_observation_repairs
         WHERE connection_id=$1 ORDER BY payload#>>'{result,name}' COLLATE \"C\"",
    ).bind(connection).fetch_all(pool).await.unwrap();
    assert_eq!(uris.len(), 3);
    assert!(uris.iter().all(|uri| uri.starts_with(&format!("{service}://20/"))));
    let mut image = archive::ARCHIVE_PEER.scope(
        origin,
        crate::app::messenger::download_archive(state, scope.agent_id, connection, &uris[0], 10),
    ).await.unwrap().expect("the original Telegram account can reopen the photo");
    let mut bytes = Vec::new();
    image.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"image data");
}

async fn assert_delivery_lifecycle(fixture: &Fixture, api: &BotApi, journal: &AccountJournal) {
    use super::response::deliver;

    let pool = &fixture.pool;
    let source = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.messenger_messages WHERE connection_id=$1
         AND remote_message_id='20:17' AND direction='inbound' AND status='received'",
    )
    .bind(fixture.connection)
    .fetch_one(pool)
    .await
    .unwrap();
    let key = Uuid::new_v4();
    assert_eq!(
        deliver(api, journal, source, key, "Première réponse synthétique.").await,
        Err(Error::NoLongerAuthorized)
    );
    assert!(fixture.sends.lock().unwrap().is_empty());

    // The Rust external conversation admission is not composed yet. This
    // fixture stands for that separate trusted actor's admission, only after
    // proving a real polled message still in `received` cannot trigger a send.
    sqlx::query("UPDATE public.messenger_messages SET status='admitted' WHERE id=$1")
        .bind(source)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        deliver(api, journal, source, key, "Première réponse synthétique.").await,
        Err(Error::NoLongerAuthorized)
    );
    assert!(fixture.sends.lock().unwrap().is_empty());
    let decision = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO public.permission_decisions(id,agent_id,permission_key,question,allowed,approver_user_id,answered_at)
         SELECT gen_random_uuid(),a.id, 'messenger-contact:'||c.id||':'||m.sender_messenger_user_id,
                'Synthetic permission.', true, a.user_id, now()
         FROM public.messenger_messages m JOIN public.connections c ON c.id=m.connection_id
         JOIN public.agents a ON a.id=c.agent_id WHERE m.id=$1 RETURNING id",
    ).bind(source).fetch_one(pool).await.unwrap();
    let first = "é".repeat(4096);
    let reply = format!("{first}\nSeconde partie synthétique.");
    let delivered = deliver(api, journal, source, key, &reply).await.unwrap();
    assert_eq!(delivered.len(), 2);
    assert_eq!(
        deliver(api, journal, source, key, &reply).await.unwrap(),
        delivered
    );
    assert_eq!(
        deliver(api, journal, source, key, "Texte modifié.").await,
        Err(Error::DeliveryConflict)
    );
    for changed in [first.clone(), format!("{first}\nAutre fin synthétique.")] {
        assert_eq!(
            deliver(api, journal, source, key, &changed).await,
            Err(Error::DeliveryConflict)
        );
    }
    {
        let sends = fixture.sends.lock().unwrap();
        assert_eq!(sends.len(), 2);
        assert_eq!(
            sends[0],
            json!({"chat_id":20,"text": first,"reply_parameters":{"message_id":17}})
        );
        assert_eq!(
            sends[1],
            json!({"chat_id":20,"text":"Seconde partie synthétique."})
        );
    }
    let persisted = sqlx::query_as::<_, (Uuid,String,Option<String>)>(
        "SELECT id,remote_message_id,reply_to FROM public.messenger_messages
         WHERE connection_id=$1 AND status='sent' AND direction='outbound' ORDER BY remote_message_id",
    ).bind(fixture.connection).fetch_all(pool).await.unwrap();
    assert_eq!(
        persisted,
        vec![
            (delivered[0], "20:50".into(), Some("20:17".into())),
            (delivered[1], "20:51".into(), None)
        ]
    );
    let unknown = Uuid::new_v4();
    for _ in 0..2 {
        assert_eq!(
            deliver(
                api,
                journal,
                source,
                unknown,
                "Unconfirmed synthetic outcome."
            )
            .await,
            Err(Error::DeliveryUnknown)
        );
    }
    assert_eq!(fixture.sends.lock().unwrap().len(), 3);

    let revoked = Uuid::new_v4();
    let body = "Synthetic revocation during send.";
    assert_eq!(
        deliver(api, journal, source, revoked, body).await,
        Err(Error::DeliveryUnknown)
    );
    assert_eq!(
        deliver(api, journal, source, revoked, body).await,
        Err(Error::NoLongerAuthorized)
    );
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(fixture.connection)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        deliver(api, journal, source, revoked, body).await,
        Err(Error::DeliveryUnknown)
    );
    assert_eq!(fixture.sends.lock().unwrap().len(), 4);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.messenger_messages WHERE connection_id=$1
         AND direction='outbound' AND (status='sent' OR room_id IS NOT NULL)",
        )
        .bind(fixture.connection)
        .fetch_one(pool)
        .await
        .unwrap(),
        2
    );
    assert_eq!(
        deliver(
            api,
            journal,
            source,
            Uuid::new_v4(),
            "Synthetic denial after rate limit."
        )
        .await,
        Err(Error::NoLongerAuthorized)
    );
    assert_eq!(fixture.sends.lock().unwrap().len(), 5);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT allowed FROM public.permission_decisions WHERE id=$1"
        )
        .bind(decision)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    assert_eq!(
        deliver(api, journal, source, Uuid::new_v4(), "No longer allowed.").await,
        Err(Error::NoLongerAuthorized)
    );
    assert_eq!(fixture.sends.lock().unwrap().len(), 5);
}
