use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use libgssapi::{
    context::{ClientCtx, CtxFlags, SecurityContext},
    name::Name,
    oid::{GSS_MECH_KRB5, GSS_NT_HOSTBASED_SERVICE},
};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};
use url::Url;

use super::Security;

const MAX_REPLY: usize = 128 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);

type Result<T> = std::result::Result<T, &'static str>;

enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Stream {
    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(socket) => socket,
            Self::Tls(tls) => &tls.sock,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.read(buf),
            Self::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.write(buf),
            Self::Tls(tls) => tls.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(socket) => socket.flush(),
            Self::Tls(tls) => tls.flush(),
        }
    }
}

struct Session {
    io: BufReader<Stream>,
    deadline: Instant,
}

fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or("SMTP timed out")
}

impl Session {
    fn connect(host: &str, port: u16, deadline: Instant) -> Result<Self> {
        for address in (host, port)
            .to_socket_addrs()
            .map_err(|_| "SMTP relay could not be resolved")?
        {
            if let Ok(socket) = TcpStream::connect_timeout(&address, remaining(deadline)?) {
                return Ok(Self {
                    io: BufReader::new(Stream::Plain(socket)),
                    deadline,
                });
            }
        }
        Err("SMTP connection failed")
    }

    fn upgrade(self, host: &str) -> Result<Self> {
        let Stream::Plain(socket) = self.io.into_inner() else {
            return Err("SMTP TLS already in use");
        };
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if roots.is_empty() {
            return Err("No trusted SMTP certificate authorities are available");
        }
        let config = ClientConfig::builder_with_provider(Arc::new(crate::core::tls::provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| "SMTP TLS protocol selection failed")?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server_name =
            ServerName::try_from(host.to_owned()).map_err(|_| "Invalid SMTP TLS identity")?;
        let connection = ClientConnection::new(Arc::new(config), server_name)
            .map_err(|_| "SMTP TLS initialization failed")?;
        Ok(Self {
            io: BufReader::new(Stream::Tls(Box::new(StreamOwned::new(connection, socket)))),
            deadline: self.deadline,
        })
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        let socket = self.io.get_ref().socket();
        let timeout = Some(remaining(self.deadline)?);
        socket
            .set_read_timeout(timeout)
            .and_then(|_| socket.set_write_timeout(timeout))
            .map_err(|_| "SMTP socket timeout setup failed")?;
        self.io
            .get_mut()
            .write_all(data)
            .and_then(|_| self.io.get_mut().flush())
            .map_err(|_| "SMTP write failed")
    }

    fn line(&mut self, limit: usize) -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let socket = self.io.get_ref().socket();
            let timeout = Some(remaining(self.deadline)?);
            socket
                .set_read_timeout(timeout)
                .and_then(|_| socket.set_write_timeout(timeout))
                .map_err(|_| "SMTP socket timeout setup failed")?;
            let available = self
                .io
                .fill_buf()
                .map_err(|_| "SMTP read or TLS validation failed")?;
            if available.is_empty() {
                return Err("SMTP relay closed the connection");
            }
            let end = available.iter().position(|byte| *byte == b'\n');
            let size = end.map_or(available.len(), |pos| pos + 1);
            if size > limit - line.len() {
                return Err("SMTP reply exceeds its size limit");
            }
            line.extend_from_slice(&available[..size]);
            self.io.consume(size);
            if end.is_some() {
                return Ok(line);
            }
        }
    }

    fn reply(&mut self) -> Result<(u16, Vec<Vec<u8>>)> {
        let mut lines = Vec::new();
        let mut code = None;
        let mut remaining = MAX_REPLY;
        for _ in 0..64 {
            let line = self.line(remaining)?;
            remaining -= line.len();
            let line = line.strip_suffix(b"\r\n").ok_or("Invalid SMTP reply")?;
            let [a, b, c, rest @ ..] = line else {
                return Err("Invalid SMTP reply");
            };
            if ![a, b, c].iter().all(|value| value.is_ascii_digit()) {
                return Err("Invalid SMTP reply code");
            }
            let next = u16::from(a - b'0') * 100 + u16::from(b - b'0') * 10 + u16::from(c - b'0');
            if code.replace(next).is_some_and(|previous| previous != next) {
                return Err("Invalid SMTP multiline reply");
            }
            match rest {
                [b'-', text @ ..] => lines.push(text.to_vec()),
                [b' ', text @ ..] => {
                    lines.push(text.to_vec());
                    return Ok((next, lines));
                }
                [] => {
                    lines.push(Vec::new());
                    return Ok((next, lines));
                }
                _ => return Err("Invalid SMTP reply separator"),
            }
        }
        Err("Too many SMTP reply lines")
    }

    fn command(&mut self, command: &str) -> Result<(u16, Vec<Vec<u8>>)> {
        self.send(format!("{command}\r\n").as_bytes())?;
        self.reply()
    }

    fn expect(
        &mut self,
        command: &str,
        codes: &[u16],
        failure: &'static str,
    ) -> Result<Vec<Vec<u8>>> {
        let (code, lines) = self.command(command)?;
        if codes.contains(&code) {
            Ok(lines)
        } else {
            Err(failure)
        }
    }
}

