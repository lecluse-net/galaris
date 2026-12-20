//! Bounded IMAP sessions for discovery, folder management and live indexed message checks.
//! Credentials are sent only after server authentication with TLS.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use serde::Serialize;
use tokio::{
    sync::{OnceCell, Semaphore},
    time::timeout,
};

const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 16 * 1024;
const MAX_FOLDERS: usize = 10_000;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);
static ADMISSION: Semaphore = Semaphore::const_new(8);
static TRUST: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();

#[cfg(test)]
pub(super) mod fixture;
pub(super) mod search;
pub(super) mod folders;
pub(super) mod idle;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Security {
    Tls,
    StartTls,
}

// Do not implement Debug or Serialize for credentials.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) security: Security,
    pub(super) username: String,
    pub(super) password: String,
    pub(super) connect_timeout: Duration,
    pub(super) operation_timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Configuration,
    Timeout,
    Unavailable,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Timeout,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Folder {
    pub(super) name: String,
    pub(super) delimiter: Option<String>,
    attributes: Vec<String>,
    pub(super) role: Option<&'static str>,
    pub(super) selectable: bool,
    label: String,
}

pub(super) async fn discover(settings: Settings) -> Result<Vec<Folder>, Failure> {
    discover_with_trust(settings, system_client().await?).await
}

pub(super) async fn system_client() -> Result<Arc<ClientConfig>, Failure> {
    Ok(TRUST
        .get_or_try_init(|| async {
            tokio::task::spawn_blocking(system_trust)
                .await
                .map_err(|_| Failure::Unavailable)?
        })
        .await?
        .clone())
}

fn system_trust() -> Result<Arc<ClientConfig>, Failure> {
    let mut roots = RootCertStore::empty();
    let (accepted, _) =
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if accepted == 0 {
        return Err(Failure::Unavailable);
    }
    Ok(Arc::new(client_config(roots)?))
}

fn client_config(roots: RootCertStore) -> Result<ClientConfig, Failure> {
    ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Failure::Unavailable)
        .map(|builder| builder.with_root_certificates(roots).with_no_client_auth())
}

pub(super) async fn discover_with_trust(
    settings: Settings,
    trust: Arc<ClientConfig>,
) -> Result<Vec<Folder>, Failure> {
    session(settings, trust, |wire, budget| {
        let mut folders = Vec::new();
        command(wire, budget, "A3", "LIST \"\" *", |line, literal| {
            if let Some(folder) = folder(line, literal) {
                if folders.len() == MAX_FOLDERS {
                    return Err(Failure::Unavailable);
                }
                folders.push(folder);
            }
            Ok(())
        })?;
        Ok(folders)
    })
    .await
}

/// Check the same INBOX generation and UID without marking anything read
/// or transferring arbitrary MIME data. A stale UID must never be reused.
pub(super) async fn indexed_present(
    settings: Settings,
    validity: u32,
    uid: u32,
) -> Result<bool, Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings, trust, move |wire, budget| {
        let mut current = None;
        command(wire, budget, "A3", "EXAMINE INBOX", |line, _| {
            if let Some(value) = line.strip_prefix(b"* OK [UIDVALIDITY ") {
                let digits = value
                    .split(|b| *b == b']')
                    .next()
                    .ok_or(Failure::Unavailable)?;
                if current.is_some() || digits.len() == value.len() {
                    return Err(Failure::Unavailable);
                }
                current = Some(
                    std::str::from_utf8(digits)
                        .ok()
                        .and_then(|s| s.parse::<u32>().ok())
                        .ok_or(Failure::Unavailable)?,
                );
            }
            Ok(())
        })?;
        if current != Some(validity) {
            return Ok(false);
        }
        let mut present = false;
        let expected = format!("* SEARCH {uid}");
        command(
            wire,
            budget,
            "A5",
            &format!("UID SEARCH UID {uid}"),
            |line, _| {
                present |= line.eq_ignore_ascii_case(expected.as_bytes());
                Ok(())
            },
        )?;
        Ok(present)
    })
    .await
}

