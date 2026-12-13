"""
Work management service.

Usage:
    >>> from app.work import work_service
    >>> work_items = await work_service.get_all()
"""

from datetime import date, datetime, time, timedelta, timezone
import asyncio
from contextlib import asynccontextmanager
from collections.abc import AsyncGenerator, Awaitable, Callable, Collection

from sqlalchemy import (
    String,
    Select,
    cast,
    delete as sa_delete,
    func,
    or_,
    select,
    update as sa_update,
)
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.dialects.postgresql import JSONB
from sqlalchemy.orm import aliased, selectinload
from sqlalchemy.orm.exc import StaleDataError
from typing import Any, Literal, Sequence, Optional, Union, cast as type_cast
from uuid import UUID, NAMESPACE_URL, uuid5
from loguru import logger
from core import websocket
from core.database import get_db
from core.i18n import current_language, is_supported, render_prompt, tr
from app.agent.contracts import ExecutionResult, ReasoningEffort
from app.agent import AgentManagementScope, prepare_run_retry
from .models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAttempt, WorkAttemptStatus, WorkStatus
from .schemas import WorkChildSummary, WorkUpdate, WorkCreate, Work as WorkSchema, WorkOverview
from .workflow import WorkEvent, can_retry_blocked, transition
from ..agent.models import Agent

_TERMINAL_STATUSES = (WorkStatus.SUCCESS, WorkStatus.ERROR)
_ACTIVE_STATUSES = (
    WorkStatus.DISPATCH,
    WorkStatus.EXEC,
    WorkStatus.PLAN,
)

# Unified suspension model
# A suspended work has ``paused=True`` regardless of the reason, while ``status`` remains the
# resume phase. The scheduler only checks ``paused``. Additive reasons in
# ``data['pause_reasons']`` identify who can resume the work item. Agents release only their own
# hold. A human with management rights can release manual holds, not automatic waits.
PAUSE_USER = "user"        # Human hold cleared by resume_tree.
_PAUSE_AGENT_PREFIX = "agent:"
PAUSE_AWAIT = "await"      # Waiting for a peer response.
PAUSE_PLAN = "plan"        # Waiting for a plan child work item.
PAUSE_CLARIFY = "clarify"  # Waiting for a clarification response.
PAUSE_CHILD = "child"      # Waiting for a delegated child in the call-stack model.
PAUSE_APPROVAL = "approval"  # Waiting for one-operation human authorization.
PAUSE_INPUT = "input"  # The current execution awaits domain-owned input.
_AUTO_PAUSE_REASONS = (PAUSE_AWAIT, PAUSE_PLAN, PAUSE_CLARIFY, PAUSE_CHILD, PAUSE_APPROVAL, PAUSE_INPUT)

# Marker on a child created through ``work_run``. Its creator waits with the ``child`` pause
# reason and resumes when the child terminates.
DELEGATED_KEY = "delegated"
RETENTION_KEY = "retention_reasons"
_DELIVERY_RECOVERY_DATA_KEY = "delivery_recovery"
_AGENT_RUN_CHECKPOINT_DATA_KEY = "_agent_run_checkpoint"
_STOPPED_ACTIVITY_RUN_KEY = "_stopped_activity_run"
_FORCE_TERMINATE_FOLLOWUP_TIMEOUT = 5.0
_NATIVE_PLAN_PUBLICATION_VERSION = "galaris.native-task-plan-publication/v1"
_queued_chat_force_stop: Callable[[UUID], Awaitable[bool]] | None = None


def register_queued_chat_force_stop(handler: Callable[[UUID], Awaitable[bool]]) -> None:
    """Register the Conversation proof and stop for a queued Work under its row lock."""
    global _queued_chat_force_stop
    _queued_chat_force_stop = handler


class WorkConflictError(RuntimeError):
    """Domain or concurrency conflict while applying a work item command."""


class WorkRevisionConflict(WorkConflictError):
    """The client edited a revision that is no longer current."""


class WorkEditConflict(WorkConflictError):
    """An immutable execution field was changed after the work item started."""


def pause_reasons(work: Work) -> list[str]:
    data: dict[str, Any] = work.data if isinstance(work.data, dict) else {}
    raw: Any = data.get("pause_reasons")
    if not isinstance(raw, list):
        return []
    return [str(r) for r in type_cast(list[Any], raw)]


def is_paused_for(work: Work, reason: str) -> bool:
    return reason in pause_reasons(work)


def is_held_by_user(work: Work) -> bool:
    """Historical name used by the scheduler for a manual human or agent hold."""
    return any(_is_manual_pause(reason) for reason in pause_reasons(work))


def _is_manual_pause(reason: str) -> bool:
    return reason == PAUSE_USER or reason.startswith(_PAUSE_AGENT_PREFIX)


def _agent_pause_reason(agent_id: int, command_root: UUID) -> str:
    # One actor can pause overlapping subtrees. Each command owns its own hold.
    return f"{_PAUSE_AGENT_PREFIX}{agent_id}:{command_root}"


def has_terminal_outcome(work: Work) -> bool:
    """An execution error remains provisional until its claim is settled."""
    return work.status == WorkStatus.SUCCESS or (
        work.status == WorkStatus.ERROR and work.lease_token is None
    )


def _write_reasons(work: Work, reasons: list[str]) -> None:
    data = dict(work.data) if isinstance(work.data, dict) else {}
    if reasons:
        data["pause_reasons"] = reasons
    else:
        data.pop("pause_reasons", None)
    # Do not materialize an empty dictionary. Preserving ``data=None`` allows callers such as
    # ``_message_origin_room_id`` to fall back to ``message_group_id``.
    work.data = data or None
    work.paused = bool(reasons)


def suspend(work: Work, reason: str) -> None:
    """Add a pause reason; ``status`` must already identify the resume phase."""
    reasons = pause_reasons(work)
    if reason not in reasons:
        reasons.append(reason)
    _write_reasons(work, reasons)


def release(work: Work, reason: str) -> bool:
    """Remove a reason and return whether another reason still keeps the work item paused."""
    _write_reasons(work, [r for r in pause_reasons(work) if r != reason])
    return work.paused


def clear_pauses(work: Work) -> None:
    """Clear every pause reason after completion, cancellation, or manual restart."""
    _write_reasons(work, [])


def retention_reasons(work: Work) -> list[str]:
    """Return durable reasons that temporarily forbid Work deletion or purging."""

    data: dict[str, Any] = work.data if isinstance(work.data, dict) else {}
    raw: Any = data.get(RETENTION_KEY)
    if not isinstance(raw, list):
        return []
    return [str(reason) for reason in type_cast(list[Any], raw)]


def retain(work: Work, reason: str) -> None:
    """Keep a work item available while another subsystem still needs its result."""

    reasons = retention_reasons(work)
    if reason not in reasons:
        reasons.append(reason)
    data = dict(work.data) if isinstance(work.data, dict) else {}
    data[RETENTION_KEY] = reasons
    work.data = data


def release_retention(work: Work, reason: str) -> None:
    """Release one retention reason without disturbing unrelated Work metadata."""

    reasons = [value for value in retention_reasons(work) if value != reason]
    data = dict(work.data) if isinstance(work.data, dict) else {}
    if reasons:
        data[RETENTION_KEY] = reasons
    else:
        data.pop(RETENTION_KEY, None)
    work.data = data or None


async def get_all(
    skip: int = 0,
    limit: int = 50,
    agent_id: Optional[int] = None,
    goal_id: UUID | None = None,
    agent_ids: Collection[int] | None = None,
) -> Sequence[Work]:
    """Return all work items that have not been deleted."""
    db = get_db()
    query = (
        select(Work)
        .order_by(Work.updated_at.desc())
        .offset(skip)
        .limit(limit)
    )
    if agent_id is not None:
        query = query.where(Work.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Work.goal_id == goal_id)
    query = Work.histo_filter(query)
    result = await db.execute(query)
    return result.scalars().all()


async def get_active(
    limit: int = 10,
    *,
    agent_ids: Collection[int] | None = None,
) -> Sequence[Work]:
    """Return non-paused work items that are actively being processed, newest first."""
    db = get_db()
    query = (
        select(Work)
        .where(Work.status.in_(_ACTIVE_STATUSES), Work.paused.is_(False))
        .order_by(Work.updated_at.desc(), Work.id.desc())
        .limit(limit)
    )
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    result = await db.execute(Work.histo_filter(query))
    return result.scalars().all()


async def active_agent_ids(agent_ids: Collection[int] | None) -> list[int]:
    """Return one id per agent with active, non-paused Work work."""
    query = select(Work.agent_id).where(
        Work.agent_id.is_not(None), Work.status.in_(_ACTIVE_STATUSES),
        Work.paused.is_(False), Work.cancel_requested.is_(False),
        Work.deleted_at.is_(None),
    )
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    rows = await get_db().scalars(query.distinct().order_by(Work.agent_id))
    return [agent_id for agent_id in rows if agent_id is not None]


