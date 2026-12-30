use super::*;
use crate::app::console::native::StoredKey;
use crate::core::params::crypto::Encryption;

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture and packaged native helper"]
async fn official_ssh_native_release_can_resume_and_accepts_only_its_signing_key() {
    let fixture = PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| std::fs::read_to_string(fixture.join(file)).unwrap();
    let ssh = ConsoleCredentials {
        connect_timeout: None,
        host: "127.0.0.1".into(),
        port: read("port").trim().parse().unwrap(),
        username: "fixture-code".into(),
        private_key: read("client"),
        passphrase: Some("synthetic-secret".into()),
        known_host_key: read("server.pub"),
    };
    let architecture = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => panic!("fixture requires a packaged architecture"),
    };
    let scope = native::scope(17, &ssh);
    let id = Uuid::new_v4();
    let encryption =
        Encryption::from_master_key(Some("synthetic integration master passphrase"), false)
            .unwrap();
    let installation = |seed| {
        StoredKey {
            id,
            connection_scope: scope.clone(),
            encrypted_signing_key: encryption.encrypt(&hex::encode([seed; 32])),
        }
        .decrypt(&encryption)
        .unwrap()
    };
    let key = installation(12_u8);
    let wrong_key = installation(13_u8);
    let install = sftp::with_session(ssh, move |session, deadline| {
        let sftp = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &sftp, deadline)?;
        let path = key.executable(&home);
        let mut directory = home.clone();
        for part in path
            .parent()
            .unwrap()
            .strip_prefix(&home)
            .unwrap()
            .components()
        {
            directory.push(part);
            sftp.mkdir(&directory, 0o700).unwrap();
        }
        let package = || {
            let archive = File::open(fixture.join("editor-fixture.tar.gz")).unwrap();
            Package {
                binary: std::fs::read(Path::new("/opt/galaris-exec").join(architecture)).unwrap(),
                attachment: Attachment::new(archive, *b"GALXVS01").unwrap(),
                identity: key.identity(),
            }
        };
        let digest = stage(&key, session, &sftp, &home, &path, package(), deadline)?;
        assert_eq!(
            stage(&key, session, &sftp, &home, &path, package(), deadline)?,
            digest
        );
        assert_eq!(
            key.command(
                session,
                &sftp,
                &home,
                deadline,
                &path,
                &["editor", "prepare"],
                &digest
            )?,
            json!({"editor":"prepared"})
        );
        assert!(native::verify_active(&key, session, &sftp, &home, deadline).is_err());
        let marker = key.directory(&home).join("pending-release");
        publish_marker(session, &sftp, &marker, &key.id.to_string(), deadline)?;
        // This verifies the actual signed release protocol, not the kernel's
        // ability to create an editor namespace in a Docker build.
        assert!(
            wrong_key
                .command(session, &sftp, &home, deadline, &path, &["activate"], b"")
                .is_err()
        );
        assert_eq!(
            key.command(session, &sftp, &home, deadline, &path, &["activate"], b"")?,
            json!({"installation":key.id})
        );
        native::verify_active(&key, session, &sftp, &home, deadline)?;
        assert_eq!(
            key.command(session, &sftp, &home, deadline, &path, &["uninstall"], b"")?,
            json!({"removed":1})
        );
        assert!(sftp.lstat(&path).is_err());
        Ok(())
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), install)
        .await
        .expect("The synthetic deployment stalled")
        .unwrap();
}
