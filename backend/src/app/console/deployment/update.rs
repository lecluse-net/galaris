//! Infrastructure command only. Never creates an editor for a new account,
//! grants a permission, or replaces an administrator's connection parameters.
use super::*;
use crate::core::{params::crypto::Encryption, settings::Settings};
use sqlx::PgPool;
use std::{panic::Location, process::ExitCode, sync::Arc};
use tokio_util::sync::CancellationToken;

mod diagnostics;
#[cfg(test)]
mod tests;

#[derive(sqlx::FromRow)]
pub(super) struct Target {
    id: i32,
    agent: i32,
    service: i32,
    active: Option<Uuid>,
}

fn changed() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Console editor configuration changed")
}

impl Target {
    async fn configured(&self, state: &AppState) -> Result<bool, ApiError> {
        let mut db = state.pool.acquire().await?;
        let values = connection::runtime::values_for_active_console(&mut db, self.id, self.agent)
            .await?
            .ok_or_else(changed)?;
        let value = |name| {
            values
                .effective_value(name, state.encryption.as_deref())
                .map_err(rejected)
        };
        if value("host")?.is_some_and(|host| host.trim() == "ssh-executor") {
            return Ok(false);
        }
        Ok(self.active.is_some()
            || value("code_runtime_port")?.is_some_and(|p| !p.is_empty())
            || value("code_runtime_token")?.is_some_and(|t| !t.is_empty()))
    }

