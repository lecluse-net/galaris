//! Admission for the standalone Rust process, not a substitute for an upgrade.
//!
//! An existing schema must already match Atlas, unless a durable fresh
//! admission proves it has only the bootstrap journals. This entry point
//! does not certify hybrid convergence or authorize historical upgrade work.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::Path;

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::APPLICATION_NAME;
use crate::action_journal::{self, Action, ScheduledAction, Status};
use crate::atlas_target::{SchemaEvidence, TargetRequest};
use crate::failure_evidence::{self, Command};
use crate::fresh_schema::{Request, initialize_bootstrap_locked, initialize_bootstrap_then, public_populated};
use crate::native_action::Catalogue as Actions;
use crate::native_data::{self, Completed, ReconcileEvent};
use crate::synchronize::OperationMode;

const LOCK_TIMEOUT_MS: u32 = 60_000;
const COMMAND_TIMEOUT_SECONDS: f64 = 600.0;
const HASH_TEXT: &str =
    "SELECT pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1, 'UTF8')), 'hex')";

#[derive(Serialize)]
pub struct Receipt {
    schema: &'static str,
    compiled_actions: Vec<CompletedAction>,
    compiled_data: Vec<Completed>,
}

#[derive(Serialize)]
struct CompletedAction {
    key: String,
    phase: String,
    status: &'static str,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FreshProof {
    action_catalogue: String,
    actions: Vec<Action>,
}

struct Admission {
    id: String,
    journal_fingerprint: String,
    target_fingerprint: String,
    proof: FreshProof,
}

/// Only bootstrap, which checks the durable fresh-install marker and exact
/// admitted receipts under the DbAdmin lock, can grant this capability.
pub(crate) struct VerifiedFreshAction(());

pub async fn prepare(
    actions: &Actions,
    catalogue: &native_data::Catalogue,
    database: Settings,
    file_root: &Path,
    report: impl FnMut(&str, ReconcileEvent) -> Result<(), String>,
) -> Result<Receipt, String> {
    let stage = Cell::new("compiled_plan");
    prepare_inner(actions, catalogue, &database, file_root, report, &stage)
        .await.map_err(|error| failure_evidence::record(&database, Command::CompiledBootstrap, stage.get(), &error))
}

async fn prepare_inner(
    actions: &Actions,
    catalogue: &native_data::Catalogue,
    database: &Settings,
    file_root: &Path,
    report: impl FnMut(&str, ReconcileEvent) -> Result<(), String>,
    stage: &Cell<&'static str>,
) -> Result<Receipt, String> {
    let plan = crate::release_obligations::audit(actions, catalogue)?.startup_data_plan(catalogue)?;
    stage.set("configuration");
    if !file_root.is_absolute() {
        return Err("managed file root must be absolute".into());
    }
    let command_timeout_ms = command_timeout_ms()?;
    let request = Request { database: database.clone(), lock_timeout_ms: LOCK_TIMEOUT_MS, command_timeout_ms };
    stage.set("advisory_lock");
    prepare_schema(actions, catalogue, plan, &request, OperationMode::from_environment(), file_root, report, stage, None).await
}

pub(crate) async fn needs_fresh_install(database: &Settings) -> Result<bool, String> {
    let mut conn = database.connect_read_only(APPLICATION_NAME).await?;
    if !public_populated(&mut conn, database).await? {
        return Ok(true);
    }
    Ok(read_admission(database).await?.is_some())
}

pub(crate) async fn synchronize_fresh(
    actions: &Actions, catalogue: &native_data::Catalogue, connection: &crate::upgrade_preflight::Request, mode: OperationMode,
    file_root: &Path, report: impl FnMut(&str, ReconcileEvent) -> Result<(), String>,
    stage: &Cell<&'static str>, active_target: &Cell<Option<String>>,
) -> Result<Receipt, String> {
    let request = Request {
        database: connection.database.clone(), lock_timeout_ms: connection.lock_timeout_ms,
        command_timeout_ms: connection.command_timeout_ms,
    };
    prepare_schema(actions, catalogue, catalogue.compiled_plan()?, &request, mode, file_root, report, stage,
        Some(active_target)).await
}

