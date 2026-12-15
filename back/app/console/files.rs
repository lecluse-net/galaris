//! Home-scoped SFTP operations for an already selected, pinned Console account.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ssh2::{ErrorCode, FileStat, OpenFlags, OpenType, RenameFlags, Session, Sftp};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

use super::sftp::{self, ConsoleCredentials, ReadError};

mod rename;

const MAX_TREE_ENTRIES: usize = 10_000;
const MAX_TREE_DEPTH: usize = 64;
const MAX_CATALOGUE_METADATA_PATHS: usize = 1_000;
const MAX_MEDIA_CHECKSUM_PATHS: usize = 1_000;
// Matches the upper bound for a persisted harness attachment analysis.
const MEDIA_CHECKSUM_BYTE_BUDGET: u64 = 1_000 * 1024 * 1024;
const OPERATION_TIME: Duration = Duration::from_secs(60);
const CHUNK: usize = 64 * 1024;
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileError {
    Missing,
    PermissionDenied,
    Exists,
    WrongKind,
    AtomicReplaceUnavailable,
    InvalidCursor,
    /// Remote mutation may already have occurred. Inspect before retrying.
    Uncertain,
    Ssh(ReadError),
}

impl From<ReadError> for FileError {
    fn from(error: ReadError) -> Self {
        Self::Ssh(error)
    }
}
impl From<ssh2::Error> for FileError {
    fn from(error: ssh2::Error) -> Self {
        if sftp::missing(&error) {
            Self::Missing
        } else if error.code() == ErrorCode::SFTP(3) {
            Self::PermissionDenied
        } else {
            sftp::transport_error(&error).into()
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct FileEntry {
    pub(crate) path: String,
    pub(crate) is_dir: bool,
    pub(crate) size: u64,
    pub(crate) modified_at: String,
    pub(crate) mime_type: &'static str,
    pub(crate) sha256: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct FileListing {
    pub(crate) path: String,
    pub(crate) entries: Vec<FileEntry>,
    pub(crate) truncated: bool,
    pub(crate) next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FileText {
    path: String,
    content: String,
    start: usize,
    end: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct FileMutation {
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) source: String,
    pub(crate) state: &'static str,
}

/// An agent's authorized connection is fixed before the first path operation.
/// The file provider never accepts host details or credentials from a caller.
#[derive(PartialEq, Eq)]
pub(crate) struct ConsoleFiles(pub(super) ConsoleCredentials);

impl ConsoleFiles {
    pub(crate) async fn open_for_agent(
        db: &mut sqlx::PgConnection,
        agent: i32,
        encryption: Option<&crate::core::params::crypto::Encryption>,
        lock: bool,
    ) -> Result<Option<(i32, Self, String)>, sqlx::Error> {
        use crate::app::connection::runtime;
        let Some(id) = runtime::select_console_account(db, agent, lock).await? else {
            return Ok(None);
        };
        let Some(values) = runtime::values_for_active_console(db, id, agent).await? else {
            return Ok(None);
        };
        let Ok(credentials) = super::transport::credentials(&values, encryption) else {
            return Ok(None);
        };
        let indexing = values
            .effective_value("services.fileindexing", encryption)
            .ok()
            .flatten()
            .filter(|value| value == "known_uris")
            .unwrap_or_else(|| "excluded".to_owned());
        Ok(Some((id, Self(credentials), indexing)))
    }

    pub(crate) fn storage_path_label(&self) -> String {
        format!(
            "ssh://{}@{}:{}/~",
            self.0.username, self.0.host, self.0.port
        )
    }

    async fn operate<T: Send + 'static>(
        &self,
        use_files: impl FnOnce(Files<'_>) -> Result<T, FileError> + Send + 'static,
    ) -> Result<T, FileError> {
        sftp::with_session_for(self.0.clone(), OPERATION_TIME, move |session, deadline| {
            let client = session
                .sftp()
                .map_err(|error| sftp::transport_error(&error))?;
            let home = sftp::home(session, &client, deadline)?;
            Ok(use_files(Files {
                session,
                client,
                home,
                deadline,
            }))
        })
        .await?
    }

    pub(crate) async fn normalize_resource_path(
        &self,
        path: String,
        allow_root: bool,
    ) -> Result<String, FileError> {
        self.operate(move |files| files.relative(&files.destination_path(&path, allow_root)?))
            .await
    }

    pub(crate) async fn download_to<W: Write + Send + 'static>(
        &self,
        path: String,
        mut output: W,
        offset: u64,
        length: Option<u64>,
        limit: u64,
        require_exact: bool,
    ) -> Result<(W, u64), FileError> {
        self.operate(move |files| {
            let mut input = files.open(&path, require_exact)?;
            let available = input.stat()?.size.ok_or(ReadError::Changed)?;
            let size = length.unwrap_or_else(|| available.saturating_sub(offset));
            if size > limit {
                return Err(ReadError::TooLarge.into());
            }
            if length.is_some() && offset.checked_add(size).is_none_or(|end| end > available) {
                return Err(ReadError::Changed.into());
            }
            input
                .seek(SeekFrom::Start(offset))
                .map_err(|_| ReadError::Transport)?;
            let copied = files.copy(&mut input.take(size), &mut output, limit)?;
            if copied != size {
                return Err(ReadError::Changed.into());
            }
            Ok((output, copied))
        })
        .await
    }

    pub(crate) async fn upload_from(
        &self,
        path: String,
        input: impl Read + Send + 'static,
        limit: u64,
        replace: bool,
    ) -> Result<FileMutation, FileError> {
        self.operate(move |files| files.upload(&path, input, limit, replace))
            .await
    }

    pub(crate) async fn file_list(
        &self,
        path: String,
        recursive: bool,
        limit: usize,
        cursor: Option<String>,
    ) -> Result<FileListing, FileError> {
        self.operate(move |files| files.list(&path, recursive, limit, cursor.as_deref()))
            .await
    }

    pub(crate) async fn file_info(
        &self,
        path: String,
        include_sha256: bool,
        limit: u64,
    ) -> Result<FileEntry, FileError> {
        self.operate(move |files| {
            let mut entry = files.metadata(&path)?;
            if include_sha256 && !entry.is_dir {
                let mut hash = Sha256::new();
                let mut source = files.open(&path, false)?;
                let size = files.copy(&mut source, &mut hash, limit)?;
                if size != entry.size {
                    return Err(ReadError::Changed.into());
                }
                entry.sha256 = hex::encode(hash.finalize());
            }
            Ok(entry)
        })
        .await
    }

    /// Fetch metadata in input order using one authenticated session and operation deadline.
    pub(crate) async fn catalogue_file_infos(
        &self,
        paths: Vec<String>,
    ) -> Result<Vec<Result<FileEntry, FileError>>, FileError> {
        if paths.len() > MAX_CATALOGUE_METADATA_PATHS {
            return Err(ReadError::TooLarge.into());
        }
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.operate(move |files| Ok(paths.iter().map(|path| files.metadata(path)).collect()))
            .await
    }

    /// Hash files in one pinned session. The deadline and byte budget belong to
    /// the whole batch, including incomplete reads. Results are in input order.
    pub(crate) async fn media_file_checksums(
        &self,
        paths: Vec<String>,
    ) -> Result<Vec<Result<String, FileError>>, FileError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        self.operate(move |files| {
            let mut remaining = MEDIA_CHECKSUM_BYTE_BUDGET;
            Ok(paths
                .iter()
                .enumerate()
                .map(|(index, path)| {
                    if index < MAX_MEDIA_CHECKSUM_PATHS {
                        files.media_checksum(path, &mut remaining)
                    } else {
                        Err(ReadError::TooLarge.into())
                    }
                })
                .collect())
        })
        .await
    }

    pub(crate) async fn file_read_text(
        &self,
        path: String,
        start: usize,
        max_chars: usize,
    ) -> Result<FileText, FileError> {
        self.operate(move |files| {
            let mut bytes = Vec::new();
            let mut source = files.open(&path, false)?;
            files.copy(&mut source, &mut bytes, MAX_TEXT_BYTES)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| ReadError::InvalidText)?;
            let mut content = String::new();
            let mut total = 0;
            let upper = start.saturating_add(max_chars);
            for (position, character) in text.chars().enumerate() {
                if (start..upper).contains(&position) {
                    content.push(character);
                }
                total += 1;
            }
            let end = start.saturating_add(content.chars().count());
            let path = files.relative(&files.destination_path(&path, false)?)?;
            Ok(FileText {
                path,
                content,
                start,
                end,
                total,
            })
        })
        .await
    }

    pub(crate) async fn file_write_text(
        &self,
        path: String,
        text: String,
        overwrite: bool,
    ) -> Result<FileMutation, FileError> {
        let size = text.chars().count() as u64;
        let mut result = self
            .upload_from(
                path,
                std::io::Cursor::new(text.into_bytes()),
                MAX_TEXT_BYTES,
                overwrite,
            )
            .await?;
        result.size = size;
        Ok(result)
    }

    pub(crate) async fn file_append_text(
        &self,
        path: String,
        text: String,
    ) -> Result<FileMutation, FileError> {
        self.operate(move |files| {
            if text.len() as u64 > MAX_TEXT_BYTES {
                return Err(ReadError::TooLarge.into());
            }
            let absolute = files.prepare(&path)?;
            let mut file = files.client.open_mode(
                &absolute,
                OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE,
                0o600,
                OpenType::File,
            )?;
            files.tick()?;
            if !file.stat()?.is_file() {
                return Err(FileError::WrongKind);
            }
            sftp::check_realpath(files.session, &files.client, &absolute, files.deadline)?;
            file.write_all(text.as_bytes())
                .map_err(|_| FileError::Uncertain)?;
            file.close().map_err(|_| FileError::Uncertain)?;
            files.mutation(&absolute, text.chars().count() as u64, "", "appended")
        })
        .await
    }

    pub(crate) async fn file_copy(
        &self,
        source: String,
        destination: String,
        limit: u64,
    ) -> Result<FileMutation, FileError> {
        self.operate(move |files| {
            let (absolute, _) = files.resolve(&source, false)?;
            let input = files.open(&source, false)?;
            let mut result = files.upload(&destination, input, limit, true)?;
            result.source = files.relative(&absolute)?;
            result.state = "copied";
            Ok(result)
        })
        .await
    }

    pub(crate) async fn file_move(
        &self,
        source: String,
        destination: String,
        overwrite: bool,
    ) -> Result<FileMutation, FileError> {
        self.operate(move |files| {
            let (absolute, stat) = files.resolve(&source, true)?;
            if absolute == files.home {
                return Err(ReadError::UnsafePath.into());
            }
            let target = files.prepare(&destination)?;
            if target == absolute || target.starts_with(&absolute) {
                return Err(ReadError::UnsafePath.into());
            }
            files.rename(&absolute, &target, overwrite)?;
            files.mutation(
                &target,
                stat.size.unwrap_or_default(),
                &files.relative(&absolute)?,
                "moved",
            )
        })
        .await
    }

    pub(crate) async fn file_delete(&self, path: String) -> Result<FileMutation, FileError> {
        self.operate(move |files| {
            let (absolute, stat) = files.resolve(&path, true)?;
            if !stat.is_file() {
                return Err(FileError::WrongKind);
            }
            files.tick()?;
            files
                .client
                .unlink(&absolute)
                .map_err(|_| FileError::Uncertain)?;
            files.mutation(&absolute, stat.size.unwrap_or_default(), "", "deleted")
        })
        .await
    }

    pub(crate) async fn resource_delete_collection(
        &self,
        path: String,
    ) -> Result<FileMutation, FileError> {
        self.operate(move |files| files.delete_tree(&path)).await
    }
}

struct Files<'a> {
    session: &'a Session,
    client: Sftp,
    home: PathBuf,
    deadline: Instant,
}

impl Files<'_> {
    fn tick(&self) -> Result<(), FileError> {
        Ok(sftp::set_timeout(self.session, self.deadline)?)
    }

