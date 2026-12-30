//! Signed, installation-scoped calls to the packaged galaris-exec helper.
//! The caller selects the protocol operation and binds it to the active account.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::Utc;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ssh2::{ExtendedData, Session, Sftp};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

use super::{
    bound::python_json,
    sftp::{self, ConsoleCredentials, ReadError},
};
use crate::core::http::ApiError;
use crate::core::params::crypto::Encryption;

#[derive(sqlx::FromRow)]
pub(super) struct StoredKey {
    pub id: Uuid,
    pub connection_scope: String,
    pub encrypted_signing_key: String,
}

pub(super) struct Installation {
    pub id: Uuid,
    scope: [u8; 32],
    signing: SigningKey,
}

pub(super) fn scope(id: i32, ssh: &ConsoleCredentials) -> String {
    hex::encode(Sha256::digest(python_json(
        &json!([id, ssh.host, ssh.port, ssh.username, ssh.known_host_key]),
        false,
    )))
}

pub(super) async fn active(
    pool: &sqlx::PgPool,
    id: i32,
    ssh: &ConsoleCredentials,
    key: Option<&Encryption>,
) -> Result<Option<Installation>, ApiError> {
    let mut db = pool.acquire().await?;
    active_in(&mut db, id, ssh, key).await
}

pub(super) async fn active_in(
    db: &mut sqlx::PgConnection,
    id: i32,
    ssh: &ConsoleCredentials,
    key: Option<&Encryption>,
) -> Result<Option<Installation>, ApiError> {
    StoredKey::active(db, id)
        .await?
        .filter(|row| row.connection_scope == scope(id, ssh))
        .map(|row| {
            row.decrypt(key.ok_or_else(ApiError::internal)?)
                .ok_or_else(ApiError::internal)
        })
        .transpose()
}

pub(super) fn verify_active(
    key: &Installation,
    session: &Session,
    sftp: &Sftp,
    home: &Path,
    deadline: sftp::Deadline,
) -> Result<(), ReadError> {
    if key.command(
        session,
        sftp,
        home,
        deadline,
        &key.executable(home),
        &["status"],
        b"",
    )? == json!({"installation":key.id,"console":"ready"})
    {
        Ok(())
    } else {
        Err(ReadError::Changed)
    }
}

impl StoredKey {
    pub fn decrypt(&self, key: &Encryption) -> Option<Installation> {
        let scope = hex::decode(&self.connection_scope).ok()?.try_into().ok()?;
        let seed: [u8; 32] = hex::decode(key.decrypt(&self.encrypted_signing_key).ok()?)
            .ok()?
            .try_into()
            .ok()?;
        Some(Installation {
            id: self.id,
            scope,
            signing: SigningKey::from_bytes(&seed),
        })
    }
}