async fn prepare_schema(
    actions: &Actions, catalogue: &native_data::Catalogue, plan: native_data::Plan, request: &Request, mode: OperationMode,
    file_root: &Path, report: impl FnMut(&str, ReconcileEvent) -> Result<(), String>,
    stage: &Cell<&'static str>, active_target: Option<&Cell<Option<String>>>,
) -> Result<Receipt, String> {
    let database = &request.database;
    let prepare = async |target: &TargetRequest, populated: bool| {
            stage.set("fresh_admission");
            let (fresh, journal_only_resume) = admit(actions, target, populated, mode).await?;
            let mut completed = Vec::new();
            if let Some(admission) = &fresh {
                let pending = fresh_pending(database, actions, &admission.proof).await?;
                if !populated || journal_only_resume {
                    stage.set("before_expand");
                    run_phase(actions, database, &admission.proof, &pending, "before_expand", &mut completed).await?;
                    stage.set("verify_pre_ddl_scope");
                    if target.evidence().await?.source_fingerprint != admission.journal_fingerprint {
                        return Err("public schema changed before admitted fresh DbAdmin DDL".into());
                    }
                } else if let Some(action) = admission.proof.actions.iter().find(|action| {
                    action.phase == "before_expand" && pending.contains(&action.key)
                }) {
                    return Err(format!("cannot resume fresh BEFORE_EXPAND DbAdmin action {:?} on a populated schema", action.key));
                }
            }
            stage.set("schema_admission");
            Ok(((fresh, completed), journal_only_resume))
        };
    let apply = async |(fresh, mut completed): (Option<Admission>, Vec<CompletedAction>)| {
            stage.set("verify_action_receipts");
            let pending = match &fresh {
                Some(fresh) => fresh_pending(database, actions, &fresh.proof).await?,
                // A schema match alone is not authority to resume old work.
                None => {
                    action_journal::ensure_no_pending_actions(database).await?;
                    BTreeSet::new()
                }
            };
            if let Some(fresh) = &fresh {
                stage.set("after_expand");
                run_phase(actions, database, &fresh.proof, &pending, "after_expand", &mut completed).await?;
            }
            stage.set("compiled_data");
            let data = catalogue.apply_compiled(plan, database, file_root, report).await?;
            if let Some(fresh) = &fresh {
                for phase in ["after_dataset", "after_contract"] {
                    stage.set(phase);
                    run_phase(actions, database, &fresh.proof, &pending, phase, &mut completed).await?;
                }
                stage.set("complete_admission");
                action_journal::ensure_no_pending_actions(database).await?;
                if let Some(active_target) = active_target {
                    stage.set("verify_installed_schema");
                    crate::upgrade_contraction::verify_final(
                        &crate::upgrade_preflight::Request {
                            database: database.clone(), lock_timeout_ms: request.lock_timeout_ms,
                            command_timeout_ms: request.command_timeout_ms,
                        }, &fresh.target_fingerprint, active_target,
                    ).await?;
                    stage.set("complete_admission");
                }
                finish_admission(database, &fresh.id, active_target.is_some()).await?;
            }
            Ok((completed, data))
        };
    let (schema, (compiled_actions, compiled_data)) = match active_target {
        Some(target) => initialize_bootstrap_locked(request, target, |name| stage.set(name), prepare, apply).await?,
        None => initialize_bootstrap_then(request, |name| stage.set(name), prepare, apply).await?,
    };
    Ok(Receipt { schema, compiled_actions, compiled_data })
}

async fn admit(
    actions: &Actions, target: &TargetRequest, populated: bool, mode: OperationMode,
) -> Result<(Option<Admission>, bool), String> {
    let database = &target.database;
    if populated {
        let Some(admission) = read_admission(database).await? else {
            return Ok((None, false));
        };
        let evidence = target.evidence().await?;
        if admission.target_fingerprint != target_digest(&evidence)?
            || admission.proof.action_catalogue != catalogue_digest(database, actions).await?
        {
            return Err("unresolved fresh DbAdmin admission was made for a different schema or action catalogue".into());
        }
        let journal_only = admission.journal_fingerprint == evidence.source_fingerprint;
        return Ok((Some(admission), journal_only));
    }

    let evidence = target.evidence().await?;
    let schedule = action_journal::resolve_schedule(
        &actions.compiled_candidates(), actions, &evidence.delta,
    )?;
    let triggered: Vec<_> = schedule.into_iter().filter(|entry| entry.triggered)
        .map(|entry| entry.action).collect();
    let proof = FreshProof {
        action_catalogue: catalogue_digest(database, actions).await?,
        actions: triggered,
    };
    let admission = stage_admission(database, &evidence, proof, mode).await?;
    Ok((Some(admission), false))
}

