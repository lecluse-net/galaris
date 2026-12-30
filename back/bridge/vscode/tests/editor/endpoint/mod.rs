use super::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn malformed_external_credentials_never_fall_back_to_the_embedded_broker() {
    let endpoint = EditorEndpoint {
        host: "localhost".into(),
        credential: Some("example".into()),
        key: None,
        port: Some(8766),
        ssh: Some(sftp::ConsoleCredentials {
            connect_timeout: None,
            host: String::new(),
            port: 22,
            username: "fixture".into(),
            private_key: "invalid".into(),
            passphrase: None,
            known_host_key: String::new(),
        }),
        id: Uuid::new_v4(),
    };
    assert!(matches!(endpoint.connect().await, Err(EXTERNAL)));
}

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_gateway_keeps_binary_frames_intact_under_backpressure() {
    let fixture = std::path::PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| std::fs::read_to_string(fixture.join(file)).unwrap();
    let credentials = sftp::ConsoleCredentials {
        connect_timeout: None,
        host: "127.0.0.1".into(),
        port: read("port").trim().parse().unwrap(),
        username: "fixture-code".into(),
        private_key: read("client"),
        passphrase: Some("synthetic-secret".into()),
        known_host_key: read("server.pub"),
    };
    let (session, channel) = sftp::with_session(
        credentials,
        |session, _| {
            let mut channel = session.channel_session().map_err(|e| sftp::transport_error(&e))?;
            channel.exec("cat").map_err(|e| sftp::transport_error(&e))?;
            Ok((session.clone(), channel))
        },
    ).await.unwrap();
    let stream = SshStream::new(session, channel).unwrap();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let sent = (0..3_000_123).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let mut received = vec![];
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(
            async {
                writer.write_all(&sent).await?;
                writer.shutdown().await
            },
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                reader.read_to_end(&mut received).await
            },
        )
    }).await.unwrap().unwrap();
    assert_eq!(sent.len(), received.len());
    assert!(sent == received);
}
