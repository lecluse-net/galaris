//! Native model and tool loop for Tasks and conversations.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
};

use galaris_llm::responses::PortableReplayProfile;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::effect_control::{self, Boundary};
use crate::process_evidence::{LAUNCH, ProcessEvidence};
use crate::provider_turn::{ChatLoopProfile, Protocol};
use crate::replay;
use crate::skill_catalog::{LEGACY_READ, LOAD, Skill, SkillCatalog};

#[derive(Deserialize)]
struct SecondaryProtocolRejection {
    slot: usize,
    primary_spent: Option<bool>,
}

#[derive(Deserialize)]
struct TaskLoop {
    prompt: String,
    instructions: String,
    tools: Vec<Value>,
    request_limit: usize,
    tool_limit: usize,
    #[serde(default)]
    protocol: Protocol,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default)]
    reasoning_events: bool,
    #[serde(default)]
    #[serde(rename = "conversation_tools")]
    mounted_tools: bool,
    #[serde(default)]
    recover_inferences: bool,
    #[serde(default)]
    recovered_inferences: BTreeMap<usize, String>,
    #[serde(default)]
    recovered_fallback_switches: BTreeMap<usize, bool>,
    protocol_fallback_chat: Option<ChatLoopProfile>,
    protocol_rejection: Option<usize>,
    secondary_protocol_fallback_chat: Option<ChatLoopProfile>,
    secondary_protocol_rejection: Option<SecondaryProtocolRejection>,
    #[serde(default)]
    skills: Option<Vec<Skill>>,
    #[serde(default)]
    legacy_skill_local_reads: bool,
    #[serde(default)]
    legacy_skill_chat: bool,
    #[serde(default)]
    external_reads: BTreeSet<String>,
    replay: Option<replay::Startup>,
    #[serde(default)]
    task_effect_control: bool,
    #[serde(default)]
    conversation_effect_control: bool,
    #[serde(default)]
    project_reply: bool,
    #[serde(default)]
    process_evidence: bool,
    #[serde(default)]
    profile_fallback: bool,
    #[serde(default)]
    task_profile_fallback: bool,
    #[serde(default)]
    voice_profile_fallback: bool,
    fallback_protocol: Option<Protocol>,
    #[serde(default)]
    reply_provider_limit: Option<usize>,
    #[serde(default)]
    openai_responses: bool,
    #[serde(default)]
    fallback_openai_responses: bool,
    responses_profile: Option<PortableReplayProfile>,
    fallback_responses_profile: Option<PortableReplayProfile>,
    chat_profile: Option<ChatLoopProfile>,
    fallback_chat_profile: Option<ChatLoopProfile>,
}

pub(crate) struct Call<'a> {
    pub(crate) identity: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments: Value,
}

