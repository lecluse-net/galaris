use super::{
    chat_media_sources::seed_chat_file,
    dream_sources::{note, seed_document_account, seed_document_evidence},
    library_state::seed_reader,
    media_sources::assert_hits,
    *,
};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
const KEYWORD: &str = "dream-chat-document-fixture";

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_checks_chat_document_analysis_origin_version_and_delegation()
-> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS"]).await?;
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *tx).await?;
    let initial_channels: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'",
    ).fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx).await?;
    let chat = seed_chat_file(&mut tx, service, agent).await?;
    let document_connection = seed_document_account(&mut tx, agent).await?;
    let uri = chat.uri();
    let valid = seed_document_evidence(&mut tx, agent, chat.message, &uri,
        "document_extraction", json!({"size":32})).await?;
    let unversioned = seed_document_evidence(&mut tx, agent, chat.message, &uri,
        "document_interpretation", Value::Null).await?;
    let zero = seed_document_evidence(&mut tx, agent, chat.message, &uri,
        "document_extraction", json!({"size":0})).await?;
    let foreign_work = seed_document_evidence(&mut tx, foreign, chat.message, &uri,
        "document_extraction", json!({"size":32})).await?;
    let mut forged = valid.clone();
    forged["version"]["work_ref"] = json!(Uuid::new_v4());

    let mut sibling_messages = Vec::new();
    for _ in 0..2 {
        let message: Uuid = sqlx::query_scalar(
            "INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
               direction,messenger_room_id,room_id)
             SELECT gen_random_uuid(),connection_id,service_id,'internal',gen_random_uuid()::text,
                    'inbound',messenger_room_id,room_id FROM public.messenger_messages WHERE id=$1 RETURNING id",
        ).bind(chat.message).fetch_one(&mut *tx).await?;
        sibling_messages.push(message);
    }
    let mut wrong_message = valid.clone();
    wrong_message["message_id"] = json!(sibling_messages[0]);

    for (title, parts) in [
        ("A current extraction", json!([valid])),
        ("B legacy interpretation", json!([unversioned])),
        ("C zero-sized snapshot", json!([zero])),
        ("D independently supported", json!([forged])),
        ("E forged work reference", json!([forged])),
        ("F foreign saved analysis", json!([foreign_work])),
        ("G unrelated message", json!([wrong_message])),
        ("H partly disproved", json!([valid, wrong_message])),
    ] {
        let id = note(&mut tx, agent, parts).await?;
        sqlx::query("UPDATE public.memory_items SET title=$2,keywords=$3 WHERE id=$1")
            .bind(id).bind(title).bind(json!([KEYWORD])).execute(&mut *tx).await?;
        if title == "D independently supported" {
            sqlx::query("INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
                VALUES(gen_random_uuid(),$1,'synthetic','synthetic:independent')")
                .bind(id).execute(&mut *tx).await?;
        }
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
        encryption: Some(encryption), shutdown: CancellationToken::new() };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let browse = || async {
        let response = client.post(&endpoint).bearer_auth(&token)
            .json(&json!({"agent_id":agent,"keyword":KEYWORD,"query":"","hybrid":true,
                "node_kinds":["memory"],"sort_by":"title","sort_desc":false})).send().await?;
        let status = response.status();
        let page: Value = response.json().await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        Ok::<Value, Box<dyn std::error::Error>>(page)
    };
    let initial = ["A current extraction", "B legacy interpretation", "D independently supported"];
    let independent = ["D independently supported"];
    assert_hits(&browse().await?, 3, &initial, false);

    for (size, expected) in [(None, vec!["B legacy interpretation", "D independently supported"]),
        (Some(0), vec!["B legacy interpretation", "C zero-sized snapshot", "D independently supported"]),
        (Some(32), initial.to_vec())] {
        sqlx::query("UPDATE public.messenger_files SET size_bytes=$2 WHERE id=$1")
            .bind(chat.id).bind(size.map(i64::from)).execute(&pool).await?;
        assert_hits(&browse().await?, expected.len(), &expected, false);
    }

    for (level, expected) in [("usage", independent.as_slice()), ("", independent.as_slice()),
        ("team", initial.as_slice())] {
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
            VALUES($1,'services.management_scope',$2) ON CONFLICT(connection_id,param_name)
            DO UPDATE SET param_value=excluded.param_value")
            .bind(document_connection).bind(level).execute(&pool).await?;
        assert_hits(&browse().await?, expected.len(), expected, false);
    }
    let duplicate: i32 = sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
        SELECT service_id,agent_id,true,NULL FROM public.connections WHERE id=$1 RETURNING id")
        .bind(document_connection).fetch_one(&pool).await?;
    assert_hits(&browse().await?, 1, &independent, false);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(duplicate).execute(&pool).await?;
    assert_hits(&browse().await?, 3, &initial, false);
    for connection in [document_connection, chat.connection] {
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(connection).execute(&pool).await?;
        assert_hits(&browse().await?, 1, &independent, false);
        sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
            .bind(connection).execute(&pool).await?;
        assert_hits(&browse().await?, 3, &initial, false);
    }

    // The attachment remains readable through a sibling message. That does
    // not publish the original message or restore its provenance.
    sqlx::query("INSERT INTO public.messenger_message_files(message_id,position,file_id) VALUES($1,0,$2)")
        .bind(sibling_messages[1]).bind(chat.id).execute(&pool).await?;
    sqlx::query("UPDATE public.messenger_messages SET metadata='{\"conversation_output_pending\":true}' WHERE id=$1")
        .bind(chat.message).execute(&pool).await?;
    assert_hits(&browse().await?, 1, &independent, false);
    sqlx::query("UPDATE public.messenger_messages SET metadata='{}' WHERE id=$1")
        .bind(chat.message).execute(&pool).await?;
    assert_hits(&browse().await?, 3, &initial, false);
    sqlx::query("DELETE FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2")
        .bind(chat.message).bind(chat.id).execute(&pool).await?;
    assert_hits(&browse().await?, 1, &independent, false);

    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(initial_channels).execute(&pool).await?;
    server.abort();
    Ok(())
}
