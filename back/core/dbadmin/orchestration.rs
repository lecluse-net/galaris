//! Own the convergence sequence and safety decisions while effects migrate.

use std::{collections::BTreeSet, io::{BufRead, Write}, path::PathBuf};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use galaris_database::Settings;

use crate::action_journal::{self, Candidate, ScheduledAction};
use crate::atlas_sync::AtlasSync;
use crate::atlas_target::TargetRequest;
use crate::enum_upgrade::{EnumRequest, Mappings, SessionContext, Transition};
use crate::native_action::{Catalogue, Delta, Receipt as ActionReceipt};
use crate::native_data::{self, Kind, Receipt as DataReceipt, ReconcileContext, ReconcileEvent};
use crate::postgres::{self, RequiredColumn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    Plan,
    Preflight,
    Preview,
    StageData,
    StageActions,
    ValidateActions,
    BeforeExpand,
    PrepareEnums,
    Expand,
    VerifyExpansion,
    AfterExpand,
    Datasets,
    Reconcilers,
    DatasetCommitted,
    AfterDataset,
    CheckRequiredColumns,
    Contract,
    AfterContract,
    VerifyFinal,
    ValidateFinalScope,
}

impl Step {
    fn action_phase(self) -> Option<&'static str> {
        Some(match self {
            Self::BeforeExpand => "before_expand",
            Self::AfterExpand => "after_expand",
            Self::AfterDataset => "after_dataset",
            Self::AfterContract => "after_contract",
            _ => return None,
        })
    }
}

#[derive(Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Issues {
    #[default]
    None,
    Nonfatal,
    Fatal,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Converged,
    Staged,
    Degraded,
    Fatal,
}

