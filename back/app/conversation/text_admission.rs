//! Freeze and claim a new native direct text conversation in the caller's transaction.

use serde_json::{Value, json};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use super::{
    execution::{self, NATIVE_TEXT_WORKER},
    inference::RoundClaim,
    round_control::{
        self, PausedSource,
        deferred::{self, DeferredRequest},
    },
};
use crate::app::{
    harness::contracts::{InferenceError, InferenceRequest, ModelParameters, Output},
    llm::store::InferenceStore,
    messenger::native_input::{self, Anchor, Target},
};

const INITIAL_LEASE_SECONDS: i32 = 45;
pub(super) const NATIVE_INSTRUCTIONS: &str = "\n\nUse only the read-only directory tools explicitly offered for this turn. If none are available, answer from the conversation alone. Never change resources, enqueue work, or claim to have done so.";
const CONTEXT_SOFT_MAX_CHARS: usize = 16_000;
const CONTEXT_SOFT_OVERFLOW_CHARS: usize = 2_000;
const CONTEXT_MESSAGE_OVERHEAD_CHARS: usize = 80;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug)]
pub(crate) enum TextRejection {
    ModeChanged(bool),
    Unsupported,
    Busy,
    ModelUnavailable,
    Storage(sqlx::Error),
    Inference(InferenceError),
}

impl From<sqlx::Error> for TextRejection {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(FromRow)]
struct AgentProfile {
    profile_id: Option<i32>,
    first_name: String,
    last_name: String,
    job_title: Option<String>,
    personality: Option<String>,
    job_description: Option<String>,
}

#[derive(FromRow)]
pub(super) struct Model {
    pub id: i32,
    pub code: String,
    pub reasoning_effort: Option<String>,
}

pub(crate) struct Plan(Admission);

enum Admission {
    New(NewRound),
    Append(DeferredRequest),
}

struct NewRound {
    model: Model,
    system_prompt: String,
    request_limit: u32,
    paused: Option<PausedSource>,
}

/// The Messenger room lock is held from the mode decision until the inference
/// has been reserved. Existing rounds retain their own scheduler and lease.
pub(crate) async fn prepare(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    language: &str,
) -> Result<Plan, TextRejection> {
    if deep_pending(db, target.room_id).await? {
        return Err(TextRejection::Busy);
    }
    let active = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,status FROM public.conversation_rounds WHERE room_id=$1
           AND status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','WAITING_APPROVAL')
         ORDER BY (status IN ('CLAIMED','RUNNING')) DESC,created_at,id LIMIT 3 FOR UPDATE",
    )
    .bind(target.room_id)
    .fetch_all(&mut **db)
    .await?;
    let paused = match active.as_slice() {
        [] => None,
        [(id, status)] if matches!(status.as_str(), "PAUSED" | "CLAIMED" | "RUNNING") => Some(
            round_control::paused_source(db, store, target.room_id, *id, target.requester)
                .await
                .map_err(TextRejection::Inference)?
                .ok_or(TextRejection::Busy)?,
        ),
        [(id, running), (successor, frozen)]
            if matches!(running.as_str(), "CLAIMED" | "RUNNING") && frozen == "FROZEN" =>
        {
            let predecessor =
                round_control::draining_source_attempt(db, target.room_id, *id, target.requester)
                    .await
                    .map_err(TextRejection::Inference)?
                    .ok_or(TextRejection::Busy)?;
            let pending = deferred::appendable(db, *id, predecessor, *successor)
                .await
                .map_err(TextRejection::Inference)?
                .ok_or(TextRejection::Busy)?;
            return Ok(Plan(Admission::Append(pending)));
        }
        _ => return Err(TextRejection::Busy),
    };
    let (model, mut system_prompt) =
        model_context(db, target.agent_id, language, TextTier::Conversation).await?;
    system_prompt.push_str("\n\nUse only tools explicitly offered for this turn. If none are available, answer from the conversation alone. Use work_list or work_get before acting on an existing Work. Only change a Work at the user's request. Never claim an action without a successful tool receipt.");
    system_prompt.push_str(&format!(
        "\nPrivate Chat turn received at {}. For a real deadline, offer specific preparation and an early reminder with time to act. \
         Check calendar_list for the personal agenda and timezone and calendar_events for existing commitments when available. \
         Resolve relative dates locally. If timing or consent is unclear, ask one focused question with a proposed time. \
         When authorized, use work_run if offered (omit agent_id) for calendar writes. Give the exact deadline, advance notice, \
         agreed follow-up and private recipient. On changes or completion, identify the existing reminder before updating it. \
         Work submission alone never confirms scheduling or delivery.",
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    ));
    let request_limit = request_limit(db).await?;
    Ok(Plan(Admission::New(NewRound {
        model,
        system_prompt,
        request_limit,
        paused,
    })))
}

