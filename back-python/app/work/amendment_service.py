"""Durable, idempotent amendments to an existing root work item."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass
import hashlib
import json
from datetime import datetime, timezone
from typing import Any
from uuid import UUID

from sqlalchemy import func, select

from core.database import get_db
from core.i18n import tr
from core.util import RichTextError, repair_html_structure

from .models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAmendment, WorkStatus
from .operational_state import has_active_delegations, operational_snapshot
from .work_service import WorkEditConflict, WorkRevisionConflict
from .workflow import WorkEvent, transition


_MAX_INSTRUCTION_CHARS = 8_000
_MAX_REASON_CHARS = 1_000
_MAX_PENDING_AMENDMENTS = 100
_AMENDMENT_HEADING = "Additional instructions received after this work item was created:"
_AMEND_DISPOSITIONS = {"AMEND_CURRENT", "AMEND_QUEUED"}


def amendment_basis(work: Work) -> str:
    """Fingerprint the work definition, excluding runtime progress and resources."""

    definition = {
        "work_id": str(work.id),
        "objective": work.objective,
        "agent_id": work.agent_id,
        "parent_id": str(work.parent_id),
        "requester_user_id": work.requester_user_id,
        "connection_id": work.messenger_connection_id,
        "room_id": work.message_group_id,
        "plan": work.plan,
        "forced_route": work.forced_route,
        "forced_effort": work.forced_effort,
        "reasoning_effort_override": work.reasoning_effort_override,
        "auto_approve": work.auto_approve,
        "terminal_status": work.status.value if work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR} else None,
        "amendment_count": (work.data or {}).get("amendment_count", 0),
    }
    return hashlib.sha256(json.dumps(definition, sort_keys=True).encode()).hexdigest()


@dataclass(frozen=True)
class WorkAmendmentResult:
    work: Work
    amendment: WorkAmendment
    created: bool
    interrupted: bool
    deferred: bool = False


def _merge_instruction(objective: str | None, instruction: str) -> str:
    current = str(objective or "").rstrip()
    if _AMENDMENT_HEADING in current:
        return f"{current}\n- {instruction}"
    if not current:
        return instruction
    return f"{current}\n\n{_AMENDMENT_HEADING}\n- {instruction}"


async def _existing_amendment(
    idempotency_key: str, *, work_id: UUID
) -> WorkAmendmentResult | None:
    db = get_db()
    existing = await db.scalar(
        select(WorkAmendment).where(
            WorkAmendment.idempotency_key == idempotency_key
        )
    )
    if existing is None:
        return None
    if existing.work_id != work_id:
        raise WorkEditConflict("The amendment idempotency key belongs to another work item.")
    existing_work = await db.scalar(
        Work.histo_filter(select(Work).where(Work.id == existing.work_id))
    )
    if existing_work is None:
        raise RuntimeError("The work item associated with this amendment no longer exists.")
    return WorkAmendmentResult(
        work=existing_work,
        amendment=existing,
        created=False,
        interrupted=False,
        deferred=existing.applied_at is None,
    )


def _apply_instruction(work: Work, instruction: str, key: str, *, preserve_dispatch: bool = False) -> None:
    work.objective = _merge_instruction(work.objective, instruction)
    if not preserve_dispatch:
        work.dispatch_result = None
    work.execution_result = None
    work.feedback = None
    work.last_error = None
    data: dict[str, Any] = dict(work.data or {})
    from app.agent import SCOPE_KEY, amend_scope, parse_scope
    scope = parse_scope(data)
    if scope is not None:
        data[SCOPE_KEY] = amend_scope(scope, instruction,
            f"galaris://work/{work.id}/amendment/{key}").model_dump(mode="json")
    data["amendment_count"] = int(data.get("amendment_count", 0) or 0) + 1
    data["last_amended_at"] = datetime.now(timezone.utc).isoformat()
    work.data = data


async def apply_pending_amendments(work: Work) -> bool:
    """Apply in admission order under the caller's fan-in Work lock; never commit here."""
    pending = list(await get_db().scalars(select(WorkAmendment)
        .where(WorkAmendment.work_id == work.id, WorkAmendment.applied_at.is_(None))
        .order_by(WorkAmendment.created_at, WorkAmendment.id)))
    if not pending:
        return False
    from app.agent import objective_amendment_blocker
    blocker = objective_amendment_blocker(work.data or {}, execution_active=False)
    if blocker:
        raise WorkEditConflict(blocker)
    prepared: list[tuple[WorkAmendment, str]] = []
    for amendment in pending:
        # Older deferred receipts may still hold the raw instruction.
        try:
            instruction = repair_html_structure(amendment.instruction)
        except RichTextError as exc:
            raise WorkEditConflict(f"Pending amendment instruction has invalid HTML: {exc}") from exc
        if not instruction:
            raise WorkEditConflict("Pending amendment instruction cannot be empty.")
        prepared.append((amendment, instruction))
    for amendment, instruction in prepared:
        _apply_instruction(work, instruction, amendment.idempotency_key)
        amendment.applied_at = datetime.now(timezone.utc)
    return True


