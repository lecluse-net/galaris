use super::{library_state::seed_reader, *};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
pub(super) const CHECKSUM: &str = "0000000000000000000000000000000000000000000000000000000000000000";
pub(super) const KEYWORD: &str = "synthetic-media-proof";

pub(super) async fn media_item(db: &mut PgConnection, agent: i32, title: &str, sources: Value) -> TestResult<Uuid> {
    let id = seed_memory(db, agent).await?;
    sqlx::query(
        "UPDATE public.memory_items SET title=$2, keywords=$3, source_managed=true,
           managed_source_kind='media_analysis', managed_source_ref=id::text, read_only=true,
           metadata=jsonb_build_object('runtime','internal','sources',$4::jsonb) WHERE id=$1",
    )
    .bind(id).bind(title).bind(json!([KEYWORD])).bind(sources).execute(db).await?;
    Ok(id)
}

pub(super) fn assert_hits(page: &Value, total: usize, titles: &[&str], has_more: bool) {
    assert_eq!(page["total"], total, "{page}");
    assert_eq!(page["has_more"], has_more, "{page}");
    let received: Vec<_> = page["hits"].as_array().unwrap().iter()
        .map(|hit| hit["item"]["title"].as_str().unwrap()).collect();
    assert_eq!(received, titles, "{page}");
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_admits_current_media_dependencies_without_replacing_slots()
-> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS", "DOCUMENT_EDIT"]).await?;
    let plain = seed_memory(&mut tx, agent).await?;
    sqlx::query("UPDATE public.memory_items SET title='A regular',keywords=$2 WHERE id=$1")
        .bind(plain).bind(json!([KEYWORD])).execute(&mut *tx).await?;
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
    let endpoint = format!("http://{}/api", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(), secure_cookies: false,
        encryption: Some(encryption), shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        let routes = crate::app::memory::routes().merge(crate::app::document::routes());
        axum::serve(listener, routes.with_state(state)).await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let document: Value = client.post(format!("{endpoint}/documents")).bearer_auth(&token)
        .json(&json!({"owner_kind":"user","owner_id":owner,"title":"Synthetic media parent"}))
        .send().await?.error_for_status()?.json().await?;
    let doc: Uuid = serde_json::from_value(document["id"].clone())?;
    let attached = Uuid::new_v4();
    let independent = Uuid::new_v4();
    let attachment_uri = format!("document://{doc}/attachments/{attached}");
    let independent_uri = format!("file://{independent}");
    let manifest = json!([{"id":attached,"name":"fixture.wav","media_type":"audio/wav",
        "size_bytes":17,"created_at":"2026-02-02T09:30:15Z"}]);

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         SELECT gen_random_uuid(),share_id,$2,false FROM public.documents WHERE id=$1",
    ).bind(doc).bind(agent).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE public.documents SET metadata=metadata || jsonb_build_object('retained_document_attachments',$2::jsonb)
         WHERE id=$1",
    ).bind(doc).bind(manifest).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.document_attachments(id,document_id,active) VALUES($1,$2,false)")
        .bind(attached).bind(doc).execute(&mut *tx).await?;
    for id in [attached, independent] {
        sqlx::query(
            "INSERT INTO public.files(id,backend,storage_key,name,media_type,size_bytes,sha256)
             VALUES($1,'disk',$2,'fixture.wav','audio/wav',17,$3)",
        ).bind(id).bind(format!("synthetic/{id}")).bind(CHECKSUM).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO public.file_owners(id,file_id,agent_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(independent).bind(agent).execute(&mut *tx).await?;

    let live_dependencies = json!({(&attachment_uri): CHECKSUM, (&independent_uri): CHECKSUM});
    media_item(&mut tx, agent, "B live analysis", live_dependencies.clone()).await?;
    media_item(&mut tx, agent, "C digest mismatch", json!({(&attachment_uri):CHECKSUM,
        (&independent_uri):"11".repeat(32), "unknown-media://other-dependency":CHECKSUM})).await?;
    media_item(&mut tx, agent, "D missing attachment", json!({
        (format!("document://{doc}/attachments/{}", Uuid::new_v4())):CHECKSUM})).await?;
    media_item(&mut tx, agent, "E no dependencies", json!({})).await?;
    media_item(&mut tx, agent, "F signed URL", json!({"https://media.example.invalid/fixture.wav?auth=synthetic":CHECKSUM})).await?;
    media_item(&mut tx, agent, "F1 malformed locator", json!({"unknown-media://folder%2f%2e%2E/file.wav":CHECKSUM})).await?;
    media_item(&mut tx, agent, "F2 malformed escape", json!({"unknown-media://file%bad%GG.wav":CHECKSUM})).await?;
    media_item(&mut tx, agent, "F3 unusable resource", json!({"workspace://audio.wav":CHECKSUM})).await?;
    media_item(&mut tx, agent, "G unknown provider", json!({"unknown-media://fixture.wav":CHECKSUM})).await?;
    media_item(&mut tx, foreign, "0 foreign analysis", live_dependencies).await?;
    tx.commit().await?;

    let send = |offset, limit| client.post(format!("{endpoint}/memory/browse")).bearer_auth(&token)
        .json(&json!({"agent_id":agent,"keyword":KEYWORD,"query":"","hybrid":true,
            "node_kinds":["memory"],"sort_by":"title","sort_desc":false,"offset":offset,"limit":limit})).send();
    let page: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&page, 10, &["A regular", "B live analysis"], true);
    let stale: Value = send(2, 7).await?.error_for_status()?.json().await?;
    assert_hits(&stale, 10, &[], true);
    assert_eq!(send(9, 1).await?.status(), StatusCode::NOT_IMPLEMENTED);

    sqlx::query("DELETE FROM public.share_grants WHERE agent_id=$1
        AND share_id=(SELECT share_id FROM public.documents WHERE id=$2)")
        .bind(agent).bind(doc).execute(&pool).await?;
    let revoked: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&revoked, 10, &["A regular"], true);
    server.abort();
    Ok(())
}
