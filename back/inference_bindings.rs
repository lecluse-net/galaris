//! Bind source checks without transferring the transaction or authority.
use crate::app::{
    conversation, goal,
    inference::source_requests::*,
    lab::worker::inference as lab,
    memory::{acquisition::extraction, deduplication},
};

crate::app::inference::provider_wire::connect!(
    crate::app::inference::provider_wire,
    crate::bridge::openai::llm
);
crate::app::inference::provider_wire::messages::connect!(
    crate::app::inference::provider_wire::messages,
    crate::bridge::anthropic::messages
);

impl WorkControl for crate::app::work::Control {
    fn changed(&mut self) -> crate::core::events::Reply<'_, ()> {
        Box::pin(self.changed())
    }
}

use crate::{app::inference::subscription, bridge::openai::codex};

fn session(provider: codex::CodexSession) -> subscription::CodexSession {
    let rejected = provider.rejected_credential_binding().map(|binding| {
        let refresh: subscription::CodexCredentialBinding =
            std::sync::Arc::new(move |pool, client, key| {
                Box::pin(async move {
                    codex::refresh_after_rejection(pool, client, key, binding)
                        .await
                        .map(session)
                })
            });
        refresh
    });
    subscription::CodexSession {
        revision: provider.credential_revision(),
        rejected,
        driver: Box::new(move |endpoint, model| {
            crate::bridge::rig::RigDriver::new_codex(endpoint, model, provider)
        }),
    }
}

