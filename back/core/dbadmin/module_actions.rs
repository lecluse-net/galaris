use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::OnceLock,
};

use serde::Serialize;
use sqlx::{Connection, PgConnection};

pub use super::contraction::Contraction;
pub use super::ddl::definition_changes::{DefinitionChange, DefinitionKind};
use super::{DbAdminError, DiagnosticPolicy, ResultSummary, contraction::Contractions, ddl::Schema, model::StagedColumns};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    BeforeExpand,
    AfterExpand,
    AfterDataset,
    AfterContract,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::BeforeExpand => "before_expand",
            Self::AfterExpand => "after_expand",
            Self::AfterDataset => "after_dataset",
            Self::AfterContract => "after_contract",
        }
    }
}

/// One view of the model delta, taken before any handler or schema operation.
pub struct TransitionSet<'a> {
    before: &'a Schema,
    target: &'a Schema,
    required: &'a StagedColumns,
    // Transaction-local handoff between phases. Never shared across runs.
    pub(crate) context: std::sync::Mutex<axum::http::Extensions>,
    definitions: OnceLock<Vec<DefinitionChange<'a>>>,
}

impl<'a> TransitionSet<'a> {
    pub(super) fn new(before: &'a Schema, target: &'a Schema, required: &'a StagedColumns) -> Self {
        Self {
            before,
            target,
            required,
            context: Default::default(),
            definitions: OnceLock::new(),
        }
    }

    pub fn table_added(&self, table: &str) -> bool {
        !self.before.tables.contains_key(table) && self.target.tables.contains_key(table)
    }

    /// An observed difference is never authorization to drop an unmanaged table.
    pub fn table_removed(&self, table: &str) -> bool {
        self.before.tables.contains_key(table) && !self.target.tables.contains_key(table)
    }

    pub fn column_added(&self, table: &str, column: &str) -> bool {
        !has_column(self.before, table, column) && has_column(self.target, table, column)
    }

    pub fn column_removed(&self, table: &str, column: &str) -> bool {
        has_column(self.before, table, column) && !has_column(self.target, table, column)
    }

    pub fn column_removed_anywhere(&self, column: &str) -> bool {
        self.before
            .tables
            .keys()
            .any(|table| self.column_removed(table, column))
    }

    pub fn requires_backfill(&self, table: &str, column: &str) -> bool {
        self.required.contains(&(table.into(), column.into()))
    }

    pub fn enum_changed(&self, name: &str) -> bool {
        self.before.enum_labels(name) != self.target.enum_labels(name)
    }

    /// Definition changes on tables present in both snapshots. Evidence does
    /// not authorize a removal. Existing predicates need not compute it.
    pub fn definitions(&self) -> &[DefinitionChange<'a>] {
        self.definitions.get_or_init(|| {
            super::ddl::definition_changes::between(self.before, self.target)
        })
    }
}

fn has_column(schema: &Schema, table: &str, column: &str) -> bool {
    schema
        .tables
        .get(table)
        .is_some_and(|table| table.columns.iter().any(|entry| entry.name == column))
}

pub struct Requirement {
    pub table: &'static str,
    pub column: Option<&'static str>,
}

pub type Operation<'a, T> = Pin<Box<dyn Future<Output = Result<T, DbAdminError>> + Send + 'a>>;

type ActionHandler<T> = for<'a> fn(&'a mut PgConnection, &'a TransitionSet<'_>) -> Operation<'a, T>;

pub struct ModuleAction {
    pub key: &'static str,
    pub phase: Phase,
    pub required: bool,
    /// The exact model removals this required action must prove safe.
    pub contractions: &'static [Contraction],
    pub requires_schema: &'static [Requirement],
    pub predicate: fn(&TransitionSet<'_>) -> bool,
    pub apply: ActionHandler<()>,
    pub postcondition: ActionHandler<bool>,
}

pub struct ModuleReconciler {
    pub key: &'static str,
    pub depends_on: &'static [&'static str],
    pub required: bool,
    pub apply: for<'a> fn(&'a mut PgConnection) -> Operation<'a, ()>,
}

#[derive(Serialize)]
pub(super) struct ActionReport {
    pub key: &'static str,
    pub phase: Phase,
    pub status: &'static str,
}

pub(super) struct Schedule<'a> {
    selected: Vec<&'a ModuleAction>,
    contractions: Contractions,
}

