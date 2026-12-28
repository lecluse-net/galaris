//! Freeze and claim a new native direct text conversation in the caller's transaction.

use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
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
    harness::contracts::{InferenceError, InferenceRequest, ModelParameters, ModelSetting, Output},
    llm::{embedded_limit, profile_selection, store::InferenceStore},
    messenger::native_input::{self, Anchor, Target},
};

const INITIAL_LEASE_SECONDS: i32 = 45;
pub(super) const READ_ONLY_CONTEXT: &str = "\nTool access: read-only directory.";

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug)]
pub(crate) enum TextRejection {
    ModeChanged(bool),
    Unsupported,
    Busy,
    ModelUnavailable(ModelIssue),
    Storage(sqlx::Error),
    Inference(InferenceError),
}

impl From<sqlx::Error> for TextRejection {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

pub(super) use profile_selection::TextModel as Model;

pub(crate) struct Plan(Admission);

enum Admission {
    New(NewRound),
    Append(DeferredRequest),
}

struct NewRound {
    model: Model,
    system_prompt: String,
    request_limit: u32,
    tool_call_limit: u32,
    paused: Option<PausedSource>,
}

/// Interrupt only this sender's native reply in the same medium and session.
/// Admission and the pause commit together, including when the worker is still streaming.
pub(crate) async fn pause_for_input(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    voice_session: Option<Uuid>,
) -> Result<(), TextRejection> {
    let previous = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT r.id,r.attempt_count FROM conversation_rounds r
         JOIN conversation_round_attempts a ON a.round_id=r.id AND a.attempt_number=r.attempt_count
         WHERE r.room_id=$1 AND r.requester_user_id=$2 AND r.status IN ('CLAIMED','RUNNING')
           AND a.worker_id=$4 AND r.voice_session_id IS NULL AND r.control_action IS NULL AND EXISTS (
             SELECT FROM conversation_round_messages l JOIN messenger_messages m ON m.id=l.message_id
             WHERE l.round_id=r.id AND l.role='input'
               AND m.metadata->>'voice_session_id' IS NOT DISTINCT FROM $3)
         FOR UPDATE OF r",
    )
    .bind(target.room_id)
    .bind(target.requester)
    .bind(voice_session.map(|id| id.to_string()))
    .bind(NATIVE_TEXT_WORKER)
    .fetch_optional(&mut **db)
    .await?;
    if let Some((id, attempt)) = previous {
        round_control::request(db, store, target.room_id, id, target.requester, None, attempt,
            round_control::Action::Pause).await.map_err(TextRejection::Inference)?;
    }
    Ok(())
}

/// Follow the exact accepted input, never the room's most recent message.
/// None means the worker is still running. A terminal turn may have no speech.
pub(crate) async fn spoken_output(
    pool: &sqlx::PgPool, room: Uuid, input: Uuid, user: i32,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query_as::<_, (bool, Option<String>)>(
        "SELECT r.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL'),
           (SELECT string_agg(m.text, E'\\n' ORDER BY o.response_sequence,o.sequence)
              FROM conversation_round_messages o JOIN messenger_messages m ON m.id=o.message_id
             WHERE o.round_id=r.id AND o.role='output' AND m.messenger_room_id=$1
               AND m.direction='outbound' AND m.deleted_at IS NULL
               AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb)
         FROM conversation_round_messages i JOIN conversation_rounds r ON r.id=i.round_id
         WHERE i.message_id=$2 AND i.role='input' AND r.room_id=$1 AND r.requester_user_id=$3
         ORDER BY r.created_at DESC LIMIT 1"
    ).bind(room).bind(input).bind(user).fetch_optional(pool).await?;
    let row = match row {
        Some(row) => Some(row),
        None => sqlx::query_as::<_, (bool, Option<String>)>(
            "SELECT d.state IN ('queued','running','steering','waiting_approval'),m.text
             FROM deep_submissions d JOIN deep_sessions s ON s.id=d.session_id
             LEFT JOIN messenger_messages m ON m.id=d.response_message_id AND m.deleted_at IS NULL
                AND m.messenger_room_id=$1 AND m.direction='outbound'
             WHERE d.message_id=$2 AND s.room_id=$1 AND s.requester_user_id=$3"
        ).bind(room).bind(input).bind(user).fetch_optional(pool).await?,
    };
    Ok(match row {
        Some((true, _)) => None,
        Some((false, text)) => Some(text.unwrap_or_default()),
        None => Some(String::new()),
    })
}

