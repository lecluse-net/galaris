use axum::{Router, middleware, routing::get};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::*;

#[test]
fn endpoint_capacity_expires_without_evicting_active_counters() {
    let limiter = RateLimit::new(1);
    let first = "192.0.2.1".parse().unwrap();
    let second = "192.0.2.2".parse().unwrap();
    let third = "192.0.2.3".parse().unwrap();
    let now = Instant::now();

    assert_eq!(limiter.admit("/one", first, now).unwrap(), None);
    assert_eq!(limiter.admit("/one", second, now).unwrap(), None);
    for i in 0u32..=16_384 {
        let ip = IpAddr::V4(std::net::Ipv4Addr::from(i));
        assert_eq!(limiter.admit("/one", ip, now).unwrap(), None);
    }
    assert_eq!(limiter.admit("/one", third, now).unwrap(), None);
    assert_eq!(
        limiter.admit("/one", first, now + Duration::from_secs(5)).unwrap(),
        Some((1, 55)),
    );
    assert_eq!(limiter.admit("/two", third, now).unwrap(), None);
    assert_eq!(limiter.admit("/one", third, now + WINDOW).unwrap(), None);

    assert_eq!(limiter.0.lock().unwrap().endpoints["/one"].clients.len(), 1);
    limiter.set_policy(3).unwrap();
    assert_eq!(limiter.admit("/one", third, now + WINDOW).unwrap(), None);
    assert_eq!(limiter.admit("/one", third, now + WINDOW).unwrap(), None);
    assert_eq!(limiter.0.lock().unwrap().endpoints["/one"].clients.len(), 1);
    limiter.set_policy(3).unwrap();
    assert_eq!(limiter.admit("/one", third, now + WINDOW).unwrap(), None);
    assert_eq!(limiter.admit("/one", third, now + WINDOW).unwrap(), Some((3, 60)));
}

#[test]
fn allowed_host_suffix_has_a_domain_boundary() {
    assert!(host_matches("*.example.test", "rust.example.test"));
    assert!(!host_matches("*.example.test", "example.test"));
    assert!(!host_matches("*.example.test", "rust.example.test.invalid"));
    assert!(!host_matches("*.example.test", "badexample.test"));
    assert_eq!(url_host("https://ExAmple.test:8443/path"), Some("example.test".to_owned()));
}

#[test]
fn forwarding_requires_a_single_valid_address() {
    let peer = "192.0.2.1".parse().unwrap();
    let mut headers = HeaderMap::new();
    assert_eq!(client_ip(&headers, peer), peer);

    headers.insert(FORWARDED_FOR, HeaderValue::from_static("192.0.2.2, 192.0.2.3"));
    assert_eq!(client_ip(&headers, peer), peer);
    headers.insert(FORWARDED_FOR, HeaderValue::from_static("::ffff:192.0.2.2"));
    assert_eq!(client_ip(&headers, peer), "192.0.2.2".parse::<IpAddr>().unwrap());
    headers.append(FORWARDED_FOR, HeaderValue::from_static("192.0.2.3"));
    assert_eq!(client_ip(&headers, peer), peer);
}

#[tokio::test]
async fn middleware_counts_unauthorized_requests_by_route_and_client() {
    let app = Router::new()
        .route("/one/{id}", get(|| async { StatusCode::UNAUTHORIZED }))
        .route("/two", get(|| async { StatusCode::UNAUTHORIZED }))
        .route("/api/health/live", get(|| async { StatusCode::OK }))
        .route_layer(middleware::from_fn_with_state(
            RateLimit::new(1),
            RateLimit::enforce,
        ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });

    assert!(request(address, "/one/a?fresh=true", Some("192.0.2.1")).await.starts_with("HTTP/1.1 401 "));
    let throttled = request(address, "/one/b", Some("192.0.2.1")).await;
    assert!(throttled.starts_with("HTTP/1.1 429 "));
    assert!(throttled.contains("retry-after:"));
    assert!(request(address, "/one/a", Some("192.0.2.2")).await.starts_with("HTTP/1.1 401 "));
    assert!(request(address, "/two", Some("192.0.2.1")).await.starts_with("HTTP/1.1 401 "));
    for _ in 0..2 {
        assert!(request(address, "/api/health/live", None).await.starts_with("HTTP/1.1 200 "));
    }
    assert!(request(address, "/api/health/live", Some("192.0.2.1")).await.starts_with("HTTP/1.1 200 "));
    assert!(request(address, "/api/health/live", Some("192.0.2.1")).await.starts_with("HTTP/1.1 429 "));
    server.abort();
}

async fn request(address: SocketAddr, path: &str, forwarded: Option<&str>) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let forwarded = forwarded.map_or_else(String::new, |ip| format!("X-Forwarded-For: {ip}\r\n"));
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{forwarded}Connection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}