impl Issues {
    fn verdict(self, missing: bool) -> Verdict {
        match self {
            Self::Fatal => Verdict::Fatal,
            Self::Nonfatal => Verdict::Degraded,
            Self::None if missing => Verdict::Staged,
            Self::None => Verdict::Converged,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    dry_run: bool,
    database: Option<Settings>,
    atlas: Option<AtlasConfiguration>,
    #[serde(default)]
    native_actions: bool,
    data_root: Option<PathBuf>,
    #[serde(default)]
    protected_names: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AtlasConfiguration {
    nonce: String,
    target_sql: Option<String>,
    timeout_ms: u32,
    expansion_config: String,
}

struct NativeAtlas {
    database: Settings,
    configuration: AtlasConfiguration,
    runtime: tokio::runtime::Runtime,
    attempt: u8,
}

impl NativeAtlas {
    fn new(database: Settings, configuration: AtlasConfiguration) -> Result<Self, String> {
        let nonce = &configuration.nonce;
        if nonce.len() != 30 || !nonce.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
            return Err("invalid DbAdmin comparison schema nonce".into());
        }
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|error| format!("start DbAdmin infrastructure runtime: {error}"))?;
        Ok(Self { database, configuration, runtime, attempt: 0 })
    }

    fn run(
        &mut self, output: &mut impl Write, step: Step, columns: &[RequiredColumn],
        dry_run: bool, preserve_data: bool,
    ) -> Result<bool, String> {
        self.attempt += 1;
        let config = &self.configuration;
        let schema = format!("dbadmin_dev_{}{:02x}", config.nonce, self.attempt);
        send(output, json!({"kind": "atlas_begin", "step": step, "schema": schema}))
            .map_err(str::to_owned)?;
        let operation = AtlasSync {
            target: TargetRequest {
                database: self.database.clone(), schema: schema.clone(), target_sql: config.target_sql.clone(),
                statement_timeout_ms: config.timeout_ms, nullable_columns: columns.to_vec(),
            },
            timeout_ms: config.timeout_ms,
            dry_run,
            expansion_config: preserve_data.then(|| config.expansion_config.clone()),
        };
        let result = self.runtime.block_on(operation.run());
        send(output, json!({
            "kind": "atlas_end", "step": step, "schema": schema,
            "dry_run": dry_run, "report": result.as_ref().ok(), "error": result.as_ref().err(),
        })).map_err(str::to_owned)?;
        result.map(|value| value.changed)
    }

    fn validate_public_scope(&self) -> Result<(), String> {
        let objects = self.runtime.block_on(postgres::unsupported_objects(&self.database))?;
        if objects.is_empty() {
            return Ok(());
        }
        Err(format!("Cannot verify complete public schema: SQL objects are absent from the declared Atlas target: {}", objects.join(", ")))
    }

    fn plan(&self, output: &mut impl Write) -> Result<(ColumnEvidence, Vec<Transition>, Delta), String> {
        let config = &self.configuration;
        let evidence = self.runtime.block_on(TargetRequest {
            database: self.database.clone(),
            schema: format!("dbadmin_dev_{}00", config.nonce),
            target_sql: config.target_sql.clone(),
            statement_timeout_ms: config.timeout_ms,
            nullable_columns: Vec::new(),
        }.evidence())?;
        send(output, json!({"kind": "schema_plan", "plan": evidence.raw.to_string()})).map_err(str::to_owned)?;
        Ok((ColumnEvidence { columns: evidence.required_columns }, evidence.enums, evidence.delta))
    }

    fn enums(&self, transitions: Vec<Transition>, evidence: EnumEvidence, apply: bool) -> Result<(), String> {
        self.runtime.block_on(EnumRequest {
            database: self.database.clone(), transitions, context: evidence.context,
            apply, mappings: evidence.mappings,
        }.run())
    }

    fn check_required_columns(
        &self, output: &mut impl Write, columns: &[RequiredColumn],
    ) -> Result<ColumnEvidence, String> {
        let checks = self.runtime.block_on(postgres::check_columns(&self.database, columns))?;
        let columns = columns.iter().zip(checks).filter_map(|(column, missing)| {
            missing.then(|| column.clone())
        }).collect();
        let result = ColumnEvidence { columns };
        send(output, json!({"kind": "required_columns", "columns": result.columns})).map_err(str::to_owned)?;
        Ok(result)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ColumnEvidence {
    #[serde(default)]
    columns: Vec<RequiredColumn>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnumEvidence {
    context: Option<SessionContext>,
    mappings: Mappings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt<T> {
    id: u32,
    step: Step,
    evidence: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ack {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionCandidates {
    candidates: Vec<Candidate>,
}

struct NativeActions<'a> {
    catalogue: &'a Catalogue,
    delta: Delta,
    schedule: Vec<ScheduledAction>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DataCandidates {
    candidates: Vec<native_data::Candidate>,
    after_commit: BTreeSet<String>,
}

struct NativeData<'a> {
    catalogue: &'a native_data::Catalogue,
    plan: native_data::Plan,
    after_commit: BTreeSet<String>,
    file_root: PathBuf,
    protected_values: Vec<String>,
}

impl NativeData<'_> {
    fn scrub(&self, database: &Settings, message: &str) -> String {
        let mut detail = message.to_owned();
        for value in &self.protected_values {
            detail = detail.replace(value, "***");
        }
        database.scrub_secrets(&detail).chars().filter(|ch| *ch != '\0').take(4_000).collect()
    }
}

struct Orchestrator<'a, I, O> {
    input: &'a mut I,
    output: &'a mut O,
    id: u32,
    atlas: Option<NativeAtlas>,
}

struct Outcome {
    verdict: Verdict,
    failure: Option<&'static str>,
}

impl Outcome {
    fn blocked(message: &'static str) -> Self {
        Self { verdict: Verdict::Fatal, failure: Some(message) }
    }
}

impl<I: BufRead, O: Write> Orchestrator<'_, I, O> {
    fn request<T: DeserializeOwned>(&mut self, step: Step, preserve_data: Option<bool>) -> Result<T, String> {
        self.request_with(step, preserve_data, None)
    }

    fn request_with<T: DeserializeOwned>(
        &mut self, step: Step, preserve_data: Option<bool>, payload: Option<(&str, Value)>,
    ) -> Result<T, String> {
        self.id += 1;
        let mut frame = json!({
            "kind": "step", "id": self.id, "step": step, "preserve_data": preserve_data,
        });
        if let Some((key, value)) = payload {
            frame[key] = value;
        }
        send(self.output, frame)
        .map_err(|error| format!("request DbAdmin step {step:?}: {error}"))?;
        let receipt: Receipt<T> = serde_json::from_value(
            receive(self.input).map_err(|error| format!("read DbAdmin receipt for {step:?}: {error}"))?,
        )
        .map_err(|_| format!("invalid DbAdmin receipt for {step:?}"))?;
        if receipt.id != self.id || receipt.step != step {
            return Err(format!("out-of-order DbAdmin receipt for {step:?}"));
        }
        Ok(receipt.evidence)
    }

    fn ack(&mut self, step: Step) -> Result<(), String> {
        self.request::<Ack>(step, None).map(|_| ())
    }

    fn observe<T: DeserializeOwned>(&mut self, step: Step) -> Result<T, String> {
        self.request(step, None)
    }

    fn required_columns(&mut self, columns: &[RequiredColumn]) -> Result<ColumnEvidence, String> {
        if let Some(atlas) = &self.atlas {
            atlas.check_required_columns(self.output, columns)
        } else {
            self.observe(Step::CheckRequiredColumns)
        }
    }

    fn stage_actions<'a>(&mut self, catalogue: &'a Catalogue, delta: Delta) -> Result<(NativeActions<'a>, Issues), String> {
        let ActionCandidates { candidates } = self.observe(Step::StageActions)?;
        let schedule = action_journal::resolve_schedule(&candidates, catalogue, &delta)?;
        let atlas = self.atlas.as_ref().expect("native actions require native infrastructure");
        let entries = atlas.runtime.block_on(action_journal::validate_schedule(&atlas.database, &schedule))?;
        let issues = if entries.iter().any(action_journal::Validation::fatal) {
            Issues::Fatal
        } else if entries.iter().any(action_journal::Validation::incompatible) {
            Issues::Nonfatal
        } else {
            Issues::None
        };
        self.request_with::<Ack>(Step::ValidateActions, None, Some(("validation", json!(entries))))?;
        if issues != Issues::Fatal {
            let atlas = self.atlas.as_ref().expect("native actions require native infrastructure");
            atlas.runtime.block_on(action_journal::stage_schedule(&atlas.database, &schedule))?;
        }
        Ok((NativeActions { catalogue, delta, schedule }, issues))
    }

    fn run_actions(&mut self, step: Step, actions: Option<&NativeActions<'_>>) -> Result<Issues, String> {
        let Some(actions) = actions else { return self.observe(step); };
        let phase = step.action_phase().expect("action phase expected");
        let atlas = self.atlas.as_ref().expect("native actions require native infrastructure");
        let admitted = atlas.runtime.block_on(action_journal::admit_actions(
            &atlas.database, actions.schedule.iter().filter(|entry| entry.action.phase == phase),
        ))?;
        let mut issues = Issues::None;
        for (entry, compatible) in admitted {
            let action = &entry.action;
            if compatible && !entry.native {
                let issue: Issues = self.request_with(step, None, Some(("action_key", json!(action.key))))?;
                issues = issues.max(issue);
                continue;
            }
            let atlas = self.atlas.as_ref().expect("native actions require native infrastructure");
            let (receipt, issue) = if compatible {
                send(self.output, json!({"kind": "action_begin", "key": action.key, "phase": step}))
                    .map_err(str::to_owned)?;
                let receipt = atlas.runtime.block_on(actions.catalogue.execute(
                    &atlas.database, &action.key, phase, &actions.delta,
                )).unwrap_or_else(|error| {
                    // This error may follow a committed receipt. Do not reopen it.
                    ActionReceipt { status: "failed", message: Some(atlas.database.scrub_secrets(&error)) }
                });
                let issue = match receipt.status {
                    "failed" if action.required => Issues::Fatal,
                    "deferred" | "failed" => Issues::Nonfatal,
                    _ => Issues::None,
                };
                (receipt, issue)
            } else {
                // Never run changed code against an incompatible partial transformation.
                let receipt = ActionReceipt {
                    status: "deferred",
                    message: Some("checksum changed without declared compatibility; source data preserved".into()),
                };
                (receipt, if action.required { Issues::Fatal } else { Issues::Nonfatal })
            };
            send(self.output, json!({
                "kind": "action_result", "key": action.key, "phase": step, "receipt": receipt,
                "issue": issue,
                "executed": compatible,
            })).map_err(str::to_owned)?;
            issues = issues.max(issue);
        }
        Ok(issues)
    }

    fn stage_data<'a>(
        &mut self, catalogue: &'a native_data::Catalogue, file_root: PathBuf, protected_names: Vec<String>,
    ) -> Result<NativeData<'a>, String> {
        let DataCandidates { candidates, after_commit } = self.request_with(
            Step::StageData, None, Some(("supports_data_required", json!(true))),
        )?;
        let plan = catalogue.plan(&candidates)?;
        for key in &after_commit {
            if !plan.datasets.contains(key)
                || !matches!(catalogue.kind_and_requirement(key), Some((Kind::Dataset, _)))
            {
                return Err(format!("invalid post-commit hook for DbAdmin dataset {key:?}"));
            }
        }
        let mut protected_values: Vec<_> = protected_names.iter()
            .filter_map(|name| std::env::var(name).ok())
            .filter(|value| !value.is_empty()).collect();
        protected_values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Ok(NativeData { catalogue, plan, after_commit, file_root, protected_values })
    }

