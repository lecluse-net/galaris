//! The health probe and submission share the exact same authenticated session.
//! Authentication starts only after verified TLS and a fresh EHLO.
use super::imap::{self, Failure, Security, Settings};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls::StreamOwned;
use std::io::{BufRead, BufReader, Write};

#[derive(Default)]
struct Features {
    start_tls: bool,
    plain: bool,
    login: bool,
}

fn response(
    wire: &mut impl BufRead,
    budget: &mut usize,
    expected: &[u8; 3],
) -> Result<Features, Failure> {
    let mut features = Features::default();
    for _ in 0..128 {
        let line = imap::read_line(wire, budget)?;
        if !line.starts_with(expected) {
            return Err(Failure::Unavailable);
        }
        if line.len() == 3 {
            return Ok(features);
        }
        if !matches!(line[3], b'-' | b' ') {
            return Err(Failure::Unavailable);
        }
        let mut tokens = line[4..].split(|c| c.is_ascii_whitespace());
        match tokens.next() {
            Some(key) if key.eq_ignore_ascii_case(b"STARTTLS") => features.start_tls = true,
            Some(key) if key.eq_ignore_ascii_case(b"AUTH") => {
                for method in tokens {
                    features.plain |= method.eq_ignore_ascii_case(b"PLAIN");
                    features.login |= method.eq_ignore_ascii_case(b"LOGIN");
                }
            }
            _ => {}
        }
        if line[3] == b' ' {
            return Ok(features);
        }
    }
    Err(Failure::Unavailable)
}
fn command<S: std::io::Read + Write>(
    wire: &mut BufReader<S>,
    budget: &mut usize,
    command: &str,
    expected: &[u8; 3],
) -> Result<Features, Failure> {
    write!(wire.get_mut(), "{command}\r\n")?;
    wire.get_mut().flush()?;
    response(wire, budget, expected)
}

pub(super) async fn check(settings: Settings) -> Result<(), Failure> {
    session(settings, |wire, budget| {
        command(wire, budget, "NOOP", b"250")?;
        Ok(())
    })
    .await
}

type Wire = BufReader<StreamOwned<rustls::ClientConnection, imap::DeadlineIo>>;
async fn session<T: Send + 'static>(
    settings: Settings,
    run: impl FnOnce(&mut Wire, &mut usize) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    #[cfg(test)]
    let trust = imap::fixture::trust();
    #[cfg(not(test))]
    let trust = imap::system_client().await?;
    if [&settings.username, &settings.password]
        .iter()
        .any(|s| s.is_empty() || s.len() > 4096 || s.chars().any(|c| c.is_ascii_control()))
    {
        return Err(Failure::Configuration);
    }
    let login = settings.username.clone();
    let password = settings.password.clone();
    let security = settings.security;
    imap::bounded(settings, trust, move |socket, tls| {
        let mut budget = 64 * 1024;
        let socket = if security == Security::StartTls {
            let mut plain = BufReader::new(socket);
            response(&mut plain, &mut budget, b"220")?;
            if !command(&mut plain, &mut budget, "EHLO [127.0.0.1]", b"250")?.start_tls {
                return Err(Failure::Unavailable);
            }
            command(&mut plain, &mut budget, "STARTTLS", b"220")?;
            if !plain.buffer().is_empty() {
                return Err(Failure::Unavailable);
            }
            plain.into_inner()
        } else {
            socket
        };
        let mut wire = BufReader::new(StreamOwned::new(tls, socket));
        if security == Security::Tls {
            response(&mut wire, &mut budget, b"220")?;
        }
        let methods = command(&mut wire, &mut budget, "EHLO [127.0.0.1]", b"250")?;
        if methods.plain {
            let proof = STANDARD.encode(format!("\0{login}\0{password}"));
            command(
                &mut wire,
                &mut budget,
                &format!("AUTH PLAIN {proof}"),
                b"235",
            )?;
        } else if methods.login {
            command(&mut wire, &mut budget, "AUTH LOGIN", b"334")?;
            command(&mut wire, &mut budget, &STANDARD.encode(login), b"334")?;
            command(&mut wire, &mut budget, &STANDARD.encode(password), b"235")?;
        } else {
            return Err(Failure::Unavailable);
        }
        let value = run(&mut wire, &mut budget)?;
        let _ = wire.get_mut().write_all(b"QUIT\r\n");
        let _ = wire.get_mut().flush();
        Ok(value)
    })
    .await
}