    fn relative(&self, absolute: &Path) -> Result<String, FileError> {
        let suffix = absolute
            .strip_prefix(&self.home)
            .map_err(|_| ReadError::UnsafePath)?;
        let locator = suffix.to_str().ok_or(ReadError::InvalidText)?;
        if locator.is_empty() {
            return Ok(".".into());
        }
        if !sftp::valid_relative(locator) {
            return Err(ReadError::InvalidLocator.into());
        }
        Ok(locator.to_owned())
    }

    fn destination_path(&self, path: &str, allow_root: bool) -> Result<PathBuf, FileError> {
        if path.len() > 4096 || path.contains(['\\', '\0']) {
            return Err(ReadError::InvalidLocator.into());
        }
        let mut selected = self.home.clone();
        let relative = match path {
            "" | "." | "~" => "",
            candidate if candidate.starts_with('/') => Path::new(candidate)
                .strip_prefix(&self.home)
                .map_err(|_| ReadError::UnsafePath)?
                .to_str()
                .ok_or(ReadError::InvalidText)?,
            candidate => {
                let root = self
                    .home
                    .to_str()
                    .ok_or(ReadError::InvalidText)?
                    .trim_start_matches('/');
                if !root.is_empty() && candidate == root {
                    ""
                } else if !root.is_empty()
                    && let Some(rest) = candidate
                        .strip_prefix(root)
                        .and_then(|tail| tail.strip_prefix('/'))
                {
                    rest
                } else {
                    candidate.strip_prefix("~/").unwrap_or(candidate)
                }
            }
        };
        for part in relative
            .split('/')
            .filter(|part| !matches!(*part, "" | "."))
        {
            if part == ".." || !sftp::valid_relative(part) {
                return Err(ReadError::UnsafePath.into());
            }
            selected.push(part);
        }
        if selected == self.home && !allow_root {
            return Err(ReadError::UnsafePath.into());
        }
        Ok(selected)
    }

