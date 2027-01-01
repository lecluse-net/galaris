use std::time::Duration;

use sqlx::{PgPool, postgres::PgListener};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};

async fn observe_update(notices: &mut PgListener, id: Uuid, version: i64, invalidate: bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut updated = false;
        loop {
            let notice = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "document.update" && event["data"]["id"] == id.to_string() {
                assert_eq!(event["data"]["lock_version"], version);
                updated = true;
                if !invalidate {
                    break;
                }
            }
            if updated && event["name"] == "document.invalidate" {
                assert_eq!(event["data"], json!({}));
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_owner_folder_and_batch_keep_live_rights() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let mut tx = pool.begin().await.unwrap();
    let (writer, token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (outsider, foreign) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let managed = agent(&mut tx, writer, "Synthetic receiver", false).await;
    let (id, share) = document(&mut tx, Some(writer), None, "text", &[]).await;
    let (data, _) = document(&mut tx, Some(writer), None, "data", &[]).await;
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
    let patch = |part: &str, bearer: &str, body: Value| {
        client
            .patch(format!("{base}/{id}/{part}"))
            .bearer_auth(bearer)
            .json(&body)
            .send()
    };
    let folder =
        json!({"expected_revision":1,"expected_lock_version":1,"folder":" / Alpha / Beta "});
    assert_eq!(
        patch("folder", &foreign, folder.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let moved = patch("folder", &token, folder)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(moved["metadata"]["document_path"], "Alpha/Beta");
    assert_eq!(moved["lock_version"], 2);
    // A stale request cannot use the version check to bypass recipient restrictions.
    let denied =
        json!({"expected_revision":1,"expected_lock_version":1,"kind":"user","id":outsider});
    assert_eq!(
        patch("owner", &token, denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let mut notices = PgListener::connect_with(&pool).await.unwrap();
    notices.listen(websocket::CHANNEL).await.unwrap();
    let transfer =
        json!({"expected_revision":1,"expected_lock_version":2,"kind":"agent","id":managed});
    let changed = patch("owner", &token, transfer)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(changed["owner_agent_id"], managed);
    assert_eq!(changed["revision"], 1);
    assert_eq!(changed["access"]["can_write"], true);
    assert_eq!(changed["metadata"]["document_path"], "Alpha/Beta");
    let version = changed["lock_version"].as_i64().unwrap();
    let preserved: bool = sqlx::query_scalar(
        "SELECT can_write FROM public.share_grants WHERE share_id=$1 AND user_id=$2",
    )
    .bind(share)
    .bind(writer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(preserved);
    observe_update(&mut notices, id, version, true).await;

    use crate::app::document::events::{OWNER_CHANGED, UPDATED};
    let mut changes = PgListener::connect_with(&pool).await.unwrap();
    changes.listen(OWNER_CHANGED).await.unwrap();
    changes.listen(UPDATED).await.unwrap();
    let batch = |stamp: i64| {
        client.post(format!("{base}/library/owners")).bearer_auth(&token)
        .json(&json!({"documents":[
            {"document_id":data,"kind":"agent","id":managed,"expected_revision":1,"expected_lock_version":1},
            {"document_id":id,"kind":"user","id":writer,"expected_revision":1,"expected_lock_version":stamp,
             "keywords":[" Synthetic ","synthetic"]}
        ]})).send()
    };
    assert_eq!(
        batch(version - 1).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        batch(version).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    for name in [OWNER_CHANGED, UPDATED] {
        let signal = tokio::time::timeout(Duration::from_secs(3), changes.recv()).await.unwrap().unwrap();
        assert_eq!(signal.channel(), name);
        let ids: Vec<Uuid> = serde_json::from_str(signal.payload()).unwrap();
        assert!(ids.len() == 2 && ids.contains(&data) && ids.contains(&id));
    }
    let result: (i32, i32, i32, i32, Value) = sqlx::query_as(
        "SELECT d.owner_user_id,d.revision,b.owner_agent_id,b.revision,d.keywords
         FROM public.documents d CROSS JOIN public.documents b WHERE d.id=$1 AND b.id=$2",
    )
    .bind(id)
    .bind(data)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(result, (writer, 1, managed, 1, json!(["Synthetic"])));

    // Saving normalized keywords refreshes metadata observers without
    // advancing the lock when the owner and stored keywords stay unchanged.
    let before: i32 = sqlx::query_scalar("SELECT lock_version FROM public.documents WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let same = json!({"expected_revision":1,"expected_lock_version":before,"kind":"user",
                      "id":writer,"keywords":[" Synthetic ","SYNTHETIC"]});
    let refreshed = patch("owner", &token, same)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(refreshed["lock_version"], before);
    observe_update(&mut notices, id, i64::from(before), false).await;
    server.abort();
}
