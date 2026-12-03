//! Compare the Rust readers to records persisted by the Python Task façade.

use std::error::Error;
use std::io::{self, BufRead};

use galaris_checkpoint::{inspect_task_checkpoint, read_task_history};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Reference {
    case: String,
    checkpoint: Value,
    expected_run_id: String,
    expected: Value,
    expected_history: Value,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut cases = std::collections::HashSet::new();
    let mut mismatches = 0;
    for line in io::stdin().lock().lines() {
        let reference: Reference = serde_json::from_str(&line?)?;
        let history_outcome =
            match read_task_history(reference.checkpoint.clone(), &reference.expected_run_id) {
                Ok(history) => json!({"history": history}),
                Err(error) => json!({"error": error}),
            };
        let outcome =
            match inspect_task_checkpoint(reference.checkpoint, &reference.expected_run_id) {
                Ok(recovery) => serde_json::to_value(recovery)?,
                Err(error) => json!({"error": error}),
            };
        let recovery_matches = outcome == reference.expected;
        let history_matches = history_outcome == reference.expected_history;
        if !recovery_matches || !history_matches {
            mismatches += 1;
        }
        println!(
            "{}",
            json!({
                "case": reference.case,
                "matches": recovery_matches && history_matches,
                "history_matches": history_matches,
                "history_error": history_outcome["error"],
                "error": outcome["error"],
                "actions": outcome["effects"].as_array().map(|effects| effects.iter().map(|effect| &effect["action"]).collect::<Vec<_>>()),
            })
        );
        if !cases.insert(reference.case) {
            return Err("Duplicate checkpoint reference".into());
        }
    }
    if cases.len() != 10 || mismatches != 0 {
        return Err(format!(
            "Expected ten checkpoint cases, got {} with {mismatches} mismatches",
            cases.len()
        )
        .into());
    }
    Ok(())
}
