use std::{fs, path::Path};

use axum::http::header;
use reqwest::Client;
use sha2::{Digest, Sha256};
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
    let (_, admin_token) = user(&pool, &["FILE_EDIT", "AGENT_MANAGE_ALL"]).await;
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

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = routes_with_root(Some(fixture.0.clone())).with_state(AppState {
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

struct StoreFixture(PathBuf);

impl StoreFixture {
    async fn new(pool: &PgPool) -> Self {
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

async fn user(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let name = format!("file-download-{}", Uuid::new_v4());
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{name}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let token = format!("ut_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id,token_encrypted,token_hash,enabled)
        VALUES ($1,'synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    if !privileges.is_empty() {
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES ($1) RETURNING id")
                .bind(name)
                .fetch_one(pool)
                .await
                .unwrap();
        let seeded = sqlx::query(
            "INSERT INTO public.role_privileges (role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
        )
        .bind(role)
        .bind(privileges)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(seeded.rows_affected(), privileges.len() as u64);
        sqlx::query(
            "INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    }
    (id, token)
}

async fn agent(pool: &PgPool, owner: i32) -> i32 {
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender)
        VALUES ('Synthetic file download','X') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
        VALUES ($1,$2,'Synthetic','File',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("download-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn access_revocation(pool: &PgPool, owner: i32) {
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
}
