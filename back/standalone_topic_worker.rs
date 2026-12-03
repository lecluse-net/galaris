//! Owns the initial live Dream Topic proposal for a native direct Chat.

use std::time::Duration;

use galaris_database::{Error, PgPool, Postgres, Settings, Transaction, query_scalar};
use galaris_dream::topic_message_claim::{self as dream, Claim, Failure, LeasePolicy, Scope};
use galaris_llm::{standalone_decision, standalone_responses::topic_creation as llm};
use galaris_params::ParameterEncryption;
use tokio::{sync::watch, time};

use crate::standalone_conversation_classification::{
    self as topic, CreationPrompt, LockedSource, SourceScope,
};

type Tx<'a> = Transaction<'a, Postgres>;
const WORKER: &str = "live-conversation";
const LEASE_SECONDS: i32 = 120;
const MAX_TRANSPORT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(450);
const BATCH: i64 = 16;

struct Work {
    claim: Claim,
    prompt: CreationPrompt,
    binding: llm::Binding,
    submission: llm::Submission,
}

enum Next {
    Submit(Box<Work>),
    Deferred,
    Done,
}

fn policy() -> LeasePolicy<'static> {
    LeasePolicy {
        worker: WORKER,
        seconds: LEASE_SECONDS,
    }
}

fn source_scope(scope: &Scope) -> SourceScope<'_> {
    SourceScope {
        message: &scope.source,
        room: &scope.room,
        requester: scope.requester,
        agent: scope.agent,
    }
}

fn slot(claim: &Claim) -> llm::Slot<'_> {
    llm::Slot {
        receipt: &claim.receipt,
        lease: &claim.lease,
        message: &claim.source,
        agent: claim.agent,
        requester: claim.requester,
    }
}

fn request(prompt: &CreationPrompt) -> llm::Request<'_> {
    llm::Request {
        prompt: &prompt.prompt,
        system_prompt: &prompt.system_prompt,
    }
}

async fn select_model(tx: &mut Tx<'_>, agent: i32) -> Result<Option<llm::Model>, Error> {
    let Some(model) = llm::model(tx, agent, false).await? else {
        return Ok(None);
    };
    // Dream only proposes creation on this empty-catalogue path when both
    // configured stages are usable. The Decision model is not called here.
    let decision = standalone_decision::model(tx, model.binding().profile_id, false).await?;
    Ok(decision.map(|_| model))
}

struct Authority;

impl llm::Authorizer for Authority {
    async fn authorize(
        tx: &mut Tx<'_>,
        slot: llm::Slot<'_>,
        input: &llm::Request<'_>,
    ) -> Result<bool, Error> {
        let Some(scope) = dream::inspect_scope(&mut **tx, slot.message).await? else {
            return Ok(false);
        };
        if scope.requester != slot.requester || scope.agent != slot.agent {
            return Ok(false);
        }
        let Some(source) = topic::lock_source(tx, source_scope(&scope)).await? else {
            return Ok(false);
        };
        let Some(expected) = source.prompt(select_model(tx, scope.agent).await?.is_some()) else {
            return Ok(false);
        };
        if expected.prompt != input.prompt || expected.system_prompt != input.system_prompt {
            return Ok(false);
        }
        let claim = Claim {
            receipt: slot.receipt.into(),
            lease: slot.lease.into(),
            source: scope.source,
            room: scope.room,
            requester: scope.requester,
            agent: scope.agent,
        };
        Ok(dream::lock_current(tx, &claim)
            .await?
            .is_some_and(|live| live.prepared_payload.is_none()))
    }
}

