use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::app::services::team_directory::{DirectoryRead, TEAM_NOT_FOUND_MESSAGE};

use super::{
    INVALID, InferenceError, Projected, ToolExchange, project_with_proposal,
    read_transcript, write_transcript,
};
#[cfg(test)]
use super::{WIRE_NAME, project};

const PENDING: &str = "Galaris is waiting for human authorization.";
const DENIED: &str = "The human authorization did not permit this tool call.";

#[cfg(test)]
#[path = "../tests/session/pending/mod.rs"]
mod tests;

/// A separate encrypted checkpoint payload for the single suspended directory
/// call. Its placeholder is deliberately invalid as an ordinary TextSession.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PendingToolSession {
    id: Uuid,
    provider_id: String,
    arguments: Map<String, Value>,
    transcript: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<ApprovalTapeFormat>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ApprovalTapeFormat {
    TeamMembersV1,
    AgentListV1,
}

pub(crate) enum ToolDecision<'a> {
    Approved(&'a str),
    TeamNotFound,
    Denied,
}

/// A text continuation materialized from an exact, resolved checkpoint.
/// This object cannot be deserialized or used as ordinary retained history.
pub(crate) struct ToolContinuation {
    pub(crate) id: Uuid,
    transcript: String,
    pub(crate) historical_tool_ids: Vec<String>,
    commitment: [u8; 32],
    read: DirectoryRead,
}

impl From<&ToolContinuation> for crate::app::inference::embedded_requests::ToolContinuation {
    fn from(value: &ToolContinuation) -> Self {
        Self { id: value.id, read: value.read().into(), commitment: value.commitment() }
    }
}

impl ToolContinuation {
    pub(crate) fn restore(&self, workspace: &Path) -> Result<(), InferenceError> {
        write_transcript(workspace, self.id, &self.transcript)
    }

    pub(crate) fn commitment(&self) -> [u8; 32] {
        self.commitment
    }

    pub(crate) fn read(&self) -> DirectoryRead {
        self.read
    }
}

use crate::app::inference::embedded_requests::ToolHistoryEntry;

#[cfg(test)]
pub(crate) fn tool_history_commitment(
    history: &[ToolHistoryEntry],
) -> Result<[u8; 32], InferenceError> {
    tool_history_commitment_for(history, DirectoryRead::List)
}

pub(crate) fn tool_history_commitment_for(
    history: &[ToolHistoryEntry],
    read: DirectoryRead,
) -> Result<[u8; 32], InferenceError> {
    let mut value = serde_json::to_value(history).map_err(|_| INVALID)?;
    value.sort_all_objects();
    let canonical = serde_json::to_vec(&value).map_err(|_| INVALID)?;
    let mut hash = Sha256::new();
    match read {
        DirectoryRead::List => hash.update(b"galaris:claude:approval-history:v1\0"),
        DirectoryRead::Members => hash.update(b"galaris:claude:team_members:approval-history:v1\0"),
        DirectoryRead::Agents => hash.update(b"galaris:claude:agent_list:approval-history:v1\0"),
    }
    hash.update(canonical);
    Ok(hash.finalize().into())
}

impl PendingToolSession {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    pub(crate) fn read(&self) -> DirectoryRead {
        match self.format {
            None => DirectoryRead::List,
            Some(ApprovalTapeFormat::AgentListV1) => DirectoryRead::Agents,
            Some(ApprovalTapeFormat::TeamMembersV1) => DirectoryRead::Members,
        }
    }

    #[cfg(test)]
    pub(crate) fn capture(
        workspace: &Path,
        id: Uuid,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        Self::capture_for(workspace, id, DirectoryRead::List, provider_id, arguments)
    }

    pub(crate) fn capture_for(
        workspace: &Path,
        id: Uuid,
        read: DirectoryRead,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        Self::from_raw_for(
            &read_transcript(workspace, id)?,
            id,
            read,
            provider_id,
            arguments,
        )
    }

