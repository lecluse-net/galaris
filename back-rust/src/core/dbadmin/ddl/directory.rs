use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, BufReader},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use super::{Ddl, Schema};
use crate::core::dbadmin::{
    DbAdminError,
    directory::{self, ManagedEntries, ManagedEntry},
};

const FORMAT_VERSION: u8 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    ddl: Ddl,
    schemas: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SchemaManifest {
    definition: Schema,
    tables: BTreeSet<String>,
    objects: BTreeSet<String>,
}

impl Ddl {
    pub fn write_directory(self, destination: &Path) -> Result<(), DbAdminError> {
        directory::publish(destination, "DDL export", |staging| {
            self.write_fragments_in(staging)
        })
    }

    pub fn update_directory(self, destination: &Path) -> Result<(), DbAdminError> {
        directory::update(
            destination,
            "DDL export",
            |existing| Self::read_directory_unlocked(existing).map(|ddl| ddl.managed_entries()),
            |staging| self.write_fragments_in(staging),
        )
    }

    fn write_fragments_in(mut self, staging: &Path) -> Result<(), DbAdminError> {
        let schemas = std::mem::take(&mut self.schemas);
        let manifest = Manifest {
            version: FORMAT_VERSION,
            ddl: self,
            schemas: schemas.keys().cloned().collect(),
        };
        let schema_directory = staging.join("schemas");
        create_directory(&schema_directory)?;
        for (name, mut schema) in schemas {
            let path = schema_directory.join(component(&name));
            create_directory(&path)?;
            let tables = std::mem::take(&mut schema.tables);
            let objects = std::mem::take(&mut schema.objects);
            write_fragments(&path.join("tables"), &tables)?;
            write_fragments(&path.join("objects"), &objects)?;
            directory::write_json(
                &path.join("schema.json"),
                &SchemaManifest {
                    definition: schema,
                    tables: tables.into_keys().collect(),
                    objects: objects.into_keys().collect(),
                },
            )?;
            sync_directory(&path)?;
        }
        sync_directory(&schema_directory)?;
        directory::write_json(&staging.join("manifest.json"), &manifest)?;
        sync_directory(staging)
    }

    fn managed_entries(&self) -> ManagedEntries {
        let schemas = self
            .schemas
            .iter()
            .map(|(name, schema)| {
                let contents = ManagedEntries::from([
                    ("schema.json".into(), ManagedEntry::File),
                    ("tables".into(), managed_fragments(&schema.tables)),
                    ("objects".into(), managed_fragments(&schema.objects)),
                ]);
                (component(name).into(), ManagedEntry::Directory(contents))
            })
            .collect();
        ManagedEntries::from([
            ("manifest.json".into(), ManagedEntry::File),
            ("schemas".into(), ManagedEntry::Directory(schemas)),
        ])
    }

    pub fn read_directory(source: &Path) -> Result<Self, DbAdminError> {
        let absolute;
        let source = if source.file_name().is_none() {
            require_directory(source)?;
            absolute =
                fs::canonicalize(source).map_err(|error| io_error(source, "resolve", &error))?;
            absolute.as_path()
        } else {
            source
        };
        let _lock = directory::lock_parent(source, "DDL export", false)?;
        Self::read_directory_unlocked(source)
    }

    fn read_directory_unlocked(source: &Path) -> Result<Self, DbAdminError> {
        require_directory(source)?;
        let Manifest {
            version,
            mut ddl,
            schemas,
        } = read_json(&source.join("manifest.json"))?;
        if version != FORMAT_VERSION {
            return Err(DbAdminError::Plan(format!(
                "Unsupported DDL directory format version {version}"
            )));
        }
        if !ddl.schemas.is_empty() {
            return Err(DbAdminError::Message(
                "A DDL directory manifest must store schemas as fragments",
            ));
        }
        let schema_directory = source.join("schemas");
        require_directory(&schema_directory)?;
        for name in schemas {
            let path = schema_directory.join(component(&name));
            require_directory(&path)?;
            let SchemaManifest {
                mut definition,
                tables,
                objects,
            } = read_json(&path.join("schema.json"))?;
            if !definition.tables.is_empty() || !definition.objects.is_empty() {
                return Err(DbAdminError::Message(
                    "A DDL schema manifest must store tables and objects as fragments",
                ));
            }
            definition.tables = read_fragments(&path.join("tables"), tables)?;
            definition.objects = read_fragments(&path.join("objects"), objects)?;
            ddl.schemas.insert(name, definition);
        }
        Ok(ddl)
    }
}

