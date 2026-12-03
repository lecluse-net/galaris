//! Admit the original AFTER_DATASET obligations and finish only that sealed set.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::Settings;
use serde_json::{Value, json};

use crate::action_journal::{self, Action, PendingPreview, ScheduledAction};
use crate::native_action::Catalogue;

const PHASE: &str = "after_dataset";

type Schedule<'a> = BTreeMap<&'a str, &'a ScheduledAction>;

fn by_key(schedule: &[ScheduledAction]) -> Result<Schedule<'_>, String> {
    let mut keys = BTreeMap::new();
    for entry in schedule {
        let key = entry.action.key.as_str();
        if keys.insert(key, entry).is_some() {
            return Err(format!("duplicate prepared DbAdmin action {key:?}"));
        }
    }
    Ok(keys)
}

#[derive(Clone, Copy)]
struct Pending<'a> {
    key: &'a str,
    phase: &'a str,
    compiled: bool,
    mismatched: bool,
}

impl<'a> From<&'a PendingPreview> for Pending<'a> {
    fn from(record: &'a PendingPreview) -> Self {
        Self {
            key: record.key(),
            phase: record.phase(),
            compiled: record.compiled(),
            mismatched: record.blocker().is_some(),
        }
    }
}

#[derive(Clone, Copy)]
enum Evidence {
    Original,
    Expanded,
    CompletedData,
}

fn pending_keys<'a>(
    schedule: &Schedule<'_>, pending: impl IntoIterator<Item = Pending<'a>>, evidence: Evidence,
) -> Result<BTreeSet<&'a str>, String> {
    let mut open = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for record in pending {
        let key = record.key;
        if !seen.insert(key) {
            return Err(format!("duplicate open DbAdmin action {key:?}"));
        }
        let Some(declaration) = schedule.get(key) else {
            return Err(format!("unresolved DbAdmin action {key:?} before AFTER_DATASET"));
        };
        if record.mismatched || record.phase != declaration.action.phase
            || record.compiled != declaration.native
        {
            return Err(format!("changed DbAdmin action receipt for {key:?} before AFTER_DATASET"));
        }
        if (matches!(evidence, Evidence::Expanded | Evidence::CompletedData) && record.phase == "before_expand")
            || (matches!(evidence, Evidence::CompletedData) && record.phase == "after_expand")
        {
            return Err(format!("earlier DbAdmin action {key:?} is unfinished before AFTER_DATASET"));
        }
        if record.phase == PHASE {
            if !record.compiled {
                return Err(format!("cannot run compiled DbAdmin AFTER_DATASET without legacy action {key:?}"));
            }
            open.insert(key);
        }
    }
    Ok(open)
}

fn verify_declaration(catalogue: &Catalogue, entry: &ScheduledAction) -> Result<(), String> {
    let action = &entry.action;
    let key = action.key.as_str();
    if !entry.native || action.phase != PHASE || !catalogue.spec(key).is_ok_and(|spec| {
        spec.phase == PHASE && spec.checksum == action.checksum && spec.required == action.required
            && spec.compatible_checksums.iter().copied().eq(action.compatible_checksums.iter().map(String::as_str))
    }) {
        return Err(format!("invalid compiled DbAdmin AFTER_DATASET declaration for {key:?}"));
    }
    Ok(())
}

fn seal<'a>(
    catalogue: &Catalogue, schedule: &[ScheduledAction], pending: impl IntoIterator<Item = Pending<'a>>,
) -> Result<Vec<String>, String> {
    let schedule = by_key(schedule)?;
    let open = pending_keys(&schedule, pending, Evidence::Original)?;
    let mut sealed = Vec::new();
    for (key, entry) in schedule {
        if entry.action.phase != PHASE || !(entry.triggered || open.contains(key)) {
            continue;
        }
        if !entry.native {
            return Err(format!("cannot run compiled DbAdmin AFTER_DATASET without legacy action {key:?}"));
        }
        verify_declaration(catalogue, entry)?;
        sealed.push(key.to_owned());
    }
    Ok(sealed)
}

/// Freeze the selected set against the original schema delta and journal before
/// staging any writes. A later schema delta cannot add a key to this set.
pub(crate) fn admit(
    catalogue: &Catalogue, schedule: &[ScheduledAction], pending: &[PendingPreview],
) -> Result<Vec<String>, String> {
    seal(catalogue, schedule, pending.iter().map(Pending::from))
}

fn sealed_declarations<'a>(
    catalogue: &Catalogue, schedule: &Schedule<'a>, sealed: &[String],
) -> Result<Vec<&'a Action>, String> {
    if sealed.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("invalid order or duplicate key in sealed DbAdmin AFTER_DATASET action set".into());
    }
    sealed.iter().map(|key| {
        let &entry = schedule.get(key.as_str())
            .ok_or_else(|| format!("unknown action {key:?} in sealed DbAdmin AFTER_DATASET set"))?;
        verify_declaration(catalogue, entry)?;
        Ok(&entry.action)
    }).collect()
}

