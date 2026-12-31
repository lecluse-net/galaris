use super::*;
use crate::{
    app::{
        file_share::test_support::{agent, user},
        inference::transport::provider_transport,
    },
    core::crypto::Encryption,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_catalogue_validates_live_content_and_rejects_replaced_bytes() {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let (owner, token) = user(&pool, &["MEMORY_ACCESS"]).await;
    let (_, outsider) = user(&pool, &["MEMORY_ACCESS"]).await;
    let agent = agent(&pool, owner).await;

    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/cloud", peer.local_addr().unwrap());
    let code = format!("dav-{}", Uuid::new_v4().simple());
    let uri = format!("{code}://demo.txt");
    let connection:i32=sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
            VALUES($1,'Synthetic WebDAV','',$2,$3) RETURNING id
         ) INSERT INTO public.connections(service_id,agent_id,active)
           SELECT id,$4,true FROM service RETURNING id")
        .bind(&code).bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":base,"param_map":{"login":"login","password":"password"}}))
        .bind(agent).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'login','fixture'),($1,'password',$2),($1,'services.fileindexing','recursive')",
    )
    .bind(connection)
    .bind(encryption.encrypt("synthetic"))
    .execute(&pool)
    .await
    .unwrap();
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
        VALUES(gen_random_uuid(),$1,'synthetic',repeat('0',64)) RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let meta = json!({"uri":uri,"name":"demo.txt","size":5,"media_type":"text/plain","is_collection":false,"etag":"v1"});
    let entry:Uuid=sqlx::query_scalar(concat!(include_str!(concat!(env!("OUT_DIR"), "/live_bindings.sql")),"
        ,location AS (INSERT INTO public.memory_urls(id,memory_node_id,url)
            VALUES(gen_random_uuid(),$2,$3) RETURNING id,url)
         INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
            uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,
            memory_url_id,file_sha256,fingerprint_version,source_version)
         SELECT gen_random_uuid(),b.agent_id,b.connection_id,b.binding_stamp,'internal',location.url,
            encode(sha256(convert_to(location.url,'UTF8')),'hex'),1,$4,'','',true,now(),now(),location.id,$5,$6,$6
         FROM live_bindings b CROSS JOIN location WHERE b.connection_id=$7 RETURNING id"))
        .bind(agent).bind(item).bind(&uri).bind(&meta).bind(hex::encode(Sha256::digest(b"first")))
        .bind(version(&meta)).bind(connection).fetch_one(&pool).await.unwrap();

    // A settings change inside this transaction must invalidate the old
    // account proof immediately, including before any provider I/O.
    {
        use crate::app::file_share::connected::{binding, bound_account};
        let mut tx = pool.begin().await.unwrap();
        let initial = binding(&mut tx, agent, &uri).await.unwrap().unwrap();
        sqlx::query(
            "UPDATE public.connection_params SET param_value='replaced'
             WHERE connection_id=$1 AND param_name='login'",
        )
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert!(bound_account(
            &mut tx, agent, &uri, Some((connection, &initial.stamp)), Some(&encryption),
        ).await.unwrap().is_none());
        let (current, _) = bound_account(&mut tx, agent, &uri, None, Some(&encryption))
            .await.unwrap().unwrap();
        assert_ne!(current.stamp, initial.stamp);
        tx.rollback().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        assert_eq!(binding(&mut db, agent, &uri).await.unwrap(), Some(initial));
    }

    let gets = Arc::new(AtomicUsize::new(0));
    let probes = Arc::new(AtomicUsize::new(0));
    let requests = probes.clone();
    let seen = gets.clone();
    let provider=Router::new().fallback(move |request:axum::extract::Request|{
        requests.fetch_add(1, Ordering::SeqCst);
        let seen=seen.clone();
        async move{
            if request.method().as_str()=="GET"{
                let n=seen.fetch_add(1,Ordering::SeqCst);
                return (StatusCode::OK,[("etag","v1")],(if n==0{"first"}else{"other"}).to_owned())
            }
            assert_eq!(request.method().as_str(),"PROPFIND");
            (StatusCode::MULTI_STATUS,[("content-type","application/xml")],format!(
              r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>{}</d:href><d:propstat><d:prop>
              <d:resourcetype/><d:getetag>v1</d:getetag><d:getcontentlength>5</d:getcontentlength>
              <d:getcontenttype>text/plain</d:getcontenttype></d:prop><d:status>HTTP/1.1 200 OK</d:status>
              </d:propstat></d:response></d:multistatus>"#,request.uri().path()))
        }
    });
    let upstream = tokio::spawn(async move { axum::serve(peer, provider).await.unwrap() });
    let cache_dir = std::env::temp_dir().join(format!("thumb-{}", Uuid::new_v4()));
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let actor = Actor::authenticate(&state, &HeaderMap::new(), &token)
        .await
        .unwrap();
    assert!(
        indexed_descriptor(&state, &actor, agent, item, entry, &uri, &version(&meta)).await.is_some()
    );
    // A plausible but stale index version must not survive the live DAV probe.
    let mut stale = meta.clone();
    stale["etag"] = json!("old");
    let stale = version(&stale);
    sqlx::query("UPDATE public.file_catalog_entries SET source_version=$2 WHERE id=$1")
        .bind(entry)
        .bind(&stale)
        .execute(&pool)
        .await
        .unwrap();
    assert!(indexed_descriptor(&state, &actor, agent, item, entry, &uri, &stale).await.is_none());
    sqlx::query(
        "UPDATE public.file_catalog_entries SET source_version=fingerprint_version WHERE id=$1",
    )
    .bind(entry)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    let app = routes_at(cache_dir.clone()).with_state(state);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!(
        "http://{}/api/file-share/items/{item}/resources/{entry}",
        socket.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = provider_transport().unwrap();
    let client = client.inner().unwrap();
    let content = format!("{root}/content?agent_id={agent}&preview=false");
    let thumbnail = format!("{root}/thumbnail?agent_id={agent}&cached_only=true");
    let graph = format!(
        "{}/thumbnail?agent_id={agent}",
        root.split("/resources/").next().unwrap()
    );
    let before = probes.load(Ordering::SeqCst);
    assert_eq!(
        client
            .get(&graph)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(probes.load(Ordering::SeqCst), before);
    assert_eq!(
        client
            .get(&content)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&thumbnail)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    // Historical core.preview.thumbnails sharding, using Python's descriptor fingerprint.
    let stamp: String =
        sqlx::query_scalar("SELECT binding_stamp FROM public.file_catalog_entries WHERE id=$1")
            .bind(entry)
            .fetch_one(&pool)
            .await
            .unwrap();
    let key = format!(
        "memory-file:v1:{agent}:{stamp}:{uri}:{}:95d1436e5dde4a021646f8e0ff890d3253d46022c2677d86a138909c04899ea7",
        hex::encode(Sha256::digest(b"first"))
    );
    let digest = hex::encode(Sha256::digest(key.as_bytes()));
    let path = cache_dir
        .join(&digest[..2])
        .join(&digest[2..4])
        .join(format!("{digest}.webp"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::RgbImage::new(1, 1).save(&path).unwrap();
    let before = probes.load(Ordering::SeqCst);
    let hit = client.get(&graph).bearer_auth(&token).send().await.unwrap();
    assert_eq!(hit.status(), StatusCode::OK);
    assert_eq!(
        hit.bytes().await.unwrap().as_ref(),
        std::fs::read(&path).unwrap()
    );
    assert_eq!(
        client
            .get(&graph)
            .bearer_auth(&outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(probes.load(Ordering::SeqCst), before);
    let cached = client
        .get(&thumbnail)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(cached.status(), StatusCode::OK);
    assert_eq!(cached.headers()["content-type"], "image/webp");
    assert_eq!(
        cached.bytes().await.unwrap().as_ref(),
        std::fs::read(path).unwrap().as_slice()
    );
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    let response = client
        .get(&content)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    assert_eq!(response.text().await.unwrap(), "first");
    assert_eq!(
        client
            .get(&content)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(gets.load(Ordering::SeqCst), 2);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(&content)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(gets.load(Ordering::SeqCst), 2);
    assert_eq!(
        client
            .get(&graph)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&thumbnail)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    std::fs::remove_dir_all(cache_dir).unwrap();
    server.abort();
    upstream.abort();
}
