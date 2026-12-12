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

use crate::app::{harness::contracts::InferenceError, services::team_directory::DirectoryRead};

#[cfg(test)]
use crate::app::services::team_directory::WIRE_NAME;

mod pending;
pub(crate) use pending::{
    PendingToolSession, ToolContinuation, ToolDecision, ToolHistoryEntry, tool_history_commitment,
    tool_history_commitment_for,
};

const MAX_TRANSCRIPT: u64 = 4 * 1024 * 1024;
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

    /// Fork the validated SDK message graph without copying execution identity.
    /// An exchange with a tool belongs to its original lease and cannot follow it.
    pub(crate) fn fork_text_only(&self) -> Result<Option<Self>, InferenceError> {
        let projected = project(&self.transcript, self.id)?;
        if !projected.tools.is_empty() {
            return Ok(None);
        }
        let id = Uuid::new_v4();
        let mut previous = None;
        let mut transcript = String::with_capacity(projected.transcript.len());
        for line in projected.transcript.lines() {
            let mut row: Value = serde_json::from_str(line).map_err(|_| INVALID)?;
            let next = Uuid::new_v4();
            row["sessionId"] = serde_json::json!(id);
            row["uuid"] = serde_json::json!(next);
            row["parentUuid"] = serde_json::json!(previous);
            transcript.push_str(&row.to_string());
            transcript.push('\n');
            previous = Some(next);
        }
        Ok(Some(Self { id, transcript }))
    }
}

fn read_transcript(workspace: &Path, id: Uuid) -> Result<String, InferenceError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(transcript_path(workspace, id))
        .map_err(|_| INVALID)?;
    if !file.metadata().map_err(|_| INVALID)?.is_file() {
        return Err(INVALID);
    }
    let mut raw = String::new();
    file.take(MAX_TRANSCRIPT + 1)
        .read_to_string(&mut raw)
        .map_err(|_| INVALID)?;
    Ok(raw)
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
    if id.is_nil() || raw.len() as u64 > MAX_TRANSCRIPT {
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
    let mut message_ids = BTreeSet::new();
    for line in raw.lines() {
        let mut row: Value = serde_json::from_str(line).map_err(|_| INVALID)?;
        let role = match row["type"].as_str() {
            Some("user") => {
                saw_user = true;
                "user"
            }
            Some("assistant") => {
                saw_assistant = true;
                "assistant"
            }
            Some("summary" | "compact_boundary") => return Err(INVALID),
            _ => continue,
        };
        let message = &row["message"];
        if !saw_user
            || row["sessionId"].as_str() != Some(&session_id)
            || row["isSidechain"] == true
            || message["role"].as_str() != Some(role)
        {
            return Err(INVALID);
        }
        observe_content(
            &message["content"],
            role,
            &mut pending,
            &mut seen,
            &mut tools,
            proposal,
        )?;
        let message_id = row["uuid"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .filter(|id| !id.is_nil())
            .ok_or(INVALID)?;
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
        // The SDK may parent a message to an interleaved progress record. The
        // saved linear dialogue contains only message nodes, so link those
        // nodes directly rather than leaving references to discarded records.
        row["parentUuid"] = serde_json::json!(previous);
        previous = Some(message_id);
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
    if saw_user && saw_assistant && pending.is_none() && transcript.len() as u64 <= MAX_TRANSCRIPT {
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
                if block["tool_use_id"] != id || content.chars().count() > 4_000 {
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
    !id.is_empty()
        && id.len() <= 200
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn continuity_rejects_opaque_blocks_and_foreign_session_ids() {
        let id = Uuid::new_v4();
        let user = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user","content":"Synthetic prompt"}});
        let assistant = json!({"type":"assistant","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"assistant",
            "content":[{"type":"text","text":"Synthetic answer"}]}});
        let trace = format!("{user}\n{assistant}\n");
        assert!(project(&trace, id).is_ok());
        assert_eq!(project(&trace, Uuid::new_v4()).unwrap_err(), INVALID);
        let original = TextSession {
            id,
            transcript: trace,
        };
        let fork = original.fork_text_only().unwrap().unwrap();
        assert_ne!(fork.id, id);
        let rows: Vec<Value> = fork
            .transcript
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows[0]["message"], user["message"]);
        assert_eq!(rows[1]["message"], assistant["message"]);
        assert_ne!(rows[0]["uuid"], user["uuid"]);
        assert_ne!(rows[1]["uuid"], assistant["uuid"]);
        assert!(rows[0]["parentUuid"].is_null());
        assert_eq!(rows[1]["parentUuid"], rows[0]["uuid"]);
        assert!(project(&fork.transcript, fork.id).is_ok());
        for kind in ["tool_use", "thinking", "image"] {
            let mut opaque = assistant.clone();
            opaque["message"]["content"][0]["type"] = json!(kind);
            assert_eq!(
                project(&format!("{user}\n{opaque}\n"), id).unwrap_err(),
                INVALID
            );
        }
    }

    #[test]
    fn continuity_requires_exactly_paired_directory_blocks() {
        let id = Uuid::new_v4();
        let user = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user","content":"Synthetic prompt"}});
        let progress = Uuid::new_v4();
        let tool = json!({"type":"assistant","uuid":Uuid::new_v4(),"parentUuid":progress,"sessionId":id,"message":{"role":"assistant",
            "content":[{"type":"tool_use","id":"toolu_saved","name":WIRE_NAME,"input":{"limit":1}}]}});
        let answer = json!({"type":"user","uuid":Uuid::new_v4(),"sessionId":id,"message":{"role":"user",
            "content":[{"type":"tool_result","tool_use_id":"toolu_saved","content":[{"type":"text","text":"Synthetic receipt"}]}]}});
        let progress = json!({"type":"progress","uuid":progress});
        let saved = project(&format!("{user}\n{progress}\n{tool}\n{answer}\n"), id).unwrap();
        assert_eq!(saved.tools[0].id, "toolu_saved");
        assert_eq!(saved.tools[0].arguments["limit"], 1);
        assert_eq!(saved.tools[0].content, "Synthetic receipt");
        let mut lines = saved
            .transcript
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap());
        assert_eq!(lines.next().unwrap()["uuid"], user["uuid"]);
        assert_eq!(lines.next().unwrap()["parentUuid"], user["uuid"]);
        assert_eq!(lines.next().unwrap()["parentUuid"], tool["uuid"]);
        assert!(
            TextSession {
                id,
                transcript: saved.transcript
            }
            .fork_text_only()
            .unwrap()
            .is_none()
        );
        assert!(project(&format!("{user}\n{tool}\n"), id).is_err());
        assert!(project(&format!("{user}\n{tool}\n{answer}\n{tool}\n{answer}\n"), id).is_err());
        let mut mismatched = answer;
        mismatched["message"]["content"][0]["tool_use_id"] = json!("toolu_unrelated");
        assert!(project(&format!("{user}\n{tool}\n{mismatched}\n"), id).is_err());
    }
}