    /// The hook can arrive before the SDK has flushed its assistant row.
    /// Only incomplete writes are pending. Once the call appears, enforce
    /// exactly the same identity and argument checks as for a stored tape.
    pub(in crate::bridge::claude_agent) fn capture_ready(
        workspace: &Path,
        id: Uuid,
        read: DirectoryRead,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Option<Self>, InferenceError> {
        let Some(raw) = super::current_transcript(workspace, id)? else {
            return Ok(None);
        };
        let mut found = false;
        let mut lines = raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .peekable();
        while let Some(line) = lines.next() {
            let row = match serde_json::from_str::<Value>(line) {
                Ok(row) => row,
                Err(error) if error.is_eof() && lines.peek().is_none() && !raw.ends_with('\n') => {
                    return Ok(None);
                }
                Err(_) => return Err(INVALID),
            };
            if row["isSidechain"] == true
                || !matches!(row["type"].as_str(), Some("assistant" | "user"))
            {
                continue;
            }
            if row["sessionId"] != json!(id) || row["type"] != row["message"]["role"] {
                return Err(INVALID);
            }
            found |= row["message"]["content"].as_array().is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block["type"] == "tool_use" && block["id"] == provider_id)
            });
        }
        found
            .then(|| Self::from_raw_for(&raw, id, read, provider_id, arguments))
            .transpose()
    }

    #[cfg(test)]
    fn from_raw(
        raw: &str,
        id: Uuid,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        Self::from_raw_for(raw, id, DirectoryRead::List, provider_id, arguments)
    }

    fn from_raw_for(
        raw: &str,
        id: Uuid,
        read: DirectoryRead,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Self, InferenceError> {
        let mut rows = Vec::new();
        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let row: Value = serde_json::from_str(line).map_err(|_| INVALID)?;
            if row["isSidechain"] == true {
                continue;
            }
            match row["type"].as_str() {
                Some("user" | "assistant") => rows.push(row),
                _ => {}
            }
        }
        let placeholder = match rows.last() {
            Some(row) if row["type"] == "user" => {
                if !is_error_result(row, provider_id) {
                    return Err(INVALID);
                }
                rows.pop()
            }
            Some(row) if row["type"] == "assistant" => None,
            _ => return Err(INVALID),
        };
        let assistant = rows
            .last()
            .filter(|row| row["type"] == "assistant")
            .ok_or(INVALID)?;
        let block = assistant["message"]["content"]
            .as_array()
            .and_then(|b| b.last())
            .ok_or(INVALID)?;
        if block["type"] != "tool_use"
            || block["name"] != read.wire_name()
            || block["id"] != provider_id
            || block["input"].as_object() != Some(arguments)
        {
            return Err(INVALID);
        }
        let mut result = placeholder.unwrap_or_else(|| {
            json!({
                "type": "user", "uuid": Uuid::new_v4(), "parentUuid": assistant["uuid"],
                "sessionId": id, "timestamp": assistant["timestamp"], "version": assistant["version"],
            })
        });
        // The rejected MCP response is evidence that this pair exists. Any
        // bytes supplied in that response are discarded before persistence.
        result["message"] = result_message(provider_id, PENDING, false);
        rows.push(result);
        let tape = encode_rows(&rows);
        let Projected { transcript, tools } =
            project_with_proposal(&tape, id, Some((provider_id, read)))?;
        require_last_pair(&tools, provider_id, arguments)?;
        Ok(Self {
            id,
            provider_id: provider_id.into(),
            arguments: arguments.clone(),
            transcript: replace_result(&transcript, provider_id, PENDING, true)?,
            format: match read {
                DirectoryRead::List => None,
                DirectoryRead::Members => Some(ApprovalTapeFormat::TeamMembersV1),
                DirectoryRead::Agents => Some(ApprovalTapeFormat::AgentListV1),
            },
        })
    }

    /// Validate the stored graph and recover the tool pairs from its ordinary
    /// prefix so the conversation owner can recheck their durable receipts.
    pub(crate) fn prior_tools(
        &self,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Vec<ToolExchange>, InferenceError> {
        let mut projection = self.inspect(provider_id, arguments)?;
        projection.tools.pop();
        Ok(projection.tools)
    }

    pub(crate) fn resolve(
        &self,
        provider_id: &str,
        arguments: &Map<String, Value>,
        decision: ToolDecision<'_>,
    ) -> Result<ToolContinuation, InferenceError> {
        let projection = self.inspect(provider_id, arguments)?;
        let (content, is_error) = match decision {
            ToolDecision::Approved(content) if !content.is_empty() => (content, false),
            ToolDecision::Approved(_) => return Err(INVALID),
            ToolDecision::TeamNotFound if self.read() == DirectoryRead::Members => {
                (TEAM_NOT_FOUND_MESSAGE, true)
            }
            ToolDecision::TeamNotFound => return Err(INVALID),
            ToolDecision::Denied => (DENIED, true),
        };
        let transcript = replace_result(&projection.transcript, provider_id, content, is_error)?;
        let historical_tool_ids = projection
            .tools
            .iter()
            .map(|tool| tool.id.clone())
            .collect();
        let mut history: Vec<_> = projection
            .tools
            .into_iter()
            .map(|tool| ToolHistoryEntry {
                id: tool.id,
                arguments: tool.arguments,
                content: tool.content,
                is_error: false,
            })
            .collect();
        let resolved = history.last_mut().ok_or(INVALID)?;
        resolved.content = content.into();
        resolved.is_error = is_error;
        let read = self.read();
        Ok(ToolContinuation {
            id: self.id,
            transcript,
            historical_tool_ids,
            commitment: tool_history_commitment_for(&history, read)?,
            read,
        })
    }

    fn inspect(
        &self,
        provider_id: &str,
        arguments: &Map<String, Value>,
    ) -> Result<Projected, InferenceError> {
        if self.provider_id != provider_id || self.arguments != *arguments {
            return Err(INVALID);
        }
        let (_, row) = last_row(&self.transcript)?;
        if row["type"] != "user" || row["message"] != result_message(provider_id, PENDING, true) {
            return Err(INVALID);
        }
        let validated = replace_result(&self.transcript, provider_id, PENDING, false)?;
        let projection =
            project_with_proposal(&validated, self.id, Some((provider_id, self.read())))?;
        require_last_pair(&projection.tools, provider_id, arguments)?;
        Ok(projection)
    }
}

