use super::*;
use crate::{
    app::{
        dream,
        file_share::test_support::{agent, user},
    },
    core::{http::AppState, params::crypto::Encryption},
};
use axum::{Router, routing::post};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

type Error = Box<dyn std::error::Error>;

#[test]
fn long_descriptions_consume_every_character_across_segments() {
    let text = format!("{} 🌳 end", "字".repeat(730_000));
    let parts: Vec<_> = text_parts(&text).collect();
    assert!(text.len() > 2 * 1024 * 1024);
    assert!(parts.len() > 1);
    assert_eq!(parts.concat(), text);
}

async fn catalogue(
    pool: &PgPool,
    encryption: &Encryption,
    agent: i32,
    base: String,
) -> Result<(Uuid, Uuid), Error> {
    let code = format!("dav-{}", Uuid::new_v4().simple());
    let uri = format!("{code}://demo.txt");
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
            VALUES($1,'Synthetic WebDAV','',$2,$3) RETURNING id
         ) INSERT INTO public.connections(service_id,agent_id,active)
           SELECT id,$4,true FROM service RETURNING id")
        .bind(&code).bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"service":"nextcloud","base_url":base,"param_map":{"login":"login","password":"password"}}))
        .bind(agent).fetch_one(pool).await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'login','fixture'),($1,'password',$2),($1,'services.fileindexing','recursive')",
    )
    .bind(connection)
    .bind(encryption.encrypt("synthetic"))
    .execute(pool)
    .await?;
    let item = Uuid::new_v4();
    let entry = Uuid::new_v4();
    let digest = hex::encode(Sha256::digest(b"first"));
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,node_kind,
            source_managed,managed_source_kind,managed_source_ref,title,file_sha256,deletion_protected)
        VALUES($1,$2,$3,repeat('0',64),'file',true,'file_catalogue',$4,'demo.txt',$5,true)",
    )
    .bind(item).bind(agent).bind(item.to_string()).bind(entry.to_string()).bind(&digest)
    .execute(pool).await?;
    let meta = json!({"uri":uri,"name":"demo.txt","size":5,"media_type":"text/plain","is_collection":false,"etag":"v1"});
    // Version of the synthetic five-byte WebDAV resource.
    let version = "95d1436e5dde4a021646f8e0ff890d3253d46022c2677d86a138909c04899ea7";
    sqlx::query(concat!(include_str!("../../../file_share/live_bindings.sql"),"
        ,location AS (INSERT INTO public.memory_urls(id,memory_node_id,url)
            VALUES(gen_random_uuid(),$2,$3) RETURNING id,url)
         INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
            uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,
            memory_url_id,file_sha256,fingerprint_version,source_version)
         SELECT $8,b.agent_id,b.connection_id,b.binding_stamp,'internal',location.url,
            encode(sha256(convert_to(location.url,'UTF8')),'hex'),1,$4,'kept note','',true,now(),now(),location.id,$5,$6,$6
         FROM live_bindings b CROSS JOIN location WHERE b.connection_id=$7"))
        .bind(agent).bind(item).bind(&uri).bind(&meta).bind(digest)
        .bind(version).bind(connection).bind(entry).execute(pool).await?;
    Ok((item, entry))
}

const DOCUMENT: &[u8] = b"%PDF-1.6\nSynthetic document\n%%EOF";