fn component(identity: &str) -> String {
    let prefix: String = identity
        .chars()
        .take(32)
        .map(|character| match character {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' => character,
            _ => '-',
        })
        .collect();
    format!("{prefix}-{}", hex::encode(Sha256::digest(identity)))
}

fn fragment_path(directory: &Path, identity: &str) -> PathBuf {
    directory.join(fragment_name(identity))
}

fn fragment_name(identity: &str) -> OsString {
    format!("{}.json", component(identity)).into()
}

fn managed_fragments<T>(definitions: &BTreeMap<String, T>) -> ManagedEntry {
    ManagedEntry::Directory(
        definitions
            .keys()
            .map(|name| (fragment_name(name), ManagedEntry::File))
            .collect(),
    )
}

fn write_fragments(
    path: &Path,
    fragments: &BTreeMap<String, impl Serialize>,
) -> Result<(), DbAdminError> {
    create_directory(path)?;
    for (name, definition) in fragments {
        directory::write_json(&fragment_path(path, name), definition)?;
    }
    sync_directory(path)
}

fn read_fragments<T: DeserializeOwned>(
    path: &Path,
    names: BTreeSet<String>,
) -> Result<BTreeMap<String, T>, DbAdminError> {
    require_directory(path)?;
    names
        .into_iter()
        .map(|name| {
            let definition = read_json(&fragment_path(path, &name))?;
            Ok((name, definition))
        })
        .collect()
}

fn create_directory(path: &Path) -> Result<(), DbAdminError> {
    directory::create_directory(path).map_err(|error| io_error(path, "create", &error))
}

fn sync_directory(path: &Path) -> Result<(), DbAdminError> {
    directory::sync_directory(path).map_err(|error| io_error(path, "sync", &error))
}

fn require_directory(path: &Path) -> Result<(), DbAdminError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error(path, "inspect", &error))?;
    if !metadata.is_dir() {
        return Err(DbAdminError::Plan(format!(
            "Expected a DDL directory at {}",
            path.display()
        )));
    }
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, DbAdminError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| io_error(path, "inspect", &error))?;
    if !metadata.is_file() {
        return Err(DbAdminError::Plan(format!(
            "Expected a regular DDL file at {}",
            path.display()
        )));
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| io_error(path, "read", &error))?;
    if !file
        .metadata()
        .map_err(|error| io_error(path, "inspect", &error))?
        .is_file()
    {
        return Err(DbAdminError::Plan(format!(
            "Expected a regular DDL file at {}",
            path.display()
        )));
    }
    serde_json::from_reader(BufReader::new(file)).map_err(|error| {
        DbAdminError::Plan(format!(
            "Invalid DDL JSON in {} at line {}, column {}",
            path.display(),
            error.line(),
            error.column()
        ))
    })
}

