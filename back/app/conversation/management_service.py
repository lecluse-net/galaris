"""Administrative lifecycle operations for persisted text conversation rounds."""

from __future__ import annotations

from datetime import datetime, timezone
from uuid import UUID
from typing import Literal

from loguru import logger
from sqlalchemy import select, text, update

from app.llm import LLMCall
from core.database import get_db

from .models import (
    ConversationDeliveryResolution, ConversationRound, ConversationNotificationResolution,
    ConversationWorkLink, ConversationProcessLink,
)


class DeliveryResolutionConflict(ValueError):
    """Only an unresolved, unleased delivery may be resolved by an operator."""


# Match the Rust queue receipt in app/work/native_control.rs. ERROR/IDLE also
# covers a prior ordinary Python cancellation, which never claimed notification.
_NATIVE_QUEUED_WORK_LINK = text("""
    SELECT l.* FROM public.work t
    JOIN public.conversation_work_links l ON l.work_id=t.id
    JOIN public.conversation_rounds r ON r.id=l.round_id
    JOIN public.conversation_round_attempts prepared ON prepared.round_id=r.id
         AND prepared.attempt_number=r.attempt_count
         AND prepared.worker_id='rust-native-chat-work-objective'
         AND prepared.status='SUCCESS' AND prepared.finished_at IS NOT NULL
    JOIN public.llm_inferences i ON i.id=prepared.id AND i.status='completed'
         AND i.requester_user_id=r.requester_user_id
    JOIN public.llm_inference_attempts settled ON settled.inference_id=i.id
         AND settled.number=i.generation AND settled.status='completed'
         AND settled.completed_at IS NOT NULL AND settled.result->'success'='true'::jsonb
    JOIN public.messenger_rooms room ON room.id=r.room_id
    JOIN public.connections c ON c.id=room.connection_id AND c.agent_id=t.agent_id
    JOIN public.services service ON service.id=c.service_id AND service.code='chat'
    JOIN public.conversation_round_messages source ON source.round_id=r.id
         AND source.role='input' AND source.sequence=1 AND source.consumed_at IS NOT NULL
         AND source.message_id=t.messenger_message_id
    JOIN public.messenger_messages input ON input.id=source.message_id
         AND input.messenger_room_id=room.id AND input.connection_id=c.id AND input.service_id=service.id
         AND input.platform='internal' AND input.direction='inbound' AND input.status='admitted'
         AND input.requester_user_id=t.requester_user_id AND input.created_by=t.requester_user_id
    JOIN public.conversation_round_messages output ON output.round_id=r.id AND output.role='output'
         AND output.sequence=1 AND output.response_sequence=1
    JOIN public.messenger_messages ack ON ack.id=output.message_id
         AND ack.messenger_room_id=room.id AND ack.connection_id=c.id AND ack.service_id=service.id
         AND ack.platform='internal' AND ack.direction='outbound' AND ack.status='accepted'
         AND ack.messenger_user_id=input.sender_messenger_user_id
         AND ack.remote_message_id='standalone-round:' || r.id::text
         AND ack.metadata->'conversation_round_id'=to_jsonb(r.id)
         AND ack.text=r.execution_result->>'result'
    WHERE t.id=:work_id AND l.action_key=t.data->>'conversation_action_key'
      AND l.action_key ~ '^direct-submit:[0-9a-f]{32}$'
      AND l.notification_message_id IS NULL AND l.notification_lease_token IS NULL
      AND l.notification_lease_expires_at IS NULL AND l.notification_work_attempt_count=0
      AND ((t.status='CREATE' AND l.notification_state='IDLE')
           OR (t.status='ERROR' AND l.notification_state IN ('IDLE', 'SKIPPED')
               AND t.last_error IS NOT NULL))
      AND t.lease_owner='rust-task-text' AND t.attempt_count=0
      AND t.lease_token IS NULL AND t.lease_expires_at IS NULL AND NOT t.cancel_requested
      AND t.plan IS NULL AND t.execution_result IS NULL AND t.dispatch_result IS NULL
      AND t.parent_id IS NULL AND t.source_work_id IS NULL AND t.goal_id IS NULL
      AND t.requester_agent_id IS NULL AND t.requester_user_id=r.requester_user_id
      AND NOT EXISTS (SELECT FROM public.work_attempts p WHERE p.work_id=t.id)
      AND t.messenger_connection_id=c.id AND t.message_platform='internal' AND t.message_group_id=room.id::text
      AND t.data->>'origin'='conversation' AND t.data->'conversation_round_id'=to_jsonb(r.id)
      AND t.data->'message_id'=to_jsonb(input.id)
      AND room.kind='direct' AND room.conversation_type='text' AND r.voice_session_id IS NULL
      AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED' AND r.effect_started
      AND r.finished_at IS NOT NULL AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
      AND r.execution_result#>'{metadata,deterministic_control}'='true'::jsonb
      AND i.request->>'purpose'='conversation.work_objective'
      AND i.request->'run_id'=to_jsonb(r.id) AND i.request->'agent_id'=to_jsonb(t.agent_id)
      AND i.authority->>'source_kind'='conversation'
      AND i.authority->>'source_id'='round:' || r.id::text || ':attempt:' || prepared.id::text
      AND i.authority->'conversation_input_id'=to_jsonb(input.id)
      AND i.authority#>>'{origin_claim,kind}'='work_objective'
      AND i.authority#>'{origin_claim,input_id}'=to_jsonb(input.id)
      AND i.authority#>'{origin_claim,round,round_id}'=to_jsonb(r.id)
      AND i.authority#>'{origin_claim,round,attempt_id}'=to_jsonb(prepared.id)
      AND i.authority#>'{origin_claim,round,lease_token}'=to_jsonb(prepared.lease_token)
      AND i.authority#>'{origin_claim,round,agent_id}'=to_jsonb(t.agent_id)
      AND jsonb_typeof(i.authority#>'{origin_claim,role_id}') IN ('number','null')
    FOR NO KEY UPDATE OF l
""")