fn open_within_seal<'a>(
    schedule: &Schedule<'_>, sealed: &[String], pending: impl IntoIterator<Item = Pending<'a>>, evidence: Evidence,
) -> Result<BTreeSet<&'a str>, String> {
    let open = pending_keys(schedule, pending, evidence)?;
    let admitted: BTreeSet<_> = sealed.iter().map(String::as_str).collect();
    if let Some(key) = open.iter().find(|key| !admitted.contains(**key)) {
        return Err(format!("DbAdmin action {key:?} is not admitted by the sealed AFTER_DATASET set"));
    }
    Ok(open)
}

async fn verified_open(
    database: &Settings, catalogue: &Catalogue, schedule: &[ScheduledAction], sealed: &[String], evidence: Evidence,
) -> Result<BTreeSet<String>, String> {
    let by_key = by_key(schedule)?;
    let declarations = sealed_declarations(catalogue, &by_key, sealed)?;
    // Missing or changed rows, including originally admitted terminal ones,
    // cannot be treated as permission to skip or restage a durable decision.
    action_journal::verify_phase_receipts(database, &declarations).await?;
    let pending = action_journal::preview_schedule(database, schedule).await?;
    Ok(open_within_seal(&by_key, sealed, pending.iter().map(Pending::from), evidence)?
        .into_iter().map(str::to_owned).collect())
}

/// Read-only verification of the frozen set, usable before resuming earlier
/// phases of the same expansion. Completed data is still needed for execution.
pub(crate) async fn verify(
    database: &Settings, catalogue: &Catalogue, schedule: &[ScheduledAction], sealed: &[String],
) -> Result<(), String> {
    verified_open(database, catalogue, schedule, sealed, Evidence::Expanded).await.map(|_| ())
}

/// The caller has verified the expansion fingerprint and the matching durable
/// data-phase receipt under the monitored update lock. No schema writes here.
pub(crate) async fn finish(
    database: &Settings, catalogue: &Catalogue, schedule: &[ScheduledAction], sealed: &[String], data_completed: bool,
) -> Result<Vec<Value>, String> {
    if !data_completed {
        return Err("prepared DbAdmin AFTER_DATASET requires a completed compiled data receipt".into());
    }
    let open = verified_open(database, catalogue, schedule, sealed, Evidence::CompletedData).await?;
    let mut executed = Vec::new();
    for key in sealed.iter().filter(|key| open.contains(key.as_str())) {
        // Even Always actions are retries here, never a new trigger. The
        // handler checks its own journal row under the worker's row lock.
        let result = catalogue.resume_sealed_action(database, key, PHASE).await?;
        match result.status {
            "applied" | "already_satisfied" => executed.push(json!({"key": key, "status": result.status})),
            // A concurrent completion is not our execution. The final
            // read-only verification still requires its terminal receipt.
            "skipped" => (),
            _ => {
                let reason = result.message.as_deref().unwrap_or("no successful action receipt");
                return Err(format!("DbAdmin AFTER_DATASET action {key:?} returned {}: {reason}", result.status));
            }
        }
    }
    if !verified_open(database, catalogue, schedule, sealed, Evidence::CompletedData).await?.is_empty() {
        return Err("sealed DbAdmin AFTER_DATASET obligations remain unfinished".into());
    }
    Ok(executed)
}

#[cfg(test)]
mod tests {
    use galaris_database::{Postgres, Transaction};

    use super::*;
    use crate::native_action::{ActionSpec, NativeAction, Trigger};

    struct Compiled(&'static str, &'static str);

    impl NativeAction for Compiled {
        fn spec(&self) -> ActionSpec {
            ActionSpec {
                key: self.0, phase: self.1, checksum: "compiled-v2", required: true,
                compatible_checksums: &["compiled-v1"], requires_schema: &[], when_any: &[Trigger::Always],
            }
        }

        async fn satisfied(&self, _: &mut Transaction<'_, Postgres>, _: &Settings) -> Result<bool, String> {
            panic!("pure admission tests do not inspect PostgreSQL")
        }

        async fn apply(&self, _: &mut Transaction<'_, Postgres>, _: &Settings, _: bool) -> Result<(), String> {
            panic!("pure admission tests never execute effects")
        }
    }

    fn compiled(items: &[(&'static str, &'static str, bool)]) -> (Catalogue, Vec<ScheduledAction>) {
        let mut catalogue = Catalogue::default();
        let schedule = items.iter().map(|&(key, phase, triggered)| {
            let entry = Compiled(key, phase);
            let action = entry.spec().journal();
            catalogue.register("test", entry).unwrap();
            ScheduledAction { action, triggered, native: true }
        }).collect();
        (catalogue, schedule)
    }

