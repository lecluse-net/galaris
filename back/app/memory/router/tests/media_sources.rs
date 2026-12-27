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
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(), secure_cookies: false,
        encryption: Some(encryption), shutdown: CancellationToken::new(),
    };
    let root = std::env::temp_dir().join(format!("memory-documentation-{}", Uuid::new_v4()));
    std::fs::create_dir_all(root.join("docs/fr"))?;
    let path = root.join("docs/fr/source.md");
    let content = "# Synthétique\n\nUne page de référence.\n";
    std::fs::write(&path, content)?;
    let snapshots = crate::app::documentation::Snapshots::fixture(root.clone(), true);
    let server = tokio::spawn(async move {
        let routes = crate::app::memory::routes().layer(axum::Extension(snapshots))
            .merge(crate::app::document::routes());
        axum::serve(listener, routes.with_state(state)).await
    });
    crate::core::tls::install_default();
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
    let analysis = media_item(&mut tx, agent, "B live analysis", live_dependencies.clone()).await?;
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
    let disconnected: Value = send(9, 1).await?.error_for_status()?.json().await?;
    assert_hits(&disconnected, 10, &[], false);

    // A large set of independent dependencies still requires every live grant.
    let dependencies: Value = sqlx::query_scalar(
        "WITH files AS (
           INSERT INTO public.files(id,backend,storage_key,name,media_type,size_bytes,sha256)
           SELECT gen_random_uuid(),'disk','synthetic/'||gen_random_uuid(),'fixture.wav','audio/wav',17,$1::text
           FROM generate_series(1,1025) RETURNING id
         ), owners AS (
           INSERT INTO public.file_owners(id,file_id,agent_id)
           SELECT gen_random_uuid(),id,$2 FROM files RETURNING file_id
         ) SELECT jsonb_object_agg('file://'||file_id,$1::text) FROM owners")
        .bind(CHECKSUM).bind(agent).fetch_one(&pool).await?;
    sqlx::query(
        "UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1",
    )
    .bind(analysis)
    .bind(&dependencies)
    .execute(&pool)
    .await?;
    assert_hits(
        &send(0, 2)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        10,
        &["A regular", "B live analysis"],
        true,
    );
    let revoked: Uuid = dependencies.as_object().unwrap().keys().next().unwrap()[7..].parse()?;
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(revoked)
        .execute(&pool)
        .await?;
    assert_hits(
        &send(0, 2)
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?,
        10,
        &["A regular"],
        true,
    );

    // The same bytes addressed via file:// require an independent ownership
    // grant or a readable alias of that exact registered file.
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({(format!("file://{attached}")):CHECKSUM})).execute(&pool).await?;
    let no_alias: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&no_alias, 10, &["A regular"], true);
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(&attachment_uri).bind(attached).execute(&pool).await?;
    let via_alias: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&via_alias, 10, &["A regular", "B live analysis"], true);

    sqlx::query("DELETE FROM public.share_grants WHERE agent_id=$1
        AND share_id=(SELECT share_id FROM public.documents WHERE id=$2)")
        .bind(agent).bind(doc).execute(&pool).await?;
    let revoked: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&revoked, 10, &["A regular"], true);

    // Both dependencies must still exist independently of the search keyword.
    // Profiles are directory-visible, while a private note belongs to one agent.
    let mut tx = pool.begin().await?;
    let source = seed_memory(&mut tx, agent).await?;
    let digest: String = sqlx::query_scalar(
        "UPDATE public.memory_items SET content='synthetic note',provider_code='native',content_type='text',
         content_hash=encode(sha256(convert_to('synthetic note','UTF8')),'hex')
         WHERE id=$1 RETURNING content_hash",
    ).bind(source).fetch_one(&mut *tx).await?;
    let portrait: String = sqlx::query_scalar(
        "UPDATE public.agents SET avatar=convert_to('synthetic portrait','UTF8')
         WHERE id=$1 RETURNING encode(sha256(avatar),'hex')",
    ).bind(foreign).fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({
            (format!("memory://{source}")):digest,
            (format!("galaris://agent/{foreign}/avatar")):portrait
        })).execute(&mut *tx).await?;
    tx.commit().await?;
    let native: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&native, 10, &["A regular", "B live analysis"], true);
    sqlx::query("UPDATE public.memory_items SET owner_agent_id=$2 WHERE id=$1")
        .bind(source).bind(foreign).execute(&pool).await?;
    let hidden: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&hidden, 10, &["A regular"], true);
    sqlx::query("UPDATE public.memory_items SET owner_agent_id=$2 WHERE id=$1")
        .bind(source).bind(agent).execute(&pool).await?;
    sqlx::query("UPDATE public.agents SET avatar=NULL WHERE id=$1")
        .bind(foreign).execute(&pool).await?;
    let removed: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&removed, 10, &["A regular"], true);

    // The attachment may be referenced directly or through file://. A
    // retired Document grant cannot stand in for the Process permission.
    let run = Uuid::new_v4();
    let uri = format!("galaris://processes/runs/{run}/attachments/{attached}");
    let mut tx = pool.begin().await?;
    let process: i32 = sqlx::query_scalar(
        "SELECT id FROM public.services WHERE code='process'",
    ).fetch_one(&mut *tx).await?;
    let share = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
           INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), definition AS (
           INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
           SELECT $2,$3,$4,'Synthetic process',$4,id,'process' FROM config RETURNING id
         ), execution AS (
           INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
           SELECT $5,id,$2,'galaris',$4,$4,'success' FROM definition RETURNING id
         )
         INSERT INTO public.process_run_files(id,run_id,file_id,uri)
         SELECT gen_random_uuid(),id,$6,$7 FROM execution",
    ).bind(share).bind(foreign).bind(process).bind(format!("media-{run}")).bind(run)
        .bind(attached).bind(&uri).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(&uri).bind(attached).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({(&uri):CHECKSUM, (format!("file://{attached}")):CHECKSUM}))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    let denied: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&denied, 10, &["A regular"], true);
    sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(agent).execute(&pool).await?;
    let shared: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&shared, 10, &["A regular", "B live analysis"], true);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share).execute(&pool).await?;
    let delegated: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true)
         ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    ).bind(process).bind(agent).fetch_one(&pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
                 VALUES($1,'services.management_scope','all')
                 ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value='all'")
        .bind(delegated).execute(&pool).await?;
    let admin: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&admin, 10, &["A regular", "B live analysis"], true);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(delegated).execute(&pool).await?;
    let deactivated: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&deactivated, 10, &["A regular"], true);

    // A reference to packaged Documentation requires the Agent's current
    // Catalogue policy and the exact source digest on every reopen.
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='galaris'
         ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    ).bind(agent).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'documentation_catalog',true,'enabled')
         ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET enabled=true,state='enabled'",
    ).bind(account).execute(&pool).await?;
    let checksum = crate::app::memory::projection::digest(content);
    let mut tx = pool.begin().await?;
    let contact = seed_memory(&mut tx, agent).await?;
    sqlx::query("UPDATE public.memory_items SET title='Contact — Étoile',source_managed=true,
                 managed_source_kind='messenger_contact',managed_source_ref=id::text,read_only=true,
                 media_type='application/json',created_at='2024-01-01T00:00:00Z' WHERE id=$1")
        .bind(contact).execute(&mut *tx).await?;
    let digests = crate::app::contact::resources::memory_checksums(&mut tx, agent, &[contact]).await?;
    let contact_uri = format!("memory://{contact}");
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2),
                 content='Synthetic analysis', size_bytes=18,
                 content_hash=encode(sha256(convert_to('Synthetic analysis','UTF8')),'hex') WHERE id=$1")
        .bind(analysis).bind(json!({"galaris://documentation/docs/fr/source.md":checksum,
            (&contact_uri):digests[&contact]}))
        .execute(&mut *tx).await?;
    crate::app::memory::projection::snapshot_revision(&mut tx, analysis, Some(agent)).await?;
    tx.commit().await?;
    let reopen = |suffix: &str| client
        .get(format!("{endpoint}/memory/items/{analysis}{suffix}?agent_id={agent}"))
        .bearer_auth(&token)
        .send();
    let readable: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&readable, 10, &["A regular", "B live analysis"], true);
    let detail: Value = reopen("").await?.error_for_status()?.json().await?;
    assert_eq!(detail["payload"]["text"], "Synthetic analysis");
    let history: Value = reopen("/revisions").await?.error_for_status()?.json().await?;
    assert_eq!(history[0]["revision"], detail["revision"]);
    for (state, expected) in [("ask", false), ("enabled", true)] {
        sqlx::query("UPDATE public.connection_function_state SET state=$2, enabled=($2='enabled')
                     WHERE connection_id=$1 AND function_name='documentation_catalog'")
            .bind(account).bind(state).execute(&pool).await?;
        let reopened: Value = send(0, 2).await?.error_for_status()?.json().await?;
        let titles: &[&str] = if expected { &["A regular", "B live analysis"] } else { &["A regular"] };
        assert_hits(&reopened, 10, titles, true);
        for suffix in ["", "/revisions"] {
            let status = if expected { StatusCode::OK } else { StatusCode::FORBIDDEN };
            assert_eq!(reopen(suffix).await?.status(), status);
        }
    }
    std::fs::write(&path, "# Synthétique\n\nVersion modifiée.\n")?;
    let changed: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&changed, 10, &["A regular"], true);
    for suffix in ["", "/revisions"] {
        assert_eq!(reopen(suffix).await?.status(), StatusCode::FORBIDDEN);
    }
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({(&contact_uri):digests[&contact]})).execute(&pool).await?;
    let live_contact: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&live_contact, 10, &["A regular", "B live analysis"], true);
    // The dependency can itself be another analysis outside the requested
    // page. Revalidate it recursively, without publishing its private map.
    let mut tx = pool.begin().await?;
    let nested = media_item(&mut tx, agent, "Nested", json!({(&contact_uri):digests[&contact]})).await?;
    let nested_digest: String = sqlx::query_scalar(
        "UPDATE public.memory_items SET content='synthetic analysis',keywords='[]',
         content_hash=encode(sha256(convert_to('synthetic analysis','UTF8')),'hex')
         WHERE id=$1 RETURNING content_hash"
    ).bind(nested).fetch_one(&mut *tx).await?;
    let nested_uri = format!("memory://{nested}");
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({(&nested_uri):nested_digest})).execute(&mut *tx).await?;
    tx.commit().await?;
    let nested_page: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&nested_page, 10, &["A regular", "B live analysis"], true);
    assert!(!nested_page.to_string().contains(&contact_uri));
    for (sources, live) in [
        (json!({(&nested_uri):nested_digest}), false),
        (json!({}), false),
        (json!({(&contact_uri):digests[&contact]}), true),
    ] {
        sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
            .bind(nested).bind(sources).execute(&pool).await?;
        let reopened: Value = send(0, 2).await?.error_for_status()?.json().await?;
        let titles: &[&str] = if live { &["A regular", "B live analysis"] } else { &["A regular"] };
        assert_hits(&reopened, 10, titles, true);
    }
    // Nothing changes in the durable projection. A new identity still
    // invalidates the digest of the memory:// contact file.
    sqlx::query("INSERT INTO public.memory_contact_identities(
        id,contact_item_id,owner_agent_id,identity_kind,namespace,external_id,display_name)
        VALUES(gen_random_uuid(),$1,$2,'messenger','mail','fixture@example.invalid','Étoile')")
        .bind(contact).bind(agent).execute(&pool).await?;
    let changed: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&changed, 10, &["A regular"], true);
    // HTTPS descriptors cannot attest this digest, even for an unsigned URL.
    sqlx::query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{sources}',$2) WHERE id=$1")
        .bind(analysis).bind(json!({"https://media.example.invalid/fixture.wav":CHECKSUM}))
        .execute(&pool).await?;
    let remote: Value = send(0, 2).await?.error_for_status()?.json().await?;
    assert_hits(&remote, 10, &["A regular"], true);
    server.abort();
    std::fs::remove_dir_all(root)?;
    Ok(())
}
