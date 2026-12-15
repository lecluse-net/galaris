pub(crate) mod backup;
pub(crate) mod volume;
mod contraction;
#[cfg(test)]
mod contraction_tests;
pub mod dataset;
mod dataset_schedule;
pub mod ddl;
mod diagnostics;
mod directory;
pub(crate) mod internal_secrets;
pub(crate) mod driver;
pub mod maintenance;
pub mod model;
#[cfg(test)]
mod model_objects_tests;
#[cfg(test)]
mod row_security_tests;
pub mod models;
pub mod module_actions;
mod reference;
pub(crate) use reference::build_reference;
use reference::{journal_target, model_target};
pub mod replication;
pub mod roles;
pub mod schema_projection;
pub mod table;
pub mod triggers;

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    future::Future,
    pin::Pin,
};

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    core::{
        params::{self, crypto::Encryption},
        settings::Settings,
    },
    modules::{ACTIVE, Module},
};
use model::{Enum, Model, ModuleObject, RowSecurity, StagedColumns};
use contraction::Contractions;
pub use dataset_schedule::ModuleDataset;
use dataset_schedule::DatasetSchedule;
use diagnostics::DiagnosticPolicy;
use module_actions::{
    ActionReport, ModuleAction, ModuleReconciler, Phase, Schedule, TransitionSet,
};
use schema_projection::SchemaProjection;

const LOCK_KEY: i64 = 6_749_151_842_021_806_167;

/// A post-commit account observer consumes the same catalogue as DbAdmin.
/// Take this transaction lock before acquiring domain locks.
pub(crate) async fn lock_catalogue_for_account_observer(
    db: &mut PgConnection,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(db)
        .await?;
    Ok(())
}
const REQUIRED_EXTENSIONS: &[&str] = &["vector", "pg_trgm"];

pub struct DatasetContext<'a> {
    pub connection: &'a mut PgConnection,
    pub encryption: &'a Encryption,
    pub privileges: &'a BTreeSet<&'static str>,
}

pub type Dataset =
    for<'a> fn(
        DatasetContext<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), DbAdminError>> + Send + 'a>>;

#[derive(Debug)]
pub enum DbAdminError {
    Database(sqlx::Error),
    Plan(String),
    Message(&'static str),
}

impl From<sqlx::Error> for DbAdminError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl fmt::Display for DbAdminError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(sqlx::Error::Database(cause)) => write!(
                formatter,
                "PostgreSQL operation failed (SQLSTATE {})",
                cause.code().as_deref().unwrap_or("unknown")
            ),
            Self::Database(sqlx::Error::Io(cause)) => write!(
                formatter,
                "PostgreSQL transport failed ({:?})",
                cause.kind()
            ),
            Self::Database(_) => formatter.write_str("PostgreSQL operation failed"),
            Self::Plan(message) => formatter.write_str(message),
            Self::Message(message) => formatter.write_str(message),
        }
    }
}

impl Error for DbAdminError {}

#[derive(Serialize)]
pub struct ResultSummary {
    pub run_id: String,
    pub mode: &'static str,
    pub verdict: &'static str,
    pub schema_changed: bool,
    pub required_columns: Vec<String>,
    pub issues: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    actions: Vec<ActionReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    schema_projections: Vec<&'static str>,
    #[serde(skip)]
    issue_records: Vec<Issue>,
}

struct Issue {
    phase: &'static str,
    object: Option<String>,
    fatal: bool,
    message: String,
}

impl ResultSummary {
    fn issue(&mut self, phase: &'static str, object: Option<String>, fatal: bool, message: &str, diagnostics: DiagnosticPolicy<'_>) {
        let message = diagnostics.sanitize(message);
        let object = object.map(|name| diagnostics.sanitize(&name));
        self.issues.push(match &object {
            Some(object) => format!("{object}: {message}"),
            None => message.clone(),
        });
        self.issue_records.push(Issue {
            phase,
            object,
            fatal,
            message,
        });
    }

    fn has_fatal(&self) -> bool {
        self.issue_records.iter().any(|issue| issue.fatal)
    }
}

struct Catalogue {
    prepare_web_push: bool,
    models: Vec<&'static Model>,
    enums: Vec<&'static Enum>,
    objects: Vec<ModuleObject>,
    row_security: BTreeMap<&'static str, RowSecurity>,
    privileges: BTreeSet<&'static str>,
    actions: Vec<&'static ModuleAction>,
    schema_projections: BTreeMap<&'static str, SchemaProjection>,
    datasets: DatasetSchedule,
    reconcilers: Vec<&'static ModuleReconciler>,
}

