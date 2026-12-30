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
#[path = "../tests/ddl/directory/mod.rs"]
mod tests;
