//! Collect upgrade evidence and optionally stage compiled action obligations.
//!
//! The compiled catalogue is not yet a complete inventory of historical
//! obligations. Neither mode certifies that an upgrade can be applied. Source
//! DDL and domain actions are untouched until the complete catalogue is ready.

use std::io::{BufRead, Write};
use std::time::Duration;

use galaris_database::{Settings, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::atlas_target::{SchemaEvidence, TargetRequest};
use crate::enum_upgrade::EnumRequest;
use crate::{APPLICATION_NAME, action_journal, native_action, native_data, postgres, release_obligations, sync_lock};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) database: Settings,
    pub(crate) lock_timeout_ms: u32,
    pub(crate) command_timeout_ms: u32,
}

impl Request {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.lock_timeout_ms == 0 || !(1_000..=86_400_000).contains(&self.command_timeout_ms) {
            return Err("invalid native DbAdmin upgrade timeout".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Mode {
    Preview,
    StageCompiledActions,
    NativePreparation,
}

/// Inspect the release's compiled owners before connecting to any database.
pub fn describe_release_obligations(
    actions: &native_action::Catalogue,
    data: &native_data::Catalogue,
    output: &mut impl Write,
) -> Result<(), String> {
    let obligations = release_obligations::audit(actions, data)?;
    send(output, json!(obligations)).map_err(str::to_owned)
}

type Catalogues<'a> = (&'a native_action::Catalogue, &'a native_data::Catalogue);

pub fn run(
    mode: Mode,
    (actions, data): Catalogues<'_>,
    (release_actions, release_data): Catalogues<'_>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin upgrade preflight request")?;
    request.validate()?;
    // The hybrid operator still schedules against its compatibility owners.
    // The report itself must describe the release catalogue used by the
    // native operator, including contributions already ported there.
    let obligations = release_obligations::audit(release_actions, release_data)?;
    let compiled_data = if matches!(mode, Mode::NativePreparation) {
        // A caller cannot declare Python owners absent. Only the baked
        // release inventory and the real Rust catalogues authorize this mode.
        obligations.require_native_owners()?;
        None
    } else {
        Some(data.standalone_bootstrap_plan()?)
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin upgrade preflight: {error}"))?;
    let database = &request.database;
    let result = runtime.block_on(sync_lock::with_lock(
        database, Duration::from_millis(request.lock_timeout_ms.into()), async {
            collect(&request, actions, data, compiled_data, obligations, mode).await
        },
    )).map_err(|error| format!("DbAdmin upgrade preflight at {}:{}: {}", file!(), line!(), database.scrub_secrets(&error)))?;
    send(output, result).map_err(str::to_owned)
}

pub(crate) async fn comparison_namespace(database: &Settings) -> Result<String, String> {
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let nonce = query_scalar::<_, String>("SELECT replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&mut connection).await
        .map_err(|error| format!("allocate DbAdmin comparison namespace: {}", database.diagnostic(&error)))?;
    Ok(format!("dbadmin_dev_{nonce}"))
}

pub(crate) async fn compare(request: &Request) -> Result<SchemaEvidence, String> {
    let database = &request.database;
    let objects = postgres::unsupported_objects(database).await?;
    if !objects.is_empty() {
        return Err(format!("cannot plan upgrade with unsupported public objects: {}", objects.join(", ")));
    }
    TargetRequest {
        database: database.clone(),
        schema: comparison_namespace(database).await?,
        target_sql: None,
        statement_timeout_ms: request.command_timeout_ms,
        nullable_columns: Vec::new(),
    }.evidence().await
}

async fn collect(
    request: &Request,
    actions: &native_action::Catalogue,
    data: &native_data::Catalogue,
    compiled_data: Option<native_data::Plan>,
    obligations: release_obligations::Audit,
    mode: Mode,
) -> Result<Value, String> {
    let database = &request.database;
    let comparison = compare(request).await?;
    EnumRequest {
        database: database.clone(), transitions: comparison.enums.clone(),
        context: None, apply: false, mappings: Default::default(),
    }.run().await?;
    let schedule = action_journal::resolve_schedule(
        &actions.compiled_candidates(), actions, &comparison.delta,
    )?;
    let pending = action_journal::preview_schedule(database, &schedule).await?;
    let mode = match mode {
        Mode::Preview => "preflight_only",
        Mode::NativePreparation => {
            if let Some(key) = pending.iter().find_map(action_journal::PendingPreview::blocker) {
                return Err(format!("cannot prepare native upgrade with unresolved DbAdmin action {key:?}"));
            }
            return serde_json::to_value(crate::upgrade_expansion::Preparation::native(&comparison, actions, data)?)
                .map_err(|_| "encode native DbAdmin preparation".into());
        }
        Mode::StageCompiledActions => {
            if let Some(key) = pending.iter().find_map(action_journal::PendingPreview::blocker) {
                return Err(format!("cannot stage compiled upgrade with unresolved DbAdmin action {key:?}"));
            }
            action_journal::stage_schedule_with_journal(database, &schedule).await?;
            "staged_compiled_actions"
        }
    };
    let triggered: Vec<_> = schedule.iter()
        .filter(|entry| entry.triggered)
        .map(|entry| entry.action.key.as_str())
        .collect();
    Ok(json!({
        "mode": mode,
        "scope": "compiled_catalogues",
        "source_fingerprint": comparison.source_fingerprint,
        "compiled_action_declarations": actions.declarations(),
        "schema_plan": comparison.raw,
        "triggered_compiled_actions": triggered,
        "pending_actions": pending,
        "compiled_data_scope": "standalone_bootstrap",
        "compiled_data": compiled_data,
        "compiled_data_declarations": data.declarations(),
        "release_obligations": obligations,
    }))
}