fn catalogue(modules: impl IntoIterator<Item = &'static Module>) -> Result<Catalogue, DbAdminError> {
    let mut names = BTreeSet::new();
    let mut models = Vec::new();
    let mut privileges = BTreeSet::new();
    let mut enums = Vec::new();
    let mut enum_names = BTreeSet::new();
    let mut objects = Vec::new();
    let mut object_owners = BTreeMap::new();
    let mut row_security = BTreeMap::new();
    let mut actions = BTreeMap::new();
    let mut schema_projections = BTreeMap::new();
    let mut reconcilers = BTreeMap::new();
    let mut datasets = Vec::new();
    for module in modules {
        for &model in module.models {
            if !names.insert(model.table) {
                tracing::error!(
                    module = module.name,
                    table = model.table,
                    "Duplicate model in DbAdmin catalogue"
                );
                return Err(DbAdminError::Message(
                    "Duplicate model in DbAdmin catalogue",
                ));
            }
            models.push(model);
        }
        for declaration in module.row_security {
            if !module
                .models
                .iter()
                .any(|model| model.table == declaration.table)
            {
                return Err(DbAdminError::Plan(format!(
                    "Module {} does not own row-level security table {}",
                    module.name, declaration.table
                )));
            }
            if row_security
                .insert(declaration.table, declaration.mode)
                .is_some()
            {
                return Err(DbAdminError::Plan(format!(
                    "Module {} declares row-level security twice for {}",
                    module.name, declaration.table
                )));
            }
        }
        for &definition in module.enums {
            if !enum_names.insert(definition.name) {
                return Err(DbAdminError::Plan(format!(
                    "Duplicate ENUM {} in module {}",
                    definition.name, module.name
                )));
            }
            enums.push(definition);
        }
        for &definition in module.objects {
            let identity = definition.identity();
            if definition.name.is_empty() || definition.name.contains('\0')
                || definition.trigger_table().is_some_and(|table| table.is_empty() || table.contains('\0'))
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid PostgreSQL object identity declared by module {}",
                    module.name
                )));
            }
            if let Some(table) = definition.policy_table()
                && !module.models.iter().any(|model| model.table == table)
            {
                return Err(DbAdminError::Plan(format!(
                    "Module {} does not own the policy table for {identity}",
                    module.name
                )));
            }
            if let Some(owner) = object_owners.insert(identity.clone(), module.name) {
                return Err(DbAdminError::Plan(format!(
                    "PostgreSQL object {identity} is declared by both {owner} and {}",
                    module.name
                )));
            }
            objects.push(ModuleObject {
                module: module.name,
                definition,
            });
        }
        for &code in module.privileges {
            if !privileges.insert(code) {
                tracing::error!(
                    module = module.name,
                    code,
                    "Duplicate privilege in DbAdmin catalogue"
                );
                return Err(DbAdminError::Message(
                    "Duplicate privilege in DbAdmin catalogue",
                ));
            }
        }
        for &action in module.actions {
            if action.key.is_empty()
                || action.checksum.is_empty()
                || actions.insert(action.key, action).is_some()
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid or duplicate DbAdmin action in module {}: {}",
                    module.name, action.key
                )));
            }
            if !action.contractions.is_empty()
                && (!action.required || !matches!(action.phase, Phase::AfterExpand | Phase::AfterDataset)
                    || !action.contractions.iter().all(|target| target.valid()))
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid contraction declared by DbAdmin action {} in module {}",
                    action.key, module.name
                )));
            }
        }
        for &(key, projection) in module.schema_projections {
            if !module.actions.iter().any(|action| {
                action.key == key && action.required && action.phase == Phase::BeforeExpand
            }) || schema_projections.insert(key, projection).is_some()
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid schema projection for DbAdmin action {key} in module {}",
                    module.name
                )));
            }
        }
        for &reconciler in module.reconcilers {
            if reconciler.key.is_empty() || reconcilers.insert(reconciler.key, reconciler).is_some()
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid or duplicate DbAdmin reconciler in module {}: {}",
                    module.name, reconciler.key
                )));
            }
        }
        datasets.push(module);
    }
    let datasets = DatasetSchedule::prepare(datasets, &models)?;
    let reconcilers = module_actions::ordered_reconcilers(reconcilers, datasets.keys())?;
    Ok(Catalogue {
        prepare_web_push: false,
        models,
        enums,
        objects,
        row_security,
        privileges,
        actions: actions.into_values().collect(),
        schema_projections,
        datasets,
        reconcilers,
    })
}

pub async fn model_ddl(connection: &mut PgConnection) -> Result<ddl::Ddl, DbAdminError> {
    let catalogue = catalogue(ACTIVE)?;
    model_ddl_from(connection, &catalogue).await
}