pub(super) fn bind() {
    use crate::app::{
        conversation::deep_tools, inference::embedded_requests as embedded,
        services::team_directory as directory,
    };
    embedded::DIRECTORY
        .set(embedded::Directory {
            name: |read| directory::DirectoryRead::from(read).name(),
            wire_name: |read| directory::DirectoryRead::from(read).wire_name(),
            schema: |read| directory::DirectoryRead::from(read).schema(),
            description: |read| directory::DirectoryRead::from(read).description(),
            valid: |read, args| directory::DirectoryRead::from(read).valid_arguments(args),
            member_team_id: directory::DirectoryRead::member_team_id,
            commitment: |history, read| {
                crate::bridge::claude_agent::tool_history_commitment_for(history, read.into())
            },
        })
        .unwrap_or_else(|_| panic!("directory already bound"));
    embedded::AUTHORIZE_READ
        .subscribe(|(db, agent, read)| {
            Box::pin(async move {
                directory::authorize_read(db, agent, read.into())
                    .await
                    .map(Into::into)
            })
        })
        .expect("authorize_read already bound");
    embedded::LOCK_PROPOSAL_SCOPE
        .subscribe(|(db, agent, read)| {
            Box::pin(async move {
                directory::lock_proposal_scope(db, agent, read.into())
                    .await
                    .map(Into::into)
            })
        })
        .expect("lock_proposal_scope already bound");
    embedded::REQUIRES_APPROVAL
        .subscribe(|(db, agent)| {
            Box::pin(async move {
                directory::lock_policy(db, agent)
                    .await
                    .map(|(_, mode, _)| matches!(mode, directory::PolicyMode::Ask))
            })
        })
        .expect("requires_approval already bound");
    embedded::INITIAL_BINDING_FOR
        .subscribe(|(db, key, claim, read)| {
            Box::pin(async move {
                deep_tools::DeepTeamDirectory::initial_binding_for(db, key, claim, read.into())
                    .await
                    .map(|b| b.map(Into::into))
            })
        })
        .expect("initial_binding_for already bound");
    embedded::VERIFY_LIVE_LIST_HISTORY
        .subscribe(|(db, key, claim, history)| {
            Box::pin(deep_tools::verify_live_list_history(
                db, key, claim, history,
            ))
        })
        .expect("verify_live_list_history already bound");
    embedded::VERIFY_LIST_RECEIPTS
        .subscribe(|(db, key, claim, history, missing)| {
            Box::pin(deep_tools::verify_list_receipts(
                db, key, claim, history, missing,
            ))
        })
        .expect("verify_list_receipts already bound");
    embedded::VALIDATE_LIVE_DIRECTORY_RECEIPT
        .subscribe(|(db, key, claim, read, receipt, error)| {
            Box::pin(deep_tools::validate_live_directory_receipt(
                db,
                key,
                claim,
                read.into(),
                receipt,
                error,
            ))
        })
        .expect("validate_live_directory_receipt already bound");
    embedded::OPEN_RESUME
        .subscribe(|(db, key, claim)| {
            Box::pin(async move {
                conversation::approval_wait::open_resume(db, key, claim)
                    .await
                    .map(|value| (&value).into())
            })
        })
        .expect("open_resume already bound");
    embedded::AUTHORIZE_EMBEDDED
        .subscribe(|(db, key, claim, image)| {
            Box::pin(async move {
                let auth = match image {
                    Some(source) => {
                        conversation::image_input::authorize_claude_image(db, claim, key, source)
                            .await?
                    }
                    None => conversation::inference::authorize_deep(db, claim, Some(key)).await?,
                };
                Ok(embedded::Authority {
                    checkout: auth.has_checkout(),
                    requester_user_id: auth.requester_user_id,
                    correlation_ref: auth.correlation_ref,
                    request_limit: auth.request_limit,
                    lease_until: auth.lease_until,
                })
            })
        })
        .expect("authorize_embedded already bound");

    subscription::SUBSCRIPTION
        .set(subscription::Subscription {
            pinned: codex::is_pinned_endpoint,
            load: |pool, client, key, provider, owner, refresh| {
                Box::pin(async move {
                    codex::load_session(pool, client, key, provider, owner, refresh)
                        .await
                        .map(session)
                })
            },
            revision: |db, provider, owner| {
                Box::pin(codex::current_credential_revision(db, provider, owner))
            },
        })
        .unwrap_or_else(|_| panic!("subscription transport already bound"));
    use crate::app::{harnesses, inference::direct};
    direct::TARGET
        .subscribe(|tx| {
            Box::pin(async move {
                let (reference, policy, capabilities) =
                    harnesses::configuration::direct_internal_target(tx)
                        .await
                        .map_err(|_| "storage")?;
                Ok((
                    reference,
                    direct::ExecutionPolicy {
                        max_result_bytes: policy.max_result_bytes,
                        execution_timeout_seconds: policy.execution_timeout_seconds,
                        idle_timeout_seconds: policy.idle_timeout_seconds,
                    },
                    capabilities,
                ))
            })
        })
        .expect("direct target already bound");
    use crate::app::inference::round_requests as rounds;
    use conversation::work_command::worker;
    rounds::NATIVE_ROUND_SOURCE
        .subscribe(|(pool, id, request, authority)| {
            Box::pin(conversation::execution::native_round_source(
                pool, id, request, authority,
            ))
        })
        .expect("native_round_source already bound");
    rounds::CHECK_PREPARATION
        .subscribe(|(pool, id, frozen, authority)| {
            Box::pin(worker::check_in_flight(pool, id, frozen, authority))
        })
        .expect("check_preparation already bound");

    QUESTION
        .subscribe(|(tx, agent, user, role, room, external)| {
            Box::pin(crate::app::messenger::questions::authorize_question(
                tx, agent, user, role, room, external,
            ))
        })
        .expect("question authorization already bound");
    ACCOUNTING_AGENT
        .subscribe(|(tx, headers)| Box::pin(mcp::accounting_agent(tx, headers)))
        .expect("accounting agent already bound");
    use crate::app::{inference::gateway, mcp, services::runtime_grants};
    gateway::RESOLVE
        .subscribe(|(tx, bearer, key, credential, deep)| {
            Box::pin(async move {
                let Some((agent, token)) = mcp::system::authenticate(tx, bearer).await? else {
                    return Ok(None);
                };
                runtime_grants::runtime_gateway(tx, key, credential, agent, token, deep).await
            })
        })
        .expect("gateway resolver already bound");
    gateway::VALIDATE
        .subscribe(|(grant, tx, key)| Box::pin(runtime_grants::valid_gateway(grant, tx, key)))
        .expect("gateway validator already bound");
    use crate::app::{contact::acquisition::source, inference::contact};
    contact::REQUESTER
        .subscribe(|(db, kind, reference, agent)| {
            Box::pin(source::requester(db, kind, reference, agent))
        })
        .expect("contact requester already bound");
    contact::AUTHORIZE
        .subscribe(|(db, id, token, agent, user, prompt, decision)| {
            Box::pin(source::authorize(
                db, id, token, agent, user, prompt, decision,
            ))
        })
        .expect("contact authorization already bound");
    SOURCES
        .set(Sources {
            work_control: |pool, id| Box::new(crate::app::work::Control::subscribe(pool, id)),
            external_driver: harnesses::external::DRIVER,
            tracking_kind: goal::TRACKING_SOURCE_KIND,
            tracking_scope: goal::tracking_scope,
            owns_lab: lab::owns_inference,
            owns_duplicate: deduplication::owns,
            duplicate_purpose: deduplication::PURPOSE,
            capture_kind: extraction::SOURCE,
            preparation_purpose: worker::is_preparation_purpose,
            preparation_operation: worker::is_preparation_operation,
            valid_call_id: conversation::deep_tools::valid_call_id,
        })
        .unwrap_or_else(|_| panic!("inference sources already bound"));
    TRACKING
        .subscribe(|(tx, id, request, authority)| {
            Box::pin(goal::authorize_tracking_call_in(tx, id, request, authority))
        })
        .expect("tracking already bound");
    TRACKING_IN_FLIGHT
        .subscribe(|(pool, id, request, authority)| {
            Box::pin(goal::authorize_tracking_call(pool, id, request, authority))
        })
        .expect("tracking check already bound");
    LAB.subscribe(|(db, id, request, authority)| {
        Box::pin(lab::authorize_inference(db, id, request, authority))
    })
    .expect("lab already bound");
    DUPLICATE
        .subscribe(|(tx, request, authority, agent, role)| {
            Box::pin(deduplication::authorize_call(
                tx, request, authority, agent, role,
            ))
        })
        .expect("duplicate check already bound");
    CAPTURE
        .subscribe(|(tx, claim)| Box::pin(extraction::authorize(tx, claim)))
        .expect("capture already bound");
}