fn io_error(path: &Path, action: &str, error: &io::Error) -> DbAdminError {
    DbAdminError::Plan(format!(
        "Could not {action} DDL path {} ({error})",
        path.display()
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{sync::Barrier, thread};

    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("ddl-directory-test-{}", Uuid::new_v4()));
            create_directory(&path).unwrap();
            Self(path)
        }

        fn assert_single_export(&self) {
            let names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(names, [OsString::from("export")]);
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(schema: &str, table: &str) -> Ddl {
        serde_json::from_value(json!({
            "schemas": {(schema): {
                "tables": {(table): {"persistence": "p", "columns": []}},
                "objects": {}
            }}
        }))
        .unwrap()
    }

    #[test]
    fn preserves_ddl_fields_that_do_not_belong_to_individual_fragments() {
        let ddl: Ddl = serde_json::from_str(
            r#"{
                "schemas": {
                    "archive": {
                        "tables": {},
                        "objects": {},
                        "access": {"owner":"operator","comment":"Synthetic fixture","grants":[]}
                    }
                },
                "filters": {"schema": {"includes": ["archive"]}},
                "migrations": [{
                    "name":"remove-obsolete-column",
                    "schema":"archive",
                    "when":{"change":"remove-column","table":"samples","column":"obsolete"},
                    "before":["SELECT 1"],
                    "after":["SELECT 2"]
                }],
                "datasets": [{
                    "schema":"archive","table":"samples","key":["id"],
                    "rows":[{"id":1,"measure":9007199254740993.00000000001}]
                }],
                "event_triggers": {
                    "fixture": {
                        "event":"ddl_command_end",
                        "function":{"schema":"archive","name":"capture"},
                        "tags":["CREATE TABLE"],"mode":"disabled","comment":"Fixture"
                    }
                }
            }"#,
        )
        .unwrap();
        let destination =
            std::env::temp_dir().join(format!("ddl-directory-test-{}", Uuid::new_v4()));
        ddl.clone().write_directory(&destination).unwrap();
        let result = Ddl::read_directory(&destination);
        fs::remove_dir_all(&destination).unwrap();
        assert_eq!(result.unwrap(), ddl);
    }

    #[test]
    fn updates_owned_exports_and_refuses_foreign_contents() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        let first = snapshot("old schema", "table");
        let second = snapshot("new schema", "table");
        assert!(second.clone().update_directory(&destination).is_err());
        first.clone().write_directory(&destination).unwrap();
        let old_schema = destination.join("schemas").join(component("old schema"));
        let notes = old_schema.join("operator-notes.txt");
        fs::write(&notes, "keep this file").unwrap();

        let failure = second.clone().update_directory(&destination).unwrap_err();
        assert!(failure.to_string().contains("operator-notes.txt"));
        assert_eq!(fs::read_to_string(&notes).unwrap(), "keep this file");
        assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
        scratch.assert_single_export();

        fs::remove_file(notes).unwrap();
        second.clone().update_directory(&destination).unwrap();
        assert_eq!(Ddl::read_directory(&destination).unwrap(), second);
        assert!(!old_schema.exists());
        scratch.assert_single_export();
    }

    #[test]
    fn an_interrupted_update_rolls_back_without_removing_a_concurrent_foreign_file() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        let first = snapshot("existing", "table");
        let second = snapshot("replacement", "table");
        first.clone().write_directory(&destination).unwrap();
        let inspect =
            |path: &Path| Ddl::read_directory_unlocked(path).map(|ddl| ddl.managed_entries());

        let failure = directory::update(&destination, "DDL export", inspect, |staging| {
            second.clone().write_fragments_in(staging)?;
            Err(DbAdminError::Message(
                "fixture interrupted before publication",
            ))
        })
        .unwrap_err();
        assert!(failure.to_string().contains("fixture interrupted"));
        assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
        scratch.assert_single_export();

        // Simulate an editor which does not hold a DbAdmin lock and adds a
        // file after the initial ownership check but before the exchange.
        let notes = destination.join("late-notes.txt");
        let failure = directory::update(&destination, "DDL export", inspect, |staging| {
            second.write_fragments_in(staging)?;
            fs::write(&notes, "concurrent edit").unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(failure.to_string().contains("late-notes.txt"));
        assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
        assert_eq!(fs::read_to_string(notes).unwrap(), "concurrent edit");
        scratch.assert_single_export();
    }

    #[test]
    fn concurrent_updates_and_readers_observe_whole_generations() {
        let scratch = Scratch::new();
        let destination = scratch.0.join("export");
        let first = snapshot("first", "entries");
        let left = snapshot("left", "records");
        let right = snapshot("right", "rows");
        first.clone().write_directory(&destination).unwrap();
        let barrier = Barrier::new(3);

        thread::scope(|scope| {
            for new in [&left, &right] {
                let barrier = &barrier;
                let destination = &destination;
                scope.spawn(move || {
                    barrier.wait();
                    (*new).clone().update_directory(destination).unwrap();
                });
            }
            barrier.wait();
            for _ in 0..12 {
                let observed = Ddl::read_directory(&destination).unwrap();
                assert!(observed == first || observed == left || observed == right);
            }
        });

        let final_snapshot = Ddl::read_directory(&destination).unwrap();
        assert!(final_snapshot == left || final_snapshot == right);
        scratch.assert_single_export();
    }
}
