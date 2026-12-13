//! Console-owned lifecycle of signed, per-connection helper releases.

use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use ssh2::{FileStat, OpenFlags, OpenType, Session, Sftp};
use uuid::Uuid;

use crate::{
    app::{code, connection},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::{
    legacy,
    native::{self, Installation, StoredKey},
    sftp::{self, ConsoleCredentials, ReadError},
    transport,
};

const BUNDLE_LIMIT: u64 = 512 * 1024 * 1024;
const HELPER_LIMIT: u64 = 64 * 1024 * 1024;
mod update;
pub(crate) use update::update_editors;

#[derive(Clone, Copy)]
enum Access<'a> {
    Manager(&'a Actor, &'a HeaderMap),
    Maintenance(&'a update::Target),
}

fn rejected(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}
fn remote_failed(message: &'static str, cause: ReadError) -> ApiError {
    tracing::warn!(?cause, "{message}");
    ApiError::new(StatusCode::BAD_GATEWAY, message)
}

async fn selected<'a>(
    state: &'a AppState,
    access: Access<'_>,
    id: i32,
) -> Result<
    (
        Transaction<'a, Postgres>,
        ConsoleCredentials,
        Option<String>,
    ),
    ApiError,
> {
    let (mut tx, values) = match access {
        Access::Manager(actor, headers) => {
            connection::edit_console(state, actor, headers, id).await?
        }
        Access::Maintenance(target) => target.lock(state, id).await?,
    };
    code::lock_editor_runtime(&mut tx, id).await?;
    Ok((
        tx,
        transport::credentials(&values, state.encryption.as_deref()).map_err(rejected)?,
        values
            .effective_value("code_runtime_token", state.encryption.as_deref())
            .map_err(rejected)?,
    ))
}

async fn stored(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    phase: &str,
) -> Result<Option<StoredKey>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT id, connection_scope, encrypted_signing_key FROM public.console_exec_credentials
         WHERE connection_id=$1 AND phase=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(phase)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) async fn install(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    editor: bool,
    upgrade: bool,
) -> Result<Value, ApiError> {
    install_as(
        state,
        Access::Manager(actor, headers),
        id,
        editor,
        upgrade,
        &mut update::Progress::new(),
    )
    .await
}

