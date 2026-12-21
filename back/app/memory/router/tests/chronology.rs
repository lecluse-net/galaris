use super::{library_state::seed_reader, *};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_source_chronology() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS"]).await?;
    // A Console collection cannot attest an analysis of file bytes. Recheck
    // the dated candidate before computing the visible total and first page.
    sqlx::query("INSERT INTO public.connections(service_id,agent_id,active)
                 SELECT id,$1,true FROM public.services WHERE code='console'
                 ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true
                 RETURNING id")
        .bind(agent).fetch_one(&mut *tx).await?;
    super::media_sources::media_item(
        &mut tx, agent, "Bilan 2021 — publié le 2023-02-01",
        json!({"console://synthetic-collection/": super::media_sources::CHECKSUM}),
    ).await?;
    for (who, title) in [
        (agent, "Bilan 2021 — publié le 15 février 2022"),
        (agent, "Bilan 2020 — publié le 2021-12-28"),
        (agent, "Bilan 2022 — publié le 31/02/2023"),
        (peer, "Bilan 2021 — publié le 2024-12-31"),
    ] {
        let id = seed_memory(&mut tx, who).await?;
        sqlx::query("UPDATE public.memory_items SET title=$2 WHERE id=$1")
            .bind(id)
            .bind(title)
            .execute(&mut *tx)
            .await?;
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
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server =
        tokio::spawn(
            async move { axum::serve(listener, crate::app::memory::routes().with_state(state)).await },
        );
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    for (query, offset, total, expected) in [
        ("bilan sur 2021", 0, 1, "Bilan 2021 — publié le 15 février 2022"),
        ("bilan written in 2021", 0, 1, "Bilan 2020 — publié le 2021-12-28"),
        (
            "mon dernier bilan",
            0,
            2,
            "Bilan 2021 — publié le 15 février 2022",
        ),
        ("latest bilan", 1, 2, "Bilan 2020 — publié le 2021-12-28"),
    ] {
        let page: Value = client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({
                "agent_id":agent,"hybrid":true,"query":query,"node_kinds":["memory"],
                "limit":1,"offset":offset
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(page["query"], query);
        assert_eq!(page["degradation_reason"], Value::Null);
        assert_eq!(page["total"], total, "{query}");
        assert_eq!(page["hits"][0]["item"]["title"], expected);
        assert_eq!(page["has_more"], offset + 1 < total);
    }
    server.abort();
    Ok(())
}
