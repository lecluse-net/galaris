//! Launch VS Code under the authenticated installation and the current SSH account.

use crate::editor_transport::installed_release;
use crate::sandbox::{Checkout, EditorMounts, run};
use serde::Deserialize;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub fn release(installation: &str, connection: &str) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let executable = std::env::current_exe()?.canonicalize()?;
    installed_release(&executable, installation, connection)
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut directory = fs::DirBuilder::new();
    match directory.mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    validate_private_dir(path)
}

pub fn validate_private_dir(path: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_dir() || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The editor state directory must be private",
        ));
    }
    Ok(())
}

pub fn lock(directory: &Path, name: &str) -> io::Result<File> {
    lock_with(directory, name, libc::LOCK_EX)
}

pub fn use_installation(directory: &Path) -> io::Result<File> {
    lock_with(directory, "installations.lock", libc::LOCK_SH)
}

fn lock_with(directory: &Path, name: &str, mode: libc::c_int) -> io::Result<File> {
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join(name))?;
    if unsafe { libc::flock(lock.as_raw_fd(), mode | libc::LOCK_NB) } == -1 {
        return Err(io::Error::new(
            io::Error::last_os_error().kind(),
            "Another Console editor operation is still running",
        ));
    }
    Ok(lock)
}

fn record_checkout(session: &Path, checkout: &Checkout) -> io::Result<()> {
    let expected = serde_json::to_vec(checkout)?;
    let manifest = session.join("checkout.json");
    match fs::read(&manifest) {
        Ok(existing) if existing == expected => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Retained session target cannot change",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    write_atomic(session, "checkout.json", &expected)
}

fn write_atomic(directory: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    let pending = directory.join(format!(".editor-{}", random_suffix()?));
    let result = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&pending)?;
        output.write_all(data)?;
        output.sync_all()?;
        fs::rename(&pending, directory.join(name))?;
        File::open(directory)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(pending);
    }
    result
}

fn random_suffix() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(Uuid::from_bytes(bytes).simple().to_string())
}