use crate::app::{
    inference::{self, process as model},
    process::{self, capabilities},
};

fn selector(input: &capabilities::Selector) -> model::Selector {
    match input {
        capabilities::Selector::Gate { profile, alternate } => model::Selector::Gate {
            profile: *profile,
            alternate: *alternate,
        },
        capabilities::Selector::Text { profile, tier } => model::Selector::Text {
            profile: *profile,
            tier: tier.clone(),
        },
    }
}

pub(super) fn subscribe_process() {
    model::RECORD
        .subscribe(|(tx, node, attempt, id, prompt)| {
            Box::pin(process::record_attempt(tx, node, attempt, id, prompt))
        })
        .expect("process attempt already bound");
    model::AUTHORIZE
        .subscribe(|(db, d, prompt)| {
            Box::pin(async move {
                let occurrence = capabilities::Occurrence {
                    run: d.run,
                    node: d.node,
                    agent: d.agent,
                    attempt: d.attempt,
                    requester: d.requester,
                    task: d.task,
                    identity: d.identity(),
                };
                Ok(process::authorize_decision(db, &occurrence, prompt)
                    .await?
                    .as_ref()
                    .map(selector))
            })
        })
        .expect("process decision already bound");
    capabilities::CONSUMPTION
        .subscribe(|(db, runs, include_deleted)| {
            Box::pin(model::consumption(db, runs, include_deleted))
        })
        .expect("unique Process consumption responder");
    capabilities::WAITING_MODELS
        .subscribe(|(db, ids)| Box::pin(model::waiting(db, ids)))
        .expect("unique pending model responder");
    capabilities::STOP_INFERENCE
        .subscribe(|(db, run, node, attempt, id)| {
            Box::pin(async move {
                inference::store::stop_process_decision(db, run, node, attempt, id)
                    .await
                    .map_err(|_| crate::core::http::ApiError::internal())
            })
        })
        .expect("unique inference cancellation responder");
    capabilities::INFERENCE
        .subscribe(|(tx, request)| {
            Box::pin(async move {
                let capabilities::ModelRequest {
                    pool,
                    run,
                    node,
                    agent,
                    attempt,
                    pending,
                    selector: target,
                    prompt,
                    inputs,
                    task,
                } = request;
                let target = selector(target);
                let result = model::execute(
                    tx,
                    model::ModelRequest {
                        pool,
                        run,
                        node,
                        agent,
                        attempt,
                        pending,
                        selector: &target,
                        prompt,
                        inputs,
                        task,
                    },
                )
                .await?;
                Ok(match result {
                    model::ModelReply::Waiting => capabilities::ModelReply::Waiting,
                    model::ModelReply::Deferred => capabilities::ModelReply::Deferred,
                    model::ModelReply::Failed => capabilities::ModelReply::Failed,
                    model::ModelReply::Decided(value) => capabilities::ModelReply::Decided(value),
                })
            })
        })
        .expect("unique inference responder");
    capabilities::MODEL_INPUT
        .subscribe(|(db, run, node, attempt)| {
            Box::pin(model::occurrence_input(db, run, node, attempt))
        })
        .expect("unique model input responder");
    capabilities::CALLS
        .subscribe(|(db, runs)| Box::pin(model::calls(db, runs)))
        .expect("unique model calls responder");
    capabilities::PROFILES
        .subscribe(|db| Box::pin(model::profiles(db)))
        .expect("unique profiles responder");
}

