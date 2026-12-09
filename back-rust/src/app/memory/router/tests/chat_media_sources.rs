use super::{library_state::seed_reader, media_sources::{CHECKSUM, KEYWORD, assert_hits, media_item}, *};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct ChatFile {
    pub(super) connection: i32,
    pub(super) room: Uuid,
    locator: String,
    pub(super) message: Uuid,
    pub(super) id: Uuid,
}

impl ChatFile {
    pub(super) fn uri(&self) -> String {
        format!("chat://{}/{}", self.locator, self.id)
    }
}

async fn register_file(db: &mut PgConnection, id: Uuid) -> TestResult<()> {
    sqlx::query(
        "INSERT INTO public.files(id,backend,storage_key,name,media_type,size_bytes,sha256)
         VALUES($1,'disk',$2,'synthetic-chat.wav','audio/wav',32,$3)",
    ).bind(id).bind(format!("synthetic/{id}")).bind(CHECKSUM).execute(db).await?;
    Ok(())
}

pub(super) async fn seed_chat_file(db: &mut PgConnection, service: i32, agent: i32) -> TestResult<ChatFile> {
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true)
         ON CONFLICT (service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *db).await?;
    let id = Uuid::new_v4();
    let room = Uuid::new_v4();
    let locator = format!("chat:direct:{agent}:fixture");
    let message: Uuid = sqlx::query_scalar(
        "WITH room AS (INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
           VALUES($1,$2,$3,'Synthetic audio room','direct','text') RETURNING id,external_id)
         INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,room_id)
         SELECT gen_random_uuid(),$2,$4,'internal',$1::uuid::text,'inbound',id,external_id
         FROM room RETURNING id",
    ).bind(room).bind(connection).bind(&locator).bind(service).fetch_one(&mut *db).await?;
    register_file(db, id).await?;
    sqlx::query(
        "WITH file AS (INSERT INTO public.messenger_files (id,connection_id,name,mime_type,kind,size_bytes)
           VALUES($1,$2,'synthetic-chat.wav','audio/wav','audio',32) RETURNING id)
         INSERT INTO public.messenger_message_files(message_id,position,file_id) SELECT $3,0,id FROM file",
    ).bind(id).bind(connection).bind(message).execute(&mut *db).await?;
    let fixture = ChatFile { connection, room, locator, message, id };
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(fixture.uri()).bind(id).execute(db).await?;
    Ok(fixture)
}

