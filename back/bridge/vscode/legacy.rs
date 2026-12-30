//! Verify and retire legacy editor deployments.

use std::{
    io::{Read, Write},
    path::Path,
};

use ssh2::{ExtendedData, OpenFlags, OpenType, Session};
use uuid::Uuid;

use crate::app::console::{LegacyRelease, ssh::{home_uid, checked_file, directory_exists}};
use crate::app::console::ssh::{self as sftp, ConsoleCredentials, ReadError};

const ASSET: &str = "/opt/galaris-exec/legacy-removal.pyz";

/// Maintenance must never turn a manually managed editor into an installation.
/// A legacy editor is ours only when its deployment marker and saved access agree.
pub(crate) async fn managed(ssh: ConsoleCredentials, token: String) -> Result<bool, ReadError> {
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
            usize::MAX,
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

pub(crate) fn remove(
    release: LegacyRelease<'_>,
    token: Option<&str>,
    force: bool,
) -> Result<bool, ReadError> {
    let LegacyRelease { session, client, directory, uid, deadline, installed } = release;
    let editor = directory.join("code-editor");
    let editor_exists = directory_exists(session, client, &editor, uid, deadline)?;
    if !installed && !editor_exists {
        return Ok(false);
    }
    // Only packaged code is ever invoked. The credential is sent on stdin,
    // never as an argument, and diagnostics never reflect remote output.
    let token = token.unwrap_or_default();
    // editor_native.py reads at most 1,024 characters from one line
    // and compares ASCII text using hmac.compare_digest.
    if token.len() > 1024 || !token.is_ascii() || token.contains(['\r', '\n']) {
        return Err(ReadError::InvalidConfiguration);
    }
    let payload = std::fs::read(ASSET).map_err(|_| ReadError::InvalidConfiguration)?;
    if !payload.starts_with(b"PK\x03\x04") {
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
        if !checked_file(session, client, &temporary, uid, deadline)? {
            return Err(ReadError::Changed);
        }
        uninstall(session, &temporary, token, force, deadline)
    })();
    if let Err(error) = client.unlink(&temporary)
        && !sftp::missing(&error)
    {
        tracing::warn!("Could not remove the temporary legacy Console adapter");
    }
    result
}

fn uninstall(
    session: &Session,
    artifact: &Path,
    token: &str,
    force: bool,
    deadline: sftp::Deadline,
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
    sftp::set_timeout(session, deadline)?;
    let mut bytes = Vec::new();
    (&mut channel)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Transport)?;
    channel
        .wait_close()
        .map_err(|error| sftp::transport_error(&error))?;
    let exit = channel
        .exit_status()
        .map_err(|error| sftp::transport_error(&error))?;
    if exit != 0 {
        return Err(sftp::release_error(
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
