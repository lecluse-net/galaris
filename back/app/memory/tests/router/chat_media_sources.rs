use super::{library_state::seed_reader, media_sources::{CHECKSUM, KEYWORD, assert_hits, media_item}, *};

#[path = "chat_media_sources/webdav.rs"]
mod webdav;
#[path = "chat_media_sources/affine.rs"]
mod affine;
#[path = "chat_media_sources/mail.rs"]
mod mail;
type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
const CATALOGUE: &str = "synthetic-archive";

pub(super) async fn seed_catalogue(
    db: &mut PgConnection, agent: i32, connection: i32, uri: &str,
) -> TestResult<Uuid> {
    let node = seed_memory(db, agent).await?;
    bind_catalogue(db, node, connection, uri).await?;
    Ok(node)
}

pub(super) async fn bind_catalogue(
    db: &mut PgConnection, node: Uuid, connection: i32, uri: &str,
) -> TestResult<()> {
    sqlx::query("UPDATE public.memory_items SET title='Archive',keywords=$2,source_managed=true,
                 managed_source_kind='file_catalogue',managed_source_ref=id::text,read_only=true
                 WHERE id=$1")
        .bind(node).bind(json!([CATALOGUE])).execute(&mut *db).await?;
    sqlx::query("WITH location AS (
           INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2)
           RETURNING id,url
         )
         INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
            uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,memory_url_id)
         SELECT gen_random_uuid(),c.agent_id,c.id,
            encode(sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,s.connection_schema,
              s.mcp_config,(SELECT jsonb_object_agg(param_name,param_value) FROM public.connection_params
                            WHERE connection_id=c.id))::text,'UTF8')),'hex'),
            'internal',location.url,encode(sha256(convert_to(location.url,'UTF8')),'hex'),1,'{}','','',
            true,now(),now(),location.id
         FROM public.connections c JOIN public.services s ON s.id=c.service_id CROSS JOIN location
         WHERE c.id=$3")
        .bind(node).bind(uri).bind(connection).execute(db).await?;
    Ok(())
}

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
    let node = seed_catalogue(&mut tx, agent, current.connection, &current.uri()).await?;
    let body = "<p>Private archive notes</p>";
    let digest = crate::app::memory::projection::digest(body);
    sqlx::query("UPDATE public.memory_items SET content=$2,provider_code='native',content_type='text',
                 content_hash=$3 WHERE id=$1")
        .bind(node).bind(body).bind(&digest).execute(&mut *tx).await?;
    let dependent = media_item(&mut tx, agent, "Archive analysis",
        json!({ (format!("memory://{node}")): digest })).await?;
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=$1")
        .bind(dependent).bind(json!(["archive-analysis"])).execute(&mut *tx).await?;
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
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/browse", listener.local_addr()?);
    let state = AppState { pool: pool.clone(), secure_cookies: false,
        encryption: Some(encryption.clone()), shutdown: CancellationToken::new() };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    crate::core::tls::install_default();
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
    let catalogue = || async {
        client.post(&endpoint).bearer_auth(&token)
            .json(&json!({"agent_id":agent,"keyword":CATALOGUE,"query":"","hybrid":true}))
            .send().await?.error_for_status()?.json::<Value>().await
    };
    let analysis = || async {
        client.post(&endpoint).bearer_auth(&token)
            .json(&json!({"agent_id":agent,"keyword":"archive-analysis","query":"","hybrid":true}))
            .send().await?.error_for_status()?.json::<Value>().await
    };
    let archive = catalogue().await?;
    assert_hits(&archive, 1, &["Archive"], false);
    assert_eq!(archive["hits"][0]["item"]["urls"], json!([current.uri()]));
    assert_hits(&analysis().await?, 1, &["Archive analysis"], false);
    assert_hits(&early().await?, 8, &visible, true);
    let legacy: Value = send(7, 1).await?.error_for_status()?.json().await?;
    assert_hits(&legacy, 8, &["H legacy name"], false);
    sqlx::query("UPDATE public.files SET name='renamed.wav' WHERE id=$1")
        .bind(current.id).execute(&pool).await?;
    let renamed: Value = send(7, 1).await?.error_for_status()?.json().await?;
    assert_hits(&renamed, 8, &[], false);
    sqlx::query("UPDATE public.files SET name='synthetic-chat.wav' WHERE id=$1")
        .bind(current.id).execute(&pool).await?;

    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1 AND file_id=$2")
        .bind(current.uri()).bind(current.id).execute(&pool).await?;
    assert_hits(&early().await?, 8, &["A native Chat attachment", "C local room locator"], true);
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(current.uri()).bind(current.id).execute(&pool).await?;

    sqlx::query("UPDATE public.messenger_messages SET metadata='{\"conversation_output_pending\":true}' WHERE id=$1")
        .bind(current.message).execute(&pool).await?;
    assert_hits(&catalogue().await?, 1, &[], false);
    assert_hits(&analysis().await?, 1, &[], false);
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

    // Both names and UUIDs resolve beyond the first thirty messages. Neither
    // can confer access once the actual attachment is removed.
    sqlx::query("INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,
            remote_message_id,direction,messenger_room_id,room_id,created_at)
         SELECT gen_random_uuid(),connection_id,service_id,platform,gen_random_uuid()::text,
            direction,messenger_room_id,room_id,created_at + n * interval '1 second'
         FROM public.messenger_messages CROSS JOIN generate_series(1,30) n WHERE id=$1")
        .bind(current.message).execute(&pool).await?;
    let older: Value = send(7, 1).await?.error_for_status()?.json().await?;
    assert_hits(&older, 8, &["H legacy name"], false);
    assert_hits(&early().await?, 8, &visible, true);

    sqlx::query("DELETE FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2")
        .bind(current.message).bind(current.id).execute(&pool).await?;
    assert_hits(&early().await?, 8, &[], true);
    let detached: Value = send(7, 1).await?.error_for_status()?.json().await?;
    assert_hits(&detached, 8, &[], false);
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(initial_channels).execute(&pool).await?;

    // The dependency can also require external verification. An unconfigured
    // Console has no credentials, so no external request is possible.
    let mut tx = pool.begin().await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='console'
         ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id"
    ).bind(agent).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
                 VALUES($1,'services.fileindexing','known_uris') ON CONFLICT(connection_id,param_name)
                 DO UPDATE SET param_value=excluded.param_value")
        .bind(connection).execute(&mut *tx).await?;
    bind_catalogue(&mut tx, node, connection, "console://synthetic.wav").await?;
    tx.commit().await?;
    let result = client.post(&endpoint).bearer_auth(&token)
        .json(&json!({"agent_id":agent,"keyword":"archive-analysis","query":"","hybrid":true}))
        .send().await?;
    assert_eq!(result.status(), StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    assert_hits(&analysis().await?, 1, &[], false);
    webdav::exercise(&pool, agent, node, &encryption, &client, &endpoint, &token).await?;
    affine::exercise(&pool, agent, node, &encryption, &client, &endpoint, &token).await?;
    mail::exercise(&pool, agent, node, role, &encryption, &client, &endpoint, &token).await?;
    server.abort();
    Ok(())
}
