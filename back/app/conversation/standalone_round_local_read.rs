//! OpenRouter Chat with the live local Documentation catalogue read.

use std::{future::Future, pin::Pin};

use galaris_database::{PgConnection, Row, query, query_scalar};
use galaris_llm::standalone_conversation::{Slot, tool as provider};
use galaris_params::ParameterEncryption;
use galaris_services::conversation_catalog::{
    LocalReadBinding, LocalReadKind, LocalReadScope, project_local_reads,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    CAPACITY_WAIT, Claim, Context, ConversationAuthorization, Error, LEASE_SECONDS, LOST_SCOPE,
    MAX_TRANSCRIPT_BYTES, POLL, PgPool, Settings, Tx, UNUSABLE, AdviceStep, apply_advice, apply_requested_control,
    context_for, decorate_bounded, dispatch, finish_error, mcp, normal, owned, prepare_advice,
    scheduler, send_advice, target, wire, with_round_lease,
};
use crate::turn_admission::debit_read_round;

const VERSION: &str = "standalone-chat-read/openrouter-documentation-v1";
const MAX_CHECKPOINT: usize = 180 * 1024;
const LOST_READ: &str =
    "The Documentation read did not leave a usable receipt. It was not replayed.";

/// Local projection only, on the caller's validated PostgreSQL snapshot.
/// No credential, provider request or tool dispatcher belongs to this port.
pub trait LocalReadPort: Send + Sync {
    fn documentation_catalog<'a>(
        &'a self,
        db: &'a mut PgConnection,
    ) -> Pin<Box<dyn Future<Output = Result<Value, Error>> + Send + 'a>>;
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: String,
    round: String,
    scope: LocalReadBinding,
    provider: [u8; 32],
    definition: Value,
    history: Value,
    effect: Effect,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Effect {
    Absent,
    Started {
        request: provider::Requested,
    },
    Completed {
        request: provider::Requested,
        output: Value,
    },
}

enum Stored {
    Absent,
    Known(Box<Checkpoint>),
    Invalid,
}

pub(super) fn catalogue_result(value: &Value) -> bool {
    value["uri"] == "galaris://documentation/"
        && value["pages"].as_u64().is_some_and(|pages| pages > 0)
        && value["corpus_revision"]
            .as_str()
            .is_some_and(|revision| !revision.is_empty())
        && value.to_string().len() <= MAX_TRANSCRIPT_BYTES
}

