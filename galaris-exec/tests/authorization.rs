use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use galaris_exec::authentication::Challenge;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

// A test process forking while another test appends an identity to an ELF can
// briefly inherit that file's writer and cause ETXTBSY on the intended exec.
static INSTALLATION_FIXTURES: Mutex<()> = Mutex::new(());

fn request(binary: &Path, home: &Path) -> (Child, BufReader<std::process::ChildStdout>, String) {
    let mut child = Command::new(binary)
        .arg("authorize")
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut challenge = String::new();
    stdout.read_line(&mut challenge).unwrap();
    (child, stdout, challenge.trim_end().to_owned())
}

fn install_binary(binary: &Path, installation: Uuid, key: &SigningKey) {
    let source = std::env::var_os("GALARIS_EXEC_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_galaris-exec").into());
    std::fs::copy(source, binary).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(binary)
        .unwrap();
    file.write_all(b"GALXKEY1").unwrap();
    file.write_all(installation.as_bytes()).unwrap();
    file.write_all(&[8; 32]).unwrap();
    file.write_all(key.verifying_key().as_bytes()).unwrap();
}

fn token(key: &SigningKey, installation: Uuid, challenge: &str, argv: &[&str]) -> String {
    signed_request(key, installation, challenge, argv, &[])
}

fn signed_request(
    key: &SigningKey,
    installation: Uuid,
    challenge: &str,
    argv: &[&str],
    stdin: &[u8],
) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"galaris-exec+jwt"}"#);
    let payload = json!({
        "aud": installation.to_string(), "jti": challenge, "iat": now, "exp": now + 30,
        "argv": argv, "stdin": URL_SAFE_NO_PAD.encode(stdin),
    });
    let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
    let signed = format!("{header}.{claims}");
    let signature = URL_SAFE_NO_PAD.encode(key.sign(signed.as_bytes()).to_bytes());
    format!("{signed}.{signature}\n")
}

