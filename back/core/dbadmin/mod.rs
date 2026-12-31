pub mod backup;
mod contraction;
pub mod dataset;
mod dataset_schedule;
pub mod ddl;
mod diagnostics;
mod directory;
pub mod driver;
pub mod maintenance;
pub mod model;
pub mod module_actions;
mod reference;
pub use reference::Reference;
use reference::model_target;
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

use model::{Enum, Model, ModuleObject, RowSecurity, StagedColumns};
pub use model::Model as Table;
use contraction::Contractions;
pub use dataset_schedule::ModuleDataset;
use dataset_schedule::DatasetSchedule;
use diagnostics::DiagnosticPolicy;
use module_actions::{
    ActionReport, ModuleAction, ModuleReconciler, Phase, Schedule, TransitionSet,
};
use schema_projection::SchemaProjection;

const LOCK_KEY: i64 = 6_749_151_842_021_806_167;

/// Serialize a catalogue reader with synchronization.
/// Take this transaction lock before acquiring domain locks.
pub async fn lock_catalogue(
    db: &mut PgConnection,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(db)
        .await?;
    Ok(())
}

/// A group of PostgreSQL declarations. No application registry is required.
pub struct Definition<C: 'static = ()> {
    pub name: &'static str,
    pub tables: &'static [&'static Table],
    pub enums: &'static [&'static Enum],
    pub objects: &'static [&'static model::Object],
    pub row_security: &'static [model::TableRowSecurity],
    pub dataset: Option<Dataset<C>>,
    pub datasets: &'static [ModuleDataset<C>],
    pub actions: &'static [&'static ModuleAction],
    pub schema_projections: &'static [(&'static str, SchemaProjection)],
    pub reconcilers: &'static [&'static ModuleReconciler],
}

impl<C> Definition<C> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name, tables: &[], enums: &[], objects: &[], row_security: &[],
            dataset: None, datasets: &[], actions: &[], schema_projections: &[],
            reconcilers: &[],
        }
    }
}

pub struct DatasetContext<'a, C = ()> {
    pub connection: &'a mut PgConnection,
    pub input: &'a C,
}

pub type Step<'a, T = ()> = Pin<Box<dyn Future<Output = Result<T, DbAdminError>> + Send + 'a>>;
pub type Dataset<C = ()> = for<'a> fn(DatasetContext<'a, C>) -> Step<'a>;

/// The host can observe writes inside the same transaction. An aborted
/// transaction also rolls back the observer's database effects.
#[derive(Clone, Copy, Default)]
pub struct Writes {
    pub before_commit: Option<for<'a> fn(&'a mut PgConnection) -> Step<'a>>,
    pub after_commit: Option<fn(&PgPool)>,
}

impl Writes {
    async fn stage(self, db: &mut PgConnection) -> Result<(), DbAdminError> {
        if let Some(notify) = self.before_commit {
            notify(db).await?;
        }
        Ok(())
    }

    async fn commit(self, mut tx: sqlx::Transaction<'_, sqlx::Postgres>, pool: &PgPool) -> Result<(), DbAdminError> {
        self.stage(&mut tx).await?;
        tx.commit().await?;
        if let Some(notify) = self.after_commit {
            notify(pool);
        }
        Ok(())
    }
}

/// All application-specific inputs belong to one instance, in memory.
pub struct Config<C = ()> {
    pub extensions: &'static [&'static str],
    pub reference: Option<fn() -> Result<&'static Reference, DbAdminError>>,
    pub before_changes: Option<Dataset<C>>,
    pub after_convergence: Option<Dataset<C>>,
    pub prepare: Option<for<'a> fn(&'a mut PgConnection, bool) -> Step<'a, Preparation>>,
    pub writes: Writes,
}

#[derive(Default)]
pub struct Preparation {
    pub changed: bool,
    pub warning: Option<String>,
}

impl<C> Default for Config<C> {
    fn default() -> Self {
        Self {
            extensions: &[], reference: None, before_changes: None,
            after_convergence: None, prepare: None, writes: Writes::default(),
        }
    }
}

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
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    actions: Vec<ActionReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    schema_projections: Vec<&'static str>,
    #[serde(skip)]
    fatal: bool,
}

