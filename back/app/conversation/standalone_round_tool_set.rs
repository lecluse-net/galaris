//! The standalone text round for mounted system Skills and local reads.
//! An encrypted checkpoint stores only sealed effects. Each physical request
//! is reopened against the original catalogue prefix before its output is used.

use galaris_database::{Row, query, query_scalar};
use galaris_llm::standalone_conversation::{
    Slot,
    tool::{Accounting, tool_set as provider},
};
use galaris_messenger::conversation_tools as messenger;
use galaris_params::ParameterEncryption;
use galaris_services::conversation_catalog::{LocalReadBinding, LocalReadKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time;

use super::{
    AdviceStep, CAPACITY_WAIT, Claim, Context, ConversationAuthorization, Error, LOST_SCOPE,
    LocalReadPort, POLL, PgPool, Settings, Tx, UNUSABLE, apply_advice, apply_requested_control,
    catalogue, context_for_surface, decorate_bounded, deliver_result, dispatch, finish_error,
    local_read, mcp, memory, normal, owned, prepare_advice, scheduler, send_advice, skills, target,
    wire, with_round_lease,
};
use crate::{
    agent_directory_tools as directory, standalone_task_read_tool as task_read,
    turn_admission::debit_serial_read_round,
};

const VERSION: &str = "standalone-local-tools/v1";
const CHECKPOINT_LIMIT: usize = 180 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: String,
    round: String,
    authority: [u8; 32],
    context: [u8; 32],
    skills: skills::Journal,
    effects: Vec<Effect>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Effect {
    Skill {
        request: skills::Request,
    },
    Documentation {
        request: skills::Request,
        result: Value,
    },
    Task {
        request: skills::Request,
        receipt: task_read::Receipt,
    },
    Directory {
        request: skills::Request,
        result: Value,
    },
    Messenger {
        request: skills::Request,
        receipt: messenger::Receipt,
    },
}

impl Effect {
    fn request(&self) -> &skills::Request {
        match self {
            Self::Skill { request }
            | Self::Documentation { request, .. }
            | Self::Task { request, .. }
            | Self::Directory { request, .. }
            | Self::Messenger { request, .. } => request,
        }
    }
}

enum Stored {
    Absent,
    Known(Box<Checkpoint>),
    Invalid,
}

fn digest<T: Serialize>(value: &T) -> Result<[u8; 32], Error> {
    serde_json::to_vec(value)
        .map(|bytes| Sha256::digest(bytes).into())
        .map_err(|_| Error::Protocol("encode local Chat checkpoint witness".into()))
}

async fn load(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    claim: &Claim,
    authority: [u8; 32],
) -> Result<Stored, Error> {
    let row = query("SELECT encrypted_checkpoint,effect_started FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(&claim.id).fetch_one(&mut **tx).await?;
    let started: bool = row.try_get("effect_started")?;
    let Some(value) = row.try_get::<Option<&str>, _>("encrypted_checkpoint")? else {
        return Ok(if started {
            Stored::Invalid
        } else {
            Stored::Absent
        });
    };
    let checkpoint = (value.len() <= CHECKPOINT_LIMIT)
        .then(|| encryption.fernet().decrypt(value).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Checkpoint>(&bytes).ok());
    Ok(match checkpoint {
        Some(checkpoint)
            if checkpoint.version == VERSION
                && checkpoint.round == claim.id
                && checkpoint.authority == authority
                && checkpoint.effects.len() <= provider::TOOL_CALL_LIMIT as usize
                && (started != checkpoint.effects.is_empty())
                && checkpoint
                    .effects
                    .iter()
                    .enumerate()
                    .all(|(index, effect)| effect.request().slot as usize == index)
                && checkpoint
                    .skills
                    .requests()
                    .eq(checkpoint.effects.iter().filter_map(|effect| match effect {
                        Effect::Skill { request } => Some(request),
                        Effect::Documentation { .. }
                        | Effect::Task { .. }
                        | Effect::Directory { .. }
                        | Effect::Messenger { .. } => None,
                    })) =>
        {
            Stored::Known(Box::new(checkpoint))
        }
        _ => Stored::Invalid,
    })
}

async fn save(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    claim: &Claim,
    checkpoint: &Checkpoint,
) -> Result<bool, Error> {
    let value = serde_json::to_vec(checkpoint)
        .map_err(|_| Error::Protocol("encode local Chat checkpoint".into()))?;
    let value = encryption.fernet().encrypt(&value);
    if value.len() > CHECKPOINT_LIMIT {
        return Ok(false);
    }
    query_scalar::<_, bool>(
        "UPDATE public.conversation_rounds SET encrypted_checkpoint=$3,effect_started=$4
         WHERE id=$1::text::uuid AND lease_token=$2::text::uuid AND status='RUNNING'
           AND lease_expires_at>clock_timestamp() RETURNING true",
    )
    .bind(&claim.id)
    .bind(&claim.lease)
    .bind(value)
    .bind(!checkpoint.effects.is_empty())
    .fetch_optional(&mut **tx)
    .await
    .map(|row| row == Some(true))
}

pub(super) async fn has_foreign_calls(
    tx: &mut Tx<'_>,
    round: &str,
    decision: bool,
) -> Result<bool, Error> {
    let [first, second, last] = provider::slot_ids(round);
    let mut allowed = vec![first, second, last];
    if decision {
        allowed.push(galaris_llm::standalone_decision::slot_id(round));
        allowed.push(galaris_llm::standalone_decision::fallback::slot_id(round));
    }
    query_scalar("SELECT EXISTS(SELECT FROM public.llm_calls
        WHERE (conversation_round_id=$1::text::uuid OR id=$1::text::uuid) AND NOT (id=ANY($2::text[]::uuid[])))")
        .bind(round).bind(allowed).fetch_one(&mut **tx).await
}

pub(super) async fn requeue(tx: &mut Tx<'_>, round: &str, room: &str) -> Result<(), Error> {
    if mcp::superseded(tx, round, room).await? {
        return Ok(());
    }
    // The following live claim must reopen each receipt. It cannot turn a
    // foreign or uncertain physical request into another submission.
    scheduler::close_attempt(tx, round, "INTERRUPTED", None).await?;
    query(
        "UPDATE public.conversation_rounds SET status='FROZEN', interrupted_at=clock_timestamp(),
        lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL WHERE id=$1::text::uuid",
    )
    .bind(round)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn definitions(
    tx: &mut Tx<'_>,
    context: &Context,
    expected: &normal::Binding,
) -> Result<Option<Vec<Value>>, Error> {
    if expected.local_read.is_none()
        && expected.task_reads.is_empty()
        && expected.directory_reads.is_empty()
        && expected.messenger_reads.is_empty()
    {
        return Ok(Some(Vec::new()));
    }
    let catalogue::Projection::Ready(surface) = catalogue::project(tx, &context.target).await?
    else {
        return Ok(None);
    };
    if surface.documentation.as_ref().map(|offer| &offer.binding) != expected.local_read.as_ref()
        || !surface
            .tasks
            .iter()
            .map(|offer| &offer.binding)
            .eq(&expected.task_reads)
        || !surface
            .directory
            .iter()
            .map(|offer| &offer.binding)
            .eq(&expected.directory_reads)
        || !surface
            .messenger
            .iter()
            .map(|offer| &offer.binding)
            .eq(&expected.messenger_reads)
    {
        return Ok(None);
    }
    Ok(Some(surface.documentation.into_iter().chain(surface.tasks).map(|offer| json!({
        "name":offer.definition.name,"description":offer.definition.description,"inputSchema":offer.definition.input_schema
    })).chain(surface.directory.into_iter().map(|offer| json!({
        "name":offer.definition.name,"description":offer.definition.description,"inputSchema":offer.definition.input_schema
    }))).chain(surface.messenger.into_iter().map(|offer| offer.definition)).collect()))
}

fn task_binding<'a>(expected: &'a normal::Binding, name: &str) -> Option<&'a LocalReadBinding> {
    expected
        .task_reads
        .iter()
        .find(|binding| binding.kind.name() == name)
}

fn directory_binding<'a>(
    expected: &'a normal::Binding,
    name: &str,
) -> Option<&'a directory::Binding> {
    expected
        .directory_reads
        .iter()
        .find(|binding| binding.kind.name() == name)
}