#[test]
fn installed_binary_accepts_a_signed_proof_but_rejects_direct_and_replayed_commands() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let expected_key = SigningKey::from_bytes(&[2; 32]);
    let installation = Uuid::from_bytes([7; 16]);
    let directory = std::env::temp_dir().join(Challenge::new().unwrap().as_str());
    std::fs::create_dir(&directory).unwrap();
    let binary = directory.join("galaris-exec");
    install_binary(&binary, installation, &expected_key);
    let (mut child, mut stdout, challenge) = request(&binary, &directory);
    let token = token(&expected_key, installation, &challenge, &["prove"]);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(token.as_bytes())
        .unwrap();
    let mut receipt = String::new();
    stdout.read_line(&mut receipt).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&receipt).unwrap(),
        json!({"installation": installation.to_string()})
    );

    let (mut replay, _stdout, other_challenge) = request(&binary, &directory);
    assert_ne!(other_challenge, challenge);
    replay
        .stdin
        .take()
        .unwrap()
        .write_all(token.as_bytes())
        .unwrap();
    assert!(!replay.wait().unwrap().success());
    assert!(
        !Command::new(&binary)
            .arg("prove")
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn an_authorized_editor_channel_reaches_only_its_connection_and_release_socket() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let expected_key = SigningKey::from_bytes(&[2; 32]);
    let installation = Uuid::from_bytes([7; 16]);
    let suffix = Challenge::new().unwrap();
    let home = std::env::temp_dir().join(&suffix.as_str()[..10]);
    let connection = home
        .join(".galaris/exec")
        .join(Uuid::from_bytes([8; 16]).simple().to_string());
    let release = connection.join("releases").join(installation.to_string());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&release)
        .unwrap();
    let binary = release.join("galaris-exec");
    install_binary(&binary, installation, &expected_key);
    let address = release.join("editor.sock");
    let directory = std::fs::File::open(&release).unwrap();
    let listener = UnixListener::bind(format!(
        "/proc/self/fd/{}/editor.sock",
        directory.as_raw_fd()
    ))
    .unwrap();
    let active_listener = listener.try_clone().unwrap();
    std::fs::set_permissions(&address, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (connected, wait_connected) = std::sync::mpsc::channel();
    let editor = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        connected.send(()).unwrap();
        let mut request = [0; 6];
        socket.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"/hello");
        socket.write_all(b"world").unwrap();
        let mut acknowledgement = [0; 1];
        socket.read_exact(&mut acknowledgement).unwrap();
        assert_eq!(&acknowledgement, b"!");
    });

    let (mut child, mut stdout, challenge) = request(&binary, &home);
    let authorization = token(
        &expected_key,
        installation,
        &challenge,
        &["editor", "proxy"],
    );
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(authorization.as_bytes())
        .unwrap();
    wait_connected.recv_timeout(Duration::from_secs(3)).unwrap();
    // The SSH client may read the readiness line after the relay is already
    // waiting on an editor that sends nothing until it receives a request.
    std::thread::sleep(Duration::from_millis(100));
    let mut receipt = String::new();
    stdout.read_line(&mut receipt).unwrap();
    assert_eq!(receipt, "OK\n");
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"/hello").unwrap();
    let mut response = [0; 5];
    stdout.read_exact(&mut response).unwrap();
    assert_eq!(&response, b"world");
    input.write_all(b"!").unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    editor.join().unwrap();

    let other_release = home
        .join(".galaris/exec")
        .join(Uuid::from_bytes([9; 16]).simple().to_string())
        .join("releases")
        .join(installation.to_string());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&other_release)
        .unwrap();
    let copied = other_release.join("galaris-exec");
    std::fs::copy(&binary, &copied).unwrap();
    let (mut copy, _stdout, challenge) = request(&copied, &home);
    let authorization = token(
        &expected_key,
        installation,
        &challenge,
        &["editor", "proxy"],
    );
    copy.stdin
        .take()
        .unwrap()
        .write_all(authorization.as_bytes())
        .unwrap();
    assert!(!copy.wait().unwrap().success());

    let retired_installation = Uuid::from_bytes([6; 16]);
    let retired_key = SigningKey::from_bytes(&[3; 32]);
    let retired = connection
        .join("releases")
        .join(retired_installation.to_string());
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&retired)
        .unwrap();
    let retired_binary = retired.join("galaris-exec");
    install_binary(&retired_binary, retired_installation, &retired_key);
    let (mut child, mut stdout, challenge) = request(&retired_binary, &home);
    let signed = token(
        &retired_key,
        retired_installation,
        &challenge,
        &["editor", "proxy"],
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(signed.as_bytes())
        .unwrap();
    let mut unexpected = String::new();
    assert_eq!(
        stdout.read_line(&mut unexpected).unwrap(),
        0,
        "{unexpected}"
    );
    assert!(!child.wait().unwrap().success());
    drop(active_listener);
    std::fs::remove_dir_all(home).unwrap();
}

struct WorkspaceFixture {
    home: std::path::PathBuf,
    checkout: std::path::PathBuf,
    release: std::path::PathBuf,
    binary: std::path::PathBuf,
    key: SigningKey,
    installation: Uuid,
}