fn target_digest(evidence: &SchemaEvidence) -> Result<&str, String> {
    evidence.raw["fingerprint"].as_str().ok_or_else(|| "missing canonical fresh schema fingerprint".into())
}

async fn catalogue_digest(database: &Settings, actions: &Actions) -> Result<String, String> {
    crate::expansion_receipt::fingerprint(database, &actions.declarations()).await
}

async fn stage_admission(
    database: &Settings, evidence: &SchemaEvidence, proof: FreshProof, mode: OperationMode,
) -> Result<Admission, String> {
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    let mut tx = connection.begin().await.map_err(|error| diagnostic(database, "begin fresh DbAdmin admission", &error))?;
    let applied = async {
        if public_populated(&mut tx, database).await? || schema_digest(&mut tx, database).await? != evidence.source_fingerprint {
            return Err("public schema changed before fresh DbAdmin admission".into());
        }
        crate::postgres::bootstrap_journal_in(&mut tx, database).await?;
        let journal_fingerprint = schema_digest(&mut tx, database).await?;
        for action in &proof.actions {
            action_journal::write(&mut tx, database, action, Status::Deferred, None, true).await?;
        }
        let target_fingerprint = target_digest(evidence)?.to_owned();
        let summary = json!({
            "verdict": "staged", "scope": "fresh_compiled",
            "issues": 0, "fatal_issues": 0, "actions": proof.actions.len(),
            "required_columns_remaining": [], "fresh_install_v1": &proof,
        });
        let id = query_scalar(
            "INSERT INTO public.dbadmin_runs
                (id, mode, verdict, scope_fingerprint, target_fingerprint, started_at, finished_at, summary)
             VALUES (gen_random_uuid(), $4, 'staged', $1, $2, now(), now(), $3::text::jsonb)
             RETURNING id::text",
        )
        .bind(&journal_fingerprint)
        .bind(&target_fingerprint)
        .bind(summary.to_string())
        .bind(mode.as_str())
        .fetch_one(&mut *tx).await
        .map_err(|error| diagnostic(database, "write fresh DbAdmin admission", &error))?;
        Ok(Admission { id, journal_fingerprint, target_fingerprint, proof })
    }.await;
    match applied {
        Ok(admission) => {
            tx.commit().await.map_err(|error| diagnostic(database, "commit fresh DbAdmin admission", &error))?;
            Ok(admission)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", diagnostic(database, "rollback fresh DbAdmin admission", &error))),
        },
    }
}