fn messenger_binding<'a>(
    expected: &'a normal::Binding,
    name: &str,
) -> Option<&'a catalogue::MessengerBinding> {
    expected
        .messenger_reads
        .iter()
        .find(|binding| binding.kind.name() == name)
}

fn messenger_args(kind: catalogue::MessengerKind, args: &Value) -> Option<messenger::Read<'_>> {
    use catalogue::MessengerKind;
    let args = args.as_object()?;
    match kind {
        MessengerKind::ListRooms if args.is_empty() => Some(messenger::Read::ListRooms),
        MessengerKind::RoomHistory
            if args
                .keys()
                .all(|key| matches!(&**key, "room_id" | "limit" | "cursor")) =>
        {
            Some(messenger::Read::RoomHistory {
                room_id: args.get("room_id")?.as_str()?,
                limit: args.get("limit").map_or(Some(20), Value::as_i64)?,
                cursor: match args.get("cursor") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(value.as_str()?),
                },
            })
        }
        MessengerKind::SearchUsers if args.keys().all(|key| key == "query") => {
            Some(messenger::Read::SearchUsers {
                query: args.get("query").map_or(Some(""), Value::as_str)?,
            })
        }
        _ => None,
    }
}

fn messenger_output(receipt: &messenger::Receipt, language: &str) -> Option<String> {
    use messenger::Outcome;
    let language = language.split('-').next().unwrap_or(language);
    let error = match receipt.outcome() {
        Outcome::Found(value) => {
            return Some(
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned),
            );
        }
        Outcome::NoUsers => {
            return Some(
                match language {
                    "fr" => "Aucun utilisateur trouvé.",
                    "zh" => "未找到用户。",
                    _ => "No users found.",
                }
                .into(),
            );
        }
        Outcome::RoomsNotSupported => {
            let prefix = match language {
                "fr" => "Opération indisponible : ",
                "zh" => "操作不可用：",
                _ => "Operation unavailable: ",
            };
            return Some(format!(
                "{prefix}internal: capability 'rooms' is unsupported"
            ));
        }
        Outcome::InvalidLimit => "Room history limit must be between 1 and 500.",
        Outcome::InvalidCursor => "Invalid or out-of-scope room history cursor.",
        _ => return None,
    };
    let prefix = match language {
        "fr" => "Échec de l’opération : ",
        "zh" => "操作失败：",
        _ => "Operation failed: ",
    };
    Some(format!("{prefix}{error}"))
}

