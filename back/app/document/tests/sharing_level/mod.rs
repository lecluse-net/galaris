use std::time::Duration;

use sqlx::{PgPool, postgres::PgListener};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_sharing_http_rechecks_access_and_invalidates_after_commit() {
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
    let (owner, token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (reader, editor) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (_, admin) = user(&mut tx, &["DOCUMENT_ADMIN"]).await;
    let (id, share) = document(&mut tx, Some(owner), None, "data", &[]).await;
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
    let get = || {
        client
            .get(format!("{base}/{id}/sharing"))
            .bearer_auth(&editor)
            .send()
    };
    let grant = |document: Uuid, caller: &str| {
        client
            .put(format!("{base}/{document}/sharing"))
            .bearer_auth(caller)
            .json(&json!({"expected_lock_version":1,"kind":"user","id":reader,"can_write":true}))
            .send()
    };
    let revoke = |caller: &str, version: i32| {
        client
            .put(format!("{base}/{id}/sharing-level"))
            .bearer_auth(caller)
            .json(&json!({"expected_lock_version":version,"level":"private","grants":[]}))
            .send()
    };
    assert_eq!(
        grant(Uuid::new_v4(), &token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        grant(id, &admin).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        grant(id, &editor).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);

    let mut listener = PgListener::connect_with(&pool).await.unwrap();
    listener.listen(websocket::CHANNEL).await.unwrap();
    let sharing = crate::app::document::events::SHARING_CHANGED;
    listener.listen(sharing).await.unwrap();
    let granted = grant(id, &token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(granted["lock_version"], 2);
    assert_eq!(granted["grants"][0]["id"], reader);
    let reopened = get()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reopened["can_manage"], false);
    assert_eq!(reopened["grants"][0]["can_write"], true);
    assert_eq!(
        revoke(&editor, 2).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        revoke(&token, 1).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let revoked = revoke(&token, 2)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(revoked["lock_version"], 3);
    assert_eq!(revoked["grants"], json!([]));
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let effects: (bool, i64, i32) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM public.share_effective_access WHERE share_id=$1 AND user_id=$2),
            (SELECT count(*) FROM public.memory_automation_jobs
                WHERE kind='document_projection' AND payload->>'identity'=$3::uuid::text),
            revision FROM public.documents WHERE id=$3",
    )
    .bind(share)
    .bind(reader)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(effects, (false, 2, 1));

    // A denied or stale write must not advertise a new revision. Permit unrelated
    // events from concurrent tests, including anonymous invalidations.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut versions = Vec::new();
        let mut changes = 0;
        let mut invalidated = false;
        while versions.len() < 2 || !invalidated {
            let notice = listener.recv().await.unwrap();
            if notice.channel() == sharing {
                let ids: Vec<Uuid> = serde_json::from_str(notice.payload()).unwrap();
                changes += usize::from(ids.contains(&id));
                continue;
            }
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "document.invalidate" {
                assert_eq!(event["data"], json!({}));
                invalidated = true;
            }
            if event["name"] == "document.update" && event["data"]["id"] == json!(id) {
                versions.push(event["data"]["lock_version"].as_i64().unwrap());
            }
        }
        assert_eq!(versions, [2, 3]);
        assert_eq!(changes, 2);
    })
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let managed = agent(&mut tx, owner, "Synthetic managed reader", false).await;
    let foreign = agent(&mut tx, reader, "Synthetic foreign reader", false).await;
    tx.commit().await.unwrap();
    managed_access(
        &client,
        &format!("{base}/{id}"),
        &token,
        &editor,
        managed,
        foreign,
    )
    .await;
    server.abort();
}

async fn managed_access(
    client: &reqwest::Client,
    url: &str,
    owner: &str,
    outsider: &str,
    managed: i32,
    foreign: i32,
) {
    let access = |caller: &str, level: i32, version: i32, revision: i32| {
        client.patch(format!("{url}/global-access")).bearer_auth(caller)
            .json(&json!({"global_access":level,"expected_lock_version":version,"expected_revision":revision}))
            .send()
    };
    let put = |agent: i32, version: i32| {
        client
            .put(format!("{url}/collaborators/{agent}"))
            .bearer_auth(owner)
            .json(&json!({"can_write":true,"expected_lock_version":version}))
            .send()
    };
    let remove = |version: i32| {
        client
            .delete(format!(
                "{url}/collaborators/{managed}?expected_lock_version={version}"
            ))
            .bearer_auth(owner)
            .send()
    };
    let read = |agent: i32, caller: &str| {
        client
            .get(format!("{url}?agent_id={agent}"))
            .bearer_auth(caller)
            .send()
    };
    assert_eq!(
        access(owner, 1, 3, 2).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        access(owner, 1, 3, 1).await.unwrap().status(),
        StatusCode::OK
    );
    let public = read(foreign, outsider)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(public["item"]["access"]["can_write"], false);
    assert_eq!(
        access(outsider, 2, 4, 1).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(foreign, 4).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(put(managed, 4).await.unwrap().status(), StatusCode::OK);
    assert_eq!(remove(4).await.unwrap().status(), StatusCode::CONFLICT);
    // Removing the global grant must leave the agent's direct access intact.
    let private = access(owner, 0, 5, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(private["global_access"], 0);
    assert_eq!(
        private["grants"],
        json!([{"agent_id":managed,"can_write":true}])
    );
    assert_eq!(
        read(foreign, outsider).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let detail = read(managed, owner)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(detail["item"]["access"]["can_write"], true);
    for version in [6, 7] {
        let removed = remove(version)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(removed["lock_version"], 7);
        assert_eq!(removed["revision"], 1);
        assert_eq!(removed["grants"], json!([]));
        assert_eq!(
            read(managed, owner).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
}