    fn resolve(&self, path: &str, exact: bool) -> Result<(PathBuf, FileStat), FileError> {
        let candidate = self.destination_path(path, true)?;
        self.tick()?;
        let actual = self.client.realpath(&candidate)?;
        self.relative(&actual)?;
        if exact && actual != candidate {
            return Err(ReadError::UnsafePath.into());
        }
        self.tick()?;
        let stat = self.client.lstat(&actual)?;
        if !stat.is_file() && !stat.is_dir() {
            return Err(FileError::WrongKind);
        }
        Ok((actual, stat))
    }

    fn prepare(&self, path: &str) -> Result<PathBuf, FileError> {
        let target = self.destination_path(path, false)?;
        let parent = target.parent().ok_or(ReadError::UnsafePath)?;
        let mut current = self.home.clone();
        for part in parent
            .strip_prefix(&self.home)
            .map_err(|_| ReadError::UnsafePath)?
            .components()
        {
            current.push(part);
            self.tick()?;
            let stat = match self.client.lstat(&current) {
                Ok(stat) => stat,
                Err(error) if sftp::missing(&error) => {
                    self.client.mkdir(&current, 0o700)?;
                    self.client.lstat(&current)?
                }
                Err(error) => return Err(error.into()),
            };
            if !stat.is_dir() {
                return Err(FileError::WrongKind);
            }
            sftp::check_realpath(self.session, &self.client, &current, self.deadline)?;
        }
        self.tick()?;
        match self.client.lstat(&target) {
            Ok(stat) if !stat.is_file() && !stat.is_dir() => return Err(FileError::WrongKind),
            Ok(_) => sftp::check_realpath(self.session, &self.client, &target, self.deadline)?,
            Err(error) if sftp::missing(&error) => (),
            Err(error) => return Err(error.into()),
        }
        Ok(target)
    }