pub(super) async fn deep_pending(db: &mut Tx<'_>, room_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.deep_sessions s
             JOIN public.deep_submissions d ON d.session_id = s.id
             WHERE s.room_id = $1 AND s.closed_at IS NULL
               AND d.state IN ('queued', 'running', 'steering', 'waiting_approval'))",
    )
    .bind(room_id)
    .fetch_one(&mut **db)
    .await
}

pub(super) async fn ordinary_round_pending(
    db: &mut Tx<'_>,
    room_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.conversation_rounds WHERE room_id = $1
               AND status IN ('FROZEN', 'CLAIMED', 'RUNNING', 'PAUSED', 'WAITING_APPROVAL'))",
    )
    .bind(room_id)
    .fetch_one(&mut **db)
    .await
}

#[derive(Clone, Copy)]
pub(super) enum TextTier {
    Conversation,
    StandardExecution,
}

pub(super) async fn model_context(
    db: &mut Tx<'_>,
    agent_id: i32,
    language: &str,
    tier: TextTier,
) -> Result<(Model, String), TextRejection> {
    model_context_for_room(db,agent_id,language,tier,false).await
}

pub(super) async fn model_context_for_room(
    db: &mut Tx<'_>,
    agent_id: i32,
    language: &str,
    tier: TextTier,
    group: bool,
) -> Result<(Model, String), TextRejection> {
    let profile = sqlx::query_as::<_, AgentProfile>(
        "SELECT profile_id, first_name, last_name, job_title, left(personality, 4096) AS personality,
                left(job_description, 4096) AS job_description
         FROM public.agents WHERE id = $1 AND deleted_at IS NULL FOR SHARE",
    ).bind(agent_id).fetch_optional(&mut **db).await?.ok_or(TextRejection::Unsupported)?;
    let profile_id = match profile.profile_id {
        Some(id) => Some(id),
        None => sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name = 'llm_profile_id' FOR SHARE",
        )
        .fetch_optional(&mut **db)
        .await?
        .flatten()
        .and_then(|id| id.trim().parse::<i32>().ok()),
    }
    .ok_or(TextRejection::ModelUnavailable)?;
    // Python aliases Conversation to the low text tier and Deep execution to standard.
    let standard = matches!(tier, TextTier::StandardExecution);
    let mut model = sqlx::query_as::<_, Model>(
        "SELECT m.id, m.code, CASE WHEN $2 THEN p.text_standard_reasoning_effort
                                  ELSE p.text_low_reasoning_effort END AS reasoning_effort
         FROM public.llm_profiles p JOIN public.llms m
           ON m.id = CASE WHEN $2 THEN p.text_standard_llm_id ELSE p.text_low_llm_id END
         WHERE p.id = $1 AND m.resource_type = 'model' AND m.input_text AND m.output_text
         FOR SHARE OF p, m",
    )
    .bind(profile_id)
    .bind(standard)
    .fetch_optional(&mut **db)
    .await?
    .ok_or(TextRejection::ModelUnavailable)?;
    model.reasoning_effort = model
        .reasoning_effort
        .and_then(|effort| normalized_effort(&effort).map(str::to_owned));
    let name = format!("{} {}", profile.first_name, profile.last_name);
    let room = if group { "group chat visible to all participants" } else { "direct Chat" };
    let system_prompt = format!(
        "You are {}, the agent in this {room}. Reply in the conversation language ({language}) unless asked otherwise. \
         Continue the conversation naturally.\n\
         Position: {}\nPersonality: {}\nJob description: {}",
        name.trim(),
        profile.job_title.as_deref().unwrap_or_default(),
        profile.personality.as_deref().unwrap_or_default(),
        profile.job_description.as_deref().unwrap_or_default(),
    );
    Ok((model, system_prompt))
}

pub(super) async fn request_limit(db: &mut Tx<'_>) -> Result<u32, sqlx::Error> {
    let configured = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = 'WORK_AGENT_MAX_REQUESTS' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await?
    .flatten();
    Ok(configured
        .as_deref()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| (1..=500).contains(value))
        .unwrap_or(200))
}

pub(super) async fn model_accepts_image(db: &mut Tx<'_>, model: i32) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query_scalar(
            "SELECT input_image FROM public.llms WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(model)
        .fetch_optional(&mut **db)
        .await?
        .unwrap_or(false),
    )
}

pub(crate) struct Turn<'a> {
    pub message_id: Uuid,
    pub text: &'a str,
    pub language: &'a str,
    pub reply: Option<&'a Anchor>,
    pub image_uri: Option<&'a str>,
}

