//! Resume explicitly admitted compiled actions on an existing canonical schema.

use std::io::{BufRead, Write};

use galaris_database::Settings;
use galaris_runtime_protocol::{receive, send};
use serde_json::{Value, json};

use crate::action_journal;
use crate::fresh_schema::{Request, verify_existing_then};
use crate::native_action::{Catalogue, Delta};

pub fn run(
    catalogue: &Catalogue,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin action recovery request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin action recovery: {error}"))?;
    let result = runtime.block_on(verify_existing_then(
        &request, resume(&request.database, catalogue),
    )).map_err(|error| format!(
        "DbAdmin action recovery at {}:{}: {}", file!(), line!(), request.database.scrub_secrets(&error),
    ))?;
    send(output, json!({"mode": "resumed_compiled_actions", "actions": result})).map_err(str::to_owned)
}

async fn resume(database: &Settings, catalogue: &Catalogue) -> Result<Vec<Value>, String> {
    let schedule = action_journal::resolve_schedule(
        &catalogue.compiled_candidates(), catalogue, &Delta::default(),
    )?;
    let pending = action_journal::preview_schedule(database, &schedule).await?;
    // Validate the entire pending set before the first transaction. A
    // canonical schema is not sufficient evidence for legacy-source actions.
    for record in &pending {
        if record.blocker().is_some() || record.phase() != "after_expand"
            || !catalogue.can_resume_on_current_schema(record.key())
        {
            return Err(format!("cannot resume DbAdmin action {:?} on the current schema", record.key()));
        }
    }
    let mut resumed = Vec::new();
    for record in &pending {
        let receipt = catalogue.resume_on_current_schema(database, record.key()).await?;
        if !matches!(receipt.status, "applied" | "already_satisfied") {
            let reason = receipt.message.as_deref().unwrap_or("the action did not commit a successful receipt");
            return Err(format!("DbAdmin action {:?} returned {}: {reason}", record.key(), receipt.status));
        }
        resumed.push(json!({"key": record.key(), "status": receipt.status}));
    }
    Ok(resumed)
}