async def get_by_id(work_id: UUID, *, for_update: bool = False) -> Optional[Work]:
    """Return a work item by ID."""
    db = get_db()
    query = (
        select(Work)
        .options(selectinload(Work.agent).selectinload(Agent.title))
        .options(selectinload(Work.requester_agent).selectinload(Agent.title))
        .where(Work.id == work_id)
    )
    if for_update:
        query = query.with_for_update(of=Work, key_share=True).execution_options(populate_existing=True)
    result = await db.execute(query)
    return result.scalar_one_or_none()


async def _get_by_id_for_update(
    work_id: UUID, *, refresh: bool = False, scope: AgentManagementScope | None = None,
) -> Optional[Work]:
    """Load and lock a work item for a transactional HTTP command."""

    db = get_db()
    query = select(Work).where(Work.id == work_id).with_for_update()
    if scope is not None:
        agent_ids = scope.agent_ids
        query = query.where(Work.agent_id.is_not(None) if agent_ids is None else Work.agent_id.in_(agent_ids))
    if refresh:
        query = query.execution_options(populate_existing=True)
    return await db.scalar(Work.histo_filter(query))


async def get_children(parent_id: UUID, *, refresh: bool = False) -> Sequence[Work]:
    """Return a work's children in creation order."""
    db = get_db()
    query = (
        select(Work)
        .where(Work.parent_id == parent_id)
        .order_by(Work.created_at.asc(), Work.id.asc())
    )
    query = Work.histo_filter(query)
    if refresh:
        query = query.execution_options(populate_existing=True)
    result = await db.execute(query)
    return result.scalars().all()


async def get_child_summaries(
    parent_id: UUID, scope: Collection[int] | None,
) -> list[WorkChildSummary] | None:
    """Return readable children, or None when the parent is missing or outside scope."""
    db = get_db()
    readable = Work.agent_id.is_not(None) if scope is None else Work.agent_id.in_(scope)
    parent = await db.scalar(Work.histo_filter(select(Work.id).where(Work.id == parent_id, readable)))
    if parent is None:
        return None

    # Read the display metadata without transferring full execution checkpoints.
    keys = ("plan_step", "pause_reasons", "awaiting_reply", "resolves_await", "plan_skipped", "objective_blocker")
    data = func.jsonb_build_object(
        *(argument for key in keys for argument in (key, Work.data[key])), type_=JSONB,
    ).label("data")
    query = select(
        Work.id, Work.revision, Work.label, Work.objective, Work.status,
        Work.paused, Work.cost, Work.updated_at, data,
    ).where(Work.parent_id == parent_id, readable).order_by(Work.created_at.asc(), Work.id.asc())
    rows = (await db.execute(Work.histo_filter(query))).mappings()
    return [WorkChildSummary.model_validate(row) for row in rows]


def build(work_data: WorkCreate) -> Work:
    """Construct a work item with the same normalization used by every creation path."""

    messages = work_data.messages
    data = work_data.model_dump(exclude={"messages", "project_task_uri"})
    new_work = Work(**data)
    # Preserve the admitted demand when a later amendment replaces the objective.
    # This server-owned field cannot be supplied or patched through WorkUpdate.
    work_metadata = dict(new_work.data or {})
    work_metadata.pop("objective_blocker", None)
    work_metadata["_original_demand"] = new_work.objective or ""
    new_work.data = work_metadata
    if messages is not None:
        new_work.messages = messages
    # A work item created as paused without an explicit reason is a human hold. Materialize the
    # ``user`` reason so it can be resumed safely. Explicit internal pause reasons are preserved.
    if new_work.paused and not pause_reasons(new_work):
        suspend(new_work, PAUSE_USER)
    return new_work


async def require_peer_work_access(work: Work) -> None:
    """Check agent origins even when a delegated Work inherits a human requester."""
    if work.agent_id is None:
        return
    from app.agent import require_peer_interaction

    if work.requester_agent_id is not None:
        await require_peer_interaction(work.agent_id, work.requester_agent_id)
    origins = {identity for identity in (work.parent_id, work.source_work_id) if identity is not None}
    if origins:
        for agent_id in await get_db().scalars(select(Work.agent_id).where(Work.id.in_(origins))
            .execution_options(include_historized=True)):
            if agent_id is not None:
                await require_peer_interaction(work.agent_id, agent_id)


def _native_plan_publication_query() -> Select[tuple[UUID]]:
    receipt = WorkAttempt.data["native_plan_publication"]
    evidence = receipt["evidence"]
    identity = WorkAttempt.data["agent_run"]
    return select(WorkAttempt.id).where(
        WorkAttempt.worker_id == NATIVE_TEXT_LEASE_OWNER,
        WorkAttempt.phase == WorkStatus.PLAN.value,
        WorkAttempt.status == WorkAttemptStatus.SUCCESS.value,
        WorkAttempt.finished_at.is_not(None),
        receipt["schema_version"].as_string() == _NATIVE_PLAN_PUBLICATION_VERSION,
        evidence["work_id"].as_string() == cast(WorkAttempt.work_id, String),
        evidence["attempt_id"].as_string() == cast(WorkAttempt.id, String),
        evidence["lease_token"].as_string() == cast(WorkAttempt.lease_token, String),
        identity["work_step"].as_string() == "planning",
        identity["request_run_id"].as_string() == evidence["run_id"].as_string(),
        identity["planning_inference_id"].as_string() == evidence["inference_id"].as_string(),
    )


async def belongs_to_native_plan(work: Work) -> bool:
    """Read the immutable publication receipt from the native planner's completed attempt."""
    if work.lease_owner != NATIVE_TEXT_LEASE_OWNER:
        return False
    root_id = work.parent_id or work.id
    publication = _native_plan_publication_query().where(WorkAttempt.work_id == root_id)
    if work.parent_id is None:
        if work.plan is None:
            return False
    else:
        step = work.data.get("plan_step") if isinstance(work.data, dict) else None
        # PostgreSQL JSON array indices use signed 32-bit integers.
        if type(step) is not int or not 0 <= step < 2**31:
            return False
        children = WorkAttempt.data["native_plan_publication"]["children"]
        publication = publication.where(children[step].as_string() == str(work.id))
    return bool(await get_db().scalar(select(publication.exists())))


async def _owns_unpublished_native_plan(work: Work) -> bool:
    if (
        work.lease_owner != NATIVE_TEXT_LEASE_OWNER
        or work.parent_id is not None
        or work.plan is not None
        or work.status not in (WorkStatus.PLAN, WorkStatus.ERROR)
    ):
        return False
    # Force termination already holds the Work row. The native planner locks it
    # before writing the attempt, so the latest attempt is stable here.
    attempt = await get_db().scalar(
        select(WorkAttempt).where(WorkAttempt.work_id == work.id)
        .order_by(WorkAttempt.attempt_number.desc()).limit(1)
        .execution_options(populate_existing=True)
    )
    if (
        attempt is None
        or attempt.attempt_number != work.attempt_count
        or attempt.worker_id != NATIVE_TEXT_LEASE_OWNER
        or attempt.phase != WorkStatus.PLAN.value
        or attempt.lease_token.int == 0
    ):
        return False
    data = attempt.data or {}
    raw_identity: object = data.get("agent_run")
    if data.get("native_plan_workflow") is not True or not isinstance(raw_identity, dict):
        return False
    identity = type_cast(dict[str, object], raw_identity)
    if (
        identity.get("schema_version") != "galaris.agent-run-identity/v1"
        or identity.get("work_step") != "planning"
        or identity.get("driver_code") != "internal"
        or identity.get("work_id") != str(work.id)
        or identity.get("attempt_id") != str(attempt.id)
    ):
        return False
    for key in ("request_run_id", "planning_inference_id"):
        value = identity.get(key)
        if not isinstance(value, str):
            return False
        try:
            uuid = UUID(value)
        except ValueError:
            return False
        if uuid.int == 0 or str(uuid) != value:
            return False

    work_identity = (work.data or {}).get("_agent_run_identity")
    if work.lease_token is not None:
        return (
            (work.status == WorkStatus.PLAN or work.cancel_requested)
            and work.lease_token == attempt.lease_token
            and work.lease_expires_at is not None
            and attempt.status == WorkAttemptStatus.CLAIMED.value
            and attempt.finished_at is None
            and work_identity == identity
        )
    # A native stop or expiry can clear the live identity. Its closed attempt
    # still records ownership, including on repeated force termination.
    return (
        work.status == WorkStatus.ERROR
        and work.lease_expires_at is None
        and attempt.status in (WorkAttemptStatus.ERROR.value, WorkAttemptStatus.CANCELLED.value)
        and attempt.finished_at is not None
        and (work_identity is None or work_identity == identity)
    )