async def skip_native_queued_work_notification(work_id: UUID) -> bool:
    """Confirm native ownership and settle the unclaimed link in Work's transaction."""
    link = await get_db().scalar(
        select(ConversationWorkLink).from_statement(_NATIVE_QUEUED_WORK_LINK)
        .execution_options(populate_existing=True),
        {"work_id": work_id},
    )
    if link is None:
        return False
    link.notification_state = "SKIPPED"
    return True


async def resolve_unknown_delivery(
    round_id: UUID, *, actor_user_id: int,
    decision: Literal["DELIVERED", "SKIPPED"], evidence: str,
) -> None:
    evidence = evidence.strip()
    if len(evidence) < 10 or len(evidence) > 2000:
        raise DeliveryResolutionConflict("A bounded explanation of the verification is required")
    db = get_db()
    round_ = await db.scalar(select(ConversationRound).where(ConversationRound.id == round_id).with_for_update())
    if round_ is None:
        raise DeliveryResolutionConflict("Conversation round no longer exists")
    previous = await db.scalar(select(ConversationDeliveryResolution).where(ConversationDeliveryResolution.round_id == round_id))
    if previous is not None and previous.decision == decision and previous.evidence == evidence and previous.actor_user_id == actor_user_id:
        return
    if round_.delivery_state != "UNKNOWN" or round_.lease_token is not None or previous is not None:
        raise DeliveryResolutionConflict("Delivery is no longer unresolved or is still leased")
    db.add(ConversationDeliveryResolution(round_id=round_id, actor_user_id=actor_user_id, decision=decision, evidence=evidence))
    round_.delivery_state = decision
    await db.commit()


