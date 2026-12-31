use std::{
    collections::BTreeSet,
    fs::{DirBuilder, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::app::{inference::contracts::InferenceError, services::team_directory::DirectoryRead};

#[cfg(test)]
use crate::app::services::team_directory::WIRE_NAME;

mod pending;
pub(crate) use pending::{
    PendingToolSession, ToolContinuation, ToolDecision, ToolHistoryEntry, tool_history_commitment,
    tool_history_commitment_for,
};

const INVALID: InferenceError =
    InferenceError::Protocol("Claude Agent returned an invalid text session.");

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextSession {
    pub id: Uuid,
    transcript: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ToolExchange {
    pub id: String,
    pub arguments: Map<String, Value>,
    pub content: String,
}

#[derive(Debug)]
struct Projected {
    transcript: String,
    tools: Vec<ToolExchange>,
}

#[derive(Clone, Default)]
pub(crate) struct SessionReceipt(Arc<Mutex<Option<TextSession>>>);

impl SessionReceipt {
    pub fn take(&self) -> Option<TextSession> {
        self.0.lock().ok()?.take()
    }

    pub(super) fn record(&self, session: TextSession) {
        if let Ok(mut receipt) = self.0.lock() {
            *receipt = Some(session);
        }
    }
}

impl TextSession {
    pub(super) fn capture(workspace: &Path, id: Uuid) -> Result<Self, InferenceError> {
        Ok(Self {
            id,
            transcript: project(&read_transcript(workspace, id)?, id)?.transcript,
        })
    }

    pub(super) fn restore(&self, workspace: &Path) -> Result<(), InferenceError> {
        write_transcript(
            workspace,
            self.id,
            &project(&self.transcript, self.id)?.transcript,
        )
    }

    pub(crate) fn tools(&self) -> Result<Vec<ToolExchange>, InferenceError> {
        Ok(project(&self.transcript, self.id)?.tools)
    }
}

fn read_transcript(workspace: &Path, id: Uuid) -> Result<String, InferenceError> {
    current_transcript(workspace, id)?.ok_or(INVALID)
}

fn current_transcript(workspace: &Path, id: Uuid) -> Result<Option<String>, InferenceError> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(transcript_path(workspace, id))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(INVALID),
    };
    if !file.metadata().map_err(|_| INVALID)?.is_file() {
        return Err(INVALID);
    }
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).map_err(|_| INVALID)?;
    match String::from_utf8(raw) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.utf8_error().error_len().is_none() => Ok(None),
        Err(_) => Err(INVALID),
    }
}

fn write_transcript(workspace: &Path, id: Uuid, transcript: &str) -> Result<(), InferenceError> {
    let path = transcript_path(workspace, id);
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path.parent().ok_or(INVALID)?)
        .map_err(|_| INVALID)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| INVALID)?;
    file.write_all(transcript.as_bytes()).map_err(|_| INVALID)
}

fn transcript_path(workspace: &Path, id: Uuid) -> PathBuf {
    let project: String = workspace
        .to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '-'
            }
        })
        .collect();
    workspace
        .join("projects")
        .join(project)
        .join(format!("{id}.jsonl"))
}

fn project(raw: &str, id: Uuid) -> Result<Projected, InferenceError> {
    project_with_proposal(raw, id, None)
}