fn calls<'a>(
    items: &'a [Value],
    tools: &[Value],
    used: &mut BTreeSet<String>,
    mounted_tools: bool,
) -> Result<Vec<Call<'a>>, &'static str> {
    let mut output_ids = BTreeSet::new();
    items
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| {
            let output_id = item["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or("missing output item identity")?;
            let identity = item["call_id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or("invalid tool call identity")?;
            if item["status"] != "completed"
                || !output_ids.insert(output_id)
                || !used.insert(identity.to_owned())
            {
                return Err("duplicate or incomplete tool call");
            }
            let name = item["name"].as_str().ok_or("missing tool name")?;
            let tool = tools
                .iter()
                .find(|tool| tool["name"] == name)
                .ok_or("tool is outside the admitted catalogue")?;
            let arguments: Value =
                serde_json::from_str(item["arguments"].as_str().ok_or("missing tool arguments")?)
                    .map_err(|_| "invalid tool arguments")?;
            let fields = arguments
                .as_object()
                .ok_or("tool arguments must be an object")?;
            let schema = &tool["parameters"];
            if !mounted_tools && !schema["required"].is_array() {
                return Err("invalid mounted tool schema");
            }
            if (!mounted_tools || schema["additionalProperties"] == false)
                && fields
                    .keys()
                    .any(|key| schema["properties"].get(key).is_none())
            {
                return Err("unknown tool argument");
            }
            for required in schema["required"].as_array().into_iter().flatten() {
                let key = required.as_str().ok_or("invalid mounted tool field")?;
                let value = fields.get(key).ok_or("missing required tool argument")?;
                if schema["properties"][key]["enum"]
                    .as_array()
                    .is_some_and(|targets| !targets.contains(value))
                {
                    return Err("read target is outside the admitted catalogue");
                }
            }
            Ok(Call {
                identity,
                name,
                arguments,
            })
        })
        .collect()
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    run_loop(input, output, false)
}

pub fn run_effects(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    run_loop(input, output, true)
}

fn reject_replay(output: &mut impl Write, reason: &'static str) -> Result<(), &'static str> {
    send(output, json!({"kind":"replay-rejected","reason":reason}))?;
    Err(reason)
}

fn run_loop(
    input: &mut impl BufRead,
    output: &mut impl Write,
    effects: bool,
) -> Result<(), &'static str> {
    let task: TaskLoop =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid Task loop")?;
    let replay = match task
        .replay
        .as_ref()
        .map(|startup| startup.read(input, task.request_limit, task.tool_limit))
        .transpose()
    {
        Ok(replay) => replay,
        Err(reason) => return reject_replay(output, reason),
    };
    if replay.is_some() && !task.recover_inferences {
        return reject_replay(
            output,
            "a replay journal requires durable inference admission",
        );
    }
    if !task.recovered_inferences.is_empty() {
        let Some(replay) = &replay else {
            return reject_replay(
                output,
                "provider recovery requires a saved inference journal",
            );
        };
        if (task.profile_fallback && !task.task_profile_fallback)
            || task.conversation_effect_control
            || task.recovered_inferences.iter().any(|(slot, instruction)| {
                replay.inference(*slot).is_none()
                    || replay.operation(*slot, 0).is_some()
                    || instruction.trim().is_empty()
                    || instruction.len() > 16_000
            })
        {
            return reject_replay(
                output,
                "a recovered provider slot is not bound to an effect-free inference",
            );
        }
    }
    if !task.recovered_fallback_switches.is_empty()
        && (!task.task_profile_fallback
            || task.recovered_fallback_switches.len() != 1
            || task
                .recovered_fallback_switches
                .keys()
                .any(|slot| !task.recovered_inferences.contains_key(slot)))
    {
        return reject_replay(
            output,
            "invalid provider switch in the stopped Task journal",
        );
    }
    if task.task_effect_control && (!effects || replay.is_none()) {
        return reject_replay(
            output,
            "Task effect control requires the mounted Task journal",
        );
    }
    if task.conversation_effect_control
        && (!effects || !task.mounted_tools || replay.is_none() || task.task_effect_control)
    {
        return reject_replay(
            output,
            "Conversation effect control requires the mounted turn journal",
        );
    }
    if task.process_evidence
        && (!task.conversation_effect_control
            || !task.tools.iter().any(|tool| tool["name"] == LAUNCH))
    {
        return Err("Process evidence requires a governed conversation launch tool");
    }
    let physical_limit = match task.reply_provider_limit {
        None => task.request_limit,
        Some(limit @ (1 | 2))
            if task.profile_fallback
                && task.recover_inferences
                && task.request_limit == 1
                && task.tool_limit == 0
                && task.tools.is_empty()
                && !task.mounted_tools
                && !task.task_effect_control
                && !task.conversation_effect_control
                && !effects =>
        {
            limit
        }
        Some(_) => return Err("A reply provider allowance is restricted to one tool-free reply"),
    };
    if task.profile_fallback
        && !task.conversation_effect_control
        && task.reply_provider_limit.is_none()
        && !task.task_profile_fallback
    {
        return Err(
            "Profile fallback requires a governed conversation journal or an admitted reply",
        );
    }
    if task.task_profile_fallback
        && (!task.profile_fallback
            || replay.is_none()
            || task.conversation_effect_control
            || task.reply_provider_limit.is_some()
            || effects != task.task_effect_control)
    {
        return Err("Task fallback requires the admitted Task replay journal");
    }
    if task.voice_profile_fallback
        && (!task.profile_fallback
            || !task.conversation_effect_control
            || !task.recover_inferences
            || !task.project_reply
            || task.task_profile_fallback
            || task.reply_provider_limit.is_some()
            || task.protocol != Protocol::Chat
            || task.fallback_protocol != Some(Protocol::Responses)
            || !task.fallback_openai_responses
            || task.fallback_responses_profile.is_some())
    {
        return Err("Voice protocol fallback requires the governed stateless Responses lane");
    }
    // The reply allowance has already excluded tools, effects and multiple
    // logical turns. Only its direct profiled Chat and stateless Responses
    // routes may change codec, without weakening the Task and Voice checks.
    let reply_protocol_fallback = task.reply_provider_limit.is_some()
        && task.project_reply
        && task.responses_profile.is_none()
        && task.fallback_responses_profile.is_none()
        && match (task.protocol, task.fallback_protocol) {
            (Protocol::Chat, Some(Protocol::Responses)) => {
                task.chat_profile.is_some() && task.fallback_openai_responses
            }
            (Protocol::Responses, Some(Protocol::Chat)) => {
                task.openai_responses && task.fallback_chat_profile.is_some()
            }
            _ => false,
        };
    if task.fallback_protocol.is_some() && !task.task_profile_fallback
        && !task.voice_profile_fallback && !reply_protocol_fallback
    {
        return Err("A different fallback protocol requires an admitted Task, Voice or stateless reply route");
    }
    if task.protocol_fallback_chat.as_ref().is_some_and(|profile| {
        task.protocol != Protocol::Responses
            || task.openai_responses
            || !profile.valid()
            || replay.is_none()
            || !task.recover_inferences
            || task.conversation_effect_control
            || task.project_reply
            || (task.profile_fallback && task.fallback_protocol.is_none())
    }) {
        return Err("Protocol fallback requires an admitted native Task journal");
    }
    if task
        .secondary_protocol_fallback_chat
        .as_ref()
        .is_some_and(|profile| {
            !task.task_profile_fallback
                || !task.recover_inferences
                || task.fallback_protocol != Some(Protocol::Responses)
                || task.fallback_openai_responses
                || !profile.valid()
        })
    {
        return Err("Secondary protocol fallback requires an admitted native Task journal");
    }
    let invalid_rejection = |slot: usize| {
        slot >= physical_limit.saturating_sub(1)
            || task.recovered_inferences.contains_key(&slot)
            || replay.as_ref().is_none_or(|journal| {
                journal.inference(slot).is_none() || journal.operation(slot, 0).is_some()
            })
    };
    if task
        .protocol_rejection
        .is_some_and(|slot| task.protocol_fallback_chat.is_none() || invalid_rejection(slot))
        || task
            .secondary_protocol_rejection
            .as_ref()
            .is_some_and(|rejected| {
                task.secondary_protocol_fallback_chat.is_none()
                    || invalid_rejection(rejected.slot)
                    || task
                        .protocol_rejection
                        .is_some_and(|slot| slot >= rejected.slot)
            })
    {
        return reject_replay(output, "invalid settled Task protocol rejection");
    }
    let fallback_protocol = task.fallback_protocol.unwrap_or(task.protocol);
    if (task.openai_responses && task.protocol != Protocol::Responses)
        || (task.fallback_openai_responses
            && (fallback_protocol != Protocol::Responses || !task.profile_fallback))
    {
        return Err("The stateless OpenAI route requires the Responses protocol");
    }
    if [
        (
            task.responses_profile.as_ref(),
            task.openai_responses,
            task.protocol,
        ),
        (
            task.fallback_responses_profile.as_ref(),
            task.fallback_openai_responses,
            fallback_protocol,
        ),
    ]
    .into_iter()
    .any(|(profile, openai, protocol)| {
        profile.is_some_and(|profile| openai || protocol != Protocol::Responses || !profile.valid())
    }) || (task.fallback_responses_profile.is_some() && !task.profile_fallback)
    {
        return Err("Invalid portable Responses profile");
    }
    if task
        .chat_profile
        .as_ref()
        .is_some_and(|profile| task.protocol != Protocol::Chat || !profile.valid())
        || task.fallback_chat_profile.as_ref().is_some_and(|profile| {
            fallback_protocol != Protocol::Chat || !profile.valid() || !task.profile_fallback
        })
        || (task.profile_fallback
            && fallback_protocol == Protocol::Chat
            && task.chat_profile.is_some() != task.fallback_chat_profile.is_some()
            && task.protocol == fallback_protocol)
    {
        return Err("Invalid Chat profile for the admitted provider route");
    }
    let mounted_tools = task.mounted_tools || effects;
    if task.external_reads.iter().any(|name| {
        !task.tools.iter().any(|tool| tool["name"] == *name)
            || matches!(
                name.as_str(),
                crate::skill_catalog::LOAD | crate::skill_catalog::READ
            )
    }) {
        return Err("an external read is outside the admitted catalogue");
    }
    let scoped_skills = task.skills.is_some();
    let mut skills = SkillCatalog::new(task.skills.unwrap_or_default(), &task.tools)?;
    let legacy_skill = skills.is_legacy();
    let legacy_skill_responses = legacy_skill && !task.legacy_skill_chat;
    if task.legacy_skill_chat
        && (!legacy_skill
            || task.protocol != Protocol::Chat
            || task.chat_profile.is_none()
            || task.openai_responses
            || task.responses_profile.is_some())
    {
        return Err("the legacy Galaris Skill Chat route requires its admitted profile");
    }
    if task.legacy_skill_local_reads
        && (!legacy_skill || task.tools.is_empty() || !task.external_reads.is_empty()
            || replay.as_ref().is_none_or(|journal| task.tools.iter().any(|tool|
                tool["name"].as_str().is_none_or(|name| journal.read_only(name) != Some(true)))))
    {
        return Err("the legacy Galaris Skill's whole Service catalogue must be locally read-only");
    }
    if legacy_skill
        && ((legacy_skill_responses && (task.protocol != Protocol::Responses || !task.openai_responses))
            || !task.mounted_tools
            || effects != task.legacy_skill_local_reads
            || task.task_effect_control != task.legacy_skill_local_reads || task.conversation_effect_control
            || (!task.legacy_skill_local_reads && !task.tools.is_empty())
            || task.profile_fallback || task.protocol_fallback_chat.is_some() || !task.history.is_empty())
    {
        return Err("the legacy Galaris Skill requires an admitted local Task");
    }
    let mut history = task.history;
    history.push(json!({"role":"user","content":task.prompt}));
    let mut remaining_tools = task.tool_limit;
    let mut used_calls = BTreeSet::new();
    let mut previous_receipt = None;
    let mut identical_receipts = 0;
    let mut ordinal = 0;
    let mut process_evidence = task.process_evidence.then(ProcessEvidence::default);
    let mut secondary = false;
    let mut protocol = task.protocol;
    let mut openai_responses = task.openai_responses;
    let mut responses_profile = task.responses_profile.as_ref();
    let mut chat_profile = task.chat_profile.as_ref();
    let mut thoughts = BTreeMap::new();
    let mut extra_requests = 0;
    for index in 0..task.request_limit {
        if index + extra_requests >= physical_limit {
            return Err("Conversation model budget exceeded");
        }
        let secondary_rejection = task
            .secondary_protocol_rejection
            .as_ref()
            .filter(|item| item.slot == index);
        if task.protocol_rejection == Some(index) || secondary_rejection.is_some() {
            if let Some(spent) = secondary_rejection.and_then(|item| item.primary_spent) {
                if secondary {
                    return reject_replay(
                        output,
                        "the rejected slot cannot start the secondary route twice",
                    );
                }
                extra_requests += usize::from(spent);
                history = protocol.switch_history(
                    fallback_protocol,
                    history,
                    responses_profile.is_some() || task.fallback_responses_profile.is_some(),
                )?;
                protocol = fallback_protocol;
                secondary = true;
            }
            if secondary != secondary_rejection.is_some()
                || protocol != Protocol::Responses
                || index + 1 + extra_requests >= physical_limit
            {
                return reject_replay(
                    output,
                    "the rejected slot is not on the admitted Responses route",
                );
            }
            thoughts.clear();
            history = protocol.switch_history(Protocol::Chat, history, true)?;
            protocol = Protocol::Chat;
            responses_profile = None;
            openai_responses = false;
            chat_profile = if secondary {
                task.secondary_protocol_fallback_chat.as_ref()
            } else {
                task.protocol_fallback_chat.as_ref()
            };
            let saved = replay.as_ref().and_then(|journal| journal.inference(index));
            send(
                output,
                json!({"kind":"protocol-rejected", "slot":index, "saved_inference":saved}),
            )?;
            // The closed rejection uses one request from the original budget
            // and produces no provider history or effect.
            continue;
        }
        if let Some(instruction) = task.recovered_inferences.get(&index) {
            if let Some(spent) = task.recovered_fallback_switches.get(&index) {
                extra_requests += usize::from(*spent);
                if secondary || index + extra_requests >= physical_limit {
                    return reject_replay(
                        output,
                        "the stopped provider switch exceeds the admission",
                    );
                }
                thoughts.clear();
                history = protocol.switch_history(
                    fallback_protocol,
                    history,
                    responses_profile.is_some() || task.fallback_responses_profile.is_some(),
                )?;
                protocol = fallback_protocol;
                openai_responses = task.fallback_openai_responses;
                responses_profile = task.fallback_responses_profile.as_ref();
                chat_profile = task.fallback_chat_profile.as_ref();
                secondary = true;
            }
            let saved = replay.as_ref().and_then(|replay| replay.inference(index));
            send(
                output,
                json!({"kind":"recovered", "slot":index, "saved_inference":saved}),
            )?;
            // The interrupted generation committed no provider turn. Only
            // already confirmed history and tool receipts cross this boundary.
            history.push(json!({"role":"user","content":instruction}));
            continue;
        }
        let mut tool_limit =
            if index + 1 == task.request_limit || index + 1 + extra_requests == physical_limit {
                0
            } else {
                remaining_tools.min(32)
            };
        let mut tools = if tool_limit > 0 {
            skills.tools(&task.tools)
        } else {
            Vec::new()
        };
        let instructions = skills.instructions(&task.instructions);
        let instructions = match &process_evidence {
            Some(evidence) => evidence.append_to(&instructions),
            None => instructions,
        };
        // Responses carries the revealed reader in history. Chat has no such
        // item, so send the full current catalogue, still hidden until loaded.
        let provider_tools: &[Value] = if legacy_skill_responses {
            &tools[..tools.len().min(task.tools.len() + 1)]
        } else {
            &tools
        };
        let mut body = protocol.routed_body(
            &history,
            &instructions,
            provider_tools,
            openai_responses,
            chat_profile,
            &thoughts,
        );
        if legacy_skill_responses && !provider_tools.is_empty() {
            body["tools"][0]["strict"] = json!(true);
        }
        if let Some(profile) = responses_profile {
            profile.render(&mut body)?;
        }
        let mut frame = json!({"kind":"infer","body":body});
        if let Some(replay) = &replay {
            frame["slot"] = json!(index);
            frame["saved_inference"] = json!(replay.inference(index));
        }
        if scoped_skills {
            frame["active_skills"] = json!(skills.active().collect::<Vec<_>>());
        }
        if task.profile_fallback {
            frame["secondary"] = json!(secondary);
        }
        if task.protocol_fallback_chat.is_some() || task.secondary_protocol_fallback_chat.is_some()
        {
            frame["protocol"] = json!(match protocol {
                Protocol::Chat => "chat",
                Protocol::Responses => "responses",
            });
        }
        send(output, frame)?;
        if task.recover_inferences {
            let binding = task
                .replay
                .as_ref()
                .zip(replay.as_ref())
                .map(|(startup, replay)| startup.binding(replay, index));
            galaris_llm::inference_recovery::negotiate(input, output, binding)?;
        }
        if task.profile_fallback {
            let opening = receive(input)?;
            match opening["kind"].as_str() {
                Some("provider-ready") => {}
                Some("primary-unavailable") if !secondary => {
                    let spent = opening["spent"]
                        .as_bool()
                        .ok_or("Missing primary provider request accounting")?;
                    if task.voice_profile_fallback && (index != 0 || spent) {
                        return Err("The Voice fallback is restricted to the first unsubmitted request");
                    }
                    extra_requests += usize::from(spent);
                    if index + extra_requests >= physical_limit {
                        send(output, json!({"kind":"profile-fallback-denied"}))?;
                        return Err("Conversation fallback exhausted its provider allowance");
                    }
                    if index + 1 + extra_requests == physical_limit {
                        tools.clear();
                        tool_limit = 0;
                    }
                    // Private provider reasoning does not accompany public history
                    // and settled tool receipts onto the secondary route.
                    thoughts.clear();
                    history = protocol.switch_history(
                        fallback_protocol,
                        history,
                        responses_profile.is_some() || task.fallback_responses_profile.is_some(),
                    )?;
                    protocol = fallback_protocol;
                    openai_responses = task.fallback_openai_responses;
                    responses_profile = task.fallback_responses_profile.as_ref();
                    chat_profile = task.fallback_chat_profile.as_ref();
                    let mut body = protocol.routed_body(
                        &history,
                        &instructions,
                        &tools,
                        openai_responses,
                        chat_profile,
                        &thoughts,
                    );
                    if let Some(profile) = responses_profile {
                        profile.render(&mut body)?;
                    }
                    send(output, json!({"kind":"profile-fallback","body":body}))?;
                    if receive(input)?["kind"] != "provider-ready" {
                        return Err("The secondary provider did not open its stream");
                    }
                    secondary = true;
                }
                _ => return Err("Invalid conversation provider opening verdict"),
            }
        }
        let (reply, projection) = if task.project_reply {
            let (reply, projection) = protocol.collect_profiled_reply(
                input,
                output,
                tool_limit,
                task.reasoning_events,
                chat_profile,
            )?;
            (reply, Some(projection))
        } else {
            (
                protocol.collect_profiled(
                    input,
                    output,
                    tool_limit,
                    task.reasoning_events,
                    chat_profile,
                )?,
                None,
            )
        };
        // Validate the entire batch before requesting its first dispatch.
        let calls = calls(&reply.calls, &tools, &mut used_calls, mounted_tools)?;
        if let Some(replay) = &replay
            && let Err(reason) = replay.validate_turn(index, &calls)
        {
            return reject_replay(output, reason);
        }
        let invented = projection
            .as_ref()
            .map(|projection| projection.invented_turn);
        if let Some(projection) = projection {
            projection.send(output, calls.is_empty().then_some(reply.text.as_str()))?;
        }
        if calls.is_empty() {
            if replay.as_ref().is_some_and(|replay| !replay.ended(index)) {
                return reject_replay(
                    output,
                    "the provider ended before its saved inference history",
                );
            }
            if reply.text.trim().is_empty() {
                return Err("the provider returned neither a tool call nor a text answer");
            }
            let mut frame = json!({"kind":"complete","text":reply.text});
            if replay.is_some() {
                frame["slot"] = json!(index);
            }
            return send(output, frame);
        }
        remaining_tools = remaining_tools
            .checked_sub(calls.len())
            .ok_or("Task tool budget exceeded")?;
        let mut receipts = Vec::with_capacity(calls.len());
        let mut discard_assistant_text = invented.unwrap_or(false);
        let legacy_loaded_before = legacy_skill && skills.active().next().is_some();
        for (receipt_index, call) in calls.into_iter().enumerate() {
            let external_read = task.external_reads.contains(call.name);
            let mut request = json!({"kind":"tool","call_id":call.identity,"name":call.name,"arguments":call.arguments});
            if let Some(replay) = &replay {
                request["receipt_index"] = json!(receipt_index);
                request["ordinal"] = json!(ordinal);
                request["saved_operation"] = json!(replay.operation(index, receipt_index));
            }
            if external_read {
                request["external_read"] = json!(true);
            }
            let duplicate_load = legacy_skill && call.name == LOAD && call.arguments["id"] == "galaris"
                && skills.active().next().is_some();
            if duplicate_load {
                request["skill_duplicate"] = json!(if legacy_loaded_before { "active" } else { "same_reply" });
            }
            send(output, request)?;
            let skill = scoped_skills
                && (matches!(call.name, LOAD | crate::skill_catalog::READ) || (legacy_skill && call.name == LEGACY_READ));
            let boundary = if task.conversation_effect_control {
                Some(Boundary::Conversation {
                    skill,
                    permit: invented.map(|invented| !invented),
                })
            } else if task.task_effect_control && !skill {
                Some(Boundary::Task {
                    external: external_read,
                })
            } else {
                None
            };
            let expected = if let Some(boundary) = boundary {
                let replay = replay
                    .as_ref()
                    .expect("governed Task effect requires a replay journal");
                let settled = effect_control::negotiate(
                    input,
                    output,
                    call.identity,
                    replay.operation(index, receipt_index),
                    replay
                        .read_only(call.name)
                        .ok_or("Tool is outside the saved effect policies")?,
                    boundary,
                );
                match settled {
                    Ok(completion) => Some(completion),
                    Err(reason) => {
                        send(
                            output,
                            json!({"kind":boundary.kind("blocked"),"call_id":call.identity,"reason":reason}),
                        )?;
                        return Err(reason);
                    }
                }
            } else {
                None
            };
            let receipt = receive(input)?;
            if expected.is_some_and(|completion| !completion.allows(&receipt)) {
                return Err("Task tool response contradicts the native settlement");
            }
            if effects && receipt["kind"] == "suspend" && receipt["call_id"] == call.identity {
                let reason = match receipt["reason"].as_str() {
                    Some("authorization") => "authorization",
                    Some("children") if !external_read => "children",
                    _ => return Err("invalid Task suspension"),
                };
                return send(
                    output,
                    json!({"kind":"suspended","call_id":call.identity,"reason":reason}),
                );
            }
            if mounted_tools
                && (receipt["kind"] != "receipt" || receipt["call_id"] != call.identity)
            {
                return Err("the tool receipt does not match the outstanding call");
            }
            if external_read != (receipt["external_read"] == true) {
                return Err("the tool receipt does not match its catalog source");
            }
            let content = receipt["content"].as_str().ok_or("missing tool receipt")?;
            if call.name == LAUNCH
                && let Some(evidence) = &mut process_evidence
            {
                evidence.record(content, receipt["success"] == true);
            }
            let mut additional_tools = None;
            let rendered_content: Option<String> = if scoped_skills
                && call.name == LOAD
                && receipt["skill_loaded"] == true
            {
                skills.load(&call.arguments, content)?;
                if let Some(reader) = skills.legacy_reader() {
                    if duplicate_load {
                        return Err("a duplicate Galaris Skill load cannot reveal another reader");
                    }
                    if legacy_skill_responses {
                        additional_tools = Some(json!({"type":"additional_tools", "role":"developer", "tools":[reader]}));
                    }
                    let guide: String = serde_json::from_str(content).map_err(|_| "invalid legacy Galaris guide receipt")?;
                    Some(json!({"instructions": guide}).to_string())
                } else {
                    Some(r#"{"status":"loaded","detail":"Use the loaded skill from the system instructions."}"#.to_owned())
                }
            } else if legacy_skill && call.name == LEGACY_READ && receipt["skill_read_success"] == true {
                Some(serde_json::from_str(content).map_err(|_| "invalid legacy Galaris file receipt")?)
            } else {
                None
            };
            if mounted_tools {
                if invented.is_none() {
                    discard_assistant_text |= receipt["discard_assistant_text"] == true;
                }
                let signature = (call.name.to_owned(), call.arguments, content.to_owned());
                if previous_receipt.as_ref() == Some(&signature) {
                    identical_receipts += 1;
                    if identical_receipts >= 3 {
                        return Err("the tool repeatedly returned the same result");
                    }
                } else {
                    identical_receipts = 1;
                    previous_receipt = Some(signature);
                }
            }
            receipts.push(protocol.receipt(call.identity, rendered_content.as_deref().unwrap_or(content)));
            if let Some(addition) = additional_tools {
                receipts.push(addition);
            }
            ordinal += 1;
        }
        if let Some(mut assistant) = reply.assistant {
            if discard_assistant_text {
                assistant["content"] = json!("");
            }
            if let Some(thought) = reply.thought {
                thoughts.insert(history.len(), thought);
            }
            history.push(assistant);
        } else {
            history.extend(
                reply
                    .calls
                    .into_iter()
                    .filter(|item| {
                        !(invented.is_some() && discard_assistant_text && item["type"] == "message")
                    })
                    .filter_map(|item| {
                        if openai_responses {
                            galaris_llm::responses::replay_item(&item, Some(false))
                        } else {
                            Some(item)
                        }
                    }),
            );
        }
        history.extend(receipts);
    }
    Err("Task model budget exceeded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovered_generation_must_have_a_saved_slot_without_receipts() {
        let attempt = "11111111-1111-1111-1111-111111111111";
        let inference = "22222222-2222-2222-2222-222222222222";
        let operation = "33333333-3333-3333-3333-333333333333";
        for receipts in [
            json!([]),
            json!([{"name":"create","call_id":"saved-call","operation_id":operation,
                    "policy":"non_idempotent","arguments":{}}]),
        ] {
            let journal = serde_json::to_vec(&json!({
                "policies":{"create":"non_idempotent"},
                "slots":[{"id":inference,"attempt_id":attempt,"receipts":receipts}],
            }))
            .unwrap();
            let mut frames = Vec::new();
            send(&mut frames, json!({
                "prompt":"Create a resource","instructions":"","tools":[],"request_limit":1,"tool_limit":1,
                "recover_inferences":true,"replay":{"attempt_id":attempt,"size":journal.len()},
                "recovered_inferences":{"0":"Continue after confirmed stop"},
            })).unwrap();
            frames.extend(journal);
            let mut output = Vec::new();
            let verdict = run(&mut frames.as_slice(), &mut output);
            let frame = receive(&mut output.as_slice()).unwrap();
            if receipts.as_array().unwrap().is_empty() {
                assert_eq!(frame["kind"], "recovered");
                assert_eq!(frame["saved_inference"], inference);
                assert_eq!(verdict, Err("Task model budget exceeded"));
            } else {
                assert_eq!(frame["kind"], "replay-rejected");
                assert_eq!(
                    verdict,
                    Err("a recovered provider slot is not bound to an effect-free inference"),
                );
            }
        }
    }

    #[test]
    fn a_reply_allowance_cannot_enroll_tools() {
        let mut frame = Vec::new();
        send(
            &mut frame,
            json!({"prompt":"Reply only","instructions":"","tools":[{"name":"write"}],
                   "request_limit":1,"tool_limit":0,"reply_provider_limit":2,
                   "profile_fallback":true,"recover_inferences":true}),
        )
        .unwrap();
        let mut input = frame.as_slice();
        let mut output = Vec::new();
        assert_eq!(
            run(&mut input, &mut output),
            Err("A reply provider allowance is restricted to one tool-free reply")
        );
        assert!(output.is_empty());
    }

    #[test]
    fn a_failed_physical_call_cannot_overrun_the_reply_allowance() {
        let mut frames = Vec::new();
        send(
            &mut frames,
            json!({"prompt":"Reply only","instructions":"","tools":[],"request_limit":1,
                   "tool_limit":0,"reply_provider_limit":1,"profile_fallback":true,"recover_inferences":true}),
        )
        .unwrap();
        send(
            &mut frames,
            json!({"kind":"inference-slot","provider_state":"new"}),
        )
        .unwrap();
        send(
            &mut frames,
            json!({"kind":"primary-unavailable","spent":true}),
        )
        .unwrap();
        let mut input = frames.as_slice();
        let mut output = Vec::new();
        assert_eq!(
            run(&mut input, &mut output),
            Err("Conversation fallback exhausted its provider allowance")
        );
        let mut wire = output.as_slice();
        assert_eq!(receive(&mut wire).unwrap()["kind"], "infer");
        assert_eq!(receive(&mut wire).unwrap()["kind"], "inference-admission");
        assert_eq!(
            receive(&mut wire).unwrap()["kind"],
            "profile-fallback-denied"
        );
        assert!(wire.is_empty());
    }

    #[test]
    fn external_reads_must_be_in_the_admitted_provider_catalogue() {
        let mut frame = Vec::new();
        send(
            &mut frame,
            json!({"prompt":"Read a source","instructions":"","tools":[],
                   "request_limit":2,"tool_limit":1,"external_reads":["source_lookup"]}),
        )
        .unwrap();
        let mut input = frame.as_slice();
        let mut output = Vec::new();
        assert_eq!(
            run_effects(&mut input, &mut output),
            Err("an external read is outside the admitted catalogue")
        );
        assert!(output.is_empty());
    }

    #[test]
    fn rejects_a_mixed_batch_before_admitting_any_tool_dispatch() {
        let tool = json!({"name":"file_read","parameters":{
            "properties":{"uri":{"enum":["document://allowed"]}},
            "required":["uri"]
        }});
        let items = [
            json!({"type":"function_call","status":"completed","id":"one","call_id":"read-1",
                   "name":"file_read","arguments":"{\"uri\":\"document://allowed\"}"}),
            json!({"type":"function_call","status":"completed","id":"two","call_id":"read-2",
                   "name":"file_read","arguments":"{\"uri\":\"document://unadmitted\"}"}),
        ];
        assert!(
            calls(
                &items[..1],
                std::slice::from_ref(&tool),
                &mut BTreeSet::new(),
                false,
            )
            .is_ok()
        );
        assert_eq!(
            calls(&items, &[tool], &mut BTreeSet::new(), false).err(),
            Some("read target is outside the admitted catalogue")
        );
    }
}