fn request(read: &provider::Read) -> skills::Request {
    let raw = read.request();
    skills::Request {
        slot: read.step().index(),
        ledger_id: read.ledger_id().into(),
        item_id: raw.item_id.clone(),
        call_id: raw.id.clone(),
        name: raw.name.clone(),
        arguments: raw.arguments.clone(),
    }
}

fn proof(
    scope: &provider::Scope,
    model: &wire::Model,
    context: &Context,
    runtime: &skills::Runtime,
    definitions: &[Value],
    earlier: &[(provider::Read, String)],
    private_user: Option<&str>,
) -> Option<(provider::Prepared, String)> {
    let instructions = runtime.instructions(&context.instructions);
    let definitions = runtime.tools(definitions).ok()?;
    let earlier = earlier
        .iter()
        .map(|(read, output)| provider::Replay {
            read,
            model_output: output,
        })
        .collect::<Vec<_>>();
    let prepared = provider::Prepared::new_with_private_user(
        scope,
        model,
        &context.history,
        &instructions,
        &definitions,
        &earlier,
        private_user,
    )?;
    Some((prepared, instructions))
}

fn merge(prior: Option<Accounting>, next: Accounting) -> Accounting {
    let (cost, usage) = mcp::accounting(prior, next);
    Accounting { cost, usage }
}

async fn done(
    mut tx: Tx<'_>,
    settings: &Settings,
    claim: &Claim,
    reason: &str,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    finish_error(&mut tx, &claim.id, reason).await.map_err(db)?;
    tx.commit().await.map_err(db)
}

