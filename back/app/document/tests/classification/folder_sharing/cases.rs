#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_folder_sharing_http_invalidates_and_revokes_inherited_access() {
    use crate::app::document::agent_library::tests::{document, user};
    use serde_json::Value;
    use sqlx::{PgPool, postgres::PgListener};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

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
    let mut tx = pool.begin().await.unwrap();
    let (owner, token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (reader, recipient) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (child, share) = document(&mut tx, Some(owner), None, "data", &[]).await;
    let tag = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
         ), folder AS (
            INSERT INTO public.document_tags(id,share_id,share_kind,user_id,name)
            SELECT $1,id,'document',$2,'Synthetic folder' FROM config RETURNING id
         )
         INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
         SELECT gen_random_uuid(),id,$3 FROM folder",
    )
    .bind(tag)
    .bind(owner)
    .bind(child)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/documents", listener.local_addr().unwrap());
    let app = crate::app::document::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let put = |caller: &str, version: i32, grants: Value| {
        client
            .put(format!("{base}/tags/{tag}/sharing"))
            .bearer_auth(caller)
            .json(&json!({"expected_lock_version":version,"level":"private","grants":grants}))
            .send()
    };
    let get = || {
        client
            .get(format!("{base}/{child}/sharing"))
            .bearer_auth(&recipient)
            .send()
    };
    let mut notices = PgListener::connect_with(&pool).await.unwrap();
    use crate::app::document::events::{FOLDER_SHARING_CHANGED, SHARING_CHANGED};
    notices.listen(websocket::CHANNEL).await.unwrap();
    notices.listen(FOLDER_SHARING_CHANGED).await.unwrap();
    notices.listen(SHARING_CHANGED).await.unwrap();
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = put(
        &token,
        1,
        json!([{"kind":"user","id":reader,"can_write":true}]),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert_eq!(response["lock_version"], 2);
    assert_eq!(get().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        put(&recipient, 2, json!([])).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put(&token, 1, json!([])).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        put(&token, 2, json!([])).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let persisted: (bool, i32) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM public.share_effective_access WHERE share_id=$1 AND user_id=$2),
         revision FROM public.documents WHERE id=$3",
    )
    .bind(share)
    .bind(reader)
    .bind(child)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(persisted, (false, 1));
    // Invalidation notices must not disclose folder content.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut count = 0;
        let mut folders = 0;
        let mut children = 0;
        while count < 2 {
            let notice = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if notice.channel() == FOLDER_SHARING_CHANGED {
                folders += usize::from(event == json!([tag]));
                continue;
            }
            if notice.channel() == SHARING_CHANGED {
                children += usize::from(event == json!([child]));
                continue;
            }
            if event["name"] == "document.invalidate" {
                assert_eq!(
                    event,
                    json!({"name":"document.invalidate","room":null,"data":{}})
                );
                count += 1;
            }
        }
        assert_eq!((folders, children), (2, 2));
    })
    .await
    .unwrap();
    server.abort();
}
