//! Editor installation policy for Console's signed release workflow.
use axum::{
    Json, Router, extract::{Path, Query, State}, http::{HeaderMap, StatusCode}, routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use crate::{
    app::{connection, console::{
        self, Access, ActiveRelease, Inspection, Progress, ReleaseTarget as Target,
        ssh::{ConsoleCredentials, ReadError},
    }},
    core::{http::{ApiError, AppState}, user::Actor},
};
use super::vscode;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/api/console/connections/{id}/install-editor", post(install_editor))
}

fn rejected(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn remote_failed(message: &'static str, cause: ReadError) -> ApiError {
    tracing::warn!(?cause, "{message}");
    ApiError::new(StatusCode::BAD_GATEWAY, message)
}

#[derive(Deserialize)]
struct EditorOptions {
    upgrade: Option<String>,
}

async fn install_editor(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(options): Query<EditorOptions>,
) -> Result<Json<Value>, ApiError> {
    let upgrade = crate::core::http::query_flag(options.upgrade.as_deref())?.unwrap_or(false);
    console::install_as(
        &state,
        Access::Manager(&actor, &headers, Some(&Install::Manager { upgrade })),
        id,
        &mut Progress::new(),
    )
    .await
    .map(Json)
}

enum Install {
    Manager { upgrade: bool },
    Maintenance,
}

#[async_trait::async_trait]
impl Inspection for Install {
    fn embedded(&self) -> ApiError {
        rejected("The embedded Console editor is deployed with Galaris")
    }

    async fn inspect(
        &self,
        id: i32,
        active: ActiveRelease,
        ssh: &ConsoleCredentials,
        token: Option<&str>,
        progress: &mut Progress,
    ) -> Result<Option<Value>, ApiError> {
        match (self, active) {
            (Self::Manager { upgrade: false }, ActiveRelease::Current(key)) => {
                let key = key.ok_or_else(ApiError::internal)?;
                let version = console::helper_version(ssh.clone(), Some(key)).await.map_err(|error| {
                    remote_failed("The configured Console editor could not be verified", error)
                })?;
                Ok(Some(json!({"connection_id":id,"port":null,"version":version,"ready":true,"already_installed":true})))
            }
            (Self::Manager { .. }, _) | (Self::Maintenance, ActiveRelease::Current(Some(_))) => Ok(None),
            (Self::Maintenance, ActiveRelease::Missing) => {
                let Some(token) = token.filter(|s| !s.is_empty()) else {
                    progress.reason = "credential_missing";
                    return Err(rejected("Missing managed editor access"));
                };
                let managed = vscode::managed_legacy(ssh.clone(), token.to_owned())
                    .await
                    .map_err(|error| {
                        progress.remote(&error);
                        if error == ReadError::InvalidConfiguration {
                            progress.reason = "credential_missing";
                        }
                        remote_failed("Managed editor verification failed", error)
                    })?;
                Ok((!managed).then_some(Value::Null))
            }
            (Self::Maintenance, _) => {
                progress.reason = "active authorization no longer matches the configured target";
                Err(changed())
            }
        }
    }

    fn installed(&self, id: i32) -> Value {
        json!({"connection_id":id,"port":null,"version":"3","ready":true,"already_installed":false})
    }
}

fn changed() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Console editor configuration changed")
}

async fn configured(target: &Target, state: &AppState) -> Result<bool, ApiError> {
    let mut db = state.pool.acquire().await?;
    let values = connection::runtime::values_for_active_console(&mut db, target.id, target.agent)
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
    Ok(target.active.is_some()
        || value("code_runtime_port")?.is_some_and(|p| !p.is_empty())
        || value("code_runtime_token")?.is_some_and(|t| !t.is_empty()))
}

pub(crate) async fn update_target(
    state: &AppState,
    target: &Target,
    progress: &mut Progress,
) -> Result<Option<Value>, ApiError> {
    progress.stage("resolve configured external editor");
    if !configured(target, state).await? {
        return Ok(None);
    }
    if state.encryption.is_none() {
        progress.reason = "Console encryption key unavailable";
        return Err(ApiError::internal());
    }
    progress.stage("lock external editor configuration");
    console::install_as(
        state,
        Access::Maintenance(target, &Install::Maintenance),
        target.id,
        progress,
    )
    .await
    .map(Some)
}

#[cfg(test)]
#[path = "tests/deployment/update/mod.rs"]
mod tests;