impl WorkspaceFixture {
    fn new() -> Self {
        let suffix = Challenge::new().unwrap();
        let home = std::env::temp_dir().join(suffix.as_str());
        let checkout = home.join("synthetic-project");
        let connection = Uuid::from_bytes([8; 16]).simple().to_string();
        let installation = Uuid::from_bytes([7; 16]);
        let release = home
            .join(".galaris/exec")
            .join(connection)
            .join("releases")
            .join(installation.to_string());
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&release)
            .unwrap();
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join("README.md"), "# Synthetic checkout\n").unwrap();
        std::fs::write(
            home.join(".galaris/private.txt"),
            "synthetic installation state",
        )
        .unwrap();
        let binary = release.join("galaris-exec");
        let key = SigningKey::from_bytes(&[2; 32]);
        install_binary(&binary, installation, &key);
        let marker = release
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("active-release");
        std::fs::write(&marker, installation.to_string()).unwrap();
        std::fs::set_permissions(marker, std::fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            home,
            checkout,
            release,
            binary,
            key,
            installation,
        }
    }

    fn target(&self, root: &Path, mode: &str) -> serde_json::Value {
        let info = root.metadata().unwrap();
        json!({
            "root": root, "root_identity": format!("{}:{}", info.dev(), info.ino()),
            "git_paths": [], "git_identities": [], "mode": mode,
        })
    }

    fn signed(
        &self,
        arguments: &[&str],
        data: &[u8],
    ) -> (Child, BufReader<std::process::ChildStdout>) {
        let (mut child, stdout, challenge) = request(&self.binary, &self.home);
        let envelope = signed_request(&self.key, self.installation, &challenge, arguments, data);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(envelope.as_bytes())
            .unwrap();
        (child, stdout)
    }
}

impl Drop for WorkspaceFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn console_receipt(
    fixture: &WorkspaceFixture,
    action: &str,
    run: &str,
    data: &[u8],
) -> serde_json::Value {
    let (child, mut out) = fixture.signed(&["console", action, run], data);
    let mut receipt = String::new();
    out.read_to_string(&mut receipt).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    serde_json::from_str(&receipt).unwrap()
}