async def apply_requester_lineage(work: Work) -> None:
    """Authorize the peer origin, then freeze the trusted human requester."""

    await require_peer_work_access(work)
    origins = {identity for identity in (work.parent_id, work.source_work_id) if identity is not None}
    if origins:
        linked = await get_db().scalars(
            # Match the native flat planner's root-before-leaf lock order.
            select(Work).where(Work.id.in_(origins)).order_by(Work.parent_id.is_not(None), Work.id)
            .with_for_update(read=True, of=Work)
            .execution_options(populate_existing=True, include_historized=True)
        )
        for origin in linked:
            if await belongs_to_native_plan(origin):
                raise WorkEditConflict(await tr("work_api.errors.action_running"))
            if origin.project_task_id is not None:
                if work.project_task_id not in (None, origin.project_task_id):
                    raise WorkEditConflict("Conflicting project task attribution")
                work.project_task_id = origin.project_task_id
    if work.requester_user_id is not None:
        return
    from core.user import get_current_user_id

    requester_user_id = get_current_user_id()
    for lineage_id in (work.parent_id, work.source_work_id):
        if requester_user_id is not None or lineage_id is None:
            continue
        parent = await get_db().get(Work, lineage_id)
        if parent is not None:
            requester_user_id = parent.requester_user_id or parent.created_by
    work.requester_user_id = requester_user_id


async def publish_created(work: Work) -> None:
    """Publish a work item after its surrounding transaction has committed."""

    if work.project_task_id is not None:
        await websocket.emit("project", "invalidate", {}, None)
    await websocket.emit(
        "work",
        "create",
        WorkSchema.model_validate(work).model_dump(mode="json"),
        None,
    )


def submission_identity(agent_id: int | None, idempotency_key: str) -> UUID:
    return uuid5(NAMESPACE_URL, f"galaris:work:{agent_id}:{idempotency_key}")


async def get_submission(agent_id: int, idempotency_key: str) -> Work | None:
    """Observe an admitted invocation even when its caller lost the receipt."""
    return await get_db().scalar(select(Work).where(Work.id == submission_identity(agent_id, idempotency_key))
        .execution_options(include_historized=True))


async def create(work_data: WorkCreate, *, idempotency_key: str | None = None,
                 requester_user_id: int | None = None, authorization: str | None = None) -> Work:
    """Create a work item."""
    db = get_db()
    submission_id: UUID | None = None
    if idempotency_key is not None:
        submission_id = submission_identity(work_data.agent_id, idempotency_key)
        # Serialize competing submissions, including a replay after creation was
        # committed but its caller did not receive the receipt.
        lock_key = int.from_bytes(submission_id.bytes[:8], "big", signed=True)
        await db.execute(select(func.pg_advisory_xact_lock(lock_key)))
        existing = await db.scalar(
            select(Work).where(Work.id == submission_id)
            .execution_options(include_historized=True)
        )
        if existing is not None:
            await require_peer_work_access(existing)
            await db.commit()
            return existing
    await apply_goal_lineage(work_data)
    await apply_reasoning_effort_lineage(work_data)
    await apply_calendar_lineage(work_data)
    new_work = build(work_data)
    if work_data.project_task_uri is not None:
        from .project import admit_project_work
        if not authorization or requester_user_id is None or work_data.parent_id or work_data.source_work_id:
            raise PermissionError("Project task unavailable")
        await admit_project_work(new_work, work_data.project_task_uri, user_id=requester_user_id,
                                 authorization=authorization)
    if requester_user_id is not None:
        from core.user import get_user_record
        requester = await get_user_record(requester_user_id)
        if requester is None or not requester.is_active:
            raise PermissionError("An active Work requester is required")
        new_work.requester_user_id = requester_user_id
    if submission_id is not None:
        new_work.id = submission_id
    await apply_requester_lineage(new_work)
    from .execution_scope import initialize_scope
    await initialize_scope(new_work)
    await apply_topic_lineage(new_work, db=db)
    new_work.data = {
        **(new_work.data or {}),
        "language": await current_language(
            (new_work.data or {}).get("language"), user_id=new_work.requester_user_id,
        ),
    }
    db.add(new_work)
    await db.commit()
    await db.refresh(new_work)

    await publish_created(new_work)

    return new_work


async def create_from_messenger(
    work_data: WorkCreate,
    messenger_message_id: UUID,
) -> tuple[Work, bool]:
    """Create the unique Work admitted from one canonical Messenger message.

    The caller serializes on the owning journal row. The database uniqueness constraint remains
    the final cross-process guard, while this lookup makes a crash redelivery an idempotent read.
    Soft-deleted WorkItems still count as an applied effect and are deliberately returned.
    """

    db = get_db()
    existing = await db.scalar(
        select(Work)
        .where(Work.messenger_message_id == messenger_message_id)
        .execution_options(include_historized=True)
    )
    if existing is not None:
        return existing, False

    await apply_goal_lineage(work_data)
    new_work = build(work_data)
    new_work.messenger_message_id = messenger_message_id
    from app.messenger import Message, Room, resolve_effective_topic_id

    message = await db.get(Message, messenger_message_id, populate_existing=True)
    if message is not None:
        # Classification can finish while the admission payload is being built.
        # The journal lock owned by the caller makes this projection authoritative.
        new_work.topic_id = resolve_effective_topic_id(
            message.topic_id,
            topic_overridden=message.topic_overridden,
            room_topic_id=await db.scalar(
                select(Room.topic_id).where(Room.id == message.messenger_room_id)
            ),
        )
        new_work.contact_memory_item_id = message.contact_memory_item_id
    new_work.requester_user_id = (
        message.requester_user_id if message is not None else None
    )
    from .execution_scope import initialize_scope
    await initialize_scope(new_work)
    await apply_topic_lineage(new_work, db=db)
    new_work.data = {
        **(new_work.data or {}),
        "language": await current_language(
            (new_work.data or {}).get("language"), user_id=new_work.requester_user_id,
        ),
    }
    db.add(new_work)
    await db.commit()
    await db.refresh(new_work)
    await publish_created(new_work)
    return new_work, True


@asynccontextmanager
async def workflow_operation(work_id: UUID) -> AsyncGenerator[bool]:
    """Admit an inline Tool context using the normal Harness capacity and lease."""
    import asyncio
    from . import scheduler
    work = await _get_by_id_for_update(work_id)
    if work is None or work.ai or not (work.data or {}).get("workflow_operation"):
        raise ValueError("This work item is not a workflow operation context")
    if is_held_by_user(work):
        await get_db().commit()
        yield False
        return
    try:
        token = await scheduler.claim_inline_execution(work_id)
    except scheduler.InlineClaimUnavailable:
        await get_db().commit()
        yield False
        return
    transition(work, WorkEvent.START_EXECUTION)
    await save(work)
    heartbeat = asyncio.create_task(scheduler.maintain_inline_execution(work_id, token))
    try:
        yield True
    finally:
        heartbeat.cancel()
        try:
            await heartbeat
        except asyncio.CancelledError:
            pass


async def suspend_workflow_operation(work_id: UUID) -> None:
    """Await one-operation authorization without leaving a runnable context Work."""
    from . import scheduler
    work = await _get_by_id_for_update(work_id, refresh=True)
    if work is None or work.ai or not (work.data or {}).get("workflow_operation"):
        raise ValueError("This work item is not a workflow operation context")
    token = work.lease_token
    if work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR} or (
        work.status == WorkStatus.DISPATCH and "workflow_operation" in pause_reasons(work)
    ):
        await get_db().commit()
        if token is not None:
            await scheduler.finish_inline_execution(work_id, token)
        return
    transition(work, WorkEvent.INTERRUPT_EXECUTION)
    suspend(work, "workflow_operation")
    await save(work)
    if token is not None:
        await scheduler.finish_inline_execution(work_id, token)
        await get_db().refresh(work)


async def complete_workflow_operation(work_id: UUID, result: dict[str, Any], *, error: str | None = None) -> None:
    """Complete the durable, non-agent Work which owns a workflow Tool context."""
    work = await _get_by_id_for_update(work_id, refresh=True)
    if work is None:
        raise LookupError("Workflow operation Work not found")
    if work.ai or not (work.data or {}).get("workflow_operation"):
        raise ValueError("This work item is not a workflow operation context")
    if work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR}:
        if work.lease_token is not None:
            from . import scheduler
            await get_db().commit()
            await scheduler.finish_inline_execution(work_id, work.lease_token,
                error=error if work.status == WorkStatus.ERROR else None)
            await get_db().refresh(work)
        return
    from app.agent.contracts import ExecutionResult
    import json
    token = work.lease_token
    work.set_execution_result(ExecutionResult(prompt="Workflow Tool operation", result=json.dumps(result, ensure_ascii=False), success=error is None))
    if work.status == WorkStatus.DISPATCH:
        transition(work, WorkEvent.START_EXECUTION)
    transition(work, WorkEvent.EXECUTION_FAILED if error else WorkEvent.EXECUTION_SUCCEEDED)
    clear_pauses(work)
    await save(work)
    if token is not None:
        from . import scheduler
        await scheduler.finish_inline_execution(work_id, token, error=error)
        await get_db().refresh(work)


async def save(work: Work) -> Work:
    """Persist an internal mutation already validated by the engine.

    This is not a generic patch endpoint. Phase transitions must be applied through
    :mod:`app.work.workflow` before calling it.
    """
    saved = await update(work.id, work)
    if saved is None:  # Impossible for an already loaded ORM object.
        raise RuntimeError(f"Work {work.id} could not be persisted.")
    return saved


