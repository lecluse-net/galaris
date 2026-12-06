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
mod tests {
    use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, sync::Barrier, thread};

    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::core::dbadmin::dataset::sources::read_optional;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("dataset-directory-test-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn example(value: &str) -> JsonTables {
        serde_json::from_value(json!({
            "first.schema": {"catalog.v1": [{"id": 1, "label": value}]},
            "second": {"empty": [], "absent": null}
        }))
        .unwrap()
    }

    #[test]
    fn publishes_the_directory_source_layout_with_private_permissions() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        let expected = example("échantillon");
        publish(&destination, &expected).unwrap();

        assert_eq!(
            fs::metadata(&destination).unwrap().permissions().mode() & 0o077,
            0
        );
        for (schema, tables) in &expected {
            assert_eq!(
                fs::metadata(destination.join(schema))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
            for (table, rows) in tables {
                let path = table_path(&destination, schema, table).unwrap();
                assert_eq!(read_optional(&path).unwrap(), Some(rows.clone()));
                assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
            }
        }
    }

    #[test]
    fn rejects_path_components_and_discards_staged_files_on_io_failure() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        for invalid in ["", ".", "..", "nested/table", "nested\\table", "\0"] {
            assert!(table_path(&destination, invalid, "catalog").is_err());
            assert!(table_path(&destination, "first.schema", invalid).is_err());
        }
        let escaping = BTreeMap::from([("../outside".into(), BTreeMap::new())]);
        assert!(publish(&destination, &escaping).is_err());

        let mut source = example("waiting to publish");
        source.insert(format!("z{}", "a".repeat(4096)), BTreeMap::new());
        assert!(publish(&destination, &source).is_err());
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 0);
    }

    #[test]
    fn concurrent_publication_preserves_the_winner_and_rejects_existing_directories() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        let start = Barrier::new(2);
        let results = thread::scope(|scope| {
            let start = &start;
            let destination = &destination;
            let jobs = ["first", "second"].map(|value| {
                scope.spawn(move || {
                    start.wait();
                    (value, publish(destination, &example(value)))
                })
            });
            jobs.map(|job| job.join().unwrap())
        });
        let [(first, first_result), (second, second_result)] = results;
        let winner = match (first_result, second_result) {
            (Ok(()), Err(_)) => first,
            (Err(_), Ok(())) => second,
            result => panic!("Expected exactly one successful export, got {result:?}"),
        };
        let path = table_path(&destination, "first.schema", "catalog.v1").unwrap();
        assert_eq!(
            read_optional(&path).unwrap(),
            Some(example(winner)["first.schema"]["catalog.v1"].clone())
        );
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);

        let occupied = scratch.0.join("occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("operator.txt"), b"keep existing data").unwrap();
        assert!(publish(&occupied, &example("new data")).is_err());
        assert_eq!(
            fs::read(occupied.join("operator.txt")).unwrap(),
            b"keep existing data"
        );
        let empty = scratch.0.join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(publish(&empty, &example("new data")).is_err());
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    }
}