async def amend_work(
    *,
    work_id: UUID,
    expected_revision: int,
    instruction: str,
    disposition: str,
    reason: str | None,
    source_kind: str,
    source_id: str,
    idempotency_key: str,
    expected_basis: str | None = None,
    normalize_disposition: bool = False,
    check_new_instruction: Callable[[], Awaitable[None]] | None = None,
) -> WorkAmendmentResult:
    """Merge an instruction and safely route the same Work through a fresh decision."""

    clean_instruction = instruction.strip()
    if disposition not in _AMEND_DISPOSITIONS:
        raise ValueError(f"Unsupported Work amendment disposition: {disposition}")
    if expected_revision < 1:
        raise ValueError("expected_revision must be positive.")
    if not source_kind.strip() or not source_id.strip():
        raise ValueError("An amendment source kind and identifier are required.")
    if not idempotency_key or len(idempotency_key) > 64:
        raise ValueError("The amendment idempotency key must contain 1 to 64 characters.")
    if not clean_instruction:
        raise ValueError("The amendment instruction cannot be empty.")
    if len(clean_instruction) > _MAX_INSTRUCTION_CHARS:
        raise ValueError(
            f"The amendment instruction cannot exceed {_MAX_INSTRUCTION_CHARS} characters."
        )
    clean_reason = str(reason or "").strip()[:_MAX_REASON_CHARS] or None
    db = get_db()
    existing = await _existing_amendment(idempotency_key, work_id=work_id)
    if existing is not None:
        return existing

    work = await db.scalar(
        Work.histo_filter(select(Work).where(Work.id == work_id).with_for_update(key_share=True)
                          .execution_options(populate_existing=True))
    )
    if work is None:
        raise ValueError("Work not found.")

    # The work item row serializes amendments for one root. Re-read the globally unique action key
    # after acquiring it so two concurrent retries cannot both append the same instruction.
    existing = await _existing_amendment(idempotency_key, work_id=work_id)
    if existing is not None:
        return existing
    if work.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        raise WorkEditConflict(await tr("work_api.errors.action_running"))
    if work.revision != expected_revision and not (
        expected_revision < work.revision
        and expected_basis is not None
        and expected_basis == amendment_basis(work)
    ):
        raise WorkRevisionConflict(
            f"Work revision conflict: expected {expected_revision}, current {work.revision}."
        )
    children = list(
        (
            await db.scalars(
                Work.histo_filter(
                    select(Work)
                    .where(Work.parent_id == work.id)
                    .order_by(Work.created_at.asc(), Work.id.asc())
                )
            )
        ).all()
    )
    snapshot = operational_snapshot(work, children)
    if not snapshot["amendable"]:
        raise WorkEditConflict(snapshot["amend_blocker"] or "Work cannot be amended.")
    if normalize_disposition:
        disposition = "AMEND_QUEUED" if snapshot["operational_state"] == "QUEUED" else "AMEND_CURRENT"
    if disposition == "AMEND_QUEUED" and snapshot["operational_state"] != "QUEUED":
        raise WorkEditConflict("AMEND_QUEUED requires a queued Work.")
    if disposition == "AMEND_CURRENT" and snapshot["operational_state"] == "QUEUED":
        raise WorkEditConflict("Use AMEND_QUEUED for a queued Work.")

    # Check the submitted length and replay receipts before preparing new content.
    clean_instruction = repair_html_structure(clean_instruction)
    if not clean_instruction:
        raise ValueError("The amendment instruction cannot be empty.")
    if check_new_instruction is not None:
        await check_new_instruction()

    pending_count = await db.scalar(select(func.count()).select_from(WorkAmendment).where(
        WorkAmendment.work_id == work.id, WorkAmendment.applied_at.is_(None))) or 0
    if has_active_delegations(children) or pending_count:
        if pending_count >= _MAX_PENDING_AMENDMENTS:
            raise WorkEditConflict("This work item has too many pending amendments; wait for consolidation.")
        # The root lock serializes this admission with fan-in. Do not change its
        # revision, lease, scope or checkpoint while a worker still owns the old run.
        amendment = WorkAmendment(work_id=work.id, source_kind=source_kind[:40],
            source_id=source_id[:200], idempotency_key=idempotency_key, disposition=disposition,
            instruction=clean_instruction, reason=clean_reason,
            created_at=datetime.now(timezone.utc), applied_at=None)
        db.add(amendment)
        await db.commit()
        await db.refresh(amendment)
        return WorkAmendmentResult(work, amendment, created=True, interrupted=False, deferred=True)

    from app.agent import has_resumable_run_checkpoint
    from . import scheduler, work_service

    resume_execution = work.status in {WorkStatus.EXEC, WorkStatus.DISPATCH} and has_resumable_run_checkpoint(work)
    interrupted = False
    if work.lease_token is not None:
        interrupted = scheduler.cancel(work.id)
        if not interrupted:
            work.cancel_requested = True
    if work.status == WorkStatus.EXEC:
        transition(work, WorkEvent.INTERRUPT_EXECUTION)

    # A revised objective needs a fresh result. The attempt journal and checkpoint
    # still own the evidence of tools that already ran.
    _apply_instruction(work, clean_instruction, idempotency_key, preserve_dispatch=resume_execution)

    # Existing execution and internal waits keep their resume point. WorkItems awaiting
    # their first execution return to CREATE so routing can consider the amendment.
    internal_wait = bool(snapshot["waits"]) or any(
        work_service.is_paused_for(work, pause_reason)
        for pause_reason in (
            work_service.PAUSE_AWAIT,
            work_service.PAUSE_CHILD,
            work_service.PAUSE_CLARIFY,
            work_service.PAUSE_PLAN,
        )
    )
    if not (internal_wait or resume_execution) and work.status != WorkStatus.CREATE:
        transition(work, WorkEvent.REVISE)

    amendment = WorkAmendment(
        work_id=work.id,
        source_kind=source_kind[:40],
        source_id=source_id[:200],
        idempotency_key=idempotency_key,
        disposition=disposition[:30],
        instruction=clean_instruction,
        reason=clean_reason,
        applied_at=datetime.now(timezone.utc),
    )
    db.add(amendment)
    saved = await work_service.save(work)
    await db.refresh(amendment)
    if not saved.paused:
        scheduler.wake(saved.id)
    return WorkAmendmentResult(
        work=saved,
        amendment=amendment,
        created=True,
        interrupted=interrupted,
    )


__all__ = ["WorkAmendmentResult", "amend_work"]