fn terminal_receipt(fixture: &WorkspaceFixture, run: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let receipt = console_receipt(fixture, "poll", run, b"0");
        if receipt["status"] != "running" {
            return receipt;
        }
        assert!(Instant::now() < deadline, "Operation did not finish");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn signed_console_rejects_missing_cwd_without_dispatching_the_operation() {
    let _guard = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let run = "33333333-3333-4333-8333-333333333333";
    let cwd = fixture.checkout.join("missing");
    let input = serde_json::to_vec(&json!({
        "command": "printf x >> effect", "cwd": cwd, "work": null,
    }))
    .unwrap();
    let rejected = console_receipt(&fixture, "start", run, &input);
    assert_eq!(rejected["run_id"], run);
    assert_eq!(rejected["status"], "failed");
    assert_eq!(rejected["failure_code"], "cwd_not_found");
    assert_eq!(rejected["exit_code"], serde_json::Value::Null);

    symlink(&fixture.checkout, &cwd).unwrap();
    assert_eq!(console_receipt(&fixture, "start", run, &input), rejected);
    assert_eq!(console_receipt(&fixture, "poll", run, b"0"), rejected);
    assert!(!cwd.join("effect").exists());

    std::fs::remove_file(&cwd).unwrap();
    std::fs::create_dir(&cwd).unwrap();
    let corrected = "44444444-4444-4444-8444-444444444444";
    console_receipt(&fixture, "start", corrected, &input);
    assert_eq!(terminal_receipt(&fixture, corrected)["status"], "completed");
    assert_eq!(std::fs::read_to_string(cwd.join("effect")).unwrap(), "x");
}

#[test]
fn signed_console_dispatch_recovers_receipts_and_never_replays_an_uncertain_operation() {
    let _guard = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let run = "11111111-1111-4111-8111-111111111111";
    let input = serde_json::to_vec(&json!({
        "command": "printf x >> effect; printf result; exit 7",
        "cwd": fixture.checkout, "work": null,
    }))
    .unwrap();
    std::thread::scope(|scope| {
        for _ in 0..5 {
            scope.spawn(|| {
                assert_eq!(
                    console_receipt(&fixture, "start", run, &input)["run_id"],
                    run
                )
            });
        }
    });
    let finished = terminal_receipt(&fixture, run);
    assert_eq!(finished["stdout"], "result");
    assert_eq!(finished["exit_code"], 7);
    assert_eq!(finished, console_receipt(&fixture, "stop", run, &[]));
    assert_eq!(
        std::fs::read_to_string(fixture.checkout.join("effect")).unwrap(),
        "x"
    );

    let uncertain = "22222222-2222-4222-8222-222222222222";
    let input = serde_json::to_vec(&json!({
        "command": "printf x >> uncertain; read -r line",
        "cwd": fixture.checkout, "work": null,
    }))
    .unwrap();
    console_receipt(&fixture, "start", uncertain, &input);
    let effect = fixture.checkout.join("uncertain");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !effect.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    let operation = fixture
        .release
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("operations")
        .join(uncertain)
        .join("record.json");
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(operation).unwrap()).unwrap();
    let supervisor = record["supervisor_pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(supervisor, libc::SIGKILL) }, 0);
    assert_eq!(
        terminal_receipt(&fixture, uncertain)["status"],
        "outcome_unknown"
    );
    assert_eq!(
        console_receipt(&fixture, "start", uncertain, &input)["status"],
        "outcome_unknown"
    );
    assert_eq!(std::fs::read_to_string(effect).unwrap(), "x");
    let moved = fixture.home.join("moved");
    std::fs::rename(&fixture.checkout, &moved).unwrap();
    assert_eq!(
        console_receipt(&fixture, "start", uncertain, &input)["status"],
        "outcome_unknown"
    );
    assert_eq!(std::fs::read_to_string(moved.join("uncertain")).unwrap(), "x");
}

#[test]
fn editor_handles_additional_profiles_and_long_navigation_without_crossing_sessions() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let sessions = fixture
        .release
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("sessions");
    let private = |path: &Path| {
        std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    };
    private(&sessions);
    let mut running = Vec::new();
    for index in 1..=64 {
        let directory = sessions.join(Uuid::from_u128(index).to_string());
        private(&directory);
        if index <= 8 {
            let lock = std::fs::File::create(directory.join("editor.lock")).unwrap();
            assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
            running.push(lock);
        }
    }

    // An unsafe socket path must still stop the ninth launch, after the
    // 65th profile has been created. No external editor is run by this test.
    let session = Uuid::from_u128(65).to_string();
    let vscode = fixture.release.join("vscode");
    private(&vscode);
    private(&vscode.join("bin"));
    std::fs::write(vscode.join("bin/code-server"), "").unwrap();
    let sockets = fixture.release.join("session-sockets");
    private(&sockets);
    private(&sockets.join(&session));
    let socket = sockets.join(&session).join("editor.sock");
    std::fs::write(&socket, "keep").unwrap();
    let target = fixture.target(&fixture.checkout, "read");
    let (child, _stdout) = fixture.signed(
        &["editor", "start", &session],
        &serde_json::to_vec(&target).unwrap(),
    );
    let outcome = child.wait_with_output().unwrap();
    assert!(!outcome.status.success());
    assert!(
        String::from_utf8_lossy(&outcome.stderr).contains("socket path is invalid"),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(socket).unwrap(), "keep");
    let directory = sessions.join(&session);
    assert!(directory.join("checkout.json").is_file());
    let editor = std::fs::File::open(directory.join("editor.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(editor.as_raw_fd(), libc::LOCK_EX) }, 0);
    std::fs::write(directory.join("lease"), "").unwrap();
    let navigate = |file: &str| {
        let data = serde_json::to_vec(&json!({"view":"files","file":file})).unwrap();
        let (child, _stdout) = fixture.signed(&["editor", "navigate", &session], &data);
        child.wait_with_output().unwrap()
    };
    let path = "src/".repeat(260) + "lib.rs";
    let opened = navigate(&path);
    assert!(opened.status.success(), "{opened:?}");
    for invalid in ["../other", "/other", "src\\other", "x\0y"] {
        assert!(!navigate(invalid).status.success());
    }
    let navigation: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.join("profile/navigation.json")).unwrap())
            .unwrap();
    assert_eq!(navigation["file"], path);
    drop(editor);
    let (stop, _stdout) = fixture.signed(&["editor", "stop", &session], b"false");
    assert!(stop.wait_with_output().unwrap().status.success());
    assert!(!directory.join("lease").exists());
    assert!(directory.join("profile/navigation.json").is_file());
    assert_eq!(running.len(), 8);
}

