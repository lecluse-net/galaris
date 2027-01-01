use super::*;
use sqlx::postgres::PgListener;
use std::sync::Mutex;

#[tokio::test]
async fn document_changes_route_only_valid_resource_references() {
    let pool = PgPool::connect_lazy("postgres://localhost/rust_test").unwrap();
    let id = Uuid::new_v4();
    for name in [CREATED, UPDATED, DELETED] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let received = seen.clone();
        let listener = CHANGES.on(name, move |change| {
            if change.id == id {
                received.lock().unwrap().push(change.id);
            }
        });
        observe(&pool, None);
        observe(&pool, Some(("other.update", &serde_json::json!({"id":id}))));
        observe(&pool, Some((name, &Value::Null)));
        observe(&pool, Some((name, &serde_json::json!({"id":id}))));
        for kind in [CREATED, DELETED] {
            let legacy = serde_json::json!({"id":id, (LIFECYCLE):kind});
            observe(&pool, Some((UPDATED, &legacy)));
        }
        CHANGES.off(listener);
        let expected = if name == UPDATED { vec![id] } else { vec![id, id] };
        assert_eq!(*seen.lock().unwrap(), expected);
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_document_events_deliver_complete_batches_only_after_commit() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    let mut listener = PgListener::connect_with(&pool).await.unwrap();
    for channel in channels(&pool) {
        let websocket::Wakeup::Channel(name, receive) = channel else { unreachable!() };
        listener.listen(name).await.unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let received = seen.clone();
        let subscription = CHANGES.on(name, move |change| {
            received.lock().unwrap().push(change.id);
        });
        let mut tx = pool.begin().await.unwrap();
        publish(&mut tx, name, &[Uuid::new_v4()]).await.unwrap();
        tx.rollback().await.unwrap();
        let ids: Vec<_> = (0..500).map(|_| Uuid::new_v4()).collect();
        let mut tx = pool.begin().await.unwrap();
        publish(&mut tx, name, &ids).await.unwrap();
        tx.commit().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while seen.lock().unwrap().len() < ids.len() {
                let event = listener.recv().await.unwrap();
                assert_eq!(event.channel(), name);
                receive(Some(event.payload()));
            }
        }).await.unwrap();
        CHANGES.off(subscription);
        assert_eq!(*seen.lock().unwrap(), ids);
        listener.unlisten(name).await.unwrap();
    }
}
