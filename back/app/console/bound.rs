//! Resolve a Code checkout against the original Console account and the live
//! Git directory identities. No repository path or command is supplied by Claude.

use std::{fmt::Write as _, io::Read, path::Path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use ssh2::{ExtendedData, Session, Sftp};

use crate::{
    app::connection::runtime::{self, ConnectionValues},
    core::crypto::Encryption,
};

use super::sftp::{self, ConsoleCredentials, ReadError};

mod command;
pub(crate) use command::{CommandError, CommandPlan, CommandRequest};
mod receipts;
mod probe;
#[cfg(test)]
#[path = "tests/support/bound/fixture.rs"]
pub(crate) mod fixture;
pub(crate) use probe::Probe;
mod repository;
#[cfg(test)]
use receipts::TerminalState;
pub(crate) use repository::{RepositoryListing, RepositoryTarget};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConsoleError {
    Unavailable,
    Configuration,
    Changed,
    Transport,
    Storage,
}

pub(crate) struct BoundConsole {
    connection: i32,
    credentials: ConsoleCredentials,
    legacy_editor: Option<(u16, String)>,
    fingerprint: String,
    command_timeout: std::time::Duration,
}

/// One transaction-local selection for consumers that need both the owner
/// and the effective Console parameters. Never keep this across operations.
pub(crate) struct SelectedConsole {
    pub(crate) id: i32,
    pub(crate) owner: i32,
    values: ConnectionValues,
}

impl SelectedConsole {
    pub(crate) async fn for_agent(
        db: &mut PgConnection,
        agent: i32,
        lock: bool,
    ) -> Result<Option<Self>, sqlx::Error> {
        Ok(runtime::selected_console(db, agent, lock).await?
            .map(|(id, owner, values)| Self { id, owner, values }))
    }

    pub(crate) fn bind(self, encryption: &Encryption) -> Result<BoundConsole, ConsoleError> {
        BoundConsole::from_values(self.id, &self.values, encryption)
    }

    pub(crate) fn files(&self, encryption: Option<&Encryption>) -> Option<(super::ConsoleFiles, String)> {
        let credentials = super::transport::credentials(&self.values, encryption).ok()?;
        let indexing = self.values
            .effective_value("services.fileindexing", encryption)
            .ok()
            .flatten()
            .filter(|value| value == "known_uris")
            .unwrap_or_else(|| "excluded".to_owned());
        Some((super::ConsoleFiles(credentials), indexing))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CheckoutObservation {
    pub(crate) home: String,
    pub(crate) root: String,
    pub(crate) git_paths: Vec<String>,
    pub(crate) generation: String,
    pub(crate) connection_fingerprint: String,
}

impl BoundConsole {
    pub(crate) async fn installation(
        &self,
        db: &mut PgConnection,
        encryption: Option<&Encryption>,
    ) -> Result<Option<super::native::Installation>, crate::core::http::ApiError> {
        super::native::active_in(db, self.connection, &self.credentials, encryption).await
    }

    pub(crate) fn ssh_credentials(&self) -> &ConsoleCredentials {
        &self.credentials
    }

    pub(crate) fn legacy_runtime(&self) -> Option<&(u16, String)> {
        self.legacy_editor.as_ref()
    }

    pub(crate) fn embedded(&self) -> bool {
        self.credentials.host == "ssh-executor"
    }

    pub(crate) async fn resolve(
        db: &mut PgConnection,
        connection: i32,
        agent: i32,
        encryption: &Encryption,
    ) -> Result<Self, ConsoleError> {
        let params = runtime::values_for_active_console(db, connection, agent)
            .await
            .map_err(|_| ConsoleError::Storage)?
            .ok_or(ConsoleError::Unavailable)?;
        Self::from_values(connection, &params, encryption)
    }

    fn from_values(
        connection: i32,
        params: &ConnectionValues,
        encryption: &Encryption,
    ) -> Result<Self, ConsoleError> {
        Self::from_parameters(connection, |name| {
            params
                .effective_value(name, Some(encryption))
                .map_err(|_| ConsoleError::Configuration)
        })
    }

    fn from_parameters(
        connection: i32,
        get: impl Fn(&str) -> Result<Option<String>, ConsoleError>,
    ) -> Result<Self, ConsoleError> {
        let required = |name| {
            get(name)?
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .ok_or(ConsoleError::Configuration)
        };
        let optional = |name| -> Result<Option<String>, ConsoleError> {
            Ok(get(name)?.filter(|value| !value.is_empty()))
        };
        let port = bounded_number(optional("port")?, 22.0, 1.0, 65_535.0)? as u16;
        let runtime_port = optional("code_runtime_port")?
            .map(|value| {
                value
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or(ConsoleError::Configuration)
            })
            .transpose()?;
        let runtime_token = optional("code_runtime_token")?;
        let connect_timeout = timeout_value(optional("connect_timeout_s")?, 10.0)?;
        let command_timeout = timeout_value(optional("command_timeout_s")?, 300.0)?;
        let credentials = ConsoleCredentials {
            connect_timeout: Some(std::time::Duration::from_secs_f64(connect_timeout)),
            host: required("host")?,
            port,
            username: required("username")?,
            private_key: required("private_key")?,
            passphrase: optional("private_key_passphrase")?,
            known_host_key: required("known_host_key")?,
        };

        // Existing Code rows were registered by Python. Preserve its generation
        // format, including SecretStr masks and the separate original secrets.
        let fingerprint = legacy_digest(&json!({
            "config": {
                "code_runtime_port": runtime_port,
                "code_runtime_token": runtime_token.as_ref().map(|_| "**********"),
                "command_timeout_s": command_timeout,
                "connect_timeout_s": connect_timeout,
                "connection_id": connection,
                "host": credentials.host,
                "known_host_key": credentials.known_host_key,
                "port": port,
                "private_key": "**********",
                "private_key_passphrase": credentials.passphrase.as_ref().map(|_| "**********"),
                "username": credentials.username,
            },
            "key": credentials.private_key,
            "passphrase": credentials.passphrase,
            "runtime": runtime_token,
        }));
        Ok(Self {
            connection,
            credentials,
            legacy_editor: runtime_port.zip(runtime_token),
            fingerprint,
            command_timeout: std::time::Duration::from_secs_f64(command_timeout),
        })
    }

    pub(crate) fn matches(&self, checkout: &CheckoutObservation) -> bool {
        self.matches_fingerprint(&checkout.connection_fingerprint)
    }

    pub(crate) fn matches_fingerprint(&self, expected: &str) -> bool {
        self.fingerprint == expected
    }

    #[cfg(test)]
    pub(crate) fn fixture_registration(
        &self,
        root: &str,
        paths: &[&str],
        identities: &[&str],
    ) -> (String, String) {
        (
            self.fingerprint.clone(),
            legacy_digest(&json!([self.fingerprint, root, paths, identities])),
        )
    }

    pub(crate) async fn read_checkout_note(
        self,
        checkout: CheckoutObservation,
    ) -> Result<Option<String>, ConsoleError> {
        if !self.matches(&checkout) {
            return Err(ConsoleError::Changed);
        }
        // Validate the stored paths before they can become an SSH probe argument.
        let relative = checkout.relative_root().ok_or(ConsoleError::Changed)?;
        let locator = format!("{relative}/CLAUDE.md");
        if !sftp::valid_relative(&locator) {
            return Err(ConsoleError::Changed);
        }
        sftp::with_session(self.credentials, move |session, deadline| {
            let sftp = session.sftp().map_err(|e| sftp::transport_error(&e))?;
            checkout.verify(session, &sftp, deadline)?;
            let note = sftp::read_exact_text(session, &sftp, &locator, usize::MAX, deadline)?;
            checkout.verify(session, &sftp, deadline)?;
            Ok(note)
        })
        .await
        .map_err(|error| match error {
            ReadError::Changed | ReadError::UnsafePath => ConsoleError::Changed,
            ReadError::InvalidConfiguration => ConsoleError::Configuration,
            _ => ConsoleError::Transport,
        })
    }
}

impl CheckoutObservation {
    fn relative_root(&self) -> Option<&str> {
        let home = self.home.strip_prefix('/')?;
        if !home.is_empty() && !sftp::valid_relative(home) {
            return None;
        }
        let under_home = |path| relative_to_home(path, &self.home).is_some();
        if !(1..=2).contains(&self.git_paths.len())
            || !self.git_paths.iter().all(|path| under_home(path))
            || self.git_paths.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return None;
        }
        relative_to_home(&self.root, &self.home)
    }

    fn verify(
        &self,
        session: &Session,
        sftp: &Sftp,
        deadline: sftp::Deadline,
    ) -> Result<(), ReadError> {
        if sftp::home(session, sftp, deadline)?.as_os_str() != self.home.as_str() {
            return Err(ReadError::Changed);
        }
        sftp::check_realpath(session, sftp, Path::new(&self.root), deadline)?;
        let (root, paths) =
            repository::git_target(session, sftp, deadline, &self.home, &self.root)?;
        if root != self.root || paths != self.git_paths {
            return Err(ReadError::Changed);
        }
        let identities =
            repository::git_identities(session, deadline, &self.root, &self.git_paths)?;
        if legacy_digest(&json!([
            self.connection_fingerprint,
            self.root,
            self.git_paths,
            identities
        ])) != self.generation
        {
            return Err(ReadError::Changed);
        }
        Ok(())
    }
}

fn relative_to_home<'a>(path: &'a str, home: &str) -> Option<&'a str> {
    let tail = path
        .strip_prefix(home.trim_end_matches('/'))?
        .strip_prefix('/')?;
    sftp::valid_relative(tail).then_some(tail)
}

