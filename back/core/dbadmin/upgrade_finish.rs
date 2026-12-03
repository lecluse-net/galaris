//! Close an admitted native upgrade without letting a new delta select effects.

use std::{cell::Cell, collections::BTreeSet};

use serde_json::{Value, json};

use crate::{
    action_journal::{self, Action, PendingPreview, ScheduledAction},
    expansion_receipt::{self, ContractionReceipt, ExpansionReceipt},
    native_action::Catalogue,
    upgrade_contraction as atlas,
    upgrade_preflight::Request,
};

pub(crate) fn seal(
    schedule: &[ScheduledAction], pending: &[PendingPreview],
) -> Result<ContractionReceipt, String> {
    let open: BTreeSet<_> = pending.iter().map(PendingPreview::key).collect();
    let selected = |phase| -> Result<Vec<String>, String> {
        schedule.iter().filter(|entry| entry.action.phase == phase
            && (entry.triggered || open.contains(entry.action.key.as_str())))
            .map(|entry| {
                if !entry.native {
                    return Err(format!("cannot seal legacy DbAdmin {phase} action {:?}", entry.action.key));
                }
                Ok(entry.action.key.clone())
            }).collect::<Result<BTreeSet<_>, _>>().map(|keys| keys.into_iter().collect())
    };
    Ok(ContractionReceipt {
        before_expand: selected("before_expand")?,
        after_contract: selected("after_contract")?,
        intent: false,
        final_fingerprint: None,
    })
}

fn declarations<'a>(
    schedule: &'a [ScheduledAction], phase: &str, keys: &[String], sorted: bool,
) -> Result<Vec<&'a Action>, String> {
    let unique = keys.iter().collect::<BTreeSet<_>>();
    if unique.len() != keys.len() || (sorted && keys.windows(2).any(|pair| pair[0] >= pair[1])) {
        return Err(format!("invalid sealed DbAdmin {phase} action set"));
    }
    keys.iter().map(|key| {
        schedule.iter().find(|entry| entry.action.key == *key && entry.action.phase == phase && entry.native)
            .map(|entry| &entry.action)
            .ok_or_else(|| format!("unknown action {key:?} in sealed DbAdmin {phase} set"))
    }).collect()
}

fn original_after_contract_only(
    pending: &[PendingPreview], sealed: &[String],
) -> Result<BTreeSet<String>, String> {
    let mut keys = BTreeSet::new();
    for record in pending {
        let key = record.key();
        if record.phase() != "after_contract" || !record.compiled() || record.blocker().is_some()
            || sealed.binary_search_by(|name| name.as_str().cmp(key)).is_err()
            || !keys.insert(key.to_owned())
        {
            return Err(format!("DbAdmin action {key:?} blocks the sealed contraction"));
        }
    }
    Ok(keys)
}

pub(crate) async fn finish(
    request: &Request, catalogue: &Catalogue, schedule: &[ScheduledAction], receipt: &ExpansionReceipt,
    anchor: (&str, &str), observed: &str, active_target: &Cell<Option<String>>, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    let database = &request.database;
    stage.set("verify_contraction_receipts");
    let proof = receipt.contraction.as_ref().ok_or("prepared DbAdmin expansion has no sealed contraction")?;
    let after_dataset = receipt.after_dataset.as_deref().ok_or("prepared DbAdmin contraction has no sealed AFTER_DATASET set")?;
    let mut declaration_set = declarations(schedule, "before_expand", &proof.before_expand, true)?;
    declaration_set.extend(declarations(schedule, "after_expand", &receipt.after_expand, false)?);
    declaration_set.extend(declarations(schedule, "after_dataset", after_dataset, true)?);
    declaration_set.extend(declarations(schedule, "after_contract", &proof.after_contract, true)?);
    action_journal::verify_phase_receipts(database, &declaration_set).await?;
    let pending = action_journal::preview_schedule(database, schedule).await?;
    let mut open = original_after_contract_only(&pending, &proof.after_contract)?;
    if let Some(expected) = &proof.final_fingerprint {
        if !open.is_empty() || observed != expected {
            return Err("the completed DbAdmin contraction no longer matches its sealed receipts or schema".into());
        }
        stage.set("verify_completed_contraction");
        if atlas::verify_final(request, anchor.1, active_target).await? != *expected {
            return Err("public schema changed after completion of the DbAdmin contraction".into());
        }
        return Ok(converged(false, Vec::new()));
    }

    let mut current = proof.clone();
    let contracted = if observed == receipt.public_fingerprint {
        stage.set("admit_atlas_contraction");
        let admission = atlas::admit(request, &receipt.public_fingerprint, anchor.1).await?;
        if !current.intent {
            stage.set("record_contraction_intent");
            current = expansion_receipt::advance_contraction(database, anchor, &current, None).await?;
        }
        stage.set("atlas_contract");
        atlas::apply(request, &admission, active_target).await?
    } else {
        if !current.intent {
            return Err("public schema changed without a durable DbAdmin contraction intent".into());
        }
        stage.set("recover_atlas_contraction");
        atlas::Contracted {
            schema_changed: false,
            public_fingerprint: atlas::verify_final(request, anchor.1, active_target).await?,
        }
    };
    let mut executed = Vec::new();
    stage.set("after_contract");
    for key in &proof.after_contract {
        if !open.remove(key) { continue; }
        let outcome = catalogue.resume_sealed_action(database, key, "after_contract").await?;
        match outcome.status {
            "applied" | "already_satisfied" => executed.push(json!({"key": key, "status": outcome.status})),
            "skipped" => (),
            status => {
                let cause = outcome.message.as_deref().unwrap_or("no successful action receipt");
                return Err(format!("DbAdmin AFTER_CONTRACT action {key:?} returned {status}: {cause}"));
            }
        }
    }
    stage.set("verify_final_contraction");
    action_journal::verify_phase_receipts(database, &declaration_set).await?;
    action_journal::ensure_no_pending_actions(database).await?;
    let verified = atlas::verify_final(request, anchor.1, active_target).await?;
    if verified != contracted.public_fingerprint {
        return Err("public schema changed during DbAdmin AFTER_CONTRACT actions".into());
    }
    stage.set("record_convergence");
    expansion_receipt::advance_contraction(database, anchor, &current, Some(&verified)).await?;
    Ok(converged(contracted.schema_changed, executed))
}

fn converged(changed: bool, executed: Vec<Value>) -> Value {
    json!({
        "mode": "native_converged", "verdict": "converged", "schema_changed": changed,
        "after_contract_actions": executed, "pending_actions": [],
    })
}
