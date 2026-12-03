//! Two serial reads of the same Enabled Sonnet HTTP MCP function.
//! Each slot owns one exact physical provider receipt and its own read dispatch.

use super::{
    AdmittedRead, Binding, Claim, Error, LEASE_SECONDS, LOST_READ, LOST_SCOPE, MAX_CHECKPOINT,
    MAX_TRANSCRIPT_BYTES, ParameterEncryption, PgPool, Row, Settings, Tx, UNUSABLE, Value,
    accounting, activate, current, fail_owned, finish_error, model, normal, owned, provider,
    publish, query, query_scalar, scheduler, superseded,
};
use crate::turn_admission::debit_serial_read_round;
use serde::{Deserialize, Serialize};

const VERSION: &str = "standalone-chat-read/anthropic-http-serial-v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: String,
    round: String,
    scope: normal::ReadBinding,
    configuration: [u8; 32],
    provider: [u8; 32],
    definition: Value,
    history: Value,
    reads: Vec<Completed>,
    started: Option<provider::Requested>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    request: provider::Requested,
    output: Value,
}

impl Checkpoint {
    fn took_effect(&self) -> bool {
        self.started.is_some() || !self.reads.is_empty()
    }

    fn accepts(&self, request: &provider::Requested) -> bool {
        self.reads.len() < 2
            && request.name == self.scope.tool.public_name
            && self.reads.iter().all(|effect| {
                effect.request.id != request.id && effect.request.arguments != request.arguments
            })
    }
}

enum Stored {
    Absent,
    Known(Box<Checkpoint>),
    Invalid,
}