impl ResultSummary {
    fn warn(&mut self, message: &str, diagnostics: DiagnosticPolicy<'_>) {
        let message = diagnostics.sanitize(message);
        if !self.warnings.contains(&message) {
            tracing::warn!(run_id = %self.run_id, %message, "DbAdmin warning");
            self.warnings.push(message);
        }
    }

    fn issue(&mut self, phase: &'static str, object: Option<String>, fatal: bool, message: &str, diagnostics: DiagnosticPolicy<'_>) {
        let message = diagnostics.sanitize(message);
        let object = object.map(|name| diagnostics.sanitize(&name));
        self.issues.push(match &object {
            Some(object) => format!("{object}: {message}"),
            None => message.clone(),
        });
        self.fatal |= fatal;
        tracing::error!(run_id = %self.run_id, phase, ?object, issue = %message, "DbAdmin synchronization issue");
    }

    fn has_fatal(&self) -> bool {
        self.fatal
    }
}

pub struct DbAdmin<C = ()> {
    config: Config<C>,
    models: Vec<&'static Model>,
    enums: Vec<&'static Enum>,
    objects: Vec<ModuleObject>,
    row_security: BTreeMap<&'static str, RowSecurity>,
    actions: Vec<&'static ModuleAction>,
    schema_projections: BTreeMap<&'static str, SchemaProjection>,
    datasets: DatasetSchedule<C>,
    reconcilers: Vec<&'static ModuleReconciler>,
}

impl<C: Sync + 'static> DbAdmin<C> {
    pub fn new(config: Config<C>, definitions: impl IntoIterator<Item = Definition<C>>) -> Result<Self, DbAdminError> {
        assemble(config, definitions)
    }

    pub async fn model_ddl(&self, connection: &mut PgConnection) -> Result<ddl::Ddl, DbAdminError> {
        model_ddl_from(connection, self).await
    }

    pub async fn verify_online(&self, pool: &PgPool) -> Result<(), DbAdminError> {
        verify_online(pool, self).await
    }

    /// Passing no input previews the changes and rolls the transaction back.
    pub async fn synchronize(
        &self, pool: &PgPool, input: Option<&C>, mode: &'static str,
        timeout: std::time::Duration, password: &str,
    ) -> Result<ResultSummary, DbAdminError> {
        // Keep the large convergence future off the caller's stack, including
        // when synchronization is nested inside another async operation.
        Box::pin(run_sync(pool, input, mode, timeout, password, self)).await
    }
}

