//! Compatibility removal for user-owned v2 helpers and editor deployments.

use std::{
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};

use sqlx::{Postgres, Transaction};
use ssh2::{ExtendedData, OpenFlags, OpenType, Session, Sftp};
use uuid::Uuid;

use crate::{app::connection::runtime, core::params::crypto::Encryption};

use super::{
    deployment::home_uid,
    native,
    sftp::{self, ConsoleCredentials, ReadError},
};

const ASSET: &str = "/opt/galaris-exec/legacy-removal.pyz";
const MAX_OUTPUT: u64 = 16_384;

/// Maintenance must never turn a manually managed editor into an installation.
/// A legacy editor is ours only when its deployment marker and saved access agree.
pub(super) async fn managed(ssh: ConsoleCredentials, token: String) -> Result<bool, ReadError> {
    use subtle::ConstantTimeEq;
    sftp::with_session(ssh, move |session, deadline| {
        let client = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &client, deadline)?;
        let uid = home_uid(&client, &home)?;
        let directory = home.join(".galaris");
        let editor = directory.join("code-editor");
        if !directory_exists(session, &client, &directory, uid, deadline)?
            || !directory_exists(session, &client, &editor, uid, deadline)?
        {
            return Ok(false);
        }
        let mut dir = client
            .opendir(&editor)
            .map_err(|e| sftp::transport_error(&e))?;
        loop {
            sftp::set_timeout(session, deadline)?;
            let name = match dir.readdir() {
                Ok((name, _)) => name,
                Err(e) if e.code() == ssh2::ErrorCode::Session(-16) => return Ok(false),
                Err(e) => return Err(sftp::transport_error(&e)),
            };
            let Some(name) = name.to_str() else { continue };
            if managed_marker(name)
                && (if name.starts_with("bundle-") {
                    directory_exists(session, &client, &editor.join(name), uid, deadline)?
                } else {
                    checked_file(session, &client, &editor.join(name), uid, deadline)?
                })
            {
                break;
            }
        }
        if !checked_file(session, &client, &editor.join("credential"), uid, deadline)? {
            return Err(ReadError::InvalidConfiguration);
        }
        let retained = sftp::read_exact_text(
            session,
            &client,
            ".galaris/code-editor/credential",
            1024,
            deadline,
        )?
        .ok_or(ReadError::Changed)?;
        if token.is_empty() || !bool::from(retained.trim().as_bytes().ct_eq(token.as_bytes())) {
            return Err(ReadError::Authentication);
        }
        Ok(true)
    })
    .await
}

fn managed_marker(name: &str) -> bool {
    matches!(name, "native.json" | "native.pending.json")
        || name.strip_prefix("bundle-").is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
}

/// The Connection owner already holds the Console Service configuration lock.
/// Keep a helper which another account still relies on, active or inactive.
pub(super) async fn shared(
    tx: &mut Transaction<'_, Postgres>,
    selected: i32,
    ssh: &ConsoleCredentials,
    encryption: Option<&Encryption>,
) -> Result<bool, sqlx::Error> {
    let accounts: Vec<(i32,i32)> = sqlx::query_as(
        "SELECT c.id,c.agent_id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE s.code='console' AND c.id<>$1 ORDER BY c.id",
    ).bind(selected).fetch_all(&mut **tx).await?;
    for (id, agent) in accounts {
        let Some(values) = runtime::values_for_console_configuration(tx, id, agent).await? else {
            continue;
        };
        let value = |name| values.effective_value(name, encryption).ok().flatten();
        let host = value("host");
        let matches_host = host.as_deref().is_some_and(|host| {
            host.trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case(ssh.host.trim_end_matches('.'))
        }) || value("known_host_key")
            .is_some_and(|pin| pin.trim() == ssh.known_host_key);
        let port = value("port")
            .and_then(|port| port.trim().parse::<f64>().ok())
            .unwrap_or(22.0) as u16;
        if !matches_host
            || port != ssh.port
            || value("username").is_none_or(|name| name.trim() != ssh.username)
        {
            continue;
        }
        let signed: bool = if let Ok(other) = super::transport::credentials(&values, encryption) {
            sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.console_exec_credentials
                WHERE connection_id=$1 AND phase='active' AND connection_scope=$2)",
            )
            .bind(id)
            .bind(native::scope(id, &other))
            .fetch_one(&mut **tx)
            .await?
        } else {
            false
        };
        if !signed {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn remove(
    ssh: ConsoleCredentials,
    token: Option<String>,
    force: bool,
) -> Result<bool, ReadError> {
    sftp::with_session_for(ssh, Duration::from_secs(90), move |session, deadline| {
        let client = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &client, deadline)?;
        let uid = home_uid(&client, &home)?;
        let directory = home.join(".galaris");
        if !directory_exists(session, &client, &directory, uid, deadline)? {
            return Ok(false);
        }
        let bin = directory.join("bin");
        let helper = bin.join("galaris-exec");
        let installed = directory_exists(session, &client, &bin, uid, deadline)?
            && checked_file(session, &client, &helper, uid, deadline)?;
        let editor = directory.join("code-editor");
        let editor_exists = directory_exists(session, &client, &editor, uid, deadline)?;
        if !installed && !editor_exists {
            return Ok(false);
        }
        // Only packaged code is ever invoked. The credential is sent on stdin,
        // never as an argument, and diagnostics never reflect remote output.
        let token = token.as_deref().unwrap_or_default();
        if token.len() > 1022 || token.chars().any(char::is_control) {
            return Err(ReadError::InvalidConfiguration);
        }
        let payload = std::fs::read(ASSET).map_err(|_| ReadError::InvalidConfiguration)?;
        if !payload.starts_with(b"PK\x03\x04") || payload.len() > 1_048_576 {
            return Err(ReadError::InvalidConfiguration);
        }
        let temporary = directory.join(format!(".galaris-uninstall-{}", Uuid::new_v4().simple()));
        let mut output = client
            .open_mode(
                &temporary,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUSIVE,
                0o600,
                OpenType::File,
            )
            .map_err(|error| sftp::transport_error(&error))?;
        let result = (|| {
            output
                .write_all(&payload)
                .map_err(|_| ReadError::Transport)?;
            output
                .close()
                .map_err(|error| sftp::transport_error(&error))?;
            if !checked_file(session, &client, &temporary, uid, deadline)? {
                return Err(ReadError::Changed);
            }
            let removed_editor = uninstall(session, &temporary, token, force, deadline)?;
            if installed {
                if !checked_file(session, &client, &helper, uid, deadline)? {
                    return Err(ReadError::Changed);
                }
                client
                    .unlink(&helper)
                    .map_err(|error| sftp::transport_error(&error))?;
            }
            Ok(removed_editor)
        })();
        session.set_timeout(2_000);
        if let Err(error) = client.unlink(&temporary)
            && !sftp::missing(&error)
        {
            tracing::warn!("Could not remove the temporary legacy Console adapter");
        }
        result
    })
    .await
}

