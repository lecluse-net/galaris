use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde_json::Value;
use sqlx::PgPool;
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{
        harness::{
            contracts::{
                AIResult, InferenceError, InferenceOrigin, InferenceRequest, Output, UsageQuality,
            },
            inference::{InferenceFacade, OutputValidator, PhysicalAgentEvent},
        },
        conversation::{
            self,
            work_command::{queue as chat_work_queue, worker as work_preparation},
        },
        harness::native_skills,
        signals,
        skill::runtime::EagerCatalogue,
        work,
    },
    core::{
        params::{self, crypto::Encryption},
        storage,
    },
};

use super::{
    chat_proxy::{
        ExternalProtocol, NATIVE_RESPONSES_DOCUMENT, NATIVE_RESPONSES_TERMINAL,
        is_responses_stream_request, protocol_request,
    },
    model_admission::{
        AdmissionError, AdmittedModel, CodexAdmission, TokenPricing, WorkSource, admit_codex_retry,
        admit_direct_model, admit_model, admit_native_codex_model, admit_native_codex_retry, admit_work_model,
        openai_chat_model, openai_responses_model,
    },
    rig::{PhysicalRigCall, RigMedia},
    store::{
        CallAccounting, CallAdmission, Claim, ExecutionControl, InferenceStore,
        NativeCodexFollowup, OutputRetryDecision, OutputRetryTicket, PendingInference, StoreError,
    },
};

mod compact;
mod chat_journal;
mod round_memory;
pub(super) mod arbitration;
pub(crate) use arbitration::capacity_wakeup;
mod tools;
pub(super) use tools::process::{authorize_reply_decision, owns_reply_decision};
pub(crate) use tools::embedded::{complete as complete_work_tool, execute as execute_work_tool};
pub(crate) use tools::summary::{matches_memory_summary_input, memory_summary_request};
use crate::app::memory::acquisition::extraction as memory_capture;
#[cfg(test)]
pub(crate) mod tests;

const WORKER_INTERVAL: Duration = Duration::from_secs(1);
const MAX_ACTIVE_INFERENCES: usize = 8;
// At most one tool-free, source-owned child per active parent. Provider
// permits remain shared and the parent has released its own before enqueue.
const MAX_NESTED_INFERENCES: usize = MAX_ACTIVE_INFERENCES;
const MAX_BACKGROUND_INFERENCES: usize = MAX_ACTIVE_INFERENCES - 1;
const DEFAULT_CALL_TIMEOUT_MINUTES: u16 = 30;

pub(super) async fn call_timeout_minutes(pool: &PgPool) -> Result<u16, sqlx::Error> {
    Ok(params::stored_value(pool, "LLM_CALL_TIMEOUT_MINUTES")
        .await?
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| (1..=1440).contains(value))
        .unwrap_or(DEFAULT_CALL_TIMEOUT_MINUTES))
}

enum PhysicalOutcome {
    Desktop(Box<tools::desktop::Pending>),
    #[cfg(target_os="linux")]
    Screenshot(Box<tools::screenshot::Pending>),
    Process(Box<tools::process::Pending>),
    Summary(Box<tools::summary::Pending>),
    Mail(Box<tools::mail::Pending>),
    Probe(Box<tools::probe::Pending>),
    Deferred(Box<tools::PendingBatch>),
    #[cfg(target_os="linux")]
    Media(Box<tools::media::Pending>),
    Tools(Box<tools::Chain>),
    Settled,
    RecoverWork,
    RetryWithChat,
    RetryWithProfile,
    RetryWithCodex(CodexAdmission),
    RetryOutput(OutputRetryTicket),
}

enum NextCall {
    Tools(Uuid, Box<tools::Chain>),
    RecoverWork(Uuid),
    RestoreInterrupted(Uuid),
    Restored(Box<tools::Chain>),
    Chat(Uuid),
    Profile(Uuid, Option<Box<tools::Chain>>),
    ConnectionFallback,
    Codex(Uuid, CodexAdmission),
    Output(OutputRetryTicket),
}

#[derive(Default)]
struct CallScope {
    provider_turn: Option<arbitration::Ticket>,
    tools: Option<tools::Turn>,
    private_preview: bool,
    client_functions: Option<super::rig::ToolTurn>,
    opaque_input: Option<Vec<Value>>,
    agent_id: Option<i32>,
    work_lease: Option<Uuid>,
    work_id: Option<Uuid>,
    work_attempt_id: Option<Uuid>,
    round_id: Option<Uuid>,
    deep_session_id: Option<Uuid>,
    deep_submission_id: Option<Uuid>,
    origin_lease_until: Option<DateTime<Utc>>,
    output_validator: Option<OutputValidator>,
    eager_system_prompt: Option<String>,
    memory_requester: Option<i32>,
    memory_trace: Option<Value>,
}

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    shutdown: CancellationToken,
) {
    let store = InferenceStore::new(pool.clone());
    let mut active = JoinSet::new();
    let mut scheduled = HashMap::new();
    let mut waiting_for_rollout = false;
    let mut clock = signals::INFERENCE.clock(WORKER_INTERVAL);
    // Subscribe before discovery. An empty queue keeps Clock's five-minute
    // recovery scan unless the database reports an earlier lease. Busy pages,
    // failed discoveries and listener loss keep the short recovery cadence.
    let recovery = Duration::from_secs(5);
    let mut topic_clock = signals::TOPICS.clock(recovery);
    let mut analysis_clock = signals::ANALYSIS.clock(recovery);
    let mut cancellations = signals::ANALYSIS.clock(recovery);
    let mut conversations = signals::CONVERSATION.clock(recovery);
    let mut chat_work = signals::CHAT_WORK.clock(recovery);
    let mut queued_work_items = None;
    let mut admissions = JoinSet::new();
    let mut analysis = JoinSet::new();
    let mut topics = JoinSet::new();
    let cache = super::analysis_read::analyze::Cache::default();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            permit = crate::core::health::rollout::admitted(), if waiting_for_rollout => {
                // A cancelled handover may leave queued work without another
                // insertion. Rediscover under fresh ownership before claiming.
                drop(permit);
                waiting_for_rollout = false;
                clock.after(Duration::ZERO);
            }
            joined = active.join_next_with_id(), if !active.is_empty() => {
                clock.retry();
                match joined {
                    Some(Ok((work, ()))) => { scheduled.remove(&work); }
                    Some(Err(error)) => {
                        scheduled.remove(&error.id());
                        tracing::error!("An inference worker stopped unexpectedly");
                    }
                    None => {}
                }
            }
            _ = topic_clock.tick(), if topics.is_empty() => {
                let (pool, store, key) = (pool.clone(), store.clone(), encryption.clone());
                topics.spawn(async move {
                    crate::app::dream::live::tick(&pool, &store, key.as_deref()).await
                });
            }
            Some(result) = topics.join_next(), if !topics.is_empty() => {
                match result {
                    Ok(Ok((true, _))) => topic_clock.retry(),
                    Ok(Ok((false, next))) => topic_clock.deadline(Ok(next)),
                    Ok(Err(error)) => {
                        topic_clock.retry();
                        tracing::warn!(%error, "Could not advance live topic classification");
                    }
                    Err(error) => {
                        topic_clock.retry();
                        tracing::warn!(%error, "Live topic worker stopped");
                    }
                }
            }
            _ = analysis_clock.tick(), if analysis.is_empty() => {
                let (pool, store, cache) = (pool.clone(), store.clone(), cache.clone());
                analysis.spawn(async move {
                    super::analysis_read::analyze::tick_cached(&pool, &store, &cache).await
                });
            }
            // A long PDF conversion must not block other cancellations.
            _ = cancellations.tick() => {
                match super::analysis_read::drain_with_deadline(&pool).await {
                    Ok((0, next)) => cancellations.deadline(Ok(next)),
                    Ok(_) => cancellations.retry(),
                    Err(error) => {
                        cancellations.retry();
                        tracing::warn!(%error, "Could not settle cancelled document analyses");
                    }
                }
            }
            Some(result) = analysis.join_next(), if !analysis.is_empty() => {
                match result {
                    Ok(Ok((true, _))) => analysis_clock.retry(),
                    Ok(Ok((false, next))) => analysis_clock.deadline(Ok(next)),
                    Ok(Err(error)) => {
                        analysis_clock.retry();
                        tracing::warn!(%error, "Could not advance document analysis");
                    }
                    Err(error) => {
                        analysis_clock.retry();
                        tracing::warn!(%error, "Document analysis worker stopped");
                    }
                }
            }
            _ = conversations.tick() => {
                match conversation::execution::recover_terminal(&pool, &store, encryption.as_deref()).await {
                    Ok(true) => conversations.retry(),
                    Ok(false) => {}
                    Err(error) => {
                        conversations.retry();
                        tracing::warn!(%error, "Could not project completed conversation inferences");
                    }
                }
            }
            // A page of room and admission checks must not delay the very
            // inferences that release capacity. Keep a single ordered drain.
            _ = chat_work.tick(), if admissions.is_empty() => {
                let (pool, store, key) = (pool.clone(), store.clone(), encryption.clone());
                admissions.spawn(async move {
                    chat_work_queue::drain(&pool, &store, key.as_deref(), queued_work_items).await
                });
            }
            Some(result) = admissions.join_next(), if !admissions.is_empty() => {
                match result {
                    Ok(Ok((cursor, busy))) => {
                        queued_work_items = cursor;
                        if busy {
                            chat_work.retry();
                        }
                    }
                    Ok(Err(error)) => {
                        chat_work.retry();
                        tracing::warn!(%error, "Could not admit queued Chat WorkItems");
                    }
                    Err(error) => {
                        chat_work.retry();
                        tracing::warn!(%error, "Chat admission worker stopped");
                    }
                }
            }
            _ = clock.tick() => {
                match store.recover_with_deadline().await {
                    Ok((_, deadline)) => clock.deadline(Ok(deadline)),
                    Err(error) => {
                        clock.retry();
                        tracing::warn!(%error, "Could not recover expired inference attempts");
                        continue;
                    }
                }
                let slots = (MAX_ACTIVE_INFERENCES+MAX_NESTED_INFERENCES).saturating_sub(active.len());
                if slots > 0 {
                    match store.pending().await {
                        Ok(pending) => for candidate in pending {
                            if active.len() == MAX_ACTIVE_INFERENCES+MAX_NESTED_INFERENCES {
                                break;
                            }
                            if !can_schedule(scheduled.values().copied(), candidate) {
                                continue;
                            }
                            let id = candidate.id;
                            let store = store.clone();
                            let pool = pool.clone();
                            let encryption = encryption.clone();
                            let shutdown = shutdown.clone();
                            let Some(permit) = crate::core::health::rollout::enter() else {
                                waiting_for_rollout = true;
                                break;
                            };
                            let work = active.spawn(async move {
                                let _permit = permit;
                                if let Err(error) = execute(id, &store, &pool, encryption.as_deref(), &shutdown).await {
                                    if !matches!(error, StoreError::LostLease) {
                                        tracing::warn!(inference_id = %id, %error, "Inference worker could not settle an attempt");
                                    }
                                }
                            });
                            scheduled.insert(work.id(), candidate);
                        },
                        Err(error) => { clock.retry(); tracing::warn!(%error, "Could not read the inference queue"); },
                    }
                }
            }
        }
    }
    while admissions.join_next().await.is_some() {}
    while active.join_next().await.is_some() {}
}