async fn model_ddl_from(
    connection: &mut PgConnection,
    catalogue: &Catalogue,
) -> Result<ddl::Ddl, DbAdminError> {
    let mut transaction = connection.begin().await?;
    driver::postgresql::triggers::protect_simulated_ddl(&mut transaction).await?;
    reference::verify_server(&mut transaction).await?;
    prepare_extensions(&mut transaction).await?;
    let mut target = model_target(&mut transaction, catalogue, &StagedColumns::new()).await?;
    target.objects.extend(
        public_schema(&mut transaction)
            .await?
            .objects
            .into_iter()
            .filter(|(_, object)| {
                object.kind == ddl::Kind::Extension
                    && REQUIRED_EXTENSIONS.contains(&object.name.as_str())
            }),
    );
    transaction.rollback().await?;
    Ok(ddl::Ddl::from_model_schema(target, &catalogue.enums))
}

/// A live promotion never runs migration hooks or prepares a projected schema.
/// The updater separately compares the two images' data and protocol contracts.
pub(crate) async fn verify_online(pool: &PgPool) -> Result<(), DbAdminError> {
    let catalogue = catalogue(crate::modules::python_coexist())?;
    let owned = catalogue.models.iter().map(|model| model.table).collect();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx).await?;
    sqlx::query("SET LOCAL lock_timeout = '500ms'").execute(&mut *tx).await?;
    let available: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(LOCK_KEY).fetch_one(&mut *tx).await?;
    if !available {
        return Err(DbAdminError::Message("DbAdmin is busy, retry the online update later"));
    }
    let converged = sqlx::query_scalar::<_, bool>(
        "SELECT verdict='converged' FROM dbadmin_runs ORDER BY started_at DESC, id DESC LIMIT 1",
    ).fetch_optional(&mut *tx).await?;
    if converged != Some(true) {
        return Err(DbAdminError::Message("Online update requires a converged installation"));
    }
    reference::verify_server(&mut tx).await?;
    let target = model_target(&mut tx, &catalogue, &StagedColumns::new()).await?;
    module_plan(&mut tx, &target, &owned, &catalogue.enums, None)
        .await?.check_model_convergence()?;
    tx.rollback().await?;
    Ok(())
}

pub async fn synchronize(
    pool: &PgPool,
    settings: &Settings,
    mode: &'static str,
    dry_run: bool,
) -> Result<ResultSummary, DbAdminError> {
    let mut catalogue = catalogue(ACTIVE)?;
    catalogue.prepare_web_push = true;
    synchronize_catalogue(pool, settings, mode, dry_run, &catalogue).await
}

pub(crate) async fn synchronize_coexist(
    pool: &PgPool,
    settings: &Settings,
    mode: &'static str,
    dry_run: bool,
    modules: impl IntoIterator<Item = &'static Module>,
) -> Result<ResultSummary, DbAdminError> {
    let mut catalogue = catalogue(modules)?;
    catalogue.prepare_web_push = true;
    synchronize_catalogue(pool, settings, mode, dry_run, &catalogue).await
}

#[cfg(test)]
async fn synchronize_modules(
    pool: &PgPool,
    settings: &Settings,
    mode: &'static str,
    dry_run: bool,
    modules: impl IntoIterator<Item = &'static Module>,
) -> Result<ResultSummary, DbAdminError> {
    let catalogue = catalogue(modules)?;
    synchronize_catalogue(pool, settings, mode, dry_run, &catalogue).await
}

fn model_source(catalogue: &Catalogue) -> String {
    let mut canonical = model::render(&catalogue.models, &catalogue.enums, &StagedColumns::new());
    for object in &catalogue.objects {
        canonical.push_str(&object.definition.statement());
        canonical.push_str(";\n");
    }
    for (table, mode) in &catalogue.row_security {
        canonical.push_str(&format!(
            "-- Row-level security on {}: {mode:?}\n",
            ddl::ident(table)
        ));
    }
    for default in model::deferred_defaults(&catalogue.models) {
        canonical.push_str(&default.statement());
        canonical.push_str(";\n");
    }
    canonical
}

