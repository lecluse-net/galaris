//! Native operator entry point for installation, historic upgrades, and
//! current-schema synchronization. The phase choice is made under one lock.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::Path;

use galaris_database::Settings;
use galaris_runtime_protocol::{receive, send};
use serde_json::{Value, json};

use crate::action_journal::{self, ScheduledAction};
use crate::failure_evidence::{self, Command};
use crate::native_action::Catalogue;
use crate::native_data;
use crate::upgrade_expansion::{self, Preparation};
use crate::upgrade_preflight::{self, Request};
use crate::{bootstrap, release_obligations, upgrade_contraction};

const FILE_ROOT: &str = "/data/files";

#[derive(Clone, Copy)]
pub enum OperationMode {
    Development,
    Production,
}

impl OperationMode {
    pub fn from_environment() -> Self {
        if std::env::var_os("APP_ENV").as_deref() == Some(std::ffi::OsStr::new("dev")) {
            Self::Development
        } else {
            Self::Production
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Production => "production",
        }
    }
}

pub fn run(
    actions: &Catalogue, data: &native_data::Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin synchronization request")?;
    request.validate()?;
    release_obligations::audit(actions, data)?.require_native_owners()?;
    execute(request, actions, data, OperationMode::Production, output)
}

/// Deployment entry point with no connection secrets on argv or stdout.
pub fn run_from_environment(
    actions: &Catalogue, data: &native_data::Catalogue, mode: OperationMode, output: &mut impl Write,
) -> Result<(), String> {
    release_obligations::audit(actions, data)?.require_native_owners()?;
    let database = Settings::from_environment()?;
    let configuration = (|| {
        let master = match std::env::var("ENCRYPTION_MASTER_KEY") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => String::new(),
            Err(std::env::VarError::NotUnicode(_)) => return Err("ENCRYPTION_MASTER_KEY must be UTF-8".to_owned()),
        };
        let app_env = std::env::var_os("APP_ENV");
        let stripped = master.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
        if master.is_empty()
            || (app_env.as_deref() != Some(std::ffi::OsStr::new("dev")) && stripped.chars().count() < 32)
        {
            return Err("ENCRYPTION_MASTER_KEY does not meet the native synchronization requirements".into());
        }
        bootstrap::command_timeout_ms()
    })().map_err(|error| failure_evidence::record(&database, Command::NativeSynchronize, "configuration", &error))?;
    execute(Request { database, lock_timeout_ms: 60_000, command_timeout_ms: configuration }, actions, data, mode, output)
}

fn execute(
    request: Request, actions: &Catalogue, data: &native_data::Catalogue, mode: OperationMode,
    output: &mut impl Write,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin synchronization: {error}"))?;
    send(output, runtime.block_on(synchronize_locked(request, actions, data, mode))?).map_err(str::to_owned)
}

pub(crate) async fn synchronize_locked(
    request: Request, actions: &Catalogue, data: &native_data::Catalogue, mode: OperationMode,
) -> Result<Value, String> {
    let database = request.database.clone();
    upgrade_expansion::under_lock(
        &database, request.lock_timeout_ms, Command::NativeSynchronize,
        async |active_target, stage| {
            stage.set("recover_original_preparation");
            if let Some(preparation) = upgrade_expansion::recover_preparation(&database, true).await? {
                return upgrade_expansion::expand_native(request, preparation, actions, data, mode, active_target, stage).await;
            }

            stage.set("classify_schema");
            if bootstrap::needs_fresh_install(&database).await? {
                let receipt = bootstrap::synchronize_fresh(
                    actions, data, &request, mode, Path::new(FILE_ROOT),
                    |key, event| native_data::report_notice(&database, key, event), stage, active_target,
                ).await?;
                let bootstrap = serde_json::to_value(receipt).map_err(|_| "encode native DbAdmin installation receipt")?;
                return Ok(json!({
                    "mode": "native_installation", "verdict": "converged",
                    "schema_changed": bootstrap["schema"] == "initialized", "bootstrap": bootstrap,
                }));
            }

            let schema = upgrade_preflight::compare(&request).await?;
            let preparation = Preparation::native(&schema, actions, data)?;
            let delta = &schema.delta;
            let possible_current = schema.enums.is_empty() && delta.required_columns.is_empty()
                && delta.added_tables.is_empty() && delta.removed_tables.is_empty()
                && delta.added_columns.is_empty() && delta.removed_columns.is_empty();
            if possible_current && upgrade_contraction::already_current(
                &request, &schema.source_fingerprint, preparation.target(), active_target,
            ).await? {
                let schedule = action_journal::resolve_schedule(&actions.compiled_candidates(), actions, delta)?;
                return current(
                    &request, actions, data, &schedule, (&schema.source_fingerprint, preparation.target()),
                    stage, active_target,
                ).await;
            }
            upgrade_expansion::expand_native(request, preparation, actions, data, mode, active_target, stage).await
        },
    ).await
}

async fn current(
    request: &Request, actions: &Catalogue, data: &native_data::Catalogue, schedule: &[ScheduledAction],
    fingerprints: (&str, &str), stage: &Cell<&'static str>, active_target: &Cell<Option<String>>,
) -> Result<Value, String> {
    let database = &request.database;
    stage.set("current_schema_admission");
    let mut open = BTreeSet::new();
    for action in action_journal::preview_schedule(database, schedule).await? {
        let key = action.key();
        let triggered = schedule.iter().any(|entry| entry.action.key == key && entry.triggered);
        if action.blocker().is_some() || !action.compiled()
            || (!triggered && !actions.can_resume_on_current_schema(key))
        {
            return Err(format!("cannot synchronize the current schema with unadmitted DbAdmin action {key:?}"));
        }
        open.insert(key.to_owned());
    }

    let run_phase = async |phase: &'static str| {
        stage.set(phase);
        for entry in schedule.iter().filter(|entry| entry.action.phase == phase
            && (entry.triggered || open.contains(entry.action.key.as_str())))
        {
            let key = &entry.action.key;
            let outcome = actions.execute_on_current_schema(database, key, phase, entry.triggered).await?;
            if !matches!(outcome.status, "applied" | "already_satisfied") {
                let reason = outcome.message.as_deref().unwrap_or("no successful action receipt");
                return Err(format!("current-schema DbAdmin action {key:?} returned {}: {reason}", outcome.status));
            }
        }
        Ok::<(), String>(())
    };
    run_phase("before_expand").await?;
    run_phase("after_expand").await?;
    stage.set("compiled_data");
    // Schema equality never means that permanent datasets have converged.
    // Synchronize all owners again, including administrator-preserving merges.
    let completed = data.apply_compiled(data.compiled_plan()?, database, Path::new(FILE_ROOT),
        |key, event| native_data::report_notice(database, key, event)).await?;
    run_phase("after_dataset").await?;
    run_phase("after_contract").await?;
    stage.set("verify_current_schema");
    action_journal::ensure_no_pending_actions(database).await?;
    let observed = upgrade_contraction::verify_final(request, fingerprints.1, active_target).await?;
    if observed != fingerprints.0 {
        return Err("public schema changed during current DbAdmin synchronization".into());
    }
    Ok(json!({
        "mode": "native_current", "verdict": "converged", "schema_changed": false,
        "compiled_data": completed,
    }))
}
