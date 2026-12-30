use std::collections::{BTreeMap, BTreeSet};

use sqlx::{Connection, PgConnection};

use crate::modules::Module;

use super::{
    Dataset, DatasetContext, DbAdminError, DiagnosticPolicy, Encryption, ResultSummary,
    model::Model,
};

/// A permanent dataset contributed by a module. Keys are global to DbAdmin,
/// and may be named by other datasets and by derived-state reconcilers.
#[derive(Clone, Copy)]
pub struct ModuleDataset {
    pub key: &'static str,
    pub depends_on: &'static [&'static str],
    pub required: bool,
    /// Columns this dataset owns the backfill for. Only a successful dataset
    /// may authorize their independent NOT NULL tightening during a degraded run.
    pub backfills: &'static [(&'static str, &'static str)],
    pub apply: Dataset,
}

struct RegisteredDataset {
    module: &'static str,
    declaration: ModuleDataset,
}

impl RegisteredDataset {
    fn issue(
        &self,
        summary: &mut ResultSummary,
        fatal: bool,
        error: &DbAdminError,
        diagnostics: DiagnosticPolicy<'_>,
    ) {
        let key = self.declaration.key;
        let error = diagnostics.sanitize(&error.to_string());
        tracing::error!(module = self.module, dataset = key, %error, "DbAdmin dataset failed");
        summary.issue("dataset", Some(key.into()), fatal, &error, diagnostics);
    }
}

pub(super) struct DatasetSchedule {
    ordered: Vec<RegisteredDataset>,
}

#[derive(Default)]
pub(super) struct DatasetOutcome {
    pub(super) failed: BTreeSet<&'static str>,
    pub(super) backfilled: BTreeSet<(&'static str, &'static str)>,
}

impl DatasetSchedule {
    pub(super) fn prepare(
        modules: Vec<&'static Module>,
        models: &[&Model],
    ) -> Result<Self, DbAdminError> {
        let mut keys = BTreeMap::new();
        let mut producers = BTreeMap::new();
        let mut pending = Vec::new();
        for module in modules {
            // Legacy callbacks retain their module key, required mode, and
            // order relative to other existing callbacks.
            let legacy = module.dataset.map(|apply| ModuleDataset {
                key: module.name,
                depends_on: &[],
                required: true,
                backfills: &[],
                apply,
            });
            for declaration in legacy.into_iter().chain(module.datasets.iter().copied()) {
                let key = declaration.key;
                if key.trim().is_empty() || key.contains('\0') {
                    return Err(DbAdminError::Plan(format!(
                        "Invalid DbAdmin dataset key in module {}",
                        module.name
                    )));
                }
                if let Some(other) = keys.insert(key, module.name) {
                    return Err(DbAdminError::Plan(format!(
                        "Duplicate DbAdmin dataset {key} in modules {other} and {}",
                        module.name,
                    )));
                }
                for &(table, column) in declaration.backfills {
                    let backfillable = models.iter().any(|model| {
                        model.table == table
                            && model
                                .columns
                                .iter()
                                .any(|entry| entry.name == column && entry.accepts_backfill())
                    });
                    if !backfillable {
                        return Err(DbAdminError::Plan(format!(
                            "DbAdmin dataset {key} declares an unknown or non-staged backfill {table}.{column}"
                        )));
                    }
                    if let Some(other) = producers.insert((table, column), key) {
                        return Err(DbAdminError::Plan(format!(
                            "Duplicate DbAdmin backfill owner for {table}.{column}: {other} and {key}"
                        )));
                    }
                }
                pending.push(RegisteredDataset {
                    module: module.name,
                    declaration,
                });
            }
        }
        for entry in &pending {
            let unknown = entry
                .declaration
                .depends_on
                .iter()
                .find(|key| !keys.contains_key(**key));
            if let Some(unknown) = unknown {
                return Err(DbAdminError::Plan(format!(
                    "DbAdmin dataset {} depends on unknown dataset {unknown}",
                    entry.declaration.key,
                )));
            }
        }
        let mut ordered = Vec::with_capacity(pending.len());
        let mut resolved = BTreeSet::new();
        while !pending.is_empty() {
            let Some(index) = pending.iter().position(|entry| {
                entry
                    .declaration
                    .depends_on
                    .iter()
                    .all(|key| resolved.contains(key))
            }) else {
                let blocked = pending
                    .iter()
                    .map(|entry| entry.declaration.key)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(DbAdminError::Plan(format!(
                    "DbAdmin datasets have a dependency cycle: {blocked}"
                )));
            };
            let ready = pending.remove(index);
            resolved.insert(ready.declaration.key);
            ordered.push(ready);
        }
        Ok(Self { ordered })
    }

    pub(super) fn keys(&self) -> BTreeSet<&'static str> {
        self.ordered
            .iter()
            .map(|entry| entry.declaration.key)
            .collect()
    }

    pub(super) async fn run(
        &self,
        connection: &mut PgConnection,
        encryption: &Encryption,
        privileges: &BTreeSet<&'static str>,
        summary: &mut ResultSummary,
        diagnostics: DiagnosticPolicy<'_>,
    ) -> Result<DatasetOutcome, DbAdminError> {
        let mut outcome = DatasetOutcome::default();
        for entry in &self.ordered {
            let dataset = entry.declaration;
            let error = if let Some(dependency) = dataset
                .depends_on
                .iter()
                .find(|key| outcome.failed.contains(**key))
            {
                DbAdminError::Plan(format!("Dependency {dependency} did not complete"))
            } else {
                match apply(context(connection, encryption, privileges), dataset).await {
                    Ok(None) => {
                        outcome.backfilled.extend(dataset.backfills.iter().copied());
                        continue;
                    }
                    Ok(Some(error)) => error,
                    Err(error) => {
                        entry.issue(summary, true, &error, diagnostics);
                        return Err(error);
                    }
                }
            };
            entry.issue(summary, dataset.required, &error, diagnostics);
            // The savepoint is restored. Record the obligation and let
            // independent contributions run before the enclosing fatal
            // verdict rolls back the synchronization transaction.
            outcome.failed.insert(dataset.key);
        }
        Ok(outcome)
    }
}

fn context<'a>(
    connection: &'a mut PgConnection,
    encryption: &'a Encryption,
    privileges: &'a BTreeSet<&'static str>,
) -> DatasetContext<'a> {
    DatasetContext {
        connection,
        encryption,
        privileges,
    }
}

// Only a callback error with a successful rollback can safely be optional.
async fn apply(
    ctx: DatasetContext<'_>,
    dataset: ModuleDataset,
) -> Result<Option<DbAdminError>, DbAdminError> {
    let mut isolated = ctx.connection.begin().await?;
    match (dataset.apply)(context(&mut isolated, ctx.encryption, ctx.privileges)).await {
        Ok(()) => {
            isolated.commit().await?;
            Ok(None)
        }
        Err(error) => {
            isolated.rollback().await.map_err(|rollback| {
                DbAdminError::Plan(format!(
                    "{error}\nCould not roll back dataset {}: {}",
                    dataset.key,
                    DbAdminError::from(rollback),
                ))
            })?;
            Ok(Some(error))
        }
    }
}

#[cfg(test)]
#[path = "tests/dataset_schedule/recovery_tests.rs"]
mod recovery_tests;
#[cfg(test)]
#[path = "tests/dataset_schedule/mod.rs"]
mod tests;