async fn synchronize_catalogue(
    pool: &PgPool,
    settings: &Settings,
    mode: &'static str,
    dry_run: bool,
    catalogue: &Catalogue,
) -> Result<ResultSummary, DbAdminError> {
    let diagnostics = DiagnosticPolicy::new(&settings.database.password);
    let canonical = model_source(catalogue);
    let encryption = if dry_run {
        None
    } else {
        Some(
            Encryption::from_master_key(
                settings.encryption_master_key.as_deref(),
                settings.is_dev(),
            )
            .map_err(DbAdminError::Message)?,
        )
    };
    // Both implementations take the same PostgreSQL session lock. Detaching makes
    // dropping the connection release this lock even when a run is cancelled.
    let mut connection = pool.acquire().await?.detach();
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut connection)
        .await?;
    let started: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
        .fetch_one(&mut connection)
        .await?;
    let run_id = Uuid::new_v4();
    let mut result = ResultSummary {
        run_id: run_id.to_string(),
        mode,
        verdict: "fatal",
        schema_changed: false,
        required_columns: Vec::new(),
        issues: Vec::new(),
        actions: Vec::new(),
        schema_projections: Vec::new(),
        issue_records: Vec::new(),
    };
    let outcome = converge(
        &mut connection,
        settings,
        catalogue,
        encryption.as_ref(),
        &mut result,
    )
    .await;
    if let Err(error) = outcome {
        result.verdict = "fatal";
        result.issue("orchestrator", None, true, &error.to_string(), diagnostics);
    }
    for issue in &result.issues {
        tracing::error!(%run_id, %issue, "DbAdmin synchronization failed");
    }
    if !dry_run {
        let scope = catalogue
            .models
            .iter()
            .map(|model| model.table.to_owned())
            .chain(catalogue.objects.iter().map(|object| {
                format!("{}: {}", object.module, object.definition.identity())
            }))
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(error) = persist_run(
            &mut connection,
            run_id,
            &started,
            &scope,
            &canonical,
            &result,
        )
        .await
        {
            let issue = diagnostics.sanitize(&format!(
                "Could not persist DbAdmin journal: {}",
                DbAdminError::from(error)
            ));
            tracing::error!(%run_id, %issue);
            result.issue("journal", None, true, &issue, diagnostics);
            result.verdict = "fatal";
        }
    }
    Ok(result)
}

async fn persist_run(
    connection: &mut PgConnection,
    run_id: Uuid,
    started: &str,
    scope: &str,
    canonical: &str,
    result: &ResultSummary,
) -> Result<(), sqlx::Error> {
    let summary = serde_json::json!({
        "verdict": result.verdict, "issues": result.issues.len(),
        "fatal_issues": result.issue_records.iter().filter(|issue| issue.fatal).count(),
        "actions": result.actions.len(), "action_results": result.actions,
        "required_columns_remaining": result.required_columns, "schema_changed": result.schema_changed,
    });
    let mut transaction = connection.begin().await?;
    sqlx::query("INSERT INTO dbadmin_runs (id, mode, verdict, scope_fingerprint, target_fingerprint, started_at, finished_at, summary) VALUES ($1, $2, $3, $4, $5, $6::text::timestamptz, clock_timestamp(), $7::text::jsonb)")
        .bind(run_id).bind(result.mode).bind(result.verdict).bind(fingerprint(scope)).bind(fingerprint(canonical))
        .bind(started).bind(summary.to_string()).execute(&mut *transaction).await?;
    for issue in result.issue_records.iter().take(100) {
        sqlx::query("INSERT INTO dbadmin_issues(run_id, phase, object_name, fatal, message) VALUES ($1, $2, $3, $4, $5)")
            .bind(run_id).bind(issue.phase).bind(&issue.object).bind(issue.fatal).bind(&issue.message)
            .execute(&mut *transaction).await?;
    }
    transaction.commit().await
}