async fn next(
    tx: &mut Tx<'_>,
    settings: &Settings,
    encryption: &ParameterEncryption,
    source: LockedSource,
    claim: Claim,
    prompt: CreationPrompt,
    model: llm::Model,
    fresh: bool,
) -> Result<Next, String> {
    let db = |error| settings.diagnostic(&error);
    let Some(current) = dream::lock_current(tx, &claim).await.map_err(db)? else {
        return Ok(Next::Deferred);
    };
    let binding = model.binding().clone();
    let input = request(&prompt);
    match llm::receipt(tx, slot(&claim), &binding, &input)
        .await
        .map_err(db)?
    {
        llm::Receipt::Complete { .. } => {
            source
                .apply_completed(tx, &claim, &binding)
                .await
                .map_err(db)?;
            Ok(Next::Done)
        }
        llm::Receipt::Running {
            submitted_lease, ..
        } if submitted_lease != claim.lease => {
            // A committed reservation with no final receipt may already have
            // been submitted. An expired lease is never a retry token.
            llm::reconcile_abandoned(tx, settings, slot(&claim), &binding, &input, false).await?;
            dream::fail_current(tx, &claim, Failure::Ambiguous)
                .await
                .map_err(db)?;
            Ok(Next::Done)
        }
        llm::Receipt::Running { .. } => Ok(Next::Deferred),
        llm::Receipt::Failed { .. } | llm::Receipt::Ready(llm::Stage::First) if !fresh => {
            dream::fail_current(tx, &claim, Failure::Confirmed)
                .await
                .map_err(db)?;
            Ok(Next::Done)
        }
        llm::Receipt::Unusable => {
            dream::fail_current(tx, &claim, Failure::Ambiguous)
                .await
                .map_err(db)?;
            Ok(Next::Done)
        }
        llm::Receipt::Failed { .. } => Ok(Next::Deferred),
        llm::Receipt::Ready(_) => {
            let remaining = u64::try_from(current.lease_remaining_ms)
                .unwrap_or_default()
                .saturating_sub(1500);
            if remaining < 1000 {
                return Ok(Next::Deferred);
            }
            let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
                return Ok(Next::Deferred);
            };
            let timeout = MAX_TRANSPORT.min(Duration::from_millis(remaining));
            let submitted =
                llm::reserve::<Authority>(tx, slot(&claim), model, &key, &input, timeout)
                    .await
                    .map_err(db)?;
            let Ok(submission) = submitted else {
                return Ok(Next::Deferred);
            };
            Ok(Next::Submit(Box::new(Work {
                claim,
                prompt,
                binding,
                submission,
            })))
        }
    }
}

async fn first(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    message: &str,
) -> Result<Next, String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let Some(scope) = dream::inspect_scope(&mut tx, message).await.map_err(db)? else {
        return Ok(Next::Done);
    };
    let Some(source) = topic::lock_source(&mut tx, source_scope(&scope))
        .await
        .map_err(db)?
    else {
        return Ok(Next::Done);
    };
    let Some(model) = select_model(&mut tx, scope.agent).await.map_err(db)? else {
        return Ok(Next::Done);
    };
    let Some(prompt) = source.prompt(true) else {
        return Ok(Next::Done);
    };
    let (fresh, claim) =
        if let Some(expired) = dream::inspect_expired(&mut tx, &scope).await.map_err(db)? {
            (
                false,
                dream::reclaim_expired(&mut tx, &expired, policy())
                    .await
                    .map_err(db)?,
            )
        } else {
            (
                true,
                dream::claim_initial(&mut tx, &scope, policy())
                    .await
                    .map_err(db)?,
            )
        };
    let Some(claim) = claim else {
        return Ok(Next::Done);
    };
    let next = next(
        &mut tx, settings, encryption, source, claim, prompt, model, fresh,
    )
    .await?;
    if matches!(next, Next::Deferred) {
        tx.rollback().await.map_err(db)?;
    } else {
        tx.commit().await.map_err(db)?;
    }
    Ok(next)
}