async def _persist_internal(work: Work) -> Work:
    """Persistence implementation restricted to internal ORM objects."""

    db = get_db()
    work_id = work.id
    try:
        await db.commit()
    except StaleDataError as exc:
        await db.rollback()
        raise WorkRevisionConflict(
            render_prompt(
                await tr("work_api.errors.modified_concurrently"),
                work_id=work_id,
            )
        ) from exc
    await publish_updated(work)
    return work


async def publish_updated(work: Work) -> None:
    """Publish a change already committed by a domain operation."""
    # A checkpoint writer may have deferred the large JSON columns. Load the
    # public event in one async read before serializing it for subscribers.
    await get_db().refresh(work, attribute_names=list(Work.__mapper__.column_attrs.keys()))
    await websocket.emit(
        "work", "update", WorkSchema.model_validate(work).model_dump(mode="json"), None
    )


async def update(
    work_id: UUID, work_update: Union[WorkUpdate, Work]
) -> Optional[Work]:
    """Persist an internal work or apply a restricted human-authored patch.

    FastAPI only builds ``WorkUpdate``. The ``Work`` path is reserved for services that have
    already validated transitions through the state machine.
    """

    if isinstance(work_update, Work):
        if work_update.id != work_id:
            raise ValueError(f"Work ID mismatch: expected {work_id}, got {work_update.id}")
        return await _persist_internal(work_update)

    work = await _get_by_id_for_update(work_id)
    if work is None:
        return None
    if work.revision != work_update.expected_revision:
        raise WorkRevisionConflict(
            render_prompt(
                await tr("work_api.errors.revision_conflict"),
                expected=work_update.expected_revision,
                current=work.revision,
            )
        )

    update_data = work_update.model_dump(
        exclude_unset=True, exclude={"expected_revision"}
    )
    immutable_after_start = {
        "objective",
        "agent_id",
        "forced_route",
        "forced_effort",
        "reasoning_effort_override",
    }
    changed_immutable = {
        key
        for key in immutable_after_start.intersection(update_data)
        if getattr(work, key) != update_data[key]
    }
    if work.status != WorkStatus.CREATE and changed_immutable:
        raise WorkEditConflict(
            render_prompt(
                await tr("work_api.errors.immutable_fields"),
                fields=", ".join(sorted(changed_immutable)),
            )
        )
    if work.lease_token is not None and update_data:
        if set(update_data) != {"topic_id"}:
            raise WorkEditConflict(await tr("work_api.errors.action_running"))
        # Topic classification is execution-orthogonal. A leased executor may hold an ORM
        # instance at the current revision, so bumping that version here would make its next
        # durable transition stale. Update only this column and leave the execution revision
        # unchanged; every other human-authored field remains forbidden while the lease lives.
        db = get_db()
        await db.execute(
            sa_update(Work)
            .where(Work.id == work.id)
            .values(topic_id=update_data["topic_id"])
            .execution_options(synchronize_session=False)
        )
        await db.commit()
        await db.refresh(work)
        await websocket.emit(
            "work", "update", WorkSchema.model_validate(work).model_dump(mode="json"), None
        )
        return work

    for key, value in update_data.items():
        setattr(work, key, value)
    if "objective" in changed_immutable:
        # A pre-start human edit is a new admission, not a model-authored expansion.
        work.data = {**(work.data or {}), "_original_demand": work.objective or ""}
        from .execution_scope import initialize_scope
        await initialize_scope(work, re_admission=True)
    return await save(work)


async def retry(work_id: UUID, expected_revision: int) -> Optional[Work]:
    """Explicit command to retry failed or blocked work."""

    work = await _get_by_id_for_update(work_id, refresh=True)
    if work is None:
        return None
    if work.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        raise WorkEditConflict(await tr("work_api.errors.action_running"))
    if work.revision != expected_revision:
        raise WorkRevisionConflict(
            render_prompt(
                await tr("work_api.errors.revision_conflict"),
                expected=expected_revision,
                current=work.revision,
            )
        )
    data = dict(work.data) if isinstance(work.data, dict) else {}
    blocked = can_retry_blocked(work)
    if blocked and work.lease_token is not None:
        raise WorkEditConflict(await tr("work_api.errors.action_running"))
    raw_recovery = data.get(_DELIVERY_RECOVERY_DATA_KEY)
    recovery = (
        type_cast(dict[str, Any], raw_recovery)
        if isinstance(raw_recovery, dict)
        else None
    )
    if recovery is not None and str(recovery.get("status") or "") == "ready":
        try:
            child_id = UUID(str(recovery.get("child_work_id") or ""))
        except ValueError as exc:
            raise WorkEditConflict("Invalid delivery-recovery child reference.") from exc
        child = await _get_by_id_for_update(child_id)
        if (
            child is None
            or child.parent_id != work.id
            or child.status not in (WorkStatus.SUCCESS, WorkStatus.ERROR)
        ):
            raise WorkEditConflict(
                "The delivery-only retry is no longer applicable to this work item."
            )
        filename = str(recovery.get("filename") or "").strip()
        destination = str(recovery.get("destination") or "").strip()
        tool_name = str(recovery.get("tool") or "").strip()
        if not filename or not destination or tool_name != "messenger_room_send_file":
            raise WorkEditConflict("The delivery-only retry contract is incomplete.")

        transition(work, WorkEvent.RETRY_PLAN)
        clear_pauses(work)
        suspend(work, PAUSE_PLAN)
        transition(child, WorkEvent.RETRY_DELIVERY)
        clear_pauses(child)

        child_data = dict(child.data) if isinstance(child.data, dict) else {}
        # Keep the effect journal: the delivery path also checks uncertain sends.
        child_data.update(
            {
                "artifact_policy": "final",
                "delivery_policy": "required",
                "plan_tools": [tool_name],
                _DELIVERY_RECOVERY_DATA_KEY: {
                    **recovery,
                    "status": "running",
                },
            }
        )
        recovery_contract = (
            "<delivery_recovery>\n"
            "The server verified that the final file already exists. Do not recreate, "
            "edit, inspect, or rediscover it. Perform exactly one delivery call and then "
            "report its recorded result.\n"
            f"Tool: {tool_name}\n"
            f"Room: {destination}\n"
            f"Filename: {filename}\n"
            "</delivery_recovery>"
        )
        prior_context = str(child_data.get("plan_context") or "").strip()
        child_data["plan_context"] = "\n\n".join(
            part for part in (prior_context, recovery_contract) if part
        )
        child.data = child_data
        child.execution_result = None
        child.feedback = None
        child.last_error = None
        child.next_attempt_at = None
        child.consecutive_failures = 0
        child.cancel_requested = False
        child.effort = "standard"

        data[_DELIVERY_RECOVERY_DATA_KEY] = {
            **recovery,
            "status": "running",
        }
        work.data = data
        work.execution_result = None
        work.feedback = None
        await save(child)
    elif data.get("organization") == "clarify":
        # Explicit retry does not answer the missing intent. Reassess the request
        # rather than bypassing its unanswered question and invoking the executor.
        transition(work, WorkEvent.RETRY_ROUTING)
        work.execution_result = None
        work.feedback = None
    elif work.plan is not None:
        if work.status != WorkStatus.ERROR and not blocked:
            raise WorkEditConflict(render_prompt(
                await tr("work_api.errors.cannot_restart"), status=work.status.value,
            ))
        # Reopen only unfinished plan work; successful item outputs and effect journals
        # remain authoritative. Persist the whole reset in the root's final commit.
        tree = await _collect_tree(work, set())
        locked = list((await get_db().scalars(
            select(Work).where(Work.id.in_([node.id for node in tree]))
            .options(selectinload(Work.agent).selectinload(Agent.title))
            .options(selectinload(Work.requester_agent).selectinload(Agent.title))
            .order_by(Work.id).with_for_update().execution_options(populate_existing=True)
        )).all())
        if any(node.status not in _TERMINAL_STATUSES or node.lease_token is not None for node in locked):
            raise WorkEditConflict(await tr("work_api.errors.action_running"))
        closing_ids: set[UUID] = set()
        for node in locked:
            if node.plan is None:
                continue
            node_plan = dict(node.plan)
            failed_id = str(node_plan.pop("failure_work_id", ""))
            steps = type_cast(list[dict[str, Any]], node_plan.get("steps", []))
            siblings = [child for child in locked if child.parent_id == node.id]
            closing_ids.update(child.id for child in siblings
                if failed_id and 0 <= (index := int((child.data or {}).get("plan_step", -1))) < len(steps)
                and steps[index].get("run_after_failure") is True)
            unfinished = [int((child.data or {}).get("plan_step", 0)) for child in siblings
                          if child.status != WorkStatus.SUCCESS or can_retry_blocked(child) or child.id in closing_ids
                          or str(child.id) == failed_id]
            materialized_steps = {int((child.data or {}).get("plan_step", -1)) for child in siblings}
            unfinished.extend(index for index in range(len(steps)) if index not in materialized_steps)
            node_plan["cursor"] = min(unfinished) if unfinished else len(steps)
            node.plan = node_plan
        for node in locked:
            retry_blocked = can_retry_blocked(node)
            retry_closing = node.status == WorkStatus.SUCCESS and not retry_blocked and node.id in closing_ids
            if node.status == WorkStatus.SUCCESS and not (retry_closing or retry_blocked):
                continue
            node_data = dict(node.data or {})
            if "ReasoningDegenerationError" in (node.last_error or "") or (
                node.execution_result or {}
            ).get("metadata", {}).get("reasoning_recovery_exhausted"):
                node_data["reasoning_recovery_requested"] = True
            if retry_closing:
                # A successful closing report described the previous failure. Its next
                # execution must read current state rather than replay that completed run.
                node_data.pop(_AGENT_RUN_CHECKPOINT_DATA_KEY, None)
            node_data = prepare_run_retry(node_data)
            node_data.pop("plan_skipped", None)
            node_data.pop("plan_skipped_after_work_id", None)
            node_data.pop("objective_blocker", None)
            if retry_blocked:
                transition(node, WorkEvent.RETRY_BLOCKED_PLAN if node.plan is not None else WorkEvent.RETRY_BLOCKED)
            else:
                transition(node, WorkEvent.RETRY_CLOSING_ACTION if retry_closing
                           else WorkEvent.RETRY_PLAN if node.plan is not None else WorkEvent.RETRY)
            node.data = node_data
            clear_pauses(node)
            if node.id != work.id:
                suspend(node, PAUSE_PLAN)
            node.execution_result = None
            node.feedback = None
            node.last_error = None
            node.next_attempt_at = None
            node.consecutive_failures = 0
            node.cancel_requested = False
    else:
        # A retry may recover acknowledged work, but never erase proof of an
        # ambiguous effect. The driver reconciles its journal before resuming.
        if "ReasoningDegenerationError" in (work.last_error or "") or (
            work.execution_result or {}
        ).get("metadata", {}).get("reasoning_recovery_exhausted"):
            data["reasoning_recovery_requested"] = True
        data = prepare_run_retry(data)
        data.pop("objective_blocker", None)
        retry_event = WorkEvent.RETRY_BLOCKED if blocked else WorkEvent.RETRY
        if work.status == WorkStatus.ERROR and work.lease_token is None:
            # A failed decomposition has a PLAN attempt even if it never saved a plan.
            latest_phase = await get_db().scalar(
                select(WorkAttempt.phase)
                .where(WorkAttempt.work_id == work.id)
                .order_by(WorkAttempt.attempt_number.desc())
                .limit(1)
            )
            if latest_phase == WorkStatus.PLAN.value:
                retry_event = WorkEvent.RETRY_PLAN
        transition(work, retry_event)
        work.data = data
        work.execution_result = None
        work.feedback = None
    clear_pauses(work)
    if recovery is not None and str(recovery.get("status") or "") == "ready":
        suspend(work, PAUSE_PLAN)
    work.last_error = None
    work.next_attempt_at = None
    work.consecutive_failures = 0
    work.cancel_requested = False
    return await save(work)


