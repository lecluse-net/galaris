//! Conversation decisions consume admitted Messenger identities. A decision
//! cannot turn a peer message into an authenticated human Chat request.
use crate::app::{
    dispatch::{self, ConversationConstraints, DispatchReason, DispatchSelection, Effort, Route},
    harness::contracts::InferenceError,
    llm::profile_selection,
    messenger::inbound_work,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) async fn decide(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    recipient: i32,
    message: Uuid,
    requester: Option<i32>,
    language: &str,
) -> Result<DispatchSelection, InferenceError> {
    let source = inbound_work::dispatch_anchor(db, room, recipient, message)
        .await
        .map_err(|_| InferenceError::Storage)?
        .filter(|s| s.requester == requester)
        .ok_or(InferenceError::Forbidden)?;
    let history = if source.peer.is_some() {
        source
            .recent_senders(db, dispatch::AI_BURST_MAX as i64)
            .await
            .map_err(|_| InferenceError::Storage)?
    } else {
        Vec::new()
    };
    let select = |ai_gate_enabled, dispatcher_model_available| {
        dispatch::conversation_dispatch(ConversationConstraints {
            sender_is_ai: source.peer.is_some(),
            history: &history,
            ai_gate_enabled,
            dispatcher_model_available,
            objective: &source.objective,
            language,
        })
    };
    let initial = select(true, true);
    if !matches!(initial, DispatchSelection::Infer(_)) {
        return Ok(initial);
    }
    let toggle = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='messenger.ai-contribution-gate' FOR SHARE",
    )
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .flatten();
    if toggle.as_deref().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no" | ""
        )
    }) {
        return Ok(select(false, false));
    }
    let profile = match source.profile {
        Some(id) => Some(id),
        None => profile_selection::current_profile_id(db)
            .await
            .map_err(|_| InferenceError::Storage)?,
    };
    let available = sqlx::query_scalar::<_, bool>(
        "SELECT text_low_llm_id IS NOT NULL FROM public.llm_profiles WHERE id=$1 FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(&mut **db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .unwrap_or(false);
    Ok(select(true, available))
}

fn human_decision(
    objective: &str,
    language: &str,
) -> Result<(dispatch::DispatchDecision, Option<Route>), InferenceError> {
    let DispatchSelection::Deterministic {
        decision,
        reason: DispatchReason::HumanSender,
        work_route_directive,
    } = dispatch::conversation_dispatch(ConversationConstraints {
        sender_is_ai: false,
        history: &[],
        ai_gate_enabled: true,
        dispatcher_model_available: false,
        objective,
        language,
    })
    else {
        return Err(InferenceError::Forbidden);
    };
    if decision.choice.route != Route::Exec || decision.choice.effort != Effort::Standard {
        return Err(InferenceError::Forbidden);
    }
    Ok((decision, work_route_directive))
}

/// This projection is only valid for a verified human input. A Work
/// directive in the message governs the future Work, never the Chat reply.
pub(super) fn human_dispatch(objective: &str) -> Result<Value, InferenceError> {
    let (decision, _) = human_decision(objective, "")?;
    Ok(json!({"route":"exec", "effort":decision.choice.effort, "source":"policy"}))
}

pub(super) fn human_trace(objective: &str, language: &str) -> Result<Value, InferenceError> {
    let (decision, work_route_directive) = human_decision(objective, language)?;
    let mut trace = json!(decision);
    trace["reasoning"] =
        json!("Human conversation. Direct execution without dispatcher inference.");
    Ok(json!({
        "prompt":"","system_prompt":"","messages":[],"tools_used":[],
        "driver_code":"internal","success":true,"decision":trace,"allowed_routes":["EXEC"],
        "policy_notes":["Conversation profile allows direct standard execution only",
                        "Human sender requires no dispatcher inference"],
        "pipeline_policy":{"use_planner":false},"conversation_route_directive":work_route_directive,
        "decision_inference":null,"cost":0.0
    }))
}
