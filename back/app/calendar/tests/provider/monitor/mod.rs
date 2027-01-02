use super::*;
use axum::body::{Body, to_bytes};

#[tokio::test]
async fn uploads_keep_their_bytes_and_abort_when_the_observer_loses_authority() {
    let input = vec![42u8; 170_000];
    let transmit = || async {
        let body = Body::new(upload(&input));
        tokio::spawn(to_bytes(body, input.len())).await.unwrap()
    };
    let mut completed = 0;
    let bytes = observe(transmit(), async |event| {
        let Event::Transmitting(sent, total) = event else {
            panic!("unexpected phase")
        };
        assert_eq!(total, input.len());
        assert!(sent > completed && sent < total);
        completed = sent;
        Ok::<_, ()>(())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(bytes.as_ref(), input.as_slice());
    assert_ne!(completed, 0);
    let aborted = observe(transmit(), async |_| Err("stale")).await;
    assert!(matches!(aborted, Err("stale")));
}
