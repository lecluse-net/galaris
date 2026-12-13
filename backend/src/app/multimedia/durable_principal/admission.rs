//! Admission and binding happen inside the MCP approval owner's transaction.
//! The token and permit identifiers are resolved by that owner, never by the tool.
use super::{Origin, live_in};
use crate::{
    app::{
        connection::capabilities::{self, Capability, Kind, State},
        llm::{model_admission::specialist, store::InferenceAuthority},
        multimedia::{
            admission::{
                self, AdmissionRuntime, Caller, FrameRef, FrozenFrame, Intent, ResultView,
            },
            contracts::{Operation, Request},
            native_effects::specialty,
            permit, provider,
            store::{RunError, check_managed_store_in},
        },
    },
    core::{params::crypto::Encryption, storage},
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

struct Admission<'a> {
    encryption: &'a Encryption,
    permit: Uuid,
    origin: Origin,
    manager: i32,
    configuration: Value,
    files: (i32, i32),
}

async fn context(
    tx: &mut Tx<'_>,
    agent: i32,
    token: i32,
    operation: Operation,
) -> Result<(Origin, i32, Value, (i32, i32)), RunError> {
    let name = permit::function(operation)?.name;
    let service =
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='multimedia'")
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(RunError::Unauthorized)?;
    capabilities::lock_service_policy_read(tx, service).await?;
    let accounts: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.connections
        WHERE service_id=$1 AND agent_id=$2 AND active ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(service)
    .bind(agent)
    .fetch_all(&mut **tx)
    .await?;
    let [connection] = accounts.as_slice() else {
        return Err(RunError::Unauthorized);
    };
    let capability = Capability {
        name,
        kind: Kind::Tool,
        default: State::Ask,
        native: true,
    };
    match capabilities::resolve(tx, *connection, service, capability).await {
        Ok(state) if matches!(state.effective_state, State::Ask | State::Enabled) => (),
        Err(capabilities::Error::Storage(error)) => return Err(RunError::Database(error)),
        _ => return Err(RunError::Unauthorized),
    }
    let origin = Origin {
        context_key: format!("principal:{token}"),
        service_id: Some(service),
        connection_id: Some(*connection),
    };
    let (manager, configuration, files) = live_in(tx, &origin, agent).await?;
    Ok((origin, manager, configuration, files))
}

/// The approval ledger fingerprints only public model identity and pricing.
/// The provider credential stays within the model admission boundary.
pub(crate) async fn managed_model_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    manager: i32,
    operation: Operation,
) -> Result<Value, RunError> {
    let binding = specialist::select_in(
        tx,
        Some(encryption),
        agent,
        Some(manager),
        specialty(operation)?,
        None,
    )
    .await
    .map_err(RunError::Admission)?
    .binding;
    if !provider::supported_model(
        permit::function(operation)?.name,
        &binding.provider_code,
        &binding.model,
    ) {
        return Err(RunError::InvalidCheckpoint);
    }
    let pricing = admission::pricing_in(tx, binding.llm_id).await?;
    Ok(serde_json::json!({"eligible": true,"model":binding,"pricing":pricing}))
}

pub(crate) async fn generation_available_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
    operation: Operation,
) -> Result<bool, sqlx::Error> {
    let result = async {
        let (_, manager, _, _) = context(tx, agent, token, operation).await?;
        let root = storage::configured_file_root().ok_or(RunError::StorageUnavailable)?;
        check_managed_store_in(tx, &root).await?;
        managed_model_in(tx, encryption, agent, manager, operation).await?;
        Ok::<(), RunError>(())
    }
    .await;
    match result {
        Ok(()) => Ok(true),
        Err(RunError::Database(error)) => Err(error),
        Err(_) => Ok(false),
    }
}

