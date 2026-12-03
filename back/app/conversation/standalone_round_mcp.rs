//! Standalone Chat with a closed catalogue of one already Enabled MCP read.
//! The round lease owns the encrypted tool receipt and both provider slots.

use galaris_database::{PgPool, Row, Settings, query, query_scalar};
use galaris_llm::standalone_conversation::{Slot, tool as provider};
use galaris_params::ParameterEncryption;
use galaris_services::mcp_read::{self, AdmittedRead, Binding, ReadScope, ReadTransport};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Claim, Context, ConversationAuthorization, Error, LEASE_SECONDS, LOST_SCOPE, MAX_TRANSCRIPT_BYTES,
    Receipt, Tx, UNUSABLE, apply_requested_control, context_for, decorate_bounded, deliver_with_read, finish_error,
    normal, owned, scheduler, target, wire};
use crate::turn_admission::{bind_read_round, bind_serial_read_round, debit_read_round};

#[path = "standalone_round_mcp_serial.rs"]
mod serial;

const VERSION: &str = "standalone-chat-read/v1";
const MAX_CHECKPOINT: usize = 180 * 1024;
const LOST_READ: &str = "The Conversation read did not leave a usable receipt. It was not replayed.";

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    version: String,
    round: String,
    scope: normal::ReadBinding,
    configuration: [u8; 32],
    provider: [u8; 32],
    definition: Value,
    history: Value,
    #[serde(flatten)]
    effect: Effect,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
enum Effect { Absent, Started { request: provider::Requested }, Completed { request: provider::Requested, output: Value } }

enum Stored { Absent, Known(Box<Checkpoint>), Invalid }

fn sonnet(expected: &normal::Binding, scope: &normal::ReadBinding) -> Option<provider::SonnetReadTransport> {
    (expected.closed_chat() == Some(wire::ClosedChat::Anthropic)).then(|| match scope.tool.transport {
        ReadTransport::Sse => provider::SonnetReadTransport::Sse,
        ReadTransport::Streamable => provider::SonnetReadTransport::Streamable,
    })
}

fn version(sonnet: Option<provider::SonnetReadTransport>) -> &'static str {
    sonnet.map_or(VERSION, provider::SonnetReadTransport::checkpoint_version)
}

async fn load(tx: &mut Tx<'_>, encryption: &ParameterEncryption, round: &str, scope: &normal::ReadBinding,
              sonnet: Option<provider::SonnetReadTransport>) -> Result<Stored, Error> {
    let row = query(
        "SELECT encrypted_checkpoint,effect_started FROM public.conversation_rounds WHERE id=$1::text::uuid",
    ).bind(round).fetch_one(&mut **tx).await?;
    let ciphertext: Option<String> = row.try_get("encrypted_checkpoint")?;
    let effect: bool = row.try_get("effect_started")?;
    let Some(ciphertext) = ciphertext else { return Ok(if effect { Stored::Invalid } else { Stored::Absent }); };
    let checkpoint = (ciphertext.len() <= MAX_CHECKPOINT).then(|| encryption.fernet().decrypt(&ciphertext).ok()).flatten()
        .and_then(|bytes| serde_json::from_slice::<Checkpoint>(&bytes).ok());
    let Some(checkpoint) = checkpoint.filter(|value| value.version == version(sonnet) && value.round == round && &value.scope == scope
        && value.definition["name"] == scope.tool.public_name && value.history.is_array()
        && effect == !matches!(value.effect, Effect::Absent)) else { return Ok(Stored::Invalid); };
    Ok(Stored::Known(Box::new(checkpoint)))
}

