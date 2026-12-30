use super::*;
use futures_util::stream;

#[tokio::test]
async fn chunked_inputs_above_the_old_extractor_limit_arrive_in_full() {
    let data = stream::iter((0..3).map(|i| Ok::<_, std::io::Error>(vec![i; 1 << 20])));
    let body = Body::new(Metered {
        body: Body::from_stream(data),
        exhausted: Arc::default(),
    });
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    assert_eq!(bytes.len(), 3 << 20);
    assert_eq!(bytes[2 << 20], 2);
}
