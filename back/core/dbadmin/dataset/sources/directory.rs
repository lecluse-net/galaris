use std::path::{Path, PathBuf};

use super::JsonTables;
use crate::core::dbadmin::{DbAdminError, directory};

fn validate_path_component(name: &str) -> Result<(), DbAdminError> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err(DbAdminError::Message(
            "Schema and table must be path components for a directory source",
        ));
    }
    Ok(())
}

pub(super) fn table_path(
    directory: &Path,
    schema: &str,
    table: &str,
) -> Result<PathBuf, DbAdminError> {
    validate_path_component(schema)?;
    validate_path_component(table)?;
    Ok(directory.join(schema).join(format!("{table}.json")))
}

pub fn publish(destination: &Path, source: &JsonTables) -> Result<(), DbAdminError> {
    for (schema, tables) in source {
        validate_path_component(schema)?;
        for table in tables.keys() {
            validate_path_component(table)?;
        }
    }
    directory::publish(destination, "Dataset export", |staging| {
        write_tables(staging, source)
    })
}

fn write_tables(staging: &Path, source: &JsonTables) -> Result<(), DbAdminError> {
    for (schema, tables) in source {
        let schema_directory = staging.join(schema);
        directory::create_directory(&schema_directory)
            .map_err(|error| filesystem_error("create a schema directory", &error))?;
        for (table, rows) in tables {
            let path = table_path(staging, schema, table)?;
            directory::write_json(&path, rows)?;
        }
        directory::sync_directory(&schema_directory)
            .map_err(|error| filesystem_error("sync a schema directory", &error))?;
    }
    directory::sync_directory(staging)
        .map_err(|error| filesystem_error("sync the staging directory", &error))
}

fn filesystem_error(action: &str, error: &std::io::Error) -> DbAdminError {
    DbAdminError::Plan(format!("Cannot {action} for the dataset export ({error})"))
}

#[cfg(all(test, target_os = "linux"))]
#[path = "../../tests/dataset/sources/directory/mod.rs"]
mod tests;