pub(crate) async fn admit(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    plan: Plan,
    turn: Turn<'_>,
) -> Result<Uuid, TextRejection> {
    let selection = super::routing::decide(
        db,
        target.room_id,
        target.agent_id,
        turn.message_id,
        Some(target.requester),
        turn.language,
    )
    .await
    .map_err(TextRejection::Inference)?;
    if !matches!(
        selection,
        crate::app::dispatch::DispatchSelection::Deterministic {
            reason: crate::app::dispatch::DispatchReason::HumanSender,
            ..
        }
    ) {
        return Err(TextRejection::Unsupported);
    }
    let plan = match plan.0 {
        Admission::New(plan) => plan,
        Admission::Append(pending) => {
            if turn.image_uri.is_some() {
                return Err(TextRejection::Busy);
            }
            crate::app::contact::acquisition::capture_in(
                db,
                target.agent_id,
                "conversation_round",
                pending.claim.round_id,
                turn.text,
                &pending.request.history,
                target.speakers(),
            )
            .await?;
            return deferred::append(
                db,
                pending,
                turn.message_id,
                &reply_prompt(turn.text, turn.reply),
            )
            .await
            .map_err(TextRejection::Inference);
        }
    };
    if turn.image_uri.is_some() {
        if plan.paused.is_some() {
            return Err(TextRejection::Busy);
        }
        if !model_accepts_image(db, plan.model.id).await? {
            return Err(TextRejection::ModelUnavailable);
        }
    }
    let round_id = Uuid::new_v4();
    let source_round = plan.paused.as_ref().map(|paused| paused.id);
    let draining = plan
        .paused
        .as_ref()
        .and_then(|pause| pause.draining_attempt)
        .is_some();
    let claim = RoundClaim {
        round_id,
        attempt_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: target.agent_id,
        model_id: plan.model.id,
        model_code: plan.model.code,
        reasoning_effort: plan.model.reasoning_effort,
        request_limit: Some(plan.request_limit),
    };
    sqlx::query(
        "INSERT INTO public.conversation_rounds (id, room_id, requester_user_id, topic_id, language,
             driver_code, status, lease_owner, lease_token, lease_expires_at, attempt_count, source_round_id, contact_memory_item_id)
         VALUES ($1, $2, $3, $4, $5, 'internal', CASE WHEN $10 THEN 'FROZEN' ELSE 'CLAIMED' END, $6,
                 CASE WHEN $10 THEN NULL ELSE $7 END,
                 CASE WHEN $10 THEN NULL ELSE clock_timestamp() + make_interval(secs => $8) END, 1, $9, (SELECT contact_memory_item_id FROM public.messenger_messages WHERE id=$11))",
    ).bind(round_id).bind(target.room_id).bind(target.requester).bind(target.topic_id).bind(turn.language)
     .bind(NATIVE_TEXT_WORKER).bind(claim.lease_token).bind(INITIAL_LEASE_SECONDS).bind(source_round).bind(draining).bind(turn.message_id)
     .execute(&mut **db).await?;
    let mut inputs = plan
        .paused
        .as_ref()
        .filter(|_| !draining)
        .map(|paused| paused.inputs.clone())
        .unwrap_or_default();
    inputs.push(turn.message_id);
    sqlx::query(
        "INSERT INTO public.conversation_round_messages (round_id, message_id, role, sequence)
         SELECT $1,id,'input',sequence::integer FROM unnest($2::uuid[]) WITH ORDINALITY AS input(id,sequence)",
    )
    .bind(round_id)
    .bind(inputs)
    .execute(&mut **db)
    .await?;
    let mut parameters = ModelParameters {
        temperature: Some(0.0),
        ..ModelParameters::default()
    };
    if let Some(effort) = &claim.reasoning_effort {
        parameters
            .additional
            .insert("reasoning_effort".into(), json!(effort));
    }
    let prompt = turn_prompt(turn.text, turn.reply, turn.image_uri);
    let (prompt, history) =
        if let Some(paused) = plan.paused.as_ref().filter(|_| !draining) {
            sqlx::query(
            "UPDATE public.conversation_rounds SET status='SUPERSEDED', resolved_by_round_id=$2,
                 finished_at=clock_timestamp() WHERE id=$1 AND status='PAUSED'",
        ).bind(paused.id).bind(round_id).execute(&mut **db).await?;
            (
                continuation_prompt(Some(&paused.request.prompt), std::slice::from_ref(&prompt)),
                paused.request.history.clone(),
            )
        } else {
            (
                prompt,
                native_input::history(db, target, turn.message_id).await?,
            )
        };
    crate::app::contact::acquisition::capture_in(
        db,
        target.agent_id,
        "conversation_round",
        round_id,
        turn.text,
        &history,
        target.speakers(),
    )
    .await?;
    let request = InferenceRequest {
        run_id: round_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt,
        system_prompt: plan.system_prompt,
        history,
        parameters,
        output: Output::Text,
        purpose: "conversation.text".to_owned(),
        deadline_seconds: None,
    };
    let mut admission = json!({"model_id": claim.model_id, "model_code": claim.model_code,
        "reasoning_effort": claim.reasoning_effort, "request_limit": plan.request_limit});
    admission["tool_call_limit"] =
        json!(crate::app::llm::embedded_limit::tool_call_limit(db).await?);
    admission["tool_calls_used"] = json!(0);
    if let Some(paused) = plan.paused
        && let Some(predecessor_attempt) = paused.draining_attempt
    {
        let deferred = DeferredRequest {
            predecessor_attempt,
            input_id: turn.message_id,
            following_input_ids: Vec::new(),
            recent_prompts: Vec::new(),
            claim: claim.clone(),
            request: request.clone(),
        };
        admission["deferred_pause"] = serde_json::to_value(deferred)
            .map_err(|_| TextRejection::Inference(InferenceError::Storage))?;
    }
    sqlx::query(
        "INSERT INTO public.conversation_round_attempts (id, round_id, attempt_number, worker_id,
             lease_token, status, inference_admission)
         VALUES ($1, $2, 1, $3, $4, CASE WHEN $6 THEN 'AWAITING_PAUSE' ELSE 'CLAIMED' END, $5)",
    )
    .bind(claim.attempt_id)
    .bind(round_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(claim.lease_token)
    .bind(admission)
    .bind(draining)
    .execute(&mut **db)
    .await?;
    super::activity::notify(db, target.room_id, round_id).await?;
    if draining {
        return Ok(round_id);
    }
    execution::enqueue_round(db, store, claim, &request)
        .await
        .map_err(TextRejection::Inference)
}

