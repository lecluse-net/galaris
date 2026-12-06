use ed25519_dalek::VerifyingKey;
use galaris_exec::authentication::{Challenge, MAX_TOKEN_BYTES};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

mod console;
mod editor_bundle;
mod editor_runtime;
mod editor_transport;
mod installations;
mod sandbox;

const IDENTITY_TAG: &[u8; 8] = b"GALXKEY1";
const IDENTITY_BYTES: usize = 8 + 16 + 32 + 32;

struct Identity {
    installation: Uuid,
    connection_directory: String,
    key: VerifyingKey,
}

fn installed_identity() -> Result<Identity, Box<dyn std::error::Error>> {
    let mut image = std::fs::File::open("/proc/self/exe")?;
    image.seek(SeekFrom::End(-(IDENTITY_BYTES as i64)))?;
    let mut identity = [0; IDENTITY_BYTES];
    image.read_exact(&mut identity)?;
    if &identity[..8] != IDENTITY_TAG {
        return Err("The galaris-exec installation identity is missing".into());
    }
    Ok(Identity {
        installation: Uuid::from_bytes(identity[8..24].try_into()?),
        connection_directory: Uuid::from_bytes(identity[24..40].try_into()?)
            .simple()
            .to_string(),
        key: VerifyingKey::from_bytes(identity[56..].try_into()?)?,
    })
}

fn read_token() -> io::Result<String> {
    let mut input = io::stdin().lock();
    let fd = input.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let result = read_authorization_line(&mut input, fd);
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } == -1 {
        return result.and(Err(io::Error::last_os_error()));
    }
    result
}

fn read_authorization_line(input: &mut impl BufRead, fd: libc::c_int) -> io::Result<String> {
    let mut line = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid galaris-exec authorization envelope",
        )
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The galaris-exec authorization challenge timed out",
            ));
        }
        let buffer = match input.fill_buf() {
            Ok([]) => return Err(invalid()),
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut watch = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let wait = unsafe {
                    libc::poll(&mut watch, 1, remaining.as_millis().max(1) as libc::c_int)
                };
                if wait == -1 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    return Err(io::Error::last_os_error());
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let end = newline.unwrap_or(buffer.len());
        if line.len() + end > MAX_TOKEN_BYTES {
            return Err(invalid());
        }
        line.extend_from_slice(&buffer[..end]);
        input.consume(end + usize::from(newline.is_some()));
        if newline.is_some() {
            return String::from_utf8(line).map_err(|_| invalid());
        }
    }
}

fn authorize() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let identity = installed_identity().map_err(|error| error.to_string())?;
    let challenge = Challenge::new()?;
    println!("{}", challenge.as_str());
    std::io::stdout().flush()?;
    // Linux permits creating a user namespace only from a single-threaded process.
    let token = read_token()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let installation = identity.installation.to_string();
    let command = challenge.authorize(&identity.key, &installation, &token, now)?;
    if command.argv == ["prove"] && command.stdin.is_empty() {
        println!("{}", serde_json::json!({"installation": installation}));
        return Ok(());
    }
    if command.argv == ["status"] && command.stdin.is_empty() {
        let (_, directory, _) =
            editor_runtime::release(&installation, &identity.connection_directory)?;
        installations::require_active(&directory, &installation)?;
        println!(
            "{}",
            serde_json::json!({"installation": installation, "console": "ready"})
        );
        return Ok(());
    }
    let stop_editors = command.argv == ["activate", "--stop-editors"];
    if command.stdin.is_empty() && (command.argv == ["activate"] || stop_editors) {
        let (home, _, _) = editor_runtime::release(&installation, &identity.connection_directory)?;
        console::require_legacy_idle(&home)?;
        installations::activate(&installation, &identity.connection_directory, stop_editors)?;
        println!("{}", serde_json::json!({"installation": installation}));
        return Ok(());
    }
    if command.argv == ["editor", "proxy"] && command.stdin.is_empty() {
        editor_transport::forward(&installation, &identity.connection_directory, None)?;
        return Ok(());
    }
    if command.argv == ["editor", "check"] {
        let checkout = serde_json::from_slice(&command.stdin)?;
        editor_runtime::check(&installation, &identity.connection_directory, &checkout)?;
        println!("{}", serde_json::json!({"sandbox": "ready"}));
        return Ok(());
    }
    if command.argv == ["editor", "prepare"] {
        let (_, connection, release) =
            editor_runtime::release(&installation, &identity.connection_directory)?;
        let _installation = editor_runtime::use_installation(&connection)?;
        editor_bundle::prepare(&release, &command.stdin)?;
        println!("{}", serde_json::json!({"editor": "prepared"}));
        return Ok(());
    }
    if command.stdin.is_empty() && (command.argv == ["prune"] || command.argv == ["uninstall"]) {
        let count = installations::remove(
            &installation,
            &identity.connection_directory,
            command.argv == ["uninstall"],
        )?;
        println!("{}", serde_json::json!({"removed": count}));
        return Ok(());
    }
    if let [editor, action, session] = command.argv.as_slice() {
        if editor == "console" {
            let receipt = console::execute(
                &installation,
                &identity.connection_directory,
                action,
                Uuid::parse_str(session)?,
                &command.stdin,
            )?;
            println!("{receipt}");
            return Ok(());
        }
        if editor == "editor" {
            if action == "preflight" && command.stdin.is_empty() {
                let mode = match session.as_str() {
                    "read" => sandbox::Mode::Read,
                    "edit" => sandbox::Mode::Edit,
                    _ => return Err("Invalid editor preflight mode".into()),
                };
                editor_runtime::preflight(&installation, &identity.connection_directory, mode)?;
                println!("{}", serde_json::json!({"sandbox": "ready"}));
                return Ok(());
            }
            if action == "serve" || action == "start" {
                let checkout = serde_json::from_slice(&command.stdin)?;
                editor_runtime::serve(
                    &installation,
                    &identity.connection_directory,
                    Uuid::parse_str(session)?,
                    &checkout,
                    action == "start",
                )?;
                if action == "start" {
                    println!("{}", serde_json::json!({"state": "starting"}));
                }
                return Ok(());
            }
            if action == "proxy" && command.stdin.is_empty() {
                let (_, connection, _) =
                    editor_runtime::release(&installation, &identity.connection_directory)?;
                let _lock = editor_runtime::use_installation(&connection)?;
                installations::require_active(&connection, &installation)?;
                editor_transport::forward(
                    &installation,
                    &identity.connection_directory,
                    Some(Uuid::parse_str(session)?),
                )?;
                return Ok(());
            }
            if matches!(action.as_str(), "touch" | "stop" | "navigate") {
                let available = editor_runtime::control(
                    &installation,
                    &identity.connection_directory,
                    action,
                    Uuid::parse_str(session)?,
                    &command.stdin,
                )?;
                println!("{}", serde_json::json!({"available": available}));
                return Ok(());
            }
        }
    }
    Err("Unsupported galaris-exec operation".into())
}

fn main() -> std::process::ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [version] if version == "--version" => {
            println!("galaris-exec {}", env!("CARGO_PKG_VERSION"));
        }
        [entrypoint] if entrypoint == "authorize" => {
            if let Err(error) = authorize() {
                eprintln!("{error}");
                return std::process::ExitCode::FAILURE;
            }
        }
        _ => {
            eprintln!("galaris-exec requires an authenticated command");
            return std::process::ExitCode::FAILURE;
        }
    }
    std::process::ExitCode::SUCCESS
}