pub(super) async fn run(
    pool: &PgPool,
    settings: &Settings,
    encryption: &ParameterEncryption,
    claim: &Claim,
    expected: &normal::Binding,
    local_tools: Option<&dyn LocalReadPort>,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let Some(skills_binding) = &expected.skills else {
        return Err("Missing Chat Skills admission".into());
    };
    if expected.local_read.is_some() && local_tools.is_none() {
        return mcp::fail_owned(pool, settings, claim, LOST_SCOPE).await;
    }
    let scope = provider::Scope {
        round: claim.id.clone(),
        agent: claim.agent,
        requester: claim.requester,
        authority: digest(&(&claim.room, expected)).map_err(db)?,
    };
    let mut until = time::Instant::now() + CAPACITY_WAIT;
    loop {
        let mut tx = pool.begin().await.map_err(db)?;
        let target = target(&mut tx, claim.requester, &claim.room)
            .await
            .map_err(db)?;
        if !owned(&mut tx, claim).await.map_err(db)? {
            return Ok(());
        }
        if apply_requested_control(&mut tx, claim).await.map_err(db)?
            || mcp::superseded(&mut tx, &claim.id, &claim.room)
                .await
                .map_err(db)?
        {
            return tx.commit().await.map_err(db);
        }
        let Some(target) = target.filter(|item| item.agent == claim.agent) else {
            return done(tx, settings, claim, LOST_SCOPE).await;
        };
        let Some(mut context) = context_for_surface(&mut tx, &claim.id, target, true, false, true)
            .await
            .map_err(db)?
        else {
            return done(tx, settings, claim, LOST_SCOPE).await;
        };
        match normal::prove(&mut tx, &context, None, expected.role())
            .await
            .map_err(db)?
        {
            normal::Proof::Qualified(current) if expected.matches_reproof(&current) => {}
            normal::Proof::Busy => {
                tx.rollback().await.map_err(db)?;
                if time::Instant::now() >= until {
                    return Ok(());
                }
                time::sleep(POLL).await;
                continue;
            }
            _ => return done(tx, settings, claim, LOST_SCOPE).await,
        }
        if !decorate_bounded(&mut tx, &mut context).await.map_err(db)? {
            return done(tx, settings, claim, LOST_SCOPE).await;
        }
        let memory = if let Some(witness) = &expected.memory {
            match memory::prepare(
                &mut tx,
                &context.target,
                &claim.id,
                &context.anchor_id,
                &context.prompt,
            )
            .await
            .map_err(db)?
            {
                memory::Outcome::Ready(materialized) if &materialized.witness == witness => {
                    Some(materialized)
                }
                memory::Outcome::Busy => {
                    tx.rollback().await.map_err(db)?;
                    if time::Instant::now() >= until {
                        return Ok(());
                    }
                    time::sleep(POLL).await;
                    continue;
                }
                _ => return done(tx, settings, claim, LOST_SCOPE).await,
            }
        } else {
            None
        };
        if let Some(memory) = &memory
            && !memory.system_instructions.is_empty()
        {
            let Some(system) = context.history.get_mut(0) else {
                return done(tx, settings, claim, LOST_SCOPE).await;
            };
            if system["role"] != "system" || system["content"] != context.instructions.as_str() {
                return done(tx, settings, claim, LOST_SCOPE).await;
            }
            context.instructions.push_str("\n\n");
            context.instructions.push_str(memory.system_instructions);
            if context.instructions.len() > super::MAX_TRANSCRIPT_BYTES {
                return done(tx, settings, claim, LOST_SCOPE).await;
            }
            system["content"] = json!(context.instructions);
        }
        let private_user = memory
            .as_ref()
            .map(|memory| memory.user_prompt.as_str())
            .filter(|prompt| *prompt != context.prompt.as_str());
        let Some(base) = definitions(&mut tx, &context, expected).await.map_err(db)? else {
            return done(tx, settings, claim, LOST_SCOPE).await;
        };
        let stored = load(&mut tx, encryption, claim, scope.authority)
            .await
            .map_err(db)?;
        let advice = if let Some(binding) = &expected.decision {
            let step = match &stored {
                Stored::Absent => {
                    // An absent encrypted journal does not authorize an extra
                    // decision ahead of a text slot from an older attempt.
                    let ids = provider::slot_ids(&claim.id);
                    let exists = query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.llm_calls WHERE id=ANY($1::text[]::uuid[]))")
                        .bind(ids.as_slice()).fetch_one(&mut *tx).await.map_err(db)?;
                    if exists {
                        AdviceStep::Unusable
                    } else {
                        prepare_advice(
                            &mut tx,
                            encryption,
                            claim,
                            &context,
                            binding,
                            time::Instant::now() < until,
                        )
                        .await
                        .map_err(db)?
                    }
                }
                Stored::Known(_) => dispatch::replay_advice(&mut tx, &claim.id, &context, binding)
                    .await
                    .map_err(db)?
                    .map_or(AdviceStep::Unusable, AdviceStep::Ready),
                Stored::Invalid => AdviceStep::Unusable,
            };
            match step {
                AdviceStep::Ready(advice) if apply_advice(&mut context, &advice) => Some(advice),
                AdviceStep::Submit(submission) => {
                    tx.commit().await.map_err(db)?;
                    if !send_advice(pool, settings, claim, submission).await? {
                        return Ok(());
                    }
                    until = time::Instant::now() + CAPACITY_WAIT;
                    continue;
                }
                AdviceStep::Busy => {
                    tx.rollback().await.map_err(db)?;
                    time::sleep(POLL).await;
                    continue;
                }
                _ => return done(tx, settings, claim, UNUSABLE).await,
            }
        } else {
            None
        };
        let context_hash = digest(&(&context.prompt, &context.history)).map_err(db)?;
        let mut checkpoint = match stored {
            Stored::Absent => Box::new(Checkpoint {
                version: VERSION.into(),
                round: claim.id.clone(),
                authority: scope.authority,
                context: context_hash,
                skills: skills::Journal::new(skills_binding.clone()),
                effects: Vec::new(),
            }),
            Stored::Known(checkpoint) if checkpoint.context == context_hash => checkpoint,
            _ => return done(tx, settings, claim, LOST_SCOPE).await,
        };
        let Some(profile) = context.profile else {
            return done(tx, settings, claim, LOST_SCOPE).await;
        };
        let Some(model) = wire::normal_text_model(&mut tx, profile, true)
            .await
            .map_err(db)?
            .filter(|model| expected.matches(model))
        else {
            return done(tx, settings, claim, LOST_SCOPE).await;
        };
        let full = match skills::reopen(&mut tx, claim.agent, skills_binding, &checkpoint.skills)
            .await
            .map_err(db)?
        {
            skills::Reopen::Ready(runtime) => runtime,
            skills::Reopen::Busy => return Ok(()),
            skills::Reopen::Changed => return done(tx, settings, claim, LOST_SCOPE).await,
        };
        let mut earlier = Vec::new();
        let mut accounting = None;
        for effect in &checkpoint.effects {
            let stored_request = effect.request();
            let before = match skills::reopen_before(
                &mut tx,
                claim.agent,
                skills_binding,
                &checkpoint.skills,
                stored_request.slot,
            )
            .await
            .map_err(db)?
            {
                skills::Reopen::Ready(before) => before,
                skills::Reopen::Busy => return Ok(()),
                skills::Reopen::Changed => return done(tx, settings, claim, LOST_SCOPE).await,
            };
            let Some((prepared, _)) = proof(
                &scope,
                &model,
                &context,
                &before,
                &base,
                &earlier,
                private_user,
            ) else {
                return done(tx, settings, claim, UNUSABLE).await;
            };
            let provider::Receipt::Read(read, usage) =
                provider::receipt(&mut tx, &prepared).await.map_err(db)?
            else {
                return done(tx, settings, claim, UNUSABLE).await;
            };
            if &request(&read) != stored_request {
                return done(tx, settings, claim, UNUSABLE).await;
            }
            let output = match effect {
                Effect::Skill { request } => full
                    .output(request)
                    .map(|result| result.model_content().to_owned()),
                Effect::Documentation { request, result }
                    if request.name == LocalReadKind::DocumentationCatalog.name()
                        && request.arguments == json!({})
                        && local_read::catalogue_result(result) =>
                {
                    Some(result.to_string())
                }
                Effect::Documentation { .. } => None,
                Effect::Task { request, receipt } => {
                    let Some(binding) = task_binding(expected, &request.name) else {
                        return done(tx, settings, claim, LOST_SCOPE).await;
                    };
                    if !task_read::revalidate_result(
                        &mut tx,
                        &context.target,
                        binding,
                        &request.name,
                        &request.arguments,
                        receipt,
                    )
                    .await
                    .map_err(db)?
                    {
                        return done(tx, settings, claim, LOST_SCOPE).await;
                    }
                    Some(receipt.result().to_string())
                }
                Effect::Directory { request, result } => {
                    let Some(binding) = directory_binding(expected, &request.name) else {
                        return done(tx, settings, claim, LOST_SCOPE).await;
                    };
                    match directory::revalidate_result(
                        &mut tx,
                        &catalogue::scope(&context.target),
                        binding,
                        &request.arguments,
                        result,
                    )
                    .await
                    .map_err(db)?
                    {
                        directory::Replay::Ready => Some(
                            result
                                .as_str()
                                .map_or_else(|| result.to_string(), str::to_owned),
                        ),
                        directory::Replay::Changed => {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        }
                        directory::Replay::Busy => return Ok(()),
                    }
                }
                Effect::Messenger { request, receipt } => {
                    let Some(binding) = messenger_binding(expected, &request.name) else {
                        return done(tx, settings, claim, LOST_SCOPE).await;
                    };
                    let Some(scope) = binding.owner_scope(&context.target) else {
                        return done(tx, settings, claim, LOST_SCOPE).await;
                    };
                    let Some(args) = messenger_args(binding.kind, &request.arguments) else {
                        return done(tx, settings, claim, UNUSABLE).await;
                    };
                    match messenger::reopen(&mut tx, &scope, args, receipt)
                        .await
                        .map_err(db)?
                    {
                        messenger::Replay::Ready => messenger_output(receipt, &context.language),
                        messenger::Replay::Changed => {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        }
                        messenger::Replay::Busy => return Ok(()),
                    }
                }
            };
            let Some(output) = output else {
                return done(tx, settings, claim, UNUSABLE).await;
            };
            earlier.push((read, output));
            accounting = Some(merge(accounting, usage));
        }
        let Some((prepared, instructions)) = proof(
            &scope,
            &model,
            &context,
            &full,
            &base,
            &earlier,
            private_user,
        ) else {
            return done(tx, settings, claim, UNUSABLE).await;
        };
        let received = provider::receipt(&mut tx, &prepared).await.map_err(db)?;
        let spent = checkpoint.effects.len() as u64;
        let Some(attempt) = mcp::activate(&mut tx, claim, expected, spent)
            .await
            .map_err(db)?
        else {
            return Ok(());
        };
        match received {
            provider::Receipt::Text {
                text,
                accounting: last,
            } => {
                let Accounting { cost, usage } = merge(accounting, last);
                let prompt = context.prompt.clone();
                let names = checkpoint
                    .effects
                    .iter()
                    .map(|effect| effect.request().name.as_str())
                    .collect::<Vec<_>>();
                deliver_result(
                    &mut tx,
                    claim,
                    context,
                    wire::Receipt::Complete {
                        text,
                        prompt,
                        instructions,
                        cost,
                        usage,
                        image: None,
                    },
                    &names,
                    advice,
                )
                .await
                .map_err(db)?;
                return tx.commit().await.map_err(db);
            }
            provider::Receipt::Read(read, _) if spent < provider::TOOL_CALL_LIMIT => {
                let request = request(&read);
                let effect = match full.prepare(&base, request.clone()) {
                    Ok(skills::Effect::Skill(prepared)) => {
                        if checkpoint.skills.append(prepared).is_err() {
                            return done(tx, settings, claim, UNUSABLE).await;
                        }
                        Effect::Skill { request }
                    }
                    Ok(skills::Effect::Other(request))
                        if request.name == LocalReadKind::DocumentationCatalog.name()
                            && request.arguments == json!({})
                            && expected.local_read.is_some() =>
                    {
                        let Some(port) = local_tools else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        let result = port.documentation_catalog(&mut tx).await.map_err(db)?;
                        if !local_read::catalogue_result(&result) {
                            return done(tx, settings, claim, UNUSABLE).await;
                        }
                        Effect::Documentation { request, result }
                    }
                    Ok(skills::Effect::Other(request))
                        if directory_binding(expected, &request.name).is_some() =>
                    {
                        let Some(binding) = directory_binding(expected, &request.name) else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        let Ok(result) = directory::execute(
                            &mut tx,
                            &catalogue::scope(&context.target),
                            binding,
                            request.arguments.clone(),
                            Some(&context.language),
                        )
                        .await
                        else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        Effect::Directory { request, result }
                    }
                    Ok(skills::Effect::Other(request))
                        if messenger_binding(expected, &request.name).is_some() =>
                    {
                        let Some(binding) = messenger_binding(expected, &request.name) else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        let Some(scope) = binding.owner_scope(&context.target) else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        let Some(args) = messenger_args(binding.kind, &request.arguments) else {
                            return done(tx, settings, claim, UNUSABLE).await;
                        };
                        match messenger::execute_recorded(&mut tx, &scope, args)
                            .await
                            .map_err(db)?
                        {
                            messenger::Recorded::Receipt(receipt) => {
                                Effect::Messenger { request, receipt }
                            }
                            messenger::Recorded::Refused(messenger::Outcome::Busy) => return Ok(()),
                            messenger::Recorded::Refused(messenger::Outcome::Denied) => {
                                return done(tx, settings, claim, LOST_SCOPE).await;
                            }
                            messenger::Recorded::Refused(_) => {
                                return done(tx, settings, claim, UNUSABLE).await;
                            }
                        }
                    }
                    Ok(skills::Effect::Other(request)) => {
                        let Some(binding) = task_binding(expected, &request.name) else {
                            return done(tx, settings, claim, UNUSABLE).await;
                        };
                        let Some(receipt) = task_read::invoke(
                            &mut tx,
                            &context.target,
                            binding,
                            &request.name,
                            &request.arguments,
                        )
                        .await
                        .map_err(db)?
                        else {
                            return done(tx, settings, claim, LOST_SCOPE).await;
                        };
                        Effect::Task { request, receipt }
                    }
                    _ => return done(tx, settings, claim, UNUSABLE).await,
                };
                if !debit_serial_read_round(&mut tx, &claim.id, &claim.lease, spent)
                    .await
                    .map_err(db)?
                {
                    return done(tx, settings, claim, UNUSABLE).await;
                }
                checkpoint.effects.push(effect);
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    tx.rollback().await.map_err(db)?;
                    return mcp::fail_owned(pool, settings, claim, UNUSABLE).await;
                }
                tx.commit().await.map_err(db)?;
                until = time::Instant::now() + CAPACITY_WAIT;
            }
            provider::Receipt::Running => {
                provider::mark_abandoned(&mut tx, settings, &prepared).await?;
                return done(tx, settings, claim, UNUSABLE).await;
            }
            provider::Receipt::Unusable | provider::Receipt::Read(..) => {
                return done(tx, settings, claim, UNUSABLE).await;
            }
            provider::Receipt::Absent => {
                let Ok(key) = encryption.decrypt_credential(&model.encrypted_key) else {
                    return done(tx, settings, claim, LOST_SCOPE).await;
                };
                if !save(&mut tx, encryption, claim, &checkpoint)
                    .await
                    .map_err(db)?
                {
                    return done(tx, settings, claim, UNUSABLE).await;
                }
                let reserved = provider::reserve::<ConversationAuthorization>(
                    &mut tx,
                    Slot {
                        round: &claim.id,
                        attempt: &attempt,
                        agent: claim.agent,
                    },
                    model,
                    &key,
                    &prepared,
                )
                .await
                .map_err(db)?;
                match reserved {
                    Ok(reserved) => {
                        if prepared.step() == provider::Step::First
                            && let Some(memory) = &memory
                        {
                            let [first, ..] = provider::slot_ids(&claim.id);
                            if !memory
                                .record_first_call(&mut tx, &first)
                                .await
                                .map_err(db)?
                            {
                                tx.rollback().await.map_err(db)?;
                                return mcp::fail_owned(pool, settings, claim, LOST_SCOPE).await;
                            }
                        }
                        tx.commit().await.map_err(db)?;
                        let Some(settled) =
                            with_round_lease(pool, settings, claim, reserved.send()).await?
                        else {
                            return Ok(());
                        };
                        let mut tx = pool.begin().await.map_err(db)?;
                        settled.record(&mut tx, settings).await?;
                        tx.commit().await.map_err(db)?;
                    }
                    Err(reason) if reason == "saturated" && time::Instant::now() < until => {
                        tx.rollback().await.map_err(db)?;
                        time::sleep(POLL).await;
                    }
                    Err(_) => return done(tx, settings, claim, UNUSABLE).await,
                }
            }
        }
    }
}
