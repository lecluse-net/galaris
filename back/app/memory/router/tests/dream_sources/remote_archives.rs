use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) async fn exercise(
    pool: &sqlx::PgPool,
    agent: i32,
    encryption: &Arc<Encryption>,
    client: &reqwest::Client,
    token: &str,
    protocol: &str,
) -> TestResult<()> {
    let mut tx = pool.begin().await?;
    let channels: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .fetch_one(&mut *tx)
            .await?;
    let archive = seed_conversation(&mut tx, agent).await?;
    seed_document_account(&mut tx, agent).await?;
    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/", peer.local_addr()?);
    let whatsapp = protocol == "whatsapp";
    let graph: Option<String> =
        sqlx::query_scalar("SELECT value FROM public.params WHERE name='MESSENGER_WHATSAPP_GRAPH_URL'")
            .fetch_one(&mut *tx)
            .await?;
    if whatsapp {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_WHATSAPP_GRAPH_URL'")
            .bind(&origin)
            .execute(&mut *tx)
            .await?;
    }
    let mapping = if whatsapp {
        json!({"access_token":"token","phone_number_id":"user_id"})
    } else {
        json!({"token":"token"})
    };
    let room = if whatsapp { "1002" } else { "-1001" };
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(json!([protocol]).to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.services SET messenger_config=$2,connection_schema=$3 WHERE code=$1")
        .bind(&archive.service_code)
        .bind(json!({"service":protocol,"param_map":mapping}))
        .bind(json!({"params":{"token":{"type":"password"},"user_id":{"type":"string"}}}))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "WITH room AS (
           UPDATE public.messenger_rooms SET external_id=$2 WHERE connection_id=$1 RETURNING id,external_id
         ) UPDATE public.messenger_messages SET platform=$3,room_id=room.external_id
           FROM room WHERE messenger_room_id=room.id",
    )
    .bind(archive.connection)
    .bind(room)
    .bind(protocol)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
                 VALUES($1,'token',$2),($1,'user_id','56789')",
    )
    .bind(archive.connection)
    .bind(encryption.encrypt("123456:synthetic"))
    .execute(&mut *tx)
    .await?;
    let uri = format!("{}://{room}/{}", archive.service_code, archive.file);
    let part = seed_document_evidence(
        &mut tx,
        agent,
        archive.message,
        &uri,
        "document_extraction",
        json!({}),
    )
    .await?;
    let proof = note(&mut tx, agent, json!([part])).await?;
    let catalog =
        super::super::chat_media_sources::seed_catalogue(&mut tx, agent, archive.connection, &uri).await?;
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=ANY($1)")
        .bind(&[proof, catalog][..])
        .bind(json!(["remote-archive-fixture"]))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let db = pool.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app=axum::Router::new().fallback(move |request:axum::extract::Request| {
        let db=db.clone();
        let seen=seen.clone();
        async move {
            if whatsapp {
                assert_eq!(request.method().as_str(),"GET");
                assert!(request.uri().path().ends_with("/56789"));
                assert_eq!(request.headers()["authorization"],"Bearer 123456:synthetic");
            } else {assert_eq!(request.uri().path(),"/bot123456:synthetic/getMe");}
            if seen.fetch_add(1,Ordering::SeqCst)==1 {
                sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                    .bind(archive.connection).execute(&db).await.unwrap();
            }
            if whatsapp { return Json(json!({"id":"56789","verified_name":"Synthetic business"})); }
            Json(json!({"ok":true,"result":{"id":123456,"first_name":"Synthetic bot","is_bot":true,"username":"ProofBot"}}))
        }
    });
    let bot = tokio::spawn(async move { axum::serve(peer, app).await });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/memory/browse", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let routes = crate::app::memory::routes()
        .with_state(state)
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                crate::bridge::telegram::live::archive::ARCHIVE_PEER.scope(origin.clone(), next.run(request))
            },
        ));
    let server = tokio::spawn(async move { axum::serve(listener, routes).await });
    let read = || async {
        client
            .post(&url)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":"remote-archive-fixture"}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let admitted = read().await;
    let revoked = read().await;
    if whatsapp {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_WHATSAPP_GRAPH_URL'")
            .bind(graph)
            .execute(pool)
            .await?;
    }
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(channels)
        .execute(pool)
        .await?;
    bot.abort();
    server.abort();
    let admitted = admitted?;
    let revoked = revoked?;
    let ids: BTreeSet<Uuid> = admitted["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| serde_json::from_value(h["item"]["id"].clone()).unwrap())
        .collect();
    assert_eq!(ids, [catalog, proof].into(), "{admitted}");
    assert_eq!(revoked["total"], 0, "{revoked}");
    assert_eq!(revoked["hits"], json!([]));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    Ok(())
}