async def resolve_unknown_notification(
    round_id: UUID, *, kind: Literal["work", "process"], link_id: UUID,
    attempt_number: int, actor_user_id: int,
    decision: Literal["DELIVERED", "SKIPPED"], evidence: str,
) -> None:
    """Resolve only the observed attempt; never resend or touch the work/run result."""
    evidence = evidence.strip()
    if not 10 <= len(evidence) <= 2000:
        raise DeliveryResolutionConflict("A bounded explanation of the verification is required")
    db = get_db()
    if kind == "work":
        link = await db.scalar(select(ConversationWorkLink).where(
            ConversationWorkLink.id == link_id, ConversationWorkLink.round_id == round_id,
        ).with_for_update())
        target_filter = ConversationNotificationResolution.work_link_id == link_id
    else:
        link = await db.scalar(select(ConversationProcessLink).where(
            ConversationProcessLink.id == link_id, ConversationProcessLink.round_id == round_id,
        ).with_for_update())
        target_filter = ConversationNotificationResolution.process_link_id == link_id
    if link is None or link.notification_attempt_count != attempt_number:
        raise DeliveryResolutionConflict("Notification no longer exists or its attempt has changed")
    previous = await db.scalar(select(ConversationNotificationResolution).where(
        target_filter, ConversationNotificationResolution.attempt_number == attempt_number,
    ))
    if previous is not None and previous.decision == decision and previous.evidence == evidence and previous.actor_user_id == actor_user_id:
        return
    if link.notification_state != "UNKNOWN" or link.notification_lease_token is not None or previous is not None:
        raise DeliveryResolutionConflict("Notification is no longer unresolved or is still leased")
    db.add(ConversationNotificationResolution(
        work_link_id=link_id if kind == "work" else None,
        process_link_id=link_id if kind == "process" else None,
        attempt_number=attempt_number, actor_user_id=actor_user_id,
        decision=decision, evidence=evidence,
    ))
    link.notification_state = decision
    await db.commit()


async def update_round_topic(round_id: UUID, topic_id: UUID | None) -> bool:
    """Assign or clear the thematic topic of one persisted text round."""

    db = get_db()
    round_ = await db.scalar(
        select(ConversationRound)
        .where(
            ConversationRound.id == round_id,
            ConversationRound.voice_session_id.is_(None),
        )
        .with_for_update()
    )
    if round_ is None:
        return False
    round_.topic_id = topic_id
    await db.commit()
    return True


async def delete_round(round_id: UUID) -> bool:
    """Permanently remove one round in any state without deleting canonical messages.

    Canonical work_items and process runs launched by the round remain intact. Their lineage
    links and the round attempts are removed by PostgreSQL cascades; LLM calls are retained
    as audit records, closed when still running, and detached from the deleted round.
    """

    db = get_db()
    round_ = await db.scalar(
        select(ConversationRound)
        .where(ConversationRound.id == round_id)
        .with_for_update()
    )
    if round_ is None:
        return False

    # Holding the row lock prevents a scheduler claim from racing between cancellation and
    # deletion. A worker owned by another backend loses its durable lease as soon as this
    # transaction commits; the heartbeat then cancels its action on that process as well.
    from . import scheduler

    try:
        await scheduler.cancel_round(round_id)
    except Exception:
        # Administrative deletion must remain available even if a local runtime does not
        # cooperate. The durable row removal is the cross-process cancellation barrier.
        logger.exception(
            "Conversation round {} could not be cancelled locally before deletion",
            round_id,
        )

    now = datetime.now(timezone.utc)
    running_calls = list(
        (
            await db.scalars(
                select(LLMCall)
                .where(
                    LLMCall.conversation_round_id == round_id,
                    LLMCall.status == "running",
                )
                .with_for_update()
            )
        ).all()
    )
    for call in running_calls:
        call.status = "cancelled"
        call.completed_at = now
        call.duration = max(0.0, (now - call.started_at).total_seconds())
        call.error = call.error or (
            "LLM trace stopped because its conversation round was deleted."
        )

    await db.execute(
        update(LLMCall)
        .where(LLMCall.conversation_round_id == round_id)
        .values(conversation_round_id=None)
    )
    await db.delete(round_)
    await db.commit()
    return True


__all__ = ["delete_round", "update_round_topic"]