async def cancel(work_id: UUID, expected_revision: int, *, scope: AgentManagementScope | None = None) -> Optional[Work]:
    """Explicit terminal cancellation command, represented as a domain error."""

    work = await _get_by_id_for_update(work_id, refresh=True, scope=scope)
    if work is None:
        return None
    if work.revision != expected_revision:
        raise WorkRevisionConflict(
            render_prompt(
                await tr("work_api.errors.revision_conflict"),
                expected=expected_revision,
                current=work.revision,
            )
        )
    await request_cancellation(work)
    return await save(work)


async def request_cancellation(work: Work) -> None:
    """Stage the canonical stop in the current transaction."""
    from app.work import scheduler

    transition(work, WorkEvent.CANCEL)
    scheduler.cancel(work.id)
    work.cancel_requested = work.lease_token is not None
    work.last_error = await tr("work_api.errors.cancelled_by_user")
    work.feedback = work.last_error
    work.next_attempt_at = None
    clear_pauses(work)


async def stop_agent_tree(root: Work, feedback: str) -> list[UUID]:
    """Commit an agent-commanded stop of the already locked subtree as one effect."""
    active = [work for work in await _collect_locked_control_tree(root)
              if work.status not in _TERMINAL_STATUSES]
    if any(work.lease_owner == NATIVE_TEXT_LEASE_OWNER for work in active):
        raise WorkEditConflict(await tr("work_api.errors.action_running"))
    if not active:
        return []
    stopped = [work.id for work in active]
    for work in active:
        transition(work, WorkEvent.FAIL)
        clear_pauses(work)
        work.feedback = feedback
        work.cancel_requested = work.lease_token is not None
        work.set_execution_result(ExecutionResult(prompt=work.objective or "", result=feedback,
                                                   success=False, cost=0.0))
    await get_db().commit()
    for work in active:
        await publish_updated(work)
    return stopped


async def stop_activity_work(work_id: UUID) -> bool:
    """Stop a workflow-owned Work and confirm any suspended managed actor has stopped."""
    from app.agent import cancel as cancel_agent_run
    from app.agent.facade import retains_authorization_run

    db = get_db()
    work = await _get_by_id_for_update(work_id, refresh=True)
    if work is None:
        await db.commit()
        return True
    if work.status not in _TERMINAL_STATUSES:
        await request_cancellation(work)
        await save(work)

    data = work.data or {}
    local_stopped = work.lease_token is None and work.lease_owner is None
    raw: object = data.get(_AGENT_RUN_CHECKPOINT_DATA_KEY)
    checkpoint = type_cast(dict[str, Any], raw) if isinstance(raw, dict) else {}
    # The network Harness retains a live actor during approval, even after its
    # Work lease and transient agent-run identity have been released.
    driver = checkpoint.get("driver_code")
    if (checkpoint.get("status") != "waiting_for_authorization"
            or not isinstance(driver, str) or not retains_authorization_run(driver)):
        await db.commit()
        return local_stopped
    run_key = str(checkpoint.get("request_run_id") or "")
    if run_key and data.get(_STOPPED_ACTIVITY_RUN_KEY) == run_key:
        await db.commit()
        return local_stopped

    await db.commit()  # Release the work item lock before revoking authority and calling the driver.
    try:
        receipt = await cancel_agent_run(driver, UUID(run_key), work_id=work_id)
    except (RuntimeError, ValueError):
        logger.warning("Could not request stop for the activity's managed actor work={}", work_id)
        return False
    if receipt.state != "confirmed" or receipt.scope != "remote":
        return False

    work = await _get_by_id_for_update(work_id, refresh=True)
    if work is None:
        await db.commit()
        return True
    data = work.data or {}
    matches = work.status in _TERMINAL_STATUSES and data.get(_AGENT_RUN_CHECKPOINT_DATA_KEY) == checkpoint
    stopped = matches and work.lease_token is None and work.lease_owner is None
    if matches and data.get(_STOPPED_ACTIVITY_RUN_KEY) != run_key:
        work.data = {**data, _STOPPED_ACTIVITY_RUN_KEY: run_key}
        await save(work)
    else:
        await db.commit()
    return stopped


async def force_terminate(
    work_id: UUID,
    expected_revision: int | None = None,
    *,
    notify_terminal: bool = True,
) -> Optional[Work]:
    """Make a work item durably terminal without waiting for its current worker.

    A stale revision must never veto an emergency stop. ``expected_revision`` remains
    accepted for existing callers, but is deliberately ignored. Followups run only
    after the stop commits, with bounded waits and independent failure handling.
    """

    from app.goal.facade import (
        close_cycle_for_forced_work,
        enqueue_children_for_forced_work,
        lock_cycle_for_forced_work,
    )
    from app.work import scheduler

    db = get_db()
    work = await db.scalar(Work.histo_filter(
        # Do not conflict with the FK locks held by an unfinished LLM trace.
        select(Work).where(Work.id == work_id).with_for_update(key_share=True)
        .execution_options(populate_existing=True)
    ))
    if work is None:
        return None

    was_terminal = work.status in _TERMINAL_STATUSES
    keep_native_owner = (
        await belongs_to_native_plan(work) or await _owns_unpublished_native_plan(work)
    )
    if (
        not keep_native_owner
        and _queued_chat_force_stop is not None
        and work.lease_owner == NATIVE_TEXT_LEASE_OWNER
        and work.status in (WorkStatus.CREATE, WorkStatus.ERROR)
        and work.attempt_count == 0
        and work.lease_token is None
        and work.lease_expires_at is None
    ):
        keep_native_owner = await _queued_chat_force_stop(work.id)
    reason = await tr("work_api.errors.force_terminated_by_user")
    now = datetime.now(timezone.utc)
    lease_token = work.lease_token

    if not was_terminal:
        transition(work, WorkEvent.FORCE_TERMINATE)
    if lease_token is not None:
        attempt = await db.scalar(
            select(WorkAttempt)
            .where(WorkAttempt.work_id == work.id, WorkAttempt.lease_token == lease_token)
            .with_for_update(key_share=True)
        )
        if attempt is not None and attempt.finished_at is None:
            attempt.status = WorkAttemptStatus.CANCELLED.value
            attempt.finished_at = now
            attempt.retryable = False
            attempt.error = reason
            attempt.data = {**(attempt.data or {}), "force_terminated": True}

    work.lease_token = None
    if not keep_native_owner:
        work.lease_owner = None
    work.lease_expires_at = None
    work.cancel_requested = False
    work.next_attempt_at = None
    if not was_terminal:
        work.last_error = reason
        work.feedback = reason
    clear_pauses(work)

    # Revoke durable execution authority before calling any external lifecycle code.
    await db.commit()
    try:
        scheduler.cancel(work_id)
    except Exception:
        logger.exception("Local cancellation failed after Work force termination work={}", work_id)

    goal_id: UUID | None = None
    async with _force_termination_followup(work, "Goal cycle"):
        # The stop transaction has released the work item lock. Goal cleanup can now
        # retain its usual Goal → cycle → Work order without blocking the stop.
        goal_context = await lock_cycle_for_forced_work(work_id)
        if goal_context is not None:
            await db.refresh(work, with_for_update={"key_share": True})
            if has_terminal_outcome(work):
                goal_id = close_cycle_for_forced_work(
                    goal_context, work_cost=work.cost, finished_at=now,
                )
                await enqueue_children_for_forced_work(goal_context)
                release_retention(work, "goal_judgement")

    if goal_id is not None:
        from app.goal import goal_service

        async with _force_termination_followup(work, "Goal notification"):
            await goal_service.emit_updated(goal_id)
            scheduler.wake()
    async with _force_termination_followup(work, "Work notification"):
        await publish_updated(work)
    if not was_terminal and notify_terminal:
        from app.agent import handle_terminal_work
        from app.work.agent_adapter import as_agent_work

        async with _force_termination_followup(work, "terminal lifecycle"):
            await handle_terminal_work(as_agent_work(work))
    return work


