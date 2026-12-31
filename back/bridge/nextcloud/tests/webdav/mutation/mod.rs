use super::*;
use axum::{Router, http::HeaderMap};
#[tokio::test]
async fn rename_requires_a_strong_version_and_refuses_to_replace_a_sibling() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let expected = format!("{origin}/remote.php/dav/files/demo/Reports/June%20Notes.txt");
    let router = Router::new().fallback(move |method: Method, headers: HeaderMap| async move {
        assert_eq!(method.as_str(), "MOVE");
        assert_eq!(headers["if-match"], "\"v1\"");
        assert_eq!(headers["destination"].to_str().unwrap(), expected);
        assert_eq!(headers["overwrite"], "F");
        StatusCode::PRECONDITION_FAILED
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = WebDav::new(&origin, "demo".into(), "synthetic".into()).unwrap();
    let mut item = Entry {
        path: "Reports/sample.txt".into(),
        directory: false,
        size: 4,
        mime: "text/plain".into(),
        modified: None,
        etag: Some("\"v1\"".into()),
    };
    assert_eq!(
        client.mutate(&item.path, item.directory, item.etag.as_deref(), Some("June Notes.txt")).await,
        Err(StatusCode::CONFLICT)
    );
    assert_eq!(
        client.mutate(&item.path, item.directory, item.etag.as_deref(), Some("../away")).await,
        Err(StatusCode::UNPROCESSABLE_ENTITY)
    );
    item.etag = Some("W/\"weak\"".into());
    assert_eq!(client.mutate(&item.path, item.directory, item.etag.as_deref(), None).await, Err(StatusCode::CONFLICT));
    server.abort();
}
