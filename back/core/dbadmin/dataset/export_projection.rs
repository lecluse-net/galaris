use std::collections::BTreeSet;

use serde_json::Value;

use super::{ExportOptions, Row};
use crate::core::dbadmin::{DbAdminError, driver::postgresql::RowFormat};

const ARCHIVED_AT: &str = "histo_destruction";
const HISTORY_COLUMNS: [&str; 6] = [
    "histo_creation",
    "histo_createur_id",
    "histo_modification",
    "histo_modificateur_id",
    ARCHIVED_AT,
    "histo_destructeur_id",
];

pub(super) fn configure(options: &mut ExportOptions, known: &BTreeSet<String>) {
    if HISTORY_COLUMNS.iter().all(|column| known.contains(*column)) {
        options
            .archived_at
            .get_or_insert_with(|| ARCHIVED_AT.into());
        options
            .omit_columns
            .extend(HISTORY_COLUMNS.map(String::from));
    }
}

pub(super) fn clean_rows(
    format: &RowFormat,
    key: &[String],
    options: &ExportOptions,
    rows: &mut [Row],
) {
    let preserved = protected_columns(key, options);
    let text_columns: BTreeSet<_> = format
        .columns
        .iter()
        .filter(|column| is_native_text(&column.sql_type))
        .map(|column| column.name.as_str())
        .collect();

    for row in rows {
        row.retain(|name, value| {
            if preserved.contains(name.as_str()) {
                return true;
            }
            if text_columns.contains(name.as_str())
                && let Value::String(value) = value
            {
                // BddAdmin's PHP trim uses this ASCII character set. In particular,
                // whitespace inside a structured PostgreSQL value is data.
                let clean = value.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{000B}']);
                if clean.len() != value.len() {
                    *value = clean.to_owned();
                }
            }
            !value.is_null()
        });
    }
}

pub(super) fn validate_transformers(
    key: &[String],
    options: &ExportOptions,
) -> Result<(), DbAdminError> {
    let protected = protected_columns(key, options);
    if let Some(column) = options
        .transformers
        .keys()
        .find(|name| protected.contains(name.as_str()) && !options.omit_columns.contains(*name))
    {
        return Err(DbAdminError::Plan(format!(
            "BddAdmin dataset projection cannot transform identifier, key, filter or comparison column {column}"
        )));
    }
    Ok(())
}

pub(super) fn empty_scalar(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(value) => matches!(value.as_str(), "" | "0"),
        Value::Number(value) => value.as_str() == "0",
        _ => false,
    }
}

fn protected_columns<'a>(key: &'a [String], options: &'a ExportOptions) -> BTreeSet<&'a str> {
    key.iter()
        .chain(options.filter.keys())
        .chain(options.compare_columns.iter())
        .map(String::as_str)
        .chain(std::iter::once(
            options.id_column.as_deref().unwrap_or("id"),
        ))
        .collect()
}

fn is_native_text(sql_type: &str) -> bool {
    let base = sql_type
        .strip_suffix(')')
        .and_then(|typ| typ.split_once('('))
        .filter(|(_, precision)| precision.parse::<u32>().is_ok())
        .map_or(sql_type, |(base, _)| base);
    matches!(base, "text" | "character varying" | "character")
}
