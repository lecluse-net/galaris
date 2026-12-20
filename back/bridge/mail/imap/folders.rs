//! Manage the hierarchy using LIST names verbatim. Only a new leaf is user input.
use super::{Failure, Settings, command, quoted, session};
use crate::bridge::mail::browser::Folder;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::bridge::mail) enum Edit {
    Create { parent: Option<String>, name: String },
    Rename { source: String, parent: Option<String>, name: String },
    Delete { source: String },
    Empty { source: String, role: String },
}

pub(in crate::bridge::mail) struct Plan {
    pub source: Option<String>,
    pub target: Option<String>,
    pub delimiter: Option<String>,
    request: String,
}

// IMAP4rev1 modified UTF-7 uses UTF-16BE, comma instead of slash and no padding.
fn encode(name: &str) -> String {
    let mut output = String::new();
    let mut bytes = Vec::new();
    let flush = |bytes: &mut Vec<u8>, output: &mut String| {
        if !bytes.is_empty() {
            output.push('&');
            output.push_str(&STANDARD_NO_PAD.encode(&*bytes).replace('/', ","));
            output.push('-');
            bytes.clear();
        }
    };
    for c in name.chars() {
        if c.is_ascii() {
            flush(&mut bytes, &mut output);
            output.push(c);
            if c == '&' { output.push('-'); }
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                bytes.extend(unit.to_be_bytes());
            }
        }
    }
    flush(&mut bytes, &mut output);
    output
}

pub(in crate::bridge::mail) fn inside(path: &str, root: &str, separator: Option<&str>) -> bool {
    path == root || separator.is_some_and(|s| !s.is_empty() &&
        path.strip_prefix(root).is_some_and(|tail| tail.starts_with(s)))
}

impl Edit {
    pub(in crate::bridge::mail) fn plan(self, folders: &[Folder]) -> Result<Plan, Failure> {
        let invalid = Failure::Configuration;
        let lookup = |path: &str| folders.iter().find(|f| f.name == path).ok_or(invalid);
        let (source, parent, leaf) = match self {
            Self::Create { parent, name } => (None, parent, Some(name)),
            Self::Rename { source, parent, name } => (Some(source), parent, Some(name)),
            Self::Delete { source } => (Some(source), None, None),
            Self::Empty { .. } => return Err(invalid),
        };
        let original = source.as_deref().map(lookup).transpose()?;
        let destination = parent.as_deref().map(lookup).transpose()?;
        let delimiter = original.or(destination)
            .or_else(|| folders.iter().find(|f| f.role == Some("inbox")))
            .or_else(|| folders.first()).and_then(|f| f.delimiter.clone());
        let sep = delimiter.as_deref().filter(|s| !s.is_empty());
        if let Some(from) = original {
            for folder in folders.iter().filter(|f| inside(&f.name, &from.name, sep)) {
                if folder.role.is_some() || (leaf.is_none() && folder.name != from.name) {
                    return Err(invalid);
                }
            }
            if parent.as_deref().is_some_and(|p| inside(p, &from.name, sep)) {
                return Err(invalid);
            }
        }
        let target = if let Some(name) = leaf {
            let name = name.trim();
            if name.is_empty() || name.chars().any(char::is_control) || sep.is_some_and(|s| name.contains(s)) {
                return Err(invalid);
            }
            let mut path = encode(name);
            if let Some(parent) = destination {
                if parent.delimiter != delimiter { return Err(invalid); }
                path = format!("{}{}{path}", parent.name, sep.ok_or(invalid)?);
            }
            if path.len() > 512 || path.eq_ignore_ascii_case("INBOX")
                || folders.iter().any(|f| inside(&f.name, &path, sep)) {
                return Err(invalid);
            }
            if let Some(from) = original
                && folders.iter().any(|f| inside(&f.name, &from.name, sep)
                    && path.len() + f.name.len() - from.name.len() > 512) {
                return Err(invalid);
            }
            Some(path)
        } else { None };
        let request = match (&source, &target) {
            (None, Some(to)) => format!("CREATE {}", quoted(to)?),
            (Some(from), Some(to)) => format!("RENAME {} {}", quoted(from)?, quoted(to)?),
            (Some(from), None) => format!("DELETE {}", quoted(from)?),
            _ => return Err(invalid),
        };
        Ok(Plan { source, target, delimiter, request })
    }
}

impl Plan {
    pub(in crate::bridge::mail) async fn execute(self, settings: Settings) -> Result<(), Failure> {
        #[cfg(test)]
        let trust = super::fixture::trust();
        #[cfg(not(test))]
        let trust = super::system_client().await?;
        session(settings, trust, move |wire, budget| {
            command(wire, budget, "A3", &self.request, |_, _| Ok(()))
        }).await
    }
}

#[test]
fn commands_follow_the_list_delimiter_and_protect_special_mailboxes() {
    let folders = ["INBOX", "Projects", "Projects.A", "Projects.Z"]
        .map(|name| Folder {
            name: name.into(),
            role: (name == "INBOX").then_some("inbox"),
            delimiter: Some(".".into()),
            selectable: true,
        });
    let plan = |input| serde_json::from_value::<Edit>(input).unwrap().plan(&folders);
    use serde_json::json;
    assert_eq!(plan(json!({"action":"create","parent":"Projects","name":"B"})).unwrap().request, "CREATE \"Projects.B\"");
    assert_eq!(plan(json!({"action":"delete","source":"Projects.Z"})).unwrap().request, "DELETE \"Projects.Z\"");
    for invalid in [
        json!({"action":"create","name":"Bad.name"}),
        json!({"action":"create","name":"Foo\r\nA4 LOGOUT"}),
        json!({"action":"create","parent":"Projects","name":"A"}),
        json!({"action":"rename","source":"Projects","parent":"Projects.A","name":"Loop"}),
        json!({"action":"delete","source":"INBOX"}),
        json!({"action":"delete","source":"Projects"}),
    ] { assert!(plan(invalid).is_err()); }
}
