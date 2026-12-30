//! Console-owned lifecycle of signed, per-connection helper releases.

use crate::modules::CONSOLE_SESSIONS;

use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::connection,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

use super::{
    credentials::Releases,
    native::{self, StoredKey},
    sftp::{self, ConsoleCredentials, ReadError},
    transport,
};

mod legacy;
pub(crate) use legacy::{LegacyRelease, checked_file, directory_exists};
mod update;
mod package;
mod progress;
pub(crate) use package::{Attachment, StagedRelease, home_uid};
pub(crate) use progress::Progress;

#[async_trait::async_trait]
pub(crate) trait ReleaseSessions: Sync {
    async fn lock(&self, tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<(), sqlx::Error>;
    async fn invalidate(&self, tx: &mut Transaction<'_, Postgres>, id: i32) -> Result<(), sqlx::Error>;
}

pub(crate) trait ReleasePayload: Sync {
    fn archive(&self, architecture: &str) -> Result<Attachment, ReadError>;
    fn prepare(&self, release: StagedRelease<'_>, digest: &[u8; 32]) -> Result<(), ReadError>;
    fn remove_legacy(
        &self, release: LegacyRelease<'_>, token: Option<&str>, force: bool,
    ) -> Result<bool, ReadError>;
}

pub(crate) enum ActiveRelease {
    Missing,
    OtherScope,
    Current(Option<native::Installation>),
}

/// An optional consumer can reuse an existing release or skip an unmanaged target.
/// The account and signing authorizations are locked throughout this decision.
#[async_trait::async_trait]
pub(crate) trait Inspection: Sync {
    fn embedded(&self) -> ApiError;
    async fn inspect(
        &self,
        id: i32,
        active: ActiveRelease,
        ssh: &ConsoleCredentials,
        token: Option<&str>,
        progress: &mut Progress,
    ) -> Result<Option<Value>, ApiError>;
    fn installed(&self, id: i32) -> Value;
}

#[derive(Clone, Copy)]
pub(crate) enum Access<'a> {
    Manager(&'a Actor, &'a HeaderMap, Option<&'a dyn Inspection>),
    Maintenance(&'a update::Target, &'a dyn Inspection),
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
        Access::Manager(actor, headers, _) => {
            connection::edit_console(state, actor, headers, id).await?
        }
        Access::Maintenance(target, _) => target.lock(state, id).await?,
    };
    CONSOLE_SESSIONS.lock(&mut tx, id).await?;
    Ok((
        tx,
        transport::credentials(&values, state.encryption.as_deref()).map_err(rejected)?,
        values
            .effective_value("code_runtime_token", state.encryption.as_deref())
            .map_err(rejected)?,
    ))
}

pub(super) async fn install(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<Value, ApiError> {
    install_as(
        state,
        Access::Manager(actor, headers, None),
        id,
        &mut Progress::new(),
    )
    .await
}

pub(crate) async fn install_as(
    state: &AppState,
    access: Access<'_>,
    id: i32,
    progress: &mut Progress,
) -> Result<Value, ApiError> {
    let inspection = match access {
        Access::Maintenance(_, check) => Some(check),
        Access::Manager(_, _, check) => check,
    };
    let (mut tx, ssh, editor_token) = selected(state, access, id).await?;
    if ssh.host == "ssh-executor" {
        if let Some(check) = inspection {
            return Err(check.embedded());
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
    let releases = Releases::lock(&mut tx, id).await?;
    if let Access::Maintenance(target, _) = access {
        progress.stage("inspect managed editor");
        target.recheck(releases.active.as_ref())?;
    }
    if let Some(check) = inspection {
        let active = match &releases.active {
            None => ActiveRelease::Missing,
            Some(row) if row.connection_scope != scope => ActiveRelease::OtherScope,
            Some(row) => ActiveRelease::Current(row.decrypt(encryption)),
        };
        if let Some(result) = check.inspect(id, active, &ssh, editor_token.as_deref(), progress).await? {
            return Ok(result);
        }
    }
    progress.stage("stage signing authorization");
    let pending = match releases.staged {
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
            row.stage(&mut tx, id).await?;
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
    let releases = Releases::lock(&mut tx, id).await?;
    if current != ssh
        || current_token != editor_token
        || releases.staged.is_none_or(|row| row.id != pending_id)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The Console configuration or pending release changed",
        ));
    }
    if let Access::Maintenance(target, _) = access {
        target.recheck(releases.active.as_ref())?;
    }
    progress.stage("deploy and activate signed release");
    let (active, path) = sftp::with_session(
        ssh.clone(),
        move |session, deadline| {
            let path = package::deploy(&active, session, deadline)?;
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
    CONSOLE_SESSIONS.invalidate(&mut tx, id).await?;
    Releases::activate(&mut tx, id, active.id).await?;
    tx.commit().await?;

    progress.stage("verify active release");
    let (mut tx, current, current_token) = selected(state, access, id).await?;
    let still_active = Releases::lock(&mut tx, id).await?.active;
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
    let active = sftp::with_session(
        ssh.clone(),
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
    if !super::accounts::shares_legacy_helper(&mut tx, id, &ssh, Some(encryption)).await? {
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
    if let Some(check) = inspection {
        Ok(check.installed(id))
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
    let (mut tx, ssh, editor_token) = selected(state, Access::Manager(actor, headers, None), id).await?;
    if ssh.host == "ssh-executor" {
        return Err(rejected("The embedded galaris-exec is managed by Galaris"));
    }
    let scope = native::scope(id, &ssh);
    let mut keys = Vec::new();
    let releases = Releases::lock(&mut tx, id).await?;
    for row in releases.active.into_iter().chain(releases.staged) {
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
    if keys.is_empty() {
        if super::accounts::shares_legacy_helper(&mut tx, id, &ssh, state.encryption.as_deref()).await? {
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
            CONSOLE_SESSIONS.invalidate(&mut tx, id).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
    package::uninstall(ssh, keys)
        .await
        .map_err(|error| {
            remote_failed(
                "Could not remove the managed Console release. Close any open editors and retry.",
                error,
            )
        })?;
    CONSOLE_SESSIONS.invalidate(&mut tx, id).await?;
    Releases::remove(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}