impl<'a> Schedule<'a> {
    pub(super) fn prepare(
        registered: &'a [&'static ModuleAction],
        delta: &TransitionSet<'_>,
        summary: &mut ResultSummary,
        diagnostics: DiagnosticPolicy<'_>,
    ) -> Result<Self, DbAdminError> {
        Contractions::validate_declarations(
            registered
                .iter()
                .flat_map(|action| action.contractions.iter().copied()),
        )?;
        let active = |action: &ModuleAction| {
            action.contractions.iter().copied()
                .filter(|target| target.retires(delta.before, delta.target))
        };
        let mut selected: Vec<_> = registered
            .iter()
            .copied()
            .filter(|action| (action.predicate)(delta))
            .collect();
        let selected_keys = selected.iter().map(|action| action.key).collect::<BTreeSet<_>>();
        // If a retirement predicate is false, keep its sources. Never run
        // part of a transfer that shares one of those sources. Independent
        // actions and model repairs remain eligible.
        let mut retained = registered.iter().copied()
            .filter(|action| !selected_keys.contains(action.key))
            .flat_map(active)
            .collect::<BTreeSet<_>>();
        loop {
            let count = retained.len();
            selected.retain(|action| {
                if active(action).any(|target| retained.contains(&target)) {
                    retained.extend(active(action));
                    false
                } else {
                    true
                }
            });
            if retained.len() == count {
                break;
            }
        }
        for target in &retained {
            summary.warn(&format!("Retained {target:?}: transfer not scheduled"), diagnostics);
        }
        let targets = selected.iter().copied().flat_map(active).collect();
        Ok(Self {
            selected,
            contractions: Contractions::new(targets),
        })
    }

    pub(super) fn contractions(&self) -> &Contractions {
        &self.contractions
    }

    fn guards_contraction(&self, action: &ModuleAction) -> bool {
        action.contractions.iter().any(|target| self.contractions.contains(target))
    }

    pub(super) async fn verify_contractions(
        &self,
        connection: &mut PgConnection,
        delta: &TransitionSet<'_>,
    ) -> Result<(), DbAdminError> {
        for action in self.selected.iter().filter(|action| self.guards_contraction(action)) {
            if !(action.postcondition)(connection, delta).await? {
                return Err(DbAdminError::Plan(format!(
                    "Postcondition for required contraction action {} is unsatisfied",
                    action.key,
                )));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    pub(super) fn has_phase(&self, phase: Phase) -> bool {
        self.selected.iter().any(|action| action.phase == phase)
    }

    pub(super) fn before_expand_keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.selected.iter()
            .filter(|action| action.phase == Phase::BeforeExpand)
            .map(|action| action.key)
    }

    pub(super) async fn run(
        &self,
        connection: &mut PgConnection,
        phase: Phase,
        delta: &TransitionSet<'_>,
        summary: &mut ResultSummary,
        diagnostics: DiagnosticPolicy<'_>,
    ) -> Result<bool, DbAdminError> {
        let mut all_satisfied = true;
        for action in self.selected.iter().filter(|action| action.phase == phase) {
            let mut isolated = connection.begin().await?;
            let mut attempted = false;
            let outcome: Result<bool, DbAdminError> = async {
                for requirement in action.requires_schema {
                    let present: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM information_schema.columns WHERE
                         table_schema='public' AND table_name=$1 AND ($2::text IS NULL OR column_name=$2))",
                    ).bind(requirement.table).bind(requirement.column).fetch_one(&mut *isolated).await?;
                    if !present {
                        let prerequisite = requirement.column.map_or_else(|| requirement.table.into(), |name| format!("{}.{name}", requirement.table));
                        return Err(DbAdminError::Plan(format!("Action {} requires missing public.{prerequisite}", action.key)));
                    }
                }
                if (action.postcondition)(&mut isolated, delta).await? {
                    return Ok(true);
                }
                attempted = true;
                (action.apply)(&mut isolated, delta).await?;
                (action.postcondition)(&mut isolated, delta).await
            }.await;
            let status = match outcome {
                Ok(false) if self.guards_contraction(action) => {
                    isolated.rollback().await?;
                    all_satisfied = false;
                    let message = "Postcondition for a required contraction remains unsatisfied".to_owned();
                    summary.issue(phase.name(), Some(action.key.into()), true, &message, diagnostics);
                    "failed"
                }
                Ok(satisfied) => {
                    isolated.commit().await?;
                    if satisfied {
                        if attempted { "applied" } else { "already_satisfied" }
                    } else {
                        all_satisfied = false;
                        let message = "Postcondition remains unsatisfied".to_owned();
                        summary.issue(
                            phase.name(),
                            Some(action.key.into()),
                            false,
                            &message,
                            diagnostics,
                        );
                        "deferred"
                    }
                }
                Err(error) => {
                    isolated.rollback().await.map_err(|rollback| {
                        DbAdminError::Plan(format!(
                            "{error}\nCould not roll back action {}: {}",
                            action.key,
                            DbAdminError::from(rollback)
                        ))
                    })?;
                    all_satisfied = false;
                    let message = diagnostics.sanitize(&error.to_string());
                    summary.issue(
                        phase.name(),
                        Some(action.key.into()),
                        action.required,
                        &message,
                        diagnostics,
                    );
                    "failed"
                }
            };
            summary.actions.push(ActionReport {
                key: action.key,
                phase,
                status,
            });
        }
        Ok(all_satisfied)
    }
}

