//! Reconstitute a detached, visible MCP principal without a request or a callback.
//! Work, conversation, runtime grants and non-managed resources have different
//! owners and cannot borrow this context.
use std::{path::Path, sync::Arc, time::Duration};

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{llm::store::InferenceAuthority, services::deferred::Context},
    core::params::crypto::Encryption,
};

use super::{
    contracts::{Frame, Snapshot},
    coordinator,
    native_effects::{Effect, NativeEffects, Runtime},
    permit,
    store::{Delivery, Lease, RunError, WorkerScope, check_managed_store_in},
};
mod admission;
pub(crate) use admission::{
    admit_managed_in, generation_available_in, managed_model_in, replay_managed_in,
};

pub(crate) struct ManagedPrincipal<'a> {
    pub encryption: &'a Encryption,
    pub root: &'a Path,
}

#[derive(sqlx::FromRow)]
struct Origin {
    context_key: String,
    service_id: Option<i32>,
    connection_id: Option<i32>,
}

impl Origin {
    fn token(&self) -> Result<i32, RunError> {
        let value = self
            .context_key
            .strip_prefix("principal:")
            .ok_or(RunError::UnsupportedScope)?;
        // Python persists `principal:{AgentMcpToken.id}`. The token table has
        // a serial primary key, unlike the deferred permit and run IDs.
        let token: i32 = value.parse().map_err(|_| RunError::UnsupportedScope)?;
        if token <= 0 || token.to_string() != value {
            return Err(RunError::UnsupportedScope);
        }
        Ok(token)
    }

    fn context<'a>(&'a self, configuration: &'a Value) -> Context<'a> {
        Context {
            runtime: "internal",
            context_key: &self.context_key,
            runtime_grant: None,
            configuration,
        }
    }
}

async fn origin_in(tx: &mut Transaction<'_, Postgres>, lease: &Lease) -> Result<Origin, RunError> {
    if lease.work_id.is_some()
        || lease.input["runtime"] != "internal"
        || lease.input["destination"] != "file://"
        || !(lease.input["frames"].is_null()
            || lease.input["frames"].as_array().is_some_and(Vec::is_empty))
    {
        return Err(RunError::UnsupportedScope);
    }
    let id: Uuid = lease.dispatch["authorization_permit"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or(RunError::Unauthorized)?;
    let operation = serde_json::from_value(lease.input["request"]["operation"].clone())
        .map_err(|_| RunError::InvalidCheckpoint)?;
    let origin: Origin = sqlx::query_as(
        "SELECT context_key,service_id,connection_id FROM public.service_action_authorizations
         WHERE id=$1 AND agent_id=$2 AND source='mcp' AND capability_kind='tool'
         AND capability_name=$3 AND runtime='internal' AND runtime_grant_id IS NULL
         AND runtime_grant_ref IS NULL",
    )
    .bind(id)
    .bind(lease.agent_id)
    .bind(permit::function(operation)?.name)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::Unauthorized)?;
    origin.token()?;
    Ok(origin)
}

async fn live_in(
    tx: &mut Transaction<'_, Postgres>,
    origin: &Origin,
    agent: i32,
) -> Result<(i32, Value, (i32, i32)), RunError> {
    let token = origin.token()?;
    let (manager, token_hash): (i32, String) = sqlx::query_as(
        "SELECT u.id,t.token_hash FROM public.agent_mcp_tokens t
         JOIN public.agents a ON a.id=t.agent_id AND a.deleted_at IS NULL AND a.agent_driver='internal'
         JOIN public.users u ON u.id=a.user_id AND u.is_active
         WHERE t.id=$1 AND t.agent_id=$2 AND t.enabled AND NOT t.hidden FOR SHARE OF t,a,u",
    )
    .bind(token)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::Unauthorized)?;
    let can_disable: bool = sqlx::query_scalar(
        "SELECT s.can_disable FROM public.services s
         JOIN public.connections c ON c.service_id=s.id AND c.id=$2 AND c.agent_id=$3 AND c.active
         WHERE s.id=$1 AND s.code='multimedia'
         AND COALESCE(s.mcp_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.rest_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.file_share_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.messenger_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.mail_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.calendar_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.listener_config,'null'::jsonb)='null'::jsonb
         AND COALESCE(s.work_config,'null'::jsonb)='null'::jsonb
         AND s.connection_schema IN ('{}'::jsonb,'{\"params\":{}}'::jsonb)
         AND COALESCE(s.global_params,'null'::jsonb) IN ('null'::jsonb,'{}'::jsonb)
         FOR SHARE OF s,c",
    )
    .bind(origin.service_id)
    .bind(origin.connection_id)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(RunError::Unauthorized)?;
    let has_account_parameter = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.connection_params WHERE connection_id=$1
         AND param_value IS NOT NULL AND param_value<>'' LIMIT 1 FOR SHARE",
    )
    .bind(origin.connection_id)
    .fetch_optional(&mut **tx)
    .await?
    .is_some();
    if has_account_parameter {
        return Err(RunError::Unauthorized);
    }
    use crate::app::services::native_capabilities;
    native_capabilities::lock_internal_execute(tx)
        .await
        .map_err(access_error)?;
    let files = native_capabilities::file_delivery_access(tx, agent)
        .await
        .map_err(access_error)?;
    if !crate::core::authorize::lock_any(tx, manager, None, &["FILE_EDIT"]).await? {
        return Err(RunError::Unauthorized);
    }
    let mut hash = [0; 32];
    hex::decode_to_slice(token_hash, &mut hash).map_err(|_| RunError::Unauthorized)?;
    let mut configuration = principal_configuration(can_disable);
    configuration["context_snapshot"] = json!({"token_id":token,"token_hash":hex::encode(hash)});
    Ok((manager, configuration, files))
}

