use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a bound synthetic file store"]
async fn postgres_document_delete_revokes_only_inherited_access_and_retires_owned_resources()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (editor, other) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (reader, viewer) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (_, global) = user(&mut tx, &["DOCUMENT_EDIT", "AGENT_MANAGE_ALL"]).await;
    let managed = agent(&mut tx, owner, "Synthetic writer", false).await;
    let (agent_doc, _) = document(&mut tx, None, Some(managed), "text", &[]).await;
    let (protected, _) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (administrative, _) = document(&mut tx, Some(editor), None, "text", &[]).await;
    sqlx::query("UPDATE documents SET deletion_protected=true WHERE id=$1")
        .bind(protected)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/documents", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::document::routes().with_state(state))
            .await
            .unwrap()
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let remove = |id: Uuid, jwt: &str| {
        client
            .delete(format!("{base}/{id}"))
            .bearer_auth(jwt)
            .send()
    };
    assert_eq!(
        remove(protected, &global).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .delete(format!("{base}/{administrative}?actor_agent_id=bad"))
            .bearer_auth(&global)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        client
            .delete(format!("{base}/{administrative}?actor_agent_id={managed}"))
            .bearer_auth(&global)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        remove(administrative, &global).await?.status(),
        StatusCode::OK
    );
    assert_eq!(
        remove(agent_doc, &token).await?.status(),
        StatusCode::FORBIDDEN
    );
    let selected = |jwt: &str| {
        client
            .delete(format!("{base}/{agent_doc}?actor_agent_id={managed}"))
            .bearer_auth(jwt)
            .send()
    };
    assert_eq!(selected(&other).await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(selected(&token).await?.status(), StatusCode::OK);

    for kind in ["text", "data"] {
        let mut tx = pool.begin().await?;
        let (parent, share) = document(&mut tx, Some(owner), None, kind, &["garden"]).await;
        let (child, child_share) = document(&mut tx, Some(owner), None, "text", &[]).await;
        sqlx::query(
            "INSERT INTO document_nesting(id,user_id,parent_document_id,document_id)
            VALUES(gen_random_uuid(),$1,$2,$3)",
        )
        .bind(owner)
        .bind(parent)
        .bind(child)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO document_sharing_intents(share_id,grants) VALUES($1,$2),($3,$4)")
            .bind(share)
            .bind(json!([{"kind":"user","id":editor,"can_write":true}]))
            .bind(child_share)
            .bind(json!([{"kind":"user","id":reader,"can_write":false}]))
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write)
            VALUES(gen_random_uuid(),$1,$2,true),(gen_random_uuid(),$3,$2,true),(gen_random_uuid(),$3,$4,false)")
            .bind(share).bind(editor).bind(child_share).bind(reader).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,
           content,content_hash,content_type,media_type,title)
           SELECT gen_random_uuid(),id,revision,provider_code,resource_id,content,content_hash,
              content_type,media_type,title FROM documents WHERE id=$1",
        )
        .bind(parent)
        .execute(&mut *tx)
        .await?;
        let memory = Uuid::new_v4();
        let file = Uuid::new_v4();
        if kind == "data" {
            let resource = format!("data://{parent}/attachments/{file}");
            sqlx::query("INSERT INTO memory_items(id,owner_agent_id,resource_id,content_hash,content,primary_url,node_kind)
                VALUES($1,$2,gen_random_uuid()::text,$3,'Synthetic',$4,'memory')")
                .bind(memory).bind(managed).bind(hex::encode(Sha256::digest("Synthetic"))).bind(&resource).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2)",
            )
            .bind(memory)
            .bind(resource)
            .execute(&mut *tx)
            .await?;
        } else {
            file_fixture(&mut tx, parent, file).await?;
        }
        tx.commit().await?;
        assert_eq!(
            remove(parent, &viewer).await?.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            remove(parent, &other).await?.status(),
            if kind == "data" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::FORBIDDEN
            }
        );
        let (one, two) = tokio::join!(remove(parent, &token), remove(parent, &token));
        let (mut one, mut two) = (one?, two?);
        if two.status() == StatusCode::OK {
            std::mem::swap(&mut one, &mut two);
        }
        let status = one.status();
        let result = one.text().await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {result}");
        assert_eq!(
            serde_json::from_str::<Value>(&result)?,
            json!({"document_id":parent,"resources_deleted":0})
        );
        assert_eq!(two.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            sqlx::query_scalar::<_, i32>("SELECT user_id FROM share_grants WHERE share_id=$1")
                .bind(child_share)
                .fetch_all(&pool)
                .await?,
            vec![reader]
        );
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NULL FROM documents WHERE id=$1")
                .bind(child)
                .fetch_one(&pool)
                .await?
        );
        let (body, history): (String, bool) = sqlx::query_as(
            "SELECT content,EXISTS(SELECT FROM document_revisions WHERE document_id=$1)
             FROM documents WHERE id=$1 AND deleted_at IS NOT NULL AND deleted_by=$2",
        )
        .bind(parent)
        .bind(owner)
        .fetch_one(&pool)
        .await?;
        if kind == "data" {
            assert_eq!(body, "{}");
            assert!(history);
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT deleted_at IS NOT NULL AND content='' FROM memory_items WHERE id=$1"
                )
                .bind(memory)
                .fetch_one(&pool)
                .await?
            );
        } else {
            assert!(body.is_empty());
            assert!(!history);
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM document_automation_jobs WHERE kind='resource_cleanup' AND payload->>'pointer'=$1")
                .bind(parent.to_string()).fetch_one(&pool).await?,1);
            assert!(sqlx::query_scalar::<_,bool>("SELECT NOT a.active AND f.deleted_at IS NOT NULL AND NOT EXISTS(SELECT FROM file_aliases WHERE file_id=f.id)
                FROM document_attachments a JOIN files f ON f.id=a.id WHERE a.id=$1").bind(file).fetch_one(&pool).await?);
        }
    }
    server.abort();
    Ok(())
}

async fn file_fixture(
    tx: &mut Transaction<'_, Postgres>,
    document: Uuid,
    file: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let root = storage::configured_file_root().expect("Synthetic file store");
    std::fs::create_dir_all(&root)?;
    sqlx::query("INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING").execute(&mut **tx).await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM file_stores WHERE code='disk'")
        .fetch_one(&mut **tx)
        .await?;
    let marker = root.join(".store-uuid");
    if !marker.exists() {
        std::fs::write(&marker, store.to_string())?;
    }
    assert_eq!(std::fs::read_to_string(marker)?.trim(), store.to_string());
    sqlx::query(
        "INSERT INTO files(id,name,media_type,size_bytes,sha256,backend,storage_key)
        VALUES($1,'Synthetic.txt','text/plain',0,$2,'disk',$3)",
    )
    .bind(file)
    .bind(hex::encode(Sha256::digest(b"")))
    .bind(storage::file_key(file))
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO document_attachments(id,document_id) VALUES($1,$2)")
        .bind(file)
        .bind(document)
        .execute(&mut **tx)
        .await?;
    for uri in [
        format!("document://{document}/attachments/{file}"),
        format!("document://{document}/content-revisions/1"),
    ] {
        sqlx::query("INSERT INTO file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
            .bind(file)
            .bind(uri)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