fn offer(lines: &[Vec<u8>], keyword: &[u8]) -> bool {
    lines.iter().any(|line| {
        line.split(|byte| byte.is_ascii_whitespace())
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case(keyword))
    })
}

fn authenticate(session: &mut Session, host: &str) -> Result<()> {
    let target = Name::new(
        format!("smtp@{host}").as_bytes(),
        Some(GSS_NT_HOSTBASED_SERVICE),
    )
    .map_err(|_| "Invalid SMTP Kerberos service name")?;
    let flags = CtxFlags::GSS_C_MUTUAL_FLAG | CtxFlags::GSS_C_INTEG_FLAG;
    let mut context = ClientCtx::new(None, target, flags, Some(GSS_MECH_KRB5));
    let initial = context
        .step(None, None)
        .map_err(|_| "Could not initialize SMTP Kerberos authentication")?
        .ok_or("Missing initial SMTP Kerberos token")?;
    let mut reply = session.command(&format!("AUTH GSSAPI {}", STANDARD.encode(&*initial)))?;
    for _ in 0..8 {
        let (code, lines) = reply;
        if code != 334 || lines.len() != 1 {
            return Err("SMTP Kerberos challenge was not accepted");
        }
        let raw = &lines[0];
        let challenge = if raw == b"=" {
            Vec::new()
        } else {
            STANDARD
                .decode(raw)
                .map_err(|_| "Invalid SMTP Kerberos challenge")?
        };
        if context.is_complete() {
            if !context
                .flags()
                .map_err(|_| "Could not verify SMTP Kerberos properties")?
                .contains(flags)
            {
                return Err("SMTP Kerberos did not negotiate mutual authentication and integrity");
            }
            let offer = context
                .unwrap(&challenge)
                .map_err(|_| "Invalid SMTP Kerberos security layer")?;
            if offer.len() != 4 || offer[0] & 1 == 0 {
                return Err("SMTP Kerberos requires an unsupported security layer");
            }
            let response = context
                .wrap(false, b"\x01\x00\x00\x00")
                .map_err(|_| "Could not acknowledge SMTP Kerberos security layer")?;
            session.expect(
                &STANDARD.encode(&*response),
                &[235],
                "SMTP Kerberos authentication was rejected",
            )?;
            return Ok(());
        }
        let response = context
            .step(Some(&challenge), None)
            .map_err(|_| "SMTP Kerberos authentication failed")?
            .map(|payload| STANDARD.encode(&*payload))
            .unwrap_or_default();
        reply = session.command(&response)?;
    }
    Err("Too many SMTP Kerberos challenges")
}

pub(super) fn submit(
    url: &Url,
    security: Security,
    sender: &str,
    recipient: &str,
    message: &[u8],
) -> Result<()> {
    let host = url.host_str().ok_or("Invalid SMTP host")?;
    let port = url.port().ok_or("Missing SMTP port")?;
    let mut session = Session::connect(host, port, Instant::now() + TIMEOUT)?;
    if matches!(security, Security::Tls) {
        session = session.upgrade(host)?;
    }
    if session.reply()?.0 != 220 {
        return Err("SMTP relay did not greet the client");
    }
    let hello = "EHLO localhost";
    let mut extensions = session.expect(hello, &[250], "SMTP relay rejected EHLO")?;
    if matches!(security, Security::StartTls) {
        if !offer(&extensions, b"STARTTLS") {
            return Err("SMTP relay does not offer STARTTLS");
        }
        session.expect("STARTTLS", &[220], "SMTP relay rejected STARTTLS")?;
        session = session.upgrade(host)?;
        extensions = session.expect(hello, &[250], "SMTP relay rejected EHLO after STARTTLS")?;
    }
    let kerberos = extensions.iter().any(|line| {
        let mut words = line.split(|byte| byte.is_ascii_whitespace() || *byte == b'=');
        words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case(b"AUTH"))
            && words.any(|word| word.eq_ignore_ascii_case(b"GSSAPI"))
    });
    if !kerberos {
        return Err("SMTP relay does not offer Kerberos authentication");
    }
    authenticate(&mut session, host)?;
    let utf8 = if !sender.is_ascii() || !recipient.is_ascii() {
        if !offer(&extensions, b"SMTPUTF8") {
            return Err("SMTP relay does not accept internationalized addresses");
        }
        " SMTPUTF8"
    } else {
        ""
    };
    session.expect(
        &format!("MAIL FROM:<{sender}>{utf8}"),
        &[250],
        "SMTP relay rejected sender",
    )?;
    session.expect(
        &format!("RCPT TO:<{recipient}>"),
        &[250, 251, 252],
        "SMTP relay rejected recipient",
    )?;
    session.expect("DATA", &[354], "SMTP relay refused message data")?;
    for line in message.split_inclusive(|byte| *byte == b'\n') {
        if line.starts_with(b".") {
            session.send(b".")?;
        }
        session.send(line)?;
    }
    if !message.ends_with(b"\r\n") {
        session.send(b"\r\n")?;
    }
    session.expect(".", &[250], "SMTP relay did not confirm delivery")?;
    let _ = session.send(b"QUIT\r\n");
    Ok(())
}