impl AdmissionRuntime for Admission<'_> {
    fn file_account(&self) -> Option<(i32, i32)> {
        Some(self.files)
    }
    async fn authorize_generation(
        &self,
        _: &mut Tx<'_>,
        _: Caller<'_>,
        _: Operation,
    ) -> Result<InferenceAuthority, RunError> {
        Ok(InferenceAuthority {
            requester_user_id: Some(self.manager),
            ..Default::default()
        })
    }
    async fn authorize_lookup(&self, _: &mut Tx<'_>, _: Caller<'_>) -> Result<(), RunError> {
        // Never consume a second permit for an existing invocation key.
        // The MCP ledger replays the original permit through replay_managed_in.
        Err(RunError::IdempotencyConflict)
    }
    async fn prepare_resources(
        &self,
        _: &mut Tx<'_>,
        _: Caller<'_>,
        destination: &str,
        frames: &[FrameRef],
    ) -> Result<(String, Vec<FrozenFrame>), RunError> {
        if destination != "file://" || !frames.is_empty() {
            return Err(RunError::UnsupportedScope);
        }
        Ok((destination.to_owned(), Vec::new()))
    }
    async fn bind_dispatch(
        &self,
        tx: &mut Tx<'_>,
        caller: Caller<'_>,
        dispatch: &Value,
    ) -> Result<Uuid, RunError> {
        permit::bind_in(
            tx,
            self.encryption,
            caller.agent_id,
            &self.origin.context(&self.configuration),
            self.permit,
            dispatch,
        )
        .await?;
        Ok(self.permit)
    }
}

pub(crate) async fn admit_managed_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
    permit: Uuid,
    request: Request,
    invocation_key: Option<String>,
) -> Result<ResultView, RunError> {
    let (origin, manager, configuration, files) =
        context(tx, agent, token, request.operation).await?;
    let runtime = Admission {
        encryption,
        permit,
        origin,
        manager,
        configuration,
        files,
    };
    let root = storage::configured_file_root();
    admission::admit_in(
        tx,
        Some(encryption),
        &runtime,
        Caller {
            agent_id: agent,
            work_id: None,
            runtime: "internal",
        },
        Intent {
            request,
            destination: "file://".to_owned(),
            frames: Vec::new(),
            invocation_key,
        },
        root.as_deref(),
    )
    .await
}

/// The approval ledger has already checked the argument and configuration
/// fingerprints. A replay reads only the original operation, never advancing it.
pub(crate) async fn replay_managed_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
    permit: Uuid,
) -> Result<ResultView, RunError> {
    let rows: Vec<(Uuid, Value, Option<String>)> = sqlx::query_as(
        "SELECT g.id,g.input,p.deferred_payload_fingerprint FROM public.multimedia_generations g
         JOIN public.service_action_authorizations p ON p.id=$1 AND p.agent_id=g.agent_id
           AND p.capability_name=g.input->'request'->>'operation' AND p.dispatch_expected
           AND p.context_key=$2 AND p.runtime='internal' AND p.runtime_grant_id IS NULL
           AND p.runtime_grant_ref IS NULL AND p.source='mcp' AND p.capability_kind='tool'
         WHERE g.agent_id=$3 AND g.work_id IS NULL AND g.checkpoint->>'multimedia_executor'='rust'
           AND g.input->>'runtime'='internal' AND g.input->>'destination'='file://'
           AND g.dispatch->>'authorization_permit'=$1::uuid::text AND g.dispatch->'input'=g.input
         LIMIT 2",
    )
    .bind(permit)
    .bind(format!("principal:{token}"))
    .bind(agent)
    .fetch_all(&mut **tx)
    .await?;
    let [(id, input, expected)] = rows.as_slice() else {
        return Err(RunError::Unauthorized);
    };
    if !crate::app::services::deferred::matches_payload(
        encryption,
        &serde_json::json!({"input":input}),
        expected.as_deref(),
    ) {
        return Err(RunError::Unauthorized);
    }
    let (_, _, _, files) = context(
        tx,
        agent,
        token,
        serde_json::from_value(input["request"]["operation"].clone())
            .map_err(|_| RunError::InvalidCheckpoint)?,
    )
    .await?;
    if input["file_account"] != serde_json::json!(files) {
        return Err(RunError::Unauthorized);
    }
    admission::read_in(tx, agent, *id).await
}