async fn schema_digest(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<String, String> {
    query("SET LOCAL search_path TO public").execute(&mut **tx).await
        .map_err(|error| diagnostic(database, "configure fresh DbAdmin admission", &error))?;
    let catalog = crate::postgres::read_schema_catalog(tx, "public", database).await?;
    query_scalar(HASH_TEXT).bind(&catalog).fetch_one(&mut **tx).await
        .map_err(|error| diagnostic(database, "fingerprint fresh DbAdmin schema", &error))
}

async fn read_admission(database: &Settings) -> Result<Option<Admission>, String> {
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let exists: bool = query_scalar("SELECT pg_catalog.to_regclass('public.dbadmin_runs') IS NOT NULL")
        .fetch_one(&mut connection).await
        .map_err(|error| diagnostic(database, "locate fresh DbAdmin admission", &error))?;
    if !exists {
        return Ok(None);
    }
    let record = query(
        "SELECT id::text, scope_fingerprint, target_fingerprint,
                (summary -> 'fresh_install_v1')::text AS proof,
                EXISTS (SELECT 1 FROM public.dbadmin_runs other WHERE other.id <> admission.id) AS superseded
           FROM public.dbadmin_runs admission
          WHERE mode IN ('production', 'development') AND verdict = 'staged' AND summary ? 'fresh_install_v1'
          ORDER BY id LIMIT 1",
    )
    .fetch_optional(&mut connection).await
    .map_err(|error| diagnostic(database, "read fresh DbAdmin admission", &error))?;
    let Some(row) = record else { return Ok(None) };
    let invalid = |_| "invalid durable fresh DbAdmin admission".to_owned();
    if row.try_get::<bool, _>("superseded").map_err(invalid)? {
        return Err("fresh DbAdmin admission was superseded by another run".into());
    }
    let proof: &str = row.try_get("proof").map_err(invalid)?;
    Ok(Some(Admission {
        id: row.try_get("id").map_err(invalid)?,
        journal_fingerprint: row.try_get("scope_fingerprint").map_err(invalid)?,
        target_fingerprint: row.try_get("target_fingerprint").map_err(invalid)?,
        proof: serde_json::from_str(proof).map_err(|_| "invalid durable fresh DbAdmin admission")?,
    }))
}

async fn fresh_pending(
    database: &Settings, actions: &Actions, proof: &FreshProof,
) -> Result<BTreeSet<String>, String> {
    let mut keys = BTreeSet::new();
    for action in &proof.actions {
        let spec = actions.spec(&action.key)?;
        if !keys.insert(&action.key) || action.phase != spec.phase || action.checksum != spec.checksum
            || action.required != spec.required
            || !action.compatible_checksums.iter().map(String::as_str).eq(spec.compatible_checksums.iter().copied())
        {
            return Err(format!("invalid compiled action {:?} in fresh DbAdmin admission", action.key));
        }
    }
    let schedule: Vec<_> = proof.actions.iter().map(|action| ScheduledAction {
        action: action.clone(), triggered: false, native: true,
    }).collect();
    let pending = action_journal::preview_schedule(database, &schedule).await?;
    for record in &pending {
        if !record.compiled() || record.blocker().is_some() {
            return Err(format!("native startup refused unfinished DbAdmin action {:?}", record.key()));
        }
    }
    action_journal::verify_phase_receipts(database, &proof.actions.iter().collect::<Vec<_>>()).await?;
    Ok(pending.into_iter().map(|record| record.key().to_owned()).collect())
}

async fn run_phase(
    actions: &Actions, database: &Settings, proof: &FreshProof, pending: &BTreeSet<String>,
    phase: &str, completed: &mut Vec<CompletedAction>,
) -> Result<(), String> {
    for action in proof.actions.iter().filter(|action| action.phase == phase && pending.contains(&action.key)) {
        let receipt = actions.execute_admitted_fresh(database, &action.key, phase, VerifiedFreshAction(())).await?;
        if !matches!(receipt.status, "applied" | "already_satisfied") {
            let detail = receipt.message.as_deref().unwrap_or("no successful action receipt");
            return Err(format!("fresh DbAdmin action {:?} returned {}: {detail}", action.key, receipt.status));
        }
        completed.push(CompletedAction { key: action.key.clone(), phase: action.phase.clone(), status: receipt.status });
    }
    Ok(())
}

async fn finish_admission(database: &Settings, id: &str, retain_receipt: bool) -> Result<(), String> {
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    let statement = if retain_receipt {
        "UPDATE public.dbadmin_runs SET verdict='converged', finished_at=pg_catalog.now(),
           summary=jsonb_set(summary, '{verdict}', '\"converged\"'::jsonb)
         WHERE id=$1::text::uuid AND verdict='staged' AND summary ? 'fresh_install_v1'"
    } else {
        "DELETE FROM public.dbadmin_runs WHERE id=$1::text::uuid AND verdict='staged'
          AND summary ? 'fresh_install_v1'"
    };
    let result = query(statement).bind(id).execute(&mut connection).await
        .map_err(|error| diagnostic(database, "complete fresh DbAdmin admission", &error))?;
    if result.rows_affected() != 1 {
        return Err("fresh DbAdmin admission disappeared before completion".into());
    }
    Ok(())
}

fn diagnostic(database: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    crate::native_action::sql_diagnostic(database, stage, error)
}

pub(crate) fn command_timeout_ms() -> Result<u32, String> {
    const SETTING: &str = "DBADMIN_COMMAND_TIMEOUT_SECONDS";
    let error = || format!("{SETTING} must be between 1 and 86400 seconds");
    let seconds = match std::env::var(SETTING) {
        Ok(raw) => raw.trim().parse::<f64>().map_err(|_| error())?,
        Err(std::env::VarError::NotPresent) => COMMAND_TIMEOUT_SECONDS,
        Err(std::env::VarError::NotUnicode(_)) => return Err(error()),
    };
    if !(1.0..=86_400.0).contains(&seconds) {
        return Err(error());
    }
    Ok((seconds * 1_000.0) as u32)
}