pub(super) fn ordered_reconcilers(
    reconcilers: BTreeMap<&'static str, &'static ModuleReconciler>,
    mut resolved: BTreeSet<&'static str>,
) -> Result<Vec<&'static ModuleReconciler>, DbAdminError> {
    for (key, reconciler) in &reconcilers {
        if resolved.contains(key)
            || reconciler
                .depends_on
                .iter()
                .any(|one| !reconcilers.contains_key(one) && !resolved.contains(one))
        {
            return Err(DbAdminError::Plan(format!(
                "Invalid reconciler key or dependency: {key}"
            )));
        }
    }
    let mut remaining = reconcilers;
    let mut ordered = Vec::new();
    while !remaining.is_empty() {
        let ready = remaining
            .iter()
            .filter_map(|(key, reconciler)| {
                reconciler
                    .depends_on
                    .iter()
                    .all(|one| resolved.contains(one))
                    .then_some(*key)
            })
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return Err(DbAdminError::Message(
                "DbAdmin reconcilers have a dependency cycle",
            ));
        }
        for key in ready {
            ordered.extend(remaining.remove(key));
            resolved.insert(key);
        }
    }
    Ok(ordered)
}

pub(super) async fn run_reconcilers(
    connection: &mut PgConnection,
    reconcilers: &[&ModuleReconciler],
    mut failed: BTreeSet<&str>,
    summary: &mut ResultSummary,
    diagnostics: DiagnosticPolicy<'_>,
) -> Result<(), DbAdminError> {
    for reconciler in reconcilers {
        let outcome = if let Some(dependency) = reconciler
            .depends_on
            .iter()
            .find(|dependency| failed.contains(**dependency))
        {
            Err(DbAdminError::Plan(format!("Dependency {dependency} did not complete")))
        } else {
            let mut isolated = connection.begin().await?;
            match (reconciler.apply)(&mut isolated).await {
                Ok(()) => isolated.commit().await.map_err(DbAdminError::from),
                Err(error) => {
                    isolated.rollback().await.map_err(|rollback| {
                        DbAdminError::Plan(format!(
                            "{error}\nCould not roll back reconciler {}: {}",
                            reconciler.key,
                            DbAdminError::from(rollback)
                        ))
                    })?;
                    Err(error)
                }
            }
        };
        if let Err(error) = outcome {
            failed.insert(reconciler.key);
            summary.issue(
                "reconciler",
                Some(reconciler.key.into()),
                reconciler.required,
                &error.to_string(),
                diagnostics,
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn column(name: &str) -> serde_json::Value {
        json!({
            "name": name, "data_type": "text", "nullable": true, "default": null,
            "identity": "", "generated": false, "collation": null, "comment": null
        })
    }

    #[test]
    fn recognizes_changes_in_the_initial_schema() {
        let before = serde_json::from_value(json!({
            "tables": {
                "roles": {"persistence": "p", "columns": [column("code")]},
                "old_log": {"persistence": "p", "columns": []}
            },
            "objects": {},
            "enums": {"state": {"values": ["running", "done"], "comment": null}}
        }))
        .unwrap();
        let target = serde_json::from_value(json!({
            "tables": {
                "roles": {"persistence": "p", "columns": [column("marker")]},
                "new_log": {"persistence": "p", "columns": [column("id")]}
            },
            "objects": {},
            "enums": {"state": {"values": ["done", "running"], "comment": null}}
        }))
        .unwrap();
        let required = StagedColumns::from([("roles".into(), "marker".into())]);
        let delta = TransitionSet::new(&before, &target, &required);
        assert!(delta.table_added("new_log"));
        assert!(delta.table_removed("old_log"));
        assert!(delta.column_added("roles", "marker"));
        assert!(delta.column_added("new_log", "id"));
        assert!(delta.column_removed("roles", "code"));
        assert!(delta.requires_backfill("roles", "marker"));
        assert!(!delta.requires_backfill("new_log", "id"));
        assert!(delta.enum_changed("state"));
        assert!(!delta.enum_changed("missing"));
    }

    fn no_op(_: &mut PgConnection) -> Operation<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    static FIRST: ModuleReconciler = ModuleReconciler {
        key: "first",
        depends_on: &["dataset"],
        required: true,
        apply: no_op,
    };
    static NEXT: ModuleReconciler = ModuleReconciler {
        key: "next",
        depends_on: &["first"],
        required: true,
        apply: no_op,
    };
    static CYCLE: ModuleReconciler = ModuleReconciler {
        key: "cycle",
        depends_on: &["cycle"],
        required: true,
        apply: no_op,
    };

    #[test]
    fn rejects_missing_or_cyclic_reconciler_dependencies() {
        let registered = BTreeMap::from([(NEXT.key, &NEXT), (FIRST.key, &FIRST)]);
        assert!(ordered_reconcilers(registered.clone(), BTreeSet::new()).is_err());
        let ordered = ordered_reconcilers(registered, BTreeSet::from(["dataset"])).unwrap();
        assert_eq!(
            ordered.iter().map(|item| item.key).collect::<Vec<_>>(),
            ["first", "next"]
        );
        assert!(
            ordered_reconcilers(BTreeMap::from([(CYCLE.key, &CYCLE)]), BTreeSet::new()).is_err()
        );
    }
}