async fn attachment(pool: &PgPool, agent: i32) -> Result<Uuid, Error> {
    let id = Uuid::new_v4();
    let doc = Uuid::new_v4();
    let item = Uuid::new_v4();
    let hash: [u8; 32] = Sha256::digest(DOCUMENT).into();
    let mut tx = pool.begin().await?;
    let root = storage::configured_file_root().unwrap();
    tokio::fs::create_dir_all(&root).await?;
    sqlx::query(
        "INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk')
                 ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await?;
    let marker = root.join(".store-uuid");
    match tokio::fs::read_to_string(&marker).await {
        Ok(existing) => assert_eq!(existing.trim(), store.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tokio::fs::write(&marker, store.to_string()).await?;
        }
        Err(e) => return Err(e.into()),
    }
    let disk = storage::DiskIdentity::select(&mut tx, &root).await.unwrap();
    disk.publish(id, DOCUMENT.to_vec(), hash).await.unwrap();
    sqlx::query(
        "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
       VALUES($1,'report.pdf','application/pdf',$2,$3,'disk',$4)",
    )
    .bind(id)
    .bind(DOCUMENT.len() as i64)
    .bind(hex::encode(hash))
    .bind(storage::file_key(id))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
         ) INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
            resource_id,content,content_hash,media_type,size_bytes,metadata)
         SELECT $1,id,'document','Synthetic source',$2,'native',$3,'',repeat('0',64),'text/html',0,$4 FROM config")
        .bind(doc).bind(agent).bind(doc.to_string())
        .bind(json!({"document_attachments":[{"id":id,"name":"report.pdf","media_type":"application/pdf","size_bytes":DOCUMENT.len()}]}))
        .execute(&mut *tx).await?;
    sqlx::query(
        "WITH attachment AS (
            INSERT INTO public.memory_items(id,owner_agent_id,node_kind,resource_id,title,source_managed,
              managed_source_kind,managed_source_ref,read_only,content_hash)
            VALUES($1,$2,'attachment',$3,'Fixture attachment',true,
              'attachment',$3,true,repeat('0',64)) RETURNING id
         )
         INSERT INTO public.document_attachments(id,document_id,memory_item_id,active)
         SELECT $4,$5,id,true FROM attachment",
    )
    .bind(item).bind(agent).bind(id.to_string()).bind(id).bind(doc)
    .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(item)
}

async fn configure(pool: &PgPool, base: String, agent: i32) -> Result<(), Error> {
    let tag = Uuid::new_v4().simple().to_string();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,provider_type,base_url,api_key,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-only',true) RETURNING id",
    )
    .bind(format!("Synthetic Dream {tag}"))
    .bind(base)
    .fetch_one(pool)
    .await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,input_file,output_text)
        VALUES($1,$2,'synthetic-dream','Synthetic Dream','chat',true,true,true) RETURNING id")
        .bind(provider).bind(format!("dream-{tag}")).fetch_one(pool).await?;
    sqlx::query(
        "WITH profile AS (
           INSERT INTO llm_profiles(code,label,text_ultra_low_llm_id,document_llm_id,created_at,updated_at)
           VALUES($1,$1,$2,$2,now(),now()) RETURNING id
         ) UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$3",
    )
    .bind(format!("dream-{tag}")).bind(model).bind(agent)
    .execute(pool).await?;
    Ok(())
}