#[test]
fn sandbox_rejects_symlink_protected_directory_and_replaced_checkout() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let link = fixture.home.join("symlink");
    symlink(&fixture.checkout, &link).unwrap();
    let mut replaced = fixture.target(&fixture.checkout, "read");
    replaced["root_identity"] = json!("0:0");
    for (target, expected) in [
        (
            fixture.target(&link, "read"),
            "Opening an approved sandbox path",
        ),
        (
            fixture.target(&fixture.home.join(".galaris"), "read"),
            "protected files",
        ),
        (replaced, "changed since it was authorized"),
    ] {
        let (child, _stdout) =
            fixture.signed(&["editor", "check"], &serde_json::to_vec(&target).unwrap());
        let outcome = child.wait_with_output().unwrap();
        assert!(!outcome.status.success());
        assert!(
            String::from_utf8_lossy(&outcome.stderr).contains(expected),
            "{outcome:?}"
        );
    }
}

#[test]
#[ignore = "requires a real Linux guest allowing unprivileged user namespaces"]
fn existing_ssh_uid_can_enter_read_and_edit_sandboxes() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    for mode in ["read", "edit"] {
        let data = serde_json::to_vec(&fixture.target(&fixture.checkout, mode)).unwrap();
        let (child, mut stdout) = fixture.signed(&["editor", "check"], &data);
        let mut receipt = String::new();
        stdout.read_to_string(&mut receipt).unwrap();
        let outcome = child.wait_with_output().unwrap();
        assert!(outcome.status.success(), "{mode}: {outcome:?}");
        assert_eq!(receipt.trim(), r#"{"sandbox":"ready"}"#);
    }
}

