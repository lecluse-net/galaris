//! The filesystem journal is compatible with the Python ownership reconciler.
//! A move is never inferred from filesystem presence: only a committed receipt
//! and the matching database identity determine whether it should be retained.
use std::{io::Write, os::unix::fs::DirBuilderExt};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    changes::{Change, directory_at, ensure_child},
    *,
};
use crate::app::skill::archives::Files;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::app::skill) enum Direction {
    #[default]
    Release,
    Assign,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Assign => "assign",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::app::skill) struct Marker {
    pub operation: Uuid,
    pub skill_id: i32,
    pub owner: i32,
    pub code: String,
    pub target_code: String,
    #[serde(default)]
    pub direction: Direction,
    #[serde(default)]
    pub source_owner: Option<i32>,
    digest: String,
}

impl Marker {
    pub fn new(
        operation: Uuid,
        skill_id: i32,
        owner: i32,
        code: String,
        target_code: String,
        direction: Direction,
        source_owner: Option<i32>,
    ) -> Self {
        Self {
            operation,
            skill_id,
            owner,
            code,
            target_code,
            direction,
            source_owner,
            digest: String::new(),
        }
    }

    pub fn original_owner(&self) -> Option<i32> {
        match self.direction {
            Direction::Release => Some(self.owner),
            Direction::Assign => self.source_owner,
        }
    }

