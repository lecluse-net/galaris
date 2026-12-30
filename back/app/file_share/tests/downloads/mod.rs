use std::{fs, path::Path};

use crate::app::file_share::test_support::{agent, user};
use axum::http::header;
use reqwest::Client;
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::llm::rig::provider_transport;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_managed_file_download_keeps_owner_scope_and_streams_existing_bytes() {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, owner_token) = user(&pool, &["FILE_ACCESS"]).await;
    let (outsider, outsider_token) = user(&pool, &["FILE_ACCESS"]).await;
    let (admin, admin_token) = user(&pool, &["FILE_EDIT", "AGENT_MANAGE_ALL"]).await;
    let (_, denied_token) = user(&pool, &[]).await;
    let agent_id = agent(&pool, owner).await;
    let outsider_agent = agent(&pool, outsider).await;
    let fixture = StoreFixture::new(&pool).await;
    let id = Uuid::new_v4();
    // Exceeds one stream chunk and makes source MIME handling observable.
    let bytes = b"Synthetic report body\n".repeat(7_000);
    let mut tx = pool.begin().await.unwrap();
    let uri = managed::create(
        &mut tx,
        &fixture.0,
        managed::Create {
            id,
            agent_id,
            name: "Rapport été.JSON",
            media_type: "text/html",
            content: bytes.clone(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(uri, format!("file://{id}"));

    // A transactional quota change must affect both staging and immutable
    // reads immediately, without escaping the transaction on rollback.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('MEMORY_RESOURCE_MAX_BYTES','1024')
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let (_, limit) = DiskIdentity::select_with_limit(&mut tx, &fixture.0).await.unwrap();
    assert_eq!(crate::core::storage::parse_resource_limit(limit), 1024);
    assert!(matches!(
        crate::core::storage::read_immutable_file(&mut tx, &fixture.0, id).await,
        Err(DiskError::Mismatch)
    ));
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        crate::core::storage::read_immutable_file(&mut tx, &fixture.0, id).await.unwrap(),
        bytes
    );
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = routes_with_root(Some(fixture.0.clone()))
        .merge(crate::app::file_share::console_browser::read_routes())
        .merge(crate::app::file_share::uploads::routes_with_root(Some(
            fixture.0.clone(),
        )))
        .with_state(AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let prefix = format!("http://{address}/api/file-share/files");
    let content = |id: Uuid, agent: i32| format!("{prefix}/{id}/content?agent_id={agent}");
    let path = content(id, agent_id);
    let post = |token: &str| {
        client
            .post(format!("{prefix}?agent_id={agent_id}"))
            .bearer_auth(token)
            .multipart(
                reqwest::multipart::Form::new().part(
                    "upload",
                    reqwest::multipart::Part::bytes(bytes.clone())
                        .file_name("Report.txt")
                        .mime_str("text/plain")
                        .unwrap(),
                ),
            )
    };
    assert_eq!(
        post(&owner_token).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let response = post(&admin_token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let uploaded: serde_json::Value =
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let upload_id = managed::file_id(uploaded["uri"].as_str().unwrap()).unwrap();
    let batch = [upload_id, id, upload_id];
    let mut tx = pool.begin().await.unwrap();
    let verified = verified_manifests(&mut tx, &fixture.0, agent_id, &batch).await.unwrap();
    assert_eq!(verified.len(), 2);
    assert_eq!(verified[&upload_id].2, bytes.len() as u64);
    assert!(verified_manifests(&mut tx, &fixture.0, outsider_agent, &batch).await.is_err());
    assert!(crate::app::file_share::can_reshare_all(&mut tx, &batch, None, None, Some(agent_id))
        .await.unwrap());
    assert!(!crate::app::file_share::can_reshare_all(&mut tx, &batch, None, None, Some(outsider_agent))
        .await.unwrap());
    tx.commit().await.unwrap();
    let rename = |token: &str, name: &str| {
        client
            .patch(format!("{prefix}/{upload_id}?agent_id={agent_id}"))
            .bearer_auth(token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({"name":name}).to_string())
    };
    assert_eq!(
        rename(&owner_token, "Renamed.txt")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        rename(&admin_token, "../bad")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = rename(&admin_token, "Renamed.txt").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let item: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(item["uri"], uploaded["uri"]);
    assert_eq!(item["checksum"], uploaded["checksum"]);
    assert_eq!(item["name"], "Renamed.txt");
    let revision = || sqlx::query_as::<_, (String, i32)>(
        "SELECT xmin::text,updated_by FROM public.files WHERE id=$1",
    ).bind(upload_id).fetch_one(&pool);
    let prior = revision().await.unwrap();
    assert_eq!(prior.1, admin);
    let unchanged = rename(&admin_token, " Renamed.txt ").send().await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::OK);
    assert_eq!(revision().await.unwrap(), prior);
    let search = format!(
        "http://{address}/api/file-share/browser/search?agent_id={agent_id}&uri=file%3A%2F%2F&query=renamed"
    );
    let response = client
        .get(&search)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(result["hits"][0]["resource"], item);
    let thumb = format!("{prefix}/{upload_id}/thumbnail?agent_id={agent_id}");
    assert_eq!(
        status(client, &thumb, &outsider_token).await,
        StatusCode::NOT_FOUND
    );
    let response = client
        .get(&thumb)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/webp");
    let image = image::load_from_memory(&response.bytes().await.unwrap()).unwrap();
    assert!(image.width().max(image.height()) <= 320);
    assert_eq!(
        uploaded["metadata"]["content_search"]["uri"],
        uploaded["uri"]
    );
    assert_eq!(uploaded["size"], bytes.len());
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT created_by FROM public.files WHERE id=$1")
            .bind(upload_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        admin
    );
    let replay = client
        .get(content(upload_id, agent_id))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(&replay.bytes().await.unwrap()[..], bytes.as_slice());
    assert_eq!(
        status(client, &content(upload_id, outsider_agent), &admin_token).await,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(client, &path, &denied_token).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(client, &path, &outsider_token).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(client, &content(id, outsider_agent), &admin_token).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(client, &content(Uuid::new_v4(), agent_id), &owner_token).await,
        StatusCode::NOT_FOUND
    );

    let response = client
        .get(&path)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.headers()[header::CONTENT_SECURITY_POLICY],
        "sandbox; default-src 'none'"
    );
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename*=utf-8''Rapport%20%C3%A9t%C3%A9.JSON"
    );
    let entity_tag = response.headers()[header::ETAG].clone();
    assert_eq!(&response.bytes().await.unwrap()[..], bytes.as_slice());

    let response = client
        .get(&path)
        .bearer_auth(&admin_token)
        .header(header::RANGE, "bytes=65530-65540")
        .header(header::IF_RANGE, entity_tag)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CONTENT_RANGE].to_str().unwrap(),
        format!("bytes 65530-65540/{}", bytes.len())
    );
    assert_eq!(&response.bytes().await.unwrap()[..], &bytes[65530..65541]);
    let response = client
        .get(&path)
        .bearer_auth(&owner_token)
        .header(header::RANGE, format!("bytes={}-", bytes.len()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        response.headers()[header::CONTENT_RANGE].to_str().unwrap(),
        format!("bytes */{}", bytes.len())
    );

    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let alias = format!("document://{}/attachments/{upload_id}", Uuid::new_v4());
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(upload_id)
        .bind(&alias)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        retire(
            &state,
            pool.begin().await.unwrap(),
            &fixture.0,
            agent_id,
            upload_id,
            admin,
            &HeaderMap::new(),
            None,
        )
        .await
        .is_err()
    );
    assert_eq!(
        status(client, &content(upload_id, agent_id), &owner_token).await,
        StatusCode::OK
    );
    sqlx::query("DELETE FROM public.file_aliases WHERE file_id=$1 AND uri=$2")
        .bind(upload_id)
        .bind(alias)
        .execute(&pool)
        .await
        .unwrap();
    // The primary URL foreign key is checked at commit, after both rows exist.
    let mut tx = pool.begin().await.unwrap();
    let node:Uuid=sqlx::query_scalar("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,content,primary_url)
            VALUES(gen_random_uuid(),$1,'synthetic',repeat('0',64),'demo',$2) RETURNING id")
        .bind(agent_id).bind(format!("file://{upload_id}")).fetch_one(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2),(gen_random_uuid(),$1,$3)")
        .bind(node).bind(format!("file://{upload_id}")).bind("https://example.invalid/synthetic").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    retire(
        &state,
        pool.begin().await.unwrap(),
        &fixture.0,
        agent_id,
        upload_id,
        admin,
        &HeaderMap::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        status(client, &content(upload_id, agent_id), &owner_token).await,
        StatusCode::NOT_FOUND
    );
    // One retired identity must invalidate the entire previously valid set.
    let mut tx = pool.begin().await.unwrap();
    assert!(!crate::app::file_share::can_reshare_all(&mut tx, &batch, None, None, Some(agent_id))
        .await.unwrap());
    tx.commit().await.unwrap();
    assert!(
        !fixture
            .0
            .join(crate::core::storage::file_key(upload_id))
            .exists()
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT primary_url FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL"
        )
        .bind(node)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "https://example.invalid/synthetic"
    );
    access_revocation(&pool, owner).await;
    assert_eq!(
        status(client, &path, &owner_token).await,
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.files SET deleted_at=now() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        status(client, &path, &admin_token).await,
        StatusCode::NOT_FOUND
    );
    assert!(
        Path::new(&fixture.0)
            .join(crate::core::storage::file_key(id))
            .is_file()
    );
    server.abort();
}

pub(in crate::app::file_share) struct StoreFixture(pub(in crate::app::file_share) PathBuf);

impl StoreFixture {
    pub(in crate::app::file_share) async fn new(pool: &PgPool) -> Self {
        let root = configured_file_root()
            .expect("configured disposable file store")
            .join(format!("file-download-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        sqlx::query("INSERT INTO public.file_stores (id,code) VALUES (gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
            .execute(pool).await.unwrap();
        let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
            .fetch_one(pool)
            .await
            .unwrap();
        fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
        Self(root)
    }
}

impl Drop for StoreFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn status(client: &Client, path: &str, token: &str) -> StatusCode {
    client
        .get(path)
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
}

async fn access_revocation(pool: &PgPool, owner: i32) {
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
}