    fn pending<'a>(key: &'a str, phase: &'a str) -> Pending<'a> {
        Pending { key, phase, compiled: true, mismatched: false }
    }

    #[test]
    fn seals_original_triggers_and_open_retries_in_key_order_only() {
        let (catalogue, schedule) = compiled(&[
            ("z", PHASE, true), ("h", PHASE, false), ("a", PHASE, false),
            ("later", "after_contract", true), ("earlier", "after_expand", false),
        ]);
        assert_eq!(seal(&catalogue, &schedule, [
            pending("later", "after_contract"), pending("earlier", "after_expand"), pending("a", PHASE),
        ]).unwrap(), ["a", "z"]);
    }

    #[test]
    fn selected_optional_and_open_legacy_actions_both_block_admission() {
        let (catalogue, mut schedule) = compiled(&[("legacy", PHASE, true)]);
        schedule[0].native = false;
        schedule[0].action.required = false;
        assert!(seal(&catalogue, &schedule, []).unwrap_err().contains("legacy action"));
        schedule[0].triggered = false;
        assert!(seal(&catalogue, &schedule, []).unwrap().is_empty());
        assert!(seal(&catalogue, &schedule, [
            Pending { compiled: false, ..pending("legacy", PHASE) },
        ]).unwrap_err().contains("legacy action"));
    }

    #[test]
    fn rejects_unknown_revisions_and_changed_receipt_phase_before_writes() {
        let (catalogue, schedule) = compiled(&[("admitted", PHASE, false)]);
        assert!(seal(&catalogue, &schedule, [pending("unknown", PHASE)])
            .unwrap_err().contains("unresolved"));
        assert!(seal(&catalogue, &schedule, [
            Pending { mismatched: true, ..pending("admitted", PHASE) },
        ]).unwrap_err().contains("changed"));
        assert!(seal(&catalogue, &schedule, [pending("admitted", "after_contract")])
            .unwrap_err().contains("changed"));
    }

    #[test]
    fn declared_compatible_older_checksums_remain_valid_for_frozen_actions() {
        let (catalogue, schedule) = compiled(&[("admitted", PHASE, true)]);
        let sealed = seal(&catalogue, &schedule, []).unwrap();
        let by_key = by_key(&schedule).unwrap();
        let entries = sealed_declarations(&catalogue, &by_key, &sealed).unwrap();
        assert!(entries[0].accepts("compiled-v1"));
        assert!(entries[0].accepts("compiled-v2"));
        assert!(!entries[0].accepts("undisclosed-revision"));
    }

    #[test]
    fn seal_rejects_reordering_duplicates_unknown_ownership_and_catalogue_drift() {
        let (catalogue, mut schedule) = compiled(&[("a", PHASE, true), ("b", PHASE, false), ("c", "after_contract", false)]);
        let keys = by_key(&schedule).unwrap();
        for invalid in [vec!["b".into(), "a".into()], vec!["a".into(), "a".into()], vec!["removed".into()], vec!["c".into()]] {
            assert!(sealed_declarations(&catalogue, &keys, &invalid).is_err());
        }
        schedule[0].action.checksum = "changed-v3".into();
        assert!(sealed_declarations(&catalogue, &by_key(&schedule).unwrap(), &["a".into()]).is_err());
    }

    #[test]
    fn late_delta_does_not_add_actions_and_terminal_decisions_are_not_selected() {
        let (_, schedule) = compiled(&[("original", PHASE, true), ("late", PHASE, true)]);
        let schedule = by_key(&schedule).unwrap();
        let sealed = ["original".into()];
        assert!(open_within_seal(&schedule, &sealed, [], Evidence::CompletedData).unwrap().is_empty());
        assert_eq!(open_within_seal(&schedule, &sealed, [pending("original", PHASE)], Evidence::CompletedData).unwrap(),
                   BTreeSet::from(["original"]));
        assert!(open_within_seal(&schedule, &sealed, [pending("late", PHASE)], Evidence::CompletedData)
            .unwrap_err().contains("not admitted"));
    }

    #[test]
    fn open_prerequisites_are_rejected_after_the_corresponding_phase_proof() {
        let (_, schedule) = compiled(&[("before", "before_expand", true), ("expand", "after_expand", true),
                                       ("next", "after_contract", true)]);
        let schedule = by_key(&schedule).unwrap();
        assert!(open_within_seal(&schedule, &[], [pending("before", "before_expand")], Evidence::Expanded).is_err());
        assert!(open_within_seal(&schedule, &[], [pending("expand", "after_expand")], Evidence::Expanded).is_ok());
        assert!(open_within_seal(&schedule, &[], [pending("expand", "after_expand")], Evidence::CompletedData).is_err());
        assert!(open_within_seal(&schedule, &[], [pending("next", "after_contract")], Evidence::CompletedData).is_ok());
    }
}