@asynccontextmanager
async def _force_termination_followup(work: Work, operation: str) -> AsyncGenerator[None, None]:
    """A secondary failure cannot undo or misreport an already committed stop."""
    db = get_db()
    work_id = work.id
    try:
        async with asyncio.timeout(_FORCE_TERMINATE_FOLLOWUP_TIMEOUT):
            yield
            await db.commit()
    except Exception:
        await db.rollback()
        logger.exception("{} failed after Work force termination work={}", operation, work_id)
        # Rollback expires ORM objects; keep the response and following consumers usable.
        await db.refresh(work)


async def is_auto_approved(work: Work) -> bool:
    """Historical Work flags never grant permission to dispatch an action.

    Only the common authorization service may consume a current explicit grant.
    Keep this compatibility function while old callers and snapshots are migrated.
    """
    return False


ApprovalAction = Literal["auto", "deny_agent", "ask"]


async def approval_action(work: Work) -> ApprovalAction:
    """Legacy wire hint; actual authority belongs to the common action service."""
    return "ask"


async def apply_source_lineage(
    new_work: Union[WorkCreate, Work], source_work_id: Optional[UUID]
) -> None:
    """Attach ``new_work`` to the work item that created it through ``work_run``.

    In the call-stack model, the delegated work becomes a true child of its creator.
    ``source_work_id`` records causality, ``parent_id`` places it directly below the source,
    and ``delegated`` marks it as an awaited child. The creator pauses until it terminates.

    The detected source language is inherited unless the new work item already has one. Delegation
    must not fall back to English when it passes through the dispatcher. A missing source is a
    no-op, and an existing ``parent_id`` is never overwritten.
    """
    if source_work_id is None:
        return
    new_work.source_work_id = source_work_id
    data = dict(new_work.data) if isinstance(new_work.data, dict) else {}
    data[DELEGATED_KEY] = True
    source = await get_by_id(source_work_id)
    if source is not None:
        if new_work.goal_id is None:
            new_work.goal_id = source.goal_id
        if new_work.reasoning_effort_override is None:
            new_work.reasoning_effort_override = type_cast(
                ReasoningEffort | None,
                source.reasoning_effort_override,
            )
        source_data = source.data if isinstance(source.data, dict) else {}
        source_language = str(source_data.get("language") or "").strip().lower()
        if "language" not in data and is_supported(source_language):
            data["language"] = source_language
    new_work.data = data
    if getattr(new_work, "parent_id", None) is not None:
        return
    if source is not None:
        new_work.parent_id = source.id  # Direct child of the creator in the call stack.


async def apply_goal_lineage(new_work: Union[WorkCreate, Work]) -> None:
    """Inherit Goal audit lineage from a causal source or parent work item.

    This is deliberately a generic Work creation rule: Goal does not influence routing,
    planning, execution, or collaboration. Explicit lineage always wins.
    """

    if new_work.goal_id is not None:
        return
    related_work_id = new_work.source_work_id or new_work.parent_id
    if related_work_id is None:
        return
    query = select(Work.goal_id).where(Work.id == related_work_id)
    new_work.goal_id = await get_db().scalar(Work.histo_filter(query))


async def apply_calendar_lineage(new_work: Union[WorkCreate, Work]) -> None:
    """Keep planned and delegated calendar work in its background scheduling class."""
    data = dict(new_work.data or {})
    if data.get("calendar_trigger_id") is not None:
        return
    related_work_id = new_work.source_work_id or new_work.parent_id
    if related_work_id is None:
        return
    trigger = await get_db().scalar(select(Work.data["calendar_trigger_id"].as_string()).where(Work.id == related_work_id))
    if trigger is not None:
        new_work.data = {**data, "calendar_trigger_id": trigger}


async def apply_reasoning_effort_lineage(
    new_work: Union[WorkCreate, Work],
) -> None:
    """Inherit a Work-scoped reasoning override from its causal lineage."""

    if new_work.reasoning_effort_override is not None:
        return
    related_work_id = new_work.source_work_id or new_work.parent_id
    if related_work_id is None:
        return
    query = select(Work.reasoning_effort_override).where(Work.id == related_work_id)
    new_work.reasoning_effort_override = type_cast(
        ReasoningEffort | None,
        await get_db().scalar(Work.histo_filter(query)),
    )


async def apply_topic_lineage(
    new_work: Work,
    *,
    db: AsyncSession | None = None,
) -> None:
    """Copy Topic/contact scope from a causal Work during child creation."""

    if new_work.topic_id is not None and new_work.contact_memory_item_id is not None:
        return
    session = db or get_db()
    seen: set[UUID] = set()
    for related_work_id in (new_work.parent_id, new_work.source_work_id):
        if related_work_id is None or related_work_id in seen:
            continue
        seen.add(related_work_id)
        related = await session.scalar(
            Work.histo_filter(select(Work).where(Work.id == related_work_id))
        )
        if related is None:
            continue
        if new_work.topic_id is None:
            new_work.topic_id = related.topic_id
        if new_work.contact_memory_item_id is None:
            new_work.contact_memory_item_id = related.contact_memory_item_id
        topic_id = type_cast(UUID | None, new_work.topic_id)
        contact_id = type_cast(UUID | None, new_work.contact_memory_item_id)
        if topic_id is not None and contact_id is not None:
            return


async def pause_tree(work_id: UUID, *, actor_agent_id: int | None = None) -> Optional[Work]:
    """Pause a work item and all unfinished descendants."""
    return await _set_tree_paused(work_id, paused=True, actor_agent_id=actor_agent_id)


async def resume_tree(work_id: UUID, *, actor_agent_id: int | None = None) -> Optional[Work]:
    """Resume a work item and all unfinished descendants without changing their phase."""
    return await _set_tree_paused(work_id, paused=False, actor_agent_id=actor_agent_id)


async def resume_or_retry(work: Work, *, actor_agent_id: int | None = None) -> tuple[Work | None, Literal["resumed", "retried", "unchanged"]]:
    """Continue a work item whose row the caller has already locked."""
    reasons = pause_reasons(work)
    hold = _agent_pause_reason(actor_agent_id, work.id) if actor_agent_id is not None else None
    can_release = hold in reasons if hold is not None else is_held_by_user(work) or (work.paused and not reasons)
    if work.status not in _TERMINAL_STATUSES and can_release:
        return await resume_tree(work.id, actor_agent_id=actor_agent_id), "resumed"
    # Historical ERROR rows do not reliably distinguish failed execution from
    # explicitly stopped work. The agent-side command only resumes its hold.
    if actor_agent_id is not None:
        return work, "unchanged"
    if work.lease_token is None and (work.status == WorkStatus.ERROR or can_retry_blocked(work)):
        return await retry(work.id, work.revision), "retried"
    return work, "unchanged"


