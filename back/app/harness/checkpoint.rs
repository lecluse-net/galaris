//! Durable checkpoint formats for runs owned by Work and Conversation.

use std::{error::Error, fmt};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::core::params::crypto::Encryption;

pub(crate) mod effects;
pub(crate) mod pydantic;
mod rig;

pub(crate) use rig::{RigCheckpoint, RigProgress, RigRecovery};

const CLAUDE_FORMAT: &str = "galaris.claude-effects/v1";
const MAX_RECORDS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckpointFormat {
    Pydantic(u64),
    Claude,
    Rig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckpointError {
    InvalidEnvelope,
    UnsupportedVersion,
    WrongRun,
    InvalidHistory,
    InvalidJournal,
    InvalidChain,
    Authentication,
}

impl fmt::Display for CheckpointError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidEnvelope => "Invalid agent checkpoint.",
            Self::UnsupportedVersion => "Unsupported agent checkpoint version.",
            Self::WrongRun => "The checkpoint belongs to another run or driver.",
            Self::InvalidHistory => "Invalid checkpoint message history.",
            Self::InvalidJournal => "Invalid checkpoint effect journal.",
            Self::InvalidChain => "Invalid encrypted checkpoint chain.",
            Self::Authentication => "The checkpoint could not be authenticated.",
        })
    }
}

impl Error for CheckpointError {}

/// Keeps the original JSON, including provider transcripts and unknown fields.
/// The run owner decides whether to resume. The effect service authorizes dispatch.
#[derive(Clone)]
pub(crate) struct Checkpoint {
    format: CheckpointFormat,
    payload: Value,
}

