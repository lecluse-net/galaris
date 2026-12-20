//! Empty only a provider-designated Trash or Junk folder in one selected session.
use super::*;

pub(in crate::bridge::mail) struct Emptied {
    pub mailbox: String,
    validity: u32,
    last: u32,
}

impl Emptied {
    pub(in crate::bridge::mail) fn contains(&self, reference: &str) -> bool {
        identity(reference).is_ok_and(|id| {
            id.mailbox == self.mailbox && id.uid_validity == self.validity && id.uid <= self.last
        })
    }
}

fn selected_number(line: &[u8], prefix: &[u8], slot: &mut Option<u32>) -> Result<(), Failure> {
    if let Some(value) = line.strip_prefix(prefix) {
        let end = value.iter().position(|b| *b == b']').ok_or(Failure::Unavailable)?;
        if slot.replace(number(&value[..end])?).is_some() {
            return Err(Failure::Unavailable);
        }
    }
    Ok(())
}

pub(in crate::bridge::mail) async fn empty_special(
    settings: Settings,
    mailbox: String,
    role: String,
) -> Result<Emptied, Failure> {
    if !matches!(role.as_str(), "trash" | "junk") || mailbox.eq_ignore_ascii_case("INBOX") {
        return Err(Failure::Configuration);
    }
    let select = format!("SELECT {}", quoted(&mailbox)?);
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings, trust, move |wire, budget| {
        let mut found = false;
        command(wire, budget, "A3", "LIST \"\" *", |line, literal| {
            if let Some(item) = folder(line, literal)
                && item.name == mailbox
            {
                if found || !item.selectable || item.role != Some(role.as_str()) {
                    return Err(Failure::Configuration);
                }
                found = true;
            }
            Ok(())
        })?;
        if !found {
            return Err(Failure::Configuration);
        }
        let mut targeted = false;
        command(wire, budget, "P1", "CAPABILITY", |line, _| {
            if let Some(caps) = line.to_ascii_uppercase().strip_prefix(b"* CAPABILITY ") {
                targeted = caps.split(u8::is_ascii_whitespace)
                    .any(|s| s == b"UIDPLUS" || s == b"IMAP4REV2");
            }
            Ok(())
        })?;
        if !targeted {
            return Err(Failure::Configuration);
        }

        // Bound both mutations to the same UID range. Never use '*' or a global
        // EXPUNGE, which could also remove messages delivered after SELECT.
        let (mut validity, mut next) = (None, None);
        command(wire, budget, "P2", &select, |line, _| {
            let line = line.to_ascii_uppercase();
            selected_number(&line, b"* OK [UIDVALIDITY ", &mut validity)?;
            selected_number(&line, b"* OK [UIDNEXT ", &mut next)
        })?;
        let validity = validity.ok_or(Failure::Unavailable)?;
        let last = next.ok_or(Failure::Unavailable)? - 1;
        if last > 0 {
            let mark = format!("UID STORE 1:{last} +FLAGS.SILENT (\\Deleted)");
            command(wire, budget, "P3", &mark, |_, _| Ok(()))?;
            let expunge = format!("UID EXPUNGE 1:{last}");
            command(wire, budget, "P4", &expunge, |_, _| Ok(()))?;
            let mut empty = false;
            command(wire, budget, "P5", &format!("UID SEARCH UID 1:{last}"), |line, _| {
                if line.trim_ascii().eq_ignore_ascii_case(b"* SEARCH") {
                    empty = true;
                }
                Ok(())
            })?;
            if !empty {
                return Err(Failure::Unavailable);
            }
        }
        Ok(Emptied { mailbox, validity, last })
    }).await
}
