use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::event::{Sender, Structural, Subject};
use super::{Ddl, Kind, ident, inspect, qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Rename {
    Language {
        from: String,
        to: String,
    },
    Subscription {
        from: String,
        to: String,
    },
    Publication {
        from: String,
        to: String,
    },
    ForeignServer {
        from: String,
        to: String,
    },
    ForeignDataWrapper {
        from: String,
        to: String,
    },
    Schema {
        from: String,
        to: String,
    },
    Table {
        schema: String,
        from: String,
        to: String,
    },
    Enum {
        schema: String,
        from: String,
        to: String,
    },
    OperatorSchema {
        from: String,
        to: String,
        identity: String,
    },
    Column {
        schema: String,
        table: String,
        from: String,
        to: String,
    },
    CompositeAttribute {
        schema: String,
        composite: String,
        from: String,
        to: String,
    },
    Object {
        schema: String,
        object_kind: Kind,
        parent: Option<String>,
        identity_arguments: Option<String>,
        from: String,
        to: String,
    },
}

pub struct RenameStep {
    pub schema: String,
    pub sql: String,
}

impl Rename {
    pub fn subject(&self) -> Subject<'_> {
        match self {
            Self::Language { from, .. } => {
                Subject::structural(Structural::Language, "pg_catalog", from)
            }
            Self::Subscription { from, .. } => {
                Subject::structural(Structural::Subscription, "pg_catalog", from)
            }
            Self::Publication { from, .. } => {
                Subject::structural(Structural::Publication, "pg_catalog", from)
            }
            Self::ForeignServer { from, .. } => {
                Subject::structural(Structural::ForeignServer, "pg_catalog", from)
            }
            Self::ForeignDataWrapper { from, .. } => {
                Subject::structural(Structural::ForeignDataWrapper, "pg_catalog", from)
            }
            Self::Schema { from, .. } => Subject::structural(Structural::Schema, from, from),
            Self::Table { schema, from, .. } => {
                Subject::structural(Structural::Table, schema, from)
            }
            Self::Enum { schema, from, .. } => Subject::structural(Structural::Enum, schema, from),
            Self::OperatorSchema { from, identity, .. } => {
                Subject::structural(Structural::Operator, from, identity)
            }
            Self::Column {
                schema,
                table,
                from,
                ..
            } => Subject::column(schema, table, from),
            Self::CompositeAttribute { schema, composite, .. } => Subject {
                schema,
                object: composite,
                parent: None,
                sender: Sender::Object(Kind::CompositeType),
            },
            Self::Object {
                schema,
                object_kind,
                parent,
                from,
                ..
            } => Subject {
                schema,
                object: from,
                parent: parent.as_deref(),
                sender: Sender::Object(*object_kind),
            },
        }
    }

    pub fn validate(&self, desired: &Ddl) -> Result<(), DbAdminError> {
        let acceptable = match self {
            Self::Language { to, .. } => desired.languages.contains_key(to),
            Self::Subscription { to, .. } => desired.subscriptions.contains_key(to),
            Self::Publication { to, .. } => desired.publications.contains_key(to),
            Self::ForeignServer { to, .. } => desired.foreign_data.servers.contains_key(to),
            Self::ForeignDataWrapper { to, .. } => desired.foreign_data.wrappers.contains_key(to),
            Self::Schema { from, to } => {
                valid_schema(from)
                    && valid_schema(to)
                    && from != "public"
                    && desired.schemas.contains_key(to)
            }
            Self::Table { schema, to, .. } => desired
                .schemas
                .get(schema)
                .is_some_and(|s| s.tables.contains_key(to)),
            Self::Enum { schema, to, .. } => desired
                .schemas
                .get(schema)
                .is_some_and(|s| s.enums.contains_key(to)),
            Self::OperatorSchema { from, to, identity } => {
                valid_schema(from)
                    && valid_schema(to)
                    && desired
                        .schemas
                        .get(to)
                        .is_some_and(|contents| contents.operators.contains_key(identity))
            }
            Self::Column {
                schema, table, to, ..
            } => desired
                .schemas
                .get(schema)
                .and_then(|s| s.tables.get(table))
                .is_some_and(|t| t.columns.iter().any(|column| column.name == *to)),
            Self::CompositeAttribute { schema, composite, from, to } => {
                !from.is_empty() && valid_schema(schema)
                    && super::composite::attributes_in(desired, schema, composite).is_some_and(|names| {
                        names.contains(to) && (from == to || !names.contains(from))
                    })
            }
            Self::Object {
                schema,
                object_kind,
                parent,
                identity_arguments,
                to,
                ..
            } => desired.schemas.get(schema).is_some_and(|s| {
                s.objects.values().any(|object| {
                    object.kind == *object_kind
                        && object.name == *to
                        && object.parent == *parent
                        && object.identity_arguments == *identity_arguments
                })
            }),
        };
        if !acceptable {
            return Err(DbAdminError::Message(
                "A DDL rename must name an object in the desired schema",
            ));
        }
        Ok(())
    }

    pub async fn prepare(
        &self,
        connection: &mut PgConnection,
    ) -> Result<Option<RenameStep>, DbAdminError> {
        let (schema, from, to, before, after, alter): (&str, &str, &str, bool, bool, String) =
            match self {
                Self::Language { from, to } => {
                    let catalog = super::language::inspect(connection).await?;
                    (
                        "pg_catalog",
                        from,
                        to,
                        catalog.contains_key(from),
                        catalog.contains_key(to),
                        format!("ALTER LANGUAGE {}", ident(from)),
                    )
                }
                Self::Subscription { from, to } => {
                    let catalog = super::subscription::inspect(connection).await?;
                    (
                        "pg_catalog",
                        from,
                        to,
                        catalog.contains_key(from),
                        catalog.contains_key(to),
                        format!("ALTER SUBSCRIPTION {}", ident(from)),
                    )
                }
                Self::Publication { from, to } => {
                    let catalog = super::publication::inspect(connection).await?;
                    (
                        "pg_catalog",
                        from,
                        to,
                        catalog.contains_key(from),
                        catalog.contains_key(to),
                        format!("ALTER PUBLICATION {}", ident(from)),
                    )
                }
                Self::ForeignServer { from, to } => {
                    let catalog = super::foreign::inspect(connection).await?;
                    (
                        "pg_catalog",
                        from,
                        to,
                        catalog.servers.contains_key(from),
                        catalog.servers.contains_key(to),
                        format!("ALTER SERVER {}", ident(from)),
                    )
                }
                Self::ForeignDataWrapper { from, to } => {
                    let catalog = super::foreign::inspect(connection).await?;
                    (
                        "pg_catalog",
                        from,
                        to,
                        catalog.wrappers.contains_key(from),
                        catalog.wrappers.contains_key(to),
                        format!("ALTER FOREIGN DATA WRAPPER {}", ident(from)),
                    )
                }
                Self::Schema { from, to } => {
                    let namespaces = inspect(connection, &[from.clone(), to.clone()])
                        .await?
                        .schemas;
                    (
                        from,
                        from,
                        to,
                        namespaces.contains_key(from),
                        namespaces.contains_key(to),
                        format!("ALTER SCHEMA {}", ident(from)),
                    )
                }
                Self::Table { schema, from, to } => {
                    let ddl = inspect(connection, std::slice::from_ref(schema)).await?;
                    let tables = ddl.schemas.get(schema).map(|s| &s.tables);
                    let kind = tables
                        .and_then(|tables| tables.get(from))
                        .map_or("TABLE", super::Table::sql_kind);
                    (
                        schema,
                        from,
                        to,
                        tables.is_some_and(|tables| tables.contains_key(from)),
                        tables.is_some_and(|tables| tables.contains_key(to)),
                        format!("ALTER {kind} {}", qualified(schema, from)),
                    )
                }
                Self::Enum { schema, from, to } => {
                    let ddl = inspect(connection, std::slice::from_ref(schema)).await?;
                    let types = ddl.schemas.get(schema).map(|s| &s.enums);
                    (
                        schema,
                        from,
                        to,
                        types.is_some_and(|types| types.contains_key(from)),
                        types.is_some_and(|types| types.contains_key(to)),
                        format!("ALTER TYPE {}", qualified(schema, from)),
                    )
                }
                Self::OperatorSchema { from, to, identity } => {
                    if from == to {
                        return Ok(None);
                    }
                    let source = super::operator::inspect(connection, from).await?;
                    let Some(operator) = source.get(identity) else {
                        return Ok(None);
                    };
                    if super::operator::inspect(connection, to).await?.contains_key(identity) {
                        return Err(DbAdminError::Plan(format!(
                            "DDL operator {identity} already exists in target schema {to}"
                        )));
                    }
                    return Ok(Some(RenameStep {
                        schema: from.clone(),
                        sql: format!("ALTER OPERATOR {} SET SCHEMA {}", operator.identity(from), ident(to)),
                    }));
                }
                Self::Column {
                    schema,
                    table,
                    from,
                    to,
                } => {
                    let ddl = inspect(connection, std::slice::from_ref(schema)).await?;
                    let table_definition =
                        ddl.schemas.get(schema).and_then(|s| s.tables.get(table));
                    let kind = table_definition.map_or("TABLE", super::Table::sql_kind);
                    let exists = |name| {
                        table_definition
                            .is_some_and(|t| t.columns.iter().any(|column| &column.name == name))
                    };
                    (
                        schema,
                        from,
                        to,
                        exists(from),
                        exists(to),
                        format!(
                            "ALTER {kind} {} RENAME COLUMN {}",
                            qualified(schema, table),
                            ident(from)
                        ),
                    )
                }
                Self::CompositeAttribute { schema, composite, from, to } => {
                    let ddl = inspect(connection, std::slice::from_ref(schema)).await?;
                    let Some(names) = super::composite::attributes_in(&ddl, schema, composite) else {
                        // The target type can already declare the final names on a fresh install.
                        return Ok(None);
                    };
                    let before = names.contains(from);
                    let after = names.contains(to);
                    let name = qualified(schema, composite);
                    if !before && !after {
                        return Err(DbAdminError::Plan(format!(
                            "Neither attribute of a DDL rename exists in {name}: {}, {}",
                            ident(from), ident(to)
                        )));
                    }
                    (
                        schema,
                        from,
                        to,
                        before,
                        after,
                        format!("ALTER TYPE {name} RENAME ATTRIBUTE {}", ident(from)),
                    )
                }
                Self::Object {
                    schema,
                    object_kind,
                    parent,
                    identity_arguments,
                    from,
                    to,
                } => {
                    let ddl = inspect(connection, std::slice::from_ref(schema)).await?;
                    let objects = ddl.schemas.get(schema).map(|s| &s.objects);
                    let exists = |name| {
                        objects.is_some_and(|objects| {
                            objects.values().any(|object| {
                                object.kind == *object_kind
                                    && &object.name == name
                                    && object.parent == *parent
                                    && object.identity_arguments == *identity_arguments
                            })
                        })
                    };
                    let name = qualified(schema, from);
                    let parent = parent.as_ref().map(|table| qualified(schema, table));
                    let alter = match object_kind {
                        Kind::ShellType => {
                            if from != to && exists(from) {
                                return Err(DbAdminError::Message(
                                    "PostgreSQL cannot rename an undefined shell type",
                                ));
                            }
                            return Ok(None);
                        }
                        Kind::Extension => {
                            return Err(DbAdminError::Message(
                                "PostgreSQL extensions cannot be renamed",
                            ));
                        }
                        Kind::Domain => format!("ALTER DOMAIN {name}"),
                        Kind::Collation => format!("ALTER COLLATION {name}"),
                        Kind::Conversion => format!("ALTER CONVERSION {name}"),
                        Kind::ExtendedStatistics => format!("ALTER STATISTICS {name}"),
                        Kind::Policy | Kind::Rule => {
                            let table = parent
                                .ok_or(DbAdminError::Message("Missing policy or rule table"))?;
                            let keyword = if *object_kind == Kind::Policy {
                                "POLICY"
                            } else {
                                "RULE"
                            };
                            format!("ALTER {keyword} {} ON {table}", ident(from))
                        }
                        Kind::BaseType | Kind::CompositeType | Kind::RangeType => format!("ALTER TYPE {name}"),
                        Kind::Sequence => format!("ALTER SEQUENCE {name}"),
                        Kind::View => format!("ALTER VIEW {name}"),
                        Kind::MaterializedView => format!("ALTER MATERIALIZED VIEW {name}"),
                        Kind::Index => format!("ALTER INDEX {name}"),
                        Kind::TextSearchParser | Kind::TextSearchTemplate |
                        Kind::TextSearchDictionary | Kind::TextSearchConfiguration => {
                            let keyword = super::text_search::keyword(*object_kind)
                                .ok_or(DbAdminError::Message("Unknown text search object kind"))?;
                            format!("ALTER {keyword} {name}")
                        }
                        Kind::Function | Kind::Procedure | Kind::Aggregate => {
                            let kind = match object_kind {
                                Kind::Function => "FUNCTION",
                                Kind::Aggregate => "AGGREGATE",
                                _ => "PROCEDURE",
                            };
                            let signature = identity_arguments.as_deref().ok_or(
                                DbAdminError::Message("Missing DDL routine argument types"),
                            )?;
                            let signature =
                                super::routine::signature(*object_kind, &name, signature);
                            format!("ALTER {kind} {signature}")
                        }
                        Kind::Trigger => {
                            let table =
                                parent.ok_or(DbAdminError::Message("Missing DDL trigger table"))?;
                            format!("ALTER TRIGGER {} ON {table}", ident(from))
                        }
                        _ => {
                            let table = parent
                                .ok_or(DbAdminError::Message("Missing DDL constraint table"))?;
                            format!("ALTER TABLE {table} RENAME CONSTRAINT {}", ident(from))
                        }
                    };
                    (schema, from, to, exists(from), exists(to), alter)
                }
            };
        if from == to || !before {
            return Ok(None);
        }
        if after {
            return Err(DbAdminError::Plan(format!(
                "Both names of a DDL rename exist: {schema}.{from}, {schema}.{to}"
            )));
        }
        let verb = if matches!(self, Self::Column { .. } | Self::CompositeAttribute { .. })
            || matches!(
                self,
                Self::Object {
                    object_kind: Kind::PrimaryConstraint
                        | Kind::UniqueConstraint
                        | Kind::RefConstraint
                        | Kind::CheckConstraint
                        | Kind::ExclusionConstraint,
                    ..
                }
            ) {
            "TO"
        } else {
            "RENAME TO"
        };
        let behavior = if matches!(self, Self::CompositeAttribute { .. }) { " RESTRICT" } else { "" };
        Ok(Some(RenameStep {
            schema: schema.to_owned(),
            sql: format!("{alter} {verb} {}{behavior}", ident(to)),
        }))
    }
}
