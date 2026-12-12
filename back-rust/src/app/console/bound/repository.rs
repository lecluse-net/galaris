//! Read-only Git discovery on the exact pinned SSH account.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::Serialize;
use ssh2::{ErrorCode, Session, Sftp};

use super::super::sftp::ReadError;
use super::{
    BoundConsole, CheckoutObservation, ConsoleError, fixed_probe, legacy_digest, quote,
    relative_to_home, sftp,
};
use serde_json::json;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_FILES: usize = 10_000;
const MAX_DEPTH: usize = 8;
const MAX_REPOSITORIES: usize = 100;

#[derive(Debug, Serialize, Default)]
pub(crate) struct RepositoryListing {
    pub(crate) paths: Vec<String>,
    pub(crate) truncated: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RepositoryTarget {
    pub(crate) checkout: CheckoutObservation,
    pub(crate) root_identity: String,
    pub(crate) git_identities: Vec<String>,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
}

impl BoundConsole {
    pub(crate) fn same_account(&self, other: &Self) -> bool {
        self.connection == other.connection && self.fingerprint == other.fingerprint
    }

    pub(crate) async fn list_repositories(&self) -> Result<RepositoryListing, ConsoleError> {
        sftp::with_session_for(
            self.credentials.clone(),
            DISCOVERY_TIMEOUT,
            |session, deadline| {
                let client = session
                    .sftp()
                    .map_err(|error| sftp::transport_error(&error))?;
                let home = sftp::home(session, &client, deadline)?;
                Ok(scan(session, &client, &home, deadline))
            },
        )
        .await
        .map_err(console_error)
    }

    pub(crate) async fn discover_repository(
        &self,
        path: String,
    ) -> Result<RepositoryTarget, ConsoleError> {
        if path.len() > 4096 || path.chars().any(char::is_control) || path.contains('\\') {
            return Err(ConsoleError::Configuration);
        }
        let fingerprint = self.fingerprint.clone();
        sftp::with_session_for(self.credentials.clone(), DISCOVERY_TIMEOUT, move |session, deadline| {
            let client = session.sftp().map_err(|error| sftp::transport_error(&error))?;
            let home = sftp::home(session,&client,deadline)?;
            let home = home.to_str().ok_or(ReadError::InvalidText)?;
            let requested = if path.starts_with('/') { PathBuf::from(&path) }
                else { Path::new(home).join(path.strip_prefix("~/").unwrap_or(&path)) };
            let candidate = under_home(session, &client, deadline, &requested, home)?;
            let (root, paths) = git_target(session,&client,deadline,home,&candidate)?;
            let identities = git_identities(session,deadline,&root,&paths)?;
            let (exit, details) = super::super::transport::fixed_command(session, deadline, &format!(
                "env -i PATH=/usr/bin:/bin LC_ALL=C git -C {} symbolic-ref --quiet --short HEAD 2>/dev/null; env -i PATH=/usr/bin:/bin LC_ALL=C git -C {} rev-parse --verify HEAD 2>/dev/null",
                quote(&root), quote(&root),
            ), 4096)?;
            let details: Vec<_> = details.lines().collect();
            let head = if exit == 0 { details.last().filter(|value| matches!(value.len(),40|64)
                && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).map(|value| (*value).to_owned()) }
                else { None };
            let branch = details.first().filter(|value| head.as_deref() != Some(**value)
                && !value.is_empty() && !value.chars().any(char::is_control)).map(|value| (*value).to_owned());
            let generation = legacy_digest(&json!([fingerprint,root,paths,identities]));
            let checkout = CheckoutObservation {
                home:home.into(), root, git_paths:paths, generation, connection_fingerprint:fingerprint,
            };
            checkout.verify(session,&client,deadline)?;
            let mut ids = identities.into_iter();
            let root_identity = ids.next().ok_or(ReadError::Changed)?;
            Ok(RepositoryTarget { checkout, root_identity, git_identities:ids.collect(), branch, head })
        }).await.map_err(console_error)
    }
}

fn scan(session: &Session, client: &Sftp, home: &Path, deadline: Instant) -> RepositoryListing {
    let mut result = RepositoryListing::default();
    let mut queue = VecDeque::from([(home.to_path_buf(), 0)]);
    let mut visited = 0;
    'scan: while let Some((directory, depth)) = queue.pop_front() {
        if deadline.saturating_duration_since(Instant::now()) <= Duration::from_millis(500) {
            result.truncated = true;
            break;
        }
        if sftp::check_realpath(session, client, &directory, deadline).is_err() {
            result.truncated = true;
            continue;
        }
        let Ok(mut handle) = client.opendir(&directory) else {
            result.truncated = true;
            continue;
        };
        loop {
            if deadline.saturating_duration_since(Instant::now()) <= Duration::from_millis(500)
                || sftp::set_timeout(session, deadline).is_err()
            {
                result.truncated = true;
                break 'scan;
            }
            let (name, stat) = match handle.readdir() {
                Ok(pair) => pair,
                Err(error) if error.code() == ErrorCode::Session(-16) => break,
                Err(_) => {
                    result.truncated = true;
                    break;
                }
            };
            if name == Path::new(".") || name == Path::new("..") {
                continue;
            }
            visited += 1;
            if visited > MAX_FILES {
                result.truncated = true;
                break 'scan;
            }
            let Some(name) = name.to_str() else {
                result.truncated = true;
                continue;
            };
            if name.contains(['/', '\\']) || !sftp::valid_relative(name) {
                result.truncated = true;
                continue;
            }
            if name == ".git" && (stat.is_dir() || stat.is_file()) {
                if directory != home
                    && let Some(root) = directory.strip_prefix(home).ok().and_then(Path::to_str)
                {
                    result.paths.push(root.into());
                    if result.paths.len() == MAX_REPOSITORIES {
                        result.truncated = true;
                        break 'scan;
                    }
                }
            } else if stat.is_dir()
                && !name.starts_with('.')
                && !matches!(name, "node_modules" | "__pycache__")
            {
                if depth == MAX_DEPTH {
                    result.truncated = true;
                } else {
                    queue.push_back((directory.join(name), depth + 1));
                }
            }
        }
    }
    result.paths.sort_unstable();
    result
}