use crate::app::process::capabilities::CapabilityError;

impl From<CapabilityError> for inference::contracts::InferenceError {
    fn from(error: CapabilityError) -> Self {
        match error {
            CapabilityError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            CapabilityError::Unavailable(detail) => Self::Unavailable(detail),
            CapabilityError::Forbidden => Self::Forbidden,
            CapabilityError::Storage => Self::Storage,
        }
    }
}

impl From<inference::contracts::InferenceError> for CapabilityError {
    fn from(error: inference::contracts::InferenceError) -> Self {
        use inference::contracts::InferenceError;
        match error {
            InferenceError::InvalidRequest(detail) => Self::InvalidRequest(detail),
            InferenceError::Forbidden | InferenceError::ConnectionDenied => Self::Forbidden,
            _ => Self::Storage,
        }
    }
}

use crate::app::inference::{
    contracts::{InferenceError, InferenceRequest},
    store::InferenceAuthority,
};
use uuid::Uuid;
impl inference::round_requests::RoundSources for Bindings {
    type Native = conversation::inference::NativeRoundSource;
    type Preparation = conversation::work_command::worker::ObjectiveSource;
    fn same_source(previous: &Self::Native, current: &Self::Native) -> bool {
        previous.same_source(current)
    }
    fn permits(source: &Self::Native, request: &InferenceRequest) -> bool {
        source.permits(request)
    }
    fn identity(source: &Self::Native) -> (i32, Uuid, chrono::DateTime<chrono::Utc>) {
        (source.requester(), source.round_id(), source.lease_until())
    }
    fn preparation_identity(source: &Self::Preparation) -> (i32, Uuid) {
        (source.requester(), source.round_id())
    }
    fn matches_journal(
        source: &Self::Native,
        id: Uuid,
        authority: &InferenceAuthority,
        agent: Option<i32>,
        request: &InferenceRequest,
    ) -> bool {
        source.matches_journal(id, authority, agent, request)
    }
    fn matches_preparation(
        source: &Self::Preparation,
        id: Uuid,
        frozen: &serde_json::Value,
        authority: &InferenceAuthority,
        call: &inference::store::CallAdmission<'_>,
    ) -> bool {
        source.matches_journal(id, frozen, authority, call)
    }
    async fn recheck(
        source: &Self::Native,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ) -> Result<Self::Native, InferenceError> {
        source.recheck(tx).await
    }
}

mod tools {
    use crate::app::{
        inference::tool_adapter::{ToolAdapter, Visible},
        mcp::native::{self, console::work},
    };
    use crate::{
        app::inference::{
            contracts::{AIMessage, InferenceError},
            round_requests::DeepClaim,
            turns::Tx,
            work_calls::WorkClaim,
        },
        core::crypto::Encryption,
    };
    use serde_json::{Map, Value};
    use sqlx::{PgConnection, PgPool};
    use uuid::Uuid;
    impl ToolAdapter for super::Bindings {
        type Context = native::Context;
        type Tool = work::WorkTool;
        type Grant = work::Grant;
        type Receipt = native::ToolReceipt;
        type Exchange = work::Exchange;
        type Definition = native::Definition;

