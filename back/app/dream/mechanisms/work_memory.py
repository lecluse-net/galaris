"""Extract durable memories from one classified terminal Work."""

from __future__ import annotations

from app.llm import model_usages

from typing import Any
from functools import partial
from uuid import UUID

from sqlalchemy import String, cast, exists, func, or_, select
from sqlalchemy.sql.elements import ColumnElement

from app.llm import llm_service
from app.memory import search_memory_detailed, validate_atomic_fact_references, owned_contact_scope
from app.work import ConversationFollowup, Work, WorkStatus, get_conversation_followup
from app.work.facade import memory_capture_blocked_work_items
from app.topic import Topic, service as topic_service
from core.database import get_db, get_db_session
from core.params import runtime_settings

from ..contracts import (
    DreamClaim,
    DreamPrepared,
    MemoryExtractionDecision,
    MemoryExtractionInput,
    MemoryExtractionMessage,
    MemoryExtractionPrepared,
)
from ..language import language_metadata, output_language_instruction, work_language
from ..models import DreamReceipt
from ..service import (
    claim_retry,
    claim_unverified_memory_application,
    create_running_receipt,
    replace_prepared_payload,
    unverified_memory_application,
)
from .memory_extraction import (
    MAX_RANKED_MEMORIES,
    MEMORY_EXTRACTION_SYSTEM_PROMPT,
    apply_memory_extraction,
    existing_memories_from_hits,
    memory_extraction_prepared_from_payload,
    memory_extraction_system_prompt,
    memory_extraction_unavailable,
    run_memory_extraction,
    safe_memory_text,
)


_MAX_SOURCE_CHARS = 20_000
_MAX_FOLLOWUP_CHARS = 4_000
_MAX_CONTACT_CHARS = 1_000


async def _memory_contact_scope(work: Work) -> UUID | None:
    contact_id = work.contact_memory_item_id
    if contact_id is None or work.agent_id is None:
        return None
    if work.ai or work.requester_agent_id is not None:
        # Delegation retains source lineage, including another agent's contact.
        # It does not transfer that private contact into the executor's memory.
        return await owned_contact_scope(contact_id, agent_id=work.agent_id)
    return contact_id


def _eligible_work_predicates() -> tuple[ColumnElement[bool], ...]:
    """Require a Topic whose classification receipt is no longer active."""

    topic_classification_active = exists(
        select(DreamReceipt.id).where(
            DreamReceipt.mechanism_key == "topic.classify_work",
            DreamReceipt.subject_kind == "work",
            DreamReceipt.subject_id == cast(Work.id, String),
            DreamReceipt.status.in_(("running", "retry")),
        )
    )
    return (
        Work.status == WorkStatus.SUCCESS,
        Work.data["objective_blocker"].as_string().is_(None),
        Work.agent_id.is_not(None),
        Work.topic_id.is_not(None),
        or_(
            Work.messenger_connection_id.is_(None),
            Work.ai.is_(True),
            Work.requester_agent_id.is_not(None),
            Work.contact_memory_item_id.is_not(None),
        ),
        Work.id.not_in(memory_capture_blocked_work_items()),
        or_(Work.message_platform.is_(None), ~Work.message_platform.startswith("voice:")),
        ~topic_classification_active,
    )


def _work_contact(work: Work) -> str:
    data = work.data if isinstance(work.data, dict) else {}
    if work.ai or work.requester_agent_id is not None or bool(data.get("sender_is_ai")):
        return ""
    user_id = str(
        data.get("sender.user_id") or data.get("sender.id") or data.get("user_id") or ""
    ).strip()
    platform = str(work.message_platform or "").strip()
    if not user_id or not platform:
        return ""
    display_name = str(
        data.get("sender.display_name") or data.get("sender.nickname") or ""
    ).strip()
    values = [
        f"messaging_id: {safe_memory_text(platform)}",
        f"user_id: {safe_memory_text(user_id)}",
    ]
    if display_name:
        values.append(f"display_name: {safe_memory_text(display_name)}")
    return "\n".join(values)[:_MAX_CONTACT_CHARS]