async def preempt_running_agent_work_items(
    agent_id: Optional[int],
    *,
    exclude_work_id: UUID | None = None,
) -> list[UUID]:
    """Interrupt an agent's in-flight actions to prioritize a manual RUN.

    Interrupted work_items remain active and restartable. EXEC returns to DISPATCH for a clean replay,
    while DISPATCH and PLAN remain at their current resume phase.
    """
    if agent_id is None:
        return []

    from app.work import scheduler

    db = get_db()
    preempted: list[UUID] = []
    changed: list[Work] = []
    running_ids = set(
        scheduler.running_work_ids_for_agent(agent_id, exclude_work_id=exclude_work_id)
    )
    now = datetime.now(timezone.utc)
    remote_query = select(Work.id).where(
        Work.agent_id == agent_id,
        Work.lease_token.is_not(None),
        Work.lease_expires_at > now,
        Work.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
    )
    if exclude_work_id is not None:
        remote_query = remote_query.where(Work.id != exclude_work_id)
    running_ids.update((await db.scalars(Work.histo_filter(remote_query))).all())

    # Competing manual runs can preempt the same action. Lock and refresh
    # each claim on its own so tree commands can lock their rows independently.
    for running_work_id in sorted(running_ids):
        work = await get_by_id(running_work_id, for_update=True)
        if (work is not None and work.agent_id == agent_id
                and work.lease_owner != NATIVE_TEXT_LEASE_OWNER
                and work.status not in _TERMINAL_STATUSES and not work.cancel_requested):
            before = (work.status, work.cancel_requested)
            live_lease = (work.lease_token is not None
                          and (work.lease_expires_at is None or work.lease_expires_at > datetime.now(timezone.utc)))
            if scheduler.cancel(work.id) or live_lease:
                if live_lease:
                    work.cancel_requested = True
                preempted.append(work.id)
                if work.status == WorkStatus.EXEC:
                    transition(work, WorkEvent.INTERRUPT_EXECUTION)
                    transition(work, WorkEvent.ROUTE_TO_EXECUTION)
                if (work.status, work.cancel_requested) != before:
                    changed.append(work)
        await db.commit()
    for work in changed:
        await db.refresh(work)
        await websocket.emit(
            "work",
            "update",
            WorkSchema.model_validate(work).model_dump(mode="json"),
            None,
        )
    return preempted


async def _set_tree_paused(work_id: UUID, *, paused: bool, actor_agent_id: int | None) -> Optional[Work]:
    db = get_db()
    root = await get_by_id(work_id, for_update=True)
    if root is None:
        return None

    work_items = await _collect_locked_control_tree(root)
    if any(work.lease_owner == NATIVE_TEXT_LEASE_OWNER for work in work_items):
        raise WorkEditConflict(await tr("work_api.errors.action_running"))
    changed: list[Work] = []
    hold = _agent_pause_reason(actor_agent_id, root.id) if actor_agent_id is not None else PAUSE_USER
    for work in work_items:
        if paused and work.status in _TERMINAL_STATUSES:
            continue
        before = (work.paused, tuple(pause_reasons(work)), work.status)
        if paused:
            suspend(work, hold)
            _interrupt_running_action(work)
        else:
            if actor_agent_id is None:
                _write_reasons(work, [reason for reason in pause_reasons(work) if not _is_manual_pause(reason)])
            else:
                release(work, hold)
            # If a plan child completed during a human hold, also clear the plan reason. The
            # parent-resume callback was intentionally skipped during the hold.
            if not is_held_by_user(work) and _plan_current_child_is_terminal(work, work_items):
                release(work, PAUSE_PLAN)
        if (work.paused, tuple(pause_reasons(work)), work.status) != before:
            changed.append(work)

    if changed:
        await db.commit()
        # Reload server-generated timestamps and revisions in one read before
        # publishing, retaining per-row optimistic write checks above.
        await db.execute(select(Work).where(Work.id.in_([work.id for work in changed]))
            .execution_options(populate_existing=True))
        for work in changed:
            await websocket.emit(
                "work",
                "update",
                WorkSchema.model_validate(work).model_dump(mode="json"),
                None,
            )
    return root


async def _collect_locked_control_tree(root: Work) -> list[Work]:
    # The root is already locked. Peer admission locks its source until the child commits.
    # A traversal blocked on that source can miss the new child in its original snapshot.
    # Take a fresh snapshot after locking the visible descendants and stop once none are new.
    seen: set[UUID] = set()
    while True:
        current: set[UUID] = set()
        work_items = await _collect_tree(root, current, for_update=True)
        if current.issubset(seen):
            return work_items
        seen.update(current)


async def _collect_tree(work: Work, seen: set[UUID], *, for_update: bool = False) -> list[Work]:
    if work.id in seen:
        return []
    # UNION terminates safely even on a corrupt cyclic parent graph. Deleted
    # nodes remain traversal boundaries, as in get_children().
    descendants = select(Work.id, Work.parent_id).where(
        Work.parent_id == work.id, Work.deleted_at.is_(None), Work.id.not_in(seen),
    ).cte("work_descendants", recursive=True)
    descendants = descendants.union(select(Work.id, Work.parent_id).join(
        descendants, Work.parent_id == descendants.c.id,
    ).where(Work.deleted_at.is_(None), Work.id.not_in(seen)))
    query = select(Work).where(Work.id.in_(select(descendants.c.id))).order_by(Work.created_at.asc(), Work.id.asc())
    if for_update:
        query = query.with_for_update(key_share=True).execution_options(populate_existing=True)
    records = await get_db().scalars(query)
    children: dict[UUID, list[Work]] = {}
    for record in records:
        if record.parent_id is not None:
            children.setdefault(record.parent_id, []).append(record)
    work_items: list[Work] = []
    pending = [work]
    while pending:
        current = pending.pop()
        if current.id in seen:
            continue
        seen.add(current.id)
        work_items.append(current)
        pending.extend(reversed(children.get(current.id, [])))
    return work_items


def _interrupt_running_action(work: Work) -> bool:
    """Interrupt the in-flight scheduler action of a work item being paused.

    The scheduler checks ``paused`` only before starting a step. Without cancellation, an
    existing dispatch, execution, or plan action would continue. Interrupted execution returns
    from EXEC to DISPATCH, while CREATE, DISPATCH, and PLAN remain directly resumable. Return
    whether the work item status changed.
    """
    from app.work import scheduler

    cancelled_locally = scheduler.cancel(work.id)
    if not cancelled_locally and work.lease_token is None:
        return False
    if not cancelled_locally:
        work.cancel_requested = True
    if work.status == WorkStatus.EXEC:
        transition(work, WorkEvent.INTERRUPT_EXECUTION)
        transition(work, WorkEvent.ROUTE_TO_EXECUTION)
        return True
    return False


def _plan_current_child_is_terminal(work: Work, tree: Sequence[Work]) -> bool:
    if not work.plan or not is_paused_for(work, PAUSE_PLAN):
        return False
    cursor = int(work.plan.get("cursor", 0) or 0)
    for child in tree:
        if child.parent_id != work.id:
            continue
        data = child.data if isinstance(child.data, dict) else {}
        try:
            step = int(data.get("plan_step", -1))
        except (TypeError, ValueError):
            step = -1
        if step != cursor:
            continue
        return child.status in _TERMINAL_STATUSES
    return False


async def delete(work_id: UUID) -> bool:
    """Stop and soft-delete a work item and its eligible subtree.

    Explicit deletion is authoritative even for an active Work. Every selected work item is first
    force-terminated so its scheduler lease and claimed attempt become durably unusable; only
    then is the same-agent subtree hidden in child-before-parent order.
    """
    db = get_db()
    work = await get_by_id(work_id)
    if not work:
        return False

    deletion_order, terminalized = await _prepare_tree_for_deletion(work, set())
    deleted_ids: list[UUID] = []
    for prepared in deletion_order:
        # Explicit deletion also releases stale retention markers. Live Goal cycles were
        # already closed under their normal locks by ``force_terminate`` above.
        for reason in retention_reasons(prepared):
            release_retention(prepared, reason)
        prepared.soft_delete()
        deleted_ids.append(prepared.id)
    await db.commit()

    # Resume external parents and coordination waits only after every selected work item is safely
    # hidden. Observer failures must not turn a completed deletion back into an HTTP failure.
    await _notify_force_terminated_deletions(terminalized)

    # LLM traces are accounting records: retain every row and every token/cost counter, but do
    # not leave their live status attached to a work item that is no longer in the active view.
    try:
        from app.llm import llm_call_service

        await llm_call_service.cancel_running_calls_for_work_items(deleted_ids)
    except Exception:
        # Deletion is already durable. The periodic reconciler observes Work.deleted_at and is
        # the crash-safe fallback if this immediate projection update cannot be committed.
        logger.exception(
            "Work deletion could not immediately reconcile running LLM calls work={}",
            work_id,
        )

    # Emit events in actual deletion order: children before parent.
    for deleted in deletion_order:
        await websocket.emit("work", "delete", {"id": str(deleted.id), "agent_id": deleted.agent_id}, None)

    return True


