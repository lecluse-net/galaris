use super::*;
use crate::app::document::agent_library::tests::{document as fixture, user};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable thumbnail root"]
async fn postgres_document_thumbnail_rechecks_revision_and_access_before_publication() {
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
    assert!(
        std::env::var_os("GALARIS_THUMBNAIL_ROOT")
            .is_some_and(|root| PathBuf::from(root).is_absolute())
    );
    let mut tx = pool.begin().await.unwrap();
    let (owner, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (reader, token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (id, share) = fixture(&mut tx, Some(owner), None, "text", &[]).await;
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(reader).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let headers = HeaderMap::new();
    let actor = Actor::authenticate(&state, &headers, &token).await.unwrap();
    let request = Reader {
        state,
        actor,
        headers,
        document: id,
        agent: None,
    };
    let (tx, row) = request.lookup(true, false).await.unwrap();
    tx.commit().await.unwrap();
    let snapshot = Snapshot {
        revision: row.revision,
        lock_version: row.lock_version,
        html: "<p>First print</p>".into(),
    };
    let key = dream::document_thumbnail_id(id, &row.content_hash, &snapshot.html);
    let version = async || {
        sqlx::query_scalar::<_,serde_json::Value>(
        "SELECT jsonb_build_array(revision,lock_version,updated_at,updated_by,content_hash) FROM documents WHERE id=$1")
        .bind(id).fetch_one(&pool).await.unwrap()
    };
    let before = version().await;
    let mut data = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(8, 12)
        .write_to(&mut data, image::ImageFormat::WebP)
        .unwrap();
    let data = data.into_inner();
    let old = path(id, Uuid::new_v4());
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"obsolete derivative").unwrap();
    assert_eq!(
        request
            .publish(&snapshot, &row.content_hash, key, data.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(before, version().await);
    assert!(!old.exists());
    assert_eq!(cached(id, key).await.unwrap(), data);
    // A concurrent save wins over the second render, even if source bytes
    // are unchanged (for example after a metadata edit).
    let second = Snapshot {
        html: "<p>Second print</p>".into(),
        ..snapshot
    };
    let late = dream::document_thumbnail_id(id, &row.content_hash, &second.html);
    assert_ne!(key, late);
    sqlx::query("UPDATE documents SET lock_version=lock_version+1 WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request
            .publish(&second, &row.content_hash, late, data.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(cached(id, late).await.is_none());
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    let revoked = Snapshot {
        lock_version: second.lock_version + 1,
        ..second
    };
    let failure = request
        .publish(&revoked, &row.content_hash, late, data)
        .await
        .err()
        .unwrap();
    assert_eq!(failure.status(), StatusCode::FORBIDDEN);
    assert!(cached(id, late).await.is_none());
    let published: Uuid = sqlx::query_scalar("SELECT thumbnail_id FROM documents WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(published, key);
    cleanup(id, None).await;
    assert!(cached(id, key).await.is_none());
}
