//! Wire access to the pure checkpoint policy.

use std::io::{BufRead, Read, Write};

use galaris_checkpoint::policy::{
    JournalCipher, assess_owned, prepare_retry, restore_task_journal,
};
use galaris_runtime_protocol::{receive, send};
use serde_json::{Value, json};

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request = receive(input)?;
    let cipher = request["key"].as_str().and_then(JournalCipher::new);
    let checkpoint = if let Some(size) = request["checkpoint_size"].as_u64() {
        if size >= 1 << 30 {
            return Err("Checkpoint exceeds PostgreSQL storage bound.");
        }
        let mut bytes = Vec::new();
        input
            .take(size)
            .read_to_end(&mut bytes)
            .map_err(|_| "Invalid checkpoint attachment.")?;
        if bytes.len() as u64 != size {
            return Err("Short checkpoint attachment.");
        }
        serde_json::from_slice::<Value>(&bytes).map_err(|_| "Invalid checkpoint attachment.")?
    } else {
        request["checkpoint"].clone()
    };
    if request["operation"] == "repair_internal_history" {
        let mode = request["mode"].as_str().ok_or("Missing checkpoint repair mode.")?;
        return match galaris_checkpoint::repair::apply(mode, checkpoint) {
            Ok(response) => send(output, response),
            Err(error) => send(output, json!({"repair_error": error})),
        };
    }
    if request["operation"] == "restore_task" {
        let task = request["task"]
            .as_str()
            .ok_or("Missing Task journal owner.")?;
        return match restore_task_journal(&checkpoint, cipher.as_ref(), task) {
            Ok(document) => send(output, json!({"journal": document})),
            Err(error) => send(output, json!({"error": error})),
        };
    }
    send(
        output,
        json!({"assessment": assess_owned(&checkpoint, cipher.as_ref(), None), "retry": prepare_retry(&checkpoint)}),
    )
}