fn wait_for_socket(pid: libc::pid_t, socket: &Path, log: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let mut status = 0;
        if unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == pid {
            use std::os::unix::process::ExitStatusExt;
            let detail = fs::read_to_string(log).unwrap_or_default();
            return Err(io::Error::other(format!(
                "The editor supervisor exited during startup ({}): {}",
                std::process::ExitStatus::from_raw(status),
                detail.trim()
            )));
        }
        if fs::symlink_metadata(socket).is_ok_and(|info| info.file_type().is_socket()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            unsafe { libc::waitpid(pid, &mut status, 0) };
            let detail = fs::read_to_string(log).unwrap_or_default();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("The VS Code socket was not ready: {}", detail.trim()),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn reuse_legacy_profile(
    home: &Path,
    session: Uuid,
    checkout: &Checkout,
    profile: &Path,
) -> io::Result<()> {
    if profile.exists() {
        return Ok(());
    }
    let legacy = home
        .join(".galaris/code-editor/state/sessions")
        .join(session.to_string());
    let manifest = match fs::symlink_metadata(legacy.join("manifest.json")) {
        Ok(info) if info.is_file() && legacy.canonicalize()? == legacy => {
            serde_json::from_slice::<serde_json::Value>(&fs::read(legacy.join("manifest.json"))?)?
        }
        Ok(_) => {
            return Err(io::Error::other(
                "The retained editor manifest path is invalid",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let identities: Vec<&str> = std::iter::once(checkout.root_identity.as_str())
        .chain(checkout.git_identities.iter().map(String::as_str))
        .collect();
    let expected = serde_json::json!({
        "home": home, "root": checkout.root, "git_paths": checkout.git_paths,
        "mode": checkout.mode, "identities": identities,
    });
    if manifest["uid"].as_u64() != Some(unsafe { libc::geteuid() } as u64)
        || manifest["fingerprint"]
            .as_str()
            .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
            != Some(expected)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Retained session target cannot change",
        ));
    }
    let old_profile = legacy.join("profile");
    validate_private_dir(&old_profile)?;
    fs::rename(old_profile, profile)?;
    File::open(legacy)?.sync_all()?;
    File::open(
        profile
            .parent()
            .ok_or_else(|| io::Error::other("Invalid editor profile path"))?,
    )?
    .sync_all()
}

pub fn serve(
    installation: &str,
    connection: &str,
    session: Uuid,
    checkout: &Checkout,
    detached: bool,
) -> io::Result<()> {
    let (home, connection, release) = release(installation, connection)?;
    let _installation = use_installation(&connection)?;
    crate::installations::require_active(&connection, installation)?;
    let distribution = release.join("vscode");
    validate_private_dir(&distribution).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not open the bundled VS Code distribution: {error}"),
        )
    })?;
    let binary = distribution.join("bin/code-server");
    if !binary.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The bundled VS Code runtime is missing from this installation",
        ));
    }
    let sessions = connection.join("sessions");
    private_dir(&sessions)?;
    let registry = lock(&connection, "editor-registry.lock")?;
    let directory = sessions.join(session.to_string());
    if !directory.exists() && fs::read_dir(&sessions)?.count() >= 64 {
        return Err(io::Error::other(
            "Retained profile quota reached; administrator cleanup is required",
        ));
    }
    private_dir(&directory)?;
    let _lock = match lock(&directory, "editor.lock") {
        Ok(file) => file,
        Err(error) if detached && error.kind() == io::ErrorKind::WouldBlock => {
            return record_checkout(&directory, checkout);
        }
        Err(error) => return Err(error),
    };
    let mut running = 0;
    for entry in fs::read_dir(&sessions)? {
        let entry = entry?;
        if entry.path() != directory && entry.file_type()?.is_dir() && !session_idle(&entry.path())?
        {
            running += 1;
        }
    }
    if running >= 8 {
        return Err(io::Error::other("Editor session quota reached"));
    }
    record_checkout(&directory, checkout)?;
    let profile = directory.join("profile");
    reuse_legacy_profile(&home, session, checkout, &profile)?;
    private_dir(&profile)?;
    match fs::remove_file(profile.join("navigation.json")) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let sockets = release.join("session-sockets");
    private_dir(&sockets)?;
    let socket_dir = sockets.join(session.to_string());
    private_dir(&socket_dir)?;
    let socket = socket_dir.join("editor.sock");
    match fs::symlink_metadata(&socket) {
        Ok(info) if info.file_type().is_socket() && info.uid() == unsafe { libc::geteuid() } => {
            fs::remove_file(&socket)?
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The retained editor socket path is invalid",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut command = Command::new("/opt/galaris-vscode/bin/code-server");
    command
        .args([
            "--auth",
            "none",
            "--socket",
            "/socket/editor.sock",
            "--socket-mode",
            "0600",
            "--user-data-dir",
            "/profile/user-data",
            "--extensions-dir",
            "/profile/extensions",
            "--disable-telemetry",
            "--disable-update-check",
            "--disable-proxy",
        ])
        .arg(&checkout.root);
    let lease = directory.join("lease");
    let log = directory.join("runtime.log");
    if detached {
        write_atomic(&directory, "lease", b"")?;
        let mut output = OpenOptions::new()
            .write(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&log)?;
        output.set_len(0)?;
        let input = File::open("/dev/null")?;
        // The authorized request has no threads. Its child owns the locks and log.
        let pid = unsafe { libc::fork() };
        if pid == -1 {
            return Err(io::Error::last_os_error());
        }
        if pid > 0 {
            drop(registry);
            return wait_for_socket(pid, &socket, &log);
        }
        if unsafe { libc::setsid() } == -1
            || unsafe { libc::dup2(input.as_raw_fd(), 0) } == -1
            || unsafe { libc::dup2(output.as_raw_fd(), 1) } == -1
            || unsafe { libc::dup2(output.as_raw_fd(), 2) } == -1
        {
            let _ = writeln!(
                output,
                "Preparing the editor supervisor: {}",
                io::Error::last_os_error()
            );
            unsafe { libc::_exit(1) };
        }
        eprintln!("Starting the isolated VS Code supervisor");
    }
    drop(registry);
    let mounts = EditorMounts {
        distribution: &distribution,
        socket: &socket_dir,
        lease: detached.then_some((&lease, &log)),
    };
    let status = run(
        &home,
        &release.join("sandbox-root"),
        &profile,
        Some(mounts),
        checkout,
        command,
    );
    if detached {
        let _ = fs::remove_file(lease);
        match status {
            Ok(status) if status.success() => unsafe { libc::_exit(0) },
            Ok(status) => eprintln!("The isolated VS Code process exited with {status}"),
            Err(error) => eprintln!("{error}"),
        }
        unsafe { libc::_exit(1) };
    }
    let status = status?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "The isolated VS Code process exited with {status}"
    )))
}