    fn open(&self, path: &str, exact: bool) -> Result<ssh2::File, FileError> {
        let (resolved, expected) = self.resolve(path, exact)?;
        if !expected.is_file() {
            return Err(FileError::WrongKind);
        }
        self.tick()?;
        let mut file = self.client.open(&resolved)?;
        let opened = file.stat()?;
        if !opened.is_file() || opened.size != expected.size || opened.mtime != expected.mtime {
            return Err(ReadError::Changed.into());
        }
        sftp::check_realpath(self.session, &self.client, &resolved, self.deadline)?;
        Ok(file)
    }

    fn media_checksum(&self, path: &str, remaining: &mut u64) -> Result<String, FileError> {
        let (resolved, initial) = self.resolve(path, false)?;
        if !initial.is_file() {
            return Err(FileError::WrongKind);
        }
        let size = initial.size.ok_or(ReadError::Changed)?;
        // Reserve even if the transfer fails. Read at most one extra byte to
        // detect growth without allowing one path to use the next one's budget.
        *remaining = remaining.checked_sub(size).ok_or(ReadError::TooLarge)?;
        self.tick()?;
        let mut source = self.client.open(&resolved)?;
        let same_version = |stat: &FileStat| {
            stat.is_file()
                && stat.size == initial.size
                && stat.mtime == initial.mtime
                && stat.perm == initial.perm
                && stat.uid == initial.uid
                && stat.gid == initial.gid
        };
        self.tick()?;
        if !same_version(&source.stat()?) {
            return Err(ReadError::Changed.into());
        }
        self.tick()?;
        if self.client.realpath(&resolved)? != resolved {
            return Err(ReadError::UnsafePath.into());
        }
        let mut hash = Sha256::new();
        let copied = match self.copy(&mut (&mut source).take(size + 1), &mut hash, size) {
            Err(FileError::Ssh(ReadError::TooLarge)) => return Err(ReadError::Changed.into()),
            result => result?,
        };
        self.tick()?;
        let finished = source.stat()?;
        let (current_path, current) = self.resolve(path, false)?;
        if copied != size
            || current_path != resolved
            || !same_version(&finished)
            || !same_version(&current)
        {
            return Err(ReadError::Changed.into());
        }
        Ok(hex::encode(hash.finalize()))
    }