    fn run_data(
        &mut self, kind: Kind, data: Option<&NativeData<'_>>, failed: &mut BTreeSet<String>,
    ) -> Result<Issues, String> {
        let (step, keys) = match kind {
            Kind::Dataset => (Step::Datasets, data.map(|data| &data.plan.datasets)),
            Kind::Reconciler => (Step::Reconcilers, data.map(|data| &data.plan.reconcilers)),
        };
        let (Some(data), Some(keys)) = (data, keys) else { return self.observe(step); };
        let phase = kind.singular();
        let mut issues = Issues::None;
        for key in keys {
            if let Some(dependency) = data.plan.failed_dependency(key, failed) {
                let atlas = self.atlas.as_ref().expect("native data requires native infrastructure");
                let required = data.plan.required(key);
                let detail = data.scrub(&atlas.database, &format!("blocked by {dependency}"));
                send(self.output, json!({"kind": "data_begin", "key": key, "phase": phase}))
                    .map_err(str::to_owned)?;
                send(self.output, json!({
                    "kind": "data_result", "key": key, "phase": phase, "receipt": null,
                    "error": detail, "required": required,
                })).map_err(str::to_owned)?;
                failed.insert(key.clone());
                issues = issues.max(if required { Issues::Fatal } else { Issues::Nonfatal });
                continue;
            }
            let Some((_, required)) = data.catalogue.kind_and_requirement(key) else {
                let reported: Issues = self.request_with(step, None, Some(("data_key", json!(key))))?;
                if reported != Issues::None {
                    failed.insert(key.clone());
                }
                issues = issues.max(reported);
                continue;
            };
            let atlas = self.atlas.as_ref().expect("native data requires native infrastructure");
            send(self.output, json!({"kind": "data_begin", "key": key, "phase": phase})).map_err(str::to_owned)?;
            let mut report = |event| {
                let notice = match event {
                    ReconcileEvent::Progress => None,
                    ReconcileEvent::Notice { object, message } => Some(json!({
                        "object": data.scrub(&atlas.database, &object),
                        "message": data.scrub(&atlas.database, &message),
                    })),
                };
                send(self.output, json!({
                    "kind": "data_event", "key": key, "phase": phase, "notice": notice,
                })).map_err(str::to_owned)
            };
            let result = atlas.runtime.block_on(data.catalogue.execute(key, ReconcileContext {
                database: &atlas.database, file_root: &data.file_root, report: &mut report,
            })).map_err(|error| data.scrub(&atlas.database, &error));
            send(self.output, json!({
                "kind": "data_result", "key": key, "phase": phase, "receipt": result.as_ref().ok(),
                "error": result.as_ref().err(), "required": required,
            })).map_err(str::to_owned)?;
            match result {
                Err(_) => {
                    failed.insert(key.clone());
                    issues = issues.max(if required { Issues::Fatal } else { Issues::Nonfatal });
                }
                Ok(DataReceipt::Dataset { counts }) if data.after_commit.contains(key) => {
                    let reported: Issues = self.request_with(Step::DatasetCommitted, None, Some((
                        "commit", json!({"key": key, "counts": counts}),
                    )))?;
                    if reported != Issues::None {
                        failed.insert(key.clone());
                    }
                    issues = issues.max(reported);
                }
                Ok(_) => {}
            }
        }
        Ok(issues)
    }