async fn install_as(
    state: &AppState,
    access: Access<'_>,
    id: i32,
    editor: bool,
    upgrade: bool,
    progress: &mut update::Progress,
) -> Result<Value, ApiError> {
    let (mut tx, ssh, editor_token) = selected(state, access, id).await?;
    if ssh.host == "ssh-executor" {
        if editor {
            return Err(rejected(
                "The embedded Console editor is deployed with Galaris",
            ));
        }
        let status = transport::status(ssh, None).await;
        if !status.healthy() || !status.recovery_ready() {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "The packaged embedded Console helper could not be verified",
            ));
        }
        let path = "/usr/local/bin/galaris-exec";
        return Ok(json!({"connection_id":id, "path":path, "version":"2", "status":status}));
    }

    let encryption = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let scope = native::scope(id, &ssh);
    if let Access::Maintenance(target) = access {
        progress.stage("inspect managed editor");
        if !target
            .managed(
                &mut tx,
                &ssh,
                &scope,
                editor_token.as_deref(),
                encryption,
                progress,
            )
            .await?
        {
            return Ok(Value::Null);
        }
    }
    if editor
        && !upgrade
        && let Some(row) = stored(&mut tx, id, "active").await?
        && row.connection_scope == scope
    {
        let active = row.decrypt(encryption).ok_or_else(ApiError::internal)?;
        let version = transport::helper_version(ssh, Some(active))
            .await
            .map_err(|error| {
                remote_failed("The configured Console editor could not be verified", error)
            })?;
        return Ok(
            json!({"connection_id":id,"port":null,"version":version,"ready":true,"already_installed":true}),
        );
    }
    progress.stage("stage signing authorization");
    let pending = match stored(&mut tx, id, "staged").await? {
        Some(row) if row.connection_scope == scope => row,
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Restore the previous Console settings and resolve its staged release before deploying to another target",
            ));
        }
        None => {
            let installation = Uuid::new_v4();
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|_| ApiError::internal())?;
            let row = StoredKey {
                id: installation,
                connection_scope: scope,
                encrypted_signing_key: encryption.encrypt(&hex::encode(seed)),
            };
            sqlx::query("INSERT INTO public.console_exec_credentials (id, connection_id, connection_scope, phase, encrypted_signing_key)
                VALUES ($1,$2,$3,'staged',$4)")
                .bind(row.id).bind(id).bind(&row.connection_scope).bind(&row.encrypted_signing_key)
                .execute(&mut *tx).await?;
            row
        }
    };
    let pending_id = pending.id;
    let active = pending.decrypt(encryption).ok_or_else(ApiError::internal)?;
    // Commit the candidate credential before any effects so an interrupted
    // activation can be retried using the same persisted signing key.
    tx.commit().await?;
    progress.stage("verify pending release");
    let (mut tx, current, current_token) = selected(state, access, id).await?;
    if current != ssh
        || current_token != editor_token
        || stored(&mut tx, id, "staged")
            .await?
            .is_none_or(|row| row.id != pending_id)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The Console configuration or pending release changed",
        ));
    }
    if let Access::Maintenance(target) = access {
        target.recheck(&mut tx).await?;
    }
    progress.stage("deploy and activate signed release");
    let (active, path) = sftp::with_session_for(
        ssh.clone(),
        Duration::from_secs(1200),
        move |session, deadline| {
            let path = deploy(&active, session, deadline)?;
            Ok((active, path))
        },
    )
    .await
    .map_err(|error| {
        progress.remote(&error);
        remote_failed(
            "Console release setup failed. The staged release is retained for retry.",
            error,
        )
    })?;
    progress.stage("publish active signing authorization");
    code::invalidate_editor_sessions(&mut tx, id).await?;
    sqlx::query(
        "DELETE FROM public.console_exec_credentials WHERE connection_id=$1 AND phase='active'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.console_exec_credentials SET phase='active' WHERE id=$1")
        .bind(active.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    progress.stage("verify active release");
    let (tx, current, current_token) = selected(state, access, id).await?;
    let mut tx = tx;
    let still_active = stored(&mut tx, id, "active").await?;
    if current != ssh
        || current_token != editor_token
        || still_active.is_none_or(|key| key.id != pending_id)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The Console configuration or active release changed",
        ));
    }
    progress.stage("prune previous releases");
    let active = sftp::with_session_for(
        ssh.clone(),
        Duration::from_secs(90),
        move |session, deadline| {
            let sftp = session
                .sftp()
                .map_err(|error| sftp::transport_error(&error))?;
            let home = sftp::home(session, &sftp, deadline)?;
            active
                .command(
                    session,
                    &sftp,
                    &home,
                    deadline,
                    &active.executable(&home),
                    &["prune"],
                    b"",
                )?
                .get("removed")
                .and_then(Value::as_u64)
                .ok_or(ReadError::Changed)?;
            Ok(active)
        },
    )
    .await
    .map_err(|error| {
        progress.remote(&error);
        remote_failed(
            "The Console release is active, but previous releases could not be retired",
            error,
        )
    })?;
    progress.stage("retire legacy helper");
    if !legacy::shared(&mut tx, id, &ssh, Some(encryption)).await? {
        legacy::remove(ssh.clone(), editor_token, true)
            .await
            .map_err(|error| {
                progress.remote(&error);
                remote_failed(
                    "The signed Console release is active, but the old helper could not be retired",
                    error,
                )
            })?;
    }
    progress.stage("verify recovery readiness");
    let status = transport::status(ssh, Some(active)).await;
    tx.commit().await?;
    if !status.recovery_ready() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "The active Console release could not be verified",
        ));
    }
    if editor {
        Ok(
            json!({"connection_id":id,"port":null,"version":"3","ready":true,"already_installed":false}),
        )
    } else {
        Ok(json!({"connection_id":id,"path":path,"version":"3","status":status}))
    }
}

