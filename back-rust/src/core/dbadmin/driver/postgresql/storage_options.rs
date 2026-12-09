use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{ident, literal};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(in crate::core::dbadmin) struct Options(BTreeMap<String, String>);

impl Options {
    pub(in crate::core::dbadmin) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::core::dbadmin) fn valid(&self) -> bool {
        self.0.iter().all(|(name, value)| {
            let name = name.strip_prefix("toast.").unwrap_or(name);
            !name.is_empty()
                && name.len() <= 63
                && !name.contains('\0')
                && !value.contains('\0')
        })
    }

    pub(in crate::core::dbadmin) fn with_clause(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        format!(" WITH ({})", assignments(self.0.iter()))
    }

    pub(in crate::core::dbadmin) fn requires_toast(&self) -> bool {
        self.0.keys().any(|name| name.starts_with("toast."))
    }

    pub(in crate::core::dbadmin) fn alterations(&self, before: Option<&Self>) -> Vec<String> {
        let reset = before
            .into_iter()
            .flat_map(|options| options.0.keys())
            .filter(|name| !self.0.contains_key(*name))
            .map(|name| option_name(name))
            .collect::<Vec<_>>();
        let set = assignments(self.0.iter().filter(|(name, value)| {
            before.and_then(|options| options.0.get(*name)) != Some(*value)
        }));
        let mut clauses = Vec::new();
        if !reset.is_empty() {
            clauses.push(format!("RESET ({})", reset.join(", ")));
        }
        if !set.is_empty() {
            clauses.push(format!("SET ({set})"));
        }
        clauses
    }
}

fn option_name(name: &str) -> String {
    if let Some(name) = name.strip_prefix("toast.") {
        format!("toast.{}", ident(name))
    } else {
        ident(name)
    }
}

fn assignments<'a>(options: impl Iterator<Item = (&'a String, &'a String)>) -> String {
    options
        .map(|(name, value)| format!("{} = {}", option_name(name), literal(value)))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(in crate::core::dbadmin) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Options>, DbAdminError> {
    let rows: Vec<(String, Json<Options>)> = sqlx::query_as(
        "SELECT c.relname::text, coalesce((
             SELECT jsonb_object_agg(opts.name, opts.value)
             FROM (
                  SELECT o.option_name, o.option_value
                  FROM pg_catalog.pg_options_to_table(c.reloptions) o
                  UNION ALL
                  SELECT 'toast.' || o.option_name, o.option_value
                  FROM pg_catalog.pg_class toast
                  CROSS JOIN LATERAL pg_catalog.pg_options_to_table(toast.reloptions) o
                  WHERE toast.oid = c.reltoastrelid
             ) AS opts(name, value)
         ), '{}'::jsonb)
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'm')",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(options))| (name, options))
        .collect())
}