type Wire = BufReader<StreamOwned<ClientConnection, DeadlineIo>>;
async fn session<T: Send + 'static>(
    settings: Settings,
    trust: Arc<ClientConfig>,
    read: impl FnOnce(&mut Wire, &mut usize) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let username = quoted(&settings.username)?;
    let password = quoted(&settings.password)?;
    let security = settings.security;
    bounded(settings, trust, move |socket, tls| {
        let (mut wire, mut budget) = login(socket, tls, security, username, password)?;
        let result = read(&mut wire, &mut budget);
        let _ = write_command(&mut wire, "A4", "LOGOUT");
        result
    })
    .await
}

fn login(
    socket: DeadlineIo, tls: ClientConnection, security: Security, username: String, password: String,
) -> Result<(Wire, usize), Failure> {
    let mut budget = MAX_RESPONSE;
    let socket = if security == Security::StartTls {
        let mut plain = BufReader::new(socket);
        greeting(&mut plain, &mut budget)?;
        command(&mut plain, &mut budget, "A0", "STARTTLS", |_, _| Ok(()))?;
        if !plain.buffer().is_empty() {
            return Err(Failure::Unavailable);
        }
        plain.into_inner()
    } else {
        socket
    };
    let mut wire = BufReader::new(StreamOwned::new(tls, socket));
    if security == Security::Tls {
        greeting(&mut wire, &mut budget)?;
    }
    command(
        &mut wire,
        &mut budget,
        "A1",
        &format!("LOGIN {username} {password}"),
        |_, _| Ok(()),
    )?;
    command(&mut wire, &mut budget, "A2", "NOOP", |_, _| Ok(()))?;
    Ok((wire, budget))
}

/// One shared deadline and connection limit for Mail protocols, including
/// the unauthenticated negotiation phase before a TLS upgrade.
pub(super) async fn bounded<T: Send + 'static>(
    settings: Settings,
    trust: Arc<ClientConfig>,
    exchange: impl FnOnce(DeadlineIo, ClientConnection) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let server = ServerName::try_from(settings.host.clone()).map_err(|_| Failure::Configuration)?;
    let deadline = Instant::now() + TOTAL_TIMEOUT;
    let permit = timeout(TOTAL_TIMEOUT, ADMISSION.acquire())
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::Unavailable)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let socket = timeout(
        remaining.min(settings.connect_timeout),
        tokio::net::TcpStream::connect((settings.host.as_str(), settings.port)),
    )
    .await
    .map_err(|_| Failure::Timeout)??
    .into_std()?;
    let deadline = deadline.min(Instant::now() + settings.operation_timeout);
    // Keep ownership of the permit inside the bounded I/O worker. Dropping
    // the HTTP request cannot release capacity while its socket is still open.
    let worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        socket.set_nonblocking(false)?;
        let socket = DeadlineIo { socket, deadline };
        let tls = ClientConnection::new(trust, server).map_err(|_| Failure::Unavailable)?;
        exchange(socket, tls)
    });
    timeout(deadline.saturating_duration_since(Instant::now()), worker)
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::Unavailable)?
}

pub(super) struct DeadlineIo {
    socket: TcpStream,
    deadline: Instant,
}

impl DeadlineIo {
    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        Ok(remaining)
    }
}

impl Read for DeadlineIo {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(output)
    }
}