fn assemble<C: 'static>(config: Config<C>, modules: impl IntoIterator<Item = Definition<C>>) -> Result<DbAdmin<C>, DbAdminError> {
    let mut names = BTreeSet::new();
    let mut models = Vec::new();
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
        for &model in module.tables {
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
                .tables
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
                && !module.tables.iter().any(|model| model.table == table)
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
        for &action in module.actions {
            if action.key.is_empty()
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
    Ok(DbAdmin {
        config,
        models,
        enums,
        objects,
        row_security,
        actions: actions.into_values().collect(),
        schema_projections,
        datasets,
        reconcilers,
    })
}

async fn model_ddl_from(
    connection: &mut PgConnection,
    catalogue: &DbAdmin<impl Sync>,
) -> Result<ddl::Ddl, DbAdminError> {
    let mut transaction = connection.begin().await?;
    driver::postgresql::triggers::protect_simulated_ddl(&mut transaction).await?;
    prepare_extensions(&mut transaction, catalogue.config.extensions).await?;
    let mut target = model_target(&mut transaction, catalogue, &StagedColumns::new()).await?;
    target.objects.extend(
        public_schema(&mut transaction)
            .await?
            .objects
            .into_iter()
            .filter(|(_, object)| {
                object.kind == ddl::Kind::Extension
                    && catalogue.config.extensions.contains(&object.name.as_str())
            }),
    );
    transaction.rollback().await?;
    Ok(ddl::Ddl::from_model_schema(target, &catalogue.enums))
}

/// A live promotion never runs migration hooks or prepares a projected schema.
/// Compare the live PostgreSQL catalogue with the candidate database model.
async fn verify_online(pool: &PgPool, catalogue: &DbAdmin<impl Sync>) -> Result<(), DbAdminError> {
    let owned = catalogue.models.iter().map(|model| model.table).collect();
    // Acquire the session lock before taking the snapshot, so a writer
    // we waited for is visible throughout the read-only verification.
    let mut db = pool.acquire().await?.detach();
    lock_session(&mut db, 0).await?;
    // A standalone caller may have no precompiled reference. Compile in a
    // rolled-back schema before opening the read-only verification snapshot.
    let compiled = if catalogue.config.reference.is_none() {
        Some(compile_models(
            &format!("dbadmin_rust_{}", Uuid::new_v4().simple()),
            &mut db, &catalogue.models, &catalogue.enums, &catalogue.objects,
            &catalogue.row_security, &StagedColumns::new(),
        ).await?)
    } else {
        None
    };
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx).await?;
    let live = public_schema(&mut tx).await?;
    let staged = staged_columns(&catalogue.models, &live);
    let target = match compiled {
        Some(schema) => reference::stage(schema, &staged)?,
        None => model_target(&mut tx, catalogue, &staged).await?,
    };
    ddl::Plan::module(&mut tx, live, &target, &owned, &catalogue.enums, None)
        .await?.check_model_convergence()?;
    tx.rollback().await?;
    Ok(())
}

fn model_source(catalogue: &DbAdmin<impl Sync>) -> String {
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

async fn lock_session(connection: &mut PgConnection, timeout_ms: u128) -> Result<(), DbAdminError> {
    // Both callers detach the connection, so these settings cannot leak.
    sqlx::query("SELECT set_config('statement_timeout', $1, false), set_config('lock_timeout', '0', false)")
        .bind(format!("{timeout_ms}ms")).execute(&mut *connection).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY).execute(connection).await?;
    Ok(())
}

async fn run_sync<C: Sync + 'static>(
    pool: &PgPool,
    input: Option<&C>,
    mode: &'static str,
    timeout: std::time::Duration,
    password: &str,
    catalogue: &DbAdmin<C>,
) -> Result<ResultSummary, DbAdminError> {
    let diagnostics = DiagnosticPolicy::new(password);
    let dry_run = input.is_none();
    // Both implementations take the same PostgreSQL session lock. Detaching makes
    // dropping the connection release this lock even when a run is cancelled.
    let mut connection = pool.acquire().await?.detach();
    lock_session(&mut connection, timeout.as_millis()).await?;
    let run_id = Uuid::new_v4();
    let mut result = ResultSummary {
        run_id: run_id.to_string(),
        mode,
        verdict: "fatal",
        schema_changed: false,
        required_columns: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        actions: Vec::new(),
        schema_projections: Vec::new(),
        fatal: false,
    };
    let outcome = converge(
        pool,
        &mut connection,
        diagnostics,
        catalogue,
        input,
        &mut result,
    )
    .await;
    if let Err(error) = outcome {
        result.verdict = "fatal";
        result.issue("orchestrator", None, true, &error.to_string(), diagnostics);
    }
    if !dry_run {
        if result.verdict == "converged" {
            tracing::info!(%run_id, "DbAdmin synchronization succeeded");
        } else {
            tracing::error!(%run_id, verdict = result.verdict, "DbAdmin synchronization incomplete");
        }
    }
    Ok(result)
}