fn session_idle(directory: &Path) -> io::Result<bool> {
    match lock(directory, "editor.lock") {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn stop_editors(connection: &Path) -> io::Result<()> {
    let sessions = connection.join("sessions");
    match validate_private_dir(&sessions) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let mut managed = Vec::new();
    for entry in fs::read_dir(sessions)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| {
            Uuid::parse_str(name).is_ok_and(|session| session.to_string() == name)
        }) {
            let directory = entry.path();
            validate_private_dir(&directory)?;
            managed.push(directory);
        }
    }
    for directory in &managed {
        revoke_lease(&directory.join("lease"))?;
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    for directory in managed {
        while !session_idle(&directory)? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "A managed editor did not stop after its lease was revoked",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

fn revoke_lease(lease: &Path) -> io::Result<()> {
    match fs::remove_file(lease) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Navigation {
    file: Option<String>,
    view: String,
}

pub fn control(
    installation: &str,
    connection: &str,
    action: &str,
    session: Uuid,
    data: &[u8],
) -> io::Result<bool> {
    let (_, connection, _) = release(installation, connection)?;
    let _installation = use_installation(&connection)?;
    crate::installations::require_active(&connection, installation)?;
    let _registry = lock(&connection, "editor-registry.lock")?;
    let directory = connection.join("sessions").join(session.to_string());
    match validate_private_dir(&directory) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let lease = directory.join("lease");
    if action == "stop" {
        let discard = serde_json::from_slice::<bool>(data)?;
        revoke_lease(&lease)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !session_idle(&directory)? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The editor did not stop",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if discard {
            fs::remove_dir_all(&directory)?;
        }
        return Ok(true);
    }
    if !lease.is_file() || session_idle(&directory)? {
        return Ok(false);
    }
    if action == "touch" && data.is_empty() {
        write_atomic(&directory, "lease", b"")?;
    } else if action == "navigate" {
        let request: Navigation = serde_json::from_slice(data)?;
        if !matches!(request.view.as_str(), "files" | "changes")
            || request.file.as_ref().is_some_and(|file| {
                file.len() > 1024
                    || file.contains('\\')
                    || file.chars().any(|character| character < ' ')
                    || !Path::new(file)
                        .components()
                        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid editor navigation",
            ));
        }
        let profile = directory.join("profile");
        validate_private_dir(&profile)?;
        let sequence = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        write_atomic(
            &profile,
            "navigation.json",
            &serde_json::to_vec(&serde_json::json!({
                "file": request.file, "view": request.view, "sequence": sequence,
            }))?,
        )?;
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid editor session request",
        ));
    }
    Ok(true)
}

pub fn check(installation: &str, connection: &str, checkout: &Checkout) -> io::Result<()> {
    let (home, _, release) = release(installation, connection)?;
    let profile = release.join("sandbox-check");
    let mut command = Command::new("/bin/sh");
    // The check is fixed. It cannot run any command supplied by the request or the checkout.
    command.args([
        "-ec",
        "fail() { printf '%s\\n' \"$1\" >&2; exit 1; }
        test ! -e \"$HOME/.galaris\" || fail 'Console software state is visible in the editor'
        test ! -e /.previous-root || fail 'The host filesystem is still visible in the editor'
        test ! -e /proc/sys || fail 'The editor can see the host proc controls'
        test -c /dev/ptmx || fail 'The editor terminal device is missing'
        test -w /profile || fail 'The editor profile is not writable'",
        "galaris-exec",
    ]);
    let status = run(
        &home,
        &release.join("sandbox-root"),
        &profile,
        None,
        checkout,
        command,
    )?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "The editor namespace verification failed ({status})"
    )))
}

pub fn preflight(
    installation: &str,
    connection: &str,
    mode: crate::sandbox::Mode,
) -> io::Result<()> {
    let (home, _, _) = release(installation, connection)?;
    let root = home.join(format!(".galaris-editor-check-{}", random_suffix()?));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let result = (|| {
        let info = root.metadata()?;
        check(
            installation,
            connection,
            &Checkout {
                root: root.clone(),
                root_identity: format!("{}:{}", info.dev(), info.ino()),
                git_paths: Vec::new(),
                git_identities: Vec::new(),
                mode,
            },
        )
    })();
    let cleanup = fs::remove_dir(&root);
    result.and(cleanup)
}