pub(super) enum Submission {
    Accepted { accepted: i32, rejected: i32 },
    Rejected(u16),
    Uncertain,
}

// Do not consume a later response as the result of the preceding command.
fn reply(wire: &mut Wire, budget: &mut usize, request: &str) -> Result<u16, Failure> {
    write!(wire.get_mut(), "{request}\r\n")?;
    wire.get_mut().flush()?;
    let mut expected = None;
    for _ in 0..128 {
        let line = imap::read_line(wire, budget)?;
        let code = line
            .get(..3)
            .and_then(|v| std::str::from_utf8(v).ok()?.parse::<u16>().ok())
            .filter(|v| (200..600).contains(v))
            .ok_or(Failure::Unavailable)?;
        if expected.replace(code).is_some_and(|prev| prev != code) {
            return Err(Failure::Unavailable);
        }
        match line.get(3) {
            None | Some(b' ') => return Ok(code),
            Some(b'-') => continue,
            _ => return Err(Failure::Unavailable),
        }
    }
    Err(Failure::Unavailable)
}

pub(super) async fn submit(
    settings: Settings,
    sender: String,
    recipients: Vec<String>,
    mime: axum::body::Bytes,
) -> Submission {
    session(settings, move |wire, budget| {
        let valid = |addr: &String| {
            addr.is_ascii()
                && crate::core::user::normalized_email(addr).as_ref() == Some(addr)
                && !addr.contains(['\r', '\n', '<', '>'].as_slice())
        };
        if !valid(&sender)
            || recipients.is_empty()
            || recipients.len() > 50
            || !recipients.iter().all(valid)
            || !mime.ends_with(b"\r\n")
            // Python's SMTP policy can persist 8-bit UTF-8 text. Preserve
            // these signed bytes exactly while retaining the DATA line checks.
            || mime.contains(&0)
        {
            return Err(Failure::Configuration);
        }
        let code = reply(wire, budget, &format!("MAIL FROM:<{sender}>"))?;
        if code != 250 {
            return Ok(Submission::Rejected(code));
        }
        let mut accepted = 0;
        let mut rejected = 0;
        let mut rejection = 0;
        for address in recipients {
            let code = reply(wire, budget, &format!("RCPT TO:<{address}>"))?;
            match code {
                250 | 251 => accepted += 1,
                421 => return Ok(Submission::Rejected(code)),
                400..=599 => {
                    rejected += 1;
                    rejection = code;
                }
                _ => return Err(Failure::Unavailable),
            }
        }
        if accepted == 0 {
            return Ok(Submission::Rejected(rejection));
        }
        let code = reply(wire, budget, "DATA")?;
        if code != 354 {
            return Ok(Submission::Rejected(code));
        }
        for line in mime.split_inclusive(|c| *c == b'\n') {
            if !line.ends_with(b"\r\n")
                || line.len() > 1000
                || line[..line.len() - 2].contains(&b'\r')
            {
                return Err(Failure::Configuration);
            }
            if line.starts_with(b".") {
                wire.get_mut().write_all(b".")?
            }
            wire.get_mut().write_all(line)?;
        }
        Ok(match reply(wire, budget, ".")? {
            250 => Submission::Accepted { accepted, rejected },
            code @ 400..=599 => Submission::Rejected(code),
            _ => Submission::Uncertain,
        })
    })
    .await
    .unwrap_or(Submission::Uncertain)
}
