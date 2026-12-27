//! A single, already approved command targets one UID in one UIDVALIDITY epoch.
//! Never expunge a mailbox or retry an operation whose result was lost.
use super::*;
use crate::app::services::native_capabilities::mail::Change;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::bridge::mail) struct Edit {
    reference: String,
    mailbox: String,
    uid: u32,
    epoch: u32,
    action: Change,
    destination: Option<String>,
    seen: Option<bool>,
    flagged: Option<bool>,
    label: Option<(u64, bool)>,
}

impl Edit {
    pub(in crate::bridge::mail) fn new(
        args: Value,
        action: Change,
        allowed: &[String],
        trash: Option<&str>,
    ) -> Result<Self, Failure> {
        Self::parse(args, action, allowed, trash, None)
    }

    pub(in crate::bridge::mail) fn parse(
        args: Value, action: Change, allowed: &[String], trash: Option<&str>, label: Option<(u64, bool)>,
    ) -> Result<Self,Failure> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            message_ref: String,
            mailbox: Option<String>,
            seen: Option<bool>,
            flagged: Option<bool>,
        }
        let query: Input = serde_json::from_value(args).map_err(|_| Failure::Configuration)?;
        let id = identity(&query.message_ref)?;
        let selectable = |name: &str| {
            quoted(name).is_ok()
                && !name.is_empty()
                && (allowed.is_empty() || allowed.iter().any(|a| same(a, name)))
        };
        let flags = query.seen.is_some() || query.flagged.is_some();
        let flags = flags || label.is_some();
        let destination = match action {
            Change::Flags if query.mailbox.is_none() && flags => None,
            Change::Move if !flags => Some(query.mailbox.ok_or(Failure::Configuration)?),
            Change::Trash if !flags && query.mailbox.is_none() => trash
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            _ => return Err(Failure::Configuration),
        };
        if !selectable(&id.mailbox)
            || destination
                .as_deref()
                .is_some_and(|s| !selectable(s))
        {
            return Err(Failure::Configuration);
        }
        Ok(Self {
            reference: query.message_ref,
            mailbox: id.mailbox,
            uid: id.uid,
            epoch: id.uid_validity,
            action,
            destination,
            seen: query.seen,
            flagged: query.flagged,
            label,
        })
    }

    pub(in crate::bridge::mail) async fn execute(
        self,
        settings: Settings,
        allowed: Vec<String>,
    ) -> Result<Value, Failure> {
        #[cfg(test)]
        let trust = fixture::trust();
        #[cfg(not(test))]
        let trust = system_client().await?;
        session(settings, trust, move |wire| {
            let mut source = false;
            let mut target = None;
            command(wire, "A3", "LIST \"\" *", |line, literal| {
                if let Some(item) = folder(line, literal)
                    && item.selectable
                {
                    source |= same(&item.name, &self.mailbox);
                    if target.is_none()
                        && (allowed.is_empty() || allowed.iter().any(|s| same(s, &item.name)))
                        && self.destination.as_deref().map_or(
                            self.action == Change::Trash && item.role == Some("trash"),
                            |s| same(s, &item.name),
                        )
                    {
                        target = Some(item.name);
                    }
                }
                Ok(())
            })?;
            if !source || self.action != Change::Flags && target.is_none() {
                return Err(Failure::Configuration);
            }
            if open(wire, &self.mailbox, true)? != self.epoch {
                return Err(Failure::Unavailable);
            }
            if let Some(target) = target {
                if same(&target, &self.mailbox) {
                    // A COPY followed by deletion would duplicate a message
                    // already in the requested folder.
                    return Ok(json!({"ref":self.reference,"state":"unchanged","new_ref":null}));
                }
                self.relocate(wire, &target)
            } else {
                self.flags(wire)
            }
        })
        .await
    }

    fn flags(&self, wire: &mut Wire) -> Result<Value, Failure> {
        let uid = self.uid;
        for (tag, flag, setting) in [
            ("C1", "\\Seen", self.seen),
            ("C2", "\\Flagged", self.flagged),
        ] {
            if let Some(value) = setting {
                let op = if value { '+' } else { '-' };
                command(
                    wire,
                    tag,
                    &format!("UID STORE {uid} {op}FLAGS.SILENT ({flag})"),
                    |_, _| Ok(()),
                )?;
            }
        }
        let mut labels = BTreeSet::new();
        if let Some((label, add)) = self.label {
            let op = if add {'+'} else {'-'};
            command(wire, "C4", &format!("UID STORE {uid} {op}FLAGS.SILENT ($Label{label})"), |_, _| Ok(()))?;
        }
        let mut flags = None;
        command(
            wire,
            "C3",
            &format!("UID FETCH {uid} (UID FLAGS)"),
            |line, _| {
                let line = std::str::from_utf8(line)
                    .map_err(|_| Failure::Unavailable)?
                    .to_ascii_uppercase();
                let Some((_, body)) = line.split_once(" FETCH (") else {
                    return Ok(());
                };
                let Some(body) = body.strip_suffix(')') else {
                    return Err(Failure::Unavailable);
                };
                let list = body
                    .strip_prefix(&format!("UID {uid} FLAGS ("))
                    .and_then(|s| s.strip_suffix(')'))
                    .or_else(|| {
                        body.strip_prefix("FLAGS (")?
                            .strip_suffix(&format!(") UID {uid}"))
                    });
                if let Some(list) = list {
                    let set = list.split_ascii_whitespace().collect::<Vec<_>>();
                    labels = label_numbers(list);
                    flags = Some((set.contains(&"\\SEEN"), set.contains(&"\\FLAGGED")));
                }
                Ok(())
            },
        )?;
        let (seen, flagged) = flags.ok_or(Failure::Unavailable)?;
        // STORE succeeded. Report the latest flags even if another client
        // has already changed them again.
        Ok(
            json!({"ref":self.reference,"state":"flags-updated","labels":labels,"seen":seen,"flagged":flagged,"new_ref":null}),
        )
    }

    fn relocate(
        &self,
        wire: &mut Wire,
        target: &str,
    ) -> Result<Value, Failure> {
        let mut supports_move = false;
        command(wire, "C1", "CAPABILITY", |line, _| {
            if line.starts_with(b"* CAPABILITY ") {
                supports_move = line
                    .split(u8::is_ascii_whitespace)
                    .any(|s| s.eq_ignore_ascii_case(b"MOVE"));
            }
            Ok(())
        })?;
        let uid = self.uid;
        let op = if supports_move { "MOVE" } else { "COPY" };
        let mut copied = None;
        let mut ambiguous = false;
        write_command(wire, "C2", &format!("UID {op} {uid} {}", quoted(target)?))?;
        loop {
            let line = read_line(wire)?;
            let done = tagged(&line, b"C2");
            if done.is_some_and(|s| !s.eq_ignore_ascii_case(b"OK"))
                || done.is_none()
                    && tagged(&line, b"*").is_none_or(|s| s.eq_ignore_ascii_case(b"BYE"))
            {
                return Err(Failure::Unavailable);
            }
            let upper = line.to_ascii_uppercase();
            if let Some(text) = upper
                .strip_prefix(b"* OK [COPYUID ")
                .or_else(|| upper.strip_prefix(b"C2 OK [COPYUID "))
            {
                let fields = text
                    .split(|b| *b == b']')
                    .next()
                    .unwrap_or_default()
                    .split(u8::is_ascii_whitespace)
                    .collect::<Vec<_>>();
                let pair = match fields.as_slice() {
                    [epoch, source, new_uid] if number(source).ok() == Some(uid) => {
                        number(epoch).ok().zip(number(new_uid).ok())
                    }
                    _ => None,
                };
                if pair.is_none() || copied.is_some() && pair != copied {
                    ambiguous = true;
                }
                copied = pair;
            }
            if done.is_some() {
                break;
            }
        }
        if ambiguous {
            if !supports_move {
                // Never delete the source when the server reports a copy
                // of a different UID or contradicts its own mapping.
                return Err(Failure::Unavailable);
            }
            copied = None;
        }
        if !supports_move {
            command(
                wire,
                "C3",
                &format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"),
                |_, _| Ok(()),
            )?;
        }
        let new_ref = if let Some((epoch, uid)) = copied
            && open(wire, target, false).ok() == Some(epoch)
        {
            let payload = serde_json::to_vec(&Reference {
                mailbox: target,
                uid_validity: epoch,
                uid,
            })
            .map_err(|_| Failure::Unavailable)?;
            Some(format!("m1_{}", URL_SAFE_NO_PAD.encode(payload)))
        } else {
            None
        };
        Ok(
            json!({"ref":self.reference,"state":"moved","seen":null,"flagged":null,"new_ref":new_ref}),
        )
    }
}

#[test]
fn edit_combines_flags_and_numeric_labels_without_assuming_five_colours() {
    let identity = Reference {
        mailbox: "INBOX",
        uid_validity: 19,
        uid: 3,
    };
    let reference = format!(
        "m1_{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&identity).unwrap())
    );
    let edit = Edit::parse(
        json!({"message_ref": reference, "seen":true, "flagged":false}),
        Change::Flags,
        &[],
        None,
        Some((257, true)),
    )
    .unwrap();
    assert_eq!(edit.label, Some((257, true)));
    assert_eq!(edit.flagged, Some(false));
    assert_eq!(
        label_numbers("$Label257 $Label4 $LABEL257 unrelated"),
        BTreeSet::from([4, 257])
    );
    assert!(
        Edit::new(
            json!({"message_ref":reference, "mailbox":"Unrelated"}),
            Change::Move,
            &["INBOX".to_owned()],
            None,
        )
        .is_err()
    );
}