async fn converge<C: Sync + 'static>(
    pool: &PgPool,
    connection: &mut PgConnection,
    diagnostics: DiagnosticPolicy<'_>,
    catalogue: &DbAdmin<C>,
    input: Option<&C>,
    result: &mut ResultSummary,
) -> Result<(), DbAdminError> {
    let models = &catalogue.models;
    let registry_tables = models.iter().map(|model| model.table).collect::<Vec<_>>();
    let mut transaction = connection.begin().await?;
    let connection = &mut *transaction;
    ddl::use_standard_array_literals(connection).await?;
    if let Some(input) = input {
        if let Some(check) = catalogue.config.before_changes {
            check(DatasetContext { connection, input }).await?;
        }
    } else {
        driver::postgresql::triggers::protect_simulated_ddl(connection).await?;
    }
    prepare_extensions(connection, catalogue.config.extensions).await?;
    if let Some(prepare) = catalogue.config.prepare {
        let changes = prepare(connection, input.is_some()).await?;
        result.schema_changed |= changes.changed;
        if let Some(warning) = changes.warning {
            result.warn(&warning, diagnostics);
        }
    }
    let live = public_schema(connection).await?;
    let staged = staged_columns(models, &live);
    result.required_columns = required_columns(&staged);
    let mut owned: BTreeSet<_> = registry_tables.into_iter().collect();
    let target = model_target(connection, catalogue, &staged).await?;
    let delta = TransitionSet::new(&live, &target, &staged);
    let schedule = Schedule::prepare(&catalogue.actions, &delta, result, diagnostics)?;
    if input.is_none()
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
    let Some(input) = input else {
        let live = reconcile_serial_sequence_names(connection, live, &target, contractions, result).await?;
        let plan = ddl::Plan::module(connection, live, &target, &owned, &catalogue.enums, Some(contractions)).await?;
        finish_preview(plan, &staged, result)?;
        transaction.rollback().await?;
        return Ok(());
    };
    ddl::search_path(connection, "public").await?;
    let ready = schedule
        .run(connection, Phase::BeforeExpand, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;
    if !ready {
        // A deferred preparation may commit progress, but the live objects
        // it refers to must survive until the postcondition is satisfied.
        result.schema_changed |= public_schema(connection).await? != live;
        catalogue.config.writes.commit(transaction, pool).await?;
        result.verdict = if result.actions.iter().any(|a| a.status == "deferred") {
            "staged"
        } else {
            "degraded"
        };
        return Ok(());
    }

    contractions.lock_sources(connection).await?;
    let prepared = public_schema(connection).await?;
    if schedule.has_phase(Phase::BeforeExpand) {
        result.schema_changed |= prepared != live;
    }
    let (_, plan) =
        plan_expansion(connection, prepared, &target, &owned, &catalogue.enums, contractions).await?;
    result.schema_changed |= !plan.is_empty();
    plan.apply(connection).await?;
    ddl::search_path(connection, "public").await?;
    schedule
        .run(connection, Phase::AfterExpand, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;

    let datasets = catalogue.datasets.run(connection, input, result, diagnostics).await?;
    module_actions::run_reconcilers(connection, &catalogue.reconcilers, datasets.failed, result, diagnostics).await?;
    check_action_failures(result)?;
    schedule
        .run(connection, Phase::AfterDataset, &delta, result, diagnostics)
        .await?;
    check_action_failures(result)?;

    // Tighten each column independently. PostgreSQL checks every row while
    // holding the DDL lock, including writes concurrent with the backfill.
    let mut remaining = staged.clone();
    for entry @ (table, column) in &staged {
        if !result.issues.is_empty()
            && !datasets.backfilled.contains(&(table.as_str(), column.as_str()))
        {
            continue;
        }
        let mut attempt = connection.begin().await?;
        let statement = format!(
            "ALTER TABLE ONLY {} ALTER COLUMN {} SET NOT NULL",
            ddl::qualified("public", table), ddl::ident(column),
        );
        match sqlx::query(sqlx::AssertSqlSafe(statement.as_str())).execute(&mut *attempt).await {
            Ok(_) => {
                attempt.commit().await?;
                remaining.remove(entry);
                result.schema_changed = true;
            }
            Err(error) => {
                attempt.rollback().await?;
                let failure = DbAdminError::from(error);
                result.warn(&format!(
                    "Leaving public.{table}.{column} nullable. SET NOT NULL failed: {failure}. Will retry on synchronization."
                ), diagnostics);
            }
        }
    }
    result.required_columns = required_columns(&remaining);
    if result.issues.is_empty() {
        let mut canonical = target.clone();
        for (table, name) in staged.difference(&remaining) {
            if let Some(column) = canonical.tables.get_mut(table)
                .and_then(|table| table.columns.iter_mut().find(|column| column.name == *name))
            {
                column.nullable = false;
            }
        }
        let mut retired = true;
        if !contractions.is_empty() {
            ddl::search_path(connection, "public").await?;
            schedule.verify_contractions(connection, &delta).await?;
            let blockers = contractions.retirement_blockers(connection).await?;
            if blockers.is_empty() {
                let finish = module_plan(connection, &canonical, &owned, &catalogue.enums, Some(contractions)).await?;
                result.schema_changed |= !finish.is_empty();
                finish.apply(connection).await?;
            } else {
                // Keep the entire transfer source together. A future sync can
                // retire it once the local dependency is gone.
                retired = false;
                owned.retain(|name| !contractions.table(name));
                result.warn(&format!("Retained migration sources: {}", blockers.join(", ")), diagnostics);
            }
        }
        if retired && schedule.has_phase(Phase::AfterContract) {
            ddl::search_path(connection, "public").await?;
            schedule
                .run(connection, Phase::AfterContract, &delta, result, diagnostics)
                .await?;
            check_action_failures(result)?;
        }
        // A callback can have changed managed DDL. Repair it without replaying
        // callbacks or data writes. Never loop on a trigger that undoes DDL.
        let repair = module_plan(connection, &canonical, &owned, &catalogue.enums, None).await?;
        if !repair.is_empty() {
            repair.apply(connection).await?;
            result.schema_changed = true;
            let residual = module_plan(connection, &canonical, &owned, &catalogue.enums, None).await?;
            if let Err(error) = residual.check_model_convergence() {
                result.warn(&error.to_string(), diagnostics);
            }
        }
    }
    let verdict = verdict(result);
    if verdict == "converged" && let Some(finish) = catalogue.config.after_convergence {
        finish(DatasetContext { connection, input }).await?;
    }
    // An explicit synchronization can change several reference datasets.
    // Invalidate only on commit, including for running development peers.
    catalogue.config.writes.commit(transaction, pool).await?;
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

fn verdict(result: &ResultSummary) -> &'static str {
    if result.issues.is_empty() { "converged" } else { "degraded" }
}

async fn preview(
    connection: &mut PgConnection,
    catalogue: &DbAdmin<impl Sync>,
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
    let projected = Schedule::prepare(&catalogue.actions, &delta, result, diagnostics)?;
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
    result.required_columns = required_columns(staged);
    result.verdict = verdict(result);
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
    if schema != "public" {
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {}", ddl::ident(schema))))
            .execute(&mut *transaction)
            .await?;
    }
    ddl::search_path(&mut transaction, schema).await?;
    let has_pre_table_objects = objects.iter().any(|object| object.definition.before_tables());
    if has_pre_table_objects {
        if !enums.is_empty() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(model::render(&[], enums, staged)))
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
    sqlx::raw_sql(sqlx::AssertSqlSafe(model::render(models, table_enums, staged)))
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
                sqlx::query(sqlx::AssertSqlSafe(format!("{prefix} {clause}")))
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
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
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
            sqlx::query(sqlx::AssertSqlSafe(default.statement()))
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
pub async fn ensure_schema(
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
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA IF NOT EXISTS {}", ddl::ident(name))))
            .execute(connection)
            .await?;
    }
    Ok(())
}

async fn prepare_extensions(connection: &mut PgConnection, extensions: &[&str]) -> Result<(), DbAdminError> {
    let installed: Vec<String> = sqlx::query_scalar(
        "SELECT extname::text FROM pg_catalog.pg_extension WHERE extname::text = ANY($1)",
    )
    .bind(extensions)
    .fetch_all(&mut *connection)
    .await?;
    for &extension in extensions {
        if installed.iter().any(|name| name.as_str() == extension) {
            continue;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE EXTENSION IF NOT EXISTS {} WITH SCHEMA public",
            ddl::ident(extension)
        )))
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

fn fingerprint(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
