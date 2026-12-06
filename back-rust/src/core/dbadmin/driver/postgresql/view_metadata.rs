use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{ident, literal};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckOption {
    Local,
    Cascaded,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub(in crate::core::dbadmin) struct Metadata {
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    security_barrier: Option<Option<bool>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    security_invoker: Option<Option<bool>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    check_option: Option<Option<CheckOption>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    comment: Option<Option<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    column_comments: BTreeMap<String, Option<String>>,
}

// Missing fields preserve the catalogue. Explicit null resets a setting.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer).map(Some)
}

impl Metadata {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub(in crate::core::dbadmin) fn valid(&self) -> bool {
        let valid_comment =
            |comment: Option<&String>| comment.is_none_or(|value| !value.contains('\0'));
        valid_comment(self.comment.as_ref().and_then(Option::as_ref))
            && self.column_comments.iter().all(|(column, value)| {
                !column.is_empty()
                    && column.len() <= 63
                    && !column.contains('\0')
                    && valid_comment(value.as_ref())
            })
    }

    fn options(&self) -> [(&'static str, Option<Option<&'static str>>); 3] {
        let boolean = |value: bool| if value { "true" } else { "false" };
        [
            (
                "security_barrier",
                self.security_barrier.map(|value| value.map(boolean)),
            ),
            (
                "security_invoker",
                self.security_invoker.map(|value| value.map(boolean)),
            ),
            (
                "check_option",
                self.check_option.map(|value| {
                    value.map(|option| match option {
                        CheckOption::Local => "local",
                        CheckOption::Cascaded => "cascaded",
                    })
                }),
            ),
        ]
    }

    pub(in crate::core::dbadmin) fn creation_clause(
        desired: Option<&Self>,
        before: Option<&Self>,
    ) -> String {
        let empty = Self::default();
        // CREATE OR REPLACE clears all view options absent from its WITH
        // clause, even though it preserves the relation and its comments.
        let settings = desired
            .unwrap_or(&empty)
            .options()
            .into_iter()
            .zip(before.unwrap_or(&empty).options())
            .filter_map(|((name, desired), (_, before))| {
                desired
                    .or(before)
                    .flatten()
                    .map(|value| format!("{name} = {value}"))
            })
            .collect::<Vec<_>>();
        if settings.is_empty() {
            String::new()
        } else {
            format!(" WITH ({})", settings.join(", "))
        }
    }

    pub(in crate::core::dbadmin) fn alterations(
        &self,
        before: Option<&Self>,
        view: &str,
    ) -> Vec<String> {
        let empty = Self::default();
        let mut reset = Vec::new();
        let mut set = Vec::new();
        for ((name, desired), (_, before)) in self
            .options()
            .into_iter()
            .zip(before.unwrap_or(&empty).options())
        {
            let Some(desired) = desired else { continue };
            if before.flatten() == desired {
                continue;
            }
            match desired {
                Some(value) => set.push(format!("{name} = {value}")),
                None => reset.push(name),
            }
        }
        let mut statements = Vec::new();
        if !reset.is_empty() {
            statements.push(format!("ALTER VIEW {view} RESET ({})", reset.join(", ")));
        }
        if !set.is_empty() {
            statements.push(format!("ALTER VIEW {view} SET ({})", set.join(", ")));
        }
        statements
    }

    pub(in crate::core::dbadmin) fn comments(
        &self,
        before: Option<&Self>,
        view: &str,
    ) -> Vec<String> {
        let empty = Self::default();
        let before = before.unwrap_or(&empty);
        let mut statements = Vec::new();
        if let Some(comment) = self.comment.as_ref().map(comment_value)
            && before.comment.as_ref().and_then(comment_value) != comment
        {
            statements.push(format!(
                "COMMENT ON VIEW {view} IS {}",
                comment_sql(comment)
            ));
        }
        for (column, comment) in &self.column_comments {
            let comment = comment_value(comment);
            if before.column_comments.get(column).and_then(comment_value) != comment {
                statements.push(format!(
                    "COMMENT ON COLUMN {view}.{} IS {}",
                    ident(column),
                    comment_sql(comment)
                ));
            }
        }
        statements
    }
}

fn comment_value(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

fn comment_sql(value: Option<&str>) -> String {
    value.map_or_else(|| "NULL".into(), literal)
}

pub(in crate::core::dbadmin) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Metadata>, DbAdminError> {
    let rows: Vec<(String, Json<Metadata>)> = sqlx::query_as(
        "SELECT c.relname::text, coalesce((
             SELECT jsonb_object_agg(o.option_name, CASE
                 WHEN o.option_name = 'check_option' THEN to_jsonb(lower(o.option_value))
                 ELSE to_jsonb(o.option_value::boolean) END)
             FROM pg_catalog.pg_options_to_table(c.reloptions) o
             WHERE o.option_name IN ('security_barrier', 'security_invoker', 'check_option')
         ), '{}'::jsonb) || jsonb_strip_nulls(jsonb_build_object(
             'comment', pg_catalog.obj_description(c.oid, 'pg_class'),
             'column_comments', (SELECT jsonb_object_agg(a.attname, d.description)
                 FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_description d
                   ON d.classoid = 'pg_catalog.pg_class'::regclass AND d.objoid = a.attrelid
                   AND d.objsubid = a.attnum
                 WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped)
         ))
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relkind = 'v'",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(name, Json(metadata))| (!metadata.is_empty()).then_some((name, metadata)))
        .collect())
}
