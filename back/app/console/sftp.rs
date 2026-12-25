//! Bounded SSH transport. Only the explicit host-key preview performs a
//! handshake without authenticating a configured, pinned account.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ssh2::{ErrorCode, FileStat, MethodType, Session, Sftp};
use tokio::{net::TcpStream, sync::Semaphore};

#[cfg(test)]
const MAX_TEXT_BYTES: usize = 32_000;
const READ_DEADLINE: Duration = Duration::from_secs(8);
const MAX_IO_WAIT: Duration = Duration::from_secs(2);
static CONSOLE_READS: Semaphore = Semaphore::const_new(8);

// No Debug or Serialize: the key and passphrase must stay out of logs and receipts.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ConsoleCredentials {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) private_key: String,
    pub(crate) passphrase: Option<String>,
    pub(crate) known_host_key: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    ReleaseCommand {
        operation: &'static str,
        exit: i32,
        reason: &'static str,
    },
    InvalidConfiguration,
    InvalidLocator,
    HostKeyMismatch,
    Authentication,
    UnsafePath,
    InvalidText,
    TooLarge,
    Changed,
    Busy,
    Timeout,
    Transport,
}

/// Reads one exact home-relative UTF-8 file. Missing files return `None`; denied,
/// redirected, partially read and oversized files never return content.
#[cfg(test)]
pub(super) async fn read_text(
    credentials: ConsoleCredentials,
    locator: String,
    max_bytes: usize,
) -> Result<Option<String>, ReadError> {
    if !valid_relative(&locator) {
        return Err(ReadError::InvalidLocator);
    }
    if !(1..=MAX_TEXT_BYTES).contains(&max_bytes) {
        return Err(ReadError::InvalidConfiguration);
    }
    with_session(credentials, move |session, deadline| {
        let sftp = session.sftp().map_err(|e| transport_error(&e))?;
        read_exact_text(session, &sftp, &locator, max_bytes, deadline)
    })
    .await
}

pub(super) async fn with_session<T: Send + 'static>(
    credentials: ConsoleCredentials,
    use_session: impl FnOnce(&Session, Instant) -> Result<T, ReadError> + Send + 'static,
) -> Result<T, ReadError> {
    with_session_for(credentials, READ_DEADLINE, use_session).await
}

pub(super) async fn with_session_for<T: Send + 'static>(
    credentials: ConsoleCredentials,
    deadline: Duration,
    use_session: impl FnOnce(&Session, Instant) -> Result<T, ReadError> + Send + 'static,
) -> Result<T, ReadError> {
    if credentials.port == 0
        || credentials.host.is_empty()
        || credentials
            .host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || credentials.username.is_empty()
        || credentials.username.contains('\0')
        || credentials.private_key.is_empty()
        || credentials.private_key.contains('\0')
        || credentials
            .passphrase
            .as_ref()
            .is_some_and(|p| p.contains('\0'))
    {
        return Err(ReadError::InvalidConfiguration);
    }
    let pins = host_pins(&credentials)?;
    let ConsoleCredentials {
        host,
        port,
        username,
        private_key,
        passphrase,
        ..
    } = credentials;
    // The OpenSSH PEM decoder expects a terminated closing armour line.
    let private_key = format!("{}\n", private_key.trim());
    with_handshake(host, port, deadline, Some(pins), move |session, deadline| {
        set_timeout(session, deadline)?;
        session
            .userauth_pubkey_memory(&username, None, &private_key, passphrase.as_deref())
            .map_err(|error| match transport_error(&error) {
                ReadError::Timeout => ReadError::Timeout,
                _ => ReadError::Authentication,
            })?;
        set_timeout(session, deadline)?;
        use_session(session, deadline)
    })
    .await
}

pub(super) async fn scan_host(host: String, port: u16) -> Result<(String, String), ReadError> {
    with_handshake(host, port, READ_DEADLINE, None, |session, _| {
        let (key, _) = session.host_key().ok_or(ReadError::HostKeyMismatch)?;
        super::keys::describe_host_key(key).ok_or(ReadError::InvalidConfiguration)
    })
    .await
}

pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.chars().any(|c| c.is_control() || c.is_whitespace())
}