    /// Same lock order as Console administration. Bind each phase to the
    /// active account observed during enumeration, including its original agent.
    pub(super) async fn lock<'a>(
        &self,
        state: &'a AppState,
        id: i32,
    ) -> Result<
        (
            Transaction<'a, Postgres>,
            connection::runtime::ConnectionValues,
        ),
        ApiError,
    > {
        let mut tx = state.pool.begin().await?;
        if self.id != id || !connection::capabilities::lock_service(&mut tx, self.service).await? {
            return Err(changed());
        }
        sqlx::query_scalar::<_,i32>("SELECT c.id FROM connections c JOIN agents a ON a.id=c.agent_id
            WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active AND a.deleted_at IS NULL
            FOR UPDATE OF c FOR SHARE OF a")
            .bind(id).bind(self.agent).bind(self.service).fetch_optional(&mut *tx).await?.ok_or_else(changed)?;
        let values = connection::runtime::values_for_active_console(&mut tx, id, self.agent)
            .await?
            .ok_or_else(changed)?;
        Ok((tx, values))
    }

    pub(super) async fn recheck(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Option<StoredKey>, ApiError> {
        let current = stored(tx, self.id, "active").await?;
        if current.as_ref().map(|k| k.id) != self.active {
            return Err(changed());
        }
        Ok(current)
    }

    pub(super) async fn managed(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        ssh: &ConsoleCredentials,
        scope: &str,
        token: Option<&str>,
        encryption: &Encryption,
        progress: &mut Progress,
    ) -> Result<bool, ApiError> {
        if let Some(key) = self.recheck(tx).await? {
            if key.connection_scope != scope || key.decrypt(encryption).is_none() {
                progress.reason = "active authorization no longer matches the configured target";
                return Err(changed());
            }
            return Ok(true);
        }
        let Some(token) = token.filter(|s| !s.is_empty()) else {
            progress.reason = "credential_missing";
            return Err(rejected("Missing managed editor access"));
        };
        legacy::managed(ssh.clone(), token.to_owned())
            .await
            .map_err(|error| {
                progress.remote(&error);
                if error == ReadError::InvalidConfiguration {
                    progress.reason = "credential_missing";
                }
                remote_failed("Managed editor verification failed", error)
            })
    }
}

// Only closed, non-secret causes are eligible for persistence. SSH payloads,
// database values, paths on the target and arbitrary error strings stay private.
pub(super) struct Progress {
    stage: &'static str,
    reason: &'static str,
    location: &'static Location<'static>,
    command: Option<(&'static str, i32)>,
}
impl Progress {
    #[track_caller]
    pub(super) fn new() -> Self {
        Self {
            stage: "enumerate active Console connections",
            reason: "database unavailable",
            location: Location::caller(),
            command: None,
        }
    }
    #[track_caller]
    pub(super) fn stage(&mut self, stage: &'static str) {
        self.stage = stage;
        self.command = None;
        self.location = Location::caller();
        self.reason = "operation failed";
    }
    #[track_caller]
    pub(super) fn remote(&mut self, error: &ReadError) {
        self.location = Location::caller();
        self.reason = match error {
            ReadError::ReleaseCommand {
                operation,
                exit,
                reason,
            } => {
                self.command = Some((*operation, *exit));
                *reason
            }
            ReadError::InvalidConfiguration => "invalid configuration or missing packaged release",
            ReadError::InvalidLocator => "invalid remote locator",
            ReadError::HostKeyMismatch => "SSH host key changed",
            ReadError::Authentication => "authentication failed",
            ReadError::UnsafePath => "unsafe installation path",
            ReadError::InvalidText => "invalid helper response",
            ReadError::TooLarge => "release size limit exceeded",
            ReadError::Changed => "release changed or helper operation failed",
            ReadError::Busy => "native_busy",
            ReadError::Timeout => "SSH operation timed out",
            ReadError::Transport => "SSH transport failure",
        };
    }
}

async fn one(
    state: &AppState,
    target: &Target,
    progress: &mut Progress,
) -> Result<Option<Value>, ApiError> {
    progress.stage("resolve configured external editor");
    if !target.configured(state).await? {
        return Ok(None);
    }
    if state.encryption.is_none() {
        progress.reason = "Console encryption key unavailable";
        return Err(ApiError::internal());
    }
    progress.stage("lock external editor configuration");
    install_as(
        state,
        Access::Maintenance(target),
        target.id,
        true,
        true,
        progress,
    )
    .await
    .map(Some)
}

pub(crate) async fn update_editors(pool: &PgPool, settings: &Settings) -> ExitCode {
    let root = Path::new("/data/update-diagnostics");
    let mut progress = Progress::new();
    let targets = match targets(pool).await {
        Ok(targets) => targets,
        Err(error) => {
            progress.reason = if error.as_database_error().is_some() {
                "database query rejected"
            } else {
                "database unavailable"
            };
            diagnostics::report(root, None, &progress, None);
            return ExitCode::FAILURE;
        }
    };
    let encryption = settings
        .encryption_master_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|key| Encryption::from_master_key(Some(key), settings.is_dev()).ok())
        .map(Arc::new);
    let state = AppState {
        pool: pool.clone(),
        encryption,
        secure_cookies: true,
        shutdown: CancellationToken::new(),
    };
    maintain(&state, targets, root).await
}

async fn targets(pool: &PgPool) -> Result<Vec<Target>, sqlx::Error> {
    sqlx::query_as::<_, Target>(
        "SELECT c.id,c.agent_id AS agent,c.service_id AS service,k.id AS active
        FROM public.connections c JOIN public.services s ON s.id=c.service_id
        JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
        LEFT JOIN public.console_exec_credentials k ON k.connection_id=c.id AND k.phase='active'
        WHERE s.code='console' AND c.active ORDER BY c.id",
    )
    .fetch_all(pool)
    .await
}

async fn maintain(state: &AppState, targets: Vec<Target>, root: &Path) -> ExitCode {
    let mut status = ExitCode::SUCCESS;
    for target in targets {
        let id = target.id;
        let mut progress = Progress::new();
        match one(state, &target, &mut progress).await {
            Ok(None) => continue,
            Ok(Some(Value::Null)) => println!(
                "Code editor for Console connection {id}: no managed galaris-exec editor service."
            ),
            Ok(Some(result)) => {
                let version = result["version"].as_str().unwrap_or("unknown");
                println!("Code editor for Console connection {id}: updated ({version}).");
            }
            Err(error) => {
                diagnostics::report(root, Some(id), &progress, Some(error.status().as_u16()));
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}