    fn converge(
        &mut self, dry_run: bool, catalogue: Option<&Catalogue>,
        data: Option<(&native_data::Catalogue, PathBuf, Vec<String>)>,
    ) -> Result<Outcome, String> {
        use Step::*;

        let (plan, enum_transitions, delta) = if let Some(atlas) = &self.atlas {
            atlas.plan(self.output)?
        } else {
            (self.observe(Plan)?, Vec::new(), Delta::default())
        };
        let enum_evidence = if self.atlas.is_some() {
            let evidence: EnumEvidence = self.observe(Preflight)?;
            let atlas = self.atlas.as_ref().expect("native infrastructure was selected");
            atlas.enums(enum_transitions.clone(), evidence.clone(), false)?;
            atlas.validate_public_scope()?;
            Some(evidence)
        } else {
            self.ack(Preflight)?;
            None
        };
        if dry_run {
            let missing = if let Some(atlas) = &mut self.atlas {
                atlas.run(self.output, Preview, &plan.columns, true, true)?;
                !plan.columns.is_empty()
            } else {
                self.observe(Preview)?
            };
            return Ok(Outcome { verdict: Issues::None.verdict(missing), failure: None });
        }

        let data = data.map(|(catalogue, root, names)| self.stage_data(catalogue, root, names)).transpose()?;
        if let Some(atlas) = &self.atlas {
            atlas.runtime.block_on(postgres::bootstrap_journal(&atlas.database))?;
        }
        let (actions, mut issues) = if let Some(catalogue) = catalogue {
            let (actions, issues) = self.stage_actions(catalogue, delta)?;
            (Some(actions), issues)
        } else {
            (None, self.observe(StageActions)?)
        };
        if issues == Issues::Fatal {
            return Ok(Outcome { verdict: Verdict::Fatal, failure: None });
        }
        let before = self.run_actions(BeforeExpand, actions.as_ref())?;
        if before == Issues::Fatal {
            return Ok(Outcome::blocked("A required BEFORE_EXPAND action failed; source data is preserved"));
        }
        issues = issues.max(before);
        if let (Some(atlas), Some(evidence)) = (&self.atlas, enum_evidence) {
            atlas.enums(enum_transitions, evidence, true)?;
        } else {
            self.ack(PrepareEnums)?;
        }
        let expansion_changed = if let Some(atlas) = &mut self.atlas {
            atlas.run(self.output, Expand, &plan.columns, false, true)?;
            atlas.run(self.output, VerifyExpansion, &plan.columns, true, true)?
        } else {
            self.ack(Expand)?;
            self.observe(VerifyExpansion)?
        };
        if expansion_changed {
            return Ok(Outcome::blocked("Atlas expansion has not converged; post-expansion actions were not started"));
        }
        issues = issues.max(self.run_actions(AfterExpand, actions.as_ref())?);
        let mut failed_data = BTreeSet::new();
        issues = issues.max(self.run_data(Kind::Dataset, data.as_ref(), &mut failed_data)?);
        issues = issues.max(self.run_data(Kind::Reconciler, data.as_ref(), &mut failed_data)?);
        issues = issues.max(self.run_actions(AfterDataset, actions.as_ref())?);
        let mut remaining = self.required_columns(&plan.columns)?;
        if issues != Issues::Fatal {
            let preserve_data = issues != Issues::None || !remaining.columns.is_empty();
            let failed = if let Some(atlas) = &mut self.atlas {
                atlas.run(self.output, Contract, &remaining.columns, false, preserve_data).is_err()
            } else {
                self.request(Contract, Some(preserve_data))?
            };
            if failed {
                issues = Issues::Fatal;
                // Refresh the actual state after a failed or partially applied Atlas call.
                remaining = self.required_columns(&plan.columns)?;
            }
            if issues == Issues::None && remaining.columns.is_empty() {
                issues = self.run_actions(AfterContract, actions.as_ref())?;
                // Even if a postprocessor reported an issue, inspect the final schema.
                let changed = if let Some(atlas) = &mut self.atlas {
                    atlas.run(self.output, VerifyFinal, &[], true, false)?
                } else {
                    self.observe(VerifyFinal)?
                };
                if changed {
                    return Ok(Outcome::blocked("Atlas final schema verification found remaining changes"));
                }
                if let Some(atlas) = &self.atlas {
                    atlas.validate_public_scope()?;
                } else {
                    self.ack(ValidateFinalScope)?;
                }
            }
        }
        Ok(Outcome { verdict: issues.verdict(!remaining.columns.is_empty()), failure: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::io::Cursor;

    fn replay(dry_run: bool, receipts: &[(Step, Value)]) -> (Result<(), String>, Vec<Value>) {
        let mut input = Vec::new();
        send(&mut input, json!({"dry_run": dry_run})).unwrap();
        for (index, (step, evidence)) in receipts.iter().enumerate() {
            send(&mut input, json!({
                "id": index + 1, "step": step, "evidence": evidence,
            })).unwrap();
        }
        let mut output = Vec::new();
        let result = run(&Catalogue::default(), &native_data::Catalogue::default(), &mut Cursor::new(input), &mut output);
        let frames = std::str::from_utf8(&output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (result, frames)
    }

    #[test]
    fn preview_reports_unfilled_columns_without_mutating_phases() {
        let (result, frames) = replay(true, &[
            (Step::Plan, json!({})), (Step::Preflight, json!({})), (Step::Preview, json!(true)),
        ]);
        result.unwrap();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[3], json!({"kind": "result", "verdict": "staged", "failure": null}));
    }

    #[test]
    fn wrong_receipt_aborts_before_action_staging_or_atlas() {
        let (result, frames) = replay(false, &[
            (Step::Plan, json!({})), (Step::Plan, json!({})),
        ]);
        assert!(result.unwrap_err().contains("out-of-order DbAdmin receipt for Preflight"));
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[2]["kind"], "error");
    }

    #[test]
    fn optional_failure_requests_only_data_preserving_contraction() {
        use Step::*;
        let (result, frames) = replay(false, &[
            (Plan, json!({})), (Preflight, json!({})), (StageActions, json!("none")),
            (BeforeExpand, json!("none")), (PrepareEnums, json!({})), (Expand, json!({})),
            (VerifyExpansion, json!(false)), (AfterExpand, json!("none")),
            (Datasets, json!("nonfatal")), (Reconcilers, json!("none")), (AfterDataset, json!("none")),
            (CheckRequiredColumns, json!({})), (Contract, json!(false)),
        ]);
        result.unwrap();
        assert_eq!(frames.len(), 14);
        assert_eq!(frames[12]["preserve_data"], true);
        assert_eq!(frames[13]["verdict"], "degraded");
    }

    #[test]
    fn mixed_graph_blocks_failed_dependencies_without_delegating_host_writes() {
        use crate::dataset_merge::Counts;
        use std::{cell::RefCell, rc::Rc};

        let called = Rc::new(RefCell::new(Vec::new()));
        let mut catalogue = native_data::Catalogue::default();
        catalogue.register_dataset("probe", "compiled-failed", &[], false, async |_| {
            Err("invalid synthetic-password".into())
        }).unwrap();
        catalogue.register_reconciler("probe", "compiled-blocked", &["host-failed"], true, async |_| {
            panic!("must not run a blocked compiled reconciler");
        }).unwrap();
        let recorder = called.clone();
        catalogue.register_reconciler("probe", "compiled-independent", &[], true, async move |_| {
            recorder.borrow_mut().push("compiled-independent");
            Ok(())
        }).unwrap();
        let recorder = called.clone();
        catalogue.register_dataset("probe", "compiled-base", &[], true, async move |_| {
            recorder.borrow_mut().push("compiled-base");
            Ok(Counts::default())
        }).unwrap();

        let mut input = Vec::new();
        for (index, (step, evidence)) in [
            (Step::StageData, json!({"after_commit": [], "candidates": [
                {"owner":"rust", "key":"compiled-failed"},
                {"owner":"rust", "key":"compiled-blocked"},
                {"owner":"rust", "key":"compiled-independent"},
                {"owner":"rust", "key":"compiled-base"},
                {"owner":"python", "kind":"dataset", "key":"host-failed", "depends_on":[], "required":false},
                {"owner":"python", "kind":"reconciler", "key":"host-blocked",
                 "depends_on":["compiled-failed"], "required":false},
                {"owner":"python", "kind":"reconciler", "key":"host-transitive",
                 "depends_on":["compiled-blocked"]},
                {"owner":"python", "kind":"reconciler", "key":"host-independent",
                 "depends_on":["compiled-base"]},
            ]})),
            (Step::Datasets, json!("nonfatal")),
            (Step::Reconcilers, json!("none")),
        ].into_iter().enumerate() {
            send(&mut input, json!({"id": index+1, "step": step, "evidence": evidence})).unwrap();
        }
        let atlas = NativeAtlas::new(
            Settings::new("unused".into(), 5432, "unused".into(), "unused".into(),
                          "synthetic-password".into(), 1_000, 100),
            AtlasConfiguration {
                nonce: "a".repeat(30), target_sql: None, timeout_ms: 1_000, expansion_config: String::new(),
            },
        ).unwrap();
        let mut input = Cursor::new(input);
        let mut output = Vec::new();
        let mut orchestrator = Orchestrator { input: &mut input, output: &mut output, id: 0, atlas: Some(atlas) };
        let data = orchestrator.stage_data(&catalogue, PathBuf::from("/data/files"), Vec::new()).unwrap();
        let mut failed = BTreeSet::new();
        assert!(orchestrator.run_data(Kind::Dataset, Some(&data), &mut failed).unwrap() == Issues::Nonfatal);
        assert!(orchestrator.run_data(Kind::Reconciler, Some(&data), &mut failed).unwrap() == Issues::Fatal);
        assert_eq!(*called.borrow(), ["compiled-base", "compiled-independent"]);
        let output = std::str::from_utf8(&output).unwrap();
        assert!(!output.contains("synthetic-password"));
        let frames: Vec<Value> = output.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(frames[0]["supports_data_required"], true);
        assert_eq!(frames.iter().filter_map(|frame| frame["data_key"].as_str()).collect::<Vec<_>>(),
                   ["host-failed", "host-independent"]);
        let errors = frames.iter().filter_map(|frame| frame["error"].as_str()
            .map(|error| (frame["key"].as_str().unwrap(), error, frame["required"].as_bool().unwrap())))
            .collect::<BTreeSet<_>>();
        assert_eq!(errors, BTreeSet::from([
            ("compiled-failed", "invalid ***", false),
            ("compiled-blocked", "blocked by host-failed", true),
            ("host-blocked", "blocked by compiled-failed", false),
            ("host-transitive", "blocked by compiled-blocked", true),
        ]));
    }
}

pub fn run(
    catalogue: &Catalogue, data_catalogue: &native_data::Catalogue,
    input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid DbAdmin orchestration request")?;
    let atlas = match (start.atlas, start.database) {
        (Some(configuration), Some(database)) => Some(NativeAtlas::new(database, configuration)?),
        (Some(_), None) => return Err("missing PostgreSQL settings for native Atlas".into()),
        (None, _) => None,
    };
    if (start.native_actions || start.data_root.is_some()) && atlas.is_none() {
        return Err("native DbAdmin effects require native Atlas".into());
    }
    let catalogue = start.native_actions.then_some(catalogue);
    let data = start.data_root.map(|root| (data_catalogue, root, start.protected_names));
    let outcome = match (Orchestrator { input, output, id: 0, atlas }).converge(start.dry_run, catalogue, data) {
        Ok(outcome) => outcome,
        Err(cause) => {
            let _ = send(output, json!({"kind": "error", "message": cause}));
            return Err(cause);
        }
    };
    send(output, json!({
        "kind": "result", "verdict": outcome.verdict, "failure": outcome.failure,
    }))
    .map_err(str::to_owned)
}