fn is_error_result(row: &Value, provider_id: &str) -> bool {
    row["message"]["role"] == "user"
        && row["message"]["content"]
            .as_array()
            .is_some_and(|blocks| match blocks.as_slice() {
                [result] => {
                    result["type"] == "tool_result"
                        && result["tool_use_id"] == provider_id
                        && result["is_error"] == true
                }
                _ => false,
            })
}

fn require_last_pair(
    tools: &[ToolExchange],
    provider_id: &str,
    arguments: &Map<String, Value>,
) -> Result<(), InferenceError> {
    tools
        .last()
        .is_some_and(|tool| {
            tool.id == provider_id && tool.arguments == *arguments && tool.content == PENDING
        })
        .then_some(())
        .ok_or(INVALID)
}

fn result_message(provider_id: &str, content: &str, is_error: bool) -> Value {
    json!({"role":"user","content":[{
        "type":"tool_result","tool_use_id":provider_id,"is_error":is_error,
        "content":[{"type":"text","text":content}],
    }]})
}

fn encode_rows(rows: &[Value]) -> String {
    let mut transcript = String::new();
    for row in rows {
        transcript.push_str(&row.to_string());
        transcript.push('\n');
    }
    transcript
}

fn last_row(tape: &str) -> Result<(&str, Value), InferenceError> {
    let (prefix, row) = tape
        .strip_suffix('\n')
        .ok_or(INVALID)?
        .rsplit_once('\n')
        .ok_or(INVALID)?;
    Ok((prefix, serde_json::from_str(row).map_err(|_| INVALID)?))
}

fn replace_result(
    tape: &str,
    provider_id: &str,
    content: &str,
    is_error: bool,
) -> Result<String, InferenceError> {
    let (prefix, mut row) = last_row(tape)?;
    row["message"] = result_message(provider_id, content, is_error);
    Ok(format!("{prefix}\n{row}\n"))
}
