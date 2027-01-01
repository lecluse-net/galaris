use std::{fs, sync::Arc, time::Duration};

use axum::http::header;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::process::{
        run_router::tests::seed_run,
        sharing_router::tests::{token, user},
    },
    core::{crypto::Encryption, params},
};

struct Store(PathBuf);

impl Drop for Store {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

const CONTENT: &[u8] = b"Synthetic report";

async fn store_attachment(pool: &PgPool, run: Uuid, file: Uuid) -> Store {
    let path = storage::configured_file_root()
        .unwrap()
        .join(format!("native-attachment-{run}"));
    fs::create_dir(&path).unwrap();
    let store = Store(path);
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    let identity: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(pool)
        .await
        .unwrap();
    fs::write(store.0.join(".store-uuid"), identity.to_string()).unwrap();
    let key = storage::file_key(file);
    let path = store.0.join(&key);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, CONTENT).unwrap();
    sqlx::query(
        "WITH stored AS (
            INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
            VALUES($1,'report.txt','text/plain',$2,$3,'disk',$4) RETURNING id
         )
         INSERT INTO public.process_run_files(id,run_id,file_id,uri)
         SELECT gen_random_uuid(),$5,id,$6 FROM stored",
    )
    .bind(file)
    .bind(CONTENT.len() as i64)
    .bind(format!("{:x}", Sha256::digest(CONTENT)))
    .bind(key)
    .bind(run)
    .bind(format!("galaris://processes/runs/{run}/attachments/{file}"))
    .execute(pool)
    .await
    .unwrap();
    store
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_process_internal_files_apply_live_run_grants_and_preserve_bytes_after_completion()
{
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let file = Uuid::new_v4();
    let owner = user(&pool, &format!("file-owner-{file}"), true).await;
    let guest = user(&pool, &format!("file-guest-{file}"), true).await;
    let agent:i32=sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id"
    ).bind(format!("file-{file}")).bind(owner.0).fetch_one(&pool).await.unwrap();
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'Fixture',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let (share, run) = seed_run(&pool, agent, work, true).await;
    let store = store_attachment(&pool, run, file).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let app = with_root(Some(store.0.clone())).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/processes/internal/runs/{run}/files/{file}",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let get = |actor| client.get(&url).bearer_auth(token(actor, &key)).send();
    let patch = |actor, name: &str| {
        client
            .patch(&url)
            .bearer_auth(token(actor, &key))
            .json(&json!({"name":name}))
            .send()
    };

    assert_eq!(get(&guest).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        patch(&owner, "denied.txt").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='PROCESS_LAUNCH'",
    )
    .bind(guest.1)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
        VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(share)
    .bind(guest.0)
    .execute(&pool)
    .await
    .unwrap();
    // The parent grant alone cannot serve bytes without the matching file projection.
    sqlx::query("DELETE FROM file_user_access WHERE file_id=$1 AND user_id=$2")
        .bind(file).bind(guest.0).execute(&pool).await.unwrap();
    assert_eq!(get(&guest).await.unwrap().status(), StatusCode::NOT_FOUND);
    sqlx::query("SELECT refresh_file_access(ARRAY[$1::uuid])")
        .bind(file).execute(&pool).await.unwrap();
    let response = get(&guest).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), CONTENT);
    assert_eq!(
        patch(&guest, "readonly.txt").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .patch(format!("{url}?agent_id={agent}"))
            .bearer_auth(token(&guest, &key))
            .json(&json!({"name":"foreign.txt"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&guest, "../invalid").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = patch(&guest, "  Cafe\u{301}.txt  ").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.json::<Value>().await.unwrap(), Value::Null);
    let response = get(&owner).await.unwrap();
    assert!(
        response.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("Caf%C3%A9.txt")
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), CONTENT);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(&guest).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        patch(&guest, "revoked.txt").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    sqlx::query("UPDATE public.process_run_files SET uri=$1 WHERE run_id=$2")
        .bind(format!("file://{file}"))
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get(&owner).await.unwrap().status(), StatusCode::NOT_FOUND);
    server.abort();
}
