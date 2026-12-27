use super::*;

#[test]
fn python_workspace_fingerprints_preserve_unicode_secrets_and_directories() {
    let parameters = [
        ("host", "console.example.invalid"),
        ("port", "2222"),
        ("username", "équipe"),
        ("private_key", "synthetic private key"),
        ("private_key_passphrase", "hélice 🚀"),
        ("known_host_key", "synthetic host key"),
        ("connect_timeout_s", "11.5"),
        ("code_runtime_port", "4321"),
        ("code_runtime_token", "opaque: \"ref\", with \\"),
    ];
    let make = |changed| {
        BoundConsole::from_parameters(42, |name| {
            if changed && name == "private_key_passphrase" {
                return Ok(Some("renewed".into()));
            }
            Ok(parameters
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, v)| (*v).into()))
        })
        .unwrap()
    };
    assert_eq!(timeout_value(Some("86401".into()), 300.0), Ok(86401.0));
    assert_eq!(timeout_value(Some("0.25".into()), 10.0), Ok(0.25));
    assert!(timeout_value(Some("NaN".into()), 10.0).is_err());
    let fingerprint = make(false).fingerprint;
    assert_eq!(
        fingerprint,
        "a4d0901ada9e6627890578d71ea3358122913dc28500c6d6fe933976a39c5ba4"
    );
    assert_ne!(make(true).fingerprint, fingerprint);
    assert_eq!(
        legacy_digest(&json!([
            fingerprint,
            "/home/équipe/projet",
            ["/home/équipe/projet/.git"],
            ["1:23", "1:24"]
        ])),
        "15f18d35a74f63c293f8ef2ecae7cad4f65901b7888d53532052ece4240058e4"
    );
}