def _work_human_name(work: Work) -> str:
    data = work.data if isinstance(work.data, dict) else {}
    return str(
        data.get("sender.display_name")
        or data.get("sender.nickname")
        or data.get("sender_display_name")
        or data.get("sender.user_id")
        or data.get("sender.id")
        or data.get("sender_external_id")
        or "Participant"
    ).strip()


def _work_prompt(  # pyright: ignore[reportUnusedFunction]
    work: Work, followup: ConversationFollowup | None = None
) -> str:
    """Keep the historical helper as a readable source preview and test contract."""

    result = work.get_execution_result()
    contact = _work_contact(work)
    sections = [
        f"Work status: {work.status.value}",
        *([f"Current human contact (exact identity):\n{contact}"] if contact else []),
        f"Label:\n{safe_memory_text(work.label)}",
        f"Objective:\n{safe_memory_text(work.objective)}",
        f"Outcome:\n{safe_memory_text(result.result if result is not None else '')}",
        f"Feedback:\n{safe_memory_text(work.feedback)}",
        f"Recorded error:\n{safe_memory_text(work.last_error)}",
    ]
    prompt = "\n\n".join(section for section in sections if not section.endswith(":\n"))
    if followup is None or not followup.objective:
        return prompt[:_MAX_SOURCE_CHARS]
    followup_section = (
        "\n\nFollowing work objective in the same conversation "
        "(context about the current work item only):\n"
        f"{safe_memory_text(followup.objective)[:_MAX_FOLLOWUP_CHARS]}"
    )
    return f"{prompt[: max(0, _MAX_SOURCE_CHARS - len(followup_section))]}{followup_section}"


def _novelty_query(work: Work, followup: ConversationFollowup | None = None) -> str:
    result = work.get_execution_result()
    values = (result.result if result is not None else "", work.objective, work.label)
    query = " ".join(safe_memory_text(value) for value in values if value)
    if followup is not None and followup.objective:
        query = f"{query} {safe_memory_text(followup.objective)}"
    contact = _work_contact(work)
    return f"{contact} {query}".strip()[:4_000]


def build_work_extraction_input(
    work: Work,
    *,
    followup: ConversationFollowup | None,
    topic: Topic,
) -> MemoryExtractionInput:
    result = work.get_execution_result()
    data = work.data or {}
    generated = bool(work.ai or work.requester_agent_id is not None or work.parent_id is not None
                     or work.goal_id is not None or data.get("sender_is_ai"))
    original = str(data.get("_original_demand") or work.objective or work.label)
    source = safe_memory_text((work.objective or work.label) if generated else original)
    current = [
        MemoryExtractionMessage(
            speaker_name=(f"Agent {work.requester_agent_id}" if work.requester_agent_id is not None
                          else "Work preparation") if generated else _work_human_name(work),
            speaker_kind="AI" if generated else "human",
            occurred_at=work.created_at,
            text=source[:8_000],
        )
    ]
    outcome = safe_memory_text(result.result if result is not None else "")
    if outcome:
        current.append(
            MemoryExtractionMessage(
                speaker_name=(f"Agent {work.agent_id}" if work.agent_id else "Agent"),
                speaker_kind="AI",
                text=outcome[:8_000],
            )
        )
    return MemoryExtractionInput(
        source_kind="work",
        source_at=work.created_at,
        topic={
            "id": str(topic.id),
            "title": topic.title,
            "description": topic.description,
            "keywords": list(topic.keywords),
        },
        current=current,
        work_trace={
            "status": work.status.value,
            "label": safe_memory_text(work.label),
            "objective": safe_memory_text(work.objective),
            "outcome": outcome,
            "feedback": safe_memory_text(work.feedback),
            "recorded_error": safe_memory_text(work.last_error),
            "work_uri": f"galaris://work/{work.id}",
            "parent_work_uri": f"galaris://work/{work.parent_id}" if work.parent_id else None,
            "goal_uri": f"galaris://goal/{work.goal_id}" if work.goal_id else None,
            "instruction_is_generated": generated,
            # Only observable tool returns are evidence of effects. The final
            # narrative and the prepared objective remain attributed AI claims.
            "tool_evidence": [
                {"event_index": index, "name": message.tool_name,
                 "success": message.success, "result": safe_memory_text(message.content)[:1_200]}
                for index, message in enumerate(result.messages if result else [])
                if message.type == "tool" and message.tool_name and message.tool_name not in {
                    "thinking", "reply", "messenger_reply", "final_result", "load_capability", "approval", "budget_guard",
                }
            ][:20],
            "contact": _work_contact(work),
            "following_objective": (
                safe_memory_text(followup.objective)[:_MAX_FOLLOWUP_CHARS]
                if followup is not None
                else ""
            ),
        },
    )