    fn copy(
        &self,
        input: &mut impl Read,
        output: &mut impl Write,
        limit: u64,
    ) -> Result<u64, FileError> {
        let mut scratch = vec![0; CHUNK];
        let mut total = 0_u64;
        loop {
            self.tick()?;
            let count = input.read(&mut scratch).map_err(|error| match error.kind() {
                std::io::ErrorKind::PermissionDenied => FileError::PermissionDenied,
                _ => ReadError::Transport.into(),
            })?;
            if count == 0 {
                return Ok(total);
            }
            total = total
                .checked_add(count as u64)
                .filter(|n| *n <= limit)
                .ok_or(ReadError::TooLarge)?;
            output
                .write_all(&scratch[..count])
                .map_err(|_| ReadError::Transport)?;
        }
    }

    fn rename(&self, source: &Path, target: &Path, replace: bool) -> Result<(), FileError> {
        self.tick()?;
        if replace {
            match rename::replace(self.session, self.deadline, source, target) {
                Err(FileError::AtomicReplaceUnavailable) => (),
                result => return result,
            }
        }
        match self.client.lstat(target) {
            Ok(_) => {
                return Err(if replace {
                    FileError::AtomicReplaceUnavailable
                } else {
                    FileError::Exists
                });
            }
            Err(error) if sftp::missing(&error) => (),
            Err(error) => return Err(error.into()),
        }
        // SFTP v3 no-clobber rename remains safe if another writer creates the target.
        self.client
            .rename(source, target, Some(RenameFlags::empty()))
            .map_err(|_| FileError::Uncertain)?;
        Ok(())
    }

