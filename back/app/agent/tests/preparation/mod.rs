use super::{Page, titles};

pub(crate) async fn check_title_cache(title: i32) -> Result<(), Box<dyn std::error::Error>> {
    // Count physical catalogue reads independently of HTTP authentication.
    // The test pool is the only observer in this disposable process.
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let meter = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(&meter, true);
    for result in futures_util::future::join_all((0..32).map(|_| titles::get(&meter, title))).await {
        assert_eq!(result?.unwrap().label, "Synthetic title");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let warm = titles::page(&meter, Page { skip: 0, limit: 500 }).await?;
    assert!(warm.iter().any(|row| row.id == title));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    crate::core::store::invalidate(&meter, &["titles"]);
    assert!(titles::get(&meter, title).await?.is_some());
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    connected(&meter, false);
    meter.close().await;
    Ok(())
}
