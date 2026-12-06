use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgConnection;

use super::{
    DbAdminError,
    ddl::{self, Kind, Object, Schema},
    driver::postgresql::catalog,
};

/// A retired object in the public schema. Names are PostgreSQL identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Contraction {
    Table {
        table: &'static str,
    },
    Column {
        table: &'static str,
        column: &'static str,
    },
    /// The original table name only participates in detecting the initial delta.
    /// A required BeforeExpand action must rename the table before contraction.
    RenamedColumn {
        from_table: &'static str,
        table: &'static str,
        column: &'static str,
    },
    Object {
        table: &'static str,
        kind: Kind,
        name: &'static str,
    },
}

impl Contraction {
    pub(super) fn table_name(self) -> &'static str {
        match self {
            Self::Table { table }
            | Self::Column { table, .. }
            | Self::RenamedColumn { table, .. }
            | Self::Object { table, .. } => table,
        }
    }

    pub(super) fn valid(self) -> bool {
        let valid_name = |name: &str| !name.is_empty() && name.len() <= 63 && !name.contains('\0');
        valid_name(self.table_name())
            && match self {
                Self::Table { .. } => true,
                Self::Column { column, .. } => valid_name(column),
                Self::RenamedColumn {
                    from_table,
                    table,
                    column,
                } => from_table != table && valid_name(from_table) && valid_name(column),
                Self::Object { name, kind, .. } => {
                    valid_name(name)
                        && matches!(
                            kind,
                            Kind::PrimaryConstraint
                                | Kind::UniqueConstraint
                                | Kind::CheckConstraint
                                | Kind::ExclusionConstraint
                                | Kind::RefConstraint
                                | Kind::Index
                                | Kind::Sequence
                                | Kind::ExtendedStatistics
                                | Kind::Trigger
                                | Kind::Policy
                                | Kind::Rule
                        )
                }
            }
    }

    fn matches_object(self, object: &Object) -> bool {
        match self {
            Self::Object { table, name, kind } => {
                object.kind == kind
                    && object.name == name
                    && object
                        .parent_schema
                        .as_deref()
                        .is_none_or(|schema| schema == "public")
                    && object.owning_table() == Some(table)
            }
            _ => false,
        }
    }

    fn exists(self, schema: &Schema) -> bool {
        match self {
            Self::Table { table } => schema.tables.contains_key(table),
            Self::Column { table, column } | Self::RenamedColumn { table, column, .. } => schema
                .tables
                .get(table)
                .is_some_and(|table| table.columns.iter().any(|entry| entry.name == column)),
            Self::Object { .. } => schema
                .objects
                .values()
                .any(|object| self.matches_object(object)),
        }
    }

    pub(super) fn retires(self, before: &Schema, target: &Schema) -> bool {
        let historical = match self {
            Self::RenamedColumn {
                from_table, column, ..
            } => Self::Column {
                table: from_table,
                column,
            }
            .exists(before),
            _ => false,
        };
        (self.exists(before) || historical) && !self.exists(target)
    }

    fn identity(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Table { table } => ("table", table, table),
            Self::Column { table, column } | Self::RenamedColumn { table, column, .. } => {
                ("column", table, column)
            }
            Self::Object { table, name, kind } => {
                let kind = match kind {
                    Kind::PrimaryConstraint => "p",
                    Kind::UniqueConstraint => "u",
                    Kind::CheckConstraint => "c",
                    Kind::RefConstraint => "f",
                    Kind::ExclusionConstraint => "x",
                    Kind::Index => "index",
                    Kind::Sequence => "sequence",
                    Kind::Trigger => "trigger",
                    Kind::Policy => "policy",
                    Kind::Rule => "rule",
                    Kind::ExtendedStatistics => "statistics",
                    _ => unreachable!("module catalog validates contraction kinds"),
                };
                (kind, table, name)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Contractions(BTreeSet<Contraction>);

impl Contractions {
    pub(super) fn validate_declarations(
        targets: impl IntoIterator<Item = Contraction>,
    ) -> Result<(), DbAdminError> {
        let mut identities = BTreeMap::new();
        for target in targets {
            let (kind, table, name) = target.identity();
            if identities
                .insert((kind, table, name), target)
                .is_some_and(|previous| previous != target)
            {
                return Err(DbAdminError::Plan(format!(
                    "Conflicting contraction declarations for {kind} public.{table}.{name}"
                )));
            }
        }
        Ok(())
    }

    pub(super) fn new(targets: BTreeSet<Contraction>) -> Self {
        Self(targets)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn contains(&self, target: &Contraction) -> bool {
        self.0.contains(target)
    }

    pub(super) fn table(&self, name: &str) -> bool {
        self.0
            .iter()
            .any(|entry| matches!(entry, Contraction::Table { table } if *table == name))
    }

    pub(super) fn column(&self, table: &str, name: &str) -> bool {
        self.0
            .iter()
            .any(|entry| entry.identity() == ("column", table, name))
    }

    pub(super) fn object(&self, object: &Object) -> bool {
        self.0.iter().any(|entry| entry.matches_object(object))
    }

    pub(super) fn retired_tables(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.0.iter().filter_map(|entry| match entry {
            Contraction::Table { table } => Some(*table),
            _ => None,
        })
    }

    pub(super) fn expansion(
        &self,
        before: &Schema,
        target: &Schema,
    ) -> Result<Schema, DbAdminError> {
        let mut expansion = target.clone();
        for &name in &self.0 {
            if let Contraction::RenamedColumn {
                from_table, table, ..
            } = name
                && before.tables.contains_key(from_table)
            {
                return Err(DbAdminError::Plan(format!(
                    "Contraction requires public.{from_table} to be renamed to public.{table}"
                )));
            }
            if !name.exists(before) {
                return Err(DbAdminError::Plan(format!(
                    "Contraction source disappeared before retirement: {name:?}"
                )));
            }
            match name {
                Contraction::Table { table } => {
                    expansion
                        .tables
                        .insert(table.into(), before.tables[table].clone());
                }
                Contraction::Column { table, column }
                | Contraction::RenamedColumn { table, column, .. } => {
                    if self.table(table) {
                        continue;
                    }
                    let Some(destination) = expansion.tables.get_mut(table) else {
                        return Err(DbAdminError::Plan(format!(
                            "Contraction column public.{table}.{column} has no retained model table"
                        )));
                    };
                    destination.columns.extend(
                        before.tables[table]
                            .columns
                            .iter()
                            .filter(|entry| entry.name == column)
                            .cloned(),
                    );
                }
                Contraction::Object {
                    table,
                    name: object_name,
                    ..
                } => {
                    if !expansion.tables.contains_key(table) && !self.table(table) {
                        return Err(DbAdminError::Plan(format!(
                            "Contraction object public.{table}.{object_name} has no retained or retired model table"
                        )));
                    }
                    expansion.objects.extend(
                        before
                            .objects
                            .iter()
                            .filter(|(_, object)| name.matches_object(object))
                            .map(|(key, object)| (key.clone(), object.clone())),
                    );
                }
            }
        }
        Ok(expansion)
    }

    pub(super) async fn lock_sources(
        &self,
        connection: &mut PgConnection,
    ) -> Result<(), DbAdminError> {
        for table in self
            .0
            .iter()
            .copied()
            .map(Contraction::table_name)
            .collect::<BTreeSet<_>>()
        {
            let relation = ddl::qualified("public", table);
            sqlx::query(&format!(
                "LOCK TABLE ONLY {relation} IN ACCESS EXCLUSIVE MODE"
            ))
            .execute(&mut *connection)
            .await?;
        }
        Ok(())
    }

    pub(super) async fn protect_dependents(
        &self,
        connection: &mut PgConnection,
    ) -> Result<(), DbAdminError> {
        let identities = self
            .0
            .iter()
            .map(|target| {
                let (kind, table, name) = target.identity();
                serde_json::json!({"kind": kind, "relation": table, "name": name})
            })
            .collect::<Vec<_>>();
        let details = catalog::contraction_blockers(connection, &identities).await?;
        if !details.is_empty() {
            return Err(DbAdminError::Plan(format!(
                "Model contraction would affect an undeclared PostgreSQL object: {}",
                details.join(", ")
            )));
        }
        Ok(())
    }
}