    fn upload(
        &self,
        path: &str,
        mut input: impl Read,
        limit: u64,
        replace: bool,
    ) -> Result<FileMutation, FileError> {
        let target = self.prepare(path)?;
        let staging = target.with_file_name(format!(".galaris-part-{}", Uuid::new_v4().simple()));
        self.tick()?;
        let output = self.client.open_mode(
            &staging,
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUSIVE,
            0o600,
            OpenType::File,
        )?;
        let result = (|| {
            let mut output = output;
            let size = self.copy(&mut input, &mut output, limit)?;
            output.close()?;
            self.rename(&staging, &target, replace)?;
            self.mutation(&target, size, "", "written")
        })();
        if result.is_err()
            && self.tick().is_ok()
            && let Err(error) = self.client.unlink(&staging)
            && !sftp::missing(&error)
        {
            tracing::warn!("Could not remove a partial Console file upload");
            return Err(FileError::Uncertain);
        }
        result
    }

    fn children(
        &self,
        path: &Path,
        listing: bool,
        mut add: impl FnMut(&Path, FileStat) -> Result<bool, FileError>,
    ) -> Result<(), FileError> {
        self.tick()?;
        sftp::check_realpath(self.session, &self.client, path, self.deadline)?;
        let mut handle = self.client.opendir(path)?;
        loop {
            self.tick()?;
            let (name, stat) = match handle.readdir() {
                Ok(entry) => entry,
                // Documented ssh2-rs end-of-directory code (LIBSSH2_ERROR_FILE).
                Err(error) if error.code() == ErrorCode::Session(-16) => break,
                Err(error) => return Err(error.into()),
            };
            // A listing can omit names that cannot round-trip through console://.
            // Recursive deletion must account for every child before any mutation.
            let Some(name) = name.to_str() else {
                if listing {
                    continue;
                }
                return Err(ReadError::InvalidText.into());
            };
            if matches!(name, "." | "..") {
                continue;
            }
            if name.contains('/') {
                return Err(ReadError::UnsafePath.into());
            }
            if name.contains('\\') || !sftp::valid_relative(name) {
                if listing {
                    continue;
                }
                return Err(ReadError::UnsafePath.into());
            }
            if !add(&path.join(name), stat)? {
                break;
            }
        }
        Ok(())
    }