/// The Messenger room lock is held from the mode decision until the inference
/// has been reserved. Existing rounds retain their own scheduler and lease.
pub(crate) async fn prepare(
    db: &mut Tx<'_>,
    store: &InferenceStore,
    target: &Target,
    language: &str,
) -> Result<Plan, TextRejection> {
    let active = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,status FROM public.conversation_rounds r WHERE room_id=$1
           AND NOT EXISTS(SELECT FROM public.conversation_round_attempts a WHERE a.round_id=r.id
                AND a.attempt_number=r.attempt_count AND a.worker_id=$2)
           AND status IN ('FROZEN','CLAIMED','RUNNING','PAUSED','WAITING_APPROVAL')
         ORDER BY (status IN ('CLAIMED','RUNNING')) DESC,created_at,id LIMIT 3 FOR UPDATE",
    )
    .bind(target.room_id)
    .bind(super::work_command::PREPARATION_WORKER)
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
    let policy = crate::app::agent::prompts::render(db, target.agent_id, "chat", &["ai.conversation-action-policy"]).await?;
    system_prompt.push_str(&format!(
        "\n\n{policy}\n\nPrivate Chat turn received at {}.",
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    ));
    let (request_limit, tool_call_limit) = embedded_limit::limits(db, true).await?;
    Ok(Plan(Admission::New(NewRound {
        model,
        system_prompt,
        request_limit,
        tool_call_limit: tool_call_limit.ok_or(TextRejection::Unsupported)?,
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

#[derive(Debug, Clone, Copy)]
pub(super) enum TextTier {
    Conversation,
    StandardExecution,
}

#[derive(Debug)]
pub(crate) enum ModelIssue {
    Setting(ModelSetting),
    ImageInput,
    Deep,
    Work,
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
    let profile = crate::app::agent::lock_conversation_profile(db, agent_id)
        .await?
        .ok_or(TextRejection::Unsupported)?;
    let profile_id = match profile.profile_id {
        Some(id) => Some(id),
        None => profile_selection::lock_current_profile_id(db).await?,
    }
    .ok_or(TextRejection::ModelUnavailable(ModelIssue::Setting(ModelSetting::Profile)))?;
    let standard = matches!(tier, TextTier::StandardExecution);
    let mut model = profile_selection::lock_text_model(db, profile_id, standard)
        .await?
        .ok_or_else(|| {
            let setting = if standard { ModelSetting::Standard } else { ModelSetting::Low };
            TextRejection::ModelUnavailable(ModelIssue::Setting(setting))
        })?;
    model.reasoning_effort = model
        .reasoning_effort
        .and_then(|effort| normalized_effort(&effort).map(str::to_owned));
    let name = format!("{} {}", profile.first_name, profile.last_name);
    let room = if group { "group chat visible to all participants" } else { "direct Chat" };
    let instructions = crate::app::agent::prompts::render(db, agent_id, "chat", &[
        "ai.galaris-operating-prompt", "ai.conversation-executor-system-prompt",
    ]).await?;
    let system_prompt = format!(
        "{instructions}\n\nAgent: {}\nRoom: {room}\nLanguage: {language}\nPosition: {}\nPersonality: {}\nJob description: {}",
        name.trim(),
        profile.job_title.as_deref().unwrap_or_default(),
        profile.personality.as_deref().unwrap_or_default(),
        profile.job_description.as_deref().unwrap_or_default(),
    );
    Ok((model, system_prompt))
}

/// Choose the representation before journaling the message. There is one
/// native image slot per inference. Keep every other file in the prompt as
/// a reference, exactly as with a multi-file post.
pub(crate) async fn can_embed_image(
    db: &mut Tx<'_>,
    target: &Target,
    deep: bool,
) -> Result<bool, TextRejection> {
    if !deep {
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.conversation_rounds r
             JOIN public.conversation_round_messages l ON l.round_id=r.id AND l.role='input'
             JOIN public.messenger_messages m ON m.id=l.message_id
             WHERE r.room_id=$1 AND r.requester_user_id=$2 AND m.metadata ? 'rust_native_image'
             AND r.status IN ('FROZEN','PAUSED','CLAIMED','RUNNING'))",
        )
        .bind(target.room_id)
        .bind(target.requester)
        .fetch_one(&mut **db)
        .await?;
        if occupied {
            return Ok(false);
        }
    }
    let profile = crate::app::agent::lock_conversation_profile(db, target.agent_id)
        .await?
        .ok_or(TextRejection::Unsupported)?;
    let id = match profile.profile_id {
        Some(id) => Some(id),
        None => profile_selection::lock_current_profile_id(db).await?,
    }
    .ok_or(TextRejection::ModelUnavailable(ModelIssue::Setting(ModelSetting::Profile)))?;
    Ok(profile_selection::lock_text_model(db, id, deep)
        .await?
        .is_some_and(|model| model.input_image))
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
                &turn_prompt(turn.text, turn.reply, turn.image_uri),
            )
            .await
            .map_err(TextRejection::Inference);
        }
    };
    if turn.image_uri.is_some() && !plan.model.input_image {
        return Err(TextRejection::ModelUnavailable(ModelIssue::ImageInput));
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
    admission["tool_call_limit"] = json!(plan.tool_call_limit);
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

pub(super) fn continuation_prompt(previous: Option<&str>, recent: &[String]) -> String {
    let prompts = previous
        .into_iter()
        .chain(recent.iter().map(String::as_str));
    let mut current = String::new();
    for prompt in prompts {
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

pub(crate) fn reply_prompt(text: &str, reply: Option<&Anchor>) -> String {
    match reply {
        Some(anchor) => {
            let quoted: Value = anchor.prompt_context();
            // Preserve explicit reply context in the user role even when its
            // anchor is outside the visible transcript.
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
    fn continuation_keeps_all_inputs_across_long_messages() {
        let earlier = "é".repeat(6_900);
        let latest = "ø".repeat(10_000);
        let visible = continuation_prompt(Some("Older input"), &[earlier.clone(), latest.clone()]);
        assert!(visible.starts_with("Older input") && visible.ends_with(&latest));
        assert!(visible.contains(&earlier));

        let oversized = "界".repeat(18_001);
        let visible = continuation_prompt(Some(&latest), std::slice::from_ref(&oversized));
        assert!(visible.starts_with(&latest) && visible.ends_with(&oversized));
    }
}
