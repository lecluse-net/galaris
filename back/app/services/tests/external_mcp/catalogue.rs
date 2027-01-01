use super::*;

#[tokio::test]
async fn service_signal_invalidates_only_matching_discoveries() {
    let database = || sqlx::PgPool::connect_lazy("postgres://unused:unused@localhost/unused").unwrap();
    let pool = database();
    let other = database();
    for (db, service, connection) in [(&pool, 1, 10), (&pool, 1, 11), (&pool, 2, 12), (&other, 1, 10)] {
        let task = tokio::spawn(async {});
        PENDING.lock().unwrap().push(Pending {
            service,
            pool: Arc::downgrade(&db.connect_options()),
            agent: 1,
            connection,
            stamp: [0; 32],
            output: Arc::new(OnceLock::from(Some(([0; 32], Vec::new())))),
            task: task.abort_handle(),
        });
    }
    let ids = |db: &sqlx::PgPool| {
        let key = Arc::downgrade(&db.connect_options());
        PENDING.lock().unwrap().iter().filter(|p| p.pool.ptr_eq(&key))
            .map(|p| p.connection).collect::<Vec<_>>()
    };
    invalidate_connection(&pool, 10);
    assert_eq!(ids(&pool), [11, 12]);
    invalidate_service(&ToolsChanged { pool: pool.clone(), service: 1 });
    assert_eq!(ids(&pool), [12]);
    assert_eq!(ids(&other), [10]);
    invalidate_connection(&other, 10);
    invalidate_connection(&pool, 12);
}
