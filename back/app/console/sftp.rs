//! SSH transport. Only the explicit host-key preview performs a
//! handshake without authenticating a configured, pinned account.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ssh2::{ErrorCode, FileStat, MethodType, Session, Sftp};
use tokio::net::TcpStream;

// No Debug or Serialize: the key and passphrase must stay out of logs and receipts.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ConsoleCredentials {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) connect_timeout: Option<Duration>,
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
    with_session(credentials, move |session, deadline| {
        let sftp = session.sftp().map_err(|e| transport_error(&e))?;
        read_exact_text(session, &sftp, &locator, max_bytes, deadline)
    })
    .await
}

pub(crate) type Deadline = Option<Instant>;

// libssh2 runs in a blocking worker. Closing a duplicate of its socket on
// cancellation wakes an in-progress read/write without a fixed I/O deadline.
// A successful editor tunnel takes ownership of the live session instead.
struct Disconnect(Option<std::net::TcpStream>);

impl Drop for Disconnect {
    fn drop(&mut self) {
        if let Some(socket) = self.0.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

pub(crate) async fn with_session<T: Send + 'static>(
    credentials: ConsoleCredentials,
    use_session: impl FnOnce(&Session, Deadline) -> Result<T, ReadError> + Send + 'static,
) -> Result<T, ReadError> {
    if credentials.username.is_empty()
        || credentials.username.contains('\0')
        || credentials.private_key.trim().is_empty()
        || credentials.private_key.contains('\0')
        || credentials
            .passphrase
            .as_ref()
            .is_some_and(|p| p.contains('\0'))
    {
        return Err(ReadError::InvalidConfiguration);
    }
    let pins = host_pins(&credentials)?;
    let link = handshake(
        &credentials.host,
        credentials.port,
        Some((pins, &credentials)),
    );
    let (session, mut disconnect) = match credentials.connect_timeout {
        Some(duration) => tokio::time::timeout(duration, link)
            .await
            .map_err(|_| ReadError::Timeout)??,
        None => link.await?,
    };
    let result = tokio::task::spawn_blocking(move || use_session(&session, None))
        .await
        .map_err(|_| ReadError::Transport)?;
    if result.is_ok() {
        disconnect.0 = None;
    }
    result
}

pub(super) async fn scan_host(host: String, port: u16) -> Result<(String, String), ReadError> {
    let (session, _disconnect) = handshake(&host, port, None).await?;
    let (key, _) = session.host_key().ok_or(ReadError::HostKeyMismatch)?;
    super::keys::describe_host_key(key).ok_or(ReadError::InvalidConfiguration)
}

pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty() && !host.chars().any(|c| c.is_control() || c.is_whitespace())
}

async fn handshake(
    host: &str,
    port: u16,
    account: Option<(Vec<Vec<u8>>, &ConsoleCredentials)>,
) -> Result<(Session, Disconnect), ReadError> {
    if port == 0 || !valid_host(host) {
        return Err(ReadError::InvalidConfiguration);
    }
    let socket = TcpStream::connect((host, port))
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::ResourceBusy => ReadError::Busy,
            std::io::ErrorKind::TimedOut => ReadError::Timeout,
            _ => ReadError::Transport,
        })?
        .into_std()
        .map_err(|_| ReadError::Transport)?;
    let disconnect = Disconnect(Some(socket.try_clone().map_err(|_| ReadError::Transport)?));
    let account = account.map(|(pins, c)| {
        (
            pins,
            c.username.clone(),
            format!("{}\n", c.private_key.trim()),
            c.passphrase.clone(),
        )
    });
    let session = tokio::task::spawn_blocking(move || {
        socket
            .set_nonblocking(false)
            .map_err(|_| ReadError::Transport)?;
        let mut session = Session::new().map_err(|_| ReadError::Transport)?;
        session.set_tcp_stream(socket);
        if let Some((pins, ..)) = &account {
            prefer_pinned_keys(&session, pins)?;
        }
        session.handshake().map_err(|e| transport_error(&e))?;
        if let Some((pins, username, key, passphrase)) = account {
            let (actual, _) = session.host_key().ok_or(ReadError::HostKeyMismatch)?;
            if !pins.iter().any(|pin| pin == actual) {
                return Err(ReadError::HostKeyMismatch);
            }
            session
                .userauth_pubkey_memory(&username, None, &key, passphrase.as_deref())
                .map_err(|error| match transport_error(&error) {
                    ReadError::Timeout => ReadError::Timeout,
                    _ => ReadError::Authentication,
                })?;
        }
        Ok(session)
    })
    .await
    .map_err(|_| ReadError::Transport)??;
    Ok((session, disconnect))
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

