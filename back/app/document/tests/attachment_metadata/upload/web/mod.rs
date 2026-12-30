use super::*;
use axum::http::Response as Http;
#[tokio::test]
async fn document_web_reads_recheck_redirects_and_enforce_body_limits() {
    let url = link_url("https://images.example.invalid/gallery").unwrap();
    let mut calls = 0;
    let redirected = read(url.clone(), None, async |_: Url| {
        calls += 1;
        Ok(Http::builder()
            .status(302)
            .header("Location", "https://127.0.0.1/image")
            .body(Vec::<u8>::new())
            .unwrap()
            .into())
    })
    .await;
    assert!(redirected.is_err());
    assert_eq!(calls, 1);
    async fn response(url: Url) -> Result<Response, ApiError> {
        let mut http = Http::builder();
        if url.path() == "/gallery" {
            http = http.status(302).header("Location", "/image");
        }
        Ok(http
            .header("Content-Type", "IMAGE/PNG; charset=utf-8")
            .body(vec![1u8, 2, 3, 4])
            .unwrap()
            .into())
    }
    assert!(read(url.clone(), Some(3), response).await.is_err());
    let (target, mime, body) = read(url.clone(), None, response).await.unwrap();
    assert_eq!(target.path(), "/image");
    assert_eq!(mime, "image/png");
    assert_eq!(body, vec![1, 2, 3, 4]);
    let mut hops = 0;
    let result = read(url, None, async |_: Url| {
        hops += 1;
        Ok(Http::builder()
            .status(302)
            .header("Location", format!("/step/{}", hops.min(8)))
            .body(Vec::<u8>::new())
            .unwrap()
            .into())
    })
    .await;
    assert!(result.is_err());
    assert_eq!(hops, 9);
}
