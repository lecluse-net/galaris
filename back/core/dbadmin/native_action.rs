//! Execute a domain-owned Rust action and its durable receipt in one transaction.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{BufRead, Write};
use std::pin::Pin;

use galaris_database::{Acquire, Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::APPLICATION_NAME;
use crate::action_journal::{Action, ActionJournalRequest, MISSING_PREREQUISITE, Status, write};

#[derive(Clone, Copy, Serialize)]
pub struct ActionSpec {
    pub key: &'static str,
    pub phase: &'static str,
    pub checksum: &'static str,
    pub required: bool,
    pub compatible_checksums: &'static [&'static str],
    pub requires_schema: &'static [&'static str],
    pub when_any: &'static [Trigger],
}

impl ActionSpec {
    pub(crate) fn journal(&self) -> Action {
        Action {
            key: self.key.into(),
            phase: self.phase.into(),
            checksum: self.checksum.into(),
            required: self.required,
            compatible_checksums: self.compatible_checksums.iter().map(|value| (*value).into()).collect(),
        }
    }

    pub(crate) fn triggered(&self, delta: &Delta) -> bool {
        self.when_any.iter().any(|trigger| delta.matches(*trigger))
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case", tag = "change", content = "name")]
pub enum Trigger {
    Always,
    TableAdded(&'static str),
    AllTablesAdded(&'static [&'static str]),
    TableNotAdded(&'static str),
    TableRemoved(&'static str),
    ColumnAdded(&'static str),
    ColumnRemoved(&'static str),
    ColumnRemovedName(&'static str),
    ColumnRemovedPrefix(&'static str),
    ColumnRequired(&'static str),
    DefinitionTarget(&'static str, &'static str),
    DefinitionKindTarget(&'static str, &'static str),
}

#[derive(Deserialize)]
pub(crate) struct DefinitionDelta {
    table_name: String,
    object_name: String,
    kind: String,
    target_definition: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Delta {
    pub(crate) added_tables: BTreeSet<String>,
    pub(crate) removed_tables: BTreeSet<String>,
    pub(crate) added_columns: BTreeSet<String>,
    pub(crate) removed_columns: BTreeSet<String>,
    pub(crate) required_columns: BTreeSet<String>,
    pub(crate) definitions: Vec<DefinitionDelta>,
}

impl Delta {
    fn matches(&self, trigger: Trigger) -> bool {
        match trigger {
            Trigger::Always => true,
            Trigger::TableAdded(name) => self.added_tables.contains(name),
            Trigger::AllTablesAdded(names) => !names.is_empty()
                && names.iter().all(|name| self.added_tables.contains(*name)),
            Trigger::TableNotAdded(name) => !self.added_tables.contains(name),
            Trigger::TableRemoved(name) => self.removed_tables.contains(name),
            Trigger::ColumnAdded(name) => self.added_columns.contains(name),
            Trigger::ColumnRemoved(name) => self.removed_columns.contains(name),
            Trigger::ColumnRemovedName(name) => self.removed_columns.iter().any(|key| {
                key.rsplit_once('.').map_or(key.as_str(), |(_, column)| column) == name
            }),
            Trigger::ColumnRemovedPrefix(prefix) => {
                self.removed_columns.range(prefix.to_owned()..).next()
                    .is_some_and(|name| name.starts_with(prefix))
            }
            Trigger::ColumnRequired(name) => self.required_columns.contains(name),
            Trigger::DefinitionTarget(table, name) => self.definitions.iter().any(|change| {
                change.target_definition.is_some() && change.table_name == table && change.object_name == name
            }),
            Trigger::DefinitionKindTarget(table, kind) => self.definitions.iter().any(|change| {
                change.target_definition.is_some() && change.table_name == table && change.kind == kind
            }),
        }
    }
}

#[cfg(test)]
mod trigger_tests {
    use super::{Delta, Trigger};

    #[test]
    fn historical_triggers_distinguish_added_tables_and_removed_sources() {
        let delta = Delta {
            added_tables: ["privileges".into()].into(),
            removed_tables: ["tools".into()].into(),
            removed_columns: ["test.dotted.table.tool_id".into(), "test.tool_code_suffix".into()].into(),
            ..Delta::default()
        };
        assert!(!delta.matches(Trigger::TableNotAdded("privileges")));
        assert!(Delta::default().matches(Trigger::TableNotAdded("privileges")));
        assert!(delta.matches(Trigger::TableRemoved("tools")));
        assert!(!delta.matches(Trigger::TableRemoved("services")));
        assert!(delta.matches(Trigger::ColumnRemovedName("tool_id")));
        assert!(!delta.matches(Trigger::ColumnRemovedName("tool_code")));
    }

    #[test]
    fn definition_triggers_require_a_target_not_just_a_matching_removed_object() {
        let delta: Delta = serde_json::from_value(serde_json::json!({"definitions": [
            {"table_name":"memory_urls","kind":"index","object_name":"url_unique",
             "live_definition":"obsolete","target_definition":null},
            {"table_name":"memory_usages","kind":"foreign_key","object_name":"task_ref",
             "live_definition":"old","target_definition":"canonical"},
        ]})).unwrap();
        assert!(delta.matches(Trigger::DefinitionKindTarget("memory_usages", "foreign_key")));
        assert!(delta.matches(Trigger::DefinitionTarget("memory_usages", "task_ref")));
        assert!(!delta.matches(Trigger::DefinitionTarget("memory_urls", "url_unique")));
        assert!(!delta.matches(Trigger::DefinitionKindTarget("memory_usages", "index")));
        assert!(!delta.matches(Trigger::DefinitionKindTarget("memory_urls", "foreign_key")));
    }
}

pub trait NativeAction {
    fn spec(&self) -> ActionSpec;

    /// Opt in only when the postcondition and writes do not need any source
    /// removed by contraction. A current schema alone proves no such sources.
    fn can_resume_on_current_schema(&self) -> bool {
        false
    }

    fn satisfied<'db>(
        &'db self,
        tx: &'db mut Transaction<'_, Postgres>,
        database: &'db Settings,
    ) -> impl Future<Output = Result<bool, String>> + 'db;

    /// An alternative postcondition only when bootstrap proved a fresh schema
    /// installation and admitted this exact action before the first DDL.
    fn fresh_satisfied<'db>(
        &'db self,
        _tx: &'db mut Transaction<'_, Postgres>,
        _database: &'db Settings,
    ) -> impl Future<Output = Result<bool, String>> + 'db {
        async { Ok(false) }
    }

    fn apply<'db>(
        &'db self,
        tx: &'db mut Transaction<'_, Postgres>,
        database: &'db Settings,
        previously_completed: bool,
    ) -> impl Future<Output = Result<(), String>> + 'db;
}

/// Do not persist the server's data values (for example a failing row or SQL
/// text). Retain the operation, error class and constraint for diagnosis.
pub fn sql_diagnostic(database: &Settings, stage: &str, error: &Error) -> String {
    if let Some(pg) = error.as_database_error() {
        let constraint = pg.constraint()
            .map(|name| format!(" (constraint {})", database.scrub_secrets(name)))
            .unwrap_or_default();
        return format!("{stage}: SQLSTATE {}{constraint}", pg.code().as_deref().unwrap_or("unknown"));
    }
    format!("{stage}: {}", database.diagnostic(error))
}

#[derive(Serialize)]
pub struct Receipt {
    pub(crate) status: &'static str,
    pub(crate) message: Option<String>,
}

// The binary can compose actions owned by several crates without a dependency
// from core.dbadmin to any domain. Erase only the execution future, not the
// declarations or their predicates.
type Execution<'a> = Pin<Box<dyn Future<Output = Result<Receipt, String>> + 'a>>;

#[derive(Clone, Copy)]
enum Admission {
    Historical { triggered: bool },
    VerifiedFresh,
    CurrentSchema { triggered: bool },
}

trait Handler {
    fn execute<'a>(&'a self, database: &'a Settings, admission: Admission) -> Execution<'a>;
    fn execute_in<'a, 'tx>(
        &'a self, database: &'a Settings, transaction: &'a mut Transaction<'tx, Postgres>, admission: Admission,
    ) -> Execution<'a> where 'tx: 'a;
}

impl<A: NativeAction> Handler for A {
    fn execute<'a>(&'a self, database: &'a Settings, admission: Admission) -> Execution<'a> {
        Box::pin(execute(database, self, admission))
    }

    fn execute_in<'a, 'tx>(
        &'a self, database: &'a Settings, transaction: &'a mut Transaction<'tx, Postgres>, admission: Admission,
    ) -> Execution<'a> where 'tx: 'a {
        Box::pin(execute_in(database, transaction, self, admission))
    }
}

struct Entry {
    group: &'static str,
    spec: ActionSpec,
    current_schema_resume: bool,
    handler: Box<dyn Handler>,
}

#[derive(Default)]
pub struct Catalogue {
    entries: BTreeMap<&'static str, Entry>,
}

impl Catalogue {
    pub fn register(&mut self, group: &'static str, action: impl NativeAction + 'static) -> Result<(), String> {
        let spec = action.spec();
        if !matches!(spec.phase, "before_expand" | "after_expand" | "after_dataset" | "after_contract") {
            return Err(format!("invalid phase for native DbAdmin action {:?}", spec.key));
        }
        if self.entries.contains_key(spec.key) {
            return Err(format!("duplicate native DbAdmin action {:?}", spec.key));
        }
        let current_schema_resume = action.can_resume_on_current_schema();
        if current_schema_resume && spec.phase != "after_expand" {
            return Err(format!("invalid phase for current-schema DbAdmin action recovery {:?}", spec.key));
        }
        self.entries.insert(spec.key, Entry { group, spec, current_schema_resume, handler: Box::new(action) });
        Ok(())
    }

    pub(crate) fn spec(&self, key: &str) -> Result<&ActionSpec, String> {
        self.entries.get(key).map(|entry| &entry.spec)
            .ok_or_else(|| format!("unknown native DbAdmin action {key:?}"))
    }

    pub(crate) fn compiled_candidates(&self) -> Vec<crate::action_journal::Candidate> {
        self.entries.keys().map(|key| crate::action_journal::Candidate::Rust {
            key: (*key).into(),
        }).collect()
    }

    pub(crate) fn can_resume_on_current_schema(&self, key: &str) -> bool {
        self.entries.get(key).is_some_and(|entry| entry.current_schema_resume)
    }

    pub(crate) async fn resume_on_current_schema(&self, database: &Settings, key: &str) -> Result<Receipt, String> {
        let entry = self.entries.get(key).filter(|entry| entry.current_schema_resume)
            .ok_or_else(|| format!("action {key:?} has no compiled recovery on the current schema"))?;
        // A recovery command is only for an open receipt, never a new trigger.
        entry.handler.execute(database, Admission::Historical { triggered: false }).await
    }

    pub(crate) async fn execute_on_current_schema(
        &self, database: &Settings, key: &str, phase: &str, triggered: bool,
    ) -> Result<Receipt, String> {
        let entry = self.entry_in_phase(key, phase)?;
        entry.handler.execute(database, Admission::CurrentSchema { triggered }).await
    }

    pub(crate) fn declarations(&self) -> Vec<Value> {
        self.entries.values().map(|entry| json!({
            "group": entry.group,
            "action": entry.spec,
        })).collect()
    }

    pub fn describe(&self, output: &mut impl Write) -> Result<(), String> {
        send(output, json!(self.declarations())).map_err(str::to_owned)
    }

    pub(crate) async fn execute(
        &self, database: &Settings, key: &str, phase: &str, delta: &Delta,
    ) -> Result<Receipt, String> {
        let entry = self.entry_in_phase(key, phase)?;
        entry.handler.execute(database, Admission::Historical { triggered: entry.spec.triggered(delta) }).await
    }

    /// Execute only an open obligation. The caller must first verify that the
    /// action's receipt belongs to the sealed phase and still matches it.
    pub(crate) async fn resume_sealed_action(
        &self, database: &Settings, key: &str, phase: &str,
    ) -> Result<Receipt, String> {
        self.entry_in_phase(key, phase)?.handler.execute(database, Admission::Historical { triggered: false }).await
    }

    pub(crate) async fn execute_sealed_before_expand(
        &self, database: &Settings, key: &str, transaction: &mut Transaction<'_, Postgres>,
    ) -> Result<Receipt, String> {
        let entry = self.entry_in_phase(key, "before_expand")?;
        entry.handler.execute_in(database, transaction, Admission::Historical { triggered: false }).await
    }

    /// Only bootstrap can mint this proof. A fresh call still needs an open,
    /// compatible receipt and does not synthesize a replacement trigger.
    pub(crate) async fn execute_admitted_fresh(
        &self, database: &Settings, key: &str, phase: &str, _proof: crate::bootstrap::VerifiedFreshAction,
    ) -> Result<Receipt, String> {
        self.entry_in_phase(key, phase)?.handler.execute(database, Admission::VerifiedFresh).await
    }

    fn entry_in_phase(&self, key: &str, phase: &str) -> Result<&Entry, String> {
        let entry = self.entries.get(key)
            .ok_or_else(|| format!("unknown native DbAdmin action {key:?}"))?;
        if phase != entry.spec.phase {
            return Err(format!("native DbAdmin action {key:?} cannot run in phase {phase:?}"));
        }
        Ok(entry)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    key: String,
    phase: String,
    delta: Delta,
}

pub fn run_command(
    catalogue: &Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid native DbAdmin action request")?;
    let receipt = runtime()?.block_on(catalogue.execute(&request.database, &request.key, &request.phase, &request.delta))?;
    send(output, serde_json::to_value(receipt).map_err(|_| "encode native DbAdmin action receipt")?)
        .map_err(str::to_owned)
}

pub fn run_journal(
    catalogue: &Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let request: ActionJournalRequest = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid DbAdmin action journal request")?;
    send(output, runtime()?.block_on(request.run(catalogue))?).map_err(str::to_owned)
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start native DbAdmin action runtime: {error}"))
}

async fn execute(
    database: &Settings, action: &impl NativeAction, admission: Admission,
) -> Result<Receipt, String> {
    let mut connection = database.connect_for_write(APPLICATION_NAME).await
        .map_err(|error| format!("open native DbAdmin action connection: {error}"))?;
    let mut transaction = Connection::begin(&mut connection).await
        .map_err(|error| sql_diagnostic(database, "begin native DbAdmin action", &error))?;
    let result = execute_in(database, &mut transaction, action, admission).await;
    match result {
        Ok(receipt) => {
            transaction.commit().await.map_err(|error| sql_diagnostic(database, "commit native DbAdmin action and receipt", &error))?;
            Ok(receipt)
        }
        Err(cause) => match transaction.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "rollback native DbAdmin action", &error))),
        },
    }
}

async fn execute_in(
    database: &Settings,
    tx: &mut Transaction<'_, Postgres>,
    action: &impl NativeAction,
    admission: Admission,
) -> Result<Receipt, String> {
    let spec = action.spec();
    let declaration = spec.journal();
    query("SET LOCAL search_path TO pg_catalog, public, pg_temp")
        .execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "configure native DbAdmin action session", &error))?;
    let prior = query(
        "SELECT phase, status, checksum, finished_at IS NOT NULL AS completed
         FROM public.dbadmin_actions WHERE key = $1 FOR UPDATE",
    ).bind(spec.key).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read prior native DbAdmin action receipt", &error))?;
    let mut previously_completed = false;
    let mut unfinished = false;
    let mut same_terminal = false;
    if let Some(row) = &prior {
        let (status, checksum, completed): (String, String, bool) =
            row.try_get("status").and_then(|status| Ok((status, row.try_get("checksum")?, row.try_get("completed")?)))
                .map_err(|error| sql_diagnostic(database, "decode prior native DbAdmin action receipt", &error))?;
        previously_completed = completed;
        unfinished = matches!(status.as_str(), "running" | "deferred" | "failed");
        if matches!(admission, Admission::CurrentSchema { .. })
            && matches!(status.as_str(), "applied" | "already_satisfied") && checksum == spec.checksum
        {
            let phase: &str = row.try_get("phase")
                .map_err(|error| sql_diagnostic(database, "decode prior native DbAdmin action phase", &error))?;
            same_terminal = phase == spec.phase;
        }
        if unfinished && !declaration.accepts(&checksum) {
            return Err(format!("DbAdmin action {:?} changed checksum while unfinished", spec.key));
        }
    }
    if !matches!(admission, Admission::Historical { triggered: true } | Admission::CurrentSchema { triggered: true })
        && !unfinished
    {
        return Ok(Receipt { status: "skipped", message: None });
    }