pub(super) async fn remove(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<(), ApiError> {
    let (mut tx, ssh, editor_token) = selected(state, Access::Manager(actor, headers), id).await?;
    if ssh.host == "ssh-executor" {
        return Err(rejected("The embedded galaris-exec is managed by Galaris"));
    }
    let scope = native::scope(id, &ssh);
    let mut keys = Vec::new();
    for phase in ["active", "staged"] {
        if let Some(row) = stored(&mut tx, id, phase).await? {
            if row.connection_scope != scope {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "Restore the Console settings of the managed release before removing it",
                ));
            }
            keys.push(
                row.decrypt(state.encryption.as_deref().ok_or_else(ApiError::internal)?)
                    .ok_or_else(ApiError::internal)?,
            );
        }
    }
    if keys.is_empty() {
        if legacy::shared(&mut tx, id, &ssh, state.encryption.as_deref()).await? {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Another Console connection shares this legacy SSH installation",
            ));
        }
        if legacy::remove(ssh, editor_token, false)
            .await
            .map_err(|error| {
                remote_failed(
                    "Could not remove the legacy Console helper. Close any open editors and retry.",
                    error,
                )
            })?
        {
            connection::clear_legacy_console_editor(&mut tx, id).await?;
            code::invalidate_editor_sessions(&mut tx, id).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
    sftp::with_session_for(ssh, Duration::from_secs(90), move |session, deadline| {
        let sftp = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &sftp, deadline)?;
        let uid = home_uid(&sftp, &home)?;
        for active in keys {
            let path = active.executable(&home);
            match sftp.lstat(&path) {
                Ok(_) => {
                    let result = active.command(
                        session,
                        &sftp,
                        &home,
                        deadline,
                        &path,
                        &["uninstall"],
                        b"",
                    )?;
                    if result
                        .get("removed")
                        .and_then(Value::as_u64)
                        .unwrap_or_default()
                        == 0
                    {
                        return Err(ReadError::Changed);
                    }
                }
                Err(error) if sftp::missing(&error) => (),
                Err(error) => return Err(sftp::transport_error(&error)),
            }
            let marker = active.directory(&home).join("pending-release");
            if read_marker(session, &sftp, &marker, uid, deadline)?.as_deref()
                == Some(active.id.to_string().as_str())
            {
                sftp.unlink(&marker)
                    .map_err(|error| sftp::transport_error(&error))?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| {
        remote_failed(
            "Could not remove the managed Console release. Close any open editors and retry.",
            error,
        )
    })?;
    code::invalidate_editor_sessions(&mut tx, id).await?;
    sqlx::query("DELETE FROM public.console_exec_credentials WHERE connection_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) fn home_uid(sftp: &Sftp, home: &Path) -> Result<u32, ReadError> {
    let stat = sftp
        .lstat(home)
        .map_err(|error| sftp::transport_error(&error))?;
    if home == Path::new("/") || !stat.is_dir() || stat.perm.is_none_or(|mode| mode & 0o022 != 0) {
        return Err(ReadError::UnsafePath);
    }
    stat.uid.ok_or(ReadError::UnsafePath)
}

fn deploy(key: &Installation, session: &Session, deadline: Instant) -> Result<String, ReadError> {
    let (exit, machine) = transport::fixed_command(session, deadline, "uname -sm", 128)?;
    let architecture = match (exit, machine.trim()) {
        (0, "Linux x86_64") => "amd64",
        (0, "Linux aarch64") => "arm64",
        _ => return Err(ReadError::InvalidConfiguration),
    };
    let mut binary = Vec::new();
    File::open(Path::new("/opt/galaris-exec").join(architecture))
        .map_err(|_| ReadError::InvalidConfiguration)?
        .take(HELPER_LIMIT + 1)
        .read_to_end(&mut binary)
        .map_err(|_| ReadError::Transport)?;
    if !binary.starts_with(b"\x7fELF") || binary.len() as u64 > HELPER_LIMIT {
        return Err(ReadError::InvalidConfiguration);
    }
    let archive_path =
        Path::new("/opt/galaris-editor-runtime").join(format!("{architecture}.tar.gz"));
    let archive = File::open(archive_path).map_err(|_| ReadError::InvalidConfiguration)?;
    let size = archive.metadata().map_err(|_| ReadError::Transport)?.len();
    if !(1..=BUNDLE_LIMIT).contains(&size) {
        return Err(ReadError::TooLarge);
    }

    let sftp = session
        .sftp()
        .map_err(|error| sftp::transport_error(&error))?;
    let home = sftp::home(session, &sftp, deadline)?;
    let uid = home_uid(&sftp, &home)?;
    let path = key.executable(&home);
    let parent = path.parent().ok_or(ReadError::UnsafePath)?;
    let components = parent
        .strip_prefix(&home)
        .map_err(|_| ReadError::UnsafePath)?
        .components();
    let mut directory = home.clone();
    for part in components {
        directory.push(part);
        sftp::set_timeout(session, deadline)?;
        let stat = match sftp.lstat(&directory) {
            Ok(stat) => stat,
            Err(error) if sftp::missing(&error) => {
                sftp.mkdir(&directory, 0o700)
                    .map_err(|error| sftp::transport_error(&error))?;
                sftp.lstat(&directory)
                    .map_err(|error| sftp::transport_error(&error))?
            }
            Err(error) => return Err(sftp::transport_error(&error)),
        };
        let mask = if directory == home.join(".galaris") {
            0o022
        } else {
            0o077
        };
        if !stat.is_dir() || stat.uid != Some(uid) || stat.perm.is_none_or(|mode| mode & mask != 0)
        {
            return Err(ReadError::UnsafePath);
        }
        sftp::check_realpath(session, &sftp, &directory, deadline)?;
    }
    let blob = Package {
        binary,
        archive,
        size,
        identity: key.identity(),
    };
    let digest = stage(key, session, &sftp, &home, &path, blob, deadline)?;
    if key.command(
        session,
        &sftp,
        &home,
        deadline,
        &path,
        &["editor", "prepare"],
        &digest,
    )? != json!({"editor":"prepared"})
    {
        return Err(ReadError::Changed);
    }
    for mode in ["read", "edit"] {
        if key.command(
            session,
            &sftp,
            &home,
            deadline,
            &path,
            &["editor", "preflight", mode],
            b"",
        )? != json!({"sandbox":"ready"})
        {
            return Err(ReadError::Changed);
        }
    }
    let dir = key.directory(&home);
    let marker = dir.join("pending-release");
    let identifier = key.id.to_string();
    match read_marker(session, &sftp, &marker, uid, deadline)? {
        Some(existing) if existing != identifier => return Err(ReadError::Changed),
        Some(_) => (),
        None => publish_marker(session, &sftp, &marker, &identifier, deadline)?,
    }
    if key.command(
        session,
        &sftp,
        &home,
        deadline,
        &path,
        &["activate", "--stop-editors"],
        b"",
    )? != json!({"installation":key.id})
    {
        return Err(ReadError::Changed);
    }
    native::verify_active(key, session, &sftp, &home, deadline)?;
    path.to_str()
        .map(str::to_owned)
        .ok_or(ReadError::InvalidText)
}

struct Package {
    binary: Vec<u8>,
    archive: File,
    size: u64,
    identity: Vec<u8>,
}

impl Package {
    fn stream(
        self,
        mut consume: impl FnMut(&[u8]) -> Result<(), ReadError>,
    ) -> Result<[u8; 32], ReadError> {
        consume(&self.binary)?;
        let mut source = self.archive.take(self.size + 1);
        let mut copied = 0;
        let mut buffer = vec![0; 128 * 1024];
        let mut hash = Sha256::new();
        loop {
            let count = source.read(&mut buffer).map_err(|_| ReadError::Transport)?;
            if count == 0 {
                break;
            }
            copied += count as u64;
            if copied > self.size {
                return Err(ReadError::Changed);
            }
            hash.update(&buffer[..count]);
            consume(&buffer[..count])?;
        }
        if copied != self.size {
            return Err(ReadError::Changed);
        }
        consume(&self.size.to_be_bytes())?;
        consume(b"GALXVS01")?;
        consume(&self.identity)?;
        Ok(hash.finalize().into())
    }
}

fn stage(
    key: &Installation,
    session: &Session,
    sftp: &Sftp,
    home: &Path,
    path: &Path,
    blob: Package,
    deadline: Instant,
) -> Result<[u8; 32], ReadError> {
    sftp::set_timeout(session, deadline)?;
    let size = blob.binary.len() as u64 + blob.size + 16 + blob.identity.len() as u64;
    let receipt = json!({"installation":key.id});
    match sftp.lstat(path) {
        Ok(stat) => {
            if !stat.is_file()
                || stat.uid != Some(home_uid(sftp, home)?)
                || stat.size != Some(size)
                || stat.perm.is_none_or(|mode| mode & 0o7777 != 0o700)
            {
                return Err(ReadError::UnsafePath);
            }
            sftp::check_realpath(session, sftp, path, deadline)?;
            let mut source = sftp
                .open(path)
                .map_err(|error| sftp::transport_error(&error))?
                .take(size + 1);
            let mut buffer = Vec::new();
            let digest = blob.stream(|expected| {
                sftp::set_timeout(session, deadline)?;
                buffer.resize(expected.len(), 0);
                source
                    .read_exact(&mut buffer)
                    .map_err(|_| ReadError::Changed)?;
                if expected != buffer {
                    return Err(ReadError::Changed);
                }
                Ok(())
            })?;
            let mut excess = [0; 1];
            if source.read(&mut excess).map_err(|_| ReadError::Transport)? != 0 {
                return Err(ReadError::Changed);
            }
            if key.command(session, sftp, home, deadline, path, &["prove"], b"")? != receipt {
                return Err(ReadError::Changed);
            }
            Ok(digest)
        }
        Err(error) if sftp::missing(&error) => {
            publish(session, sftp, path, deadline, |temporary, mut file| {
                let digest = blob.stream(|bytes| {
                    sftp::set_timeout(session, deadline)?;
                    file.write_all(bytes).map_err(|_| ReadError::Transport)
                })?;
                file.close()
                    .map_err(|error| sftp::transport_error(&error))?;
                sftp.setstat(
                    temporary,
                    FileStat {
                        size: None,
                        uid: None,
                        gid: None,
                        perm: Some(0o700),
                        atime: None,
                        mtime: None,
                    },
                )
                .map_err(|error| sftp::transport_error(&error))?;
                if key.command(session, sftp, home, deadline, temporary, &["prove"], b"")?
                    != receipt
                {
                    return Err(ReadError::Changed);
                }
                Ok(digest)
            })
        }
        Err(error) => Err(sftp::transport_error(&error)),
    }
}

fn read_marker(
    session: &Session,
    sftp: &Sftp,
    path: &Path,
    uid: u32,
    deadline: Instant,
) -> Result<Option<String>, ReadError> {
    sftp::set_timeout(session, deadline)?;
    let stat = match sftp.lstat(path) {
        Ok(stat) => stat,
        Err(error) if sftp::missing(&error) => return Ok(None),
        Err(error) => return Err(sftp::transport_error(&error)),
    };
    if !stat.is_file()
        || stat.uid != Some(uid)
        || stat.perm.is_none_or(|mode| mode & 0o077 != 0)
        || stat.size != Some(37)
    {
        return Err(ReadError::UnsafePath);
    }
    sftp::check_realpath(session, sftp, path, deadline)?;
    let mut value = String::new();
    sftp.open(path)
        .map_err(|error| sftp::transport_error(&error))?
        .take(38)
        .read_to_string(&mut value)
        .map_err(|_| ReadError::InvalidText)?;
    let id = value.strip_suffix('\n').ok_or(ReadError::InvalidText)?;
    if Uuid::parse_str(id)
        .ok()
        .is_none_or(|uuid| uuid.to_string() != id)
    {
        return Err(ReadError::InvalidText);
    }
    Ok(Some(id.to_owned()))
}

fn publish_marker(
    session: &Session,
    sftp: &Sftp,
    marker: &Path,
    id: &str,
    deadline: Instant,
) -> Result<(), ReadError> {
    publish(session, sftp, marker, deadline, |_, mut file| {
        writeln!(file, "{id}").map_err(|_| ReadError::Transport)?;
        file.close().map_err(|error| sftp::transport_error(&error))
    })
}

/// SFTP v3 rename with no flags must fail if the destination already exists.
fn publish<T>(
    session: &Session,
    sftp: &Sftp,
    destination: &Path,
    deadline: Instant,
    write: impl FnOnce(&Path, ssh2::File) -> Result<T, ReadError>,
) -> Result<T, ReadError> {
    let temporary: PathBuf = destination.with_file_name(format!(".staged-{}", Uuid::new_v4()));
    sftp::set_timeout(session, deadline)?;
    let file = sftp
        .open_mode(
            &temporary,
            OpenFlags::WRITE | OpenFlags::EXCLUSIVE | OpenFlags::CREATE,
            0o600,
            OpenType::File,
        )
        .map_err(|error| sftp::transport_error(&error))?;
    let result = write(&temporary, file).and_then(|value| {
        sftp::set_timeout(session, deadline)?;
        sftp.rename(&temporary, destination, Some(ssh2::RenameFlags::empty()))
            .map_err(|error| sftp::transport_error(&error))?;
        Ok(value)
    });
    if result.is_err() {
        session.set_timeout(2_000);
        if let Err(error) = sftp.unlink(&temporary)
            && !sftp::missing(&error)
        {
            tracing::warn!("Could not remove a partial Console release upload");
        }
    }
    result
}

#[cfg(test)]
mod tests;
