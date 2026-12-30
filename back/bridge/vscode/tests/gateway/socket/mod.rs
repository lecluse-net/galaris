use super::*;
use tokio::{io::duplex, sync::oneshot};

#[tokio::test]
async fn editor_frames_over_sixteen_mib_arrive_before_the_close() {
    let (client, browser) = duplex(64 * 1024);
    let (remote, server) = duplex(64 * 1024);
    let mut client =
        WebSocketStream::from_raw_socket(client, Role::Client, Some(limits())).await;
    let browser = WebSocketStream::from_raw_socket(browser, Role::Server, Some(limits())).await;
    let remote = WebSocketStream::from_raw_socket(remote, Role::Client, Some(limits())).await;
    let mut server =
        WebSocketStream::from_raw_socket(server, Role::Server, Some(limits())).await;
    let relay = tokio::spawn(bridge(browser, remote, std::future::pending()));
    timeout(Duration::from_secs(30), async {
        let binary = Message::Binary(vec![23; 16 * 1024 * 1024 + 1].into());
        server.send(binary.clone()).await.unwrap();
        let received = client.next().await.unwrap().unwrap();
        assert!(received == binary);
        server.close(None).await.unwrap();
        assert!(matches!(
            client.next().await.unwrap().unwrap(),
            Message::Close(_)
        ));
        relay.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn editor_frames_are_bidirectional_and_revocation_closes_the_socket() {
    let (client, browser) = duplex(1024);
    let (remote, server) = duplex(1024);
    let mut client = WebSocketStream::from_raw_socket(client, Role::Client, Some(limits())).await;
    let browser = WebSocketStream::from_raw_socket(browser, Role::Server, Some(limits())).await;
    let remote = WebSocketStream::from_raw_socket(remote, Role::Client, Some(limits())).await;
    let mut server = WebSocketStream::from_raw_socket(server, Role::Server, Some(limits())).await;
    let (revoke, revoked) = oneshot::channel();
    let relay = tokio::spawn(bridge(browser, remote, async move { let _ = revoked.await; }));
    timeout(Duration::from_secs(3), async {
        let binary = Message::Binary(vec![0, 1, 255].into());
        client.send(binary.clone()).await.unwrap();
        assert_eq!(server.next().await.unwrap().unwrap(), binary);
        let text = Message::Text("workbench".into());
        server.send(text.clone()).await.unwrap();
        assert_eq!(client.next().await.unwrap().unwrap(), text);
        revoke.send(()).unwrap();
        let Message::Close(Some(frame)) = client.next().await.unwrap().unwrap() else {
            panic!("expected editor close frame")
        };
        assert_eq!(frame.code, CloseCode::Policy);
        relay.await.unwrap();
    }).await.unwrap();
}