class WorkMemoryMechanism:
    key = "memory.extract_work"

    async def is_available(self) -> bool:
        if not runtime_settings.MEMORY_CAPTURE_ENABLED:
            return False
        async with get_db_session():
            from app.llm import profile_service

            return await profile_service.has_any_profile_value(model_usages.DREAM)

    async def count_pending(self) -> int:
        async with get_db_session():
            already_scanned = exists(
                select(DreamReceipt.id).where(
                    DreamReceipt.mechanism_key == self.key,
                    DreamReceipt.subject_kind == "work",
                    DreamReceipt.subject_id == cast(Work.id, String),
                )
            )
            needs_application_proof = exists(
                select(DreamReceipt.id).where(
                    DreamReceipt.mechanism_key == self.key,
                    DreamReceipt.subject_kind == "work",
                    DreamReceipt.subject_id == cast(Work.id, String),
                    unverified_memory_application(),
                )
            )
            return int(
                await get_db().scalar(
                    select(func.count(Work.id)).where(
                        *_eligible_work_predicates(),
                        or_(~already_scanned, needs_application_proof),
                    )
                )
                or 0
            )

    async def claim_one(self) -> DreamClaim | None:
        retry = await claim_retry(
            self.key,
            eligibility=exists(
                select(Work.id).where(
                    cast(Work.id, String) == DreamReceipt.subject_id,
                    *_eligible_work_predicates(),
                )
            ),
        )
        if retry is not None:
            return retry
        unverified = await claim_unverified_memory_application(
            self.key,
            eligibility=exists(
                select(Work.id).where(
                    cast(Work.id, String) == DreamReceipt.subject_id,
                    *_eligible_work_predicates(),
                )
            ),
        )
        if unverified is not None:
            return unverified
        async with get_db_session():
            already_scanned = exists(
                select(DreamReceipt.id).where(
                    DreamReceipt.mechanism_key == self.key,
                    DreamReceipt.subject_kind == "work",
                    DreamReceipt.subject_id == cast(Work.id, String),
                )
            )
            work = await get_db().scalar(
                select(Work)
                .where(*_eligible_work_predicates(), ~already_scanned)
                .order_by(Work.created_at, Work.id)
                .with_for_update(skip_locked=True)
                .limit(1)
            )
            if work is None:
                return None
            claim = create_running_receipt(
                mechanism_key=self.key,
                subject_kind="work",
                subject_id=str(work.id),
            )
            await get_db().flush()
            return claim

    async def prepare(self, claim: DreamClaim) -> DreamPrepared:
        work_id = UUID(claim.subject_id)
        async with get_db_session():
            work = await get_db().get(Work, work_id)
            if work is None or work.agent_id is None or work.topic_id is None:
                return DreamPrepared(
                    payload=MemoryExtractionPrepared(
                        decision=MemoryExtractionDecision()
                    ).model_dump(mode="json")
                )
            topic = await get_db().get(Topic, work.topic_id)
            if topic is None:
                return DreamPrepared(
                    payload=MemoryExtractionPrepared(
                        decision=MemoryExtractionDecision()
                    ).model_dump(mode="json")
                )
            if topic.memory_item_id is None:
                await topic_service.project_memory(topic)
            followup = await get_conversation_followup(work)
            extraction_input = build_work_extraction_input(
                work, followup=followup, topic=topic
            )
            query = _novelty_query(work, followup)
            agent_id = work.agent_id
            language = work_language(work)
            contact_item_id = await _memory_contact_scope(work)
            topic_item_id = topic.memory_item_id

        async with get_db_session():
            recalled = await search_memory_detailed(
                query,
                agent_id=agent_id,
                limit=MAX_RANKED_MEMORIES,
                work_id=work_id,
                topic_item_id=(topic_item_id if contact_item_id is not None else None),
                contact_item_id=contact_item_id,
                record_llm_access=False,
                telemetry_kind="dream",
            )
            extraction_input = extraction_input.model_copy(
                update={
                    "existing_memories": existing_memories_from_hits(
                        recalled.hits,
                        owner_agent_id=agent_id,
                        source_text=query,
                    )
                }
            )
            llm = await llm_service.get_profile_llm_for_agent_id(
                model_usages.DREAM, agent_id
            )
            if llm is None:
                raise RuntimeError("No Dream model is configured for this agent profile.")
            language_instruction = output_language_instruction(
                language,
                fields="memory titles, contents, and keywords",
            )
            prepared, cost = await run_memory_extraction(
                llm=llm,
                input_data=extraction_input,
                system_prompt=await memory_extraction_system_prompt(),
                work_id=work_id,
                agent_id=agent_id,
                language_instruction=language_instruction,
                fact_validator=partial(validate_atomic_fact_references, agent_id=agent_id),
            )
            return DreamPrepared(payload=prepared.model_dump(mode="json"), cost=cost)

    async def apply(self, claim: DreamClaim, payload: dict[str, Any]) -> int:
        prepared = memory_extraction_prepared_from_payload(payload)
        work_id = UUID(claim.subject_id)
        async with get_db_session():
            work = await get_db().get(Work, work_id)
            if work is None or work.agent_id is None or work.topic_id is None:
                return memory_extraction_unavailable(
                    prepared,
                    reason="Work memory source is no longer available",
                )
            contact_item_id = await _memory_contact_scope(work)
            if (
                work.messenger_connection_id is not None
                and not work.ai
                and work.requester_agent_id is None
                and contact_item_id is None
            ):
                return memory_extraction_unavailable(
                    prepared,
                    reason="Work contact scope is no longer available",
                )
            if await get_db().scalar(select(Work.id).where(Work.id == work.id, *_eligible_work_predicates())) is None:
                return memory_extraction_unavailable(prepared, reason="Work memory capture is no longer eligible")
            topic = await get_db().get(Topic, work.topic_id)
            if topic is None:
                return memory_extraction_unavailable(
                    prepared,
                    reason="Work Topic is no longer available",
                )
            if topic.memory_item_id is None:
                await topic_service.project_memory(topic)
            result = work.get_execution_result()
            excerpt = "\n\n".join(
                value
                for value in (
                    safe_memory_text(work.objective),
                    safe_memory_text(result.result if result is not None else ""),
                )
                if value
            )[:8_000]
            metadata: dict[str, Any] = {
                "dream_receipt_id": str(claim.receipt_id),
                "dream_mechanism": self.key,
                **language_metadata(work_language(work)),
            }
            if contact_item_id is not None:
                metadata.update(
                    {
                        "scope_mode": "topic_contact",
                        "contact_item_id": str(contact_item_id),
                        "topic_item_id": str(topic.memory_item_id),
                    }
                )
            application = await apply_memory_extraction(
                prepared,
                agent_id=work.agent_id,
                source_kind="work",
                source_ref=f"work:{work.id}",
                source_excerpt=excerpt,
                memory_created_at=work.created_at,
                metadata=metadata,
                contact_item_id=contact_item_id,
                topic_item_id=topic.memory_item_id,
                idempotency_prefix=f"dream:{self.key}:{work.id}",
            )
            updated = prepared.model_copy(update={"application": application})
            await replace_prepared_payload(claim, updated.model_dump(mode="json"))
            return application.stored_count


work_memory_mechanism = WorkMemoryMechanism()


__all__ = [
    "MEMORY_EXTRACTION_SYSTEM_PROMPT",
    "WorkMemoryMechanism",
    "build_work_extraction_input",
    "safe_memory_text",
    "work_memory_mechanism",
]