fn access_error(error: crate::app::harness::contracts::InferenceError) -> RunError {
    match error {
        crate::app::harness::contracts::InferenceError::Storage => RunError::StorageUnavailable,
        _ => RunError::Unauthorized,
    }
}

/// The approval owner and detached worker independently supply the visible
/// principal's locked token identity in context_snapshot.
pub(crate) fn principal_configuration(can_disable: bool) -> Value {
    json!({
        "tool":{"code":"multimedia","can_disable":can_disable,"mcp":null,"rest":null,
            "file_share":null,"messenger":null,"listener":null,"mail":null,"calendar":null,
            "work":null,"connection":{"params":{}},"has_api":false,"has_mail":false,"has_calendar":false},
        "params":{},"classification":"ask",
        "reason":"Mutation, disclosure, paid processing or execution requires one-action approval",
        "context_snapshot":{},"runtime_grant":null
    })
}

impl Runtime for ManagedPrincipal<'_> {
    async fn authorize_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        effect: Effect,
    ) -> Result<InferenceAuthority, RunError> {
        let origin = origin_in(tx, lease).await?;
        let (manager, configuration, files) = live_in(tx, &origin, lease.agent_id).await?;
        if lease.input["file_account"] != json!(files) {
            return Err(RunError::Unauthorized);
        }
        let authority: InferenceAuthority = serde_json::from_value(lease.authority.clone())
            .map_err(|_| RunError::InvalidCheckpoint)?;
        if authority
            != (InferenceAuthority {
                requester_user_id: Some(manager),
                ..Default::default()
            })
        {
            return Err(RunError::Unauthorized);
        }
        permit::authorize_in(
            tx,
            self.encryption,
            lease,
            &origin.context(&configuration),
            effect,
        )
        .await?;
        // A live permit alone is not enough to start metered processing. Scope
        // and writable storage are checked before the transport is handed out.
        check_managed_store_in(tx, self.root).await?;
        Ok(authority)
    }

    async fn settle_in(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        lease: &Lease,
        outcome: &Snapshot,
    ) -> Result<(), RunError> {
        let origin = origin_in(tx, lease).await?;
        // Closing the original receipt is safe after the token or connection
        // is revoked: Services still checks the exact HMAC of the bound dispatch.
        permit::settle_in(
            tx,
            self.encryption,
            lease,
            &origin.context(&Value::Null),
            outcome,
        )
        .await
    }

    async fn load_frozen_frames(
        &self,
        _tx: &mut Transaction<'_, Postgres>,
        _lease: &Lease,
    ) -> Result<Vec<Frame>, RunError> {
        Err(RunError::Unauthorized)
    }

    async fn create_file(&self, _lease: &Lease, _delivery: &Delivery) -> Result<String, RunError> {
        // The coordinator owns the managed file transaction. No generic
        // external creation path is available under this context.
        Err(RunError::Unauthorized)
    }
}

pub(crate) async fn serve_generations(
    pool: PgPool,
    encryption: Arc<Encryption>,
    callback_base: String,
    shutdown: CancellationToken,
) {
    let Some(root) = crate::core::storage::configured_file_root() else {
        tracing::warn!("Multimedia generation requires a managed FileStore");
        return;
    };
    if serve_managed_at(&pool, &encryption, &callback_base, &root, &shutdown)
        .await
        .is_err()
    {
        tracing::warn!("Multimedia generation worker unavailable, awaiting supervisor restart");
    }
}

pub(super) async fn serve_managed_at(
    pool: &PgPool,
    encryption: &Encryption,
    callback_base: &str,
    root: &Path,
    shutdown: &CancellationToken,
) -> Result<(), RunError> {
    let startup = async {
        let mut tx = pool.begin().await?;
        check_managed_store_in(&mut tx, root).await?;
        tx.commit().await?;
        Ok::<(), RunError>(())
    };
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(()),
        ready = startup => ready?,
    }
    let runtime = ManagedPrincipal { encryption, root };
    let effects = NativeEffects {
        pool,
        encryption: Some(encryption),
        callback_base,
        runtime: &runtime,
    };
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Ok(()),
            _ = timer.tick() => {},
        }
        tokio::select! {
            biased;
            // An in-flight operation keeps its persisted lease and submission
            // fence if shutdown interrupts an external effect.
            _ = shutdown.cancelled() => return Ok(()),
            outcome = coordinator::turn_next(pool, &effects, WorkerScope::ManagedPrincipal) => match outcome {
                Ok(_) => {},
                Err(RunError::StorageUnavailable) => return Err(RunError::StorageUnavailable),
                Err(RunError::LostLease) => {},
                Err(_) => tracing::warn!("Managed multimedia worker could not advance its operation"),
            },
        }
    }
}