impl Write for DeadlineIo {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn quoted(value: &str) -> Result<String, Failure> {
    if value.is_empty() || value.len() > 4096 || value.chars().any(|ch| ch.is_ascii_control()) {
        return Err(Failure::Configuration);
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

pub(super) fn read_line(wire: &mut impl BufRead, budget: &mut usize) -> Result<Vec<u8>, Failure> {
    read_bounded_line(wire, budget, MAX_LINE)
}

fn read_bounded_line(wire: &mut impl BufRead, budget: &mut usize, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut line = Vec::new();
    loop {
        let pending = wire.fill_buf()?;
        if pending.is_empty() {
            return Err(Failure::Unavailable);
        }
        let end = pending.iter().position(|byte| *byte == b'\n');
        let count = end.map_or(pending.len(), |offset| offset + 1);
        if line.len() + count > limit || count > *budget {
            return Err(Failure::Unavailable);
        }
        *budget -= count;
        line.extend_from_slice(&pending[..count]);
        wire.consume(count);
        if end.is_some() {
            if !line.ends_with(b"\r\n") {
                return Err(Failure::Unavailable);
            }
            line.truncate(line.len() - 2);
            return Ok(line);
        }
    }
}

fn greeting(wire: &mut impl BufRead, budget: &mut usize) -> Result<(), Failure> {
    let line = read_line(wire, budget)?;
    if tagged(&line, b"*").is_some_and(|status| status.eq_ignore_ascii_case(b"OK")) {
        Ok(())
    } else {
        Err(Failure::Unavailable)
    }
}

fn write_command<S: Read + Write>(
    wire: &mut BufReader<S>,
    tag: &str,
    command: &str,
) -> Result<(), Failure> {
    let stream = wire.get_mut();
    write!(stream, "{tag} {command}\r\n")?;
    stream.flush()?;
    Ok(())
}

fn command<S: Read + Write>(
    wire: &mut BufReader<S>,
    budget: &mut usize,
    tag: &str,
    value: &str,
    mut receive: impl FnMut(&[u8], Option<&[u8]>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    write_command(wire, tag, value)?;
    // SEARCH returns all matching UIDs on one line, including for a short page.
    // Keep the session budget and all other protocol line limits intact.
    let line_limit = if value.starts_with("UID SEARCH ") { MAX_RESPONSE } else { MAX_LINE };
    loop {
        let line = read_bounded_line(wire, budget, line_limit)?;
        if let Some(status) = tagged(&line, tag.as_bytes()) {
            return if status.eq_ignore_ascii_case(b"OK") {
                Ok(())
            } else {
                Err(Failure::Unavailable)
            };
        }
        let Some(status) = tagged(&line, b"*") else {
            return Err(Failure::Unavailable);
        };
        if status.eq_ignore_ascii_case(b"BYE") {
            return Err(Failure::Unavailable);
        }
        if let Some((prefix, size)) =
            literal_size(&line).filter(|_| status.eq_ignore_ascii_case(b"LIST"))
        {
            if size > MAX_LINE || size > *budget {
                return Err(Failure::Unavailable);
            }
            *budget -= size;
            let mut literal = vec![0; size];
            wire.read_exact(&mut literal)?;
            // LIST's only supported literal is the final mailbox name.
            if !read_line(wire, budget)?.is_empty() {
                return Err(Failure::Unavailable);
            }
            receive(prefix, Some(&literal))?;
        } else {
            receive(&line, None)?;
        }
    }
}

fn tagged<'a>(line: &'a [u8], tag: &[u8]) -> Option<&'a [u8]> {
    line.strip_prefix(tag)?
        .strip_prefix(b" ")?
        .split(|byte| byte.is_ascii_whitespace())
        .next()
        .filter(|status| !status.is_empty())
}

fn literal_size(line: &[u8]) -> Option<(&[u8], usize)> {
    let line = line.strip_suffix(b"}")?;
    let open = line.iter().rposition(|byte| *byte == b'{')?;
    let (prefix, size) = (&line[..open], &line[open + 1..]);
    if !prefix.last().is_some_and(u8::is_ascii_whitespace) || size.is_empty() {
        return None;
    }
    let size = std::str::from_utf8(size).ok()?.parse().ok()?;
    Some((prefix.trim_ascii_end(), size))
}

fn atom(input: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let input = input.trim_ascii_start();
    if let Some(rest) = input.strip_prefix(b"\"") {
        let mut output = Vec::new();
        let mut escaped = false;
        for (index, &byte) in rest.iter().enumerate() {
            match (escaped, byte) {
                (true, b'"' | b'\\') => output.push(byte),
                (true, _) => return None,
                (false, b'\\') => {
                    escaped = true;
                    continue;
                }
                (false, b'"') => return Some((output, &rest[index + 1..])),
                (false, _) => output.push(byte),
            }
            escaped = false;
        }
        return None;
    }
    let end = input
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(input.len());
    (end > 0).then(|| (input[..end].to_vec(), &input[end..]))
}

fn folder(line: &[u8], literal: Option<&[u8]>) -> Option<Folder> {
    let prefix = line.get(..7)?;
    if !prefix.eq_ignore_ascii_case(b"* LIST ") {
        return None;
    }
    let fields = line[7..].strip_prefix(b"(")?;
    let end = fields.iter().position(|byte| *byte == b')')?;
    let (flags, rest) = (&fields[..end], &fields[end + 1..]);
    let attributes: Vec<String> = flags
        .split(u8::is_ascii_whitespace)
        .filter(|flag| !flag.is_empty())
        .map(|flag| {
            flag.iter()
                .filter(|byte| byte.is_ascii())
                .map(|&byte| char::from(byte))
                .collect()
        })
        .collect();
    let (delimiter, name) = atom(rest)?;
    let delimiter = (!delimiter.eq_ignore_ascii_case(b"NIL"))
        .then(|| String::from_utf8_lossy(&delimiter).into_owned());
    let wire_name = match literal {
        Some(value) if name.trim_ascii().is_empty() => value.to_vec(),
        None => {
            let (name, tail) = atom(name)?;
            if !tail.trim_ascii().is_empty() {
                return None;
            }
            name
        }
        Some(_) => return None,
    };
    let name: String = String::from_utf8_lossy(&wire_name)
        .chars()
        .take(512)
        .collect();
    if name.is_empty() || name.chars().any(|ch| ch.is_ascii_control()) {
        return None;
    }
    let has = |needle: &str| {
        attributes
            .iter()
            .any(|value| value.eq_ignore_ascii_case(needle))
    };
    let role = if has("\\Sent") {
        Some("sent")
    } else if has("\\Trash") {
        Some("trash")
    } else if has("\\Drafts") {
        Some("drafts")
    } else if has("\\Junk") || has("\\Spam") {
        Some("junk")
    } else if has("\\Archive") || has("\\All") {
        Some("archive")
    } else if name.eq_ignore_ascii_case("INBOX") {
        Some("inbox")
    } else {
        None
    };
    Some(Folder {
        label: display_name(&name),
        name,
        delimiter,
        role,
        selectable: !has("\\NoSelect"),
        attributes,
    })
}

pub(super) fn display_name(name: &str) -> String {
    let mut output = String::new();
    let mut rest = name;
    while let Some((prefix, escaped)) = rest.split_once('&') {
        output.push_str(prefix);
        let Some((encoded, next)) = escaped.split_once('-') else {
            output.push('&');
            rest = escaped;
            break;
        };
        if !encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+,".contains(&byte))
        {
            output.push('&');
            rest = escaped;
            continue;
        }
        if encoded.is_empty() {
            output.push('&');
        } else if let Some(decoded) = STANDARD_NO_PAD
            .decode(encoded.replace(',', "/"))
            .ok()
            .filter(|bytes| bytes.len() % 2 == 0)
            .and_then(|bytes| {
                String::from_utf16(
                    &bytes
                        .chunks_exact(2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect::<Vec<_>>(),
                )
                .ok()
            })
        {
            output.push_str(&decoded);
        } else {
            output.push('&');
            output.push_str(encoded);
            output.push('-');
        }
        rest = next;
    }
    output.push_str(rest);
    output
}