async fn save(tx: &mut Tx<'_>, encryption: &ParameterEncryption, claim: &Claim, checkpoint: &Checkpoint) -> Result<bool, Error> {
    let record = serde_json::to_vec(checkpoint).map_err(|_| Error::Protocol("encode standalone Chat read checkpoint".into()))?;
    let encrypted = encryption.fernet().encrypt(&record);
    if encrypted.len() > MAX_CHECKPOINT { return Ok(false); }
    query_scalar("UPDATE public.conversation_rounds SET encrypted_checkpoint=$3,effect_started=$4
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='RUNNING'
          AND lease_expires_at>clock_timestamp() RETURNING true")
        .bind(&claim.id).bind(&claim.lease).bind(encrypted).bind(!matches!(checkpoint.effect, Effect::Absent))
        .fetch_optional(&mut **tx).await.map(|row| row == Some(true))
}

async fn current(
    tx: &mut Tx<'_>, encryption: &ParameterEncryption, claim: &Claim, expected: &normal::Binding, scope: &normal::ReadBinding,
) -> Result<Option<(Context, Binding)>, Error> {
    let current = target(tx, claim.requester, &claim.room).await?;
    if !owned(tx, claim).await? || apply_requested_control(tx, claim).await? || superseded(tx, &claim.id, &claim.room).await? {
        return Ok(None);
    }
    let context = match current.filter(|target| target.agent == claim.agent) {
        Some(target) => context_for(tx, &claim.id, target, true).await?,
        None => None,
    };
    let Some(mut context) = context else {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    };
    if !matches!(normal::prove(tx, &context, None, Some(scope.role_id)).await?, normal::Proof::Qualified(current) if expected.matches_reproof(&current))
        || !decorate_bounded(tx, &mut context).await?
    {
        finish_error(tx, &claim.id, LOST_SCOPE).await?;
        return Ok(None);
    }
    let binding = mcp_read::prepare_conversation_bound(tx, claim.agent, &scope.tool.public_name, encryption, ReadScope {
        service_id:scope.tool.service_id, connection_id:scope.tool.connection_id,
    }, scope.tool.transport).await;
    match binding {
        Ok(binding) => Ok(Some((context, binding))),
        Err(mcp_read::Rejection::Storage) => Err(Error::Protocol("read exact Conversation MCP binding".into())),
        Err(_) => {
            finish_error(tx, &claim.id, LOST_SCOPE).await?;
            Ok(None)
        }
    }
}

pub(super) async fn superseded(tx: &mut Tx<'_>, round: &str, room: &str) -> Result<bool, Error> {
    let Some(successor) = scheduler::pending_successor(tx, round, room).await? else { return Ok(false); };
    let effect: bool = query_scalar("SELECT effect_started FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(round).fetch_one(&mut **tx).await?;
    if !effect { scheduler::merge_inputs(tx, round, &successor).await?; }
    else { scheduler::consume_inputs(tx, round).await?; }
    let (attempt, round_status) = if effect { ("SUCCESS", "SUCCEEDED") } else { ("SUPERSEDED", "SUPERSEDED") };
    scheduler::close_attempt(tx, round, attempt, None).await?;
    scheduler::finish_round(tx, round, round_status, scheduler::Finish { delivery:Some("SKIPPED"),
        clear_checkpoint:true,clear_control:true,..Default::default() }).await?;
    Ok(true)
}

pub(super) async fn activate(
    tx: &mut Tx<'_>, claim: &Claim, expected: &normal::Binding, received: u64,
) -> Result<Option<String>, Error> {
    let transitioned = query_scalar::<_, bool>("UPDATE public.conversation_rounds SET status='RUNNING'
        WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='CLAIMED'
        AND lease_expires_at>clock_timestamp() RETURNING true")
        .bind(&claim.id).bind(&claim.lease).fetch_optional(&mut **tx).await?.is_some();
    if transitioned {
        if expected.serial_tool_budget() {
            bind_serial_read_round(tx, &claim.id, &claim.lease, expected.model_id, &expected.model_code, received).await
        } else {
            bind_read_round(tx, &claim.id, &claim.lease, expected.model_id, &expected.model_code, received == 1).await
        }
    } else {
        let (requests, tools) = if expected.serial_tool_budget() { (3_i64, 2_i64) } else { (2_i64, 1_i64) };
        query_scalar("SELECT id::text FROM public.conversation_round_attempts WHERE round_id=$1::text::uuid
            AND lease_token=$2::text::uuid AND status='CLAIMED' AND finished_at IS NULL
            AND inference_admission->'request_limit'=to_jsonb($3::bigint)
            AND inference_admission->'tool_call_limit'=to_jsonb($4::bigint)")
            .bind(&claim.id).bind(&claim.lease).bind(requests).bind(tools).fetch_optional(&mut **tx).await
    }
}

async fn receipt(
    tx: &mut Tx<'_>, claim: &Claim, expected: &normal::Binding, scope: &normal::ReadBinding, stage: provider::Stage,
) -> Result<provider::Receipt, Error> {
    provider::receipt(tx, &claim.id, claim.agent, claim.requester, expected.model_id, stage, &scope.tool.public_name).await
}

async fn model(
    tx: &mut Tx<'_>, profile: Option<i32>, lock: bool, expected: &normal::Binding,
) -> Result<Option<wire::Model>, Error> {
    let model = if expected.closed_chat() == Some(wire::ClosedChat::Anthropic) {
        let Some(profile) = profile else { return Ok(None); };
        wire::normal_text_model(tx, profile, lock).await?
    } else {
        wire::model(tx, profile, lock).await?
    };
    Ok(model.filter(|model| expected.matches(model)))
}

pub(super) fn accounting(first: Option<provider::Accounting>, last: provider::Accounting) -> (f64, Value) {
    let Some(first) = first else { return (last.cost, last.usage); };
    let cost = first.cost + last.cost;
    let requests = first.usage["requests"].as_u64().unwrap_or(1)
        .saturating_add(last.usage["requests"].as_u64().unwrap_or(1));
    let mut usage = json!({"requests":requests,"cost":cost});
    for key in ["input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "reasoning_tokens"] {
        usage[key] = json!(first.usage[key].as_u64().unwrap_or_default().saturating_add(last.usage[key].as_u64().unwrap_or_default()));
    }
    usage["token_quality"] = json!(if first.usage["token_quality"] == "exact" && last.usage["token_quality"] == "exact" { "exact" } else { "unknown" });
    usage["cost_quality"] = json!(match (first.usage["cost_quality"].as_str(), last.usage["cost_quality"].as_str()) {
        (Some("exact"), Some("exact")) => "exact",
        (Some("exact" | "estimated"), Some("exact" | "estimated")) => "estimated",
        _ => "unknown",
    });
    (cost, usage)
}

pub(super) async fn publish(
    tx: &mut Tx<'_>, claim: &Claim, context: Context, last: provider::Receipt,
    first: Option<provider::Accounting>, tool: Option<&str>,
) -> Result<(), Error> {
    let provider::Receipt::Text { text, prompt, instructions, accounting: last } = last else {
        return finish_error(tx, &claim.id, UNUSABLE).await;
    };
    let (cost, usage) = accounting(first, last);
    deliver_with_read(tx, claim, context, Receipt::Complete { text, prompt, instructions, cost, usage, image:None }, tool).await
}

pub(super) async fn publish_with_advice(
    tx: &mut Tx<'_>, claim: &Claim, context: Context, last: provider::Receipt,
    first: Option<provider::Accounting>, tool: Option<&str>, advice: Option<super::dispatch::Advice>,
) -> Result<(), Error> {
    let provider::Receipt::Text { text, prompt, instructions, accounting: last } = last else {
        return finish_error(tx, &claim.id, UNUSABLE).await;
    };
    if instructions != context.instructions {
        return finish_error(tx, &claim.id, UNUSABLE).await;
    }
    let (cost, usage) = accounting(first, last);
    super::deliver_result(tx, claim, context, Receipt::Complete { text, prompt, instructions, cost, usage, image: None }, tool.as_slice(), advice).await
}

fn matches_checkpoint(checkpoint: &Checkpoint, binding: &Binding, provider: [u8;32], context: &Context) -> bool {
    checkpoint.configuration == binding.configuration_witness() && checkpoint.provider == provider
        && checkpoint.history == context.history
}

pub(super) async fn fail_owned(pool: &PgPool, settings: &Settings, claim: &Claim, failure: &str) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let _ = target(&mut tx, claim.requester, &claim.room).await.map_err(db)?;
    if owned(&mut tx, claim).await.map_err(db)? && !apply_requested_control(&mut tx, claim).await.map_err(db)? {
        finish_error(&mut tx, &claim.id, failure).await.map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

pub(super) async fn run(pool: &PgPool, settings: &Settings, encryption: &ParameterEncryption, claim: &Claim) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let expected = claim.normal.as_ref().ok_or("Missing Conversation read admission")?;
    if expected.serial_read() { return serial::run(pool, settings, encryption, claim, expected).await; }
    let scope = expected.read.as_ref().ok_or("Missing Conversation read scope")?;
    let sonnet = sonnet(expected, scope);
    let (ask_stage, answer_stage) = provider::Stage::read(sonnet);
    let mut described: Option<(Binding, Value)> = None;
    let mut admitted: Option<AdmittedRead> = None;
    let mut until = tokio::time::Instant::now() + super::CAPACITY_WAIT;
    loop {
        let mut tx = pool.begin().await.map_err(db)?;
        let Some((context, binding)) = current(&mut tx, encryption, claim, expected, scope).await.map_err(db)? else {
            tx.commit().await.map_err(db)?;
            if let Some(admitted) = admitted { admitted.close().await; }
            return Ok(());
        };
        if scheduler::renew_round(&mut tx, &claim.id, &claim.lease, LEASE_SECONDS).await.map_err(db)?["state"] != "running" {
            tx.rollback().await.map_err(db)?;
            if let Some(admitted) = admitted { admitted.close().await; }
            return Ok(());
        }
        let Some(selected) = model(&mut tx, context.profile, false, expected).await.map_err(db)? else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            if let Some(admitted) = admitted { admitted.close().await; }
            return Ok(());
        };
        let provider_witness = provider::model_witness(&selected);
        let stored = load(&mut tx, encryption, &claim.id, scope, sonnet).await.map_err(db)?;
        let ask = receipt(&mut tx, claim, expected, scope, ask_stage).await.map_err(db)?;
        let answer = receipt(&mut tx, claim, expected, scope, answer_stage).await.map_err(db)?;
        let mut checkpoint = match stored {
            Stored::Known(checkpoint) if matches_checkpoint(&checkpoint, &binding, provider_witness, &context) => checkpoint,
            Stored::Absent if matches!((&ask, &answer), (provider::Receipt::Absent, provider::Receipt::Absent)) => {
                let Some((previous, definition)) = described.take() else {
                    tx.commit().await.map_err(db)?;
                    match binding.describe_single().await {
                        Ok(definition) => { described = Some((binding, definition)); continue; }
                        Err(_) => return fail_owned(pool, settings, claim, LOST_READ).await,
                    }
                };
                if !previous.matches(&binding) {
                    finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
                    return tx.commit().await.map_err(db);
                }
                Box::new(Checkpoint {version:version(sonnet).into(),round:claim.id.clone(),scope:scope.clone(),
                    configuration:binding.configuration_witness(),provider:provider_witness,definition,
                    history:context.history.clone(),effect:Effect::Absent})
            }
            _ => {
                finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                if let Some(admitted) = admitted { admitted.close().await; }
                return Ok(());
            }
        };
        let received = u64::from(matches!(checkpoint.effect, Effect::Completed { .. }));
        let Some(attempt) = activate(&mut tx, claim, expected, received).await.map_err(db)? else {
            return Err("The Conversation read attempt could not be bound".into());
        };
        let (stage, history, definition) = match (&checkpoint.effect, ask, answer) {
            (Effect::Absent, provider::Receipt::Absent, provider::Receipt::Absent) =>
                (ask_stage, context.history.clone(), Some(&checkpoint.definition)),
            (Effect::Absent, answer @ provider::Receipt::Text { .. }, provider::Receipt::Absent) => {
                publish(&mut tx, claim, context, answer, None, None).await.map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            (Effect::Absent, provider::Receipt::Read(request, _), provider::Receipt::Absent) => {
                let Some(call) = admitted.take() else {
                    tx.commit().await.map_err(db)?;
                    match binding.discover(request.arguments).await {
                        Ok(call) => { admitted = Some(call); continue; }
                        Err(_) => return fail_owned(pool, settings, claim, LOST_READ).await,
                    }
                };
                if !call.matches(&binding) || call.definition() != &checkpoint.definition {
                    finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
                    tx.commit().await.map_err(db)?;
                    call.close().await;
                    return Ok(());
                }
                if !debit_read_round(&mut tx, &claim.id, &claim.lease).await.map_err(db)? {
                    tx.rollback().await.map_err(db)?;
                    call.close().await;
                    return fail_owned(pool, settings, claim, LOST_READ).await;
                }
                checkpoint.effect = Effect::Started { request:request.clone() };
                if !save(&mut tx, encryption, claim, &checkpoint).await.map_err(db)? {
                    tx.rollback().await.map_err(db)?;
                    call.close().await;
                    return fail_owned(pool, settings, claim, LOST_READ).await;
                }
                tx.commit().await.map_err(db)?;
                let output = match call.execute(binding).await {
                    Ok(output) if output.is_object() && output.to_string().len() <= MAX_TRANSCRIPT_BYTES
                        && !output.to_string().contains("\\u0000") => output,
                    _ => return fail_owned(pool, settings, claim, LOST_READ).await,
                };
                let mut tx = pool.begin().await.map_err(db)?;
                if !owned(&mut tx, claim).await.map_err(db)? { return Ok(()); }
                checkpoint.effect = Effect::Completed { request, output };
                if !save(&mut tx, encryption, claim, &checkpoint).await.map_err(db)? {
                    return Err("The Conversation read result exceeded its durable receipt bound".into());
                }
                tx.commit().await.map_err(db)?;
                until = tokio::time::Instant::now() + super::CAPACITY_WAIT;
                continue;
            }
            (Effect::Completed { request, output }, provider::Receipt::Read(original, _), provider::Receipt::Absent) if request == &original => {
                let mut history = context.history.as_array().cloned().ok_or("Invalid Conversation history")?;
                history.extend(request.provider_items(output, answer_stage));
                (answer_stage, Value::Array(history), None)
            }
            (Effect::Completed { request, .. }, provider::Receipt::Read(original, first), last @ provider::Receipt::Text { .. }) if request == &original => {
                publish(&mut tx, claim, context, last, Some(first), Some(&scope.tool.public_name)).await.map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            _ => {
                finish_error(&mut tx, &claim.id, UNUSABLE).await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                if let Some(admitted) = admitted { admitted.close().await; }
                return Ok(());
            }
        };
        let Some(model) = model(&mut tx, context.profile, true, expected).await.map_err(db)?
            .filter(|model| provider::model_witness(model) == provider_witness) else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
            finish_error(&mut tx, &claim.id, LOST_SCOPE).await.map_err(db)?;
            return tx.commit().await.map_err(db);
        };
        if !save(&mut tx, encryption, claim, &checkpoint).await.map_err(db)? {
            tx.rollback().await.map_err(db)?;
            return fail_owned(pool, settings, claim, LOST_READ).await;
        }
        let slot = Slot { round:&claim.id, attempt:&attempt, agent:claim.agent };
        let submission = provider::reserve::<ConversationAuthorization>(&mut tx, slot, model, &key, history, &context.prompt,
            &context.instructions, stage, definition).await.map_err(db)?;
        let submission = match submission {
            Ok(submission) => submission,
            Err(reason) if reason == "saturated" && tokio::time::Instant::now() < until => {
                tx.rollback().await.map_err(db)?;
                if stage.asks_for_read() { described = Some((binding, checkpoint.definition)); }
                tokio::time::sleep(super::POLL).await;
                continue;
            }
            Err(_) => {
                finish_error(&mut tx, &claim.id, UNUSABLE).await.map_err(db)?;
                return tx.commit().await.map_err(db);
            }
        };
        tx.commit().await.map_err(db)?;
        // The physical reservation precedes the request. A lost persistence
        // acknowledgement can never authorize posting that slot twice.
        let result = submission.send().await;
        let mut tx = pool.begin().await.map_err(db)?;
        provider::record(&mut tx, settings, &claim.id, stage, result).await?;
        tx.commit().await.map_err(db)?;
    }
}

pub(super) async fn recover(
    tx: &mut Tx<'_>, settings: &Settings, encryption: &ParameterEncryption, id: &str, room: &str,
    agent: i32, requester: Option<i32>, expected: &normal::Binding,
) -> Result<(), String> {
    if expected.serial_read() { return serial::recover(tx, settings, encryption, id, room, agent, requester, expected).await; }
    let db = |error| settings.diagnostic(&error);
    let scope = expected.read.as_ref().ok_or("Missing interrupted Conversation read scope")?;
    let Some(requester) = requester else { return finish_error(tx, id, LOST_SCOPE).await.map_err(db); };
    let sonnet = sonnet(expected, scope);
    let (ask_stage, answer_stage) = provider::Stage::read(sonnet);
    for stage in [ask_stage, answer_stage] {
        match provider::receipt(tx, id, agent, requester, expected.model_id, stage, &scope.tool.public_name).await.map_err(db)? {
            provider::Receipt::Running => {
                provider::record(tx, settings, id, stage, galaris_llm::standalone_responses::Completed::ambiguous()).await?;
                return finish_error(tx, id, UNUSABLE).await.map_err(db);
            }
            provider::Receipt::Unusable => return finish_error(tx, id, UNUSABLE).await.map_err(db),
            _ => {}
        }
    }
    if match load(tx, encryption, id, scope, sonnet).await.map_err(db)? {
        Stored::Invalid => true,
        Stored::Known(checkpoint) => matches!(checkpoint.effect, Effect::Started { .. }),
        Stored::Absent => false,
    } {
        return finish_error(tx, id, LOST_READ).await.map_err(db);
    }
    if superseded(tx, id, room).await.map_err(db)? { return Ok(()); }
    scheduler::close_attempt(tx, id, "INTERRUPTED", None).await.map_err(db)?;
    // Keep an authenticated completed receipt on the same round. The new
    // attempt must revalidate access and may consume it only in Answer.
    galaris_database::query("UPDATE public.conversation_rounds SET status='FROZEN', interrupted_at=clock_timestamp(),
        lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL WHERE id=$1::text::uuid")
        .bind(id).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}

pub(super) async fn has_foreign_calls(tx: &mut Tx<'_>, round: &str, serial: bool) -> Result<bool, Error> {
    if serial { provider::has_foreign_serial_read_calls(tx, round).await }
    else { provider::has_foreign_calls(tx, round).await }
}