async fn with_handshake<T: Send + 'static>(
    host: String,
    port: u16,
    budget: Duration,
    pins: Option<Vec<Vec<u8>>>,
    operation: impl FnOnce(&Session, Instant) -> Result<T, ReadError> + Send + 'static,
) -> Result<T, ReadError> {
    if port == 0 || !valid_host(&host) {
        return Err(ReadError::InvalidConfiguration);
    }
    let permit = CONSOLE_READS.try_acquire().map_err(|_| ReadError::Busy)?;
    let deadline = Instant::now() + budget;
    tokio::time::timeout(budget, async move {
        let socket = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|_| ReadError::Transport)?
            .into_std()
            .map_err(|_| ReadError::Transport)?;
        tokio::task::spawn_blocking(move || {
            // A timed-out caller must not release this slot while libssh2 is still running.
            let _permit = permit;
            socket
                .set_nonblocking(false)
                .map_err(|_| ReadError::Transport)?;
            socket
                .set_read_timeout(Some(MAX_IO_WAIT))
                .map_err(|_| ReadError::Transport)?;
            socket
                .set_write_timeout(Some(MAX_IO_WAIT))
                .map_err(|_| ReadError::Transport)?;
            let mut session = Session::new().map_err(|_| ReadError::Transport)?;
            session.set_tcp_stream(socket);
            if let Some(keys) = &pins {
                prefer_pinned_keys(&session, keys)?;
            }
            set_timeout(&session, deadline)?;
            session.handshake().map_err(|e| transport_error(&e))?;
            if let Some(keys) = pins {
                let (key, _) = session.host_key().ok_or(ReadError::HostKeyMismatch)?;
                if !keys.iter().any(|pin| pin == key) {
                    return Err(ReadError::HostKeyMismatch);
                }
            }
            set_timeout(&session, deadline)?;
            operation(&session, deadline)
        })
        .await
        .map_err(|_| ReadError::Transport)?
    })
    .await
    .map_err(|_| ReadError::Timeout)?
}

// A server can offer several keys. Preserve libssh2's preference order among
// the configured keys. RSA SHA-2 signatures use the ssh-rsa public key format.
fn prefer_pinned_keys(session: &Session, pins: &[Vec<u8>]) -> Result<(), ReadError> {
    let methods = session
        .supported_algs(MethodType::HostKey)
        .map_err(|_| ReadError::InvalidConfiguration)?
        .into_iter()
        .filter(|method| {
            let algorithm = match *method {
                "rsa-sha2-512" | "rsa-sha2-256" => "ssh-rsa",
                other => other,
            };
            pins.iter().any(|key| matches_algorithm(key, algorithm))
        })
        .collect::<Vec<_>>();
    if methods.is_empty() {
        return Err(ReadError::InvalidConfiguration);
    }
    session
        .method_pref(MethodType::HostKey, &methods.join(","))
        .map_err(|_| ReadError::InvalidConfiguration)
}

fn matches_algorithm(key: &[u8], algorithm: &str) -> bool {
    key.strip_prefix(&(algorithm.len() as u32).to_be_bytes())
        .is_some_and(|rest| rest.starts_with(algorithm.as_bytes()))
}

fn host_pins(credentials: &ConsoleCredentials) -> Result<Vec<Vec<u8>>, ReadError> {
    let mut pins = Vec::new();
    // Raw SSH public keys are pins for this endpoint only. A known_hosts entry must
    // name the configured endpoint exactly, including its non-default port.
    let host = if credentials.port == 22 {
        credentials.host.clone()
    } else {
        format!("[{}]:{}", credentials.host, credentials.port)
    };
    let value = credentials.known_host_key.trim();
    if value.len() > 32_000 {
        return Err(ReadError::InvalidConfiguration);
    }
    for line in value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let mut fields = line.split_ascii_whitespace();
        let first = fields.next().ok_or(ReadError::InvalidConfiguration)?;
        let algorithm = if !value.contains('\n') && is_key_algorithm(first) {
            first
        } else {
            // Don't silently ignore an OpenSSH certificate or revocation policy.
            if first.starts_with('@') || first.split(',').any(|entry| entry.starts_with('!')) {
                return Err(ReadError::InvalidConfiguration);
            }
            if !first
                .split(',')
                .any(|entry| entry.eq_ignore_ascii_case(&host))
            {
                continue;
            }
            fields.next().ok_or(ReadError::InvalidConfiguration)?
        };
        if !is_key_algorithm(algorithm) {
            return Err(ReadError::InvalidConfiguration);
        }
        let data = fields.next().ok_or(ReadError::InvalidConfiguration)?;
        let key = STANDARD
            .decode(data)
            .map_err(|_| ReadError::InvalidConfiguration)?;
        if !matches_algorithm(&key, algorithm) {
            return Err(ReadError::InvalidConfiguration);
        }
        pins.push(key);
    }
    if pins.is_empty() {
        Err(ReadError::InvalidConfiguration)
    } else {
        Ok(pins)
    }
}