fn under_home(
    session: &Session,
    client: &Sftp,
    deadline: Instant,
    path: &Path,
    home: &str,
) -> Result<String, ReadError> {
    let path_text = path.to_str().ok_or(ReadError::InvalidText)?;
    if path_text.chars().any(char::is_control)
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(ReadError::UnsafePath);
    }
    sftp::set_timeout(session, deadline)?;
    let actual = client
        .realpath(path)
        .map_err(|error| sftp::transport_error(&error))?;
    let actual = actual.to_str().ok_or(ReadError::InvalidText)?;
    relative_to_home(actual, home).ok_or(ReadError::UnsafePath)?;
    Ok(actual.into())
}

pub(super) fn git_target(
    session: &Session,
    client: &Sftp,
    deadline: Instant,
    home: &str,
    candidate: &str,
) -> Result<(String, Vec<String>), ReadError> {
    let output = fixed_probe(
        session,
        deadline,
        &format!(
            "env -i PATH=/usr/bin:/bin LC_ALL=C git -C {} rev-parse --path-format=absolute --show-toplevel --absolute-git-dir --git-common-dir",
            quote(candidate),
        ),
    )?;
    let [root, git, common] = output
        .lines()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| ReadError::Changed)?;
    let root = under_home(session, client, deadline, Path::new(root), home)?;
    let mut paths = vec![
        under_home(session, client, deadline, Path::new(git), home)?,
        under_home(session, client, deadline, Path::new(common), home)?,
    ];
    paths.sort_unstable();
    paths.dedup();
    Ok((root, paths))
}

pub(super) fn git_identities(
    session: &Session,
    deadline: Instant,
    root: &str,
    paths: &[String],
) -> Result<Vec<String>, ReadError> {
    let arguments = std::iter::once(root)
        .chain(paths.iter().map(String::as_str))
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ");
    let output = fixed_probe(
        session,
        deadline,
        &format!("env -i PATH=/usr/bin:/bin LC_ALL=C stat -Lc '%d:%i' -- {arguments}"),
    )?;
    let identities: Vec<_> = output.lines().map(str::to_owned).collect();
    if identities.len() != 1 + paths.len()
        || !identities.iter().all(|id| {
            id.split_once(':').is_some_and(|(dev, ino)| {
                [dev, ino]
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_digit()))
            })
        })
    {
        return Err(ReadError::Changed);
    }
    Ok(identities)
}

fn console_error(error: ReadError) -> ConsoleError {
    match error {
        ReadError::Changed | ReadError::UnsafePath => ConsoleError::Changed,
        ReadError::InvalidConfiguration => ConsoleError::Configuration,
        _ => ConsoleError::Transport,
    }
}