async fn webdav(
    request: axum::extract::Request,
) -> (StatusCode, [(&'static str, &'static str); 1], String) {
    if request.method().as_str() == "GET" {
        return (StatusCode::OK, [("etag", "v1")], "first".into());
    }
    assert_eq!(request.method().as_str(), "PROPFIND");
    (
        StatusCode::MULTI_STATUS,
        [("content-type", "application/xml")],
        format!(
            r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>{}</d:href><d:propstat><d:prop>
        <d:resourcetype/><d:getetag>v1</d:getetag><d:getcontentlength>5</d:getcontentlength>
        <d:getcontenttype>text/plain</d:getcontenttype></d:prop><d:status>HTTP/1.1 200 OK</d:status>
        </d:propstat></d:response></d:multistatus>"#,
            request.uri().path()
        ),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and file store"]
async fn postgres_dream_manual_media_checks_access_and_revalidates_both_sources()
-> Result<(), Error> {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let (owner, token) = user(&pool, &["MEMORY_EDIT"]).await;
    let (_, outsider) = user(&pool, &["MEMORY_ACCESS"]).await;
    let agent = agent(&pool, owner).await;
    let peer = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", peer.local_addr()?);
    let (file, entry) = catalogue(&pool, &encryption, agent, format!("{base}/cloud")).await?;
    let pdf = attachment(&pool, agent).await?;
    configure(&pool, format!("{base}/v1"), agent).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let edit = pool.clone();
    let provider = Router::new().fallback(webdav).route("/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let count = seen.fetch_add(1, Ordering::SeqCst);
            let edit = edit.clone();
            async move {
                assert_eq!(body["model"], "synthetic-dream");
                let input = &body["messages"][1]["content"];
                let output = if count == 0 {
                    assert_eq!(input, "first");
                    format!("File description {} end of source", "example ".repeat(6500))
                } else {
                    assert_eq!(input[0]["file"]["filename"], "report.pdf");
                    assert_eq!(input[0]["file"]["file_data"],
                        format!("data:application/pdf;base64,{}", STANDARD.encode(DOCUMENT)));
                    if count == 2 {
                        sqlx::query("UPDATE memory_items SET revision=revision+1,content='edited' WHERE id=$1")
                            .bind(pdf).execute(&edit).await.unwrap();
                    }
                    "PDF <description>".to_owned()
                };
                Json(json!({"choices":[{"message":{"content":output}}],"usage":{"cost":0.001}}))
            }
        }));
    let upstream = tokio::spawn(async move { axum::serve(peer, provider).await });
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let events = dream::events::Engine::load(&pool).await?;
    let app = dream::routes()
        .with_state(state)
        .layer(axum::Extension(events));
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let root = format!("http://{}/api/dream/memory", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    let client = reqwest::Client::builder().no_proxy().build()?;
    for (item, action) in [(file, "describe"), (pdf, "read_document")] {
        let url = format!("{root}/{item}/actions");
        let choices: Value = client
            .get(format!("{url}?agent_id={agent}"))
            .bearer_auth(&token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert!(
            choices["actions"]
                .as_array()
                .unwrap()
                .contains(&json!(action)),
            "{choices}"
        );
        let run = || client.post(format!("{url}/{action}?agent_id={agent}"));
        let before = calls.load(Ordering::SeqCst);
        assert_eq!(
            run().bearer_auth(&outsider).send().await?.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(calls.load(Ordering::SeqCst), before);
        let response = run().bearer_auth(&token).send().await?;
        let status = response.status();
        let reply = response.text().await?;
        assert_eq!(status, StatusCode::OK, "{action} answered {reply}");
        let result: Value = serde_json::from_str(&reply)?;
        assert_eq!(result["result_count"], 1);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT status='success' AND result_count=1 AND lease_expires_at IS NULL
             AND EXISTS (SELECT FROM llm_calls WHERE correlation_ref='dream-receipt:' || r.id::text)
             FROM dream_receipts r WHERE r.id=$1"
            )
            .bind(Uuid::parse_str(result["receipt_id"].as_str().unwrap())?)
            .fetch_one(&pool)
            .await?
        );
    }
    let stored: (String, String) = sqlx::query_as(
        "SELECT e.enrichment_text,m.content FROM file_catalog_entries e CROSS JOIN memory_items m
        WHERE e.id=$1 AND m.id=$2",
    )
    .bind(entry)
    .bind(file)
    .fetch_one(&pool)
    .await?;
    assert!(stored.0.len() > 50_000 && stored.0.ends_with("end of source"));
    assert!(stored.1.contains("kept note") && stored.1.contains(&stored.0));
    let content = || {
        sqlx::query_scalar::<_, String>("SELECT content FROM memory_items WHERE id=$1")
            .bind(pdf)
            .fetch_one(&pool)
    };
    assert_eq!(content().await?, "<p>PDF &lt;description&gt;</p>");
    let response = client
        .post(format!(
            "{root}/{pdf}/actions/read_document?agent_id={agent}"
        ))
        .bearer_auth(&token)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(content().await?, "edited");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    server.abort();
    upstream.abort();
    Ok(())
}
