//! A Sent copy is independent of SMTP acceptance. Search the generated
//! Message-ID first and never force a second delivery to repair an archive.
use super::*;

fn present(wire: &mut Wire, budget: &mut usize, message_id: &str) -> Result<bool, Failure> {
    let mut found = false;
    let mut seen = false;
    command(
        wire,
        budget,
        "V1",
        &format!("UID SEARCH HEADER Message-ID {}", quoted(message_id)?),
        |line, _| {
            let mut fields = line
                .split(u8::is_ascii_whitespace)
                .filter(|s| !s.is_empty());
            if fields.next() == Some(b"*".as_slice())
                && fields
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"SEARCH"))
            {
                seen = true;
                for uid in fields {
                    number(uid)?;
                    found = true;
                }
            }
            Ok(())
        },
    )?;
    if !seen {
        return Err(Failure::Unavailable);
    }
    Ok(found)
}

pub(in crate::bridge::mail) async fn save(
    settings: Settings,
    allowed: Vec<String>,
    message_id: String,
    mime: axum::body::Bytes,
) -> Result<(), Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings, trust, move |wire, budget| {
        let mut targets = BTreeSet::new();
        command(wire, budget, "A3", "LIST \"\" *", |line, literal| {
            if let Some(item) = folder(line, literal)
                && item.selectable
                && item.role == Some("sent")
                && (allowed.is_empty() || allowed.iter().any(|name| same(name, &item.name)))
            {
                targets.insert(item.name);
            }
            Ok(())
        })?;
        if targets.len() != 1 {
            return Err(Failure::Configuration);
        }
        let target = targets.first().ok_or(Failure::Configuration)?;
        open(wire, budget, target, false)?;
        if present(wire, budget, &message_id)? {
            return Ok(());
        }
        write_command(
            wire,
            "P1",
            &format!("APPEND {} (\\Seen) {{{}}}", quoted(target)?, mime.len()),
        )?;
        let prompt = read_line(wire, budget)?;
        if prompt != b"+" && !prompt.starts_with(b"+ ") {
            return Err(Failure::Unavailable);
        }
        let stream = wire.get_mut();
        stream.write_all(&mime)?;
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        loop {
            let reply = read_line(wire, budget)?;
            if let Some(state) = tagged(&reply, b"P1") {
                if state.eq_ignore_ascii_case(b"OK") {
                    break;
                }
                return Err(Failure::Unavailable);
            }
            if tagged(&reply, b"*").is_none_or(|s| s.eq_ignore_ascii_case(b"BYE")) {
                return Err(Failure::Unavailable);
            }
        }
        present(wire, budget, &message_id)?
            .then_some(())
            .ok_or(Failure::Unavailable)
    })
    .await
}