fn timeout_value(value: Option<String>, default: f64) -> Result<f64, ConsoleError> {
    let seconds = match value {
        None => default,
        Some(value) => value
            .trim()
            .parse()
            .map_err(|_| ConsoleError::Configuration)?,
    };
    std::time::Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|duration| !duration.is_zero())
        .map(|_| seconds)
        .ok_or(ConsoleError::Configuration)
}

fn bounded_number(
    value: Option<String>,
    default: f64,
    min: f64,
    max: f64,
) -> Result<f64, ConsoleError> {
    let value = match value {
        None => default,
        Some(value) => value
            .trim()
            .parse()
            .map_err(|_| ConsoleError::Configuration)?,
    };
    (min..=max)
        .contains(&value)
        .then_some(value)
        .ok_or(ConsoleError::Configuration)
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn fixed_probe(
    session: &Session,
    deadline: sftp::Deadline,
    command: &str,
) -> Result<String, ReadError> {
    sftp::set_timeout(session, deadline)?;
    let mut channel = session
        .channel_session()
        .map_err(|e| sftp::transport_error(&e))?;
    sftp::set_timeout(session, deadline)?;
    channel
        .handle_extended_data(ExtendedData::Merge)
        .map_err(|e| sftp::transport_error(&e))?;
    sftp::set_timeout(session, deadline)?;
    channel
        .exec(command)
        .map_err(|e| sftp::transport_error(&e))?;
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        sftp::set_timeout(session, deadline)?;
        let n = channel
            .read(&mut buffer)
            .map_err(|_| ReadError::Transport)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    sftp::set_timeout(session, deadline)?;
    channel
        .wait_close()
        .map_err(|e| sftp::transport_error(&e))?;
    if channel
        .exit_status()
        .map_err(|e| sftp::transport_error(&e))?
        != 0
    {
        return Err(ReadError::Changed);
    }
    String::from_utf8(bytes).map_err(|_| ReadError::InvalidText)
}

/// Python json.dumps(sort_keys=True) uses ASCII escapes and spaced separators.
fn legacy_digest(value: &Value) -> String {
    hex::encode(Sha256::digest(python_json(value, true)))
}

pub(super) fn python_json(value: &Value, spaced: bool) -> String {
    let mut legacy = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for ch in value.to_string().chars() {
        match ch {
            '"' if !escaped => {
                quoted = !quoted;
                legacy.push(ch);
            }
            ',' | ':' if !quoted && spaced => {
                legacy.push(ch);
                legacy.push(' ');
            }
            '\u{7f}'..=char::MAX => {
                for code in ch.encode_utf16(&mut [0; 2]) {
                    write!(legacy, "\\u{code:04x}").expect("string format");
                }
            }
            _ => legacy.push(ch),
        }
        escaped = quoted && ch == '\\' && !escaped;
    }
    legacy
}

#[cfg(test)]
#[path = "tests/bound/mod.rs"]
mod tests;