/// Keep the same recent-input character window as Python's conversation turn.
/// The full ordered input journal remains the authority for the round.
pub(super) fn recent_prompt_count<'a>(prompts: impl DoubleEndedIterator<Item = &'a str>) -> usize {
    let mut total = 0;
    let mut selected = 0;
    for prompt in prompts.rev() {
        let size = prompt.chars().count() + CONTEXT_MESSAGE_OVERHEAD_CHARS;
        if selected != 0 && total + size > CONTEXT_SOFT_MAX_CHARS + CONTEXT_SOFT_OVERFLOW_CHARS {
            break;
        }
        selected += 1;
        total += size;
        if total >= CONTEXT_SOFT_MAX_CHARS {
            break;
        }
    }
    selected
}

pub(super) fn continuation_prompt(previous: Option<&str>, recent: &[String]) -> String {
    let prompts = previous
        .into_iter()
        .chain(recent.iter().map(String::as_str));
    let keep = recent_prompt_count(prompts.clone());
    let skip = recent.len() + usize::from(previous.is_some()) - keep;
    let mut current = String::new();
    for prompt in prompts.skip(skip) {
        if !current.is_empty() {
            current.push_str("\n\nNew message from the same user:\n");
        }
        current.push_str(prompt);
    }
    current
}

pub(super) fn turn_prompt(text: &str, reply: Option<&Anchor>, image: Option<&str>) -> String {
    let mut prompt = reply_prompt(text, reply);
    if let Some(uri) = image {
        prompt.push_str(&format!("\n\n[Native media for {uri}]"));
    }
    prompt
}

pub(super) fn reply_prompt(text: &str, reply: Option<&Anchor>) -> String {
    match reply {
        Some(anchor) => {
            let quoted: Value = anchor.prompt_context();
            // Preserve explicit reply context in the user role even when its
            // anchor predates the bounded transcript.
            format!(
                "Reply reference (quoted Chat message): {quoted}\n\n{}",
                text
            )
        }
        None => text.into(),
    }
}

fn normalized_effort(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some("none"),
        "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_uses_the_recent_character_window_without_truncating_the_newest_input() {
        let earlier = "é".repeat(6_900);
        let latest = "ø".repeat(10_000);
        let visible = continuation_prompt(Some("Older input"), &[earlier.clone(), latest.clone()]);
        assert!(visible.starts_with(&earlier) && visible.ends_with(&latest));
        assert!(!visible.contains("Older input"));

        let oversized = "界".repeat(18_001);
        let visible = continuation_prompt(Some(&latest), std::slice::from_ref(&oversized));
        assert_eq!(visible, oversized);
    }
}