pub(super) fn is_key_algorithm(value: &str) -> bool {
    matches!(
        value,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
    )
}

pub(super) fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

pub(super) fn set_timeout(session: &Session, deadline: Instant) -> Result<(), ReadError> {
    let left = deadline
        .checked_duration_since(Instant::now())
        .ok_or(ReadError::Timeout)?;
    session.set_timeout(left.min(MAX_IO_WAIT).as_millis().max(1) as u32);
    Ok(())
}

pub(super) fn missing(error: &ssh2::Error) -> bool {
    // SSH_FX_NO_SUCH_FILE and SSH_FX_NO_SUCH_PATH.
    matches!(error.code(), ErrorCode::SFTP(2 | 10))
}

pub(super) fn transport_error(error: &ssh2::Error) -> ReadError {
    if matches!(error.code(), ErrorCode::Session(-9 | -30)) {
        ReadError::Timeout
    } else {
        ReadError::Transport
    }
}

pub(super) fn read_exact_text(
    session: &Session,
    sftp: &Sftp,
    locator: &str,
    max_bytes: usize,
    deadline: Instant,
) -> Result<Option<String>, ReadError> {
    let home = home(session, sftp, deadline)?;
    let path = home.join(locator);
    set_timeout(session, deadline)?;
    let initial = match sftp.lstat(&path) {
        Ok(stat) => stat,
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(transport_error(&error)),
    };
    check_stat(&initial, max_bytes)?;
    check_realpath(session, sftp, &path, deadline)?;
    set_timeout(session, deadline)?;
    let mut file = sftp.open(&path).map_err(|e| transport_error(&e))?;
    set_timeout(session, deadline)?;
    let opened = file.stat().map_err(|e| transport_error(&e))?;
    check_stat(&opened, max_bytes)?;
    if !same_stat(&initial, &opened) {
        return Err(ReadError::Changed);
    }
    check_realpath(session, sftp, &path, deadline)?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        set_timeout(session, deadline)?;
        let wanted = chunk.len().min(max_bytes + 1 - bytes.len());
        let count = file
            .read(&mut chunk[..wanted])
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::TimedOut => ReadError::Timeout,
                _ => ReadError::Transport,
            })?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > max_bytes {
            return Err(ReadError::TooLarge);
        }
    }
    set_timeout(session, deadline)?;
    let finished = file.stat().map_err(|e| transport_error(&e))?;
    set_timeout(session, deadline)?;
    let current = sftp.lstat(&path).map_err(|e| transport_error(&e))?;
    check_realpath(session, sftp, &path, deadline)?;
    if !same_stat(&opened, &finished)
        || !same_stat(&opened, &current)
        || finished.size != Some(bytes.len() as u64)
    {
        return Err(ReadError::Changed);
    }
    if bytes.contains(&0) {
        return Err(ReadError::InvalidText);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| ReadError::InvalidText)
}

fn check_stat(stat: &FileStat, max_bytes: usize) -> Result<(), ReadError> {
    if !stat.is_file() {
        return Err(ReadError::UnsafePath);
    }
    match stat.size {
        Some(size) if size <= max_bytes as u64 => Ok(()),
        Some(_) => Err(ReadError::TooLarge),
        None => Err(ReadError::UnsafePath),
    }
}

fn same_stat(left: &FileStat, right: &FileStat) -> bool {
    left.size == right.size
        && left.perm == right.perm
        && left.mtime == right.mtime
        && left.uid == right.uid
        && left.gid == right.gid
}

pub(super) fn home(
    session: &Session,
    sftp: &Sftp,
    deadline: Instant,
) -> Result<std::path::PathBuf, ReadError> {
    set_timeout(session, deadline)?;
    let home = sftp
        .realpath(Path::new("."))
        .map_err(|e| transport_error(&e))?;
    let suffix = home
        .to_str()
        .and_then(|path| path.strip_prefix('/'))
        .ok_or(ReadError::UnsafePath)?;
    if !suffix.is_empty() && !valid_relative(suffix) {
        return Err(ReadError::UnsafePath);
    }
    Ok(home)
}

pub(super) fn check_realpath(
    session: &Session,
    sftp: &Sftp,
    path: &Path,
    deadline: Instant,
) -> Result<(), ReadError> {
    set_timeout(session, deadline)?;
    let resolved = sftp.realpath(path).map_err(|e| transport_error(&e))?;
    if resolved.as_os_str() != path.as_os_str() {
        return Err(ReadError::UnsafePath);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