    fn list(
        &self,
        path: &str,
        recursive: bool,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<FileListing, FileError> {
        if !(1..=MAX_TREE_ENTRIES).contains(&limit) || recursive && cursor.is_some() {
            return Err(FileError::InvalidCursor);
        }
        let (base, stat) = self.resolve(path, false)?;
        let path = self.relative(&base)?;
        let binding = hex::encode(Sha256::digest(base.to_str().ok_or(ReadError::InvalidText)?));
        let after = if let Some(cursor) = cursor {
            if cursor.len() > 8192 {
                return Err(FileError::InvalidCursor);
            }
            let (previous, after): (String, String) =
                serde_json::from_str(cursor).map_err(|_| FileError::InvalidCursor)?;
            if previous != binding || !sftp::valid_relative(&after) {
                return Err(FileError::InvalidCursor);
            }
            after
        } else {
            String::new()
        };
        if !stat.is_dir() {
            return Ok(FileListing {
                path,
                entries: vec![self.entry(&base, &stat)?],
                truncated: false,
                next_cursor: None,
            });
        }
        let mut nodes = VecDeque::from([base]);
        let mut selected = BTreeMap::new();
        let mut truncated = false;
        while let Some(node) = nodes.pop_front() {
            self.children(&node, true, |child, listed| {
                if !listed.is_file() && !listed.is_dir() {
                    return Ok(true);
                }
                self.tick()?;
                let stat = match self.client.lstat(child) {
                    Ok(stat) => stat,
                    Err(error) if sftp::missing(&error) => return Ok(true),
                    Err(error) => return Err(error.into()),
                };
                if !stat.is_file() && !stat.is_dir() {
                    return Ok(true);
                }
                sftp::check_realpath(self.session, &self.client, child, self.deadline)?;
                let entry = self.entry(child, &stat)?;
                if entry.path <= after {
                    return Ok(true);
                }
                if recursive && stat.is_dir() {
                    nodes.push_back(child.to_owned());
                }
                selected.insert(entry.path.clone(), entry);
                if selected.len() > limit {
                    truncated = true;
                    selected.pop_last();
                    if recursive {
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
            if truncated && recursive {
                break;
            }
        }
        let entries: Vec<_> = selected.into_values().collect();
        let next_cursor = if truncated && !recursive {
            entries
                .last()
                .map(|last| serde_json::json!([binding, last.path]).to_string())
        } else {
            None
        };
        Ok(FileListing {
            path,
            entries,
            truncated,
            next_cursor,
        })
    }

    fn metadata(&self, path: &str) -> Result<FileEntry, FileError> {
        let (absolute, stat) = self.resolve(path, false)?;
        self.entry(&absolute, &stat)
    }

    fn entry(&self, candidate: &Path, stat: &FileStat) -> Result<FileEntry, FileError> {
        let path = self.relative(candidate)?;
        let mime_type = match candidate
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("txt" | "log") => "text/plain",
            Some("md") => "text/markdown",
            Some("json") => "application/json",
            Some("html" | "htm") => "text/html",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("svg") => "image/svg+xml",
            Some("pdf") => "application/pdf",
            _ => "application/octet-stream",
        };
        let modified_at = stat
            .mtime
            .and_then(|time| i64::try_from(time).ok())
            .and_then(|time| DateTime::<Utc>::from_timestamp(time, 0))
            .map(|time| time.to_rfc3339())
            .unwrap_or_default();
        Ok(FileEntry {
            path,
            is_dir: stat.is_dir(),
            size: if stat.is_dir() {
                0
            } else {
                stat.size.unwrap_or_default()
            },
            modified_at,
            mime_type,
            sha256: String::new(),
        })
    }

    fn mutation(
        &self,
        path: &Path,
        size: u64,
        source: &str,
        state: &'static str,
    ) -> Result<FileMutation, FileError> {
        Ok(FileMutation {
            path: self.relative(path)?,
            size,
            source: source.to_owned(),
            state,
        })
    }

    fn delete_tree(&self, path: &str) -> Result<FileMutation, FileError> {
        let (root, stat) = self.resolve(path, true)?;
        if root == self.home {
            return Err(ReadError::UnsafePath.into());
        }
        if !stat.is_dir() {
            return Err(FileError::WrongKind);
        }
        let mut todo = vec![(root.clone(), 0)];
        let mut entries = Vec::new();
        while let Some((entry, depth)) = todo.pop() {
            if depth > MAX_TREE_DEPTH || entries.len() >= MAX_TREE_ENTRIES {
                return Err(ReadError::TooLarge.into());
            }
            let (_, stat) = self.resolve(entry.to_str().ok_or(ReadError::InvalidText)?, true)?;
            if stat.is_dir() {
                self.children(&entry, false, |child, _| {
                    if entries.len() + todo.len() + 1 >= MAX_TREE_ENTRIES {
                        return Err(ReadError::TooLarge.into());
                    }
                    todo.push((child.to_owned(), depth + 1));
                    Ok(true)
                })?;
            }
            entries.push((entry, stat.is_dir()));
        }
        for (entry, directory) in entries.into_iter().rev() {
            let (_, stat) = self
                .resolve(entry.to_str().ok_or(ReadError::InvalidText)?, true)
                .map_err(|_| FileError::Uncertain)?;
            if stat.is_dir() != directory {
                return Err(FileError::Uncertain);
            }
            self.tick().map_err(|_| FileError::Uncertain)?;
            let removed = if directory {
                self.client.rmdir(&entry)
            } else {
                self.client.unlink(&entry)
            };
            removed.map_err(|_| FileError::Uncertain)?;
        }
        self.mutation(&root, 0, "", "deleted")
    }
}

#[cfg(test)]
mod tests;