async fn load(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    round: &str,
    scope: &LocalReadBinding,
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
    let Some(checkpoint) = checkpoint.filter(|value| {
        value.version == VERSION
            && value.round == round
            && &value.scope == scope
            && value.history.is_array()
            && effect != matches!(value.effect, Effect::Absent)
            && value.definition["name"] == LocalReadKind::DocumentationCatalog.name()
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
        .map_err(|_| Error::Protocol("encode Documentation read checkpoint".into()))?;
    let sealed = encryption.fernet().encrypt(&bytes);
    if sealed.len() > MAX_CHECKPOINT {
        return Ok(false);
    }
    query_scalar(
        "UPDATE public.conversation_rounds SET encrypted_checkpoint=$3,effect_started=$4
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='RUNNING'
          AND lease_expires_at>clock_timestamp() RETURNING true",
    )
    .bind(&claim.id)
    .bind(&claim.lease)
    .bind(sealed)
    .bind(!matches!(checkpoint.effect, Effect::Absent))
    .fetch_optional(&mut **tx)
    .await
    .map(|row| row == Some(true))
}

async fn current(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
    read: &LocalReadBinding,
) -> Result<Option<(Context, Value)>, Error> {
    let live_target = target(tx, claim.requester, &claim.room).await?;
    if !owned(tx, claim).await?
        || apply_requested_control(tx, claim).await?
        || mcp::superseded(tx, &claim.id, &claim.room).await?
    {
        return Ok(None);
    }
    let Some(live_target) = live_target.filter(|target| target.agent == claim.agent) else {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    };
    let scope = LocalReadScope {
        agent_id: live_target.agent,
        messenger_connection_id: live_target.connection,
        room_id: live_target.room_locator.clone(),
    };
    let Some(mut context) = context_for(tx, &claim.id, live_target, true).await? else {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    };
    if !matches!(normal::prove(tx, &context, None, expected.role()).await?, normal::Proof::Qualified(current) if expected.matches_reproof(&current))
        || !decorate_bounded(tx, &mut context).await?
    {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    }
    let catalogue = project_local_reads(tx, &scope).await?;
    let offered = catalogue
        .as_ref()
        .and_then(|catalogue| catalogue.sole_read(LocalReadKind::DocumentationCatalog));
    let Some(offer) = offered.filter(|offer| &offer.binding == read) else {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    };
    Ok(Some((
        context,
        json!({"name":offer.definition.name, "description":offer.definition.description,
        "inputSchema":offer.definition.input_schema}),
    )))
}

async fn select_model(
    tx: &mut Tx<'_>,
    context: &Context,
    expected: &normal::Binding,
    lock: bool,
) -> Result<Option<wire::Model>, Error> {
    let Some(profile) = context.profile else {
        return Ok(None);
    };
    Ok(wire::normal_text_model(tx, profile, lock)
        .await?
        .filter(|model| {
            model.closed_chat() == Some(wire::ClosedChat::OpenRouter) && expected.matches(model)
        }))
}

async fn read_slot(
    tx: &mut Tx<'_>,
    claim: &Claim,
    expected: &normal::Binding,
    stage: provider::Stage,
    history: &Value,
) -> Result<provider::Receipt, Error> {
    provider::documentation_receipt(
        tx,
        &claim.id,
        claim.agent,
        claim.requester,
        expected.model_id,
        stage,
        history,
    )
    .await
}

async fn restore_advice(
    tx: &mut Tx<'_>, claim: &Claim, context: &mut Context, binding: &dispatch::Binding,
    checkpoint: &Checkpoint,
) -> Result<Option<dispatch::Advice>, Error> {
    let Some(instructions) = checkpoint.history[0]["content"].as_str() else { return Ok(None); };
    let Some(advice) = dispatch::for_delivery(tx, &claim.id, context, binding, instructions).await? else {
        return Ok(None);
    };
    Ok((apply_advice(context, &advice) && context.history == checkpoint.history).then_some(advice))
}

async fn has_read_slots(tx: &mut Tx<'_>, round: &str) -> Result<bool, Error> {
    let [ask, answer] = provider::documentation_slot_ids(round);
    query_scalar("SELECT EXISTS(SELECT FROM public.llm_calls WHERE id IN ($1::text::uuid,$2::text::uuid))")
        .bind(ask).bind(answer).fetch_one(&mut **tx).await
}

pub(super) async fn run(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    claim: &Claim,
    expected: &normal::Binding,
    read: &LocalReadBinding,
    port: Option<&dyn LocalReadPort>,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let Some(port) = port else {
        return mcp::fail_owned(pool, settings, claim, LOST_SCOPE).await;
    };
    let name = LocalReadKind::DocumentationCatalog.name();
    let [ask, answer] = provider::Stage::DOCUMENTATION_READ;
    let mut until = tokio::time::Instant::now() + CAPACITY_WAIT;
    loop {
        let mut tx = pool.begin().await.map_err(db)?;
        let Some((mut context, definition)) =
            current(&mut tx, claim, expected, read).await.map_err(db)?
        else {
            return tx.commit().await.map_err(db);
        };
        if scheduler::renew_round(&mut tx, &claim.id, &claim.lease, LEASE_SECONDS)
            .await
            .map_err(db)?["state"]
            != "running"
        {
            return tx.rollback().await.map_err(db);
        }
        let stored = load(&mut tx, encryption, &claim.id, read).await.map_err(db)?;
        let advice = if let Some(binding) = &expected.decision {
            let advice = match &stored {
                Stored::Known(checkpoint) => restore_advice(&mut tx, claim, &mut context, binding, checkpoint).await.map_err(db)?,
                Stored::Absent if !has_read_slots(&mut tx, &claim.id).await.map_err(db)? => {
                    match prepare_advice(&mut tx, encryption, claim, &context, binding, tokio::time::Instant::now() < until).await.map_err(db)? {
                        AdviceStep::Ready(advice) if apply_advice(&mut context, &advice) => Some(advice),
                        AdviceStep::Submit(submission) => {
                            tx.commit().await.map_err(db)?;
                            if !send_advice(pool, settings, claim, submission).await? { return Ok(()); }
                            until = tokio::time::Instant::now() + CAPACITY_WAIT;
                            continue;
                        }
                        AdviceStep::Busy => {
                            tx.rollback().await.map_err(db)?;
                            tokio::time::sleep(POLL).await;
                            continue;
                        }
                        AdviceStep::Ready(_) | AdviceStep::Unusable => None,
                    }
                }
                Stored::Absent | Stored::Invalid => None,
            };
            let Some(advice) = advice else {
                finish_error(&mut tx, &claim.id, UNUSABLE).await.map_err(db)?;
                return tx.commit().await.map_err(db);
            };
            Some(advice)
        } else { None };
        let Some(selected) = select_model(&mut tx, &context, expected, false)
            .await
            .map_err(db)?
        else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        let witness = provider::model_witness(&selected);
        let first = read_slot(&mut tx, claim, expected, ask, &context.history)
            .await
            .map_err(db)?;
        let mut checkpoint = match stored {
            Stored::Known(checkpoint)
                if checkpoint.history == context.history
                    && checkpoint.provider == witness
                    && checkpoint.definition == definition =>
            {
                checkpoint
            }
            Stored::Absent if matches!(&first, provider::Receipt::Absent) => Box::new(Checkpoint {
                version: VERSION.into(),
                round: claim.id.clone(),
                scope: read.clone(),
                provider: witness,
                definition,
                history: context.history.clone(),
                effect: Effect::Absent,
            }),
            _ => {
                finish_error(&mut tx, &claim.id, LOST_SCOPE)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        };
        let Some(attempt) = mcp::activate(
            &mut tx,
            claim,
            expected,
            u64::from(matches!(checkpoint.effect, Effect::Completed { .. })),
        )
        .await
        .map_err(db)?
        else {
            return Err("The Documentation read attempt could not be bound".into());
        };
        let mut history = context.history.clone();
        if let Effect::Completed { request, output } = &checkpoint.effect {
            if !catalogue_result(output) {
                finish_error(&mut tx, &claim.id, LOST_READ)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            history
                .as_array_mut()
                .ok_or("Invalid Documentation conversation history")?
                .extend(request.provider_items(output, answer));
            if history.to_string().len() > MAX_TRANSCRIPT_BYTES {
                finish_error(&mut tx, &claim.id, LOST_READ)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        }
        let last = read_slot(&mut tx, claim, expected, answer, &history)
            .await
            .map_err(db)?;
        let stage = match (&checkpoint.effect, first, last) {
            (Effect::Absent, provider::Receipt::Absent, provider::Receipt::Absent) => ask,
            (Effect::Absent, text @ provider::Receipt::Text { .. }, provider::Receipt::Absent) => {
                mcp::publish_with_advice(&mut tx, claim, context, text, None, None, advice)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            (Effect::Absent, provider::Receipt::Read(request, _), provider::Receipt::Absent)
                if request.name == name && request.arguments == json!({}) =>
            {
                if !debit_read_round(&mut tx, &claim.id, &claim.lease)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    return mcp::fail_owned(pool, settings, claim, LOST_READ).await;
                }
                checkpoint.effect = Effect::Started {
                    request: request.clone(),
                };
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    return mcp::fail_owned(pool, settings, claim, LOST_READ).await;
                }
                tx.commit().await.map_err(db)?;
                let mut tx = pool.begin().await.map_err(db)?;
                let Some((mut live, definition)) =
                    current(&mut tx, claim, expected, read).await.map_err(db)?
                else {
                    return tx.commit().await.map_err(db);
                };
                let decision_ok = if let Some(binding) = &expected.decision {
                    restore_advice(&mut tx, claim, &mut live, binding, &checkpoint).await.map_err(db)?.is_some()
                } else { true };
                if !decision_ok || live.history != checkpoint.history || definition != checkpoint.definition {
                    finish_error(&mut tx, &claim.id, LOST_SCOPE)
                        .await
                        .map_err(db)?;
                    return tx.commit().await.map_err(db);
                }
                // This is the only resource read. Runtime ownership and the
                // exact Enabled definition remain locked in this transaction.
                let output = match port.documentation_catalog(&mut *tx).await {
                    Ok(output) if catalogue_result(&output) => output,
                    _ => {
                        tx.rollback().await.map_err(db)?;
                        return mcp::fail_owned(pool, settings, claim, LOST_READ).await;
                    }
                };
                checkpoint.effect = Effect::Completed { request, output };
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    return mcp::fail_owned(pool, settings, claim, LOST_READ).await;
                }
                tx.commit().await.map_err(db)?;
                until = tokio::time::Instant::now() + CAPACITY_WAIT;
                continue;
            }
            (
                Effect::Completed { request, .. },
                provider::Receipt::Read(original, _),
                provider::Receipt::Absent,
            ) if request == &original => answer,
            (
                Effect::Completed { request, .. },
                provider::Receipt::Read(original, first),
                last @ provider::Receipt::Text { .. },
            ) if request == &original => {
                mcp::publish_with_advice(&mut tx, claim, context, last, Some(first), Some(name), advice)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            _ => {
                finish_error(&mut tx, &claim.id, LOST_READ)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        };

        let Some(selected) = select_model(&mut tx, &context, expected, true)
            .await
            .map_err(db)?
            .filter(|model| provider::model_witness(model) == witness)
        else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        let Ok(key) = encryption.decrypt_credential(&selected.encrypted_key) else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE)
                .await
                .map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        if !save(&mut tx, encryption, claim, &checkpoint)
            .await
            .map_err(db)?
        {
            tx.rollback().await.map_err(db)?;
            return mcp::fail_owned(pool, settings, claim, LOST_READ).await;
        }
        let slot = Slot {
            round: &claim.id,
            attempt: &attempt,
            agent: claim.agent,
        };
        let declaration = stage.asks_for_read().then_some(&checkpoint.definition);
        let submission = provider::reserve::<ConversationAuthorization>(
            &mut tx,
            slot,
            selected,
            &key,
            history,
            &context.prompt,
            &context.instructions,
            stage,
            declaration,
        )
        .await
        .map_err(db)?;
        let submission = match submission {
            Ok(submission) => submission,
            Err(reason) if reason == "saturated" && tokio::time::Instant::now() < until => {
                tx.rollback().await.map_err(db)?;
                tokio::time::sleep(POLL).await;
                continue;
            }
            Err(_) => {
                finish_error(&mut tx, &claim.id, UNUSABLE)
                    .await
                    .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        };
        tx.commit().await.map_err(db)?;
        let Some(result) = with_round_lease(pool, settings, claim, submission.send()).await? else { return Ok(()); };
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
    read: &LocalReadBinding,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let Some(requester) = requester else {
        return finish_error(tx, id, LOST_SCOPE).await.map_err(db);
    };
    let mut observed = false;
    for stage in provider::Stage::DOCUMENTATION_READ {
        match provider::receipt(
            tx,
            id,
            agent,
            requester,
            expected.model_id,
            stage,
            LocalReadKind::DocumentationCatalog.name(),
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
    if match load(tx, encryption, id, read).await.map_err(db)? {
        Stored::Invalid => true,
        Stored::Known(checkpoint) => matches!(checkpoint.effect, Effect::Started { .. }),
        Stored::Absent => observed,
    } {
        return finish_error(tx, id, LOST_READ).await.map_err(db);
    }
    if mcp::superseded(tx, id, room).await.map_err(db)? {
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
