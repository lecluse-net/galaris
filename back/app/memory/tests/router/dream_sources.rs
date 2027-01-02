use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
#[path = "dream_sources/remote_archives.rs"]
mod remote_archives;

use super::{library_state::seed_reader, *};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
const TEXT: &str = "  Preuve écrite synthétique éè  ";
const TRANSCRIPT: &str = "Synthetic transcript with accents éè";

struct Conversation {
    connection: i32,
    message: Uuid,
    file: Uuid,
    service_code: String,
}

impl Conversation {
    fn file_uri(&self) -> String {
        format!("{}://synthetic%20room%2F%C3%A9/{}", self.service_code, self.file)
    }
}

async fn seed_conversation(db: &mut PgConnection, agent: i32) -> TestResult<Conversation> {
    let service_code = format!("evidence-{}", Uuid::new_v4().simple());
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($1,'Synthetic provider','','{}') RETURNING id
         )
         INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$2,true FROM service RETURNING id",
    )
    .bind(&service_code)
    .bind(agent)
    .fetch_one(&mut *db)
    .await?;
    let message = Uuid::new_v4();
    let file = Uuid::new_v4();
    let transcript_metadata = json!({
        "conversation_audio_transcripts":{
            (file.to_string()):format!("\u{1c}\u{a0}{TRANSCRIPT}\u{2003}\n"),
        },
    });
    sqlx::query(
        "WITH room AS (
            INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,conversation_type)
            VALUES(gen_random_uuid(),$1,'synthetic room/é','Synthetic room','text') RETURNING id,external_id
         )
         INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,room_id,text,metadata)
         SELECT $2,$1,c.service_id,'synthetic','source-message','inbound',room.id,room.external_id,$3,$4
         FROM room JOIN public.connections c ON c.id=$1",
    )
    .bind(connection)
    .bind(message)
    .bind(TEXT)
    .bind(transcript_metadata)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "WITH file AS (
            INSERT INTO public.messenger_files(id,connection_id,name,kind)
            VALUES($1,$2,'Synthetic voice','audio') RETURNING id
         )
         INSERT INTO public.messenger_message_files(message_id,position,file_id)
         SELECT $3,0,id FROM file",
    )
    .bind(file)
    .bind(connection)
    .bind(message)
    .execute(db)
    .await?;
    Ok(Conversation { connection, message, file, service_code })
}

pub(super) async fn seed_external_analysis_evidence(
    db: &mut PgConnection,
    agent: i32,
) -> TestResult<Value> {
    let conversation = seed_conversation(db, agent).await?;
    sqlx::query(r#"UPDATE public.services SET messenger_config='{"service":"telegram","settings":{},"param_map":{}}'
         WHERE code=$1"#)
        .bind(&conversation.service_code).execute(&mut *db).await?;
    seed_document_account(db, agent).await?;
    let evidence = seed_document_evidence(db, agent, conversation.message, &conversation.file_uri(),
        "document_extraction", json!({})).await?;
    Ok(json!({"evidence_validator":"conversation","source_evidence":[evidence]}))
}

pub(super) async fn seed_document_account(db: &mut PgConnection, agent: i32) -> TestResult<i32> {
    Ok(sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='document'
         ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    ).bind(agent).fetch_one(db).await?)
}

pub(super) async fn seed_document_evidence(
    db: &mut PgConnection,
    agent: i32,
    message: Uuid,
    uri: &str,
    kind: &str,
    mut version: Value,
) -> TestResult<Value> {
    let work = Uuid::new_v4();
    let analysis = Uuid::new_v4();
    sqlx::query(
        "WITH fixture_work AS (
             INSERT INTO public.work(id,label,agent_id,ai,cost)
             VALUES($1,'Synthetic analysis work',$2,false,0) RETURNING id
         )
         INSERT INTO public.llm_document_analyses(id,agent_id,work_id,input,status,output,created_at,updated_at)
         SELECT $3,$2,id,jsonb_strip_nulls(jsonb_build_object('uri',$4::text,'source_version',$5::jsonb)),
           'success','{}',now(),now() FROM fixture_work",
    )
    .bind(work)
    .bind(agent)
    .bind(analysis)
    .bind(uri)
    .bind(&version)
    .execute(db)
    .await?;
    if version.is_null() {
        version = json!({});
    }
    version["analysis_ref"] = json!(analysis);
    version["work_ref"] = json!(work);
    version["sha256"] = Value::Null;
    version["attestation"] = json!("unknown");
    Ok(json!({"ref":"fixture-document","kind":kind,"message_id":message,"uri":uri,"version":version}))
}