fn directory_exists(
    session: &Session,
    client: &Sftp,
    path: &Path,
    uid: u32,
    deadline: Instant,
) -> Result<bool, ReadError> {
    sftp::set_timeout(session, deadline)?;
    match client.lstat(path) {
        Ok(stat)
            if stat.is_dir()
                && stat.uid == Some(uid)
                && stat.perm.is_some_and(|mode| mode & 0o022 == 0) =>
        {
            sftp::check_realpath(session, client, path, deadline)?;
            Ok(true)
        }
        Ok(_) => Err(ReadError::UnsafePath),
        Err(error) if sftp::missing(&error) => Ok(false),
        Err(error) => Err(sftp::transport_error(&error)),
    }
}

fn checked_file(
    session: &Session,
    client: &Sftp,
    path: &Path,
    uid: u32,
    deadline: Instant,
) -> Result<bool, ReadError> {
    sftp::set_timeout(session, deadline)?;
    match client.lstat(path) {
        Ok(stat)
            if stat.is_file()
                && stat.uid == Some(uid)
                && stat.perm.is_some_and(|mode| mode & 0o022 == 0) =>
        {
            sftp::check_realpath(session, client, path, deadline)?;
            Ok(true)
        }
        Ok(_) => Err(ReadError::UnsafePath),
        Err(error) if sftp::missing(&error) => Ok(false),
        Err(error) => Err(sftp::transport_error(&error)),
    }
}

fn uninstall(
    session: &Session,
    artifact: &Path,
    token: &str,
    force: bool,
    deadline: Instant,
) -> Result<bool, ReadError> {
    let name = artifact
        .to_str()
        .ok_or(ReadError::InvalidText)?
        .replace('\'', "'\"'\"'");
    let allow_force = if force { " --force" } else { "" };
    sftp::set_timeout(session, deadline)?;
    let mut channel = session
        .channel_session()
        .map_err(|error| sftp::transport_error(&error))?;
    channel
        .handle_extended_data(ExtendedData::Merge)
        .map_err(|error| sftp::transport_error(&error))?;
    channel
        .exec(&format!(
            "/usr/bin/python3 -I -S '{name}' uninstall{allow_force}"
        ))
        .map_err(|error| sftp::transport_error(&error))?;
    writeln!(channel, "{token}").map_err(|_| ReadError::Transport)?;
    channel
        .send_eof()
        .map_err(|error| sftp::transport_error(&error))?;
    let time_left = deadline
        .checked_duration_since(Instant::now())
        .ok_or(ReadError::Timeout)?;
    session.set_timeout(time_left.as_millis().min(90_000).max(1) as u32);
    let mut bytes = Vec::new();
    (&mut channel)
        .take(MAX_OUTPUT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Transport)?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err(ReadError::TooLarge);
    }
    channel
        .wait_close()
        .map_err(|error| sftp::transport_error(&error))?;
    let exit = channel
        .exit_status()
        .map_err(|error| sftp::transport_error(&error))?;
    if exit != 0 {
        return Err(native::release_error(
            &["legacy", "uninstall"],
            exit,
            &bytes,
        ));
    }
    let receipt: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| ReadError::InvalidText)?;
    receipt
        .get("removed")
        .and_then(serde_json::Value::as_bool)
        .ok_or(ReadError::Changed)
}
