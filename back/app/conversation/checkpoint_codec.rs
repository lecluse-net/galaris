//! Authenticate stored conversation checkpoints and replay their bounded deltas.

use std::io::{BufRead, Read, Write};

use fernet::Fernet;
use galaris_checkpoint::policy::assess_scoped_deep;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) const MAX_RECORDS: usize = 32;
// PostgreSQL text storage bound, also enforced by the host for this command.
pub(crate) const MAX_STORED_BYTES: usize = (1 << 30) - 1;

pub struct CheckpointReader(Fernet);

impl CheckpointReader {
    pub fn new(key: &str) -> Option<Self> {
        Fernet::new(key).map(Self)
    }

    pub(crate) fn cipher(&self) -> &Fernet {
        &self.0
    }

    pub(crate) fn seal(&self, checkpoint: &Value) -> Result<String, &'static str> {
        let payload = serde_json::to_vec(checkpoint)
            .map_err(|_| "Invalid conversation checkpoint document.")?;
        Ok(self.0.encrypt(&payload))
    }

    fn authenticate(&self, record: &str) -> Result<Value, &'static str> {
        let bytes = self
            .0
            .decrypt(record)
            .map_err(|_| "Invalid conversation checkpoint authentication.")?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Invalid conversation checkpoint document.")?;
        if !value.is_object() {
            return Err("Invalid conversation checkpoint document.");
        }
        Ok(value)
    }

    pub fn waits_for_authorization(&self, record: &str) -> Result<bool, &'static str> {
        let value = self.authenticate(record)?;
        let checkpoint = value.get("checkpoint").unwrap_or(&value);
        if !checkpoint.is_object() {
            return Err("Invalid conversation checkpoint document.");
        }
        Ok(checkpoint["status"] == "waiting_for_authorization")
    }

    fn replay(&self, stored: &str) -> Result<Value, &'static str> {
        let mut records = stored.splitn(MAX_RECORDS + 1, '\n');
        let mut previous = records.next().unwrap_or_default();
        let mut current = self.authenticate(previous)?;
        for (index, record) in records.enumerate() {
            if index >= MAX_RECORDS - 1 {
                return Err("Invalid conversation checkpoint chain length.");
            }
            let mut delta = self.authenticate(record)?;
            if delta["parent"].as_str()
                != Some(&format!("{:x}", Sha256::digest(previous.as_bytes())))
            {
                return Err("Conversation checkpoint chain mismatch.");
            }
            let prefixes = delta["prefixes"]
                .as_object()
                .ok_or("Invalid conversation checkpoint prefix.")?
                .clone();
            let mut next = delta["checkpoint"].take();
            if !next.is_object() {
                return Err("Invalid conversation checkpoint document.");
            }
            for (field, count) in prefixes {
                if !matches!(field.as_str(), "message_history" | "effects") {
                    return Err("Invalid conversation checkpoint prefix.");
                }
                let count = count
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or("Invalid conversation checkpoint prefix.")?;
                let prior = current
                    .get_mut("data")
                    .and_then(|data| data.get_mut(&field))
                    .and_then(Value::as_array_mut)
                    .ok_or("Invalid conversation checkpoint prefix.")?;
                if count > prior.len() {
                    return Err("Invalid conversation checkpoint prefix.");
                }
                let changes = next
                    .get_mut("data")
                    .and_then(|data| data.get_mut(&field))
                    .and_then(Value::as_array_mut)
                    .ok_or("Invalid conversation checkpoint prefix.")?;
                let mut retained = std::mem::take(prior);
                retained.truncate(count);
                retained.append(changes);
                *changes = retained;
            }
            current = next;
            previous = record;
        }
        Ok(current)
    }

    pub(crate) fn replay_owned(
        &self,
        stored: &str,
        driver: &str,
        runtime: &str,
    ) -> Result<Value, &'static str> {
        if stored.len() > MAX_STORED_BYTES {
            return Err("Checkpoint exceeds PostgreSQL storage bound.");
        }
        let value = self.replay(stored)?;
        if value["driver_code"] != driver || value["runtime_run_id"] != runtime {
            return Err("Conversation checkpoint belongs to another runtime.");
        }
        Ok(value)
    }
}

#[derive(Deserialize)]
struct ReadRequest {
    key: String,
    size: usize,
    operation: ReadOperation,
    deep_owner: Option<DeepOwner>,
}

#[derive(Deserialize)]
struct DeepOwner {
    driver: String,
    submission: String,
    session: String,
}

impl DeepOwner {
    fn inspect(&self, checkpoint: Value) -> Value {
        if checkpoint["driver_code"] != self.driver
            || checkpoint["runtime_run_id"] != self.submission
        {
            return json!({});
        }
        match assess_scoped_deep(&checkpoint, &self.driver, &self.submission, &self.session) {
            Some(verdict) => json!({"status": checkpoint["status"], "assessment": verdict}),
            None if matches!(self.driver.as_str(), "rust_task_pilot" | "claude_embedded") => {
                json!({})
            }
            None => json!({"legacy": checkpoint}),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReadOperation {
    Replay,
    Waits,
    Seal,
    InspectDeep,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: ReadRequest =
        serde_json::from_value(receive(input)?).map_err(|_| "Invalid checkpoint request.")?;
    if request.size > MAX_STORED_BYTES {
        return Err("Checkpoint exceeds PostgreSQL storage bound.");
    }
    let mut stored = String::new();
    Read::take(input, request.size as u64)
        .read_to_string(&mut stored)
        .map_err(|_| "Invalid checkpoint record.")?;
    if stored.len() != request.size {
        return Err("Short checkpoint attachment.");
    }
    let reader =
        CheckpointReader::new(&request.key).ok_or("Invalid conversation checkpoint key.")?;
    let result = match request.operation {
        ReadOperation::Replay => reader.replay(&stored),
        ReadOperation::InspectDeep => {
            let owner = request.deep_owner.ok_or("Missing Deep checkpoint owner.")?;
            reader
                .replay(&stored)
                .map(|checkpoint| owner.inspect(checkpoint))
        }
        ReadOperation::Waits => reader
            .waits_for_authorization(stored.rsplit('\n').next().unwrap_or_default())
            .map(Value::Bool),
        ReadOperation::Seal => serde_json::from_str::<Value>(&stored)
            .map_err(|_| "Invalid conversation checkpoint document.")
            .and_then(|checkpoint| reader.seal(&checkpoint))
            .map(Value::String),
    };
    match result {
        Ok(value) => send(output, json!({"value": value})),
        Err(message) => send(output, json!({"error": message})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_retains_opaque_numbers_without_rounding() {
        let key = Fernet::generate_key();
        let reader = CheckpointReader::new(&key).unwrap();
        let source = r#"{"data":{"message_history":[{"opaque":{"sequence":2361183241434822606849}}]}}"#;
        // Seal the raw historical JSON to exercise decoding, not JSON construction.
        let stored = reader.cipher().encrypt(source.as_bytes());
        let restored = reader.replay(&stored).unwrap();

        assert_eq!(restored.to_string(), source);
    }
}