async fn load(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    round: &str,
    scope: &normal::ReadBinding,
) -> Result<Stored, Error> {
    let row = query("SELECT encrypted_checkpoint,effect_started FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(round).fetch_one(&mut **tx).await?;
    let effect: bool = row.try_get("effect_started")?;
    let Some(ciphertext) = row.try_get::<Option<String>, _>("encrypted_checkpoint")? else {
        return Ok(if effect {
            Stored::Invalid
        } else {
            Stored::Absent
        });
    };
    let checkpoint = (ciphertext.len() <= MAX_CHECKPOINT)
        .then(|| encryption.fernet().decrypt(&ciphertext).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Checkpoint>(&bytes).ok());
    let Some(checkpoint) = checkpoint.filter(|checkpoint| {
        checkpoint.version == VERSION
            && checkpoint.round == round
            && &checkpoint.scope == scope
            && checkpoint.definition["name"] == scope.tool.public_name
            && checkpoint.history.is_array()
            && checkpoint.reads.len() <= 2
            && checkpoint.took_effect() == effect
            && checkpoint
                .started
                .as_ref()
                .is_none_or(|request| checkpoint.accepts(request))
    }) else {
        return Ok(Stored::Invalid);
    };
    Ok(Stored::Known(Box::new(checkpoint)))
}

async fn save(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    claim: &Claim,
    checkpoint: &Checkpoint,
) -> Result<bool, Error> {
    let bytes = serde_json::to_vec(checkpoint)
        .map_err(|_| Error::Protocol("encode serial Conversation read checkpoint".into()))?;
    let encrypted = encryption.fernet().encrypt(&bytes);
    if encrypted.len() > MAX_CHECKPOINT {
        return Ok(false);
    }
    query_scalar(
        "UPDATE public.conversation_rounds SET encrypted_checkpoint=$3,effect_started=$4
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='RUNNING'
          AND lease_expires_at>clock_timestamp() RETURNING true",
    )
    .bind(&claim.id)
    .bind(&claim.lease)
    .bind(encrypted)
    .bind(checkpoint.took_effect())
    .fetch_optional(&mut **tx)
    .await
    .map(|row| row == Some(true))
}

async fn read_slot(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
    scope: &normal::ReadBinding,
    stage: provider::Stage,
    history: &Value,
) -> Result<provider::Receipt, Error> {
    provider::serial_read_receipt(
        tx,
        &claim.id,
        claim.agent,
        claim.requester,
        expected.model_id,
        stage,
        &scope.tool.public_name,
        history,
    )
    .await
}

async fn tail_is_empty(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
    scope: &normal::ReadBinding,
    from: usize,
) -> Result<bool, Error> {
    for stage in provider::Stage::SERIAL_READ.into_iter().skip(from) {
        if !matches!(
            super::receipt(tx, claim, expected, scope, stage).await?,
            provider::Receipt::Absent
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

struct Cursor {
    history: Value,
    usage: Option<provider::Accounting>,
}

async fn rejoin(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
    scope: &normal::ReadBinding,
    checkpoint: &Checkpoint,
) -> Result<Option<Cursor>, Error> {
    let Some(mut history) = checkpoint.history.as_array().cloned() else {
        return Ok(None);
    };
    let mut usage = None;
    for (index, effect) in checkpoint.reads.iter().enumerate() {
        let stage = provider::Stage::SERIAL_READ[index];
        let transcript = Value::Array(history);
        let provider::Receipt::Read(proposal, spend) =
            read_slot(tx, claim, expected, scope, stage, &transcript).await?
        else {
            return Ok(None);
        };
        if proposal != effect.request
            || !effect.output.is_object()
            || checkpoint.reads[..index].iter().any(|previous| {
                previous.request.id == effect.request.id
                    || previous.request.arguments == effect.request.arguments
            })
        {
            return Ok(None);
        }
        let (cost, tokens) = accounting(usage, spend);
        usage = Some(provider::Accounting {
            cost,
            usage: tokens,
        });
        let Value::Array(items) = transcript else {
            return Ok(None);
        };
        history = items;
        // All Sonnet serial stages use the same compatible tool-message shape.
        history.extend(
            effect
                .request
                .provider_items(&effect.output, provider::Stage::SonnetSerialAnswer),
        );
    }
    let history = Value::Array(history);
    Ok((history.to_string().len() <= MAX_TRANSCRIPT_BYTES).then_some(Cursor { history, usage }))
}

async fn reject(
    mut tx: Tx<'_>,
    settings: &Settings,
    claim: &Claim,
    reason: &str,
    admitted: Option<(provider::Requested, AdmittedRead)>,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    finish_error(&mut tx, &claim.id, reason).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    if let Some((_, call)) = admitted {
        call.close().await;
    }
    Ok(())
}

pub(super) async fn run(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    claim: &Claim,
    expected: &normal::Binding,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let scope = expected
        .read
        .as_ref()
        .ok_or("Missing serial Conversation read scope")?;
    let mut described: Option<(Binding, Value)> = None;
    let mut admitted: Option<(provider::Requested, AdmittedRead)> = None;
    let mut until = tokio::time::Instant::now() + super::super::CAPACITY_WAIT;
    loop {
        let mut tx = pool.begin().await.map_err(db)?;
        let Some((context, binding)) = current(&mut tx, encryption, claim, expected, scope)
            .await
            .map_err(db)?
        else {
            tx.commit().await.map_err(db)?;
            if let Some((_, call)) = admitted {
                call.close().await;
            }
            return Ok(());
        };
        if scheduler::renew_round(&mut tx, &claim.id, &claim.lease, LEASE_SECONDS)
            .await
            .map_err(db)?["state"]
            != "running"
        {
            tx.rollback().await.map_err(db)?;
            if let Some((_, call)) = admitted {
                call.close().await;
            }
            return Ok(());
        }
        let Some(selected) = model(&mut tx, context.profile, false, expected)
            .await
            .map_err(db)?
        else {
            return reject(tx, settings, claim, LOST_SCOPE, admitted).await;
        };
        let witness = provider::model_witness(&selected);
        let mut checkpoint = match load(&mut tx, encryption, &claim.id, scope)
            .await
            .map_err(db)?
        {
            Stored::Known(checkpoint)
                if checkpoint.configuration == binding.configuration_witness()
                    && checkpoint.history == context.history
                    && checkpoint.provider == witness
                    && checkpoint.started.is_none() =>
            {
                checkpoint
            }
            Stored::Absent
                if tail_is_empty(&mut tx, claim, expected, scope, 0)
                    .await
                    .map_err(db)? =>
            {
                let Some((previous, definition)) = described.take() else {
                    tx.commit().await.map_err(db)?;
                    match binding.describe_single().await {
                        Ok(definition) => {
                            described = Some((binding, definition));
                            continue;
                        }
                        Err(_) => return fail_owned(pool, settings, claim, LOST_READ).await,
                    }
                };
                if !previous.matches(&binding) {
                    return reject(tx, settings, claim, LOST_SCOPE, admitted).await;
                }
                Box::new(Checkpoint {
                    version: VERSION.into(),
                    round: claim.id.clone(),
                    scope: scope.clone(),
                    configuration: binding.configuration_witness(),
                    provider: witness,
                    definition,
                    history: context.history.clone(),
                    reads: Vec::new(),
                    started: None,
                })
            }
            _ => return reject(tx, settings, claim, LOST_SCOPE, admitted).await,
        };
        let Some(Cursor { history, usage }) = rejoin(&mut tx, claim, expected, scope, &checkpoint)
            .await
            .map_err(db)?
        else {
            return reject(tx, settings, claim, UNUSABLE, admitted).await;
        };
        let index = checkpoint.reads.len();
        let stage = provider::Stage::SERIAL_READ[index];
        if !tail_is_empty(&mut tx, claim, expected, scope, index + 1)
            .await
            .map_err(db)?
        {
            return reject(tx, settings, claim, UNUSABLE, admitted).await;
        }
        let Some(attempt) = activate(&mut tx, claim, expected, index as u64)
            .await
            .map_err(db)?
        else {
            return reject(tx, settings, claim, UNUSABLE, admitted).await;
        };
        let receipt = read_slot(&mut tx, claim, expected, scope, stage, &history)
            .await
            .map_err(db)?;
        match receipt {
            answer @ provider::Receipt::Text { .. } if admitted.is_none() => {
                let used = (index != 0).then_some(scope.tool.public_name.as_str());
                publish(&mut tx, claim, context, answer, usage, used)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            provider::Receipt::Read(request, _)
                if stage.asks_for_read() && checkpoint.accepts(&request) =>
            {
                let Some((original, call)) = admitted.take() else {
                    tx.commit().await.map_err(db)?;
                    match binding.discover(request.arguments.clone()).await {
                        Ok(call) => {
                            admitted = Some((request, call));
                            continue;
                        }
                        Err(_) => return fail_owned(pool, settings, claim, LOST_READ).await,
                    }
                };
                if request != original
                    || !call.matches(&binding)
                    || call.definition() != &checkpoint.definition
                {
                    return reject(tx, settings, claim, LOST_SCOPE, Some((original, call))).await;
                }
                if !debit_serial_read_round(&mut tx, &claim.id, &claim.lease, index as u64)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    call.close().await;
                    return fail_owned(pool, settings, claim, LOST_READ).await;
                }
                checkpoint.started = Some(request.clone());
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    call.close().await;
                    return fail_owned(pool, settings, claim, LOST_READ).await;
                }
                tx.commit().await.map_err(db)?;
                let output = match call.execute(binding).await {
                    Ok(output)
                        if output.is_object()
                            && output.to_string().len() <= MAX_TRANSCRIPT_BYTES
                            && !output.to_string().contains("\\u0000") =>
                    {
                        output
                    }
                    _ => return fail_owned(pool, settings, claim, LOST_READ).await,
                };
                let mut tx = pool.begin().await.map_err(db)?;
                if !owned(&mut tx, claim).await.map_err(db)? {
                    return Ok(());
                }
                checkpoint.started = None;
                checkpoint.reads.push(Completed { request, output });
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    return fail_owned(pool, settings, claim, LOST_READ).await;
                }
                tx.commit().await.map_err(db)?;
                until = tokio::time::Instant::now() + super::super::CAPACITY_WAIT;
                continue;
            }
            provider::Receipt::Absent if admitted.is_none() => {}
            _ => return reject(tx, settings, claim, UNUSABLE, admitted).await,
        }

        let Some(selected) = model(&mut tx, context.profile, true, expected)
            .await
            .map_err(db)?
            .filter(|model| provider::model_witness(model) == witness)
        else {
            return reject(tx, settings, claim, LOST_SCOPE, None).await;
        };
        let Ok(key) = encryption.decrypt_credential(&selected.encrypted_key) else {
            return reject(tx, settings, claim, LOST_SCOPE, None).await;
        };
        if !save(&mut tx, encryption, claim, &checkpoint)
            .await
            .map_err(db)?
        {
            tx.rollback().await.map_err(db)?;
            return fail_owned(pool, settings, claim, LOST_READ).await;
        }
        let slot = galaris_llm::standalone_conversation::Slot {
            round: &claim.id,
            attempt: &attempt,
            agent: claim.agent,
        };
        let definition = stage.asks_for_read().then_some(&checkpoint.definition);
        let submission = provider::reserve::<super::ConversationAuthorization>(
            &mut tx,
            slot,
            selected,
            &key,
            history,
            &context.prompt,
            &context.instructions,
            stage,
            definition,
        )
        .await
        .map_err(db)?;
        let submission = match submission {
            Ok(submission) => submission,
            Err(reason) if reason == "saturated" && tokio::time::Instant::now() < until => {
                tx.rollback().await.map_err(db)?;
                if index == 0 {
                    described = Some((binding, checkpoint.definition));
                }
                tokio::time::sleep(super::super::POLL).await;
                continue;
            }
            Err(_) => return reject(tx, settings, claim, UNUSABLE, None).await,
        };
        tx.commit().await.map_err(db)?;
        let result = submission.send().await;
        let mut tx = pool.begin().await.map_err(db)?;
        provider::record(&mut tx, settings, &claim.id, stage, result).await?;
        tx.commit().await.map_err(db)?;
    }
}

pub(super) async fn recover(
    tx: &mut Tx<'_>,
    settings: &Settings,
    encryption: &ParameterEncryption,
    id: &str,
    room: &str,
    agent: i32,
    requester: Option<i32>,
    expected: &normal::Binding,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let scope = expected
        .read
        .as_ref()
        .ok_or("Missing interrupted serial Conversation scope")?;
    let Some(requester) = requester else {
        return finish_error(tx, id, LOST_SCOPE).await.map_err(db);
    };
    let mut observed = false;
    for stage in provider::Stage::SERIAL_READ {
        match provider::receipt(
            tx,
            id,
            agent,
            requester,
            expected.model_id,
            stage,
            &scope.tool.public_name,
        )
        .await
        .map_err(db)?
        {
            provider::Receipt::Running => {
                provider::record(
                    tx,
                    settings,
                    id,
                    stage,
                    galaris_llm::standalone_responses::Completed::ambiguous(),
                )
                .await?;
                return finish_error(tx, id, UNUSABLE).await.map_err(db);
            }
            provider::Receipt::Unusable => return finish_error(tx, id, UNUSABLE).await.map_err(db),
            provider::Receipt::Absent => {}
            _ => observed = true,
        }
    }
    if match load(tx, encryption, id, scope).await.map_err(db)? {
        Stored::Invalid => true,
        Stored::Known(checkpoint) => checkpoint.started.is_some(),
        Stored::Absent => observed,
    } {
        return finish_error(tx, id, LOST_READ).await.map_err(db);
    }
    if superseded(tx, id, room).await.map_err(db)? {
        return Ok(());
    }
    scheduler::close_attempt(tx, id, "INTERRUPTED", None)
        .await
        .map_err(db)?;
    query(
        "UPDATE public.conversation_rounds SET status='FROZEN', interrupted_at=clock_timestamp(),
        lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL WHERE id=$1::text::uuid",
    )
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}
