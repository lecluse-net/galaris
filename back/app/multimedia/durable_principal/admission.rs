//! Admission and binding happen inside the MCP approval owner's transaction.
//! The token and permit identifiers are resolved by that owner, never by the tool.
use super::{Origin, live_in};
use crate::{
    app::{
        connection::capabilities::{self, Capability, Kind, State},
        llm::{model_admission::specialist, store::InferenceAuthority},
        multimedia::{
            admission::{
                self, AdmissionRuntime, Caller, FrameRef, FrozenFrame, Intent,
            },
            contracts::{Operation, Request},
            native_effects::specialty,
            permit, provider, ResultView, RunError,
            store::{check_managed_store_in, read_in},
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
    access: Access,
}

struct Access {
    origin: Origin,
    manager: i32,
    configuration: Value,
    files: (i32, i32),
}

async fn context(
    tx: &mut Tx<'_>,
    agent: i32,
    token: i32,
    operations: &[Operation],
) -> Result<(Access, Vec<Operation>), RunError> {
    let mut declarations = Vec::with_capacity(operations.len());
    for &operation in operations {
        declarations.push(Capability {
            name: permit::function(operation)?.name,
            kind: Kind::Tool,
            default: State::Ask,
            native: true,
        });
    }
    let service = capabilities::lock_service_policy_by_code(tx, "multimedia")
        .await?
        .ok_or(RunError::Unauthorized)?;
    let connection = crate::app::connection::runtime::lock_active_account(
        tx, agent, service, "multimedia",
    )
    .await?
    .ok_or(RunError::Unauthorized)?;
    let policies = match capabilities::tool_policies(tx, service, Some(connection), &declarations).await {
        Ok(policies) => policies,
        Err(capabilities::Error::Storage(error)) => return Err(RunError::Database(error)),
        Err(_) => return Err(RunError::Unauthorized),
    };
    let granted: Vec<_> = operations.iter().zip(policies)
        .filter_map(|(&operation, policy)| {
            matches!(policy.effective_state, State::Ask | State::Enabled).then_some(operation)
        })
        .collect();
    if granted.is_empty() {
        return Err(RunError::Unauthorized);
    }
    let origin = Origin {
        context_key: format!("principal:{token}"),
        service_id: Some(service),
        connection_id: Some(connection),
    };
    let (manager, configuration, files) = live_in(tx, &origin, agent).await?;
    Ok((Access { origin, manager, configuration, files }, granted))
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
    let model = specialist::select_in(
        tx,
        Some(encryption),
        agent,
        Some(manager),
        specialty(operation)?,
        None,
    )
    .await
    .map_err(RunError::Admission)?;
    if !provider::supported_model(
        permit::function(operation)?.name,
        &model.binding.provider_code,
        &model.binding.model,
    ) {
        return Err(RunError::InvalidCheckpoint);
    }
    Ok(serde_json::json!({
        "eligible": true, "model": model.binding, "pricing": model.pricing_snapshot
    }))
}

async fn available(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
    operations: &[Operation],
) -> Result<Vec<Operation>, sqlx::Error> {
    let (access, granted) = match context(tx, agent, token, operations).await {
        Ok(allowed) => allowed,
        Err(RunError::Database(error)) => return Err(error),
        Err(_) => return Ok(Vec::new()),
    };
    let Some(root) = storage::configured_file_root() else {
        return Ok(Vec::new());
    };
    match check_managed_store_in(tx, &root).await {
        Ok(()) => {}
        Err(RunError::Database(error)) => return Err(error),
        Err(_) => return Ok(Vec::new()),
    }
    let Ok(specialties) = granted
        .iter()
        .copied()
        .map(specialty)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(Vec::new());
    };
    let models = specialist::eligible_models_in(tx, encryption, agent, access.manager, &specialties)
        .await?;
    Ok(granted.into_iter().zip(models).filter_map(|(op, model)| {
        let binding = model?;
        let function = permit::function(op).ok()?;
        provider::supported_model(function.name, &binding.provider_code, &binding.model).then_some(op)
    }).collect())
}

/// One MCP discovery shares its live account, policies and writable store
/// checks. Each operation still needs its own configured specialist.
pub(crate) async fn generation_offers_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
) -> Result<Vec<Operation>, sqlx::Error> {
    use Operation::{MusicGenerate, SoundGenerate, VideoGenerate};
    available(tx, encryption, agent, token, &[SoundGenerate, MusicGenerate, VideoGenerate]).await
}

pub(crate) async fn generation_available_in(
    tx: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    token: i32,
    operation: Operation,
) -> Result<bool, sqlx::Error> {
    Ok(!available(tx, encryption, agent, token, &[operation]).await?.is_empty())
}

impl AdmissionRuntime for Admission<'_> {
    fn file_account(&self) -> Option<(i32, i32)> {
        Some(self.access.files)
    }
    async fn authorize_generation(
        &self,
        _: &mut Tx<'_>,
        _: Caller<'_>,
        _: Operation,
    ) -> Result<InferenceAuthority, RunError> {
        Ok(InferenceAuthority {
            requester_user_id: Some(self.access.manager),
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
            &self.access.origin.context(&self.access.configuration),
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
    let (access, _) = context(tx, agent, token, &[request.operation]).await?;
    let runtime = Admission {
        encryption,
        permit,
        access,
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
    let operation = serde_json::from_value(input["request"]["operation"].clone())
        .map_err(|_| RunError::InvalidCheckpoint)?;
    let (access, _) = context(tx, agent, token, &[operation]).await?;
    if input["file_account"] != serde_json::json!(access.files) {
        return Err(RunError::Unauthorized);
    }
    read_in(tx, agent, *id).await
}
