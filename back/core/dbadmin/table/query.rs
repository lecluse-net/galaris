use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use sqlx::{Column, Either, Executor, SqlSafeStr, Statement, PgConnection};

use super::{
    DbAdminError, Row, RowFormat, ident, is_scalar_select, scalar_column_lookup, validate_column,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Condition {
    Compare {
        column: String,
        operator: Comparison,
        value: Value,
    },
    In {
        column: String,
        values: Vec<Value>,
    },
    All {
        conditions: Vec<Condition>,
    },
    Any {
        conditions: Vec<Condition>,
    },
    Not {
        condition: Box<Condition>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Comparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    Ilike,
}

impl Comparison {
    fn operator(&self) -> &'static str {
        match self {
            Self::Eq => "IS NOT DISTINCT FROM",
            Self::Ne => "IS DISTINCT FROM",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Like => "LIKE",
            Self::Ilike => "ILIKE",
        }
    }

    fn is_pattern(&self) -> bool {
        matches!(self, Self::Like | Self::Ilike)
    }
}

pub(super) struct FilterQuery {
    pub predicate: String,
    pub parameters: Row,
}

pub(super) fn filter_query(
    format: &RowFormat,
    simple: &Row,
    transformers: &BTreeMap<String, String>,
    condition: Option<&Condition>,
    parameter: usize,
) -> Result<FilterQuery, DbAdminError> {
    for (column, query) in transformers {
        if !simple.contains_key(column) || !is_scalar_select(query) {
            return Err(DbAdminError::Plan(format!(
                "Table filter transformer for {column} requires a where value and a scalar SELECT"
            )));
        }
    }
    let inputs = format!("${parameter}::text::jsonb");
    let mut compiler = Conditions {
        format,
        inputs: &inputs,
        arguments: Vec::new(),
    };
    // Keep the bound filter parameter present even for an unrestricted
    // query or a filter made entirely of IS NULL checks.
    let mut clauses = vec![format!("({inputs} IS NOT NULL)")];
    for (column, value) in simple {
        let clause = if let Some(query) = transformers.get(column) {
            compiler.transformed_equality(column, value, query)?
        } else {
            compiler.compare(column, &Comparison::Eq, value)?
        };
        clauses.push(clause);
    }
    if let Some(condition) = condition {
        clauses.push(compiler.clause(condition)?);
    }
    Ok(FilterQuery {
        predicate: clauses.join(" AND "),
        parameters: Row::from_iter([("conditions".into(), Value::Array(compiler.arguments))]),
    })
}

struct Conditions<'a> {
    format: &'a RowFormat,
    inputs: &'a str,
    arguments: Vec<Value>,
}

