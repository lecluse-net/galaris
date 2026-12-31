use sqlx::PgConnection;
use uuid::Uuid;

use crate::app::inference::document_summary::PRIVATE_REQUEST_FIELD;

use super::{
    super::{finish_attempt, lock_operation},
    InferenceState, StoreError, close_physical_call, partial_result,
};

const LOGICAL_LOCKS: &str = concat!(
    include_str!("../../voice_turn_calls.sql"),
    "SELECT i.id FROM llm_inferences i WHERE EXISTS (
        SELECT FROM llm_inference_attempts attempt
        JOIN llm_calls c ON c.inference_attempt_id=attempt.id AND c.status='running'
        JOIN visible v ON v.id=c.id
        WHERE attempt.inference_id=i.id
     ) ORDER BY i.id FOR UPDATE OF i",
);
const OUTSIDE_SCOPE: &str = concat!(
    include_str!("../../voice_turn_calls.sql"),
    "SELECT EXISTS(SELECT FROM llm_calls c
      WHERE c.inference_attempt_id=$5 AND c.status='running'
        AND NOT EXISTS(SELECT FROM visible v WHERE v.id=c.id))",
);
const PHYSICAL_LOCKS: &str = concat!(
    include_str!("../../voice_turn_calls.sql"),
    "SELECT c.id, c.prompt, c.system_prompt, a.inference_id
     FROM visible v JOIN llm_calls c ON c.id=v.id
     LEFT JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
     WHERE c.status='running' ORDER BY c.id FOR UPDATE OF c",
);
const STOPPED: &str = "The audio conversation was stopped.";

/// Close the exact calls of a locked Voice session and its locked audio rounds.
/// Preserve physical call accounting, release provider permits and append one
/// terminal event through the same settlement path as other lost owners.
pub(crate) async fn cancel_voice_calls_in(
    db: &mut PgConnection,
    agent: i32,
    session: Uuid,
    rounds: &[Uuid],
) -> Result<(), StoreError> {
    if rounds.is_empty() {
        return Ok(());
    }

    // Provider settlement takes logical operation locks before physical call
    // locks. Never invert that order when cancelling a journalled call.
    let parents: Vec<Uuid> = sqlx::query_scalar(LOGICAL_LOCKS)
        .bind(rounds)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(session)
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
    for parent in &parents {
        let (operation, attempt) = lock_operation(db, *parent).await?;
        if operation.status.is_terminal() || attempt.status.is_terminal() {
            continue;
        }
        let authority = operation.authority()?;
        let source = authority
            .source_id
            .as_deref()
            .and_then(|value| Uuid::parse_str(value).ok());
        let exact = match authority.source_kind.as_deref() {
            Some("voice_session") => source == Some(session),
            Some("conversation_round") => source.is_some_and(|id| rounds.contains(&id)),
            _ => false,
        };
        if exact {
            let other: bool = sqlx::query_scalar(OUTSIDE_SCOPE)
                .bind(rounds)
                .bind(PRIVATE_REQUEST_FIELD)
                .bind(session)
                .bind(agent)
                .bind(attempt.id)
                .fetch_one(&mut *db)
                .await?;
            if other {
                return Err(StoreError::Conflict(
                    "The audio inference has conflicting call lineage",
                ));
            }
            let result = partial_result(&operation.request, STOPPED);
            finish_attempt(db, &operation, &attempt, result, InferenceState::Stopped).await?;
        }
    }
    // Remaining legacy/imported calls may have no Voice-owned logical operation.
    // Their exact physical journal is still fenced, but not an unrelated parent.
    let calls: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(PHYSICAL_LOCKS)
        .bind(rounds)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(session)
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
    for (id, prompt, system, inference) in calls {
        if inference.is_some_and(|id| parents.binary_search(&id).is_err()) {
            return Err(StoreError::Conflict(
                "An audio inference changed during cancellation",
            ));
        }
        close_physical_call(db, inference, id, &prompt, &system, STOPPED, false).await?;
    }
    Ok(())
}