async fn converge(
    connection: &mut PgConnection,
    settings: &Settings,
    catalogue: &Catalogue,
    encryption: Option<&Encryption>,
    result: &mut ResultSummary,
) -> Result<(), DbAdminError> {
    let diagnostics = DiagnosticPolicy::new(&settings.database.password);
    let models = &catalogue.models;
    let registry_tables = models.iter().map(|model| model.table).collect::<Vec<_>>();
    let mut transaction = connection.begin().await?;
    let connection = &mut *transaction;
    ddl::use_standard_array_literals(connection).await?;
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(format!("{}ms", settings.dbadmin_timeout.as_millis()))
        .execute(&mut *connection)
        .await?;
    if let Some(encryption) = encryption {
        params::verify_existing_key(connection, encryption).await?;
    } else {
        driver::postgresql::triggers::protect_simulated_ddl(connection).await?;
    }
    reference::verify_server(connection).await?;
    prepare_extensions(connection).await?;
    let live = public_schema(connection).await?;
    let staged = staged_columns(models, &live);
    result.required_columns = required_columns(&staged);
    let mut owned: BTreeSet<_> = registry_tables.into_iter().collect();
    let target = model_target(connection, catalogue, &staged).await?;
    let delta = TransitionSet::new(&live, &target, &staged);
    let schedule = Schedule::prepare(connection, &catalogue.actions, &delta, result, diagnostics, encryption.is_some()).await?;
    if encryption.is_none()
        && schedule
            .before_expand_keys()
            .any(|key| catalogue.schema_projections.contains_key(key))
    {
        preview(connection, catalogue, &schedule, owned, result, diagnostics).await?;
        transaction.rollback().await?;
        return Ok(());
    }

    let contractions = schedule.contractions();
    owned.extend(contractions.retired_tables());
    let Some(encryption) = encryption else {
        let live = reconcile_serial_sequence_names(connection, live, &target, contractions, result).await?;
        let plan = ddl::Plan::module(connection, live, &target, &owned, &catalogue.enums, Some(contractions)).await?;
        finish_preview(plan, &staged, result)?;
        transaction.rollback().await?;
        return Ok(());
    };
    if !result.issues.is_empty() {
        // An unknown optional obligation still prevents model changes that
        // could retire data it needs. Keep its original journal intact.
        transaction.rollback().await?;
        result.verdict = "degraded";
        return Ok(());
    }

    if !schedule.is_empty() {
        if models::JOURNAL
            .iter()
            .any(|entry| !live.tables.contains_key(entry.table))
        {
            let journal = journal_target()?;
            let journal_tables = models::JOURNAL.iter().map(|entry| entry.table).collect();
            let (_, prepare) =
                plan_expansion(connection, live.clone(), &journal, &journal_tables, &[], &Contractions::default()).await?;
            result.schema_changed |= !prepare.is_empty();
            prepare.apply(connection).await?;
        }
        schedule.stage(connection).await?;
    }
    ddl::search_path(connection, "public").await?;
    let ready = schedule
        .run(connection, Phase::BeforeExpand, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;
    if !ready {
        // A deferred preparation may commit progress, but the live objects
        // it refers to must survive until the postcondition is satisfied.
        result.schema_changed |= public_schema(connection).await? != live;
        transaction.commit().await?;
        result.verdict = "degraded";
        return Ok(());
    }

    contractions.lock_sources(connection).await?;
    let prepared = public_schema(connection).await?;
    if schedule.has_phase(Phase::BeforeExpand) {
        result.schema_changed |= prepared != live;
    }
    let (expansion, plan) =
        plan_expansion(connection, prepared, &target, &owned, &catalogue.enums, contractions).await?;
    result.schema_changed |= !plan.is_empty();
    plan.apply(connection).await?;
    module_plan(connection, &expansion, &owned, &catalogue.enums, None)
        .await?
        .check_model_convergence()?;
    ddl::search_path(connection, "public").await?;
    schedule
        .run(connection, Phase::AfterExpand, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;

    let datasets = catalogue.datasets.run(connection, encryption, &catalogue.privileges, result, diagnostics).await?;
    module_actions::run_reconcilers(connection, &catalogue.reconcilers, datasets.failed, result, diagnostics).await?;
    check_action_failures(result)?;
    schedule
        .run(connection, Phase::AfterDataset, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;

    let mut remaining = StagedColumns::new();
    for (table, column) in &staged {
        let query = format!(
            "SELECT EXISTS (SELECT FROM public.{} WHERE {} IS NULL)",
            ddl::ident(table),
            ddl::ident(column)
        );
        if sqlx::query_scalar(&query)
            .fetch_one(&mut *connection)
            .await?
        {
            remaining.insert((table.clone(), column.clone()));
        }
    }
    if result.issues.is_empty() {
        let contract = !contractions.is_empty() && remaining.is_empty();
        if contract || remaining != staged {
            let mut target = model_target(connection, catalogue, &remaining).await?;
            if contract {
                ddl::search_path(connection, "public").await?;
                schedule.verify_contractions(connection, &delta).await?;
                contractions.protect_dependents(connection).await?;
            }
            let current = public_schema(connection).await?;
            if !contract && !contractions.is_empty() {
                target = contractions.expansion(&current, &target)?;
            }
            let finish = ddl::Plan::module(
                connection,
                current,
                &target,
                &owned,
                &catalogue.enums,
                contract.then_some(contractions),
            )
            .await?;
            result.schema_changed |= !finish.is_empty();
            finish.apply(connection).await?;
            module_plan(connection, &target, &owned, &catalogue.enums, None)
                .await?
                .check_model_convergence()?;
        }
        result.required_columns = required_columns(&remaining);
        if remaining.is_empty() {
            if schedule.has_phase(Phase::AfterContract) {
                ddl::search_path(connection, "public").await?;
                schedule
                    .run(connection, Phase::AfterContract, &delta, result, diagnostics)
                    .await?;
                check_action_failures(result)?;
            }
            // An action or dataset can change managed DDL after the expansion
            // check, even on a run that did not have to contract anything.
            let canonical = if staged.is_empty() {
                target
            } else {
                model_target(connection, catalogue, &remaining).await?
            };
            module_plan(connection, &canonical, &owned, &catalogue.enums, None)
                .await?
                .check_model_convergence()?;
        }
    } else {
        // A non-fatal contribution may have left semantic work undone even
        // where historical values are non-NULL. Tighten only columns whose
        // declared producer completed and whose rows are all filled. Do not
        // plan other DDL, run after-contract hooks or retire source objects.
        let mut pending = staged.clone();
        for entry @ (table, column) in staged.difference(&remaining) {
            if !datasets.backfilled.contains(&(table.as_str(), column.as_str())) {
                continue;
            }
            sqlx::query(&format!(
                "ALTER TABLE ONLY {} ALTER COLUMN {} SET NOT NULL",
                ddl::qualified("public", table), ddl::ident(column),
            )).execute(&mut *connection).await?;
            pending.remove(entry);
            result.schema_changed = true;
        }
        result.required_columns = required_columns(&pending);
    }
    let verdict = verdict(result, &remaining);
    if catalogue.prepare_web_push && verdict == "converged" {
        params::web_push::prepare_startup(connection, encryption)
            .await
            .map_err(|error| DbAdminError::Plan(format!("Web Push startup: {error}")))?;
    }
    transaction.commit().await?;
    result.verdict = verdict;
    Ok(())
}

fn check_action_failures(result: &ResultSummary) -> Result<(), DbAdminError> {
    if result.has_fatal() {
        return Err(DbAdminError::Message(
            "A required DbAdmin contribution failed; synchronization was rolled back",
        ));
    }
    Ok(())
}

fn verdict(result: &ResultSummary, remaining: &StagedColumns) -> &'static str {
    if !result.issues.is_empty() {
        "degraded"
    } else if remaining.is_empty() {
        "converged"
    } else {
        "staged"
    }
}

async fn preview(
    connection: &mut PgConnection,
    catalogue: &Catalogue,
    schedule: &Schedule<'_>,
    mut owned: BTreeSet<&'static str>,
    result: &mut ResultSummary,
    diagnostics: DiagnosticPolicy<'_>,
) -> Result<(), DbAdminError> {
    if !result.issues.is_empty() {
        result.verdict = "degraded";
        return Ok(());
    }

    let mut simulated = connection.begin().await?;
    ddl::search_path(&mut simulated, "public").await?;
    for key in schedule.before_expand_keys() {
        if let Some(projection) = catalogue.schema_projections.get(key)
            && projection.apply(&mut simulated).await?
        {
            result.schema_projections.push(key);
        }
    }
    let live = public_schema(&mut simulated).await?;
    let staged = staged_columns(&catalogue.models, &live);
    result.required_columns = required_columns(&staged);
    let target = model_target(&mut simulated, catalogue, &staged).await?;
    let delta = TransitionSet::new(&live, &target, &staged);
    let projected = Schedule::prepare(&mut simulated, &catalogue.actions, &delta, result, diagnostics, false).await?;
    let contractions = projected.contractions();
    owned.extend(contractions.retired_tables());
    let live = reconcile_serial_sequence_names(&mut simulated, live, &target, contractions, result).await?;
    let plan = ddl::Plan::module(
        &mut simulated,
        live,
        &target,
        &owned,
        &catalogue.enums,
        Some(contractions),
    )
    .await?;
    simulated.rollback().await?;
    finish_preview(plan, &staged, result)
}

fn finish_preview(
    plan: ddl::Plan,
    staged: &StagedColumns,
    result: &mut ResultSummary,
) -> Result<(), DbAdminError> {
    result.schema_changed |= !result.schema_projections.is_empty() || !plan.is_empty();
    if !plan.blockers.is_empty() {
        return Err(DbAdminError::Plan(plan.blockers.join("\n")));
    }
    result.verdict = verdict(result, staged);
    Ok(())
}

fn staged_columns(models: &[&Model], live: &ddl::Schema) -> StagedColumns {
    let mut staged = StagedColumns::new();
    for model in models {
        let Some(table) = live.tables.get(model.table) else {
            continue;
        };
        for column in model
            .columns
            .iter()
            .filter(|column| column.accepts_backfill())
        {
            // A server DEFAULT fills rows when adding a column. It does not
            // replace NULL values already stored in an existing column.
            if table
                .columns
                .iter()
                .find(|existing| existing.name == column.name)
                .map_or_else(|| column.needs_backfill_on_add(), |existing| existing.nullable)
            {
                staged.insert((model.table.to_owned(), column.name.to_owned()));
            }
        }
    }
    staged
}

fn required_columns(columns: &StagedColumns) -> Vec<String> {
    columns
        .iter()
        .map(|(table, column)| format!("{table}.{column}"))
        .collect()
}

async fn public_schema(connection: &mut PgConnection) -> Result<ddl::Schema, DbAdminError> {
    Ok(ddl::inspect(connection, &["public".into()])
        .await?
        .schemas
        .remove("public")
        .unwrap_or_default())
}

async fn reconcile_serial_sequence_names(
    connection: &mut PgConnection,
    live: ddl::Schema,
    target: &ddl::Schema,
    contractions: &Contractions,
    result: &mut ResultSummary,
) -> Result<ddl::Schema, DbAdminError> {
    let renames = ddl::Plan::serial_sequence_renames(connection, &live, target, contractions).await?;
    if renames.is_empty() {
        return Ok(live);
    }
    // Both callers are rollback-only previews with event triggers protected.
    renames.apply(connection).await?;
    result.schema_changed = true;
    public_schema(connection).await
}

async fn plan_expansion(
    connection: &mut PgConnection,
    mut live: ddl::Schema,
    target: &ddl::Schema,
    owned: &BTreeSet<&str>,
    enums: &[&Enum],
    contractions: &Contractions,
) -> Result<(ddl::Schema, ddl::Plan), DbAdminError> {
    let renames = ddl::Plan::serial_sequence_renames(connection, &live, target, contractions).await?;
    let mut rehearsal = None;
    let planning_connection = if renames.is_empty() {
        &mut *connection
    } else {
        // Re-deparse every dependency before copying any retiring definitions.
        // Execute the real rename only after the combined plan checks blockers.
        let simulated = rehearsal.insert(connection.begin().await?);
        driver::postgresql::triggers::protect_simulated_ddl(simulated).await?;
        renames.apply(simulated).await?;
        live = public_schema(simulated).await?;
        &mut **simulated
    };
    let expansion = contractions.expansion(&live, target)?;
    let mut plan = ddl::Plan::module(planning_connection, live, &expansion, owned, enums, None).await?;
    if let Some(simulated) = rehearsal {
        simulated.rollback().await?;
        plan.include_serial_sequence_renames(renames);
    }
    Ok((expansion, plan))
}

async fn module_plan(
    connection: &mut PgConnection,
    target: &ddl::Schema,
    owned: &BTreeSet<&str>,
    enums: &[&Enum],
    contractions: Option<&Contractions>,
) -> Result<ddl::Plan, DbAdminError> {
    let current = public_schema(connection).await?;
    ddl::Plan::module(connection, current, target, owned, enums, contractions).await
}

async fn compile_models(
    schema: &str,
    connection: &mut PgConnection,
    models: &[&Model],
    enums: &[&Enum],
    objects: &[ModuleObject],
    row_security: &BTreeMap<&str, RowSecurity>,
    staged: &StagedColumns,
) -> Result<ddl::Schema, DbAdminError> {
    let mut transaction = connection.begin().await?;
    driver::postgresql::triggers::protect_simulated_ddl(&mut transaction).await?;
    ddl::use_standard_array_literals(&mut transaction).await?;
    sqlx::query("SET LOCAL default_tablespace = ''")
        .execute(&mut *transaction)
        .await?;
    #[cfg(test)]
    if schema != "public" {
        sqlx::query(&format!("CREATE SCHEMA {}", ddl::ident(schema)))
            .execute(&mut *transaction)
            .await?;
    }
    ddl::search_path(&mut transaction, schema).await?;
    let has_pre_table_objects = objects.iter().any(|object| object.definition.before_tables());
    if has_pre_table_objects {
        if !enums.is_empty() {
            sqlx::raw_sql(&model::render(&[], enums, staged))
                .execute(&mut *transaction)
                .await?;
        }
        ddl::model_objects::compile(
            &mut transaction,
            schema,
            objects.iter().filter(|object| object.definition.before_tables()),
        )
        .await?;
        ddl::search_path(&mut transaction, schema).await?;
    }
    let table_enums = if has_pre_table_objects { &[][..] } else { enums };
    sqlx::raw_sql(&model::render(models, table_enums, staged))
        .execute(&mut *transaction)
        .await?;
    let mut column_options = BTreeMap::new();
    for model in models {
        for column in model.columns {
            let options = column.declared_options().ok_or_else(|| {
                DbAdminError::Plan(format!(
                    "Invalid column options for {}.{}", model.table, column.name,
                ))
            })?;
            if options.is_empty() {
                continue;
            }
            let prefix = format!(
                "ALTER TABLE ONLY {} ALTER COLUMN {}",
                ddl::ident(model.table), ddl::ident(column.name),
            );
            for clause in options.alterations(None, false, false) {
                sqlx::query(&format!("{prefix} {clause}"))
                    .execute(&mut *transaction)
                    .await
                    .map_err(|error| DbAdminError::Plan(format!(
                        "Could not compile column options for {}.{}: {}",
                        model.table, column.name, DbAdminError::from(error),
                    )))?;
            }
            column_options.insert((model.table, column.name), options);
        }
    }
    for object in objects {
        let Some(statement) = object.definition.sequence_ownership_statement() else {
            continue;
        };
        sqlx::query(&statement)
            .execute(&mut *transaction)
            .await
            .map_err(|error| {
                DbAdminError::Plan(format!(
                    "Could not compile ownership of PostgreSQL sequence {} for module {}: {}",
                    object.definition.identity(),
                    object.module,
                    DbAdminError::from(error),
                ))
            })?;
    }
    ddl::model_objects::compile(
        &mut transaction,
        schema,
        objects.iter().filter(|object| !object.definition.before_tables()),
    )
    .await?;
    let defaults = model::deferred_defaults(models).collect::<Vec<_>>();
    if !defaults.is_empty() {
        ddl::search_path(&mut transaction, schema).await?;
        for default in &defaults {
            sqlx::query(&default.statement())
                .execute(&mut *transaction)
                .await
                .map_err(|error| {
                    DbAdminError::Plan(format!(
                        "Could not compile the default for {}.{}: {}",
                        default.table,
                        default.column,
                        DbAdminError::from(error)
                    ))
                })?;
        }
    }
    ddl::model_objects::deparse_path(&mut transaction, schema).await?;
    let mut target = ddl::inspect_schema(&mut transaction, schema).await?;
    target.objects.retain(|_, object| object.kind != ddl::Kind::Extension);
    target.clear_database_access();
    target.omit_unconfigured_storage();
    ddl::model_objects::canonicalize(&mut target, schema, objects)?;
    for (name, table) in &mut target.tables {
        let mode = row_security.get(name.as_str());
        table.row_security = ddl::RowSecurity {
            enabled: matches!(mode, Some(RowSecurity::Enabled | RowSecurity::Forced)),
            forced: matches!(mode, Some(RowSecurity::Forced)),
            preserve: mode.is_none(),
        };
    }
    for ((table, name), options) in column_options {
        let column = target.tables.get_mut(table)
            .and_then(|table| table.columns.iter_mut().find(|column| column.name == name))
            .ok_or_else(|| DbAdminError::Plan(format!(
                "PostgreSQL did not compile the column options for {table}.{name}",
            )))?;
        // Preserve explicit resets even though PostgreSQL records no override.
        column.options = options;
    }
    for default in defaults {
        let column = target
            .tables
            .get_mut(default.table)
            .and_then(|table| {
                table.columns.iter_mut().find(|column| column.name == default.column)
            })
            .filter(|column| {
                column.default.as_ref().is_some_and(|sql| schema == "public" || !sql.contains(schema))
            })
            .ok_or_else(|| {
                DbAdminError::Plan(format!(
                    "PostgreSQL did not compile the default for {}.{}",
                    default.table, default.column
                ))
            })?;
        column.default_after_objects = true;
    }
    transaction.rollback().await?;
    Ok(target)
}

/// PostgreSQL checks database CREATE even for CREATE SCHEMA IF NOT EXISTS.
/// Reuse provisioned namespaces on upgrades with restricted database privileges.
pub(crate) async fn ensure_schema(
    connection: &mut PgConnection,
    name: &'static str,
) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_catalog.pg_namespace WHERE nspname = $1)",
    )
    .bind(name)
    .fetch_one(&mut *connection)
    .await?;
    if !exists {
        sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS {}", ddl::ident(name)))
            .execute(connection)
            .await?;
    }
    Ok(())
}

async fn prepare_extensions(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    let installed: Vec<String> = sqlx::query_scalar(
        "SELECT extname::text FROM pg_catalog.pg_extension WHERE extname::text = ANY($1)",
    )
    .bind(REQUIRED_EXTENSIONS)
    .fetch_all(&mut *connection)
    .await?;
    for &extension in REQUIRED_EXTENSIONS {
        if installed.iter().any(|name| name.as_str() == extension) {
            continue;
        }
        sqlx::query(&format!(
            "CREATE EXTENSION IF NOT EXISTS {} WITH SCHEMA public",
            ddl::ident(extension)
        ))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

pub async fn latest_summary(pool: &PgPool) -> Result<Option<String>, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('run_id', id, 'mode', mode, 'verdict', verdict, 'started_at', started_at, 'finished_at', finished_at, 'summary', summary)::text FROM dbadmin_runs ORDER BY started_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?)
}

fn fingerprint(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