async fn channel_override(db: &sqlx::PgPool, connection: i32, value: &str) -> TestResult<()> {
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES($1,'chat.channel_enabled',$2) ON CONFLICT (connection_id,param_name)
         DO UPDATE SET param_value=excluded.param_value",
    ).bind(connection).bind(value).execute(db).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_checks_live_chat_attachments_and_managed_aliases() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (other, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS"]).await?;
    let (service, globals): (i32, Option<Value>) = sqlx::query_as(
        "SELECT id,global_params FROM public.services WHERE code='chat'",
    ).fetch_one(&mut *tx).await?;
    let initial_channels: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'",
    ).fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx).await?;
    let current = seed_chat_file(&mut tx, service, agent).await?;
    let foreign = seed_chat_file(&mut tx, service, other).await?;
    let managed_uri = format!("file://{}", current.id);
    let local_locator = format!("chat://{}/{}", current.room,
        current.id.simple().to_string().to_uppercase());
    let another_room = format!("chat:direct:{agent}:second-fixture");
    sqlx::query("INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                 VALUES(gen_random_uuid(),$1,$2,'A different synthetic room','direct','text')")
        .bind(current.connection).bind(&another_room).execute(&mut *tx).await?;
    let wrong_room = format!("chat://{another_room}/{}", current.id);
    let misbound = Uuid::new_v4();
    register_file(&mut tx, misbound).await?;
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(&local_locator).bind(misbound).execute(&mut *tx).await?;
    for (title, sources) in [
        ("A native Chat attachment", json!({ (current.uri()): CHECKSUM })),
        ("B exact managed alias", json!({ (&managed_uri): CHECKSUM })),
        ("C local room locator", json!({ (&local_locator): CHECKSUM })),
        ("D wrong room", json!({ (wrong_room): CHECKSUM })),
        ("E foreign Chat file", json!({ (foreign.uri()): CHECKSUM })),
        ("F other file behind alias", json!({ (format!("file://{misbound}")): CHECKSUM })),
        ("G wrong managed checksum", json!({ (&managed_uri): "11".repeat(32) })),
        ("H legacy name", json!({ (format!("chat://{}/synthetic-chat.wav", current.locator)): CHECKSUM })),
    ] {
        media_item(&mut tx, agent, title, sources).await?;
    }
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/browse", listener.local_addr()?);
    let state = AppState { pool: pool.clone(), secure_cookies: false,
        encryption: Some(encryption), shutdown: CancellationToken::new() };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let send = |offset, limit| client.post(&endpoint).bearer_auth(&token)
        .json(&json!({"agent_id":agent,"keyword":KEYWORD,"query":"","hybrid":true,
            "node_kinds":["memory"],"sort_by":"title","sort_desc":false,"offset":offset,"limit":limit})).send();
    let early = || async {
        let response = send(0, 7).await?;
        assert_eq!(response.status(), StatusCode::OK, "{}", response.text().await?);
        Ok::<Value, Box<dyn std::error::Error>>(response.json().await?)
    };
    let visible = ["A native Chat attachment", "B exact managed alias", "C local room locator"];
    assert_hits(&early().await?, 8, &visible, true);
    assert_eq!(send(7, 1).await?.status(), StatusCode::NOT_IMPLEMENTED);

    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1 AND file_id=$2")
        .bind(current.uri()).bind(current.id).execute(&pool).await?;
    assert_hits(&early().await?, 8, &["A native Chat attachment", "C local room locator"], true);
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(current.uri()).bind(current.id).execute(&pool).await?;

    sqlx::query("UPDATE public.messenger_messages SET metadata='{\"conversation_output_pending\":true}' WHERE id=$1")
        .bind(current.message).execute(&pool).await?;
    assert_hits(&early().await?, 8, &[], true);
    sqlx::query("UPDATE public.messenger_messages SET metadata='{}' WHERE id=$1")
        .bind(current.message).execute(&pool).await?;

    channel_override(&pool, current.connection, "false").await?;
    assert_hits(&early().await?, 8, &[], true);
    channel_override(&pool, current.connection, "1").await?;
    assert_hits(&early().await?, 8, &visible, true);
    sqlx::query("UPDATE public.services SET global_params=jsonb_set(COALESCE(global_params,'{}'),
        '{chat.channel_enabled}', '{\"value\":\"false\",\"forced\":true}') WHERE id=$1")
        .bind(service).execute(&pool).await?;
    assert_hits(&early().await?, 8, &[], true);
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(service).bind(globals).execute(&pool).await?;

    let duplicate: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
         VALUES($1,$2,true,NULL) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&pool).await?;
    channel_override(&pool, duplicate, "false").await?;
    assert_hits(&early().await?, 8, &[], true);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1").bind(duplicate).execute(&pool).await?;
    sqlx::query("UPDATE public.params SET value='[]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&pool).await?;
    assert_hits(&early().await?, 8, &[], true);
    assert_eq!(send(7, 1).await?.status(), StatusCode::OK);
    sqlx::query("UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&pool).await?;
    assert_hits(&early().await?, 8, &visible, true);

    sqlx::query("DELETE FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2")
        .bind(current.message).bind(current.id).execute(&pool).await?;
    assert_hits(&early().await?, 8, &[], true);
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(initial_channels).execute(&pool).await?;
    server.abort();
    Ok(())
}