#[test]
fn release_rotation_revokes_the_old_key_and_cleanup_preserves_profiles() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let connection = fixture.release.parent().unwrap().parent().unwrap();
    let state = connection.join("sessions");
    let retired_id = Uuid::from_bytes([6; 16]);
    let retired = connection.join("releases").join(retired_id.to_string());
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&retired)
        .unwrap();
    install_binary(
        &retired.join("galaris-exec"),
        retired_id,
        &SigningKey::from_bytes(&[9; 32]),
    );
    let unrelated = retired.with_file_name(Uuid::from_bytes([4; 16]).to_string());
    std::fs::create_dir(&unrelated).unwrap();
    std::fs::write(unrelated.join("notes"), "Not a managed release").unwrap();
    std::fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
    std::fs::write(state.join("profile"), "saved profile").unwrap();
    let session = state.join(Uuid::from_bytes([5; 16]).to_string());
    std::fs::DirBuilder::new().mode(0o700).create(&session).unwrap();
    let lease = session.join("lease");
    std::fs::write(&lease, "").unwrap();
    std::fs::write(session.join("draft"), "unsaved draft").unwrap();
    let supervisor = std::fs::File::create(connection.join("installations.lock")).unwrap();
    let editor = std::fs::File::create(session.join("editor.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(supervisor.as_raw_fd(), libc::LOCK_SH) }, 0);
    assert_eq!(unsafe { libc::flock(editor.as_raw_fd(), libc::LOCK_EX) }, 0);
    let active_marker = connection.join("active-release");
    std::fs::write(&active_marker, retired_id.to_string()).unwrap();
    let (candidate, _stdout) = fixture.signed(&["activate", "--stop-editors"], &[]);
    assert!(!candidate.wait_with_output().unwrap().status.success());
    assert!(lease.exists());
    let pending = connection.join("pending-release");
    std::fs::write(&pending, fixture.installation.to_string()).unwrap();
    std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o600)).unwrap();
    let observed_lease = lease.clone();
    let monitor = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        while observed_lease.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(editor);
        std::thread::sleep(Duration::from_millis(120));
        drop(supervisor);
        assert!(!observed_lease.exists(), "candidate did not revoke the lease");
    });
    for _ in 0..2 {
        let (candidate, _stdout) = fixture.signed(&["activate", "--stop-editors"], &[]);
        let result = candidate.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(!pending.exists());
        assert_eq!(
            std::fs::read_to_string(&active_marker).unwrap(),
            fixture.installation.to_string()
        );
    }
    monitor.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(session.join("draft")).unwrap(),
        "unsaved draft"
    );

    for operation in ["status", "prune", "activate"] {
        let (mut outdated, _stdout, challenge) =
            request(&retired.join("galaris-exec"), &fixture.home);
        let signed = token(
            &SigningKey::from_bytes(&[9; 32]),
            retired_id,
            &challenge,
            &[operation],
        );
        outdated
            .stdin
            .take()
            .unwrap()
            .write_all(signed.as_bytes())
            .unwrap();
        assert!(!outdated.wait().unwrap().success());
    }
    assert!(fixture.binary.exists() && retired.exists());

    let active = std::fs::File::create(connection.join("installations.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(active.as_raw_fd(), libc::LOCK_SH) }, 0);
    let (in_use, _stdout) = fixture.signed(&["uninstall"], &[]);
    let denied = in_use.wait_with_output().unwrap();
    assert!(!denied.status.success());
    assert!(fixture.binary.exists() && retired.exists());
    drop(active);

    for (operation, current_remains) in [("prune", true), ("uninstall", false)] {
        let (child, mut receipt) = fixture.signed(&[operation], &[]);
        let mut data = String::new();
        receipt.read_to_string(&mut data).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&data).unwrap(),
            json!({"removed": 1})
        );
        assert!(!retired.exists());
        assert_eq!(fixture.binary.exists(), current_remains);
        assert_eq!(
            std::fs::read_to_string(state.join("profile")).unwrap(),
            "saved profile"
        );
        assert_eq!(
            std::fs::read_to_string(unrelated.join("notes")).unwrap(),
            "Not a managed release"
        );
    }
}