fn project_with_proposal(
    raw: &str,
    id: Uuid,
    proposal: Option<(&str, DirectoryRead)>,
) -> Result<Projected, InferenceError> {
    if id.is_nil() {
        return Err(INVALID);
    }
    let session_id = id.to_string();
    let mut transcript = String::new();
    let mut saw_user = false;
    let mut saw_assistant = false;
    let mut tools = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pending = None;
    let mut previous = None;
    let mut retained_parent: Option<Uuid> = None;
    let mut message_ids = BTreeSet::new();
    for (number, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut row: Value = serde_json::from_str(line).map_err(|_| INVALID)?;
        // Never replay a side conversation. Compaction markers and summaries
        // carry no message or grant and can be skipped like progress rows.
        if row["isSidechain"] == true {
            continue;
        }
        let role = match row["type"].as_str() {
            Some("user") => {
                saw_user = true;
                "user"
            }
            Some("assistant") => "assistant",
            _ => continue,
        };
        let message = &row["message"];
        if !saw_user
            || row["sessionId"].as_str() != Some(&session_id)
            || message["role"].as_str() != Some(role)
        {
            return Err(INVALID);
        }
        // The row UUID links SDK messages locally. A missing one can be
        // reconstructed without manufacturing a session or tool identity.
        let message_id = if row["uuid"].is_null() {
            let generated = Uuid::new_v5(&id, format!("message-{number}").as_bytes());
            row["uuid"] = serde_json::json!(generated);
            generated
        } else {
            row["uuid"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .filter(|id| !id.is_nil())
                .ok_or(INVALID)?
        };
        if !message_ids.insert(message_id) {
            return Err(INVALID);
        }
        if let Some(parent) = row["parentUuid"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            && message_ids.contains(&parent)
            && previous != Some(parent)
        {
            return Err(INVALID);
        }
        previous = Some(message_id);
        // Validate the original graph, but never resume from a thinking block.
        // The SDK can emit these as separate rows or beside the actual reply.
        if role == "assistant" && pending.is_none()
            && let Some(parts) = row["message"]["content"].as_array_mut()
            && !parts.is_empty()
        {
            parts.retain(|part| !matches!(part["type"].as_str(), Some("thinking" | "redacted_thinking")));
            if parts.is_empty() {
                continue;
            }
        }
        observe_content(
            &row["message"]["content"],
            role,
            &mut pending,
            &mut seen,
            &mut tools,
            proposal,
        )?;
        saw_assistant |= role == "assistant";
        // The SDK may parent a message to an interleaved progress record. The
        // saved linear dialogue contains only message nodes, so link those
        // nodes directly rather than leaving references to discarded records.
        row["parentUuid"] = serde_json::json!(retained_parent);
        retained_parent = Some(message_id);
        // Keep only fields consumed by the pinned SDK's message graph.
        row.as_object_mut().ok_or(INVALID)?.retain(|key, _| {
            matches!(
                key.as_str(),
                "type" | "uuid" | "parentUuid" | "sessionId" | "message" | "timestamp" | "version"
            )
        });
        transcript.push_str(&row.to_string());
        transcript.push('\n');
    }
    if saw_user && saw_assistant && pending.is_none() {
        Ok(Projected { transcript, tools })
    } else {
        Err(INVALID)
    }
}

fn observe_content(
    value: &Value,
    role: &str,
    pending: &mut Option<(String, Map<String, Value>)>,
    seen: &mut BTreeSet<String>,
    tools: &mut Vec<ToolExchange>,
    proposal: Option<(&str, DirectoryRead)>,
) -> Result<(), InferenceError> {
    if role == "user" && pending.is_none() && value.is_string() {
        return Ok(());
    }
    let blocks = value
        .as_array()
        .filter(|blocks| !blocks.is_empty())
        .ok_or(INVALID)?;
    if pending.is_some() && (role != "user" || blocks[0]["type"] != "tool_result") {
        return Err(INVALID);
    }
    for block in blocks {
        match block["type"].as_str() {
            Some("text") if block["text"].is_string() => {}
            Some("tool_use") if role == "assistant" && pending.is_none() => {
                let id = block["id"]
                    .as_str()
                    .filter(|id| valid_id(id))
                    .ok_or(INVALID)?;
                let expected = proposal
                    .filter(|(call, _)| *call == id)
                    .map_or(DirectoryRead::List, |(_, read)| read);
                let arguments = block["input"].as_object().ok_or(INVALID)?;
                if block["name"] != expected.wire_name()
                    || !expected.valid_arguments(&block["input"])
                    || !seen.insert(id.to_owned())
                {
                    return Err(INVALID);
                }
                *pending = Some((id.into(), arguments.clone()));
            }
            Some("tool_result")
                if role == "user" && block.get("is_error").is_none_or(|value| value == false) =>
            {
                let (id, arguments) = pending.take().ok_or(INVALID)?;
                let content = result_text(&block["content"]).ok_or(INVALID)?;
                if block["tool_use_id"] != id {
                    return Err(INVALID);
                }
                tools.push(ToolExchange {
                    id,
                    arguments,
                    content: content.into(),
                });
            }
            _ => return Err(INVALID),
        }
    }
    Ok(())
}

fn result_text(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| {
        let [part] = value.as_array()?.as_slice() else {
            return None;
        };
        (part["type"] == "text")
            .then(|| part["text"].as_str())
            .flatten()
    })
}

fn valid_id(id: &str) -> bool {
    crate::app::conversation::deep_tools::valid_call_id(id)
}

#[cfg(test)]
#[path = "tests/session/mod.rs"]
mod tests;
