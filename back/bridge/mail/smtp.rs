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
    smtp_utf8: bool,
}

fn response(
    wire: &mut impl BufRead,
    expected: &[u8; 3],
) -> Result<Features, Failure> {
    let mut features = Features::default();
    loop {
        let line = imap::read_line(wire)?;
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
            Some(key) if key.eq_ignore_ascii_case(b"SMTPUTF8") => features.smtp_utf8 = true,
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
}
fn command<S: std::io::Read + Write>(
    wire: &mut BufReader<S>,
    command: &str,
    expected: &[u8; 3],
) -> Result<Features, Failure> {
    write!(wire.get_mut(), "{command}\r\n")?;
    wire.get_mut().flush()?;
    response(wire, expected)
}

pub(super) async fn check(settings: Settings) -> Result<(), Failure> {
    session(settings, |wire, _| {
        command(wire, "NOOP", b"250")?;
        Ok(())
    })
    .await
}

type Wire = BufReader<StreamOwned<rustls::ClientConnection, imap::DeadlineIo>>;
async fn session<T: Send + 'static>(
    settings: Settings,
    run: impl FnOnce(&mut Wire, Features) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    #[cfg(test)]
    let trust = imap::fixture::trust();
    #[cfg(not(test))]
    let trust = imap::system_client().await?;
    if [&settings.username, &settings.password]
        .iter()
        .any(|s| s.is_empty() || s.contains('\0'))
    {
        return Err(Failure::Configuration);
    }
    let login = settings.username.clone();
    let password = settings.password.clone();
    let security = settings.security;
    imap::bounded(settings, trust, move |socket, tls| {
        let socket = if security == Security::StartTls {
            let mut plain = BufReader::new(socket);
            response(&mut plain, b"220")?;
            if !command(&mut plain, "EHLO [127.0.0.1]", b"250")?.start_tls {
                return Err(Failure::Unavailable);
            }
            command(&mut plain, "STARTTLS", b"220")?;
            if !plain.buffer().is_empty() {
                return Err(Failure::Unavailable);
            }
            plain.into_inner()
        } else {
            socket
        };
        let mut wire = BufReader::new(StreamOwned::new(tls, socket));
        if security == Security::Tls {
            response(&mut wire, b"220")?;
        }
        let methods = command(&mut wire, "EHLO [127.0.0.1]", b"250")?;
        if methods.plain {
            let proof = STANDARD.encode(format!("\0{login}\0{password}"));
            command(
                &mut wire,
                &format!("AUTH PLAIN {proof}"),
                b"235",
            )?;
        } else if methods.login {
            command(&mut wire, "AUTH LOGIN", b"334")?;
            command(&mut wire, &STANDARD.encode(login), b"334")?;
            command(&mut wire, &STANDARD.encode(password), b"235")?;
        } else {
            return Err(Failure::Unavailable);
        }
        let value = run(&mut wire, methods)?;
        let _ = wire.get_mut().write_all(b"QUIT\r\n");
        let _ = wire.get_mut().flush();
        Ok(value)
    })
    .await
}

pub(super) enum Submission {
    Accepted { accepted: i32, rejected: i32 },
    Rejected(u16),
    UnsupportedUtf8,
    Uncertain,
}

// Do not consume a later response as the result of the preceding command.
fn reply(wire: &mut Wire, request: &str) -> Result<u16, Failure> {
    write!(wire.get_mut(), "{request}\r\n")?;
    wire.get_mut().flush()?;
    let mut expected = None;
    loop {
        let line = imap::read_line(wire)?;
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
}

/// Keep Unicode domains in the account and approval records. An A-label
/// does not require SMTPUTF8 and denotes the same mailbox domain.
pub(super) fn wire_address(address: &str) -> Option<String> {
    let (local, domain) = address.rsplit_once('@')?;
    let url::Host::Domain(domain) = url::Host::parse(domain).ok()? else {
        return None;
    };
    Some(format!("{local}@{domain}"))
}

fn mail_from(
    sender: &str,
    recipients: &[String],
    mime: &[u8],
    features: Features,
) -> Option<String> {
    let headers = mime
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(mime.len());
    let international = !sender.is_ascii()
        || recipients.iter().any(|a| !a.is_ascii())
        || !mime[..headers].is_ascii();
    if international && !features.smtp_utf8 {
        return None;
    }
    let extension = if international { " SMTPUTF8" } else { "" };
    Some(format!("MAIL FROM:<{sender}>{extension}"))
}

pub(super) async fn submit(
    settings: Settings,
    sender: String,
    recipients: Vec<String>,
    mime: axum::body::Bytes,
) -> Submission {
    session(settings, move |wire, features| {
        let valid = |addr: &String| {
            crate::core::user::normalized_email(addr).as_ref() == Some(addr)
                && !addr.contains(['\r', '\n', '<', '>'].as_slice())
        };
        if !valid(&sender)
            || recipients.is_empty()
            || !recipients.iter().all(valid)
            || !mime.ends_with(b"\r\n")
            // Python's SMTP policy can persist 8-bit UTF-8 text. Preserve
            // these signed bytes exactly while retaining the DATA line checks.
            || mime.contains(&0)
        {
            return Err(Failure::Configuration);
        }
        let sender = wire_address(&sender).ok_or(Failure::Configuration)?;
        let recipients = recipients
            .iter()
            .map(|addr| wire_address(addr))
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure::Configuration)?;
        let Some(command) = mail_from(&sender, &recipients, &mime, features) else {
            return Ok(Submission::UnsupportedUtf8);
        };
        let code = reply(wire, &command)?;
        if code != 250 {
            return Ok(Submission::Rejected(code));
        }
        let mut accepted = 0;
        let mut rejected = 0;
        let mut rejection = 0;
        for address in recipients {
            let code = reply(wire, &format!("RCPT TO:<{address}>"))?;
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
        let code = reply(wire, "DATA")?;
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
        Ok(match reply(wire, ".")? {
            250 => Submission::Accepted { accepted, rejected },
            code @ 400..=599 => Submission::Rejected(code),
            _ => Submission::Uncertain,
        })
    })
    .await
    .unwrap_or(Submission::Uncertain)
}

#[test]
fn smtp_utf8_tracks_the_envelope_and_headers_not_the_body() {
    let sender = "local@example.org";
    let recipients = vec![wire_address("user@école.example").unwrap()];
    assert_eq!(recipients[0], "user@xn--cole-9oa.example");
    let plain = "Subject: test\r\n\r\né\r\n".as_bytes();
    assert_eq!(
        mail_from(sender, &recipients, plain, Features::default()).as_deref(),
        Some("MAIL FROM:<local@example.org>")
    );
    let features = response(
        &mut &b"250-mail.example\r\n250-SMTPUTF8\r\n250 AUTH PLAIN\r\n"[..],
        b"250",
    )
    .unwrap();
    assert!(features.smtp_utf8 && features.plain);
    let international = vec![String::from("élève@example.org")];
    assert!(mail_from(sender, &international, plain, Features::default()).is_none());
    assert_eq!(
        mail_from(sender, &international, plain, features).as_deref(),
        Some("MAIL FROM:<local@example.org> SMTPUTF8")
    );
}