        fn work(claim: WorkClaim, lease_token: Uuid) -> Self::Context {
            native::Context::Work { claim, lease_token }
        }
        fn deep(claim: DeepClaim, requester: i32, key: Encryption) -> Self::Context {
            native::Context::Deep {
                claim,
                requester,
                key: Some(key),
                terminal_at: None,
            }
        }
        fn parse(name: &str) -> Option<Self::Tool> {
            work::WorkTool::from_wire_name(name)
        }
        fn name(tool: &Self::Tool) -> &str {
            tool.name()
        }
        fn canonicalize(tool: &Self::Tool, entry: &mut Value) {
            tool.canonicalize(entry)
        }
        fn valid(tool: &Self::Tool, args: &Value) -> bool {
            tool.valid_arguments(args)
        }
        fn matches_names<'a>(grant: Self::Grant, names: impl IntoIterator<Item = &'a str>) -> bool {
            grant.matches_names(names)
        }
        fn exchange(
            id: String,
            tool: Self::Tool,
            input: Map<String, Value>,
            content: String,
            rejected: bool,
        ) -> Self::Exchange {
            work::Exchange {
                id,
                tool,
                input,
                content,
                rejected,
            }
        }
        async fn recheck(
            grant: Self::Grant,
            tx: &mut Tx<'_>,
            context: &Self::Context,
            key: &Encryption,
        ) -> Result<Vec<Self::Definition>, InferenceError> {
            grant.recheck(tx, context, key).await
        }
        async fn restore(
            grant: Self::Grant,
            tx: &mut Tx<'_>,
            context: &Self::Context,
            key: &Encryption,
            restored: Option<usize>,
            body: &mut Map<String, Value>,
            entries: &[Self::Definition],
        ) -> Result<(), InferenceError> {
            grant
                .restore_history(tx, context, key, restored, body, entries)
                .await
        }
        fn declaration(entry: &Self::Definition) -> (&str, &str, &Value) {
            (&entry.name, &entry.description, &entry.schema)
        }
        async fn verify(
            grant: Self::Grant,
            tx: &mut Tx<'_>,
            context: &Self::Context,
            key: &Encryption,
            history: &[Self::Exchange],
            body: &Map<String, Value>,
            restored: Option<usize>,
        ) -> Result<(), InferenceError> {
            grant
                .verify_history(tx, context, key, history, body, restored)
                .await
        }
        async fn attest(
            pool: &PgPool,
            key: &Encryption,
            turn: Uuid,
            messages: &[AIMessage],
            tools: &[Value],
        ) -> Result<(), InferenceError> {
            work::attest(pool, key, turn, messages, tools).await
        }
        async fn visible(
            db: &mut PgConnection,
            agent: i32,
            run: Uuid,
            reads: Vec<Self::Receipt>,
        ) -> Result<Vec<Visible>, sqlx::Error> {
            Ok(native::trace::visible(db, agent, run, reads)
                .await?
                .into_iter()
                .map(|r| Visible {
                    turn: r.call.turn_id,
                    operation: r.call.operation_id,
                    name: r.call.tool_name,
                    arguments: r.call.arguments,
                    rejected: r.rejected,
                    content: r.content,
                })
                .collect())
        }
        fn projected(value: &Value) -> Value {
            native::trace::projected(value)
        }
        fn output(value: Value) -> Value {
            native::trace::output(value)
        }
        #[cfg(test)]
        fn command_fixture(name: &str) -> (Self::Grant, Value, &'static str) {
            let tool = work::WorkTool::from_name(name).unwrap();
            let work::WorkTool::Command(op) = &tool else {
                panic!("expected command tool")
            };
            (
                work::Grant::only(tool.clone()),
                op.schema(),
                op.tool().description,
            )
        }
    }
}

pub(crate) struct Bindings;
impl inference::rig::RigAdapter for Bindings {
    type Driver = crate::bridge::rig::RigDriver;
    type Media = crate::bridge::rig::RigMedia;
    type Call<'a> = crate::bridge::rig::PhysicalRigCall<'a>;
    fn valid_compaction_item(item: &serde_json::Value) -> bool {
        crate::bridge::rig::valid_compaction_item(item)
    }
    fn desktop_frame(jpeg: Vec<u8>) -> Result<rig_core::message::Message, InferenceError> {
        crate::bridge::rig::desktop_frame(jpeg)
    }
}