impl Installation {
    fn token(
        &self,
        challenge: &[u8],
        arguments: &[&str],
        stdin: &[u8],
    ) -> Result<String, ReadError> {
        if challenge.len() != 43
            || !challenge
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b'-'))
        {
            return Err(ReadError::InvalidConfiguration);
        }
        let issued = Utc::now().timestamp();
        let claims = json!({
            "aud":self.id, "jti":std::str::from_utf8(challenge).map_err(|_| ReadError::InvalidText)?,
            "iat":issued, "exp":issued+30, "argv":arguments, "stdin":B64.encode(stdin),
        });
        let header = B64.encode(br#"{"alg":"EdDSA","typ":"galaris-exec+jwt"}"#);
        let signed = format!("{header}.{}", B64.encode(claims.to_string()));
        Ok(format!(
            "{signed}.{}\n",
            B64.encode(self.signing.sign(signed.as_bytes()).to_bytes())
        ))
    }

    pub fn directory(&self, home: &Path) -> PathBuf {
        home.join(".galaris")
            .join("exec")
            .join(hex::encode(&self.scope[..16]))
    }

    pub fn executable(&self, home: &Path) -> PathBuf {
        self.directory(home)
            .join("releases")
            .join(self.id.to_string())
            .join("galaris-exec")
    }

    pub fn identity(&self) -> Vec<u8> {
        let mut bytes = b"GALXKEY1".to_vec();
        bytes.extend(self.id.as_bytes());
        bytes.extend(self.scope);
        bytes.extend(self.signing.verifying_key().as_bytes());
        bytes
    }

    /// Execute only an internally chosen operation, after
    /// verifying the SSH account and the exact installation path.
    pub(super) fn authenticated_channel(
        &self,
        session: &Session,
        sftp: &Sftp,
        home: &Path,
        deadline: sftp::Deadline,
        path: &Path,
        arguments: &[&str],
        stdin: &[u8],
    ) -> Result<ssh2::Channel, ReadError> {
        if !path.starts_with(
            self.directory(home)
                .join("releases")
                .join(self.id.to_string()),
        ) {
            return Err(ReadError::UnsafePath);
        }
        let stat = sftp
            .lstat(path)
            .map_err(|error| sftp::transport_error(&error))?;
        let home_meta = sftp
            .stat(home)
            .map_err(|error| sftp::transport_error(&error))?;
        if !stat.is_file()
            || stat.uid.is_none()
            || stat.uid != home_meta.uid
            || stat.perm.is_none_or(|mode| mode & 0o7777 != 0o700)
            || sftp
                .realpath(path)
                .map_err(|error| sftp::transport_error(&error))?
                != path
        {
            return Err(ReadError::UnsafePath);
        }
        let quoted = path
            .to_str()
            .ok_or(ReadError::InvalidText)?
            .replace('\'', "'\"'\"'");
        sftp::set_timeout(session, deadline)?;
        let mut channel = session
            .channel_session()
            .map_err(|error| sftp::transport_error(&error))?;
        // The proxy carries raw HTTP and WebSocket frames. Diagnostic bytes
        // must never become part of a browser response.
        let stderr = if matches!(arguments, ["editor", "proxy", _]) {
            ExtendedData::Ignore
        } else {
            ExtendedData::Merge
        };
        channel
            .handle_extended_data(stderr)
            .map_err(|error| sftp::transport_error(&error))?;
        channel
            .exec(&format!("'{quoted}' authorize"))
            .map_err(|error| sftp::transport_error(&error))?;
        let mut challenge = [0; 44];
        channel
            .read_exact(&mut challenge)
            .map_err(|_| ReadError::Transport)?;
        if challenge[43] != b'\n' {
            return Err(ReadError::InvalidText);
        }
        let token = self.token(&challenge[..43], arguments, stdin)?;
        sftp::set_timeout(session, deadline)?;
        channel
            .write_all(token.as_bytes())
            .map_err(|_| ReadError::Transport)?;
        Ok(channel)
    }

    pub fn command(
        &self,
        session: &Session,
        sftp: &Sftp,
        home: &Path,
        deadline: sftp::Deadline,
        path: &Path,
        arguments: &[&str],
        stdin: &[u8],
    ) -> Result<Value, ReadError> {
        let channel =
            self.authenticated_channel(session, sftp, home, deadline, path, arguments, stdin)?;
        let (exit, payload) = Self::receipt(channel)?;
        if exit != 0 {
            return Err(release_error(arguments, exit, &payload));
        }
        serde_json::from_slice(&payload).map_err(|_| ReadError::InvalidText)
    }

    pub(super) fn receipt(mut channel: ssh2::Channel) -> Result<(i32, Vec<u8>), ReadError> {
        channel
            .send_eof()
            .map_err(|error| sftp::transport_error(&error))?;
        let mut payload = Vec::new();
        (&mut channel)
            .read_to_end(&mut payload)
            .map_err(|_| ReadError::Transport)?;
        channel
            .wait_close()
            .map_err(|error| sftp::transport_error(&error))?;
        let exit = channel
            .exit_status()
            .map_err(|error| sftp::transport_error(&error))?;
        Ok((exit, payload))
    }
}

/// SSH merges stderr with the helper response. Only known operations
/// and diagnostic categories can cross this boundary, never remote bytes.
pub(super) fn release_error(arguments: &[&str], exit: i32, payload: &[u8]) -> ReadError {
    let operation = match arguments {
        ["editor", "prepare"] => "editor prepare",
        ["editor", "preflight", "read"] => "editor preflight read",
        ["editor", "preflight", "edit"] => "editor preflight edit",
        ["activate", "--stop-editors"] => "activate --stop-editors",
        ["prune"] => "prune",
        ["legacy", "uninstall"] => "legacy uninstall",
        ["status"] => "status",
        _ => return ReadError::Transport,
    };
    let detail = String::from_utf8_lossy(payload);
    let reason = if operation == "legacy uninstall" && exit == 127 {
        "legacy_python_missing"
    } else if detail.contains("editor user namespace")
        || detail.contains("editor mount and process namespaces")
    {
        "native_namespaces"
    } else if detail.contains("operation is still running") {
        "native_busy"
    } else if detail.contains("editor did not stop") {
        "editor_shutdown"
    } else if detail.contains("installation is not active") {
        "inactive installation"
    } else {
        "helper command failed"
    };
    ReadError::ReleaseCommand {
        operation,
        exit,
        reason,
    }
}

#[cfg(test)]
#[path = "tests/native/mod.rs"]
mod tests;
