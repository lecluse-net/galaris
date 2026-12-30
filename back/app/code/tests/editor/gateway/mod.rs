use super::*;
use tokio_util::sync::CancellationToken;

fn state() -> AppState {
    AppState {
        pool: sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap(),
        encryption: None,
        shutdown: CancellationToken::new(),
        secure_cookies: true,
    }
}

#[tokio::test]
async fn editor_rejects_missing_or_ambiguous_scoped_cookies() {
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, "unrelated=secret".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_err());
    headers.append(header::COOKIE, "galaris_code=first".parse().unwrap());
    let gate = Gate::new(state(), Uuid::nil(), &headers).unwrap();
    assert_eq!(gate.cookie, digest("first"));
    headers.append(header::COOKIE, "galaris_code=first".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_ok());
    headers.append(header::COOKIE, "galaris_code=second".parse().unwrap());
    assert!(Gate::new(state(), Uuid::nil(), &headers).is_err());
}

#[tokio::test]
async fn stalled_editor_authorization_closes_all_waiting_streams() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut app = state();
    app.pool = sqlx::PgPool::connect_lazy(&format!(
        "postgres://synthetic@{}/unused", listener.local_addr().unwrap()
    )).unwrap();
    let gate = Gate { state: app, id: Uuid::new_v4(), cookie: digest("synthetic") };
    // Accept the connection without completing the database handshake.
    let check = gate.recheck(Duration::from_millis(100)).boxed().shared();
    timeout(Duration::from_secs(3), async {
        let ((socket, _), (), ()) = tokio::join!(
            async { listener.accept().await.unwrap() }, check.clone(), check
        );
        drop(socket);
    }).await.unwrap();
}

#[tokio::test]
async fn editor_streams_share_revocation_only_until_the_last_matching_stream_ends() {
    let app = state();
    let id = Uuid::new_v4();
    let connect = |state: AppState, id, cookie: &str| Gate { state, id, cookie: digest(cookie) }.subscribe();
    let first = connect(app.clone(), id, "original");
    let other = connect(app.clone(), id, "original");
    assert!(Arc::ptr_eq(&first, &other));
    assert!(!Arc::ptr_eq(&first, &connect(app.clone(), id, "rotated")));
    assert!(!Arc::ptr_eq(&first, &connect(app.clone(), Uuid::new_v4(), "original")));
    assert!(!Arc::ptr_eq(&first, &connect(state(), id, "original")));
    let released = Arc::downgrade(&first);
    drop(first);
    assert!(released.upgrade().is_some());
    app.shutdown.cancel();
    timeout(Duration::from_secs(1), other.revoked.clone()).await.unwrap();
    assert!(!Arc::ptr_eq(&other, &connect(app, id, "original")));
    drop(other);
    assert!(released.upgrade().is_none());
}