async fn follow(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    claim: Claim,
    expected: &llm::Binding,
    original: &CreationPrompt,
) -> Result<Next, String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let scope = SourceScope {
        message: &claim.source,
        room: &claim.room,
        requester: claim.requester,
        agent: claim.agent,
    };
    let Some(source) = topic::lock_source(&mut tx, scope).await.map_err(db)? else {
        return Ok(Next::Done);
    };
    let Some(model) = select_model(&mut tx, claim.agent)
        .await
        .map_err(db)?
        .filter(|model| model.binding() == expected)
    else {
        return Ok(Next::Done);
    };
    let Some(prompt) = source.prompt(true).filter(|prompt| {
        prompt.prompt == original.prompt && prompt.system_prompt == original.system_prompt
    }) else {
        return Ok(Next::Done);
    };
    let next = next(
        &mut tx, settings, encryption, source, claim, prompt, model, false,
    )
    .await?;
    if matches!(next, Next::Deferred) {
        tx.rollback().await.map_err(db)?;
    } else {
        tx.commit().await.map_err(db)?;
    }
    Ok(next)
}

async fn drive(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    stop: &mut watch::Receiver<bool>,
    mut next: Next,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    while let Next::Submit(work) = next {
        let Work {
            claim,
            prompt,
            binding,
            submission,
        } = *work;
        let completed = {
            let mut transport = std::pin::pin!(submission.send());
            if *stop.borrow() {
                None
            } else {
                tokio::select! {
                    biased;
                    completed = &mut transport => Some(completed),
                    _ = stop.changed() => None,
                }
            }
        };
        let mut tx = pool.begin().await.map_err(db)?;
        if let Some(completed) = completed {
            llm::record(
                &mut tx,
                settings,
                slot(&claim),
                &binding,
                &request(&prompt),
                completed,
            )
            .await?;
        } else {
            llm::reconcile_abandoned(
                &mut tx,
                settings,
                slot(&claim),
                &binding,
                &request(&prompt),
                true,
            )
            .await?;
            tx.commit().await.map_err(db)?;
            return Ok(());
        }
        tx.commit().await.map_err(db)?;
        if *stop.borrow() {
            return Ok(());
        }
        next = follow(pool, settings, encryption, claim, &binding, &prompt).await?;
    }
    Ok(())
}

pub(crate) async fn run_loop(
    pool: PgPool,
    settings: Settings,
    mut stop: watch::Receiver<bool>,
) -> Result<(), String> {
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "ENCRYPTION_MASTER_KEY is required for native Topic")?;
    let encryption =
        ParameterEncryption::new(&master).map_err(|_| "Invalid native Topic master key")?;
    let db = |error| settings.diagnostic(&error);
    let mut cursor: Option<String> = None;
    while !*stop.borrow() {
        let messages = query_scalar::<_, String>(
            "SELECT m.id::text FROM public.messenger_messages m
             WHERE m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
               AND m.requester_user_id IS NOT NULL AND m.deleted_at IS NULL AND m.topic_id IS NULL
               AND m.messenger_room_id IS NOT NULL AND m.metadata ? 'standalone_conversation_text'
               AND ($1::text IS NULL OR m.id > $1::text::uuid)
               AND NOT EXISTS (SELECT 1 FROM public.dream_receipts d
                 WHERE d.mechanism_key=$2 AND d.subject_kind='message' AND d.subject_id=m.id::text
                   AND NOT (d.status='running' AND d.lease_owner LIKE 'galaris-standalone-topic/v1:%'
                            AND d.lease_expires_at<=clock_timestamp()))
             ORDER BY m.id LIMIT $3",
        ).bind(cursor.as_deref()).bind(dream::MECHANISM).bind(BATCH).fetch_all(&pool).await;
        match messages {
            Ok(messages) => {
                let full = messages.len() == BATCH as usize;
                for id in messages {
                    if *stop.borrow() {
                        return Ok(());
                    }
                    let result = async {
                        let initial = first(&pool, &settings, &encryption, &id).await?;
                        drive(&pool, &settings, &encryption, &mut stop, initial).await
                    }
                    .await;
                    if let Err(error) = result {
                        eprintln!("Native live Topic failed: {error}");
                    }
                    cursor = Some(id);
                }
                if !full {
                    cursor = None;
                }
            }
            Err(error) => eprintln!("Native live Topic scan failed: {}", db(error)),
        }
        tokio::select! {
            _ = stop.changed() => return Ok(()),
            _ = time::sleep(POLL) => {},
        }
    }
    Ok(())
}
