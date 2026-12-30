use super::*;

#[tokio::test]
async fn subprocess_preserves_output_and_reaps_on_cancellation() {
    let token = CancellationToken::new();
    let data = b"%PDF-1.4\nsynthetic input";
    let mut input = snapshot(data).unwrap();
    assert_eq!(
        execute(&mut input, "/usr/bin/cat", &[], &token)
            .await
            .unwrap(),
        data,
    );
    let cancel = async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        token.cancel();
    };
    let child = execute(&mut input, "/usr/bin/sleep", &["20"], &token);
    // A cancelled reader must reap the child without waiting for a
    // natural exit. Only the test has a wall-clock deadline.
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(child, cancel)
    })
    .await
    .expect("cancellation did not reap the child");
    assert_eq!(result, Err(Error::Cancelled));
}