#[test]
#[ignore = "requires a real Linux guest and the packaged VS Code distribution"]
fn vscode_starts_in_the_sandbox_and_answers_through_the_signed_channel() {
    let _fixture = INSTALLATION_FIXTURES.lock().unwrap();
    let fixture = WorkspaceFixture::new();
    let archive = std::env::var_os("GALARIS_EXEC_VSCODE_ARCHIVE").unwrap();
    let mut archive = std::fs::File::open(archive).unwrap();
    let identity_size = 88;
    let mut executable = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fixture.binary)
        .unwrap();
    use std::io::{Seek, SeekFrom};
    let offset = executable.seek(SeekFrom::End(-identity_size)).unwrap();
    let mut identity = [0; 88];
    executable.read_exact(&mut identity).unwrap();
    executable.seek(SeekFrom::Start(offset)).unwrap();
    let mut hasher = Sha256::new();
    let size = archive.metadata().unwrap().len();
    let mut buffer = [0; 16 * 1024];
    let mut written = 0;
    loop {
        let count = archive.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        executable.write_all(&buffer[..count]).unwrap();
        hasher.update(&buffer[..count]);
        written += count as u64;
    }
    assert_eq!(written, size);
    executable.write_all(&size.to_be_bytes()).unwrap();
    executable.write_all(b"GALXVS01").unwrap();
    executable.write_all(&identity).unwrap();
    drop(executable);
    for digest in [&[0; 32][..], &hasher.finalize()[..]] {
        let (child, mut stdout) = fixture.signed(&["editor", "prepare"], digest);
        let mut receipt = String::new();
        stdout.read_to_string(&mut receipt).unwrap();
        let outcome = child.wait_with_output().unwrap();
        if digest == [0; 32] {
            assert!(!outcome.status.success(), "{outcome:?}");
            assert!(
                String::from_utf8_lossy(&outcome.stderr)
                    .contains("does not match the Galaris signature")
            );
            assert!(!fixture.release.join("vscode").exists());
        } else {
            assert!(outcome.status.success(), "{outcome:?}");
            assert_eq!(receipt.trim(), r#"{"editor":"prepared"}"#);
        }
    }
    let session = Uuid::from_bytes([6; 16]).to_string();
    let data = serde_json::to_vec(&fixture.target(&fixture.checkout, "edit")).unwrap();
    let legacy = fixture
        .home
        .join(".galaris/code-editor/state/sessions")
        .join(&session);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(legacy.join("profile"))
        .unwrap();
    let target: serde_json::Value = serde_json::from_slice(&data).unwrap();
    let fingerprint = json!({
        "home": fixture.home, "root": target["root"], "git_paths": [],
        "mode": "edit", "identities": [target["root_identity"]],
    });
    std::fs::write(
        legacy.join("manifest.json"),
        serde_json::to_vec(&json!({
            "uid": unsafe { libc::geteuid() }, "fingerprint": fingerprint.to_string(),
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(legacy.join("profile/synthetic-draft"), "saved draft").unwrap();
    let (editor, mut start_receipt) = fixture.signed(&["editor", "start", &session], &data);
    let outcome = editor.wait_with_output().unwrap();
    assert!(outcome.status.success(), "{outcome:?}");
    let mut start = String::new();
    start_receipt.read_to_string(&mut start).unwrap();
    assert_eq!(start.trim(), r#"{"state":"starting"}"#);
    let state = fixture
        .release
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("sessions")
        .join(&session);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for packaged VS Code. Log: {:?}",
            std::fs::read_to_string(state.join("runtime.log"))
        );
        let (mut proxy, mut stdout, challenge) = request(&fixture.binary, &fixture.home);
        let authorization = token(
            &fixture.key,
            fixture.installation,
            &challenge,
            &["editor", "proxy", &session],
        );
        proxy
            .stdin
            .as_mut()
            .unwrap()
            .write_all(authorization.as_bytes())
            .unwrap();
        let mut status = String::new();
        stdout.read_line(&mut status).unwrap();
        if status == "OK\n" {
            let request = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            proxy.stdin.take().unwrap().write_all(request).unwrap();
            let mut response = String::new();
            stdout.read_to_string(&mut response).unwrap();
            assert!(proxy.wait().unwrap().success());
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            break;
        }
        assert!(!proxy.wait().unwrap().success());
        std::thread::sleep(Duration::from_millis(100));
    }
    for (action, data) in [
        ("touch", &b""[..]),
        ("navigate", &br#"{"view":"files","file":"README.md"}"#[..]),
        ("stop", &b"false"[..]),
    ] {
        let (control, mut stdout) = fixture.signed(&["editor", action, &session], data);
        let mut receipt = String::new();
        stdout.read_to_string(&mut receipt).unwrap();
        let outcome = control.wait_with_output().unwrap();
        assert!(outcome.status.success(), "{outcome:?}");
        assert_eq!(receipt.trim(), r#"{"available":true}"#);
    }
    assert!(state.join("profile").is_dir());
    assert_eq!(
        std::fs::read_to_string(state.join("profile/synthetic-draft")).unwrap(),
        "saved draft"
    );
    let (disconnected, _stdout) = fixture.signed(&["editor", "proxy", &session], &[]);
    assert!(!disconnected.wait_with_output().unwrap().status.success());
}