impl Checkpoint {
    pub(crate) fn read(
        payload: Value,
        expected_driver: &str,
        expected_run: &str,
    ) -> Result<Self, CheckpointError> {
        validate_envelope(&payload, expected_driver, expected_run)?;
        let data = &payload["data"];
        let format = checkpoint_format(data, expected_driver)?;
        if format == CheckpointFormat::Rig {
            RigCheckpoint::read_payload(&payload)?;
            return Ok(Self { format, payload });
        }
        if let Some(history) = data.get("message_history") {
            validate_history(history, format)?;
        }
        let effects = data.get("effects");
        if (format == CheckpointFormat::Claude && effects.is_none())
            || effects.is_some_and(|effects| {
                !effects
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_object))
            })
        {
            return Err(CheckpointError::InvalidJournal);
        }
        Ok(Self { format, payload })
    }

    /// Round checkpoints may be a single legacy snapshot or a bounded chain.
    /// A delta authenticates the previous ciphertext and may retain only prefixes
    /// of the two arrays the Python checkpoint writer tracks.
    pub(crate) fn read_encrypted(
        stored: &str,
        encryption: &Encryption,
        expected_driver: &str,
        expected_run: &str,
    ) -> Result<Self, CheckpointError> {
        let mut records = stored.splitn(MAX_RECORDS + 1, '\n');
        let mut previous = records.next().ok_or(CheckpointError::InvalidChain)?;
        let mut checkpoint = Self::read(
            decrypt(encryption, previous)?,
            expected_driver,
            expected_run,
        )?;
        for (index, record) in records.enumerate() {
            if index >= MAX_RECORDS - 1 {
                return Err(CheckpointError::InvalidChain);
            }
            let mut delta = decrypt(encryption, record)?;
            let parent = format!("{:x}", Sha256::digest(previous.as_bytes()));
            if delta["parent"].as_str() != Some(&parent) {
                return Err(CheckpointError::InvalidChain);
            }
            let mut next = delta
                .get_mut("checkpoint")
                .map(Value::take)
                .ok_or(CheckpointError::InvalidChain)?;
            validate_envelope(&next, expected_driver, expected_run)?;
            let prefixes = delta["prefixes"]
                .as_object()
                .ok_or(CheckpointError::InvalidChain)?;
            for (name, count) in prefixes {
                copy_prefix(&mut checkpoint.payload, &mut next, name, count)?;
            }
            checkpoint = Self::read(next, expected_driver, expected_run)?;
            previous = record;
        }
        Ok(checkpoint)
    }

    /// Model admission trusts the same snapshot as recovery. A broken or
    /// truncated prefix must not authorize work via an otherwise valid tail.
    pub(crate) fn status_from_encrypted(
        stored: &str,
        encryption: &Encryption,
        expected_driver: &str,
        expected_run: &str,
    ) -> Result<String, CheckpointError> {
        Ok(
            Self::read_encrypted(stored, encryption, expected_driver, expected_run)?
                .status()
                .into(),
        )
    }

    #[cfg(test)]
    pub(crate) fn format(&self) -> CheckpointFormat {
        self.format
    }

    pub(crate) fn status(&self) -> &str {
        // The envelope check establishes this field before constructing Self.
        self.payload["status"].as_str().expect("validated status")
    }

    pub(crate) fn message_history(&self) -> Option<&[Value]> {
        self.payload["data"]["message_history"]
            .as_array()
            .map(Vec::as_slice)
    }

    pub(crate) fn into_value(self) -> Value {
        self.payload
    }

    pub(crate) fn into_rig(self) -> Result<RigCheckpoint, CheckpointError> {
        if self.format != CheckpointFormat::Rig {
            return Err(CheckpointError::UnsupportedVersion);
        }
        RigCheckpoint::read_payload(&self.payload)
    }

    /// Compare a saved transcript with the caller's independently admitted
    /// input. Pydantic persists the current prompt as the final request. Rig
    /// keeps it separate. Never import instructions or turns from the journal.
    pub(crate) fn matches_text_restart(
        &self,
        history: &[super::contracts::PromptMessage],
        system: &str,
        prompt: &str,
    ) -> bool {
        use super::contracts::PromptRole;
        if !self.permits_text_restart() {
            return false;
        }
        let messages = self.message_history().unwrap_or_default();
        if !matches!(self.format, CheckpointFormat::Pydantic(_)) || messages.is_empty() {
            return serde_json::json!(messages) == serde_json::json!(history);
        }
        if messages.len() != history.len() + 1 {
            return false;
        }
        messages.iter().enumerate().all(|(index, message)| {
            let (kind, part_kind, content) = match history.get(index) {
                None => ("request", "user-prompt", prompt),
                Some(turn) => match turn.role {
                    PromptRole::User => ("request", "user-prompt", turn.content.as_str()),
                    PromptRole::Assistant => ("response", "text", turn.content.as_str()),
                    _ => return false,
                },
            };
            if message["kind"] != kind || !message["instructions"].is_null() {
                return false;
            }
            let plain = |part: &Value, tag: &str, expected: &str| {
                part["part_kind"] == tag
                    && part["content"].as_str() == Some(expected)
                    && part.as_object().is_some_and(|fields| {
                        fields.iter().all(|(k, v)| {
                            v.is_null()
                                || matches!(k.as_str(), "part_kind" | "content" | "timestamp")
                        })
                    })
            };
            match message["parts"].as_array().map(Vec::as_slice) {
                Some([part]) => plain(part, part_kind, content),
                Some([prefix, part]) if index == 0 && kind == "request" && !system.is_empty() => {
                    plain(prefix, "system-prompt", system) && plain(part, part_kind, content)
                }
                _ => false,
            }
        })
    }

    /// Eligibility for a text-only restart. A runtime that cannot reattach to
    /// the original tool call must ask the effect owner to inspect other states.
    pub(crate) fn permits_text_restart(&self) -> bool {
        if self.format == CheckpointFormat::Rig {
            return RigCheckpoint::read_payload(&self.payload)
                .is_ok_and(|checkpoint| matches!(checkpoint.recovery(), RigRecovery::Text(_)));
        }
        if !matches!(self.status(), "running" | "interrupted") {
            return false;
        }
        let data = &self.payload["data"];
        match self.format {
            CheckpointFormat::Pydantic(_) if data["resume_safe"] != true => return false,
            CheckpointFormat::Claude if !data["sdk_session"].is_null() => return false,
            _ => {}
        }
        if data["waiting_for_children"] == true || data["child_wait_requested"] == true {
            return false;
        }
        if self.message_history().is_some_and(|messages| {
            messages.iter().any(|message| {
                message["parts"].as_array().is_none_or(|parts| {
                    parts.iter().any(|part| {
                        !matches!(
                            part["part_kind"].as_str(),
                            Some("system-prompt" | "user-prompt" | "text" | "thinking")
                        )
                    })
                })
            })
        }) {
            return false;
        }
        data["effects"].as_array().is_none_or(|effects| {
            effects.iter().all(|effect| match self.format {
                CheckpointFormat::Pydantic(version) => match effect["status"].as_str() {
                    Some("failed") => effect["outcome"] == "rejected",
                    Some("error_reported") => {
                        matches!(version, 4 | 5)
                            && effect["outcome"] == "rejected"
                            && effect["native_document_creation"] != true
                            && matches!(
                                effect["effect_policy"].as_str(),
                                Some("read" | "idempotent" | "non_idempotent")
                            )
                            && effect["result"]["schema"] == "galaris.tool-error/v1"
                            && effect["result"]["status"] == "error"
                            && effect["result"]["outcome"] == "rejected"
                    }
                    Some("interrupted") => matches!(
                        effect["effect_policy"].as_str(),
                        Some("read" | "idempotent")
                    ),
                    _ => false,
                },
                CheckpointFormat::Claude => effect["status"] == "rejected",
                CheckpointFormat::Rig => false,
            })
        })
    }
}