fn can_schedule(
    scheduled: impl Iterator<Item = PendingInference> + Clone,
    candidate: PendingInference,
) -> bool {
    if scheduled.clone().any(|active|active.id==candidate.id) {return false}
    if candidate.nested {
        return scheduled.filter(|active|active.nested).count()<MAX_NESTED_INFERENCES;
    }
    let parents=scheduled.filter(|active|!active.nested);
    parents.clone().count()<MAX_ACTIVE_INFERENCES && (candidate.interactive
        || parents.filter(|active| !active.interactive).count() < MAX_BACKGROUND_INFERENCES)
}

#[cfg(test)]
#[test]
fn background_waiters_leave_capacity_for_a_conversation() {
    let waiting = (0..MAX_BACKGROUND_INFERENCES)
        .map(|_| PendingInference {
            id: Uuid::new_v4(),
            interactive: false,
            nested:false,
        })
        .collect::<Vec<_>>();
    let background = PendingInference {
        id: Uuid::new_v4(),
        interactive: false,
        nested:false,
    };
    let conversation = PendingInference {
        id: Uuid::new_v4(),
        interactive: true,
        nested:false,
    };
    assert!(can_schedule(waiting[1..].iter().copied(), background));
    assert!(!can_schedule(waiting.iter().copied(), background));
    assert!(can_schedule(waiting.iter().copied(), conversation));
    assert!(!can_schedule(waiting.iter().copied(), waiting[0]));
    let child=PendingInference{id:Uuid::new_v4(),interactive:false,nested:true};
    let saturated=waiting.iter().copied().chain([conversation]);
    assert!(can_schedule(saturated.clone(),child));
    assert!(!can_schedule(saturated.clone(),PendingInference{id:Uuid::new_v4(),..conversation}));
    let children=(0..MAX_NESTED_INFERENCES).map(|_|PendingInference{id:Uuid::new_v4(),..child});
    assert!(!can_schedule(saturated.chain(children),child));
}

/// Every proposal in a physical turn is billed together, even when some
/// need to release their database transaction before the next can start.
async fn commit_progress(
    store: &InferenceStore,
    pool: &PgPool,
    claim: &Claim,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    progress: tools::Progress,
) -> Result<PhysicalOutcome, StoreError> {
    use tools::Progress;
    let outcome = match progress {
        Progress::Desktop(pending) => PhysicalOutcome::Desktop(pending),
        #[cfg(target_os = "linux")]
        Progress::Screenshot(pending) => PhysicalOutcome::Screenshot(pending),
        Progress::Process(pending) => PhysicalOutcome::Process(pending),
        #[cfg(target_os = "linux")]
        Progress::Media(pending) => PhysicalOutcome::Media(pending),
        Progress::Deferred(pending) => PhysicalOutcome::Deferred(pending),
        Progress::Probe(pending) => PhysicalOutcome::Probe(pending),
        Progress::Mail(pending) => PhysicalOutcome::Mail(pending),
        Progress::Summary(pending) => PhysicalOutcome::Summary(pending),
        Progress::Children(child) => {
            store.park_children_in(&mut tx, &claim.lease, child).await?;
            PhysicalOutcome::Settled
        }
        Progress::Input(input) => {
            store.park_input_in(&mut tx, &claim.lease, input).await?;
            PhysicalOutcome::Settled
        }
        Progress::Waiting(request) => {
            store.park_tool_in(&mut tx, &claim.lease, request).await?;
            PhysicalOutcome::Settled
        }
        Progress::ServiceSkill(chain, pending) => {
            let pool = pool.clone();
            tokio::spawn(async move { pending.commit(tx, &pool).await })
                .await
                .map_err(|_| StoreError::Conflict("Interrupted Service skill commit"))?
                .map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
            return Ok(PhysicalOutcome::Tools(Box::new(chain)));
        }
        #[cfg(target_os = "linux")]
        Progress::File(chain, pending) => {
            tokio::spawn(async move {
                pending
                    .publish()
                    .await
                    .map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
                tx.commit().await.map_err(StoreError::from)
            })
            .await
            .map_err(|_| StoreError::Conflict("Interrupted Chat file commit"))??;
            return Ok(PhysicalOutcome::Tools(Box::new(chain)));
        }
        Progress::Continue(chain) => PhysicalOutcome::Tools(Box::new(chain)),
    };
    tx.commit().await?;
    Ok(outcome)
}

