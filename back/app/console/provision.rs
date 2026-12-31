use serde_json::{Map, Value, json};

use crate::{
    app::connection,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::http::{HeaderMap, StatusCode};

use super::{keys, manager, transport};

fn unavailable(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, detail)
}

pub(super) async fn embedded(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
) -> Result<Value, ApiError> {
    let pending = connection::provision_console(state, actor, headers, agent).await?;
    configure(state, pending).await
}

pub(crate) async fn initialize_console(
    state: &AppState,
    initial: connection::InitialConsole,
) -> Result<(), ApiError> {
    if let Some(pending) = initial.claim(state).await? {
        configure(state, pending).await?;
    }
    Ok(())
}

async fn configure(
    state: &AppState,
    mut pending: connection::ConsoleProvision<'_>,
) -> Result<Value, ApiError> {
    let agent = pending.agent;
    let connection = pending.connection;
    let agent_code = pending.agent_code.clone();
    let encryption = state.encryption.as_deref();
    let previous_host = pending
        .before
        .effective_value("host", encryption)
        .map_err(|_| ApiError::internal())?;
    let previous = if previous_host.as_deref() == Some("ssh-executor") && pending.active_before {
        let current = transport::credentials(&pending.before, encryption).map_err(|_| {
            unavailable("Cannot preserve the existing embedded Console credentials")
        })?;
        if current.username != agent_code {
            return Err(unavailable(
                "The existing executor account does not match the agent",
            ));
        }
        Some(
            keys::public_from_private(&current.private_key, current.passphrase.as_deref())
                .ok_or_else(|| {
                    unavailable("Cannot preserve the existing embedded Console credentials")
                })?,
        )
    } else {
        None
    };
    let health = manager::request("health", &Map::new())
        .await
        .map_err(|error| unavailable(error.detail()))?;
    let known_host_key = health
        .get("ssh_host_key")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| unavailable("The embedded executor exposes no SSH host key"))?;
    let (private, public) = keys::generate().ok_or_else(ApiError::internal)?;
    let configured = pending
        .stage(
            state,
            [
                ("host".into(), Some("ssh-executor".into())),
                ("port".into(), Some("22".into())),
                ("username".into(), Some(agent_code.clone())),
                ("private_key".into(), Some(private)),
                ("private_key_passphrase".into(), None),
                ("known_host_key".into(), Some(known_host_key.into())),
                ("connect_timeout_s".into(), Some("10".into())),
                ("command_timeout_s".into(), Some("300".into())),
            ]
            .into_iter()
            .collect(),
        )
        .await?;
    let ssh = transport::credentials(&configured, encryption)
        .map_err(|_| unavailable("Cannot configure the embedded Console credentials"))?;
    if ssh.host != "ssh-executor"
        || ssh.port != 22
        || ssh.username != agent_code
        || keys::public_from_private(&ssh.private_key, ssh.passphrase.as_deref()).as_ref()
            != Some(&public)
    {
        return Err(unavailable(
            "Effective connection parameters do not identify the embedded executor",
        ));
    }
    let status = async {
        ensure_user(agent, &agent_code, &public).await?;
        let status = transport::status(ssh, None).await;
        if !status.healthy() {
            return Err(unavailable("Embedded SSH self-test failed"));
        }
        Ok(status)
    }
    .await;
    let status = match status {
        Ok(status) => status,
        Err(error) => {
            // Still hold the provisioning fence while restoring the previous
            // executor key. Dropping pending rolls the database changes back.
            if compensate(agent, &agent_code, previous.as_deref())
                .await
                .is_err()
            {
                return Err(unavailable(
                    "Embedded SSH provisioning failed and compensation could not be verified",
                ));
            }
            return Err(error);
        }
    };
    pending.activate().await.map_err(|_| unavailable(
        "Executor authentication succeeded but the connection activation could not be confirmed",
    ))?;
    Ok(
        json!({"connection_id":connection,"agent_id":agent,"agent_code":agent_code,"public_key":public,"status":status}),
    )
}

async fn ensure_user(agent: i32, code: &str, key: &str) -> Result<(), ApiError> {
    let payload = json!({"agent_id":agent,"agent_code":code,"public_key":key});
    manager::request(
        "ensure_user",
        payload.as_object().ok_or_else(ApiError::internal)?,
    )
    .await
    .map_err(|error| unavailable(error.detail()))?;
    Ok(())
}

async fn compensate(agent: i32, code: &str, key: Option<&str>) -> Result<(), ApiError> {
    if let Some(key) = key {
        return ensure_user(agent, code, key).await;
    }
    let payload = json!({"agent_id":agent});
    manager::request(
        "disable_user",
        payload.as_object().ok_or_else(ApiError::internal)?,
    )
    .await
    .map_err(|error| unavailable(error.detail()))?;
    Ok(())
}

/// Reserve inside the HTTP transaction. Only a committed agent can reach
/// the executor. A failed self-test leaves the account inactive for retry.
pub(crate) fn subscribe_to_agents() {
    use crate::app::agent::lifecycle::{AfterCommit, HTTP_CREATED, HTTP_CREATIONS};
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = HTTP_CREATIONS.on(HTTP_CREATED, |event| {
            event.apply(|db, agent, state| Box::pin(async move {
                if !manager::embedded_enabled() {
                    return Ok(None);
                }
                let Some(initial) = connection::reserve_initial_console(db, agent).await? else {
                    return Ok(None);
                };
                let state = state.clone();
                let task: AfterCommit = Box::pin(async move {
                    if initialize_console(&state, initial).await.is_err() {
                        tracing::warn!(agent_id = agent, "Initial Console provisioning failed");
                    }
                });
                Ok(Some(task))
            }));
        });
    });
}