    // Both checks and business writes may raise SQL errors. Savepoints let
    // the outer transaction record the failure after rolling back those effects.
    let mut evaluation = tx.begin().await
        .map_err(|error| sql_diagnostic(database, "begin native DbAdmin action postcondition check", &error))?;
    let checked = async {
        if !spec.requires_schema.is_empty() {
            let missing: Option<String> = query_scalar(MISSING_PREREQUISITE)
                .bind(spec.requires_schema).fetch_optional(&mut *evaluation).await
                .map_err(|error| sql_diagnostic(database, "check native DbAdmin action schema prerequisites", &error))?;
            if let Some(missing) = missing {
                return Err(format!("Action {} in phase {} requires missing public.{missing}; check its phase and schema prerequisites",
                                   spec.key, spec.phase));
            }
        }
        postcondition(&mut evaluation, database, action, admission).await
    }.await;
    let (status, message) = match finish_savepoint(evaluation, database, checked).await? {
        Ok(true) if (same_terminal || prior.is_none()) && matches!(admission, Admission::CurrentSchema { .. }) => {
            // Observation on the canonical schema is not a new migration.
            // Preserve a matching terminal receipt or the absence of one.
            // Open or stale receipts still require a matching terminal write.
            return Ok(Receipt { status: "already_satisfied", message: None });
        }
        Ok(true) => (Status::AlreadySatisfied, None),
        Ok(false) => {
            write(tx, database, &declaration, Status::Running, None, false).await?;
            let mut effects = tx.begin().await
                .map_err(|error| sql_diagnostic(database, "begin native DbAdmin action effects", &error))?;
            let result = async {
                action.apply(&mut effects, database, previously_completed).await?;
                postcondition(&mut effects, database, action, admission).await
            }.await;
            match finish_savepoint(effects, database, result).await? {
                Ok(true) => (Status::Applied, None),
                Ok(false) => (Status::Deferred, Some("postcondition not satisfied".to_owned())),
                Err(error) => (Status::Failed, Some(error)),
            }
        }
        Err(error) => (Status::Failed, Some(error)),
    };
    let message = message.map(|error| database.scrub_secrets(&error).chars().take(4000).collect::<String>());
    if let Err(receipt_error) = write(tx, database, &declaration, status, message.as_deref(), false).await {
        // A receipt failure must also roll back successful effects. When the
        // handler failed as well, do not lose its original diagnostic.
        return Err(match message {
            Some(cause) => format!("{cause}\npersist native DbAdmin action receipt: {receipt_error}"),
            None => receipt_error,
        });
    }
    Ok(Receipt { status: status.as_str(), message })
}

async fn postcondition(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, action: &impl NativeAction,
    admission: Admission,
) -> Result<bool, String> {
    if action.satisfied(tx, database).await? {
        return Ok(true);
    }
    match admission {
        Admission::VerifiedFresh => action.fresh_satisfied(tx, database).await,
        Admission::Historical { .. } | Admission::CurrentSchema { .. } => Ok(false),
    }
}

async fn finish_savepoint<T>(
    scope: Transaction<'_, Postgres>, database: &Settings, result: Result<T, String>,
) -> Result<Result<T, String>, String> {
    match result {
        Ok(value) => {
            scope.commit().await
                .map_err(|error| sql_diagnostic(database, "release native DbAdmin action savepoint", &error))?;
            Ok(Ok(value))
        }
        Err(cause) => {
            scope.rollback().await.map_err(|error| {
                format!("{cause}\n{}", sql_diagnostic(database, "rollback native DbAdmin action savepoint", &error))
            })?;
            Ok(Err(cause))
        }
    }
}