pub(crate) async fn execute(
    id: Uuid,
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    shutdown: &CancellationToken,
) -> Result<(), StoreError> {
    let Some(claim) = store.claim(id).await? else {
        return Ok(());
    };
    let mut request: InferenceRequest = match serde_json::from_value(claim.request.clone()) {
        Ok(request) => request,
        Err(_) => {
            let result = malformed_request(&claim);
            store.finish(&claim.lease, &result, false).await?;
            return Ok(());
        }
    };
    if external_protocol(&claim, &request) == Some(ExternalProtocol::Compact) {
        return compact::execute(store, pool, encryption, &claim, &request, shutdown).await;
    }
    let validation = InferenceFacade::validate(&request);
    if let Err(error) = validation {
        return end_without_call(store, pool, encryption, &claim, &request, error, false).await;
    }
    let work_objective = matches!(request.origin, InferenceOrigin::Conversation { .. })
        && work_preparation::is_preparation_purpose(&request.purpose);
    if work_objective
        && let Err(error) = work_preparation::check_in_flight(
            pool,
            claim.lease.inference_id,
            &claim.request,
            &claim.authority,
        )
        .await
    {
        return end_without_call(store, pool, encryption, &claim, &request, error, false).await;
    }
    let timeout_minutes = call_timeout_minutes(pool).await?;
    if matches!(request.output, Output::Decision { .. }) {
        return super::decision_execution::execute(
            store,
            pool,
            encryption,
            &claim,
            &request,
            timeout_minutes,
            shutdown,
        )
        .await;
    }
    let primary_llm_id = request.llm_id;
    let mut next_call = match Box::pin(tools::resume(store,pool,&request,&claim,encryption,shutdown)).await {
        Ok(tools::Resume::Continue(call))=>Some(call),
        Ok(tools::Resume::Fresh)=>None,
        Ok(tools::Resume::Waiting)=>return Ok(()),
        Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,false).await,
    };
    let embedding = Box::pin(round_memory::prepare(
        store, pool, encryption, &claim, &request, shutdown,
    )).await;
    let mut use_perplexity_chat = false;
    let mut restoring_batch = false;
    if let Some(NextCall::Tools(turn, _)) = &next_call
        && let Some(fallback) = &claim.authority.profile_fallback
        && store.tool_turn_used_fallback(&claim.lease, *turn, fallback.llm_id).await?
    {
        fallback.apply_to(&mut request);
    } else if claim.authority.connection_fallback_prepared {
        apply_fallback(&claim, &mut request)?;
        next_call.get_or_insert(NextCall::ConnectionFallback);
    }
    loop {
        // A replacement attempt must finish the unstarted proposals before
        // opening its first physical call. The earlier attempt paid for them.
        if restoring_batch && matches!(&next_call, Some(NextCall::Tools(_, chain)) if !chain.more())
        {
            if let Some(NextCall::Tools(_, chain)) = next_call.take() {
                next_call = Some(NextCall::Restored(chain));
            }
            restoring_batch = false;
        }
        let (call_id, outcome) = if let Some(NextCall::Tools(id, chain)) = &next_call
            && chain.more()
        {
            let source = original_source_request(&claim, &request)
                .map_err(|e| StoreError::Admission(AdmissionError::Inference(e)))?;
            let mut tx = pool.begin().await?;
            let progress = Box::pin(chain.continue_turn(
                store,
                &mut tx,
                &claim,
                *id,
                source.as_ref().unwrap_or(&request),
                encryption,
                shutdown,
            ))
            .await;
            match progress {
                Ok(progress) => (
                    *id,
                    Box::pin(commit_progress(store, pool, &claim, tx, progress)).await?,
                ),
                Err(error) => {
                    tx.rollback().await?;
                    return end_without_call(
                        store,
                        pool,
                        encryption,
                        &claim,
                        &request,
                        error,
                        shutdown.is_cancelled(),
                    )
                    .await;
                }
            }
        } else {
        if matches!(next_call, Some(NextCall::Codex(..))) {
            let control = store.heartbeat(&claim.lease).await?;
            if control != ExecutionControl::Running || shutdown.is_cancelled() {
                return end_without_call(
                    store,
                    pool,
                    encryption,
                    &claim,
                    &request,
                    control_failure(control),
                    shutdown.is_cancelled(),
                )
                .await;
            }
        }
        let selection = Box::pin(select_model(
            pool,
            encryption,
            &claim,
            &request,
            primary_llm_id,
            next_call.as_ref(),
        ))
        .await;
        let mut model = match selection {
            Ok(model) => model,
            Err(InferenceError::ConnectionDenied)
                if next_call.is_none() && claim.authority.profile_fallback.is_some() =>
            {
                apply_fallback(&claim, &mut request)?;
                next_call = Some(NextCall::ConnectionFallback);
                continue;
            }
            Err(error) => {
                return end_without_call(store, pool, encryption, &claim, &request, error, false)
                    .await;
            }
        };
        if use_perplexity_chat {
            let Some(chat) = model.driver.perplexity_chat() else {
                return end_without_call(
                    store,
                    pool,
                    encryption,
                    &claim,
                    &request,
                    InferenceError::Unavailable(
                        "The model no longer supports the Perplexity protocol fallback",
                    ),
                    false,
                )
                .await;
            };
            model.driver = chat;
        }
        let image = match prepare_conversation_image(pool, encryption, &claim, &request, &model)
            .await
        {
            Ok(image) => image,
            Err(error) => {
                return end_without_call(store, pool, encryption, &claim, &request, error, false)
                    .await;
            }
        };
        let admission = Box::pin(wait_for_call(
            store,
            pool,
            encryption,
            &claim,
            &request,
            &model,
            next_call.as_ref(),
            embedding.as_ref(),
            shutdown,
        ))
        .await;
        let (call_id, mut scope) = match admission {
            Ok(Some(Admission::Call(id, scope))) => (id, *scope),
            Ok(Some(Admission::Remainder(id, chain))) => {
                restoring_batch = true;
                next_call = Some(NextCall::Tools(id, chain));
                continue;
            }
            Ok(None) => return Ok(()),
            Err(StoreError::Admission(AdmissionError::Inference(
                InferenceError::ConnectionDenied,
            ))) => {
                apply_fallback(&claim, &mut request)?;
                next_call = Some(NextCall::ConnectionFallback);
                continue;
            }
            Err(error) => return Err(error),
        };
        let transport = match (image, external_protocol(&claim, &request)) {
            (Some(image), Some(ExternalProtocol::Chat))=>model.driver.physical_call_for(call_id).with_client_image(image),
            (Some(image), Some(ExternalProtocol::Responses))=>model.driver.physical_responses_for(
                call_id,is_responses_stream_request(&claim.request["api_request"]),
            ).with_client_image(image),
            (Some(image), _) => model.driver.physical_image_call_for(call_id, image),
            (None, Some(ExternalProtocol::Responses)) => model.driver.physical_responses_for(
                call_id,
                is_responses_stream_request(&claim.request["api_request"]),
            ),
            (None, _) => model.driver.physical_call_for(call_id),
        };
        let transport = match (&scope.tools, &scope.client_functions) {
            (Some(turn), _) => transport.with_tools(turn.wire()),
            (None, Some(functions)) => transport.with_tools(functions.clone()),
            (None, None) => transport,
        };
        let transport=if let Some(items)=scope.opaque_input.take(){
            transport.with_opaque_input(items)
        }else{transport};
        let transport=if claim.authority.work_gateway.is_some(){
            transport.require_terminal_authorization()
        }else{transport};
        let outcome = Box::pin(drive(
            store,
            pool,
            encryption,
            &claim,
            &request,
            &model,
            call_id,
            scope,
            &transport,
            call_deadline(&claim, timeout_minutes),
            next_call.is_none(),
            matches!(next_call, Some(NextCall::Tools(..)))
                && matches!(request.origin, InferenceOrigin::Conversation { .. } | InferenceOrigin::Work { .. })
                && !uses_profile_alternate(&claim, &request),
            shutdown,
        ))
        .await?;
        (call_id, outcome)
        };
        // Deferred tools are authorized against the original source and model
        // binding even when a secondary provider generated the proposal.
        let original = original_source_request(&claim, &request)
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        let tool_request = original.as_ref().unwrap_or(&request);
        next_call = match outcome {
            PhysicalOutcome::Desktop(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await {
                    Ok(chain) => Some(NextCall::Tools(call_id,chain)),
                    Err(error) => return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            #[cfg(target_os="linux")]
            PhysicalOutcome::Screenshot(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await {
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Process(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,shutdown)).await{
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Deferred(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await{
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Probe(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await{
                    Ok(None)=>return Ok(()),
                    Ok(Some(chain))=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Mail(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await{
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            #[cfg(target_os="linux")]
            PhysicalOutcome::Media(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,tool_request,shutdown)).await{
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Summary(pending) => {
                match Box::pin(pending.run(store,pool,encryption,&claim,shutdown)).await{
                    Ok(chain)=>Some(NextCall::Tools(call_id,chain)),
                    Err(error)=>return end_without_call(store,pool,encryption,&claim,&request,error,shutdown.is_cancelled()).await,
                }
            }
            PhysicalOutcome::Tools(chain) => Some(NextCall::Tools(call_id,chain)),
            PhysicalOutcome::Settled => return Ok(()),
            PhysicalOutcome::RecoverWork => Some(NextCall::RecoverWork(call_id)),
            PhysicalOutcome::RetryWithChat => {
                use_perplexity_chat = true;
                Some(NextCall::Chat(call_id))
            }
            PhysicalOutcome::RetryWithProfile => {
                apply_fallback(&claim, &mut request)?;
                let history = match next_call {
                    Some(NextCall::Tools(_, chain)) => Some(chain),
                    _ => None,
                };
                Some(NextCall::Profile(call_id, history))
            }
            PhysicalOutcome::RetryWithCodex(rejected) => Some(NextCall::Codex(call_id, rejected)),
            PhysicalOutcome::RetryOutput(ticket) => {
                ticket.apply_to(&mut request);
                Some(NextCall::Output(ticket))
            }
        };
    }
}

async fn prepare_conversation_image(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    model: &AdmittedModel,
) -> Result<Option<RigMedia>, InferenceError> {
    if let Some(sealed)=&claim.authority.sealed_proxy_image {
        if !matches!(external_protocol(claim,request), Some(ExternalProtocol::Chat | ExternalProtocol::Responses))
        {
            return Err(InferenceError::Forbidden);
        }
        let cipher = super::store::proxy_media(claim.lease.inference_id, sealed).await
            .map_err(|_| InferenceError::Storage)?;
        let media=super::chat_proxy::image::open(&cipher,claim.authority.requester_user_id,request.llm_id,encryption)?;
        let api=&claim.request["api_request"];
        let valid = media.has_pdf() == (api["inline_pdf"] == true)
            && media.has_image() == (api["inline_image"] == true)
            && media.has_text() == api["inline_text_context"].is_i64()
            && (!media.has_pdf() || model.driver.supports_client_pdf())
            && (!media.has_image() || model.driver.supports_client_image());
        return if valid{Ok(Some(media))}else{Err(InferenceError::Forbidden)};
    }
    let Some(image) = &claim.authority.conversation_image else {
        return Ok(None);
    };
    if !model.driver.supports_image_input() {
        return Err(InferenceError::InvalidRequest(
            "The selected model does not support this image",
        ));
    }
    let root = storage::configured_image_root().ok_or(InferenceError::Unavailable(
        "The Chat file store is unavailable",
    ))?;
    check_origin(pool, encryption, claim, request).await?;
    let max_bytes = conversation::image_input::input_budget(pool).await?;
    let mut db = pool.acquire().await.map_err(|_| InferenceError::Storage)?;
    let bytes = storage::read_immutable_image(&mut db, &root, image.binding.file_id, max_bytes)
        .await
        .map_err(|error| match error {
            storage::ImageReadError::Storage => InferenceError::Storage,
            _ => InferenceError::Unavailable("The admitted Chat image could not be read"),
        })?;
    RigMedia::new(bytes.media_type, bytes.bytes).map(Some)
}

async fn work_connection_source(
    pool: &PgPool,
    claim: &Claim,
    request: &InferenceRequest,
) -> Result<WorkSource, InferenceError> {
    match request.origin {
        InferenceOrigin::Work { .. } => {
            let original = original_source_request(claim, request)?;
            work::execution::model_source(
                pool,
                claim.lease.inference_id,
                original.as_ref().unwrap_or(request),
                &claim.authority,
            )
            .await
            .map(WorkSource::Execution)
        }
        InferenceOrigin::Conversation { .. }
            if work_preparation::is_preparation_purpose(&request.purpose) =>
        {
            work_preparation::check_in_flight(
                pool,
                claim.lease.inference_id,
                &claim.request,
                &claim.authority,
            )
            .await
            .map(WorkSource::Preparation)
        }
        _ => Err(InferenceError::Forbidden),
    }
}

async fn select_model(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    primary_llm_id: i32,
    next_call: Option<&NextCall>,
) -> Result<AdmittedModel, InferenceError> {
    let requester = claim.authority.requester_user_id;
    if let Some(NextCall::Codex(_, rejected)) = next_call {
        if rejected.work_source().is_some() {
            let source = work_connection_source(pool, claim, request).await?;
            return admit_work_model(pool, encryption, request.llm_id, &source, Some(rejected))
                .await;
        }
        if rejected.is_native_round() {
            let original = original_source_request(claim, request)?;
            let witness = conversation::execution::native_round_source(
                pool,
                claim.lease.inference_id,
                original.as_ref().unwrap_or(request),
                &claim.authority,
            )
            .await?;
            return admit_native_codex_retry(pool, encryption, request, &witness, rejected).await;
        }
        let requester = requester.ok_or(InferenceError::Forbidden)?;
        return admit_codex_retry(pool, encryption, request.llm_id, requester, rejected).await;
    }
    if request.origin == InferenceOrigin::Standalone
        && claim.authority.authenticated_direct
        && (request.llm_id == primary_llm_id
            || claim
                .authority
                .profile_fallback
                .as_ref()
                .is_some_and(|route| route.llm_id == request.llm_id))
    {
        let requester = requester.ok_or(InferenceError::Forbidden)?;
        return match external_protocol(claim, request) {
            Some(ExternalProtocol::Chat) => {
                openai_chat_model(
                    pool,
                    encryption,
                    request.llm_id,
                    requester,
                    claim.authority.work_gateway.is_none(),
                )
                .await
            }
            Some(ExternalProtocol::Responses) => {
                openai_responses_model(
                    pool,
                    encryption,
                    request.llm_id,
                    requester,
                    claim.authority.work_gateway.is_none(),
                )
                .await
            }
            Some(ExternalProtocol::Compact) => {
                // Compact never refreshes a managed credential.
                openai_responses_model(pool, encryption, request.llm_id, requester, false).await
            }
            None => admit_direct_model(pool, encryption, request.llm_id, requester).await,
        };
    }
    match admit_model(pool, encryption, request.llm_id, requester).await {
        Err(InferenceError::Forbidden)
            if matches!(request.origin, InferenceOrigin::Work { .. })
                || (matches!(request.origin, InferenceOrigin::Conversation { .. })
                    && work_preparation::is_preparation_purpose(&request.purpose)) =>
        {
            let source = work_connection_source(pool, claim, request).await?;
            admit_work_model(pool, encryption, request.llm_id, &source, None).await
        }
        Err(InferenceError::Forbidden)
            if matches!(request.origin, InferenceOrigin::Conversation { .. })
                && !work_preparation::is_preparation_purpose(&request.purpose) =>
        {
            let original = original_source_request(claim, request)?;
            let witness = conversation::execution::native_round_source(
                pool,
                claim.lease.inference_id,
                original.as_ref().unwrap_or(request),
                &claim.authority,
            )
            .await?;
            admit_native_codex_model(pool, encryption, request, &witness).await
        }
        admitted => admitted,
    }
}

fn external_protocol(claim: &Claim, request: &InferenceRequest) -> Option<ExternalProtocol> {
    if !claim.authority.authenticated_direct || request.origin != InferenceOrigin::Standalone {
        return None;
    }
    let protocol = protocol_request(&claim.request["api_request"])?;
    match (&request.output, protocol) {
        (Output::Text, _) | (Output::Json { .. }, ExternalProtocol::Chat | ExternalProtocol::Responses) => Some(protocol),
        _ => None,
    }
}

fn apply_fallback(claim: &Claim, request: &mut InferenceRequest) -> Result<(), StoreError> {
    let fallback = claim
        .authority
        .profile_fallback
        .as_ref()
        .ok_or(StoreError::Conflict(
            "The inference has no frozen profile fallback",
        ))?;
    fallback.apply_to(request);
    Ok(())
}

enum Admission {
    Call(Uuid, Box<CallScope>),
    Remainder(Uuid, Box<tools::Chain>),
}

async fn wait_for_call(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    model: &AdmittedModel,
    next_call: Option<&NextCall>,
    embedding: Option<&crate::app::memory::round_context::Embedding>,
    shutdown: &CancellationToken,
) -> Result<Option<Admission>, StoreError> {
    if external_protocol(claim, request) != Some(ExternalProtocol::Compact)
        && let Err(error) = model.driver.validate_request(request)
    {
        end_without_call(store, pool, encryption, claim, request, error, false).await?;
        return Ok(None);
    }
    let ticket = arbitration::Ticket::enqueue(
        pool, claim, request, model.provider_id, model.provider_code.as_deref(),
    ).await?;
    let mut controls = arbitration::Controls::new(pool, claim, match request.origin {
        InferenceOrigin::Work { work_id, .. } => Some(work_id),
        _ => None,
    });
    loop {
        let control = store.heartbeat(&claim.lease).await?;
        if control != ExecutionControl::Running || shutdown.is_cancelled() {
            end_without_call(
                store,
                pool,
                encryption,
                claim,
                request,
                control_failure(control),
                shutdown.is_cancelled(),
            )
            .await?;
            return Ok(None);
        }
        let candidate = if ticket.try_turn() {
            Some(admit_call(store, pool, encryption, claim, request, model, next_call, embedding).await)
        } else {
            None
        };
        match candidate {
            Some(Ok(restored @ Admission::Remainder(..))) => return Ok(Some(restored)),
            Some(Ok(Admission::Call(id, mut scope))) => {
                ticket.admitted();
                scope.provider_turn = Some(ticket);
                return Ok(Some(Admission::Call(id, scope)));
            }
            None => {}
            Some(Err(StoreError::Admission(AdmissionError::ProviderCapacity))) => ticket.defer(true),
            Some(Err(StoreError::Admission(AdmissionError::BudgetBusy))) => ticket.defer(false),
            Some(Err(
                error @ StoreError::Admission(AdmissionError::Inference(
                    InferenceError::ConnectionDenied,
                )),
            )) if next_call.is_none() && claim.authority.profile_fallback.is_some() => {
                return Err(error);
            }
            Some(Err(StoreError::Admission(error))) => {
                end_without_call(
                    store,
                    pool,
                    encryption,
                    claim,
                    request,
                    error.inference_error(),
                    false,
                )
                .await?;
                return Ok(None);
            }
            Some(Err(error @ StoreError::Conflict(_))) => {
                let failure = match store.heartbeat(&claim.lease).await? {
                    ExecutionControl::Expired => InferenceError::Deadline,
                    ExecutionControl::Pause | ExecutionControl::Stop => InferenceError::Cancelled,
                    ExecutionControl::Running if next_call.is_some() => {
                        InferenceError::Unavailable(
                            "The inference follow-up is no longer available",
                        )
                    }
                    ExecutionControl::Running => return Err(error),
                };
                end_without_call(store, pool, encryption, claim, request, failure, false).await?;
                return Ok(None);
            }
            Some(Err(error)) => return Err(error),
        }
        if let Err(error) = check_origin(pool, encryption, claim, request).await {
            end_without_call(store, pool, encryption, claim, request, error, false).await?;
            return Ok(None);
        }
        controls.wait(&ticket, shutdown).await;
    }
}

fn control_failure(control: ExecutionControl) -> InferenceError {
    if control == ExecutionControl::Expired {
        InferenceError::Deadline
    } else {
        InferenceError::Cancelled
    }
}

pub(super) fn call_deadline(claim: &Claim, timeout_minutes: u16) -> f64 {
    let physical_timeout = Duration::from_secs(u64::from(timeout_minutes) * 60);
    let remaining = claim.deadline_at.map_or(physical_timeout, |deadline| {
        (deadline - Utc::now())
            .to_std()
            .unwrap_or_default()
            .min(physical_timeout)
    });
    remaining.as_secs_f64().max(0.000_001)
}

async fn authorize_lab(
    db: &mut sqlx::PgConnection,
    claim: &Claim,
    request: &InferenceRequest,
) -> Result<(), InferenceError> {
    use crate::app::lab::worker::inference;
    let id = claim.lease.inference_id;
    let correlation = claim.authority.origin_claim.as_ref()
        .and_then(|origin| origin["correlation_ref"].as_str())
        .filter(|value| !value.is_empty()).ok_or(InferenceError::Forbidden)?;
    if request.origin != InferenceOrigin::Standalone
        || claim.authority.work_gateway.is_some()
        || claim.request["correlation_ref"].as_str() != Some(correlation)
        || claim.request.get("api_request").is_some()
        || !inference::owns_inference(id, request, &claim.authority)
        || !inference::authorize_inference(db, id, request, &claim.authority)
            .await.map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

async fn admit_call(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    model: &AdmittedModel,
    next_call: Option<&NextCall>,
    embedding: Option<&crate::app::memory::round_context::Embedding>,
) -> Result<Admission, StoreError> {
    let mut transaction = pool.begin().await?;
    let catalogue = if native_skills::applies(request) {
        // Agent changes acquire the catalogue fence before locking the agent.
        Some(EagerCatalogue::lock(&mut transaction).await?)
    } else {
        None
    };
    model.lock_signed_registry(&mut transaction).await?;
    // The logical source and lease stay bound to the initial request, even
    // when the next physical call is served by the other profile.
    let original = original_source_request(claim, request)
        .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    let origin_request = original.as_ref().unwrap_or(request);
    let mut tool_context = None;
    let mut scope = match request.origin {
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some("lab_run") => {
            authorize_lab(&mut transaction, claim, request).await
                .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            let mut scope = CallScope::default();
            if let Some(functions) = claim.request.get("lab_functions") {
                let mechanism = claim.authority.origin_claim.as_ref()
                    .and_then(|origin| origin["mechanism"].as_str());
                if request.purpose != "lab.mechanism_run" || !matches!(request.output, Output::Text)
                    || !matches!(mechanism, Some("work_executor" | "conversation_executor" | "voice_executor"))
                    || functions["parallel_tool_calls"] != false
                {
                    return Err(StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden)));
                }
                // These are client-owned function proposals. No native catalogue,
                // agent context, MCP binding or permission to perform an effect.
                scope.client_functions = super::chat_proxy::client_tools::parse(functions)
                    .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            }
            scope
        }
        InferenceOrigin::Standalone if claim.authority.work_gateway.is_some() => {
            let gateway=claim.authority.work_gateway.as_ref().expect("checked above");
            let denied=||StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden));
            if model.model_code!=gateway.model || model.codex.is_some()
                || claim.authority.requester_user_id!=Some(gateway.requester)
                || !matches!(external_protocol(claim,request), Some(ExternalProtocol::Chat|ExternalProtocol::Responses|ExternalProtocol::Compact))
                || !gateway.valid(&mut transaction,encryption.ok_or_else(denied)?).await? {
                return Err(denied());
            }
            use crate::app::services::runtime_grants::GatewaySource;
            let (origin, purpose, scope) = match gateway.source {
                GatewaySource::Work {work,attempt} => (
                    InferenceOrigin::Work{work_id:work,attempt_id:attempt},"agent.exec",
                    CallScope{agent_id:Some(gateway.agent),work_id:Some(work),work_attempt_id:Some(attempt),..CallScope::default()},
                ),
                GatewaySource::Deep {session} => (
                    InferenceOrigin::Deep{session_id:session,submission_id:gateway.run},"conversation.deep",
                    CallScope{agent_id:Some(gateway.agent),deep_session_id:Some(session),deep_submission_id:Some(gateway.run),..CallScope::default()},
                ),
            };
            super::embedded_limit::enforce(&mut transaction,gateway.run,gateway.agent,origin,purpose,None)
                .await.map_err(|error|StoreError::Admission(AdmissionError::Inference(match error {
                    super::embedded_limit::LimitError::InvalidClaim=>InferenceError::Forbidden,
                    super::embedded_limit::LimitError::Exhausted=>InferenceError::BudgetExhausted,
                    super::embedded_limit::LimitError::Storage=>InferenceError::Storage,
                })))?;
            scope
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(tools::process::SOURCE) => {
            Box::pin(tools::process::authorize(&mut transaction,claim,encryption,true)).await
                .map_err(|error|StoreError::Admission(AdmissionError::Inference(error)))?
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(memory_capture::SOURCE) => {
            let (agent, work) = Box::pin(memory_capture::authorize(&mut transaction, claim)).await
                .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            CallScope {agent_id: Some(agent), work_id: Some(work), ..CallScope::default()}
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(tools::summary::SOURCE) => {
            Box::pin(tools::summary::authorize(&mut transaction,claim,true)).await
                .map_err(|error|StoreError::Admission(AdmissionError::Inference(error)))?
        }
        InferenceOrigin::Standalone if super::analysis_read::analyze::owns(&claim.authority) => {
            let agent = super::analysis_read::analyze::admit(
                &mut transaction,claim.lease.inference_id,&claim.authority,request
            ).await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            CallScope {agent_id:Some(agent),..CallScope::default()}
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some("process") => {
            let agent=super::process::authorize(&mut transaction,claim.lease.inference_id,request,&claim.authority).await?;
            CallScope {agent_id:Some(agent),..CallScope::default()}
        }
        InferenceOrigin::Standalone if super::contact::is_source(&claim.authority) => {
            let agent = claim.request["agent_id"].as_i64().and_then(|id| i32::try_from(id).ok());
            super::contact::authorize(&mut transaction,claim.lease.inference_id,request,&claim.authority,agent).await?;
            CallScope {agent_id:agent,..CallScope::default()}
        }
        InferenceOrigin::Standalone => {
            if claim.authority.requester_user_id.is_none() || claim.authority.origin_claim.is_some()
            {
                return Err(StoreError::Admission(AdmissionError::Inference(
                    InferenceError::Forbidden,
                )));
            }
            let denied = || StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden));
            if claim.request.get("run_file").is_some() && claim.request["execution"]["origin"] != "internal" {
                let owner=claim.authority.requester_user_id.ok_or_else(denied)?;
                crate::app::agent::execution::recheck_grant(&mut transaction,owner,&claim.request)
                    .await.map_err(|e|StoreError::Admission(AdmissionError::Inference(e)))?;
            }
            if claim.request.get("run_file").is_some() && claim.request["execution"]["origin"].is_null() {
                model.driver.validate_direct_request(request)
                    .map_err(|e|StoreError::Admission(AdmissionError::Inference(e)))?;
                if let Some(limit)=claim.request["direct_limits"]["model_calls"].as_u64() {
                    let calls:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls c
                        JOIN llm_inference_attempts a ON c.inference_attempt_id=a.id WHERE a.inference_id=$1")
                        .bind(claim.lease.inference_id).fetch_one(&mut *transaction).await?;
                    if calls as u64 >= limit {
                        return Err(StoreError::Admission(AdmissionError::Inference(InferenceError::RequestLimit(limit))));
                    }
                }
            }
            let agent_id: Option<i32> = serde_json::from_value(claim.request["agent_id"].clone())
                .map_err(|_| denied())?;
            if claim.authority.authenticated_direct
                && !super::document_summary::is_private_request(&claim.request)
                && let Some(agent) = agent_id
            {
                let requester = claim.authority.requester_user_id.ok_or_else(denied)?;
                let role = serde_json::from_value(claim.request["direct_agent_role"].clone())
                    .map_err(|_| denied())?;
                if !super::profile_selection::lock_direct_agent(&mut transaction, requester, role, agent).await? {
                    return Err(denied());
                }
            }
            CallScope { agent_id, ..CallScope::default() }
        }
        InferenceOrigin::Work { .. } => {
            let scope = if let (Some(source), Some(NextCall::Profile(..))) = (&original, next_call) {
                work::execution::authorize_profile_follow_up(
                    &mut transaction, claim.lease.inference_id, source, &claim.authority,
                ).await
            } else {
                work::execution::authorize_call(
                    &mut transaction, claim.lease.inference_id,
                    origin_request, &claim.authority,
                ).await
            }
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            tool_context = scope.native_tools;
            CallScope {
                agent_id: Some(scope.agent_id),
                work_lease: Some(scope.lease_token),
                work_id: Some(scope.work_id),
                work_attempt_id: Some(scope.work_attempt_id),
                output_validator: scope.output_validator,
                ..CallScope::default()
            }
        }
        InferenceOrigin::Conversation { .. }
            if work_preparation::is_preparation_purpose(&request.purpose) =>
        {
            if !matches!(next_call, None | Some(NextCall::Output(_) | NextCall::Codex(..) | NextCall::Profile(_, None))) {
                return Err(StoreError::Admission(AdmissionError::Inference(
                    InferenceError::Forbidden,
                )));
            }
            let scope = work_preparation::authorize_call_in(
                &mut transaction,
                claim.lease.inference_id,
                request,
                &claim.request,
                &claim.authority,
            )
            .await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            CallScope {
                agent_id: Some(scope.agent_id),
                round_id: Some(scope.round_id),
                origin_lease_until: Some(scope.lease_until),
                output_validator: Some(scope.output_validator),
                ..CallScope::default()
            }
        }
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. } => {
            let scope = if original.is_some() && matches!(next_call, Some(NextCall::Profile(..))) {
                conversation::execution::authorize_profile_follow_up(
                    &mut transaction,
                    claim.lease.inference_id,
                    origin_request,
                    &claim.authority,
                    encryption,
                )
                .await
            } else {
                conversation::execution::authorize_call(
                    &mut transaction,
                    claim.lease.inference_id,
                    origin_request,
                    &claim.authority,
                    encryption,
                )
                .await
            }
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
            tool_context = scope.directory;
            CallScope {
                agent_id: Some(scope.agent_id),
                round_id: scope.conversation_round_id,
                memory_requester: scope.memory_requester,
                deep_session_id: scope.deep_session_id,
                deep_submission_id: scope.deep_submission_id,
                origin_lease_until: Some(scope.lease_until),
                ..CallScope::default()
            }
        }
    };
    if let Some(protocol @ (ExternalProtocol::Chat|ExternalProtocol::Responses)) = external_protocol(claim,request) {
        let body=&claim.request["api_request"]["body"];
        scope.client_functions = if protocol==ExternalProtocol::Chat {
            super::chat_proxy::client_tools::parse(body)
        } else {
            super::chat_proxy::prepare(body, claim.authority.sealed_proxy_image.is_some()).and_then(|prepared| {
                if prepared.opaque_input.is_some() && !model.driver.supports_opaque_input() {
                    return Err(InferenceError::InvalidRequest("Unsupported Responses replay for this provider"));
                }
                scope.opaque_input=prepared.opaque_input;
                Ok(prepared.turn)
            })
        }
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    }
    // Domain admission owns the authority. Initial calls and continuations
    // use the same journal and tool catalogue checks across Work and Chat.
    scope.tools = match (tool_context, next_call) {
        (Some(context),Some(NextCall::RestoreInterrupted(previous))) => {
            tools::Turn::recover(&mut transaction,context,request,&claim.request,*previous,true,encryption)
                .await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?
        }
        (_,Some(NextCall::RestoreInterrupted(_)))=>return Err(StoreError::Admission(AdmissionError::Inference(InferenceError::Forbidden))),
        (Some(context),Some(NextCall::RecoverWork(predecessor)))=>{
            tools::Turn::recover(&mut transaction,context,request,&claim.request,*predecessor,false,encryption)
                .await.map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?
        }
        (Some(_), Some(NextCall::Output(_))) => None,
        (Some(context), _) => {
            let previous = match next_call {
                Some(
                    NextCall::Tools(_, chain)
                    | NextCall::Restored(chain)
                    | NextCall::Profile(_, Some(chain)),
                ) => Some(chain.as_ref()),
                _ => None,
            };
            Box::pin(tools::Turn::admit(
                pool,
                &mut transaction,
                context,
                &claim.request,
                request.run_id,
                previous,
                encryption,
                matches!(request.output, Output::Text).then_some(request.llm_id),
            ))
            .await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?
        }
        (_, Some(NextCall::Tools(..) | NextCall::Restored(_) | NextCall::Profile(_, Some(_)))) => {
            return Err(StoreError::Admission(AdmissionError::Inference(
                InferenceError::Forbidden,
            )));
        }
        _ => None,
    };
    if matches!(next_call, Some(NextCall::RestoreInterrupted(_)))
        && let Some((id, pending)) = scope.tools.as_ref().and_then(tools::Turn::remainder)
    {
        tools::verify_lease(&mut transaction, claim)
            .await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        transaction.commit().await?;
        return Ok(Admission::Remainder(id, pending));
    }
    if claim.authority.conversation_image.is_some() || claim.authority.sealed_proxy_image.is_some() {
        let supported = sqlx::query_scalar::<_, bool>(
            "SELECT (NOT $2 OR input_file) AND (NOT $3 OR input_image)
                AND ($4::bigint IS NULL OR input_text)
             FROM public.llms WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(request.llm_id)
        .bind(claim.authority.sealed_proxy_image.is_some() && claim.request["api_request"]["inline_pdf"]==true)
        .bind(claim.authority.conversation_image.is_some() || claim.request["api_request"]["inline_image"]==true)
        .bind(claim.request["api_request"]["inline_text_context"].as_i64())
        .fetch_optional(&mut *transaction)
        .await?
        .unwrap_or(false);
        if !supported {
            return Err(StoreError::Admission(AdmissionError::Inference(
                InferenceError::InvalidRequest("The selected model does not support this image"),
            )));
        }
    }
    model
        .recheck_signed(&mut transaction)
        .await
        .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    let admission = CallAdmission {
        llm_id: request.llm_id,
        provider_id: model.provider_id,
        provider_name: &model.provider_name,
        provider_code: model.provider_code.as_deref(),
        model: &model.model_name,
        run_id: claim.authority.work_gateway.as_ref().map_or(request.run_id,|binding|binding.run),
        work_id: scope.work_id,
        work_attempt_id: scope.work_attempt_id,
        conversation_round_id: scope.round_id,
        deep_session_id: scope.deep_session_id,
        deep_submission_id: scope.deep_submission_id,
        agent_id: scope.agent_id,
        purpose: if claim.authority.work_gateway.is_some(){
            if scope.deep_session_id.is_some(){"conversation.deep"}else{"agent.exec"}
        }else{&request.purpose},
        priority: if scope.round_id.is_some() { 1 } else { 2 },
        codex: model.codex.as_ref(),
    };
    let primary_round = original.is_none()
        && model.codex.as_ref().is_some_and(CodexAdmission::is_native_round);
    let call_id = match (primary_round, next_call) {
        (true, None | Some(NextCall::Codex(..) | NextCall::Tools(..))) => {
            let predecessor = match next_call {
                Some(NextCall::Codex(id, _)) => Some(NativeCodexFollowup::Refresh(*id)),
                Some(NextCall::Tools(id, _)) => Some(NativeCodexFollowup::Tools(*id)),
                _ => None,
            };
            store
                .start_native_codex_call_in(
                    &mut transaction,
                    &claim.lease,
                    request,
                    &admission,
                    predecessor,
                )
                .await?
        }
        (true, _) => {
            return Err(StoreError::InvalidRequest(
                "Invalid native connection continuation",
            ));
        }
        (false, Some(NextCall::Tools(predecessor,_))) => {
            store.start_tool_turn_in(&mut transaction, &claim.lease, *predecessor, &admission).await?
        }
        (false, Some(NextCall::RecoverWork(predecessor))) => {
            store
                .start_work_recovery_in(&mut transaction, &claim.lease, *predecessor, &admission)
                .await?
        }
        (false, Some(NextCall::Chat(predecessor))) => {
            store
                .start_fallback_call_in(&mut transaction, &claim.lease, *predecessor, &admission)
                .await?
        }
        (false, Some(NextCall::Profile(predecessor, _))) => {
            store
                .start_profile_fallback_in(&mut transaction, &claim.lease, *predecessor, &admission)
                .await?
        }
        (false, Some(NextCall::ConnectionFallback)) => {
            store
                .start_connection_fallback_in(&mut transaction, &claim.lease, &admission)
                .await?
        }
        (false, Some(NextCall::Codex(predecessor, _))) => {
            store
                .start_codex_retry_in(&mut transaction, &claim.lease, *predecessor, &admission)
                .await?
        }
        (false, Some(NextCall::Output(ticket))) => {
            store
                .start_output_retry_in(&mut transaction, &claim.lease, ticket, &admission)
                .await?
        }
        (false, None | Some(NextCall::RestoreInterrupted(_) | NextCall::Restored(_))) => {
            store
                .start_call_in(&mut transaction, &claim.lease, &admission)
                .await?
        }
    };
    // Bind the grants to the round before its first private text frame.
    // Tool receipts are already sealed when each batch commits.
    if scope.round_id.is_some() && request.purpose == "conversation.text"
        && claim.authority.conversation_image.is_none() && claim.authority.work_gateway.is_none()
        && claim.request.get("run_file").is_some()
        && let Some(turn) = scope.tools.as_ref().filter(|turn| turn.contains_receipts())
    {
        turn.seal_context(&mut transaction, encryption).await
            .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        scope.private_preview = true;
    }
    if let (Some(catalogue), Some(agent)) = (catalogue, scope.agent_id) {
        let mut prompt =
            native_skills::project(catalogue, &mut transaction, agent, &request.system_prompt)
                .await
                .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
        if let Some(turn) = &scope.tools && turn.tool_calls() == 0 {
            let hints = turn.message_context(&mut transaction, &request.prompt).await?;
            if !hints.is_empty() {
                hints.append(prompt.get_or_insert_with(|| request.system_prompt.clone()));
            }
        }
        scope.eager_system_prompt = prompt;
    }
    if let Some(skill) = scope.tools.as_ref().and_then(tools::Turn::desktop_skill) {
        let prompt = scope.eager_system_prompt.get_or_insert_with(|| request.system_prompt.clone());
        prompt.push_str("\n\n");
        prompt.push_str(skill);
    }
    if let (Some(agent), Some(user), Some(round)) = (scope.agent_id, scope.memory_requester, scope.round_id) {
        let context = Box::pin(crate::app::memory::round_context::recall(
            &mut transaction, agent, user, round, &request.prompt, embedding,
        )).await?;
        if !context.prompt.is_empty() {
            scope.eager_system_prompt.get_or_insert_with(|| request.system_prompt.clone())
                .push_str(&context.prompt);
        }
        scope.memory_trace = Some(context.trace);
    }
    if matches!(next_call, Some(NextCall::RecoverWork(_))) {
        let prompt=scope.eager_system_prompt.get_or_insert_with(||request.system_prompt.clone());
        prompt.push_str("\n\nRecovery context: previous generation interrupted by the user.");
    }
    if let Some(prompt) = &scope.eager_system_prompt {
        store.record_effective_system_prompt_in(&mut transaction, &claim.lease, call_id, prompt).await?;
    }
    if scope.work_lease.is_some() {
        work::execution::check_in_flight_in(
            &mut transaction,
            claim.lease.inference_id,
            origin_request,
            &claim.authority,
        )
        .await
        .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    }
    if let Some(expires_at) = scope.origin_lease_until {
        let owned: bool = sqlx::query_scalar("SELECT clock_timestamp() < $1::timestamptz")
            .bind(expires_at)
            .fetch_one(&mut *transaction)
            .await?;
        if !owned {
            return Err(StoreError::Admission(AdmissionError::Inference(
                InferenceError::Forbidden,
            )));
        }
    }
    transaction.commit().await?;
    Ok(Admission::Call(call_id, Box::new(scope)))
}

async fn drive(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    model: &AdmittedModel,
    call_id: Uuid,
    mut scope: CallScope,
    transport: &PhysicalRigCall<'_>,
    deadline_seconds: f64,
    can_fall_back: bool,
    primary_tool_turn: bool,
    shutdown: &CancellationToken,
) -> Result<PhysicalOutcome, StoreError> {
    let cancellation = CancellationToken::new();
    // Keep the durable request used by origin/retry validation unchanged.
    let mut native_request = request.clone();
    native_request.deadline_seconds = Some(deadline_seconds);
    if let Some(prompt) = scope.eager_system_prompt.take() {
        native_request.system_prompt = prompt;
    }
    let proxy = external_protocol(claim, request);
    let mut native_frames = transport.take_native_responses_frames();
    let native_stream = native_frames.is_some();
    let mut wire = store.responses_writer(claim, call_id);
    let mut events = if scope.tools.is_some() {
        InferenceFacade::physical_tool_stream(transport,native_request,cancellation.clone())
    } else if (proxy.is_some() || scope.client_functions.is_some()) && scope.output_validator.is_none() {
        InferenceFacade::physical_chat_protocol_stream(
            transport,
            InferenceRequest { deadline_seconds: Some(deadline_seconds), ..request.clone() },
            cancellation.clone(),
            scope.client_functions.is_some(),
        )
    } else {
        InferenceFacade::physical_stream_with_output_validator(
            transport,
            native_request,
            cancellation.clone(),
            scope.output_validator.take(),
        )
    };
    // The facade prepares the complete wire input synchronously. The provider
    // stream has not been polled yet.
    store.warn_context(call_id, request.llm_id, transport.context_warning()).await;
    let mut control_changes = super::store::Changes::new(claim.lease.inference_id);
    // Both native Work and a Work gateway can be stopped before their
    // projected inference changes. Notices only advance the authority check.
    let mut work_control = scope.work_id.map(|id| work::Control::subscribe(pool, id));
    let mut clock = tokio::time::interval(WORKER_INTERVAL);
    clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut failure = None;
    let mut interrupted = false;
    let mut recovering = false;
    let lab_started = (claim.authority.source_kind.as_deref() == Some("lab_run")
        && claim.request.get("lab_functions").is_some()).then(Instant::now);
    let mut first_output = None;
    let mut first_text = None;
    // A Tokio interval's first tick can still yield. A managed call must
    // not start a paid send while its initial grant check is outstanding.
    let mut awaiting_grant = claim.authority.work_gateway.is_some()
        || claim.authority.source_kind.as_deref()==Some("lab_run")
        || claim.authority.source_kind.as_deref()==Some(tools::process::SOURCE)
        || claim.authority.source_kind.as_deref()==Some(memory_capture::SOURCE)
        || claim.authority.source_kind.as_deref()==Some(tools::summary::SOURCE);
    let original = original_source_request(claim, request)
        .map_err(|error| StoreError::Admission(AdmissionError::Inference(error)))?;
    let mut chat = chat_journal::ChatJournal::new(store, claim, call_id);
    let mut journal = if claim.request.get("run_file").is_some() {
        let attempt = if scope.private_preview {
            super::store::stream::conversation_preview(claim.lease.attempt_id)
        } else {
            claim.lease.attempt_id
        };
        match super::store::stream::Writer::open(
            claim.lease.inference_id, attempt, call_id
        ).await {
            Ok(writer)=>Some(writer),
            Err(error)=>{
                if matches!(error,StoreError::LostLease) {return Err(error);}
                let mut failed=AIResult::new(request);
                failed.fail(InferenceError::Storage);
                store.settle_call(&claim.lease,call_id,&failed,CallAccounting::default(),false).await?;
                return Ok(PhysicalOutcome::Settled);
            }
        }
    } else {None};
    let mut flush_at=Instant::now();
    let mut published_at=None;
    let mut output_size=0u64;
    let bytes=claim.request["direct_limits"]["output_bytes"].as_u64();
    let idle=claim.request["direct_limits"]["idle_ms"].as_u64().map(Duration::from_millis);
    let mut idle_at=Instant::now()+idle.unwrap_or_default();
    awaiting_grant |= journal.is_some() || work_control.is_some();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled(), if !cancellation.is_cancelled() => {
                interrupted = true;
                cancellation.cancel();
            }
            _ = control_changes.changed(), if journal.is_some() && !cancellation.is_cancelled() => {
                awaiting_grant = true;
                clock.reset_immediately();
            }
            _ = async { work_control.as_mut().expect("guarded").changed().await },
                if work_control.is_some() && !cancellation.is_cancelled() => {
                awaiting_grant = true;
                clock.reset_immediately();
            }
            _ = clock.tick(), if !cancellation.is_cancelled() => {
                let checked_at = std::time::Instant::now();
                awaiting_grant = false;
                let control = store.heartbeat(&claim.lease).await?;
                if control != ExecutionControl::Running {
                    if control == ExecutionControl::Expired {
                        failure = Some(InferenceError::Deadline);
                    }
                    cancellation.cancel();
                } else if scope.work_lease.is_some() && request.purpose=="agent.exec" {
                    match work::execution::check_generation(pool,claim.lease.inference_id,original.as_ref().unwrap_or(request),&claim.authority,call_id).await {
                        Ok(false)=>{},
                        Ok(true)=>{recovering=true; cancellation.cancel();},
                        Err(error)=>{failure=Some(error); cancellation.cancel();},
                    }
                } else if let Err(error) = check_origin(pool, encryption, claim, request).await {
                    failure = Some(error);
                    cancellation.cancel();
                }
                if let Some(writer)=journal.as_mut() {
                    writer.set_deadline(checked_at+Duration::from_secs(25));
                }
                wire.renew(checked_at + Duration::from_secs(25));
            }
            _ = tokio::time::sleep_until(idle_at), if idle.is_some() && !cancellation.is_cancelled()=>{
                failure=Some(InferenceError::Deadline);
                cancellation.cancel();
            }
            _ = tokio::time::sleep_until(flush_at), if !cancellation.is_cancelled() && journal.as_ref().is_some_and(|writer|writer.pending())=>{
                if let Some(writer)=journal.as_mut() && writer.flush().await.is_err(){
                    failure=Some(InferenceError::Storage);
                    cancellation.cancel();
                }
            }
            _ = tokio::time::sleep_until(chat.deadline), if chat.pending() => chat.flush().await?,
            _ = tokio::time::sleep_until(wire.flush_at), if !cancellation.is_cancelled() && wire.pending() => {
                if wire.flush().await.is_err() {
                    failure=Some(InferenceError::Storage);
                    cancellation.cancel();
                }
            }
            frame = async { native_frames.as_mut().expect("branch is guarded").recv().await }, if native_frames.is_some() => {
                match frame {
                    Some(frame) => {
                        if !cancellation.is_cancelled() && wire.push(frame).await.is_err() {
                            failure=Some(InferenceError::Storage);
                            cancellation.cancel();
                        }
                    }
                    None => native_frames = None,
                }
            }
            event = events.next(), if !awaiting_grant || cancellation.is_cancelled() => match event {
                // Only the private conversation reader rechecks grants on each read.
                Some(PhysicalAgentEvent::Message { .. }) if recovering || claim.authority.work_gateway.is_some()
                    || (!scope.private_preview && scope.tools.as_ref().is_some_and(tools::Turn::contains_receipts)) => {}
                Some(PhysicalAgentEvent::Message { message }) if lab_started.is_some() => {
                    if let Some(started) = lab_started {
                        let text = message.message_type == crate::app::harness::contracts::MessageType::Text
                            && !message.content.trim().is_empty();
                        if text || message.tool_arguments.is_some() && message.tool_name.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                            let elapsed = started.elapsed().as_secs_f64();
                            first_output.get_or_insert(elapsed);
                            if text { first_text.get_or_insert(elapsed); }
                        }
                    }
                    if message.tool_arguments.is_some() || message.tool_result.is_some() {
                        continue;
                    }
                    if let Some(writer) = journal.as_mut() {
                        if cancellation.is_cancelled()
                            || message.message_type != crate::app::harness::contracts::MessageType::Text
                        {
                            continue;
                        }
                        published_at.get_or_insert_with(Utc::now);
                        if !writer.pending() {
                            flush_at = Instant::now() + Duration::from_millis(40);
                        }
                        if writer.push(&message).await.is_err() {
                            failure = Some(InferenceError::Storage);
                            cancellation.cancel();
                        }
                    } else {
                        store.append_message(&claim.lease, call_id, &message).await?;
                    }
                }
                Some(PhysicalAgentEvent::Message { message }) if (scope.tools.is_some() || scope.client_functions.is_some())
                    && (message.tool_arguments.is_some() || message.tool_result.is_some()) => {}
                Some(PhysicalAgentEvent::Message { message }) if journal.is_some() => {
                    if cancellation.is_cancelled(){continue;}
                    if let Some(idle)=idle {idle_at=Instant::now()+idle;}
                    if message.message_type!=crate::app::harness::contracts::MessageType::Text
                        || !matches!(request.output,Output::Text) {continue;}
                    output_size=match message.stream_mode {
                        crate::app::harness::contracts::StreamMode::Delta=>output_size.saturating_add(message.content.len() as u64),
                        crate::app::harness::contracts::StreamMode::Snapshot=>message.content.len() as u64,
                    };
                    if bytes.is_some_and(|limit|output_size>limit){
                        failure=Some(InferenceError::BudgetExhausted);
                        cancellation.cancel();
                        continue;
                    }
                    published_at.get_or_insert_with(Utc::now);
                    let writer=journal.as_mut().expect("journal branch");
                    if !writer.pending() {flush_at=Instant::now()+Duration::from_millis(40);}
                    if writer.push(&message).await.is_err(){
                        failure=Some(InferenceError::Storage);
                        cancellation.cancel();
                    }
                }
                Some(PhysicalAgentEvent::Message { message }) if proxy == Some(ExternalProtocol::Chat) => {
                    chat.push(message).await?;
                }
                Some(PhysicalAgentEvent::Message { message }) => {
                    store.append_message(&claim.lease, call_id, &message).await?;
                }
                Some(PhysicalAgentEvent::Result { mut result, retry }) => {
                    if let Some(trace) = scope.memory_trace.take() {
                        result.metadata.insert("memory_context".into(), trace);
                    }
                    chat.flush().await?;
                    if let Some(mut writer)=journal.take(){
                        if !cancellation.is_cancelled() && writer.flush().await.is_err(){
                            failure=Some(InferenceError::Storage);
                            cancellation.cancel();
                        }
                        if let Some(at)=published_at {
                            result.metadata.insert("first_output_at".into(),serde_json::json!(at));
                        }
                        if bytes.is_some_and(|limit|result.result.len() as u64>limit ||
                            result.structured_output.as_ref().is_some_and(|v|v.to_string().len() as u64>limit)) {
                            failure=Some(InferenceError::BudgetExhausted);
                            cancellation.cancel();
                        }
                    }
                    if let Some(frames) = native_frames.as_mut() {
                        while let Ok(frame) = frames.try_recv() {
                            if !cancellation.is_cancelled() && wire.push(frame).await.is_err() {
                                failure=Some(InferenceError::Storage);
                                cancellation.cancel();
                            }
                        }
                    }
                    if !cancellation.is_cancelled() && wire.flush().await.is_err() {
                        failure=Some(InferenceError::Storage);
                        cancellation.cancel();
                    }
                    if let Some(error) = failure {
                        result.fail(error);
                    }
                    if lab_started.is_some() {
                        result.metadata.insert("lab_first_output_seconds".into(), serde_json::json!(first_output));
                        result.metadata.insert("lab_first_text_seconds".into(), serde_json::json!(first_text));
                    }
                    if let Some(functions) = &scope.client_functions {
                        if proxy.is_none() && result.metadata.get("finish_reason").and_then(Value::as_str)==Some("length") {
                            result.fail(InferenceError::Protocol("Incomplete simulated tool response"));
                        }
                        if result.success && let Err(error) = super::chat_proxy::client_tools::validate(functions,&result) {
                            result.fail(error);
                        }
                        if !result.success { result.messages.clear(); }
                    }
                    if proxy == Some(ExternalProtocol::Responses) && result.success {
                        if let Some(document) = transport.take_native_responses_document()
                            && super::chat_proxy::format::verified_output(&document,result.structured_output.as_ref())
                            && let terminal = transport.take_native_responses_terminal()
                            && (!native_stream || terminal.as_ref().is_some_and(|frame| {
                                frame["response"]["id"] == document["id"]
                                && super::chat_proxy::format::verified_output(&frame["response"],result.structured_output.as_ref())
                                && matches!((frame["type"].as_str(),document["status"].as_str()),
                                    (Some("response.completed"),Some("completed")) | (Some("response.incomplete"),Some("incomplete")))
                            }))
                        {
                            result.metadata.insert(NATIVE_RESPONSES_DOCUMENT.into(), document);
                            if let Some(terminal) = terminal {
                                result.metadata.insert(NATIVE_RESPONSES_TERMINAL.into(), terminal);
                            }
                        } else {
                            result.fail(InferenceError::Protocol("Native Responses ended without a usable response"));
                        }
                    }
                    let partial_failure = transport.partial_failure();
                    if let Some(usage) = partial_failure.as_ref().and_then(|partial| partial.usage) {
                        result.usage = usage;
                    }
                    result.usage.requests = 1;
                    let can_continue = !result.success
                        && !native_stream && !cancellation.is_cancelled() && !shutdown.is_cancelled();
                    if can_fall_back && can_continue && let Some(status) = transport.chat_fallback_status()
                        && store.settle_protocol_rejection(&claim.lease, call_id, &result, status).await?
                    {
                        return Ok(PhysicalOutcome::RetryWithChat);
                    }
                    result.metadata.insert("llm_call_ids".into(), serde_json::json!([call_id]));
                    if !result.success {
                        transport.record_rejection(&mut result.metadata);
                    }
                    if !result.success && super::chat_proxy::is_protocol_request(&claim.request["api_request"]) {
                        if let Some(status) = failure.map(super::chat_proxy::gateway_status).map(|status| status.as_u16())
                            .or_else(|| transport.upstream_error_status()) {
                            result.metadata.insert("gateway_status".into(), serde_json::json!(status));
                        }
                    }
                    if uses_profile_alternate(claim, request) {
                        result.metadata.insert("profile_fallback_used".into(), Value::Bool(true));
                    }
                    if result.success
                        && let Some(contract) = claim.request.pointer("/api_request/output/contract").and_then(Value::as_str)
                    {
                        result.metadata.insert("output_contract".into(), Value::String(contract.into()));
                    }
                    if recovering {
                        result.fail(InferenceError::Cancelled);
                    }
                    let mut accounting = account_physical(&mut result, model.pricing);
                    accounting.upstream_request_id = transport.chat_response_id();
                    if recovering && !shutdown.is_cancelled() &&
                        store.settle_work_interruption(&claim.lease,call_id,&result,accounting.clone()).await? {
                        return Ok(PhysicalOutcome::RecoverWork);
                    }
                    if retry.is_some() && claim.authority.source_kind.as_deref()==Some("lab_run") {
                        result.metadata.insert("lab_output_rejected".into(), Value::Bool(true));
                    }
                    if can_continue && let Some(retry) = retry {
                        match store.settle_output_rejection(
                            &claim.lease, call_id, &result, accounting.clone(), *retry,
                        ).await? {
                            OutputRetryDecision::Continue(ticket) => {
                                return Ok(PhysicalOutcome::RetryOutput(ticket));
                            }
                            OutputRetryDecision::RequestsExhausted(limit) => {
                                result.fail(InferenceError::RequestLimit(limit));
                            }
                            OutputRetryDecision::RetriesExhausted(limit) => {
                                result.fail(InferenceError::OutputRetriesExhausted(limit));
                            }
                            OutputRetryDecision::Final => {}
                        }
                    }
                    if can_fall_back && can_continue
                        && transport.codex_auth_rejected()
                        && let Some(rejected) = model.codex.as_ref().filter(|proof| proof.can_refresh_rejected())
                        && store.settle_codex_rejection(
                            &claim.lease, call_id, &result, accounting.clone(),
                        ).await?
                    {
                        return Ok(PhysicalOutcome::RetryWithCodex(rejected.clone()));
                    }
                    let profile_failure = transport.eligible_profile_failure().or_else(|| {
                        partial_failure.filter(|partial| partial.only_text && matches!(request.output, Output::Text))
                            .and_then(|partial| partial.profile_reason)
                    });
                    if can_continue && let Some(reason) = profile_failure
                        && (can_fall_back || (primary_tool_turn && reason.is_quota()))
                        && store.settle_profile_rejection(
                            &claim.lease, call_id, &result, accounting.clone(), reason,
                        ).await?
                    {
                        return Ok(PhysicalOutcome::RetryWithProfile);
                    }
                    if let Some(turn) = &scope.tools {
                        let mut tx = pool.begin().await?;
                        if result.success {
                            if let Err(error) = turn.verify_reply(&mut tx, encryption).await {
                                result.fail(error);
                            } else if result.metadata.get("finish_reason").and_then(Value::as_str)==Some("tool_calls") {
                                if cancellation.is_cancelled() || shutdown.is_cancelled() {
                                    result.fail(InferenceError::Cancelled);
                                } else {
                                    match Box::pin(turn.invoke(store,&mut tx,call_id,&result,claim.lease.inference_id,encryption)).await {
                                        Ok(progress) => {
                            store.finish_tool_turn_in(&mut tx,&claim.lease,call_id,&result,accounting).await?;
                            return Box::pin(commit_progress(store, pool, claim, tx, progress)).await;
                        }
                        Err(error)=>{
                                            tx.rollback().await?;
                                            tx=pool.begin().await?;
                                            result.fail(error);
                                        }
                                    }
                                }
                            } else if result.messages.iter().any(|message|message.tool_arguments.is_some()) {
                                result.fail(InferenceError::Protocol("Incomplete native tool response"));
                            } else if !scope.private_preview && let Err(error)=turn.seal_context(&mut tx,encryption).await {
                                tx.rollback().await?;
                                tx=pool.begin().await?;
                                result.fail(error);
                            }
                        }
                        if !result.success {
                            result.messages.clear();
                        }
                        result.tools_used=turn.used();
                        result.usage.tool_calls=turn.tool_calls();
                        store.settle_call_in(&mut tx,&claim.lease,call_id,&result,accounting,interrupted).await?;
                        tx.commit().await?;
                    } else if claim.authority.work_gateway.is_some() || native_stream {
                        // Hold output until the exact grant still owns this
                        // execution. Account for the physical call even on revocation.
                        let mut tx=pool.begin().await?;
                        if let Some(gateway) = &claim.authority.work_gateway {
                            authorize_gateway_result(&mut tx, gateway, encryption, &mut result).await?;
                        }
                        if native_stream {
                            let verified = (result.success && !interrupted)
                                .then(|| transport.take_validated_frames());
                            match wire.settle_in(&mut tx, verified).await {
                                Ok(()) => {}
                                Err(StoreError::Admission(AdmissionError::Inference(InferenceError::Storage))) => {
                                    // The provider already answered. Close and bill this call
                                    // without publishing uncommitted validated output.
                                    result.fail(InferenceError::Storage);
                                    result.messages.clear();
                                    result.metadata.remove(NATIVE_RESPONSES_DOCUMENT);
                                    result.metadata.remove(NATIVE_RESPONSES_TERMINAL);
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        store.settle_call_in(&mut tx,&claim.lease,call_id,&result,accounting,interrupted).await?;
                        tx.commit().await?;
                    } else {
                        store.settle_call(&claim.lease, call_id, &result, accounting, interrupted).await?;
                    }
                    if let Err(error) = project_origin(pool, store, encryption, claim, request, &scope).await {
                        tracing::warn!(
                            inference_id = %claim.lease.inference_id, %error,
                            "Committed inference result awaits domain projection",
                        );
                    }
                    return Ok(PhysicalOutcome::Settled);
                }
                None => return Err(StoreError::Conflict("The inference executor did not provide a terminal result")),
            },
        }
    }
}

pub(super) fn account_physical(result: &mut AIResult, pricing: TokenPricing) -> CallAccounting {
    result.usage.requests = 1;
    let reported = result.usage.cost_quality == UsageQuality::Exact
        && result.usage.cost.is_finite()
        && result.usage.cost >= 0.0;
    let inference_value = if reported {
        Some(result.usage.cost)
    } else {
        pricing.cost(&result.usage)
    };
    result.cost = pricing.charge(inference_value.unwrap_or_default());
    result.usage.cost = result.cost;
    if pricing.is_subscription {
        result.usage.cost_quality = UsageQuality::Exact;
    } else if !reported
        && inference_value.is_some()
        && result.usage.token_quality != UsageQuality::Unknown
    {
        result.usage.cost_quality = UsageQuality::Estimated;
    }
    CallAccounting {
        upstream_request_id: None,
        cost: result.cost,
        inference_cost: inference_value.unwrap_or(0.0),
        cost_estimated: !reported,
        is_subscription: pricing.is_subscription,
        finish_reason: result
            .metadata
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cost_evidence: Some(if reported {
            serde_json::json!({"version": "llm-cost/v1", "currency": "USD", "source": "provider",
                "reported_inference_cost": inference_value})
        } else {
            pricing.evidence(&result.usage)
        }),
    }
}

fn uses_profile_alternate(claim: &Claim, request: &InferenceRequest) -> bool {
    matches!(
        request.origin,
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Work { .. }
    ) && claim
        .authority
        .profile_fallback
        .as_ref()
        .is_some_and(|fallback| fallback.llm_id == request.llm_id)
        && claim.request["llm_id"] != request.llm_id
}

fn original_source_request(
    claim: &Claim,
    request: &InferenceRequest,
) -> Result<Option<InferenceRequest>, InferenceError> {
    if !uses_profile_alternate(claim, request) {
        return Ok(None);
    }
    let original: InferenceRequest =
        serde_json::from_value(claim.request.clone()).map_err(|_| InferenceError::Storage)?;
    if original.origin != request.origin
        || original.run_id != request.run_id
        || original.purpose != request.purpose
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(Some(original))
}

async fn authorize_gateway_result(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    gateway: &crate::app::services::runtime_grants::RuntimeGateway,
    encryption: Option<&Encryption>,
    result: &mut AIResult,
) -> Result<(), StoreError> {
    let authorized = match encryption {
        Some(key) => gateway.valid(tx, key).await?,
        None => false,
    };
    if !authorized {
        result.fail(InferenceError::Forbidden);
        result.metadata.insert("gateway_status".into(), serde_json::json!(403));
    }
    if !result.success {
        result.messages.clear();
        result.result.clear();
        result.structured_output = None;
        result.metadata.remove(NATIVE_RESPONSES_DOCUMENT);
        result.metadata.remove(NATIVE_RESPONSES_TERMINAL);
    }
    Ok(())
}

async fn check_origin(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
) -> Result<(), InferenceError> {
    match request.origin {
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some("lab_run") => {
            let mut tx = pool.begin().await.map_err(|_| InferenceError::Storage)?;
            authorize_lab(&mut tx, claim, request).await?;
            tx.commit().await.map_err(|_| InferenceError::Storage)
        }
        InferenceOrigin::Standalone if claim.authority.work_gateway.is_some() => {
            let Some(key)=encryption else{return Err(InferenceError::Forbidden)};
            let mut tx=pool.begin().await.map_err(|_|InferenceError::Storage)?;
            let live=claim.authority.work_gateway.as_ref().expect("checked above")
                .valid(&mut tx,key).await.map_err(|_|InferenceError::Storage)?;
            tx.commit().await.map_err(|_|InferenceError::Storage)?;
            if live{Ok(())}else{Err(InferenceError::Forbidden)}
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(tools::process::SOURCE)=>{
            let mut tx=pool.begin().await.map_err(|_|InferenceError::Storage)?;
            Box::pin(tools::process::authorize(&mut tx,claim,encryption,false)).await?;
            tx.commit().await.map_err(|_|InferenceError::Storage)
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(memory_capture::SOURCE)=>{
            let mut tx=pool.begin().await.map_err(|_|InferenceError::Storage)?;
            Box::pin(memory_capture::authorize(&mut tx,claim)).await?;
            tx.commit().await.map_err(|_|InferenceError::Storage)
        }
        InferenceOrigin::Standalone if claim.authority.source_kind.as_deref()==Some(tools::summary::SOURCE)=>{
            let mut tx=pool.begin().await.map_err(|_|InferenceError::Storage)?;
            Box::pin(tools::summary::authorize(&mut tx,claim,false)).await?;
            tx.commit().await.map_err(|_|InferenceError::Storage)
        }
        InferenceOrigin::Standalone if claim.request.get("run_file").is_some()
            && claim.request["execution"]["origin"] != "internal"=>{
            let owner=claim.authority.requester_user_id.ok_or(InferenceError::Forbidden)?;
            let mut tx=pool.begin().await.map_err(|_|InferenceError::Storage)?;
            crate::app::agent::execution::recheck_grant(&mut tx,owner,&claim.request).await?;
            tx.commit().await.map_err(|_|InferenceError::Storage)
        }
        InferenceOrigin::Standalone => Ok(()),
        InferenceOrigin::Work { .. } => {
            let original = original_source_request(claim, request)?;
            work::execution::check_in_flight(
                pool,
                claim.lease.inference_id,
                original.as_ref().unwrap_or(request),
                &claim.authority,
            )
            .await
        }
        InferenceOrigin::Conversation { .. }
            if work_preparation::is_preparation_purpose(&request.purpose) =>
        {
            work_preparation::check_in_flight(
                pool,
                claim.lease.inference_id,
                &claim.request,
                &claim.authority,
            )
            .await.map(|_| ())
        }
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. } => {
            let original = original_source_request(claim, request)?;
            conversation::execution::renew_call(
                pool,
                claim.lease.inference_id,
                original.as_ref().unwrap_or(request),
                &claim.authority,
                encryption,
            )
            .await
        }
    }
}

async fn project_origin(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    scope: &CallScope,
) -> Result<(), InferenceError> {
    let id = claim.lease.inference_id;
    match request.origin {
        InferenceOrigin::Standalone => {}
        InferenceOrigin::Work { .. } => {
            let mut transaction = pool.begin().await.map_err(|_| InferenceError::Storage)?;
            let lease_token = scope.work_lease.ok_or(InferenceError::Storage)?;
            work::execution::record_outcome(store, &mut transaction, id, lease_token).await?;
            transaction
                .commit()
                .await
                .map_err(|_| InferenceError::Storage)?;
        }
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. } => {
            conversation::execution::project_terminal(pool, store, id, encryption).await?;
        }
    }
    Ok(())
}

fn end_without_call(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    error: InferenceError,
    interrupted: bool,
) -> impl std::future::Future<Output = Result<(), StoreError>> {
    // Keep repeated failure exits out of the parent worker future.
    Box::pin(finish_without_call(store, pool, encryption, claim, request, error, interrupted))
}

async fn finish_without_call(
    store: &InferenceStore,
    pool: &PgPool,
    encryption: Option<&Encryption>,
    claim: &Claim,
    request: &InferenceRequest,
    error: InferenceError,
    interrupted: bool,
) -> Result<(), StoreError> {
    let mut result = AIResult::new(request);
    result.fail(error);
    if super::chat_proxy::is_protocol_request(&claim.request["api_request"]) {
        let status = super::chat_proxy::gateway_status(error).as_u16();
        result
            .metadata
            .insert("gateway_status".into(), serde_json::json!(status));
        if error == InferenceError::BudgetExhausted {
            result
                .metadata
                .insert("gateway_budget_exhausted".into(), Value::Bool(true));
        }
    }
    store.finish(&claim.lease, &result, interrupted).await?;
    if matches!(
        request.origin,
        InferenceOrigin::Conversation { .. } | InferenceOrigin::Deep { .. }
    ) && let Err(error) =
        conversation::execution::project_terminal(pool, store, claim.lease.inference_id, encryption)
            .await
    {
        tracing::warn!(
            inference_id = %claim.lease.inference_id, %error,
            "Committed inference failure awaits domain projection",
        );
    }
    Ok(())
}

fn malformed_request(claim: &Claim) -> AIResult {
    let mut result = AIResult {
        prompt: claim.request["prompt"].as_str().unwrap_or_default().into(),
        system_prompt: claim.request["system_prompt"]
            .as_str()
            .unwrap_or_default()
            .into(),
        messages: Vec::new(),
        execution_time: 0.0,
        result: String::new(),
        structured_output: None,
        cost: 0.0,
        usage: Default::default(),
        tools_used: Vec::new(),
        metadata: Default::default(),
        success: false,
    };
    result.fail(InferenceError::InvalidRequest(
        "The stored inference request is invalid.",
    ));
    result
}
