//! Orchestration side of the physical call boundary.
use super::{analysis_read, native_skills, round_memory, tools, turn_prompt::TurnPrompt};
use crate::app::inference::{
    contracts::Output,
    model_admission::AdmissionError,
    turns::{Prepared, Resume, Session, Start, TurnDriver, Tx},
};
use crate::app::{memory::round_context::Embedding, skill::runtime::EagerCatalogue};
use crate::{
    app::{
        inference::{
            contracts::{AIResult, InferenceError, InferenceRequest},
            model_admission::decision::DecisionProfileBinding,
            rig::ToolTurn,
            store::{CallAccounting, Claim, InferenceAuthority, StoreError},
            worker::CallScope,
        },
        mcp::native::Context,
    },
    core::crypto::Encryption,
};
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) struct Turns;

impl TurnDriver for Turns {
    type History = tools::Chain;
    type Turn = tools::Turn;
    type Pending = tools::Continuation;
    type Catalogue = EagerCatalogue;
    type Memory = Embedding;

    const PROCESS: &'static str = tools::process::SOURCE;
    const SUMMARY: &'static str = tools::summary::SOURCE;

    async fn resume(session: Session<'_>) -> Result<Resume<Self::History>, InferenceError> {
        let Session {
            store,
            pool,
            request,
            claim,
            encryption,
            shutdown,
        } = session;
        tools::resume(store, pool, request, claim, encryption, shutdown).await
    }

    async fn memory(session: Session<'_>) -> Option<Self::Memory> {
        let Session {
            store,
            pool,
            request,
            claim,
            encryption,
            shutdown,
        } = session;
        round_memory::prepare(store, pool, encryption, claim, request, shutdown).await
    }

    fn more(history: &Self::History) -> bool {
        history.more()
    }

    fn wire(turn: &Self::Turn) -> ToolTurn {
        turn.wire()
    }

    fn contains_receipts(turn: &Self::Turn) -> bool {
        turn.contains_receipts()
    }

    async fn advance(
        session: Session<'_>,
        id: Uuid,
        history: &Self::History,
    ) -> Result<Result<Self::Pending, InferenceError>, StoreError> {
        let Session {
            store,
            pool,
            request,
            claim,
            encryption,
            shutdown,
        } = session;

        let mut tx = pool.begin().await?;
        match history
            .continue_turn(store, &mut tx, claim, id, request, encryption, shutdown)
            .await
        {
            Ok(progress) => tools::commit_progress(store, pool, claim, tx, progress)
                .await
                .map(Ok),
            Err(error) => {
                tx.rollback().await?;
                Ok(Err(error))
            }
        }
    }

    async fn run(
        session: Session<'_>,
        action: Self::Pending,
    ) -> Result<Option<Box<Self::History>>, InferenceError> {
        let Session {
            store,
            pool,
            request,
            claim,
            encryption,
            shutdown,
        } = session;
        action
            .run(store, pool, encryption, claim, request, shutdown)
            .await
    }

    async fn catalogue(
        tx: &mut Tx<'_>,
        request: &InferenceRequest,
    ) -> Result<Option<Self::Catalogue>, StoreError> {
        // Agent changes take the catalogue fence before locking the agent.
        if native_skills::applies(request) {
            Ok(Some(EagerCatalogue::lock(tx).await?))
        } else {
            Ok(None)
        }
    }

    async fn admit(
        pool: &PgPool,
        tx: &mut Tx<'_>,
        context: Context,
        claim: &Claim,
        request: &InferenceRequest,
        start: Start<'_, Self::History>,
        encryption: Option<&Encryption>,
    ) -> Result<Option<Self::Turn>, InferenceError> {
        let previous = match start {
            Start::Interrupted(id) => {
                return tools::Turn::recover(
                    tx,
                    context,
                    request,
                    &claim.request,
                    id,
                    true,
                    encryption,
                )
                .await;
            }
            Start::Recover(id) => {
                return tools::Turn::recover(
                    tx,
                    context,
                    request,
                    &claim.request,
                    id,
                    false,
                    encryption,
                )
                .await;
            }
            Start::Continue(history) => Some(history),
            Start::Initial => None,
        };
        tools::Turn::admit(
            pool,
            tx,
            context,
            &claim.request,
            request.run_id,
            previous,
            encryption,
            matches!(request.output, Output::Text).then_some(request.llm_id),
        )
        .await
    }

    async fn remainder(
        tx: &mut Tx<'_>,
        claim: &Claim,
        turn: &Self::Turn,
    ) -> Result<Option<(Uuid, Box<Self::History>)>, InferenceError> {
        let pending = turn.remainder();
        if pending.is_some() {
            tools::verify_lease(tx, claim).await?;
        }
        Ok(pending)
    }

