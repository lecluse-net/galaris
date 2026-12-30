use super::*;

fn credentials(port: u16, known_host_key: String) -> ConsoleCredentials {
    ConsoleCredentials {
        connect_timeout: None,
        host: "127.0.0.1".into(),
        port,
        username: "fixture".into(),
        private_key: "fixture".into(),
        passphrase: None,
        known_host_key,
    }
}

#[test]
fn configured_pin_does_not_inherit_other_endpoints_or_ignore_revocations() {
    let key = b"\x00\x00\x00\x0bssh-ed25519fixture";
    let pin = format!("ssh-ed25519 {}", STANDARD.encode(key));
    assert_eq!(
        host_pins(&credentials(2222, pin.clone())),
        Ok(vec![key.to_vec()])
    );
    assert_eq!(
        host_pins(&credentials(2222, format!("[127.0.0.1]:2222 {pin}"))),
        Ok(vec![key.to_vec()])
    );
    let hosts = format!(
        "#{}\n@revoked other.local {pin}\n!other,[127.0.0.?]:2222 {pin}",
        "x".repeat(32_001)
    );
    assert_eq!(host_pins(&credentials(2222, hosts)), Ok(vec![key.to_vec()]));
    assert!(valid_host(&"host.".repeat(80)));
    for rejected in [
        format!("![127.0.0.?]:2222,* {pin}"),
        format!("* {pin}\n@revoked [127.0.0.?]:2222 {pin}"),
        format!("127.0.0.1 {pin}"),
        format!("[127.0.0.1]:2223 {pin}"),
        format!("other.local {pin}"),
        format!("@revoked [127.0.0.1]:2222 {pin}\n[127.0.0.1]:2222 {pin}"),
        format!("![127.0.0.1]:2222,[127.0.0.1]:2222 {pin}"),
        format!("ssh-rsa {}", STANDARD.encode(key)),
    ] {
        assert_eq!(
            host_pins(&credentials(2222, rejected)),
            Err(ReadError::InvalidConfiguration)
        );
    }
}

#[tokio::test]
async fn cancelling_a_stalled_host_preview_closes_its_handshake_socket() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::time::timeout(Duration::from_secs(5), async {
        let task = tokio::spawn(scan_host("127.0.0.1".into(), port));
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut first = [0; 4];
        socket.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"SSH-");
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).await.unwrap();
    })
    .await
    .expect("A cancelled libssh2 worker must release the socket");
}

#[tokio::test]
async fn ambiguous_locators_fail_before_the_connection() {
    for path in [
        "",
        "/CLAUDE.md",
        "./CLAUDE.md",
        "repo//CLAUDE.md",
        "repo/../CLAUDE.md",
        "repo/CLAUDE.md/",
        "repo/\0file",
    ] {
        assert_eq!(
            read_text(credentials(0, String::new()), path.into(), 32).await,
            Err(ReadError::InvalidLocator)
        );
    }
}

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_console_reads_one_exact_file_with_pinned_authentication() {
    let location = std::env::var("GALARIS_TEST_SFTP_FIXTURE").expect("fixture directory");
    let fixture = Path::new(&location);
    let read = |file: &str| std::fs::read_to_string(fixture.join(file)).expect("SSH fixture file");
    let port = read("port").trim().parse().expect("SSH fixture port");
    let trusted = || {
        let mut credentials = credentials(port, read("server.pub"));
        credentials.private_key = read("client");
        credentials.passphrase = Some("synthetic-secret".into());
        credentials
    };
    // A migrated account may pin the RSA key even when OpenSSH also offers Ed25519.
    let mut migrated = trusted();
    migrated.known_host_key = read("server-rsa.pub");
    assert_eq!(
        read_text(migrated, "repo/CLAUDE.md".into(), 23).await,
        Ok(Some("Instructions synthèse\n".into()))
    );
    assert_eq!(
        read_text(trusted(), "repo/CLAUDE.md".into(), 23).await,
        Ok(Some("Instructions synthèse\n".into()))
    );
    assert_eq!(
        read_text(trusted(), "repo/missing.md".into(), 24).await,
        Ok(None)
    );
    for (path, error) in [
        ("repo/CLAUDE.md", ReadError::TooLarge),
        ("repo/file-alias", ReadError::UnsafePath),
        ("repo-alias/CLAUDE.md", ReadError::UnsafePath),
        ("outside/CLAUDE.md", ReadError::UnsafePath),
        ("repo", ReadError::UnsafePath),
        ("repo/null.txt", ReadError::InvalidText),
        ("repo/binary.txt", ReadError::InvalidText),
    ] {
        let limit = if error == ReadError::TooLarge { 22 } else { 24 };
        assert_eq!(
            read_text(trusted(), path.into(), limit).await,
            Err(error),
            "{path}"
        );
    }
    let mut untrusted = trusted();
    untrusted.known_host_key = read("client.pub");
    assert_eq!(
        read_text(untrusted, "repo/CLAUDE.md".into(), 24).await,
        Err(ReadError::HostKeyMismatch)
    );
    let mut unauthenticated = trusted();
    unauthenticated.passphrase = Some("incorrect".into());
    assert_eq!(
        read_text(unauthenticated, "repo/CLAUDE.md".into(), 24).await,
        Err(ReadError::Authentication)
    );
}