impl Conditions<'_> {
    fn transformed_equality(
        &mut self,
        column: &str,
        value: &Value,
        query: &str,
    ) -> Result<String, DbAdminError> {
        let sql_type = validate_column(self.format, column, false)?;
        let name = ident(column);
        let index = self.arguments.len();
        self.arguments.push(value.clone());
        let input = format!("{}->'conditions'->>{index}", self.inputs);
        let lookup = scalar_column_lookup(query, &input);
        // A missing value must yield no match, including for NOT NULL domains
        // that would reject a cast of SQL NULL.
        Ok(format!(
            "(target.{name} = (WITH candidate(value) AS MATERIALIZED ({lookup})
             SELECT value::{sql_type} FROM candidate WHERE value IS DISTINCT FROM NULL))"
        ))
    }

    fn clause(&mut self, condition: &Condition) -> Result<String, DbAdminError> {
        match condition {
            Condition::Compare {
                column,
                operator,
                value,
            } => self.compare(column, operator, value),
            Condition::In { column, values } => {
                let sql_type = validate_column(self.format, column, false)?;
                let name = ident(column);
                let index = self.arguments.len();
                self.arguments.push(Value::Array(
                    values
                        .iter()
                        .filter(|value| !value.is_null())
                        .map(|value| bind_column(column, value))
                        .collect(),
                ));
                let inputs = self.inputs;
                let matching = format!(
                    "EXISTS (SELECT FROM
                        jsonb_to_recordset({inputs}->'conditions'->{index}) AS input({name} {sql_type})
                        WHERE target.{name} IS NOT DISTINCT FROM input.{name})"
                );
                Ok(if values.iter().any(Value::is_null) {
                    format!("({matching} OR target.{name} IS NULL)")
                } else {
                    matching
                })
            }
            Condition::All { conditions } => self.group(conditions, " AND "),
            Condition::Any { conditions } => self.group(conditions, " OR "),
            Condition::Not { condition } => Ok(format!("(NOT {})", self.clause(condition)?)),
        }
    }

    fn compare(
        &mut self,
        column: &str,
        operator: &Comparison,
        value: &Value,
    ) -> Result<String, DbAdminError> {
        let sql_type = validate_column(self.format, column, false)?;
        let name = ident(column);
        let index = self.arguments.len();
        let inputs = self.inputs;
        if operator.is_pattern() && !value.is_string() {
            return Err(DbAdminError::Message(
                "Table LIKE and ILIKE require a JSON string pattern",
            ));
        }
        if value.is_null() {
            // A domain constraint applies to conversion of an input value,
            // not to testing whether an existing row is null.
            return Ok(match operator {
                Comparison::Eq => format!("(target.{name} IS NULL)"),
                Comparison::Ne => format!("(target.{name} IS NOT NULL)"),
                _ => "NULL::boolean".into(),
            });
        }
        let parameter = if operator.is_pattern() {
            self.arguments.push(value.clone());
            format!("({inputs}->'conditions'->>{index})")
        } else {
            self.arguments.push(bind_column(column, value));
            format!(
                "(SELECT input.{name} FROM
                    jsonb_to_record({inputs}->'conditions'->{index}) AS input({name} {sql_type}))"
            )
        };
        Ok(format!(
            "(target.{name} {} {parameter})",
            operator.operator()
        ))
    }

    fn group(&mut self, conditions: &[Condition], separator: &str) -> Result<String, DbAdminError> {
        if conditions.is_empty() {
            return Err(DbAdminError::Message(
                "A table condition group requires at least one condition",
            ));
        }
        let expressions = conditions
            .iter()
            .map(|condition| self.clause(condition))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(format!("({})", expressions.join(separator)))
    }
}

fn bind_column(column: &str, value: &Value) -> Value {
    Value::Object(Row::from_iter([(column.into(), value.clone())]))
}

pub(super) async fn custom_source(
    connection: &mut PgConnection,
    format: &RowFormat,
    query: &str,
) -> Result<String, DbAdminError> {
    let query = query.trim().trim_end_matches(';').trim_end();
    if !query.split_whitespace().next().is_some_and(|word| {
        word.eq_ignore_ascii_case("SELECT") || word.eq_ignore_ascii_case("WITH")
    }) {
        return Err(DbAdminError::Message(
            "Table custom_select requires a SELECT query",
        ));
    }
    let parameters = "WITH parameters AS (SELECT $1::text::jsonb->'query' AS data)";
    let description = connection
        .prepare(sqlx::AssertSqlSafe(format!(
            "{parameters} SELECT selection.* FROM (\n{query}\n) AS selection"
        )).into_sql_str())
        .await?;
    let parameter_count = description
        .parameters()
        .map_or(0, |parameters| match parameters {
            Either::Left(types) => types.len(),
            Either::Right(count) => count,
        });
    if parameter_count != 1 {
        return Err(DbAdminError::Message(
            "Table custom_select uses query parameters through parameters.data",
        ));
    }
    for column in &format.columns {
        if description
            .columns()
            .iter()
            .filter(|result| result.name() == column.name)
            .count()
            != 1
        {
            return Err(DbAdminError::Plan(format!(
                "Table custom_select must return column {} exactly once",
                column.name
            )));
        }
    }
    let fields = format
        .columns
        .iter()
        .map(|column| {
            let name = ident(&column.name);
            format!("CAST(selection.{name} AS {}) AS {name}", column.sql_type)
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "({parameters} SELECT {fields} FROM (\n{query}\n) AS selection)"
    ))
}