async def _prepare_tree_for_deletion(
    work: Work,
    seen: set[UUID],
) -> tuple[list[Work], list[Work]]:
    """Force-terminate and collect a subtree in child-before-parent deletion order.

    Agent boundaries preserve work delegated to another agent, so traversal does not enter a
    subtree owned by someone else. That child can still be deleted explicitly.
    """
    if work.id in seen:
        return [], []
    seen.add(work.id)

    was_active = work.status not in _TERMINAL_STATUSES
    needs_termination = (
        was_active
        or work.lease_token is not None
        or bool(retention_reasons(work))
    )
    prepared = work
    terminalized: list[Work] = []
    if needs_termination:
        refreshed = await force_terminate(
            work.id,
            None,
            notify_terminal=False,
        )
        if refreshed is None:
            return [], []
        prepared = refreshed
        if was_active:
            terminalized.append(prepared)

    deletion_order: list[Work] = []
    for child in await get_children(prepared.id):
        if child.agent_id != prepared.agent_id:
            continue  # Preserve a subtree owned by another agent.
        child_order, child_terminalized = await _prepare_tree_for_deletion(child, seen)
        deletion_order.extend(child_order)
        terminalized.extend(child_terminalized)

    deletion_order.append(prepared)
    return deletion_order, terminalized


async def _notify_force_terminated_deletions(work_items: Sequence[Work]) -> None:
    """Apply terminal coordination effects after deletion without weakening durability."""

    if not work_items:
        return
    from app.agent import handle_terminal_work
    from app.work.agent_adapter import as_agent_work

    for work in work_items:
        try:
            await handle_terminal_work(as_agent_work(work))
        except Exception:
            logger.exception(
                "Terminal observers failed after active Work deletion work={}",
                work.id,
            )


async def restore(
    work_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> Optional[Work]:
    """Restore a deleted work."""
    db = get_db()
    query = select(Work).where(Work.id == work_id)
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    result = await db.execute(query)
    work = result.scalar_one_or_none()

    if not work:
        return None

    work.restore()
    await db.commit()
    await db.refresh(work)

    # Emit a global WebSocket event.
    await websocket.emit("work", "restore", WorkSchema.model_validate(work).model_dump(mode="json"), None)

    return work


async def cleanup_all(
    *,
    agent_ids: Collection[int] | None = None,
) -> None:
    """Permanently delete processed work_items without touching active work items."""
    db = get_db()
    query = (
        select(Work)
        .where(Work.status == WorkStatus.SUCCESS)
        .execution_options(include_historized=True)
    )
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    processed = list(
        (
            await db.scalars(query)
        ).all()
    )
    purge_ids = [work.id for work in processed if not retention_reasons(work)]
    if purge_ids:
        root = aliased(Work)
        children = WorkAttempt.data["native_plan_publication"]["children"]
        # A published leaf can only finish after its receipt exists. A native root
        # cannot return to PLAN after termination, so the DELETE snapshot suffices.
        used_by_active_plan = (
            _native_plan_publication_query()
            .join(root, root.id == WorkAttempt.work_id)
            .where(
                root.id == Work.parent_id,
                root.parent_id.is_(None),
                root.status == WorkStatus.PLAN,
                root.lease_owner == NATIVE_TEXT_LEASE_OWNER,
                root.plan.is_not(None),
                root.deleted_at.is_(None),
                children.contains(func.jsonb_build_array(Work.id)),
            )
            .correlate(Work)
            .exists()
        )
        await db.execute(sa_delete(Work).where(
            Work.id.in_(purge_ids),
            Work.status == WorkStatus.SUCCESS,
            ~used_by_active_plan,
        ))
    await db.commit()

    # Notify clients so they refresh their work list.
    await websocket.emit("work", "cleanup", {}, None)


def _apply_search(query: Select[Any], search: Optional[str]) -> Select[Any]:
    terms = [term.strip() for term in (search or "").split() if term.strip()]
    if not terms:
        return query

    query = query.outerjoin(Agent, Work.agent_id == Agent.id)
    for term in terms:
        pattern = f"%{term}%"
        query = query.where(
            or_(
                Work.label.ilike(pattern),
                Work.objective.ilike(pattern),
                Work.feedback.ilike(pattern),
                Work.message_platform.ilike(pattern),
                Work.message_group_id.ilike(pattern),
                cast(Work.requester_agent_id, String).ilike(pattern),
                cast(Work.status, String).ilike(pattern),
                cast(Work.data, String).ilike(pattern),
                cast(Work.dispatch_result, String).ilike(pattern),
                cast(Work.execution_result, String).ilike(pattern),
                cast(Work.messages, String).ilike(pattern),
                Agent.first_name.ilike(pattern),
                Agent.last_name.ilike(pattern),
                Agent.code.ilike(pattern),
                Agent.job_title.ilike(pattern),
            )
        )
    return query


def _apply_recent_date_range(
    query: Select[Any],
    date_from: Optional[date],
    date_to: Optional[date],
) -> Select[Any]:
    if date_from is not None:
        query = query.where(
            Work.created_at >= datetime.combine(date_from, time.min, tzinfo=timezone.utc)
        )
    if date_to is not None:
        exclusive_end = datetime.combine(date_to + timedelta(days=1), time.min, tzinfo=timezone.utc)
        query = query.where(Work.created_at < exclusive_end)
    return query


def _apply_active_filter(
    query: Select[Any],
    active: bool | None,
) -> Select[Any]:
    if active is None:
        return query
    is_active = Work.status.not_in(_TERMINAL_STATUSES) & Work.paused.is_(False)
    return query.where(is_active if active else ~is_active)


def _apply_monitoring_state_filter(
    query: Select[Any],
    *,
    errors_only: bool,
    paused_only: bool,
) -> Select[Any]:
    if errors_only:
        query = query.where(Work.status == WorkStatus.ERROR, Work.data.contains({"plan_skipped": True}).is_not(True))
    if paused_only:
        query = query.where(
            Work.status.not_in(_TERMINAL_STATUSES),
            Work.paused.is_(True),
        )
    return query


async def get_recent(
    skip: int = 0,
    limit: int = 15,
    agent_id: Optional[int] = None,
    goal_id: UUID | None = None,
    topic_id: UUID | None = None,
    search: Optional[str] = None,
    errors_only: bool = False,
    paused_only: bool = False,
    active: bool | None = None,
    date_from: Optional[date] = None,
    date_to: Optional[date] = None,
    agent_ids: Collection[int] | None = None,
) -> Sequence[Work]:
    """Return work_items from newest to oldest by creation date."""
    db = get_db()
    query = (
        select(Work)
        .order_by(Work.created_at.desc(), Work.id.desc())
    )
    if agent_id is not None:
        query = query.where(Work.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Work.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Work.topic_id == topic_id)
    query = _apply_monitoring_state_filter(
        query,
        errors_only=errors_only,
        paused_only=paused_only,
    )
    query = _apply_active_filter(query, active)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = query.offset(skip).limit(limit)
    query = Work.histo_filter(query)
    result = await db.execute(query)
    return result.scalars().all()


async def count_recent(
    agent_id: Optional[int] = None,
    goal_id: UUID | None = None,
    topic_id: UUID | None = None,
    search: Optional[str] = None,
    errors_only: bool = False,
    paused_only: bool = False,
    active: bool | None = None,
    date_from: Optional[date] = None,
    date_to: Optional[date] = None,
    agent_ids: Collection[int] | None = None,
) -> int:
    """Count work_items matching the paginated monitoring projection."""
    query = select(func.count(Work.id))
    if agent_id is not None:
        query = query.where(Work.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Work.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Work.topic_id == topic_id)
    query = _apply_monitoring_state_filter(
        query,
        errors_only=errors_only,
        paused_only=paused_only,
    )
    query = _apply_active_filter(query, active)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = Work.histo_filter(query)
    return int(await get_db().scalar(query) or 0)


async def summarize_recent(
    agent_id: Optional[int] = None,
    goal_id: UUID | None = None,
    topic_id: UUID | None = None,
    search: Optional[str] = None,
    date_from: Optional[date] = None,
    date_to: Optional[date] = None,
    agent_ids: Collection[int] | None = None,
    errors_only: bool = False,
    paused_only: bool = False,
    active: bool | None = None,
) -> tuple[int, WorkOverview]:
    """Return the page total and overview together, retaining global status totals."""
    db = get_db()
    non_terminal = Work.status.not_in(_TERMINAL_STATUSES)
    state_filter = _apply_active_filter(_apply_monitoring_state_filter(select(Work.id),
        errors_only=errors_only, paused_only=paused_only), active).whereclause
    total_count = func.count(Work.id)
    query = select(
        total_count.filter(state_filter) if state_filter is not None else total_count,
        func.count(Work.id).filter(non_terminal, Work.paused.is_(False)),
        func.count(Work.id).filter(Work.status == WorkStatus.SUCCESS),
        func.count(Work.id).filter(non_terminal, Work.paused.is_(True)),
        func.count(Work.id).filter(Work.status == WorkStatus.ERROR, Work.data.contains({"plan_skipped": True}).is_not(True)),
    )
    if agent_id is not None:
        query = query.where(Work.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Work.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Work.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Work.topic_id == topic_id)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = Work.histo_filter(query)
    result = await db.execute(query)
    total, running, completed, paused, errors = result.one()
    return int(total), WorkOverview(
        running=int(running),
        completed=int(completed),
        paused=int(paused),
        errors=int(errors),
    )
