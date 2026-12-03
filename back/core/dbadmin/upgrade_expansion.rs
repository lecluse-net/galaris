//! Apply a prepared expansion and optionally its compiled post-expansion actions.
//! Unported actions are never emulated or treated as complete.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::Duration;

use galaris_database::{Row, Settings, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::action_journal::{self, Candidate, PendingPreview, ScheduledAction};
use crate::atlas_sync::AtlasSync;
use crate::atlas_target::{CleanupRequest, SchemaEvidence, TargetRequest};
use crate::enum_upgrade::EnumRequest;
use crate::expansion_receipt::{self, ExpansionReceipt};
use crate::failure_evidence::{self, Command};
use crate::native_action::{Catalogue, sql_diagnostic};
use crate::native_data;
use crate::synchronize::OperationMode;
use crate::{release_obligations, upgrade_admission, upgrade_after_dataset, upgrade_finish};
use crate::upgrade_preflight::{self, Request as ConnectionRequest};
use crate::{APPLICATION_NAME, sync_lock};

const EXPANSION_CONFIG: &str = "file:///opt/galaris/dbadmin/expand.hcl";

#[cfg(test)]
#[path = "tests/probes/compiled_upgrade_fixture.rs"]
mod integration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    connection: ConnectionRequest,
    preparation: Preparation,
    #[serde(default)]
    run_compiled_after_expand: bool,
    #[serde(default)]
    run_compiled_data: bool,
    #[serde(default)]
    run_compiled_after_dataset: bool,
    #[serde(default)]
    run_compiled_contraction: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preparation {
    version: u8,
    source_fingerprint: String,
    target_fingerprint: String,
    compiled_action_declarations: Vec<Value>,
    legacy_actions: Vec<Candidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<DataPreparation>,
}

impl Preparation {
    pub(crate) fn native(
        schema: &SchemaEvidence, actions: &Catalogue, data: &native_data::Catalogue,
    ) -> Result<Self, String> {
        Ok(Self {
            version: 2,
            source_fingerprint: schema.source_fingerprint.clone(),
            target_fingerprint: schema.raw["fingerprint"].as_str()
                .ok_or("missing canonical DbAdmin target fingerprint")?.to_owned(),
            compiled_action_declarations: actions.declarations(),
            legacy_actions: Vec::new(),
            data: Some(DataPreparation {
                compiled_data_declarations: data.declarations(),
                contributions: data.compiled_candidates(),
            }),
        })
    }

    pub(crate) fn target(&self) -> &str {
        &self.target_fingerprint
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DataPreparation {
    compiled_data_declarations: Vec<Value>,
    // Include the effective release graph, not just the available Rust keys.
    contributions: Vec<native_data::Candidate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreparedCatalogue {
    Hybrid,
    Standalone,
}

pub fn run(
    catalogue: &Catalogue, data: &native_data::Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let (request, scope) = read_request(input)?;
    execute_request(request, scope, catalogue, data, output)
}

pub fn run_selected(
    select: impl FnOnce(PreparedCatalogue) -> Result<(Catalogue, native_data::Catalogue), String>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), String> {
    let (request, scope) = read_request(input)?;
    let (catalogue, data) = select(scope)?;
    execute_request(request, scope, &catalogue, &data, output)
}

fn read_request(input: &mut impl BufRead) -> Result<(Request, PreparedCatalogue), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin prepared expansion request")?;
    request.connection.validate()?;
    let scope = if request.run_compiled_contraction {
        if !(request.run_compiled_after_expand
            && request.run_compiled_data
            && request.run_compiled_after_dataset)
        {
            return Err("prepared DbAdmin contraction requires all compiled pre-contraction phases".into());
        }
        PreparedCatalogue::Standalone
    } else {
        PreparedCatalogue::Hybrid
    };
    Ok((request, scope))
}

fn execute_request(
    request: Request,
    scope: PreparedCatalogue,
    catalogue: &Catalogue,
    data: &native_data::Catalogue,
    output: &mut impl Write,
) -> Result<(), String> {
    if scope == PreparedCatalogue::Standalone {
        release_obligations::audit(catalogue, data)?.require_native_owners()?;
        if !request.preparation.legacy_actions.is_empty() {
            return Err("prepared DbAdmin contraction does not allow legacy action declarations".into());
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin prepared expansion: {error}"))?;
    let result = runtime.block_on(run_locked(request, catalogue, data))?;
    send(output, result).map_err(str::to_owned)
}

/// Retry solely from the preparation recorded before the first native effect.
/// The request carries connection details, never a replacement plan.
pub fn run_resume(
    catalogue: &Catalogue, data: &native_data::Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let connection: ConnectionRequest = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin recovery request")?;
    connection.validate()?;
    release_obligations::audit(catalogue, data)?.require_native_owners()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin recovery: {error}"))?;
    let result = runtime.block_on(resume_locked(connection, catalogue, data))?;
    send(output, result).map_err(str::to_owned)
}

async fn run_locked(request: Request, catalogue: &Catalogue, data: &native_data::Catalogue) -> Result<Value, String> {
    let database = request.connection.database.clone();
    under_lock(&database, request.connection.lock_timeout_ms, Command::PreparedExpansion,
        async |active_target, stage| expand(request, catalogue, data, OperationMode::Production, active_target, stage).await,
    ).await
}

async fn resume_locked(connection: ConnectionRequest, catalogue: &Catalogue, data: &native_data::Catalogue) -> Result<Value, String> {
    let database = connection.database.clone();
    under_lock(&database, connection.lock_timeout_ms, Command::NativeResume, async |active_target, stage| {
        stage.set("recover_original_preparation");
        let preparation = recover_preparation(&database, false).await?
            .ok_or("no native DbAdmin preparation is available for recovery")?;
        expand_native(connection, preparation, catalogue, data, OperationMode::Production, active_target, stage).await
    }).await
}

pub(crate) async fn expand_native(
    connection: ConnectionRequest, preparation: Preparation, catalogue: &Catalogue, data: &native_data::Catalogue,
    mode: OperationMode, active_target: &Cell<Option<String>>, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    expand(Request {
        connection, preparation, run_compiled_after_expand: true, run_compiled_data: true,
        run_compiled_after_dataset: true, run_compiled_contraction: true,
    }, catalogue, data, mode, active_target, stage).await
}

pub(crate) async fn recover_preparation(database: &Settings, only_open: bool) -> Result<Option<Preparation>, String> {
    let mut conn = database.connect_read_only(APPLICATION_NAME).await?;
    let absent = "no native DbAdmin preparation is available for recovery";
    if !query_scalar::<_, bool>("SELECT pg_catalog.to_regclass('public.dbadmin_runs') IS NOT NULL")
        .fetch_one(&mut conn).await.map_err(|error| sql_diagnostic(database, "locate native DbAdmin recovery journal", &error))?
    {
        return Ok(None);
    }
    let row = query(
        "SELECT id::text, r.verdict, scope_fingerprint, target_fingerprint,
                (r.summary->'native_preparation_v1')::text AS preparation,
                (SELECT count(*) FROM public.dbadmin_runs other WHERE other.verdict='staged' AND
                  (other.summary ? 'native_preparation_v1' OR other.summary ? 'native_admission_v1'
                   OR (other.summary->'prepared_expansion_v1') ? 'contraction')) AS open
           FROM public.dbadmin_runs r
          WHERE NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>r.created_at)
          ORDER BY id LIMIT 2",
    ).fetch_all(&mut conn).await.map_err(|error| sql_diagnostic(database, "read native DbAdmin recovery journal", &error))?;
    let invalid = |_| "invalid durable native DbAdmin recovery preparation".to_owned();
    let Some(record) = row.first() else { return Ok(None) };
    let open: i64 = record.try_get("open").map_err(invalid)?;
    if only_open && open == 0 { return Ok(None); }
    if row.len() != 1 { return Err("multiple latest DbAdmin runs prevent native recovery".into()); }
    let Some(original) = record.try_get::<Option<&str>, _>("preparation").map_err(invalid)? else {
        return if open == 0 { Ok(None) } else { Err(absent.into()) };
    };
    let preparation: Preparation = serde_json::from_str(original).map_err(|_| "invalid durable native DbAdmin recovery preparation")?;
    let digest = expansion_receipt::fingerprint(database, &preparation).await?;
    let expected_id: String = query_scalar("SELECT substring($1::text,1,32)::uuid::text").bind(&digest)
        .fetch_one(&mut conn).await.map_err(|error| sql_diagnostic(database, "verify native DbAdmin recovery identity", &error))?;
    let verdict: &str = record.try_get("verdict").map_err(invalid)?;
    if !matches!((verdict, open), ("staged", 1) | ("converged", 0))
        || record.try_get::<&str, _>("scope_fingerprint").map_err(invalid)? != digest
        || record.try_get::<&str, _>("id").map_err(invalid)? != expected_id
        || record.try_get::<&str, _>("target_fingerprint").map_err(invalid)? != preparation.target_fingerprint
        || !preparation.legacy_actions.is_empty()
    {
        return Err("durable native DbAdmin recovery preparation does not match its admission".into());
    }
    Ok(Some(preparation))
}

pub(crate) async fn under_lock(
    database: &Settings, lock_timeout_ms: u32, command: Command,
    work: impl AsyncFnOnce(&Cell<Option<String>>, &Cell<&'static str>) -> Result<Value, String>,
) -> Result<Value, String> {
    let active_target = Cell::new(None);
    let stage = Cell::new("advisory_lock");
    let operation = sync_lock::with_lock(
        database, Duration::from_millis(lock_timeout_ms.into()), work(&active_target, &stage),
    ).await;
    let Err(mut primary) = operation else { return operation };
    if let Some(schema) = active_target.take() {
        let cleanup = CleanupRequest { database: database.clone(), schema };
        if let Err(error) = cleanup.cleanup().await {
            primary.push_str(&format!("\nDbAdmin comparison cleanup also failed: {error}"));
        }
    }
    Err(failure_evidence::record(database, command, stage.get(), &primary))
}

async fn expand(
    request: Request, catalogue: &Catalogue, data: &native_data::Catalogue,
    mode: OperationMode, active_target: &Cell<Option<String>>, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    stage.set("admit_data_catalogue");
    let data_plan = admit_data(&request, data)?;
    stage.set("compare_and_admit");
    let Request {
        connection, preparation, run_compiled_after_expand, run_compiled_after_dataset, run_compiled_contraction, ..
    } = request;
    let database = &connection.database;
    let comparison = upgrade_preflight::compare(&connection).await?;
    if comparison.raw["fingerprint"].as_str() != Some(preparation.target_fingerprint.as_str())
    {
        return Err("prepared DbAdmin expansion no longer matches the source and canonical schema".into());
    }
    if preparation.compiled_action_declarations != catalogue.declarations() {
        return Err("prepared DbAdmin expansion was made for a different compiled action catalogue".into());
    }
    if preparation.legacy_actions.iter().any(|entry| !matches!(
        entry, Candidate::Python { action, .. } if matches!(
            action.phase.as_str(), "before_expand" | "after_expand" | "after_dataset" | "after_contract"
        )
    )) {
        return Err("invalid legacy action declaration in prepared DbAdmin expansion".into());
    }
    let preparation_digest = if run_compiled_after_expand {
        Some(expansion_receipt::fingerprint(database, &preparation).await?)
    } else {
        None
    };
    let native_preparation = run_compiled_contraction.then(|| serde_json::to_value(&preparation))
        .transpose().map_err(|_| "encode native DbAdmin preparation")?;
    let mut candidates = catalogue.compiled_candidates();
    candidates.extend(preparation.legacy_actions);
    let schedule = action_journal::resolve_schedule(&candidates, catalogue, &comparison.delta)?;
    let pending = action_journal::preview_schedule(database, &schedule).await?;
    if let Some(key) = pending.iter().find_map(action_journal::PendingPreview::blocker) {
        return Err(format!("cannot expand with unresolved DbAdmin action {key:?}"));
    }
    if let Some(digest) = &preparation_digest
        && let Some(receipt) = expansion_receipt::read(database, digest, &preparation.target_fingerprint).await?
    {
        if run_compiled_contraction != receipt.contraction.is_some() {
            return Err("prepared DbAdmin contraction must be selected before the original expansion".into());
        }
        let anchor = (digest.as_str(), preparation.target_fingerprint.as_str());
        if run_compiled_contraction && receipt.contraction.as_ref().is_some_and(|proof| proof.intent) {
            // Contraction can have committed before the final receipt. At
            // that point never replay the earlier data or migration phases.
            return upgrade_finish::finish(
                &connection, catalogue, &schedule, &receipt, anchor, &comparison.source_fingerprint, active_target, stage,
            ).await;
        }
        if receipt.public_fingerprint != comparison.source_fingerprint {
            return Err("prepared DbAdmin expansion receipt no longer matches the expanded public schema".into());
        }
        verify_native_expansion(&connection, &receipt, anchor, active_target, stage).await?;
        let expanded = finish_prepared(
            &connection, catalogue, data, data_plan, &schedule, &receipt,
            anchor, false, run_compiled_after_dataset, stage,
        ).await?;
        if !run_compiled_contraction { return Ok(expanded); }
        return upgrade_finish::finish(
            &connection, catalogue, &schedule, &receipt, anchor, &comparison.source_fingerprint, active_target, stage,
        ).await;
    }
    let anchor = (preparation_digest.as_deref().unwrap_or(
        "0000000000000000000000000000000000000000000000000000000000000000"),
        preparation.target_fingerprint.as_str());
    if let Some(admission) = upgrade_admission::read(database, anchor).await? {
        if !run_compiled_contraction {
            return Err("a native DbAdmin admission must resume all compiled phases".into());
        }
        return finish_native(
            &connection, catalogue, data, data_plan, &schedule, anchor, admission, active_target, stage,
        ).await;
    }
    if comparison.source_fingerprint != preparation.source_fingerprint {
        return Err("prepared DbAdmin expansion no longer matches the source and canonical schema".into());
    }
    let after_expand = if run_compiled_after_expand {
        admit_after_expand(catalogue, &schedule, &pending)?
    } else {
        Vec::new()
    };
    let after_dataset = if run_compiled_after_dataset {
        stage.set("admit_after_dataset");
        Some(upgrade_after_dataset::admit(catalogue, &schedule, &pending)?)
    } else {
        None
    };
    if let Some(native_preparation) = native_preparation {
        stage.set("enum_preflight");
        EnumRequest { database: database.clone(), transitions: comparison.enums.clone(),
            context: None, mappings: Default::default(), apply: false }.run().await?;
        stage.set("seal_native_admission");
        let expansion = ExpansionReceipt {
            public_fingerprint: comparison.source_fingerprint.clone(), after_expand, after_dataset, data_completed: false,
            contraction: Some(upgrade_finish::seal(&schedule, &pending)?), verify_expansion: None,
        };
        let mut admission = upgrade_admission::Admission::new(comparison.required_columns, comparison.enums, expansion);
        upgrade_admission::begin(
            database, anchor, &comparison.source_fingerprint, &native_preparation, &mut admission, &schedule, mode,
        ).await?;
        return finish_native(
            &connection, catalogue, data, data_plan, &schedule, anchor, admission, active_target, stage,
        ).await;
    }
    let before = schedule.iter().filter(|entry| entry.action.phase == "before_expand" &&
        (entry.triggered || pending.iter().any(|record| record.key() == entry.action.key)));
    let mut before_actions = Vec::new();
    for entry in before {
        if !entry.native {
            return Err(format!("cannot expand without legacy BEFORE_EXPAND action {:?}", entry.action.key));
        }
        before_actions.push(entry.action.key.as_str());
    }
    let enums = |apply| EnumRequest {
        database: database.clone(), transitions: comparison.enums.clone(),
        context: None, mappings: Default::default(), apply,
    };
    stage.set("enum_preflight");
    enums(false).run().await?;
    stage.set("stage_actions");
    action_journal::stage_schedule_with_journal(database, &schedule).await?;
    stage.set("before_expand");
    for key in before_actions {
        let receipt = catalogue.execute(database, key, "before_expand", &comparison.delta).await?;
        if !matches!(receipt.status, "applied" | "already_satisfied") {
            let reason = receipt.message.as_deref().unwrap_or("no successful action receipt");
            return Err(format!("cannot expand after DbAdmin action {key:?} returned {}: {reason}", receipt.status));
        }
    }
    stage.set("prepare_enums");
    enums(true).run().await?;

    stage.set("atlas_expand");
    let schema = upgrade_preflight::comparison_namespace(database).await?;
    let atlas = |dry_run| AtlasSync {
        target: TargetRequest {
            database: database.clone(), schema: schema.clone(), target_sql: None,
            statement_timeout_ms: connection.command_timeout_ms,
            nullable_columns: comparison.required_columns.clone(),
        },
        timeout_ms: connection.command_timeout_ms,
        dry_run,
        expansion_config: Some(EXPANSION_CONFIG.into()),
    };
    active_target.set(Some(schema.clone()));
    let changed = atlas(false).run().await?.changed;
    stage.set("atlas_verify_expansion");
    if atlas(true).run().await?.changed {
        return Err("Atlas expansion has not converged; later DbAdmin phases were not started".into());
    }
    active_target.set(None);
    if let Some(digest) = &preparation_digest {
        stage.set("record_expansion_receipt");
        let expanded = upgrade_preflight::compare(&connection).await?;
        let receipt = ExpansionReceipt {
            public_fingerprint: expanded.source_fingerprint, after_expand, after_dataset, data_completed: false,
            contraction: None, verify_expansion: None,
        };
        let columns: Vec<_> = expanded.required_columns.iter()
            .map(|column| format!("{}.{}", column.table, column.column)).collect();
        expansion_receipt::record(database, digest, &preparation.target_fingerprint, &receipt, &columns).await?;
        let anchor = (digest.as_str(), preparation.target_fingerprint.as_str());
        return finish_prepared(
            &connection, catalogue, data, data_plan, &schedule, &receipt,
            anchor, changed, run_compiled_after_dataset, stage,
        ).await;
    }
    stage.set("read_pending_actions");
    Ok(json!({
        "mode": "expanded_only", "schema_changed": changed,
        "pending_actions": action_journal::preview_schedule(database, &schedule).await?,
    }))
}

async fn finish_native(
    connection: &ConnectionRequest, catalogue: &Catalogue, data: &native_data::Catalogue, plan: Option<native_data::Plan>,
    schedule: &[ScheduledAction], anchor: (&str, &str), mut admission: upgrade_admission::Admission,
    active_target: &Cell<Option<String>>, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    let database = &connection.database;
    upgrade_admission::finish_prefix(database, anchor, catalogue, schedule, &mut admission, stage).await?;
    stage.set("plan_native_atlas_expansion");
    let atlas = native_atlas(connection, admission.nullable_columns.clone(), active_target).await?;
    let statements = atlas.plan_expansion().await?;
    active_target.set(None);
    stage.set("apply_native_atlas_expansion");
    let receipt = upgrade_admission::apply_expansion(database, anchor, admission, &statements).await?;
    verify_native_expansion(connection, &receipt, anchor, active_target, stage).await?;
    finish_prepared(connection, catalogue, data, plan, schedule, &receipt,
                    anchor, !statements.is_empty(), true, stage).await?;
    let mut result = upgrade_finish::finish(
        connection, catalogue, schedule, &receipt, anchor, &receipt.public_fingerprint, active_target, stage,
    ).await?;
    if !statements.is_empty() { result["schema_changed"] = json!(true); }
    Ok(result)
}

async fn native_atlas(
    connection: &ConnectionRequest, nullable_columns: Vec<crate::postgres::RequiredColumn>,
    active_target: &Cell<Option<String>>,
) -> Result<AtlasSync, String> {
    let schema = upgrade_preflight::comparison_namespace(&connection.database).await?;
    active_target.set(Some(schema.clone()));
    Ok(AtlasSync {
        target: TargetRequest {
            database: connection.database.clone(), schema, target_sql: None,
            statement_timeout_ms: connection.command_timeout_ms, nullable_columns,
        },
        timeout_ms: connection.command_timeout_ms, dry_run: true,
        expansion_config: Some(EXPANSION_CONFIG.into()),
    })
}

async fn verify_native_expansion(
    connection: &ConnectionRequest, receipt: &ExpansionReceipt, anchor: (&str, &str),
    active_target: &Cell<Option<String>>, stage: &Cell<&'static str>,
) -> Result<(), String> {
    let Some(nullable_columns) = receipt.verify_expansion.clone() else { return Ok(()) };
    stage.set("verify_native_atlas_expansion");
    let atlas = native_atlas(connection, nullable_columns, active_target).await?;
    if !atlas.plan_expansion().await?.is_empty() {
        return Err("Atlas expansion has not converged; later DbAdmin phases were not started".into());
    }
    active_target.set(None);
    if upgrade_preflight::compare(connection).await?.source_fingerprint != receipt.public_fingerprint {
        return Err("public schema changed before recording native Atlas verification".into());
    }
    expansion_receipt::complete_verification(&connection.database, anchor.0, anchor.1, receipt).await
}

fn admit_data(request: &Request, catalogue: &native_data::Catalogue) -> Result<Option<native_data::Plan>, String> {
    if !matches!((request.preparation.version, &request.preparation.data), (1, None) | (2, Some(_))) {
        return Err("invalid prepared DbAdmin upgrade evidence version".into());
    }
    if !request.run_compiled_data {
        if request.run_compiled_after_dataset {
            return Err("prepared DbAdmin AFTER_DATASET requires the compiled data phase".into());
        }
        return Ok(None);
    }
    if !request.run_compiled_after_expand {
        return Err("prepared DbAdmin data requires the compiled post-expansion phase".into());
    }
    let evidence = request.preparation.data.as_ref()
        .ok_or("prepared DbAdmin data requires the release's effective contribution graph")?;
    if evidence.compiled_data_declarations != catalogue.declarations() {
        return Err("prepared DbAdmin upgrade was made for a different compiled data catalogue".into());
    }
    // Validate the effective release graph even when it still has legacy
    // nodes. A hybrid release must not look complete by omitting those nodes.
    let plan = catalogue.plan(&evidence.contributions)?;
    if let Some(key) = evidence.contributions.iter().find_map(native_data::Candidate::legacy_key) {
        return Err(format!("cannot run prepared DbAdmin data without legacy contribution {key:?}"));
    }
    // The planner has already validated each unique key and its dependency
    // edges. With no legacy candidates, the counts prove full coverage.
    if plan.datasets.len() + plan.reconcilers.len() != evidence.compiled_data_declarations.len() {
        return Err("prepared DbAdmin data does not cover the compiled contribution graph".into());
    }
    Ok(Some(plan))
}

async fn finish_prepared(
    connection: &ConnectionRequest, catalogue: &Catalogue, data: &native_data::Catalogue,
    plan: Option<native_data::Plan>, schedule: &[ScheduledAction], receipt: &ExpansionReceipt,
    anchor: (&str, &str), changed: bool, run_after_dataset: bool, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    let database = &connection.database;
    let after_dataset = if run_after_dataset {
        stage.set("admit_after_dataset_receipts");
        let sealed = receipt.after_dataset.as_deref()
            .ok_or("prepared DbAdmin expansion has no sealed AFTER_DATASET action set")?;
        upgrade_after_dataset::verify(database, catalogue, schedule, sealed).await?;
        Some(sealed)
    } else {
        None
    };
    let expanded = finish_after_expand(database, catalogue, schedule, receipt, changed, stage).await?;
    let (mut result, data_completed) = finish_data(connection, data, plan, receipt, anchor, expanded, stage).await?;
    if let Some(sealed) = after_dataset {
        stage.set("after_dataset");
        let finished = upgrade_after_dataset::finish(database, catalogue, schedule, sealed, data_completed).await?;
        stage.set("read_pending_actions");
        result["mode"] = json!("expanded_with_compiled_after_dataset");
        result["after_dataset_actions"] = json!(finished);
        result["pending_actions"] = json!(action_journal::preview_schedule(database, schedule).await?);
    }
    Ok(result)
}

async fn finish_data(
    connection: &ConnectionRequest, catalogue: &native_data::Catalogue, plan: Option<native_data::Plan>,
    receipt: &ExpansionReceipt, anchor: (&str, &str), mut result: Value, stage: &Cell<&'static str>,
) -> Result<(Value, bool), String> {
    let Some(plan) = plan else { return Ok((result, receipt.data_completed)) };
    let mut executed = Vec::new();
    if !receipt.data_completed {
        stage.set("compiled_data");
        let database = &connection.database;
        executed = catalogue.apply_compiled(plan, database, Path::new("/data/files"),
            |key, event| native_data::report_notice(database, key, event)).await?;
        stage.set("record_data_receipt");
        if upgrade_preflight::compare(connection).await?.source_fingerprint != receipt.public_fingerprint {
            return Err("public schema changed before recording prepared DbAdmin data".into());
        }
        expansion_receipt::complete_data(database, anchor.0, anchor.1).await?;
    }
    result["mode"] = json!("expanded_with_compiled_data");
    result["compiled_data"] = json!(executed);
    Ok((result, true))
}

fn admit_after_expand(
    catalogue: &Catalogue, schedule: &[ScheduledAction], pending: &[PendingPreview],
) -> Result<Vec<String>, String> {
    let open: BTreeSet<_> = pending.iter().filter(|record| record.phase() == "after_expand")
        .map(PendingPreview::key).collect();
    schedule.iter()
        .filter(|entry| entry.action.phase == "after_expand" &&
            (entry.triggered || open.contains(entry.action.key.as_str())))
        .map(|entry| {
            let key = entry.action.key.as_str();
            if !entry.native {
                Err(format!("cannot run after expansion without legacy AFTER_EXPAND action {key:?}"))
            } else if !entry.triggered && !catalogue.can_resume_on_current_schema(key) {
                // A compatible journal alone does not prove that the legacy
                // source survived some other migration's contraction.
                Err(format!("cannot resume DbAdmin action {key:?} without its verified expansion"))
            } else {
                Ok(key.to_owned())
            }
        }).collect()
}

async fn finish_after_expand(
    database: &galaris_database::Settings, catalogue: &Catalogue, schedule: &[ScheduledAction],
    receipt: &ExpansionReceipt, changed: bool, stage: &Cell<&'static str>,
) -> Result<Value, String> {
    stage.set("admit_after_expand_receipts");
    let prepared: BTreeSet<_> = receipt.after_expand.iter().map(String::as_str).collect();
    if prepared.len() != receipt.after_expand.len() || prepared.iter().any(|key| {
        !catalogue.spec(key).is_ok_and(|spec| spec.phase == "after_expand")
    }) {
        return Err("invalid sealed DbAdmin post-expansion action set".into());
    }
    let action_receipts: Vec<_> = schedule.iter()
        .filter(|entry| prepared.contains(entry.action.key.as_str()))
        .map(|entry| &entry.action).collect();
    action_journal::verify_phase_receipts(database, &action_receipts).await?;
    let pending = action_journal::preview_schedule(database, schedule).await?;
    for record in &pending {
        if record.blocker().is_some() || record.phase() == "before_expand"
            || (record.phase() == "after_expand" && (receipt.data_completed || !record.compiled() || !prepared.contains(record.key())))
        {
            return Err(format!("DbAdmin action {:?} is not admitted by the verified expansion", record.key()));
        }
    }
    stage.set("after_expand");
    let open: BTreeSet<_> = pending.iter().map(PendingPreview::key).collect();
    let mut executed = Vec::new();
    for key in receipt.after_expand.iter().filter(|key| open.contains(key.as_str())) {
        // The admitted durable obligation, not a new predicate against a
        // changed schema, owns this execution and any retry.
        let result = catalogue.resume_sealed_action(database, key, "after_expand").await?;
        if result.status == "skipped" {
            // A concurrent completion is not our execution. The phase must
            // still retain the matching terminal receipt.
            continue;
        }
        if !matches!(result.status, "applied" | "already_satisfied") {
            let reason = result.message.as_deref().unwrap_or("no successful action receipt");
            return Err(format!("DbAdmin action {key:?} returned {}: {reason}", result.status));
        }
        executed.push(json!({"key": key, "status": result.status}));
    }
    stage.set("read_pending_actions");
    action_journal::verify_phase_receipts(database, &action_receipts).await?;
    let pending = action_journal::preview_schedule(database, schedule).await?;
    if pending.iter().any(|record| record.blocker().is_some() || matches!(record.phase(), "before_expand" | "after_expand")) {
        return Err("prepared DbAdmin expansion still has unfinished earlier actions".into());
    }
    Ok(json!({
        "mode": "expanded_and_compiled_actions", "schema_changed": changed,
        "actions": executed,
        "pending_actions": pending,
    }))
}
