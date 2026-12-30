#[tokio::test]
async fn cancellation_interrupts_a_blocking_relay_read_after_a_long_greeting() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::{Duration, timeout},
    };

    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("smtp://{}/", relay.local_addr().unwrap())).unwrap();
    let caller = tokio::spawn(async move {
        submit(
            &url, Security::None, "from@example.invalid", "to@example.invalid",
            "synthetic body".into(),
        ).await
    });
    let (mut peer, _) = timeout(Duration::from_secs(5), relay.accept()).await.unwrap().unwrap();
    let greeting = format!("220-{}\r\n", "a".repeat(480)).repeat(300);
    peer.write_all(greeting.as_bytes()).await.unwrap();
    peer.write_all(b"220 Ready\r\n").await.unwrap();
    let mut hello = [0; b"EHLO localhost\r\n".len()];
    timeout(Duration::from_secs(5), peer.read_exact(&mut hello)).await.unwrap().unwrap();
    assert_eq!(&hello, b"EHLO localhost\r\n");
    // Never reply to EHLO. The async request owns the shutdown handle,
    // even while the blocking worker is inside the socket read.
    caller.abort();
    assert!(caller.await.is_err_and(|e| e.is_cancelled()));
    let mut byte = [0];
    assert_eq!(timeout(Duration::from_secs(5), peer.read(&mut byte)).await.unwrap().unwrap(), 0);
}