fn wildcard(pattern: &str, host: &str) -> bool {
    // OpenSSH hostname patterns use ASCII case-insensitive '*' and '?'.
    let (pattern, host) = (pattern.as_bytes(), host.as_bytes());
    let (mut p, mut h) = (0, 0);
    let mut star = None;
    while h < host.len() {
        if pattern.get(p) == Some(&b'*') {
            p += 1;
            star = Some((p, h));
        } else if pattern
            .get(p)
            .is_some_and(|b| *b == b'?' || b.eq_ignore_ascii_case(&host[h]))
        {
            p += 1;
            h += 1;
        } else if let Some((resume, last)) = star {
            h = last + 1;
            p = resume;
            star = Some((resume, h));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|b| *b == b'*')
}

fn matches_host(patterns: &str, host: &str) -> Result<bool, ReadError> {
    if let Some(encoded) = patterns.strip_prefix("|1|") {
        use hmac::{Hmac, Mac};
        let (salt, digest) = encoded
            .split_once('|')
            .ok_or(ReadError::InvalidConfiguration)?;
        let salt = STANDARD
            .decode(salt)
            .map_err(|_| ReadError::InvalidConfiguration)?;
        let digest = STANDARD
            .decode(digest)
            .map_err(|_| ReadError::InvalidConfiguration)?;
        let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&salt)
            .map_err(|_| ReadError::InvalidConfiguration)?;
        mac.update(host.as_bytes());
        return Ok(mac.verify_slice(&digest).is_ok());
    }
    let mut matched = false;
    for item in patterns.split(',') {
        if let Some(excluded) = item.strip_prefix('!') {
            if wildcard(excluded, host) {
                return Ok(false);
            }
        } else {
            matched |= wildcard(item, host);
        }
    }
    Ok(matched)
}

fn host_pins(credentials: &ConsoleCredentials) -> Result<Vec<Vec<u8>>, ReadError> {
    let mut pins = Vec::new();
    let mut revoked = std::collections::BTreeSet::new();
    let host = if credentials.port == 22 {
        credentials.host.clone()
    } else {
        format!("[{}]:{}", credentials.host, credentials.port)
    };
    for line in credentials
        .known_host_key
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let mut fields = line.split_ascii_whitespace();
        let first = fields.next().ok_or(ReadError::InvalidConfiguration)?;
        let (marker, pattern) = if first.starts_with('@') {
            (first, fields.next().ok_or(ReadError::InvalidConfiguration)?)
        } else {
            ("", first)
        };
        let second = fields.next().ok_or(ReadError::InvalidConfiguration)?;
        let (algorithm, data) = if marker.is_empty() && is_key_algorithm(pattern)
            && !is_key_algorithm(second)
        {
            // Bare keys in a connection are explicitly pinned to that endpoint.
            (pattern, second)
        } else {
            if !matches_host(pattern, &host)? {
                continue;
            }
            if marker == "@cert-authority" {
                // A CA key is not a raw host pin. libssh2 cannot turn it
                // into a trusted leaf key without certificate validation.
                continue;
            }
            if !matches!(marker, "" | "@revoked") {
                return Err(ReadError::InvalidConfiguration);
            }
            (second, fields.next().ok_or(ReadError::InvalidConfiguration)?)
        };
        let key = STANDARD.decode(data).map_err(|_| ReadError::InvalidConfiguration)?;
        let expected = match algorithm {
            "rsa-sha2-256" | "rsa-sha2-512" => "ssh-rsa",
            other => other,
        };
        if !is_key_algorithm(algorithm) || !matches_algorithm(&key, expected) {
            return Err(ReadError::InvalidConfiguration);
        }
        if marker == "@revoked" {
            revoked.insert(key);
        } else {
            pins.push(key);
        }
    }
    pins.retain(|key| !revoked.contains(key));
    if pins.is_empty() {
        Err(ReadError::InvalidConfiguration)
    } else {
        Ok(pins)
    }
}

pub(super) fn is_key_algorithm(value: &str) -> bool {
    value.starts_with("ssh-")
        || value.starts_with("rsa-sha2-")
        || value.starts_with("ecdsa-")
        || value.starts_with("sk-")
}

pub(super) fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\0', '\r', '\n'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

pub(crate) fn set_timeout(session: &Session, deadline: Deadline) -> Result<(), ReadError> {
    // Zero disables the libssh2 timer. Only apply a configured command
    // deadline if the remaining duration fits its millisecond API.
    let millis = match deadline {
        None => 0,
        Some(end) => {
            let left = end
                .checked_duration_since(Instant::now())
                .ok_or(ReadError::Timeout)?;
            u32::try_from(left.as_millis().max(1)).unwrap_or_default()
        }
    };
    session.set_timeout(millis);
    Ok(())
}

pub(crate) fn missing(error: &ssh2::Error) -> bool {
    // SSH_FX_NO_SUCH_FILE and SSH_FX_NO_SUCH_PATH.
    matches!(error.code(), ErrorCode::SFTP(2 | 10))
}

pub(crate) fn transport_error(error: &ssh2::Error) -> ReadError {
    if matches!(error.code(), ErrorCode::Session(-9 | -30)) {
        ReadError::Timeout
    } else {
        ReadError::Transport
    }
}

pub(crate) fn read_exact_text(
    session: &Session,
    sftp: &Sftp,
    locator: &str,
    max_bytes: usize,
    deadline: Deadline,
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
        let wanted = chunk.len().min((max_bytes - bytes.len()).saturating_add(1));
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

pub(crate) fn home(
    session: &Session,
    sftp: &Sftp,
    deadline: Deadline,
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

pub(crate) fn check_realpath(
    session: &Session,
    sftp: &Sftp,
    path: &Path,
    deadline: Deadline,
) -> Result<(), ReadError> {
    set_timeout(session, deadline)?;
    let resolved = sftp.realpath(path).map_err(|e| transport_error(&e))?;
    if resolved.as_os_str() != path.as_os_str() {
        return Err(ReadError::UnsafePath);
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/sftp/mod.rs"]
mod tests;