fn validate_envelope(
    payload: &Value,
    expected_driver: &str,
    expected_run: &str,
) -> Result<(), CheckpointError> {
    let fields = payload
        .as_object()
        .ok_or(CheckpointError::InvalidEnvelope)?;
    if fields
        .get("schema_version")
        .is_some_and(|version| version.as_u64() != Some(1))
    {
        return Err(CheckpointError::UnsupportedVersion);
    }
    if expected_driver.trim().is_empty()
        || expected_run.trim().is_empty()
        || payload["driver_code"].as_str() != Some(expected_driver)
        || payload["runtime_run_id"].as_str() != Some(expected_run)
    {
        return Err(CheckpointError::WrongRun);
    }
    if payload["status"].as_str().is_none_or(str::is_empty)
        || !payload["data"].is_object()
        || fields
            .get("result")
            .is_some_and(|result| !result.is_object() && !result.is_null())
    {
        return Err(CheckpointError::InvalidEnvelope);
    }
    if payload["result"]
        .get("schema_version")
        .is_some_and(|version| {
            !matches!(
                version.as_str(),
                Some("galaris.execution-result/v1" | "galaris.execution-result/v2")
            )
        })
    {
        return Err(CheckpointError::UnsupportedVersion);
    }
    Ok(())
}

fn checkpoint_format(data: &Value, driver: &str) -> Result<CheckpointFormat, CheckpointError> {
    match driver {
        "internal" if data["format"] == rig::FORMAT => Ok(CheckpointFormat::Rig),
        "internal"
            if data["format"]
                .as_str()
                .is_some_and(|format| format.starts_with(rig::PREFIX)) =>
        {
            Err(CheckpointError::UnsupportedVersion)
        }
        "internal" => data["version"]
            .as_u64()
            .filter(|version| (1..=5).contains(version))
            .map(CheckpointFormat::Pydantic)
            .ok_or(CheckpointError::UnsupportedVersion),
        "claude_embedded" if data["format"] == CLAUDE_FORMAT => Ok(CheckpointFormat::Claude),
        _ => Err(CheckpointError::UnsupportedVersion),
    }
}

fn validate_history(history: &Value, format: CheckpointFormat) -> Result<(), CheckpointError> {
    let messages = history.as_array().ok_or(CheckpointError::InvalidHistory)?;
    if matches!(format, CheckpointFormat::Pydantic(_))
        && messages.iter().any(|message| {
            !matches!(message["kind"].as_str(), Some("request" | "response"))
                || message["parts"].as_array().is_none_or(|parts| {
                    parts
                        .iter()
                        .any(|part| part["part_kind"].as_str().is_none_or(str::is_empty))
                })
        })
    {
        return Err(CheckpointError::InvalidHistory);
    }
    Ok(())
}

fn decrypt(encryption: &Encryption, record: &str) -> Result<Value, CheckpointError> {
    let payload = encryption
        .decrypt(record)
        .map_err(|_| CheckpointError::Authentication)?;
    serde_json::from_str(&payload).map_err(|_| CheckpointError::InvalidEnvelope)
}

fn copy_prefix(
    prior: &mut Value,
    next: &mut Value,
    name: &str,
    count: &Value,
) -> Result<(), CheckpointError> {
    if !matches!(name, "message_history" | "effects") {
        return Err(CheckpointError::InvalidChain);
    }
    let count = count
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .filter(|&count| count > 0)
        .ok_or(CheckpointError::InvalidChain)?;
    let from = prior["data"][name]
        .as_array_mut()
        .filter(|items| count <= items.len())
        .ok_or(CheckpointError::InvalidChain)?;
    let to = next["data"][name]
        .as_array_mut()
        .ok_or(CheckpointError::InvalidChain)?;
    let mut prefix = std::mem::take(from);
    prefix.truncate(count);
    prefix.append(to);
    *to = prefix;
    Ok(())
}

#[cfg(test)]
mod tests;