    async fn prepare(
        tx: &mut Tx<'_>,
        claim: &Claim,
        request: &InferenceRequest,
        encryption: Option<&Encryption>,
        agent: i32,
        round: Option<Uuid>,
        requester: Option<i32>,
        turn: Option<&Self::Turn>,
        catalogue: Option<Self::Catalogue>,
        memory: Option<&Self::Memory>,
        recovering: bool,
    ) -> Result<Prepared, StoreError> {
        // Bind the grants before publishing the first private text frame.
        let mut private_preview = false;
        if round.is_some()
            && request.purpose == "conversation.text"
            && claim.authority.conversation_image.is_none()
            && claim.authority.work_gateway.is_none()
            && claim.request.get("run_file").is_some()
            && let Some(turn) = turn.filter(|turn| turn.contains_receipts())
        {
            turn.seal_context(tx, encryption)
                .await
                .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            private_preview = true;
        }
        let (instructions, memory_trace) = TurnPrompt {
            agent_id: Some(agent),
            round_id: round,
            memory_requester: requester,
            tools: turn,
        }
        .prepare(tx, catalogue, request, memory, recovering)
        .await?;
        Ok(Prepared {
            instructions,
            memory_trace,
            private_preview,
        })
    }

    async fn settle(
        session: Session<'_>,
        turn: &Self::Turn,
        call_id: Uuid,
        result: &mut AIResult,
        accounting: CallAccounting,
        interrupted: bool,
        private_preview: bool,
        cancellation: &CancellationToken,
    ) -> Result<Option<Self::Pending>, StoreError> {
        let Session {
            store,
            pool,
            claim,
            encryption,
            shutdown,
            ..
        } = session;
        let mut tx = pool.begin().await?;
        if result.success {
            if let Err(error) = turn.verify_reply(&mut tx, encryption).await {
                result.fail(error);
            } else if result.metadata.get("finish_reason").and_then(Value::as_str)
                == Some("tool_calls")
            {
                if cancellation.is_cancelled() || shutdown.is_cancelled() {
                    result.fail(InferenceError::Cancelled);
                } else {
                    match Box::pin(turn.invoke(
                        store,
                        &mut tx,
                        call_id,
                        result,
                        claim.lease.inference_id,
                        encryption,
                    ))
                    .await
                    {
                        Ok(progress) => {
                            store
                                .finish_tool_turn_in(
                                    &mut tx,
                                    &claim.lease,
                                    call_id,
                                    result,
                                    accounting,
                                )
                                .await?;
                            return Box::pin(tools::commit_progress(
                                store, pool, claim, tx, progress,
                            ))
                            .await
                            .map(Some);
                        }
                        Err(error) => {
                            tx.rollback().await?;
                            tx = pool.begin().await?;
                            result.fail(error);
                        }
                    }
                }
            } else if result
                .messages
                .iter()
                .any(|message| message.tool_arguments.is_some())
            {
                result.fail(InferenceError::Protocol("Incomplete native tool response"));
            } else if !private_preview
                && let Err(error) = turn.seal_context(&mut tx, encryption).await
            {
                tx.rollback().await?;
                tx = pool.begin().await?;
                result.fail(error);
            }
        }
        if !result.success {
            result.messages.clear();
        }
        result.tools_used = turn.used();
        result.usage.tool_calls = turn.tool_calls();
        store
            .settle_call_in(
                &mut tx,
                &claim.lease,
                call_id,
                result,
                accounting,
                interrupted,
            )
            .await?;
        tx.commit().await?;
        Ok(None)
    }

    async fn authorize_child(
        tx: &mut Tx<'_>,
        claim: &Claim,
        encryption: Option<&Encryption>,
        count: bool,
    ) -> Result<CallScope, InferenceError> {
        match claim.authority.source_kind.as_deref() {
            Some(Self::PROCESS) => tools::process::authorize(tx, claim, encryption, count).await,
            Some(Self::SUMMARY) => tools::summary::authorize(tx, claim, count).await,
            _ => Err(InferenceError::Forbidden),
        }
    }

    fn owns_reply_decision(
        id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
        binding: &DecisionProfileBinding,
        stored: &Value,
    ) -> bool {
        tools::process::owns_reply_decision(id, request, authority, binding, stored)
    }

    async fn authorize_reply_decision(
        tx: &mut Tx<'_>,
        id: Uuid,
        authority: &InferenceAuthority,
        stored: &Value,
        key: Option<&Encryption>,
    ) -> Result<(), InferenceError> {
        tools::process::authorize_reply_decision(tx, id, authority, stored, key).await
    }

    fn owns_analysis(auth: &InferenceAuthority) -> bool {
        analysis_read::analyze::owns(auth)
    }

    async fn admit_analysis(
        tx: &mut Tx<'_>,
        id: Uuid,
        auth: &InferenceAuthority,
        request: &InferenceRequest,
    ) -> Result<i32, InferenceError> {
        analysis_read::analyze::admit(tx, id, auth, request).await
    }
}