    pub fn destination_owner(&self) -> Option<i32> {
        match self.direction {
            Direction::Release => None,
            Direction::Assign => Some(self.owner),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        let valid_identity = |code: &str, owner: Option<i32>| {
            valid_code(code)
                && owner.map_or_else(|| !system(code) && code != "personnal", |owner| owner > 0)
        };
        if self.skill_id <= 0
            || !valid_identity(&self.code, self.original_owner())
            || !valid_identity(&self.target_code, self.destination_owner())
            || self.original_owner() == self.destination_owner()
        {
            return Err(Error::Conflict(
                "L’opération historique contient une identité incohérente",
            ));
        }
        Ok(())
    }
}

fn pinned(dir: &File, child: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(child)
}

fn parent(root: &File, owner: Option<i32>, create: bool) -> Result<File, Error> {
    let open = |base: &File, child: &str| {
        if create {
            ensure_child(base, child)
        } else {
            open_beneath(base, child, true)
        }
    };
    match owner {
        None => Ok(root.try_clone()?),
        Some(owner) => open(&open(root, ".personal")?, &owner.to_string()),
    }
}

fn optional_directory(root: &File, name: &str) -> Result<Option<File>, Error> {
    match open_beneath(root, name, true) {
        Ok(file) => Ok(Some(file)),
        Err(Error::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

fn digest(files: &Files) -> String {
    let mut digest = Sha256::new();
    let mut entries: Vec<_> = files.iter().collect();
    // pathlib sorts by components, not by serialized paths.
    entries.sort_unstable_by(|(left, _), (right, _)| left.split('/').cmp(right.split('/')));
    for (name, bytes) in entries {
        digest.update(name.as_bytes());
        digest.update(hex::encode(Sha256::digest(bytes)).as_bytes());
    }
    hex::encode(digest.finalize())
}

fn read_marker(directory: &File) -> Result<Option<Marker>, Error> {
    match Package(directory.try_clone()?).read_limit("state.json", 16 * 1024) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::Conflict("État de transfert historique invalide")),
        Err(Error::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

fn store(name: &Path, data: &[u8]) -> Result<(), Error> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(name)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

impl Library {
    pub(in crate::app::skill) fn pending_ownership(&self) -> Result<Vec<Marker>, Error> {
        let root = match directory_at(&self.installed) {
            Ok(root) => root,
            Err(Error::Missing) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let Some(releases) = optional_directory(&root, ".staging/releases")? else {
            return Ok(Vec::new());
        };
        let mut operations = Vec::new();
        for (index, result) in fs::read_dir(pinned(&releases, ""))
            .map_err(Error::from)?
            .enumerate()
        {
            if index > 2_000 {
                return Err(Error::Conflict(
                    "Trop de transferts de compétence en attente",
                ));
            }
            let result = result?;
            let name = result
                .file_name()
                .into_string()
                .map_err(|_| Error::Conflict("Identifiant de transfert invalide"))?;
            let operation = Uuid::parse_str(&name)
                .map_err(|_| Error::Conflict("Identifiant de transfert invalide"))?;
            if operation.to_string() != name {
                return Err(Error::Conflict("Identifiant de transfert invalide"));
            }
            let directory = open_beneath(&releases, &name, true)?;
            match read_marker(&directory)? {
                Some(marker) => {
                    if marker.operation != operation
                        || marker.digest.len() != 64
                        || !marker.digest.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err(Error::Conflict(
                            "L’état du transfert ne correspond pas à son identifiant",
                        ));
                    }
                    marker.validate()?;
                    operations.push(marker);
                }
                None if optional_directory(&directory, "original")?.is_none() => {
                    fs::remove_dir_all(pinned(&releases, &name))?
                }
                None => {
                    return Err(Error::Conflict(
                        "Le transfert a des fichiers originaux mais pas d’état durable",
                    ));
                }
            }
        }
        operations.sort_unstable_by_key(|marker| marker.operation);
        Ok(operations)
    }

    pub(in crate::app::skill) fn prepare_ownership(
        &self,
        mut marker: Marker,
        mut files: Files,
        max_bytes: u64,
    ) -> Result<Marker, Error> {
        marker.validate()?;
        if marker.code != marker.target_code {
            let bytes = files
                .get("SKILL.md")
                .ok_or(Error::Invalid("SKILL.md absent"))?;
            let markdown = std::str::from_utf8(bytes)
                .map_err(|_| Error::Invalid("SKILL.md n’est pas UTF-8"))?;
            let text = crate::app::skill::metadata::rename_markdown(markdown, &marker.target_code)?;
            files.insert("SKILL.md".to_string(), text.into_bytes());
        }
        let bytes = files
            .get("SKILL.md")
            .ok_or(Error::Invalid("SKILL.md absent"))?;
        let content =
            std::str::from_utf8(bytes).map_err(|_| Error::Invalid("SKILL.md n’est pas UTF-8"))?;
        crate::app::skill::metadata::from_markdown(content, Some(&marker.target_code))?;
        if files.values().fold(0_u64, |total, bytes| {
            total.saturating_add(bytes.len() as u64)
        }) > max_bytes.min(MAX_EXPANDED)
        {
            return Err(Error::Invalid(
                "La compétence dépasse les limites de stockage",
            ));
        }
        marker.digest = digest(&files);
        let root = directory_at(&self.installed)?;
        let source = parent(&root, marker.original_owner(), false)?;
        let destination = parent(&root, marker.destination_owner(), true)?;
        if optional_directory(&destination, &marker.target_code)?.is_some() {
            return Err(Error::Conflict(
                "Le code de destination existe déjà sur disque",
            ));
        }
        let releases = ensure_child(&ensure_child(&root, ".staging")?, "releases")?;
        let name = marker.operation.to_string();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(pinned(&releases, &name))?;
        let directory = open_beneath(&releases, &name, true)?;
        let prepared = ensure_child(&directory, "prepared")?;
        for (path, data) in files {
            check_relative(&path)?;
            let target = pinned(&prepared, &path);
            fs::create_dir_all(
                target
                    .parent()
                    .ok_or(Error::Invalid("Chemin de fichier invalide"))?,
            )?;
            store(&target, &data)?;
            let mut current = target.parent();
            while let Some(parent) =
                current.filter(|parent| parent.starts_with(pinned(&prepared, "")))
            {
                File::open(parent)?.sync_all()?;
                current = parent.parent();
            }
        }
        prepared.sync_all()?;
        let serialized = serde_json::to_vec(&marker)
            .map_err(|_| Error::Conflict("État de transfert invalide"))?;
        store(&pinned(&directory, "state.pending"), &serialized)?;
        Change::rename(
            &directory,
            "state.pending",
            &directory,
            "state.json",
            libc::RENAME_NOREPLACE,
        )?;
        directory.sync_all()?;
        releases.sync_all()?;
        Change::rename(
            &source,
            &marker.code,
            &directory,
            "original",
            libc::RENAME_NOREPLACE,
        )?;
        source.sync_all()?;
        directory.sync_all()?;
        Change::rename(
            &directory,
            "prepared",
            &destination,
            &marker.target_code,
            libc::RENAME_NOREPLACE,
        )?;
        destination.sync_all()?;
        directory.sync_all()?;
        Ok(marker)
    }

    pub(in crate::app::skill) fn finalize_ownership(
        &self,
        marker: &Marker,
        committed: bool,
        deleted: bool,
    ) -> Result<(), Error> {
        marker.validate()?;
        let root = directory_at(&self.installed)?;
        let releases = open_beneath(&root, ".staging/releases", true)?;
        let name = marker.operation.to_string();
        let Some(directory) = optional_directory(&releases, &name)? else {
            return Ok(());
        };
        let destination = match parent(&root, marker.destination_owner(), false) {
            Ok(directory) => Some(directory),
            Err(Error::Missing) => None,
            Err(error) => return Err(error),
        };
        let target = if let Some(destination) = &destination {
            optional_directory(destination, &marker.target_code)?
        } else {
            None
        };
        if committed {
            if target.is_none() && !deleted {
                return Err(Error::Conflict(
                    "Le transfert validé n’a pas ses fichiers destination; originaux conservés",
                ));
            }
        } else {
            let source = parent(&root, marker.original_owner(), true)?;
            let original = optional_directory(&directory, "original")?;
            if original.is_some() && optional_directory(&source, &marker.code)?.is_some() {
                return Err(Error::Conflict(
                    "Le répertoire original a une autre identité; originaux conservés",
                ));
            }
            if let (Some(target), Some(destination)) = (target, destination) {
                if original.is_none()
                    || optional_directory(&directory, "prepared")?.is_some()
                    || digest(&Package(target).snapshot()?) != marker.digest
                {
                    return Err(Error::Conflict(
                        "Les fichiers destination ne sont pas ceux du transfert; originaux conservés",
                    ));
                }
                fs::remove_dir_all(pinned(&destination, &marker.target_code))?;
                destination.sync_all()?;
            }
            if original.is_some() {
                Change::rename(
                    &directory,
                    "original",
                    &source,
                    &marker.code,
                    libc::RENAME_NOREPLACE,
                )?;
                source.sync_all()?;
            }
        }
        fs::remove_dir_all(pinned(&releases, &name))?;
        releases.sync_all()?;
        Ok(())
    }
}