fn part(conversation: &Conversation, kind: &str, body: &str) -> Value {
    json!({
        "ref":format!("fixture-{kind}"), "kind":kind,
        "message_id":conversation.message,
        "uri":(kind == "transcription").then(|| conversation.file_uri()),
        "version":{"text_sha256":hex::encode(Sha256::digest(body.as_bytes()))},
    })
}

pub(super) async fn note(
    db: &mut PgConnection,
    agent: i32,
    parts: Value,
) -> TestResult<Uuid> {
    let id = seed_memory(db, agent).await?;
    sqlx::query(
        "UPDATE public.memory_items SET metadata=jsonb_build_object('evidence_validator','conversation')
         WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,metadata)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:conversation',$2)",
    )
    .bind(id)
    .bind(json!({"evidence_validator":"conversation","source_evidence":parts}))
    .execute(db)
    .await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_checks_live_dream_evidence_before_counts() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS"]).await?;
    let owned = seed_conversation(&mut tx, agent).await?;
    let other = seed_conversation(&mut tx, foreign).await?;
    let body = format!("{TEXT} {}", "é".repeat(8_001));
    sqlx::query("UPDATE public.messenger_messages SET text=$2 WHERE id=$1")
        .bind(owned.message).bind(&body).execute(&mut *tx).await?;
    let written = part(&owned, "written", &body);
    let sound = part(&owned, "transcription", TRANSCRIPT);
    // These optional JSON fields accompany the original message proof.
    // They are independent of the bounded memory_sources.source_ref column.
    let mut extended = written.clone();
    extended["text"] = json!(body);
    extended["locator"] = json!("p".repeat(201));
    extended["ref"] = json!(format!("{}:{}", owned.message, "p".repeat(201)));
    extended["uri"] = json!(format!("synthetic://source/{}", "u".repeat(8_193)));
    let written_note = note(&mut tx, agent, json!([extended])).await?;
    for (field, invalid) in [
        ("ref", json!("")), ("ref", json!(5)), ("text", Value::Null),
        ("uri", json!({})), ("locator", json!([])),
    ] {
        let mut malformed = extended.clone();
        malformed[field] = invalid;
        note(&mut tx, agent, json!([malformed])).await?;
    }
    let sound_note = note(&mut tx, agent, json!([sound])).await?;
    let mixed_note = note(&mut tx, agent, json!([written, sound])).await?;
    let backup_note = note(&mut tx, agent, json!([written])).await?;
    let foreign_note = note(&mut tx, agent, json!([part(&other, "written", TEXT)])).await?;
    sqlx::query("UPDATE public.memory_items SET metadata='{}',title='A denied fixture' WHERE id=$1")
        .bind(foreign_note).execute(&mut *tx).await?;
    let mut malformed = written.clone();
    malformed["message_id"] = json!("broken");
    let _corrupted = note(&mut tx, agent, json!([written, malformed])).await?;
    let malformed_marker = note(&mut tx, agent, json!([written])).await?;
    sqlx::query(r#"UPDATE public.memory_sources
        SET metadata=metadata || '{"evidence_validator":null}'::jsonb WHERE item_id=$1"#)
        .bind(malformed_marker).execute(&mut *tx).await?;
    let mut different_attachment = sound.clone();
    different_attachment["uri"] = json!(format!(
        "{}://synthetic%20room%2F%C3%A9/{}", owned.service_code, other.file
    ));
    sqlx::query(
        "INSERT INTO public.messenger_message_files(message_id,position,file_id) VALUES($1,1,$2)",
    )
    .bind(owned.message)
    .bind(other.file)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.messenger_messages SET metadata=jsonb_set(metadata,
             ARRAY['conversation_audio_transcripts',$2::text], to_jsonb($3::text))
         WHERE id=$1",
    )
    .bind(owned.message)
    .bind(other.file.to_string())
    .bind(TRANSCRIPT)
    .execute(&mut *tx)
    .await?;
    let _unrelated_file = note(&mut tx, agent, json!([different_attachment])).await?;
    let mut wrong_locator = sound.clone();
    wrong_locator["uri"] = json!(format!("{}://other-room/{}", owned.service_code, owned.file));
    let _wrong_room = note(&mut tx, agent, json!([wrong_locator])).await?;
    let mut wrong_service = sound.clone();
    wrong_service["uri"] = json!(format!("{}://synthetic%20room%2F%C3%A9/{}", other.service_code, owned.file));
    let _wrong_service = note(&mut tx, agent, json!([wrong_service])).await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:independent')",
    )
    .bind(backup_note)
    .execute(&mut *tx)
    .await?;
    // Other tests publish Topic projections visible to every agent. Tag all
    // notes of this fresh agent, including malformed and forbidden evidence,
    // so the server must still admit sources before counting and paginating.
    let keyword = format!("dream-{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE owner_agent_id=$1")
        .bind(agent)
        .bind(json!([keyword]))
        .execute(&mut *tx)
        .await?;
    let derived_document: Uuid = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,document_format,
            provider_code,resource_id,content_hash)
         SELECT gen_random_uuid(),id,'document','Synthetic derived document',$1,'text',
                'native','synthetic-derived-document',repeat('0',64) FROM config RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.document_sources(id,document_id,source_kind,source_ref,metadata)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:document',$2)",
    )
    .bind(derived_document)
    .bind(json!({"evidence_validator":"conversation","source_evidence":[written]}))
    .execute(&mut *tx)
    .await?;
    let derived_attachment: Uuid = sqlx::query_scalar(
        "WITH attachment AS (
            INSERT INTO public.memory_items(id,owner_agent_id,node_kind,resource_id,title,source_managed,
              managed_source_kind,managed_source_ref,read_only,content_hash)
            VALUES(gen_random_uuid(),$1,'attachment','fixture-attachment','Fixture attachment',true,
              'attachment','synthetic:derived-attachment',true,repeat('0',64)) RETURNING id
         )
         INSERT INTO public.document_attachments(id,document_id,memory_item_id)
         SELECT gen_random_uuid(),$2,id FROM attachment RETURNING memory_item_id",
    )
    .bind(agent)
    .bind(derived_document)
    .fetch_one(&mut *tx)
    .await?;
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
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let read = async |kinds: &[&str]| -> TestResult<(u64, BTreeSet<Uuid>)> {
        let scope = kinds.contains(&"memory").then_some(&keyword);
        let response = client.post(&endpoint).bearer_auth(&token)
            .json(&json!({"agent_id":agent,"hybrid":true,"query":"","limit":50,"node_kinds":kinds,"keyword":scope}))
            .send().await?;
        let status = response.status();
        let page: Value = response.json().await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        let ids = page["hits"].as_array().unwrap().iter()
            .map(|hit| serde_json::from_value(hit["item"]["id"].clone()))
            .collect::<Result<_, _>>()?;
        Ok((page["total"].as_u64().unwrap(), ids))
    };
    assert_eq!(read(&["memory"]).await?, (4, [written_note, sound_note, mixed_note, backup_note].into()));
    assert_eq!(read(&["document", "attachment"]).await?, (2, [derived_document, derived_attachment].into()));
    let first_page: Value = client.post(&endpoint).bearer_auth(&token)
        .json(&json!({"agent_id":agent,"keyword":keyword,"limit":1,"node_kinds":["memory"],"sort_by":"title","sort_desc":false}))
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(first_page["total"], 4);
    assert_eq!(first_page["has_more"], true);
    let first_id = serde_json::from_value(first_page["hits"][0]["item"]["id"].clone())?;
    assert!([written_note, sound_note, mixed_note, backup_note].contains(&first_id));
    let second_page: Value = client.post(&endpoint).bearer_auth(&token)
        .json(&json!({"agent_id":agent,"keyword":keyword,"limit":1,"offset":1,"node_kinds":["memory"],"sort_by":"title","sort_desc":false}))
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(second_page["total"], 4);
    assert_ne!(second_page["hits"][0]["item"]["id"], json!(first_id));

    sqlx::query("UPDATE public.messenger_messages SET updated_at=now() WHERE id=$1")
        .bind(owned.message).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (4, [written_note, sound_note, mixed_note, backup_note].into()));
    sqlx::query("UPDATE public.messenger_messages SET text='Corrected synthetic text' WHERE id=$1")
        .bind(owned.message).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (2, [sound_note, backup_note].into()));
    assert_eq!(read(&["document", "attachment"]).await?, (0, BTreeSet::new()));
    let change_transcript = async |transcript: &str| {
        sqlx::query("UPDATE public.messenger_messages SET metadata=jsonb_set(metadata,
             ARRAY['conversation_audio_transcripts',$2::text], to_jsonb($3::text)) WHERE id=$1")
            .bind(owned.message).bind(owned.file.to_string()).bind(transcript).execute(&pool).await
    };
    change_transcript("Corrected synthetic transcript").await?;
    assert_eq!(read(&["memory"]).await?, (1, [backup_note].into()));
    change_transcript(TRANSCRIPT).await?;
    assert_eq!(read(&["memory"]).await?, (2, [sound_note, backup_note].into()));
    sqlx::query("UPDATE public.messenger_files SET deleted_at=now() WHERE id=$1")
        .bind(owned.file).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (1, [backup_note].into()));
    sqlx::query("UPDATE public.messenger_files SET deleted_at=NULL WHERE id=$1")
        .bind(owned.file).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (2, [sound_note, backup_note].into()));
    sqlx::query("DELETE FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2")
        .bind(owned.message).bind(owned.file).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (1, [backup_note].into()));
    sqlx::query("INSERT INTO public.messenger_message_files(message_id,position,file_id) VALUES($1,0,$2)")
        .bind(owned.message).bind(owned.file).execute(&pool).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(owned.connection).execute(&pool).await?;
    assert_eq!(read(&["memory"]).await?, (1, [backup_note].into()));
    for protocol in ["telegram","whatsapp"] {
        remote_archives::exercise(&pool, agent, &encryption, &client, &token,protocol).await?;
    }
    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_checks_archived_matrix_document_evidence() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    // Keep channel configuration local to this transaction, even on failure.
    let mut tx = pool.begin().await?;
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let conversation = seed_conversation(&mut tx, agent).await?;
    seed_document_account(&mut tx, agent).await?;
    sqlx::query(r#"UPDATE public.services SET messenger_config='{
        "service":"matrix","settings":{"homeserver":"https://matrix.example.test"},
        "param_map":{"user_id":"login"}}' WHERE code=$1"#)
        .bind(&conversation.service_code).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.params SET value='[\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx).await?;
    sqlx::query("WITH room AS (
           UPDATE public.messenger_rooms SET external_id='!archive:example.test'
           WHERE connection_id=$1 RETURNING id,external_id
         )
         UPDATE public.messenger_messages SET platform='matrix',room_id=room.external_id
         FROM room WHERE messenger_room_id=room.id")
        .bind(conversation.connection).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.messenger_files SET size_bytes=120 WHERE id=$1")
        .bind(conversation.file).execute(&mut *tx).await?;
    let uri = format!("{}://!archive:example.test/{}", conversation.service_code, conversation.file);
    let part = seed_document_evidence(&mut tx, agent, conversation.message, &uri,
        "document_extraction", json!({"size":120})).await?;
    let metadata = json!({"evidence_validator":"conversation","source_evidence":[part]});
    let statement = format!(
        "SELECT proof.decision FROM (SELECT $2::jsonb AS metadata) source CROSS JOIN LATERAL ({}) proof",
        crate::app::memory::browse::evidence_source_sql(),
    );
    let check = async |db: &mut PgConnection| {
        sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(statement.as_str())).bind(agent).bind(&metadata).fetch_one(db).await
    };
    assert_eq!(check(&mut tx).await?, 0, "missing mapped account identity");
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
                 VALUES($1,'login','@archive:example.test')")
        .bind(conversation.connection).execute(&mut *tx).await?;
    assert_eq!(check(&mut tx).await?, 1);
    let node = super::chat_media_sources::seed_catalogue(&mut tx, agent, conversation.connection, &uri).await?;
    let catalogue_sql = format!(
        "WITH controls AS (SELECT $2::integer,$3::integer,$4::integer)
         SELECT EXISTS (SELECT FROM ({}) entry WHERE node_id=ANY($6))",
        crate::app::file_share::catalogue_entries_sql(),
    );
    let visible = async |db: &mut PgConnection| {
        sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(catalogue_sql.as_str()))
            .bind(agent).bind(0_i32).bind(0_i32).bind(0_i32).bind(false).bind(vec![node])
            .fetch_one(db).await
    };
    assert!(visible(&mut tx).await?);
    sqlx::query("UPDATE public.messenger_files SET size_bytes=121 WHERE id=$1")
        .bind(conversation.file).execute(&mut *tx).await?;
    assert_eq!(check(&mut tx).await?, 0, "changed descriptor");
    sqlx::query("UPDATE public.messenger_files SET size_bytes=120 WHERE id=$1")
        .bind(conversation.file).execute(&mut *tx).await?;
    assert_eq!(check(&mut tx).await?, 1);
    sqlx::query("UPDATE public.params SET value='[]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx).await?;
    assert_eq!(check(&mut tx).await?, 0, "disabled bridge");
    assert!(!visible(&mut tx).await?);
    sqlx::query("UPDATE public.params SET value='[\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE public.messenger_rooms SET external_id='!changed:example.test'
                 WHERE connection_id=$1")
        .bind(conversation.connection).execute(&mut *tx).await?;
    assert_eq!(check(&mut tx).await?, 0, "detached room locator");
    assert!(!visible(&mut tx).await?);
    let key = Encryption::from_master_key(Some("synthetic archive credential passphrase"), false).unwrap();
    let other_key = Encryption::from_master_key(Some("different synthetic archive credential"), false).unwrap();
    for (protocol, room, settings, mapping) in [
        ("one_bot", "group:synthetic", json!({"platform":"qq"}), json!({"user_id":"login","token":"password"})),
        (crate::modules::ROOM_PROTOCOL.expect("polling fixture"), "synthetic123", json!({"base_url":"https://cloud.example.invalid"}),
            json!({"login":"login","password":"password"})),
    ] {
        let archive = seed_conversation(&mut tx, agent).await?;
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .bind(json!([protocol]).to_string()).execute(&mut *tx).await?;
        sqlx::query("UPDATE public.services SET messenger_config=$2,connection_schema=$3 WHERE code=$1")
            .bind(&archive.service_code)
            .bind(json!({"service":protocol,"settings":settings,"param_map":mapping}))
            .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
            .execute(&mut *tx).await?;
        sqlx::query("WITH room AS (
            UPDATE public.messenger_rooms SET external_id=$2 WHERE connection_id=$1 RETURNING id,external_id
        ) UPDATE public.messenger_messages SET platform=$3,room_id=room.external_id
          FROM room WHERE messenger_room_id=room.id")
            .bind(archive.connection).bind(room).bind(protocol).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
                     VALUES($1,'login','synthetic'),($1,'password',$2)")
            .bind(archive.connection).bind(key.encrypt("synthetic secret")).execute(&mut *tx).await?;
        let uri = format!("{}://{room}/{}", archive.service_code, archive.file);
        let part = seed_document_evidence(&mut tx, agent, archive.message, &uri,
            "document_extraction", json!({})).await?;
        let evidence = json!({"evidence_validator":"conversation","source_evidence":[part]});
        let node = super::chat_media_sources::seed_catalogue(&mut tx, agent, archive.connection, &uri).await?;
        for (encryption, expected) in [(&other_key, false), (&key, true)] {
            let accounts = crate::app::messenger::archived_accounts(&mut tx, agent, Some(encryption), &[]).await?;
            let proof = crate::app::messenger::with_archive_accounts(&statement, "$3::jsonb");
            let decision: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(proof.as_str()))
                .bind(agent).bind(&evidence).bind(json!(accounts)).fetch_one(&mut *tx).await?;
            assert_eq!(decision, i32::from(expected), "{protocol}");
            let sql = crate::app::messenger::with_archive_accounts(&catalogue_sql, "$7::jsonb");
            let admitted: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(agent).bind(0_i32).bind(0_i32).bind(0_i32).bind(false).bind(vec![node])
                .bind(json!(accounts)).fetch_one(&mut *tx).await?;
            assert_eq!(admitted, expected, "{protocol}");
        }
    }
    tx.rollback().await?;
    Ok(())
}