#[tokio::test]
#[ignore = "requires the isolated OpenSSH and Git fixture"]
async fn official_ssh_reads_the_registered_checkout_but_refuses_a_replacement_at_the_same_path() {
    let location = std::env::var("GALARIS_TEST_SFTP_FIXTURE").expect("fixture directory");
    let fixture = Path::new(&location);
    let read = |file: &str| std::fs::read_to_string(fixture.join(file)).expect("SSH fixture file");
    let make = || {
        BoundConsole::from_parameters(42, |name| {
            Ok(match name {
                "host" => Some("127.0.0.1".into()),
                "port" => Some(read("port").trim().into()),
                "username" => Some("fixture-code".into()),
                "private_key" => Some(read("client")),
                "private_key_passphrase" => Some("synthetic-secret".into()),
                "known_host_key" => Some(read("server.pub")),
                _ => None,
            })
        })
        .unwrap()
    };
    let root = read("code-repo").trim().to_owned();
    let home = Path::new(&root)
        .parent()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let metadata = vec![format!("{root}/.git")];
    let ids = read("code-identities");
    let fingerprint = make().fingerprint;
    let checkout = CheckoutObservation {
        generation: legacy_digest(&json!([
            fingerprint,
            root,
            metadata,
            ids.lines().collect::<Vec<_>>()
        ])),
        home,
        root: root.clone(),
        git_paths: metadata,
        connection_fingerprint: fingerprint,
    };
    assert_eq!(
        make().read_checkout_note(checkout.clone()).await,
        Ok(Some("Authorized synthetic checkout note\n".into()))
    );
    let nested = ".hidden/node_modules/a/b/c/d/e/f/g/h/i/j";
    let nested_path = fixture.join("code-home").join(nested);
    std::fs::create_dir_all(nested_path.join(".git")).unwrap();
    // The test runner is root with umask 077. The SSH user must own
    // every newly created parent of the synthetic deep checkout.
    assert!(
        std::process::Command::new("chown")
            .args(["-R", "fixture-code:fixture-code"])
            .arg(fixture.join("code-home/.hidden"))
            .status()
            .unwrap()
            .success()
    );
    let listing = make().list_repositories().await.unwrap();
    assert!(listing.paths.contains(&nested.to_owned()));
    assert!(listing.paths.contains(&"projet d'atelier".to_owned()));
    assert!(listing.paths.contains(&"second-projet".to_owned()));
    let discovered = make()
        .discover_repository("projet d'atelier".into())
        .await
        .unwrap();
    assert!(discovered.checkout == checkout);
    assert_eq!(discovered.root_identity, ids.lines().next().unwrap());
    assert_eq!(
        discovered.git_identities,
        ids.lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
    );
    let mut other_home = checkout.clone();
    other_home.home = format!("{location}/home");
    assert_eq!(
        make().read_checkout_note(other_home).await,
        Err(ConsoleError::Changed)
    );
    // Keep an identical .git directory at the same path, but replace its inode.
    let git = Path::new(&root).join(".git");
    let archived = Path::new(&root).join(".previous-git");
    std::fs::rename(&git, &archived).unwrap();
    std::fs::create_dir(&git).unwrap();
    for member in std::fs::read_dir(&archived).unwrap() {
        let member = member.unwrap();
        std::fs::rename(member.path(), git.join(member.file_name())).unwrap();
    }
    let owner = std::process::Command::new("chown")
        .args(["-R", "fixture-code:fixture-code"])
        .arg(&git)
        .status()
        .unwrap();
    assert!(owner.success());
    assert_eq!(
        make().read_checkout_note(checkout).await,
        Err(ConsoleError::Changed)
    );
}

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_reads_only_terminal_receipts_for_the_original_work() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let fixture = std::path::PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| fs::read_to_string(fixture.join(file)).unwrap();
    // This user is forced into read-only SFTP. Any helper invocation would fail.
    let console = BoundConsole::from_parameters(43, |name| {
        Ok(match name {
            "host" => Some("127.0.0.1".into()),
            "port" => Some(read("port").trim().into()),
            "username" => Some("fixture".into()),
            "private_key" => Some(read("client")),
            "private_key_passphrase" => Some("synthetic-secret".into()),
            "known_host_key" => Some(read("server.pub")),
            _ => None,
        })
    })
    .unwrap();
    let scope = super::super::native::scope(43, &console.credentials);
    let work = uuid::Uuid::new_v4();
    let native = uuid::Uuid::new_v4();
    let legacy = uuid::Uuid::new_v4();
    let home = fixture.join("home");
    let base = home.join(".galaris");
    let release = base
        .join("exec")
        .join(&scope[..32])
        .join("operations")
        .join(native.to_string());
    let session = base.join("sessions").join(legacy.to_string());
    fs::create_dir_all(&release).unwrap();
    fs::create_dir_all(&session).unwrap();
    for dir in [&release, &session] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = release.join("record.json");
    let native_record = |state| {
        json!({"request":{"cwd":home,"work":work,"command":"x".repeat(262_145)},"state":state,
        "started_ms":100,"finished_ms":130,"exit_code":0})
    };
    fs::write(&file, native_record("completed").to_string()).unwrap();
    fs::write(release.join("stdout"), vec![b'x'; 32 * 1024 + 8]).unwrap();
    fs::write(
        session.join("metadata.json"),
        json!({"run_id":legacy,"work_id":work,"cwd_relative":"repo",
        "state":"failed","started_at":10.0,"finished_at":11.0,"exit_code":1})
        .to_string(),
    )
    .unwrap();
    assert!(
        std::process::Command::new("chown")
            .args(["-R", "fixture:fixture"])
            .arg(&base)
            .status()
            .unwrap()
            .success()
    );
    let page = console
        .recover_terminal(&scope, work, native, 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (page.run_id, page.status, page.duration_ms),
        (native, TerminalState::Completed, 30)
    );
    assert!(page.stdout_truncated);
    let tail = console
        .recover_terminal(&scope, work, native, page.cursor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tail.stdout, "xxxxxxxx");
    assert!(!tail.stdout_truncated);
    assert!(matches!(
        console
            .recover_terminal(&scope, uuid::Uuid::nil(), native, 0)
            .await,
        Err(ConsoleError::Changed)
    ));
    assert!(matches!(
        console.recover_terminal("other", work, native, 0).await,
        Err(ConsoleError::Changed)
    ));
    let old = console
        .recover_terminal(&scope, work, legacy, 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (old.status, old.exit_code, old.cwd.as_str()),
        (TerminalState::Failed, Some(1), "repo")
    );

    // Both helpers used the former task spelling before the Work rename.
    let mut historical = native_record("completed");
    historical["request"].as_object_mut().unwrap().remove("work");
    historical["request"]["task"] = json!(work);
    fs::write(&file, historical.to_string()).unwrap();
    let metadata = session.join("metadata.json");
    let mut previous: Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    previous.as_object_mut().unwrap().remove("work_id");
    previous["task_id"] = json!(work);
    fs::write(&metadata, previous.to_string()).unwrap();
    for operation in [native, legacy] {
        assert_eq!(
            console.recover_terminal(&scope, work, operation, 0).await.unwrap().unwrap().run_id,
            operation
        );
        assert!(matches!(
            console.recover_terminal(&scope, uuid::Uuid::nil(), operation, 0).await,
            Err(ConsoleError::Changed)
        ));
    }

    fs::write(&file, native_record("prepared").to_string()).unwrap();
    assert!(
        console
            .recover_terminal(&scope, work, native, 0)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        native_record("prepared").to_string()
    );
}
