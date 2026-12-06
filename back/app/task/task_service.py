"""
Task management service.

Usage:
    >>> from app.task import task_service
    >>> tasks = await task_service.get_all()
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
from app.agent.contracts import ReasoningEffort
from app.agent import AgentManagementScope, prepare_run_retry
from .models import NATIVE_TEXT_LEASE_OWNER, Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from .schemas import TaskChildSummary, TaskUpdate, TaskCreate, Task as TaskSchema, TaskOverview
from .workflow import TaskEvent, can_retry_blocked, transition
from ..agent.models import Agent

_TERMINAL_STATUSES = (TaskStatus.SUCCESS, TaskStatus.ERROR)
_ACTIVE_STATUSES = (
    TaskStatus.DISPATCH,
    TaskStatus.EXEC,
    TaskStatus.PLAN,
)

# Unified suspension model
# A suspended task has ``paused=True`` regardless of the reason, while ``status`` remains the
# resume phase. The scheduler only checks ``paused``. Additive reasons in
# ``data['pause_reasons']`` identify who can resume the task: ``user`` requires a human action,
# while other reasons clear automatically when their dependency resolves. A task can combine a
# user hold with one or more automatic reasons.
PAUSE_USER = "user"        # Human hold cleared by resume_tree.
PAUSE_AWAIT = "await"      # Waiting for a peer response.
PAUSE_PLAN = "plan"        # Waiting for a plan child task.
PAUSE_CLARIFY = "clarify"  # Waiting for a clarification response.
PAUSE_CHILD = "child"      # Waiting for a delegated child in the call-stack model.
PAUSE_APPROVAL = "approval"  # Waiting for one-operation human authorization.
PAUSE_INPUT = "input"  # The current execution awaits domain-owned input.
_AUTO_PAUSE_REASONS = (PAUSE_AWAIT, PAUSE_PLAN, PAUSE_CLARIFY, PAUSE_CHILD, PAUSE_APPROVAL, PAUSE_INPUT)

# Marker on a child created through ``task_run``. Its creator waits with the ``child`` pause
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
    """Register the Conversation proof and stop for a queued Task under its row lock."""
    global _queued_chat_force_stop
    _queued_chat_force_stop = handler


class TaskConflictError(RuntimeError):
    """Domain or concurrency conflict while applying a task command."""


class TaskRevisionConflict(TaskConflictError):
    """The client edited a revision that is no longer current."""


class TaskEditConflict(TaskConflictError):
    """An immutable execution field was changed after the task started."""


def pause_reasons(task: Task) -> list[str]:
    data: dict[str, Any] = task.data if isinstance(task.data, dict) else {}
    raw: Any = data.get("pause_reasons")
    if not isinstance(raw, list):
        return []
    return [str(r) for r in type_cast(list[Any], raw)]


def is_paused_for(task: Task, reason: str) -> bool:
    return reason in pause_reasons(task)


def is_held_by_user(task: Task) -> bool:
    return PAUSE_USER in pause_reasons(task)


def has_terminal_outcome(task: Task) -> bool:
    """An execution error remains provisional until its claim is settled."""
    return task.status == TaskStatus.SUCCESS or (
        task.status == TaskStatus.ERROR and task.lease_token is None
    )


def _write_reasons(task: Task, reasons: list[str]) -> None:
    data = dict(task.data) if isinstance(task.data, dict) else {}
    if reasons:
        data["pause_reasons"] = reasons
    else:
        data.pop("pause_reasons", None)
    # Do not materialize an empty dictionary. Preserving ``data=None`` allows callers such as
    # ``_message_origin_room_id`` to fall back to ``message_group_id``.
    task.data = data or None
    task.paused = bool(reasons)


def suspend(task: Task, reason: str) -> None:
    """Add a pause reason; ``status`` must already identify the resume phase."""
    reasons = pause_reasons(task)
    if reason not in reasons:
        reasons.append(reason)
    _write_reasons(task, reasons)


def release(task: Task, reason: str) -> bool:
    """Remove a reason and return whether another reason still keeps the task paused."""
    _write_reasons(task, [r for r in pause_reasons(task) if r != reason])
    return task.paused


def clear_pauses(task: Task) -> None:
    """Clear every pause reason after completion, cancellation, or manual restart."""
    _write_reasons(task, [])


def retention_reasons(task: Task) -> list[str]:
    """Return durable reasons that temporarily forbid Task deletion or purging."""

    data: dict[str, Any] = task.data if isinstance(task.data, dict) else {}
    raw: Any = data.get(RETENTION_KEY)
    if not isinstance(raw, list):
        return []
    return [str(reason) for reason in type_cast(list[Any], raw)]


def retain(task: Task, reason: str) -> None:
    """Keep a Task available while another subsystem still needs its result."""

    reasons = retention_reasons(task)
    if reason not in reasons:
        reasons.append(reason)
    data = dict(task.data) if isinstance(task.data, dict) else {}
    data[RETENTION_KEY] = reasons
    task.data = data


def release_retention(task: Task, reason: str) -> None:
    """Release one retention reason without disturbing unrelated Task metadata."""

    reasons = [value for value in retention_reasons(task) if value != reason]
    data = dict(task.data) if isinstance(task.data, dict) else {}
    if reasons:
        data[RETENTION_KEY] = reasons
    else:
        data.pop(RETENTION_KEY, None)
    task.data = data or None


async def get_all(
    skip: int = 0,
    limit: int = 50,
    agent_id: Optional[int] = None,
    goal_id: UUID | None = None,
    agent_ids: Collection[int] | None = None,
) -> Sequence[Task]:
    """Return all tasks that have not been deleted."""
    db = get_db()
    query = (
        select(Task)
        .order_by(Task.updated_at.desc())
        .offset(skip)
        .limit(limit)
    )
    if agent_id is not None:
        query = query.where(Task.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Task.goal_id == goal_id)
    query = Task.histo_filter(query)
    result = await db.execute(query)
    return result.scalars().all()


async def get_active(
    limit: int = 10,
    *,
    agent_ids: Collection[int] | None = None,
) -> Sequence[Task]:
    """Return non-paused tasks that are actively being processed, newest first."""
    db = get_db()
    query = (
        select(Task)
        .where(Task.status.in_(_ACTIVE_STATUSES), Task.paused.is_(False))
        .order_by(Task.updated_at.desc(), Task.id.desc())
        .limit(limit)
    )
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    result = await db.execute(Task.histo_filter(query))
    return result.scalars().all()


async def get_by_id(task_id: UUID, *, for_update: bool = False) -> Optional[Task]:
    """Return a task by ID."""
    db = get_db()
    query = (
        select(Task)
        .options(selectinload(Task.agent).selectinload(Agent.title))
        .options(selectinload(Task.requester_agent).selectinload(Agent.title))
        .where(Task.id == task_id)
    )
    if for_update:
        query = query.with_for_update(of=Task, key_share=True).execution_options(populate_existing=True)
    result = await db.execute(query)
    return result.scalar_one_or_none()


async def _get_by_id_for_update(
    task_id: UUID, *, refresh: bool = False, scope: AgentManagementScope | None = None,
) -> Optional[Task]:
    """Load and lock a task for a transactional HTTP command."""

    db = get_db()
    query = select(Task).where(Task.id == task_id).with_for_update()
    if scope is not None:
        agent_ids = scope.agent_ids
        query = query.where(Task.agent_id.is_not(None) if agent_ids is None else Task.agent_id.in_(agent_ids))
    if refresh:
        query = query.execution_options(populate_existing=True)
    return await db.scalar(Task.histo_filter(query))


async def get_children(parent_id: UUID, *, refresh: bool = False) -> Sequence[Task]:
    """Return a task's children in creation order."""
    db = get_db()
    query = (
        select(Task)
        .where(Task.parent_id == parent_id)
        .order_by(Task.created_at.asc(), Task.id.asc())
    )
    query = Task.histo_filter(query)
    if refresh:
        query = query.execution_options(populate_existing=True)
    result = await db.execute(query)
    return result.scalars().all()


async def get_child_summaries(
    parent_id: UUID, scope: Collection[int] | None,
) -> list[TaskChildSummary] | None:
    """Return readable children, or None when the parent is missing or outside scope."""
    db = get_db()
    readable = Task.agent_id.is_not(None) if scope is None else Task.agent_id.in_(scope)
    parent = await db.scalar(Task.histo_filter(select(Task.id).where(Task.id == parent_id, readable)))
    if parent is None:
        return None

    # Read the display metadata without transferring full execution checkpoints.
    keys = ("plan_step", "pause_reasons", "awaiting_reply", "resolves_await", "plan_skipped", "objective_blocker")
    data = func.jsonb_build_object(
        *(argument for key in keys for argument in (key, Task.data[key])), type_=JSONB,
    ).label("data")
    query = select(
        Task.id, Task.revision, Task.label, Task.objective, Task.status,
        Task.paused, Task.cost, Task.updated_at, data,
    ).where(Task.parent_id == parent_id, readable).order_by(Task.created_at.asc(), Task.id.asc())
    rows = (await db.execute(Task.histo_filter(query))).mappings()
    return [TaskChildSummary.model_validate(row) for row in rows]


def build(task_data: TaskCreate) -> Task:
    """Construct a Task with the same normalization used by every creation path."""

    messages = task_data.messages
    data = task_data.model_dump(exclude={"messages"})
    new_task = Task(**data)
    # Preserve the admitted demand when a later amendment replaces the objective.
    # This server-owned field cannot be supplied or patched through TaskUpdate.
    task_metadata = dict(new_task.data or {})
    task_metadata.pop("objective_blocker", None)
    task_metadata["_original_demand"] = new_task.objective or ""
    new_task.data = task_metadata
    if messages is not None:
        new_task.messages = messages
    # A task created as paused without an explicit reason is a human hold. Materialize the
    # ``user`` reason so it can be resumed safely. Explicit internal pause reasons are preserved.
    if new_task.paused and not pause_reasons(new_task):
        suspend(new_task, PAUSE_USER)
    return new_task


async def require_peer_task_access(task: Task) -> None:
    """Check agent origins even when a delegated Task inherits a human requester."""
    if task.agent_id is None:
        return
    from app.agent import require_peer_interaction

    if task.requester_agent_id is not None:
        await require_peer_interaction(task.agent_id, task.requester_agent_id)
    origins = {identity for identity in (task.parent_id, task.source_task_id) if identity is not None}
    if origins:
        for agent_id in await get_db().scalars(select(Task.agent_id).where(Task.id.in_(origins))
            .execution_options(include_historized=True)):
            if agent_id is not None:
                await require_peer_interaction(task.agent_id, agent_id)


def _native_plan_publication_query() -> Select[tuple[UUID]]:
    receipt = TaskAttempt.data["native_plan_publication"]
    evidence = receipt["evidence"]
    identity = TaskAttempt.data["agent_run"]
    return select(TaskAttempt.id).where(
        TaskAttempt.worker_id == NATIVE_TEXT_LEASE_OWNER,
        TaskAttempt.phase == TaskStatus.PLAN.value,
        TaskAttempt.status == TaskAttemptStatus.SUCCESS.value,
        TaskAttempt.finished_at.is_not(None),
        receipt["schema_version"].as_string() == _NATIVE_PLAN_PUBLICATION_VERSION,
        evidence["task_id"].as_string() == cast(TaskAttempt.task_id, String),
        evidence["attempt_id"].as_string() == cast(TaskAttempt.id, String),
        evidence["lease_token"].as_string() == cast(TaskAttempt.lease_token, String),
        identity["task_step"].as_string() == "planning",
        identity["request_run_id"].as_string() == evidence["run_id"].as_string(),
        identity["planning_inference_id"].as_string() == evidence["inference_id"].as_string(),
    )


async def belongs_to_native_plan(task: Task) -> bool:
    """Read the immutable publication receipt from the native planner's completed attempt."""
    if task.lease_owner != NATIVE_TEXT_LEASE_OWNER:
        return False
    root_id = task.parent_id or task.id
    publication = _native_plan_publication_query().where(TaskAttempt.task_id == root_id)
    if task.parent_id is None:
        if task.plan is None:
            return False
    else:
        step = task.data.get("plan_step") if isinstance(task.data, dict) else None
        # PostgreSQL JSON array indices use signed 32-bit integers.
        if type(step) is not int or not 0 <= step < 2**31:
            return False
        children = TaskAttempt.data["native_plan_publication"]["children"]
        publication = publication.where(children[step].as_string() == str(task.id))
    return bool(await get_db().scalar(select(publication.exists())))


async def _owns_unpublished_native_plan(task: Task) -> bool:
    if (
        task.lease_owner != NATIVE_TEXT_LEASE_OWNER
        or task.parent_id is not None
        or task.plan is not None
        or task.status not in (TaskStatus.PLAN, TaskStatus.ERROR)
    ):
        return False
    # Force termination already holds the Task row. The native planner locks it
    # before writing the attempt, so the latest attempt is stable here.
    attempt = await get_db().scalar(
        select(TaskAttempt).where(TaskAttempt.task_id == task.id)
        .order_by(TaskAttempt.attempt_number.desc()).limit(1)
        .execution_options(populate_existing=True)
    )
    if (
        attempt is None
        or attempt.attempt_number != task.attempt_count
        or attempt.worker_id != NATIVE_TEXT_LEASE_OWNER
        or attempt.phase != TaskStatus.PLAN.value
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
        or identity.get("task_step") != "planning"
        or identity.get("driver_code") != "internal"
        or identity.get("task_id") != str(task.id)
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

    task_identity = (task.data or {}).get("_agent_run_identity")
    if task.lease_token is not None:
        return (
            (task.status == TaskStatus.PLAN or task.cancel_requested)
            and task.lease_token == attempt.lease_token
            and task.lease_expires_at is not None
            and attempt.status == TaskAttemptStatus.CLAIMED.value
            and attempt.finished_at is None
            and task_identity == identity
        )
    # A native stop or expiry can clear the live identity. Its closed attempt
    # still records ownership, including on repeated force termination.
    return (
        task.status == TaskStatus.ERROR
        and task.lease_expires_at is None
        and attempt.status in (TaskAttemptStatus.ERROR.value, TaskAttemptStatus.CANCELLED.value)
        and attempt.finished_at is not None
        and (task_identity is None or task_identity == identity)
    )


async def apply_requester_lineage(task: Task) -> None:
    """Authorize the peer origin, then freeze the trusted human requester."""

    await require_peer_task_access(task)
    origins = {identity for identity in (task.parent_id, task.source_task_id) if identity is not None}
    if origins:
        linked = await get_db().scalars(
            # Match the native flat planner's root-before-leaf lock order.
            select(Task).where(Task.id.in_(origins)).order_by(Task.parent_id.is_not(None), Task.id)
            .with_for_update(read=True, of=Task)
            .execution_options(populate_existing=True, include_historized=True)
        )
        for origin in linked:
            if await belongs_to_native_plan(origin):
                raise TaskEditConflict(await tr("task_api.errors.action_running"))
    if task.requester_user_id is not None:
        return
    from core.user import get_current_user_id

    requester_user_id = get_current_user_id()
    for lineage_id in (task.parent_id, task.source_task_id):
        if requester_user_id is not None or lineage_id is None:
            continue
        parent = await get_db().get(Task, lineage_id)
        if parent is not None:
            requester_user_id = parent.requester_user_id or parent.created_by
    task.requester_user_id = requester_user_id


async def publish_created(task: Task) -> None:
    """Publish a Task after its surrounding transaction has committed."""

    await websocket.emit(
        "task",
        "create",
        TaskSchema.model_validate(task).model_dump(mode="json"),
        None,
    )


def submission_identity(agent_id: int | None, idempotency_key: str) -> UUID:
    return uuid5(NAMESPACE_URL, f"galaris:task:{agent_id}:{idempotency_key}")


async def get_submission(agent_id: int, idempotency_key: str) -> Task | None:
    """Observe an admitted invocation even when its caller lost the receipt."""
    return await get_db().scalar(select(Task).where(Task.id == submission_identity(agent_id, idempotency_key))
        .execution_options(include_historized=True))


async def create(task_data: TaskCreate, *, idempotency_key: str | None = None,
                 requester_user_id: int | None = None) -> Task:
    """Create a task."""
    db = get_db()
    submission_id: UUID | None = None
    if idempotency_key is not None:
        submission_id = submission_identity(task_data.agent_id, idempotency_key)
        # Serialize competing submissions, including a replay after creation was
        # committed but its caller did not receive the receipt.
        lock_key = int.from_bytes(submission_id.bytes[:8], "big", signed=True)
        await db.execute(select(func.pg_advisory_xact_lock(lock_key)))
        existing = await db.scalar(
            select(Task).where(Task.id == submission_id)
            .execution_options(include_historized=True)
        )
        if existing is not None:
            await require_peer_task_access(existing)
            await db.commit()
            return existing
    await apply_goal_lineage(task_data)
    await apply_reasoning_effort_lineage(task_data)
    await apply_calendar_lineage(task_data)
    new_task = build(task_data)
    if requester_user_id is not None:
        from core.user import get_user_record
        requester = await get_user_record(requester_user_id)
        if requester is None or not requester.is_active:
            raise PermissionError("An active Task requester is required")
        new_task.requester_user_id = requester_user_id
    if submission_id is not None:
        new_task.id = submission_id
    await apply_requester_lineage(new_task)
    from .execution_scope import initialize_scope
    await initialize_scope(new_task)
    await apply_topic_lineage(new_task, db=db)
    new_task.data = {
        **(new_task.data or {}),
        "language": await current_language(
            (new_task.data or {}).get("language"), user_id=new_task.requester_user_id,
        ),
    }
    db.add(new_task)
    await db.commit()
    await db.refresh(new_task)

    await publish_created(new_task)

    return new_task


async def create_from_messenger(
    task_data: TaskCreate,
    messenger_message_id: UUID,
) -> tuple[Task, bool]:
    """Create the unique Task admitted from one canonical Messenger message.

    The caller serializes on the owning journal row. The database uniqueness constraint remains
    the final cross-process guard, while this lookup makes a crash redelivery an idempotent read.
    Soft-deleted Tasks still count as an applied effect and are deliberately returned.
    """

    db = get_db()
    existing = await db.scalar(
        select(Task)
        .where(Task.messenger_message_id == messenger_message_id)
        .execution_options(include_historized=True)
    )
    if existing is not None:
        return existing, False

    await apply_goal_lineage(task_data)
    new_task = build(task_data)
    new_task.messenger_message_id = messenger_message_id
    from app.messenger import Message, Room, resolve_effective_topic_id

    message = await db.get(Message, messenger_message_id, populate_existing=True)
    if message is not None:
        # Classification can finish while the admission payload is being built.
        # The journal lock owned by the caller makes this projection authoritative.
        new_task.topic_id = resolve_effective_topic_id(
            message.topic_id,
            topic_overridden=message.topic_overridden,
            room_topic_id=await db.scalar(
                select(Room.topic_id).where(Room.id == message.messenger_room_id)
            ),
        )
        new_task.contact_memory_item_id = message.contact_memory_item_id
    new_task.requester_user_id = (
        message.requester_user_id if message is not None else None
    )
    from .execution_scope import initialize_scope
    await initialize_scope(new_task)
    await apply_topic_lineage(new_task, db=db)
    new_task.data = {
        **(new_task.data or {}),
        "language": await current_language(
            (new_task.data or {}).get("language"), user_id=new_task.requester_user_id,
        ),
    }
    db.add(new_task)
    await db.commit()
    await db.refresh(new_task)
    await publish_created(new_task)
    return new_task, True


@asynccontextmanager
async def workflow_operation(task_id: UUID) -> AsyncGenerator[bool]:
    """Admit an inline Tool context using the normal Harness capacity and lease."""
    import asyncio
    from . import scheduler
    task = await _get_by_id_for_update(task_id)
    if task is None or task.ai or not (task.data or {}).get("workflow_operation"):
        raise ValueError("This Task is not a workflow operation context")
    if is_held_by_user(task):
        await get_db().commit()
        yield False
        return
    try:
        token = await scheduler.claim_inline_execution(task_id)
    except scheduler.InlineClaimUnavailable:
        await get_db().commit()
        yield False
        return
    transition(task, TaskEvent.START_EXECUTION)
    await save(task)
    heartbeat = asyncio.create_task(scheduler.maintain_inline_execution(task_id, token))
    try:
        yield True
    finally:
        heartbeat.cancel()
        try:
            await heartbeat
        except asyncio.CancelledError:
            pass


async def suspend_workflow_operation(task_id: UUID) -> None:
    """Await one-operation authorization without leaving a runnable context Task."""
    from . import scheduler
    task = await _get_by_id_for_update(task_id, refresh=True)
    if task is None or task.ai or not (task.data or {}).get("workflow_operation"):
        raise ValueError("This Task is not a workflow operation context")
    token = task.lease_token
    if task.status in {TaskStatus.SUCCESS, TaskStatus.ERROR} or (
        task.status == TaskStatus.DISPATCH and "workflow_operation" in pause_reasons(task)
    ):
        await get_db().commit()
        if token is not None:
            await scheduler.finish_inline_execution(task_id, token)
        return
    transition(task, TaskEvent.INTERRUPT_EXECUTION)
    suspend(task, "workflow_operation")
    await save(task)
    if token is not None:
        await scheduler.finish_inline_execution(task_id, token)
        await get_db().refresh(task)


async def complete_workflow_operation(task_id: UUID, result: dict[str, Any], *, error: str | None = None) -> None:
    """Complete the durable, non-agent Task which owns a workflow Tool context."""
    task = await _get_by_id_for_update(task_id, refresh=True)
    if task is None:
        raise LookupError("Workflow operation Task not found")
    if task.ai or not (task.data or {}).get("workflow_operation"):
        raise ValueError("This Task is not a workflow operation context")
    if task.status in {TaskStatus.SUCCESS, TaskStatus.ERROR}:
        if task.lease_token is not None:
            from . import scheduler
            await get_db().commit()
            await scheduler.finish_inline_execution(task_id, task.lease_token,
                error=error if task.status == TaskStatus.ERROR else None)
            await get_db().refresh(task)
        return
    from app.agent.contracts import ExecutionResult
    import json
    token = task.lease_token
    task.set_execution_result(ExecutionResult(prompt="Workflow Tool operation", result=json.dumps(result, ensure_ascii=False), success=error is None))
    if task.status == TaskStatus.DISPATCH:
        transition(task, TaskEvent.START_EXECUTION)
    transition(task, TaskEvent.EXECUTION_FAILED if error else TaskEvent.EXECUTION_SUCCEEDED)
    clear_pauses(task)
    await save(task)
    if token is not None:
        from . import scheduler
        await scheduler.finish_inline_execution(task_id, token, error=error)
        await get_db().refresh(task)


async def save(task: Task) -> Task:
    """Persist an internal mutation already validated by the engine.

    This is not a generic patch endpoint. Phase transitions must be applied through
    :mod:`app.task.workflow` before calling it.
    """
    saved = await update(task.id, task)
    if saved is None:  # Impossible for an already loaded ORM object.
        raise RuntimeError(f"Task {task.id} could not be persisted.")
    return saved


async def _persist_internal(task: Task) -> Task:
    """Persistence implementation restricted to internal ORM objects."""

    db = get_db()
    task_id = task.id
    try:
        await db.commit()
    except StaleDataError as exc:
        await db.rollback()
        raise TaskRevisionConflict(
            render_prompt(
                await tr("task_api.errors.modified_concurrently"),
                task_id=task_id,
            )
        ) from exc
    await publish_updated(task)
    return task


async def publish_updated(task: Task) -> None:
    """Publish a change already committed by a domain operation."""
    # A checkpoint writer may have deferred the large JSON columns. Load the
    # public event in one async read before serializing it for subscribers.
    await get_db().refresh(task, attribute_names=list(Task.__mapper__.column_attrs.keys()))
    await websocket.emit(
        "task", "update", TaskSchema.model_validate(task).model_dump(mode="json"), None
    )


async def update(
    task_id: UUID, task_update: Union[TaskUpdate, Task]
) -> Optional[Task]:
    """Persist an internal task or apply a restricted human-authored patch.

    FastAPI only builds ``TaskUpdate``. The ``Task`` path is reserved for services that have
    already validated transitions through the state machine.
    """

    if isinstance(task_update, Task):
        if task_update.id != task_id:
            raise ValueError(f"Task ID mismatch: expected {task_id}, got {task_update.id}")
        return await _persist_internal(task_update)

    task = await _get_by_id_for_update(task_id)
    if task is None:
        return None
    if task.revision != task_update.expected_revision:
        raise TaskRevisionConflict(
            render_prompt(
                await tr("task_api.errors.revision_conflict"),
                expected=task_update.expected_revision,
                current=task.revision,
            )
        )

    update_data = task_update.model_dump(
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
        if getattr(task, key) != update_data[key]
    }
    if task.status != TaskStatus.CREATE and changed_immutable:
        raise TaskEditConflict(
            render_prompt(
                await tr("task_api.errors.immutable_fields"),
                fields=", ".join(sorted(changed_immutable)),
            )
        )
    if task.lease_token is not None and update_data:
        if set(update_data) != {"topic_id"}:
            raise TaskEditConflict(await tr("task_api.errors.action_running"))
        # Topic classification is execution-orthogonal. A leased executor may hold an ORM
        # instance at the current revision, so bumping that version here would make its next
        # durable transition stale. Update only this column and leave the execution revision
        # unchanged; every other human-authored field remains forbidden while the lease lives.
        db = get_db()
        await db.execute(
            sa_update(Task)
            .where(Task.id == task.id)
            .values(topic_id=update_data["topic_id"])
            .execution_options(synchronize_session=False)
        )
        await db.commit()
        await db.refresh(task)
        await websocket.emit(
            "task", "update", TaskSchema.model_validate(task).model_dump(mode="json"), None
        )
        return task

    for key, value in update_data.items():
        setattr(task, key, value)
    if "objective" in changed_immutable:
        # A pre-start human edit is a new admission, not a model-authored expansion.
        task.data = {**(task.data or {}), "_original_demand": task.objective or ""}
        from .execution_scope import initialize_scope
        await initialize_scope(task, re_admission=True)
    return await save(task)


async def retry(task_id: UUID, expected_revision: int) -> Optional[Task]:
    """Explicit command to retry failed or blocked work."""

    task = await _get_by_id_for_update(task_id, refresh=True)
    if task is None:
        return None
    if task.lease_owner == NATIVE_TEXT_LEASE_OWNER:
        raise TaskEditConflict(await tr("task_api.errors.action_running"))
    if task.revision != expected_revision:
        raise TaskRevisionConflict(
            render_prompt(
                await tr("task_api.errors.revision_conflict"),
                expected=expected_revision,
                current=task.revision,
            )
        )
    data = dict(task.data) if isinstance(task.data, dict) else {}
    blocked = can_retry_blocked(task)
    if blocked and task.lease_token is not None:
        raise TaskEditConflict(await tr("task_api.errors.action_running"))
    raw_recovery = data.get(_DELIVERY_RECOVERY_DATA_KEY)
    recovery = (
        type_cast(dict[str, Any], raw_recovery)
        if isinstance(raw_recovery, dict)
        else None
    )
    if recovery is not None and str(recovery.get("status") or "") == "ready":
        try:
            child_id = UUID(str(recovery.get("child_task_id") or ""))
        except ValueError as exc:
            raise TaskEditConflict("Invalid delivery-recovery child reference.") from exc
        child = await _get_by_id_for_update(child_id)
        if (
            child is None
            or child.parent_id != task.id
            or child.status not in (TaskStatus.SUCCESS, TaskStatus.ERROR)
        ):
            raise TaskEditConflict(
                "The delivery-only retry is no longer applicable to this Task."
            )
        filename = str(recovery.get("filename") or "").strip()
        destination = str(recovery.get("destination") or "").strip()
        tool_name = str(recovery.get("tool") or "").strip()
        if not filename or not destination or tool_name != "messenger_room_send_file":
            raise TaskEditConflict("The delivery-only retry contract is incomplete.")

        transition(task, TaskEvent.RETRY_PLAN)
        clear_pauses(task)
        suspend(task, PAUSE_PLAN)
        transition(child, TaskEvent.RETRY_DELIVERY)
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
        task.data = data
        task.execution_result = None
        task.feedback = None
        await save(child)
    elif data.get("organization") == "clarify":
        # Explicit retry does not answer the missing intent. Reassess the request
        # rather than bypassing its unanswered question and invoking the executor.
        transition(task, TaskEvent.RETRY_ROUTING)
        task.execution_result = None
        task.feedback = None
    elif task.plan is not None:
        if task.status != TaskStatus.ERROR and not blocked:
            raise TaskEditConflict(render_prompt(
                await tr("task_api.errors.cannot_restart"), status=task.status.value,
            ))
        # Reopen only unfinished plan work; successful item outputs and effect journals
        # remain authoritative. Persist the whole reset in the root's final commit.
        tree = await _collect_tree(task, set())
        locked = list((await get_db().scalars(
            select(Task).where(Task.id.in_([node.id for node in tree]))
            .options(selectinload(Task.agent).selectinload(Agent.title))
            .options(selectinload(Task.requester_agent).selectinload(Agent.title))
            .order_by(Task.id).with_for_update().execution_options(populate_existing=True)
        )).all())
        if any(node.status not in _TERMINAL_STATUSES or node.lease_token is not None for node in locked):
            raise TaskEditConflict(await tr("task_api.errors.action_running"))
        closing_ids: set[UUID] = set()
        for node in locked:
            if node.plan is None:
                continue
            node_plan = dict(node.plan)
            failed_id = str(node_plan.pop("failure_task_id", ""))
            steps = type_cast(list[dict[str, Any]], node_plan.get("steps", []))
            siblings = [child for child in locked if child.parent_id == node.id]
            closing_ids.update(child.id for child in siblings
                if failed_id and 0 <= (index := int((child.data or {}).get("plan_step", -1))) < len(steps)
                and steps[index].get("run_after_failure") is True)
            unfinished = [int((child.data or {}).get("plan_step", 0)) for child in siblings
                          if child.status != TaskStatus.SUCCESS or can_retry_blocked(child) or child.id in closing_ids
                          or str(child.id) == failed_id]
            materialized_steps = {int((child.data or {}).get("plan_step", -1)) for child in siblings}
            unfinished.extend(index for index in range(len(steps)) if index not in materialized_steps)
            node_plan["cursor"] = min(unfinished) if unfinished else len(steps)
            node.plan = node_plan
        for node in locked:
            retry_blocked = can_retry_blocked(node)
            retry_closing = node.status == TaskStatus.SUCCESS and not retry_blocked and node.id in closing_ids
            if node.status == TaskStatus.SUCCESS and not (retry_closing or retry_blocked):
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
            node_data.pop("plan_skipped_after_task_id", None)
            node_data.pop("objective_blocker", None)
            if retry_blocked:
                transition(node, TaskEvent.RETRY_BLOCKED_PLAN if node.plan is not None else TaskEvent.RETRY_BLOCKED)
            else:
                transition(node, TaskEvent.RETRY_CLOSING_ACTION if retry_closing
                           else TaskEvent.RETRY_PLAN if node.plan is not None else TaskEvent.RETRY)
            node.data = node_data
            clear_pauses(node)
            if node.id != task.id:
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
        if "ReasoningDegenerationError" in (task.last_error or "") or (
            task.execution_result or {}
        ).get("metadata", {}).get("reasoning_recovery_exhausted"):
            data["reasoning_recovery_requested"] = True
        data = prepare_run_retry(data)
        data.pop("objective_blocker", None)
        retry_event = TaskEvent.RETRY_BLOCKED if blocked else TaskEvent.RETRY
        if task.status == TaskStatus.ERROR and task.lease_token is None:
            # A failed decomposition has a PLAN attempt even if it never saved a plan.
            latest_phase = await get_db().scalar(
                select(TaskAttempt.phase)
                .where(TaskAttempt.task_id == task.id)
                .order_by(TaskAttempt.attempt_number.desc())
                .limit(1)
            )
            if latest_phase == TaskStatus.PLAN.value:
                retry_event = TaskEvent.RETRY_PLAN
        transition(task, retry_event)
        task.data = data
        task.execution_result = None
        task.feedback = None
    clear_pauses(task)
    if recovery is not None and str(recovery.get("status") or "") == "ready":
        suspend(task, PAUSE_PLAN)
    task.last_error = None
    task.next_attempt_at = None
    task.consecutive_failures = 0
    task.cancel_requested = False
    return await save(task)


async def cancel(task_id: UUID, expected_revision: int, *, scope: AgentManagementScope | None = None) -> Optional[Task]:
    """Explicit terminal cancellation command, represented as a domain error."""

    task = await _get_by_id_for_update(task_id, refresh=True, scope=scope)
    if task is None:
        return None
    if task.revision != expected_revision:
        raise TaskRevisionConflict(
            render_prompt(
                await tr("task_api.errors.revision_conflict"),
                expected=expected_revision,
                current=task.revision,
            )
        )
    await request_cancellation(task)
    return await save(task)


async def request_cancellation(task: Task) -> None:
    """Stage the canonical stop in the current transaction."""
    from app.task import scheduler

    transition(task, TaskEvent.CANCEL)
    scheduler.cancel(task.id)
    task.cancel_requested = task.lease_token is not None
    task.last_error = await tr("task_api.errors.cancelled_by_user")
    task.feedback = task.last_error
    task.next_attempt_at = None
    clear_pauses(task)


async def stop_activity_task(task_id: UUID) -> bool:
    """Stop a workflow-owned Task and confirm any suspended managed actor has stopped."""
    from app.agent import cancel as cancel_agent_run
    from app.agent.facade import retains_authorization_run

    db = get_db()
    task = await _get_by_id_for_update(task_id, refresh=True)
    if task is None:
        await db.commit()
        return True
    if task.status not in _TERMINAL_STATUSES:
        await request_cancellation(task)
        await save(task)

    data = task.data or {}
    local_stopped = task.lease_token is None and task.lease_owner is None
    raw: object = data.get(_AGENT_RUN_CHECKPOINT_DATA_KEY)
    checkpoint = type_cast(dict[str, Any], raw) if isinstance(raw, dict) else {}
    # The network Harness retains a live actor during approval, even after its
    # Task lease and transient agent-run identity have been released.
    driver = checkpoint.get("driver_code")
    if (checkpoint.get("status") != "waiting_for_authorization"
            or not isinstance(driver, str) or not retains_authorization_run(driver)):
        await db.commit()
        return local_stopped
    run_key = str(checkpoint.get("request_run_id") or "")
    if run_key and data.get(_STOPPED_ACTIVITY_RUN_KEY) == run_key:
        await db.commit()
        return local_stopped

    await db.commit()  # Release the Task lock before revoking authority and calling the driver.
    try:
        receipt = await cancel_agent_run(driver, UUID(run_key), task_id=task_id)
    except (RuntimeError, ValueError):
        logger.warning("Could not request stop for the activity's managed actor task={}", task_id)
        return False
    if receipt.state != "confirmed" or receipt.scope != "remote":
        return False

    task = await _get_by_id_for_update(task_id, refresh=True)
    if task is None:
        await db.commit()
        return True
    data = task.data or {}
    matches = task.status in _TERMINAL_STATUSES and data.get(_AGENT_RUN_CHECKPOINT_DATA_KEY) == checkpoint
    stopped = matches and task.lease_token is None and task.lease_owner is None
    if matches and data.get(_STOPPED_ACTIVITY_RUN_KEY) != run_key:
        task.data = {**data, _STOPPED_ACTIVITY_RUN_KEY: run_key}
        await save(task)
    else:
        await db.commit()
    return stopped


async def force_terminate(
    task_id: UUID,
    expected_revision: int | None = None,
    *,
    notify_terminal: bool = True,
) -> Optional[Task]:
    """Make a Task durably terminal without waiting for its current worker.

    A stale revision must never veto an emergency stop. ``expected_revision`` remains
    accepted for existing callers, but is deliberately ignored. Followups run only
    after the stop commits, with bounded waits and independent failure handling.
    """

    from app.goal.facade import (
        close_cycle_for_forced_task,
        enqueue_children_for_forced_task,
        lock_cycle_for_forced_task,
    )
    from app.task import scheduler

    db = get_db()
    task = await db.scalar(Task.histo_filter(
        # Do not conflict with the FK locks held by an unfinished LLM trace.
        select(Task).where(Task.id == task_id).with_for_update(key_share=True)
        .execution_options(populate_existing=True)
    ))
    if task is None:
        return None

    was_terminal = task.status in _TERMINAL_STATUSES
    keep_native_owner = (
        await belongs_to_native_plan(task) or await _owns_unpublished_native_plan(task)
    )
    if (
        not keep_native_owner
        and _queued_chat_force_stop is not None
        and task.lease_owner == NATIVE_TEXT_LEASE_OWNER
        and task.status in (TaskStatus.CREATE, TaskStatus.ERROR)
        and task.attempt_count == 0
        and task.lease_token is None
        and task.lease_expires_at is None
    ):
        keep_native_owner = await _queued_chat_force_stop(task.id)
    reason = await tr("task_api.errors.force_terminated_by_user")
    now = datetime.now(timezone.utc)
    lease_token = task.lease_token

    if not was_terminal:
        transition(task, TaskEvent.FORCE_TERMINATE)
    if lease_token is not None:
        attempt = await db.scalar(
            select(TaskAttempt)
            .where(TaskAttempt.task_id == task.id, TaskAttempt.lease_token == lease_token)
            .with_for_update(key_share=True)
        )
        if attempt is not None and attempt.finished_at is None:
            attempt.status = TaskAttemptStatus.CANCELLED.value
            attempt.finished_at = now
            attempt.retryable = False
            attempt.error = reason
            attempt.data = {**(attempt.data or {}), "force_terminated": True}

    task.lease_token = None
    if not keep_native_owner:
        task.lease_owner = None
    task.lease_expires_at = None
    task.cancel_requested = False
    task.next_attempt_at = None
    if not was_terminal:
        task.last_error = reason
        task.feedback = reason
    clear_pauses(task)

    # Revoke durable execution authority before calling any external lifecycle code.
    await db.commit()
    try:
        scheduler.cancel(task_id)
    except Exception:
        logger.exception("Local cancellation failed after Task force termination task={}", task_id)

    goal_id: UUID | None = None
    async with _force_termination_followup(task, "Goal cycle"):
        # The stop transaction has released the Task lock. Goal cleanup can now
        # retain its usual Goal → cycle → Task order without blocking the stop.
        goal_context = await lock_cycle_for_forced_task(task_id)
        if goal_context is not None:
            await db.refresh(task, with_for_update={"key_share": True})
            if has_terminal_outcome(task):
                goal_id = close_cycle_for_forced_task(
                    goal_context, task_cost=task.cost, finished_at=now,
                )
                await enqueue_children_for_forced_task(goal_context)
                release_retention(task, "goal_judgement")

    if goal_id is not None:
        from app.goal import goal_service

        async with _force_termination_followup(task, "Goal notification"):
            await goal_service.emit_updated(goal_id)
            scheduler.wake()
    async with _force_termination_followup(task, "Task notification"):
        await publish_updated(task)
    if not was_terminal and notify_terminal:
        from app.agent import handle_terminal_task
        from app.task.agent_adapter import as_agent_task

        async with _force_termination_followup(task, "terminal lifecycle"):
            await handle_terminal_task(as_agent_task(task))
    return task


@asynccontextmanager
async def _force_termination_followup(task: Task, operation: str) -> AsyncGenerator[None, None]:
    """A secondary failure cannot undo or misreport an already committed stop."""
    db = get_db()
    task_id = task.id
    try:
        async with asyncio.timeout(_FORCE_TERMINATE_FOLLOWUP_TIMEOUT):
            yield
            await db.commit()
    except Exception:
        await db.rollback()
        logger.exception("{} failed after Task force termination task={}", operation, task_id)
        # Rollback expires ORM objects; keep the response and following consumers usable.
        await db.refresh(task)


async def is_auto_approved(task: Task) -> bool:
    """Historical Task flags never grant permission to dispatch an action.

    Only the common authorization service may consume a current explicit grant.
    Keep this compatibility function while old callers and snapshots are migrated.
    """
    return False


ApprovalAction = Literal["auto", "deny_agent", "ask"]


async def approval_action(task: Task) -> ApprovalAction:
    """Legacy wire hint; actual authority belongs to the common action service."""
    return "ask"


async def apply_source_lineage(
    new_task: Union[TaskCreate, Task], source_task_id: Optional[UUID]
) -> None:
    """Attach ``new_task`` to the task that created it through ``task_run``.

    In the call-stack model, the delegated task becomes a true child of its creator.
    ``source_task_id`` records causality, ``parent_id`` places it directly below the source,
    and ``delegated`` marks it as an awaited child. The creator pauses until it terminates.

    The detected source language is inherited unless the new task already has one. Delegation
    must not fall back to English when it passes through the dispatcher. A missing source is a
    no-op, and an existing ``parent_id`` is never overwritten.
    """
    if source_task_id is None:
        return
    new_task.source_task_id = source_task_id
    data = dict(new_task.data) if isinstance(new_task.data, dict) else {}
    data[DELEGATED_KEY] = True
    source = await get_by_id(source_task_id)
    if source is not None:
        if new_task.goal_id is None:
            new_task.goal_id = source.goal_id
        if new_task.reasoning_effort_override is None:
            new_task.reasoning_effort_override = type_cast(
                ReasoningEffort | None,
                source.reasoning_effort_override,
            )
        source_data = source.data if isinstance(source.data, dict) else {}
        source_language = str(source_data.get("language") or "").strip().lower()
        if "language" not in data and is_supported(source_language):
            data["language"] = source_language
    new_task.data = data
    if getattr(new_task, "parent_id", None) is not None:
        return
    if source is not None:
        new_task.parent_id = source.id  # Direct child of the creator in the call stack.


async def apply_goal_lineage(new_task: Union[TaskCreate, Task]) -> None:
    """Inherit Goal audit lineage from a causal source or parent Task.

    This is deliberately a generic Task creation rule: Goal does not influence routing,
    planning, execution, or collaboration. Explicit lineage always wins.
    """

    if new_task.goal_id is not None:
        return
    related_task_id = new_task.source_task_id or new_task.parent_id
    if related_task_id is None:
        return
    query = select(Task.goal_id).where(Task.id == related_task_id)
    new_task.goal_id = await get_db().scalar(Task.histo_filter(query))


async def apply_calendar_lineage(new_task: Union[TaskCreate, Task]) -> None:
    """Keep planned and delegated calendar work in its background scheduling class."""
    data = dict(new_task.data or {})
    if data.get("calendar_trigger_id") is not None:
        return
    related_task_id = new_task.source_task_id or new_task.parent_id
    if related_task_id is None:
        return
    trigger = await get_db().scalar(select(Task.data["calendar_trigger_id"].as_string()).where(Task.id == related_task_id))
    if trigger is not None:
        new_task.data = {**data, "calendar_trigger_id": trigger}


async def apply_reasoning_effort_lineage(
    new_task: Union[TaskCreate, Task],
) -> None:
    """Inherit a Task-scoped reasoning override from its causal lineage."""

    if new_task.reasoning_effort_override is not None:
        return
    related_task_id = new_task.source_task_id or new_task.parent_id
    if related_task_id is None:
        return
    query = select(Task.reasoning_effort_override).where(Task.id == related_task_id)
    new_task.reasoning_effort_override = type_cast(
        ReasoningEffort | None,
        await get_db().scalar(Task.histo_filter(query)),
    )


async def apply_topic_lineage(
    new_task: Task,
    *,
    db: AsyncSession | None = None,
) -> None:
    """Copy Topic/contact scope from a causal Task during child creation."""

    if new_task.topic_id is not None and new_task.contact_memory_item_id is not None:
        return
    session = db or get_db()
    seen: set[UUID] = set()
    for related_task_id in (new_task.parent_id, new_task.source_task_id):
        if related_task_id is None or related_task_id in seen:
            continue
        seen.add(related_task_id)
        related = await session.scalar(
            Task.histo_filter(select(Task).where(Task.id == related_task_id))
        )
        if related is None:
            continue
        if new_task.topic_id is None:
            new_task.topic_id = related.topic_id
        if new_task.contact_memory_item_id is None:
            new_task.contact_memory_item_id = related.contact_memory_item_id
        topic_id = type_cast(UUID | None, new_task.topic_id)
        contact_id = type_cast(UUID | None, new_task.contact_memory_item_id)
        if topic_id is not None and contact_id is not None:
            return


async def pause_tree(task_id: UUID) -> Optional[Task]:
    """Pause a task and all unfinished descendants."""
    return await _set_tree_paused(task_id, paused=True)


async def resume_tree(task_id: UUID) -> Optional[Task]:
    """Resume a task and all unfinished descendants without changing their phase."""
    return await _set_tree_paused(task_id, paused=False)


async def resume_or_retry(task: Task) -> tuple[Task | None, Literal["resumed", "retried", "unchanged"]]:
    """Continue a Task whose row the caller has already locked."""
    reasons = pause_reasons(task)
    if task.status not in _TERMINAL_STATUSES and (PAUSE_USER in reasons or (task.paused and not reasons)):
        return await resume_tree(task.id), "resumed"
    if task.lease_token is None and (task.status == TaskStatus.ERROR or can_retry_blocked(task)):
        return await retry(task.id, task.revision), "retried"
    return task, "unchanged"


async def preempt_running_agent_tasks(
    agent_id: Optional[int],
    *,
    exclude_task_id: UUID | None = None,
) -> list[UUID]:
    """Interrupt an agent's in-flight actions to prioritize a manual RUN.

    Interrupted tasks remain active and restartable. EXEC returns to DISPATCH for a clean replay,
    while DISPATCH and PLAN remain at their current resume phase.
    """
    if agent_id is None:
        return []

    from app.task import scheduler

    db = get_db()
    preempted: list[UUID] = []
    changed: list[Task] = []
    running_ids = set(
        scheduler.running_task_ids_for_agent(agent_id, exclude_task_id=exclude_task_id)
    )
    now = datetime.now(timezone.utc)
    remote_query = select(Task.id).where(
        Task.agent_id == agent_id,
        Task.lease_token.is_not(None),
        Task.lease_expires_at > now,
        Task.lease_owner.is_distinct_from(NATIVE_TEXT_LEASE_OWNER),
    )
    if exclude_task_id is not None:
        remote_query = remote_query.where(Task.id != exclude_task_id)
    running_ids.update((await db.scalars(Task.histo_filter(remote_query))).all())

    # Competing manual runs can preempt the same action. Lock and refresh
    # each claim on its own so tree commands can lock their rows independently.
    for running_task_id in sorted(running_ids):
        task = await get_by_id(running_task_id, for_update=True)
        if (task is not None and task.agent_id == agent_id
                and task.lease_owner != NATIVE_TEXT_LEASE_OWNER
                and task.status not in _TERMINAL_STATUSES and not task.cancel_requested):
            before = (task.status, task.cancel_requested)
            live_lease = (task.lease_token is not None
                          and (task.lease_expires_at is None or task.lease_expires_at > datetime.now(timezone.utc)))
            if scheduler.cancel(task.id) or live_lease:
                if live_lease:
                    task.cancel_requested = True
                preempted.append(task.id)
                if task.status == TaskStatus.EXEC:
                    transition(task, TaskEvent.INTERRUPT_EXECUTION)
                    transition(task, TaskEvent.ROUTE_TO_EXECUTION)
                if (task.status, task.cancel_requested) != before:
                    changed.append(task)
        await db.commit()
    for task in changed:
        await db.refresh(task)
        await websocket.emit(
            "task",
            "update",
            TaskSchema.model_validate(task).model_dump(mode="json"),
            None,
        )
    return preempted


async def _set_tree_paused(task_id: UUID, *, paused: bool) -> Optional[Task]:
    db = get_db()
    root = await get_by_id(task_id, for_update=True)
    if root is None:
        return None

    tasks = await _collect_tree(root, set(), for_update=True)
    if any(task.lease_owner == NATIVE_TEXT_LEASE_OWNER for task in tasks):
        raise TaskEditConflict(await tr("task_api.errors.action_running"))
    changed: list[Task] = []
    for task in tasks:
        if paused and task.status in _TERMINAL_STATUSES:
            continue
        before = (task.paused, tuple(pause_reasons(task)), task.status)
        if paused:
            suspend(task, PAUSE_USER)
            _interrupt_running_action(task)
        else:
            release(task, PAUSE_USER)
            # If a plan child completed during a human hold, also clear the plan reason. The
            # parent-resume callback was intentionally skipped during the hold.
            if _plan_current_child_is_terminal(task, tasks):
                release(task, PAUSE_PLAN)
        if (task.paused, tuple(pause_reasons(task)), task.status) != before:
            changed.append(task)

    if changed:
        await db.commit()
        # Reload server-generated timestamps and revisions in one read before
        # publishing, retaining per-row optimistic write checks above.
        await db.execute(select(Task).where(Task.id.in_([task.id for task in changed]))
            .execution_options(populate_existing=True))
        for task in changed:
            await websocket.emit(
                "task",
                "update",
                TaskSchema.model_validate(task).model_dump(mode="json"),
                None,
            )
    return root


async def _collect_tree(task: Task, seen: set[UUID], *, for_update: bool = False) -> list[Task]:
    if task.id in seen:
        return []
    # UNION terminates safely even on a corrupt cyclic parent graph. Deleted
    # nodes remain traversal boundaries, as in get_children().
    descendants = select(Task.id, Task.parent_id).where(
        Task.parent_id == task.id, Task.deleted_at.is_(None), Task.id.not_in(seen),
    ).cte("task_descendants", recursive=True)
    descendants = descendants.union(select(Task.id, Task.parent_id).join(
        descendants, Task.parent_id == descendants.c.id,
    ).where(Task.deleted_at.is_(None), Task.id.not_in(seen)))
    query = select(Task).where(Task.id.in_(select(descendants.c.id))).order_by(Task.created_at.asc(), Task.id.asc())
    if for_update:
        query = query.with_for_update(key_share=True).execution_options(populate_existing=True)
    records = await get_db().scalars(query)
    children: dict[UUID, list[Task]] = {}
    for record in records:
        if record.parent_id is not None:
            children.setdefault(record.parent_id, []).append(record)
    tasks: list[Task] = []
    pending = [task]
    while pending:
        current = pending.pop()
        if current.id in seen:
            continue
        seen.add(current.id)
        tasks.append(current)
        pending.extend(reversed(children.get(current.id, [])))
    return tasks


def _interrupt_running_action(task: Task) -> bool:
    """Interrupt the in-flight scheduler action of a task being paused.

    The scheduler checks ``paused`` only before starting a step. Without cancellation, an
    existing dispatch, execution, or plan action would continue. Interrupted execution returns
    from EXEC to DISPATCH, while CREATE, DISPATCH, and PLAN remain directly resumable. Return
    whether the task status changed.
    """
    from app.task import scheduler

    cancelled_locally = scheduler.cancel(task.id)
    if not cancelled_locally and task.lease_token is None:
        return False
    if not cancelled_locally:
        task.cancel_requested = True
    if task.status == TaskStatus.EXEC:
        transition(task, TaskEvent.INTERRUPT_EXECUTION)
        transition(task, TaskEvent.ROUTE_TO_EXECUTION)
        return True
    return False


def _plan_current_child_is_terminal(task: Task, tree: Sequence[Task]) -> bool:
    if not task.plan or not is_paused_for(task, PAUSE_PLAN):
        return False
    cursor = int(task.plan.get("cursor", 0) or 0)
    for child in tree:
        if child.parent_id != task.id:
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


async def delete(task_id: UUID) -> bool:
    """Stop and soft-delete a task and its eligible subtree.

    Explicit deletion is authoritative even for an active Task. Every selected Task is first
    force-terminated so its scheduler lease and claimed attempt become durably unusable; only
    then is the same-agent subtree hidden in child-before-parent order.
    """
    db = get_db()
    task = await get_by_id(task_id)
    if not task:
        return False

    deletion_order, terminalized = await _prepare_tree_for_deletion(task, set())
    deleted_ids: list[UUID] = []
    for prepared in deletion_order:
        # Explicit deletion also releases stale retention markers. Live Goal cycles were
        # already closed under their normal locks by ``force_terminate`` above.
        for reason in retention_reasons(prepared):
            release_retention(prepared, reason)
        prepared.soft_delete()
        deleted_ids.append(prepared.id)
    await db.commit()

    # Resume external parents and coordination waits only after every selected Task is safely
    # hidden. Observer failures must not turn a completed deletion back into an HTTP failure.
    await _notify_force_terminated_deletions(terminalized)

    # LLM traces are accounting records: retain every row and every token/cost counter, but do
    # not leave their live status attached to a Task that is no longer in the active view.
    try:
        from app.llm import llm_call_service

        await llm_call_service.cancel_running_calls_for_tasks(deleted_ids)
    except Exception:
        # Deletion is already durable. The periodic reconciler observes Task.deleted_at and is
        # the crash-safe fallback if this immediate projection update cannot be committed.
        logger.exception(
            "Task deletion could not immediately reconcile running LLM calls task={}",
            task_id,
        )

    # Emit events in actual deletion order: children before parent.
    for deleted in deletion_order:
        await websocket.emit("task", "delete", {"id": str(deleted.id), "agent_id": deleted.agent_id}, None)

    return True


async def _prepare_tree_for_deletion(
    task: Task,
    seen: set[UUID],
) -> tuple[list[Task], list[Task]]:
    """Force-terminate and collect a subtree in child-before-parent deletion order.

    Agent boundaries preserve work delegated to another agent, so traversal does not enter a
    subtree owned by someone else. That child can still be deleted explicitly.
    """
    if task.id in seen:
        return [], []
    seen.add(task.id)

    was_active = task.status not in _TERMINAL_STATUSES
    needs_termination = (
        was_active
        or task.lease_token is not None
        or bool(retention_reasons(task))
    )
    prepared = task
    terminalized: list[Task] = []
    if needs_termination:
        refreshed = await force_terminate(
            task.id,
            None,
            notify_terminal=False,
        )
        if refreshed is None:
            return [], []
        prepared = refreshed
        if was_active:
            terminalized.append(prepared)

    deletion_order: list[Task] = []
    for child in await get_children(prepared.id):
        if child.agent_id != prepared.agent_id:
            continue  # Preserve a subtree owned by another agent.
        child_order, child_terminalized = await _prepare_tree_for_deletion(child, seen)
        deletion_order.extend(child_order)
        terminalized.extend(child_terminalized)

    deletion_order.append(prepared)
    return deletion_order, terminalized


async def _notify_force_terminated_deletions(tasks: Sequence[Task]) -> None:
    """Apply terminal coordination effects after deletion without weakening durability."""

    if not tasks:
        return
    from app.agent import handle_terminal_task
    from app.task.agent_adapter import as_agent_task

    for task in tasks:
        try:
            await handle_terminal_task(as_agent_task(task))
        except Exception:
            logger.exception(
                "Terminal observers failed after active Task deletion task={}",
                task.id,
            )


async def restore(
    task_id: UUID,
    *,
    agent_ids: Collection[int] | None = None,
) -> Optional[Task]:
    """Restore a deleted task."""
    db = get_db()
    query = select(Task).where(Task.id == task_id)
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    result = await db.execute(query)
    task = result.scalar_one_or_none()

    if not task:
        return None

    task.restore()
    await db.commit()
    await db.refresh(task)

    # Emit a global WebSocket event.
    await websocket.emit("task", "restore", TaskSchema.model_validate(task).model_dump(mode="json"), None)

    return task


async def cleanup_all(
    *,
    agent_ids: Collection[int] | None = None,
) -> None:
    """Permanently delete processed tasks without touching active tasks."""
    db = get_db()
    query = (
        select(Task)
        .where(Task.status == TaskStatus.SUCCESS)
        .execution_options(include_historized=True)
    )
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    processed = list(
        (
            await db.scalars(query)
        ).all()
    )
    purge_ids = [task.id for task in processed if not retention_reasons(task)]
    if purge_ids:
        root = aliased(Task)
        children = TaskAttempt.data["native_plan_publication"]["children"]
        # A published leaf can only finish after its receipt exists. A native root
        # cannot return to PLAN after termination, so the DELETE snapshot suffices.
        used_by_active_plan = (
            _native_plan_publication_query()
            .join(root, root.id == TaskAttempt.task_id)
            .where(
                root.id == Task.parent_id,
                root.parent_id.is_(None),
                root.status == TaskStatus.PLAN,
                root.lease_owner == NATIVE_TEXT_LEASE_OWNER,
                root.plan.is_not(None),
                root.deleted_at.is_(None),
                children.contains(func.jsonb_build_array(Task.id)),
            )
            .correlate(Task)
            .exists()
        )
        await db.execute(sa_delete(Task).where(
            Task.id.in_(purge_ids),
            Task.status == TaskStatus.SUCCESS,
            ~used_by_active_plan,
        ))
    await db.commit()

    # Notify clients so they refresh their task list.
    await websocket.emit("task", "cleanup", {}, None)


def _apply_search(query: Select[Any], search: Optional[str]) -> Select[Any]:
    terms = [term.strip() for term in (search or "").split() if term.strip()]
    if not terms:
        return query

    query = query.outerjoin(Agent, Task.agent_id == Agent.id)
    for term in terms:
        pattern = f"%{term}%"
        query = query.where(
            or_(
                Task.label.ilike(pattern),
                Task.objective.ilike(pattern),
                Task.feedback.ilike(pattern),
                Task.message_platform.ilike(pattern),
                Task.message_group_id.ilike(pattern),
                cast(Task.requester_agent_id, String).ilike(pattern),
                cast(Task.status, String).ilike(pattern),
                cast(Task.data, String).ilike(pattern),
                cast(Task.dispatch_result, String).ilike(pattern),
                cast(Task.execution_result, String).ilike(pattern),
                cast(Task.messages, String).ilike(pattern),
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
            Task.created_at >= datetime.combine(date_from, time.min, tzinfo=timezone.utc)
        )
    if date_to is not None:
        exclusive_end = datetime.combine(date_to + timedelta(days=1), time.min, tzinfo=timezone.utc)
        query = query.where(Task.created_at < exclusive_end)
    return query


def _apply_active_filter(
    query: Select[Any],
    active: bool | None,
) -> Select[Any]:
    if active is None:
        return query
    is_active = Task.status.not_in(_TERMINAL_STATUSES) & Task.paused.is_(False)
    return query.where(is_active if active else ~is_active)


def _apply_monitoring_state_filter(
    query: Select[Any],
    *,
    errors_only: bool,
    paused_only: bool,
) -> Select[Any]:
    if errors_only:
        query = query.where(Task.status == TaskStatus.ERROR, Task.data.contains({"plan_skipped": True}).is_not(True))
    if paused_only:
        query = query.where(
            Task.status.not_in(_TERMINAL_STATUSES),
            Task.paused.is_(True),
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
) -> Sequence[Task]:
    """Return tasks from newest to oldest by creation date."""
    db = get_db()
    query = (
        select(Task)
        .order_by(Task.created_at.desc(), Task.id.desc())
    )
    if agent_id is not None:
        query = query.where(Task.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Task.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Task.topic_id == topic_id)
    query = _apply_monitoring_state_filter(
        query,
        errors_only=errors_only,
        paused_only=paused_only,
    )
    query = _apply_active_filter(query, active)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = query.offset(skip).limit(limit)
    query = Task.histo_filter(query)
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
    """Count tasks matching the paginated monitoring projection."""
    query = select(func.count(Task.id))
    if agent_id is not None:
        query = query.where(Task.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Task.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Task.topic_id == topic_id)
    query = _apply_monitoring_state_filter(
        query,
        errors_only=errors_only,
        paused_only=paused_only,
    )
    query = _apply_active_filter(query, active)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = Task.histo_filter(query)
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
) -> tuple[int, TaskOverview]:
    """Return the page total and overview together, retaining global status totals."""
    db = get_db()
    non_terminal = Task.status.not_in(_TERMINAL_STATUSES)
    state_filter = _apply_active_filter(_apply_monitoring_state_filter(select(Task.id),
        errors_only=errors_only, paused_only=paused_only), active).whereclause
    total_count = func.count(Task.id)
    query = select(
        total_count.filter(state_filter) if state_filter is not None else total_count,
        func.count(Task.id).filter(non_terminal, Task.paused.is_(False)),
        func.count(Task.id).filter(Task.status == TaskStatus.SUCCESS),
        func.count(Task.id).filter(non_terminal, Task.paused.is_(True)),
        func.count(Task.id).filter(Task.status == TaskStatus.ERROR, Task.data.contains({"plan_skipped": True}).is_not(True)),
    )
    if agent_id is not None:
        query = query.where(Task.agent_id == agent_id)
    if agent_ids is not None:
        query = query.where(Task.agent_id.in_(agent_ids))
    if goal_id is not None:
        query = query.where(Task.goal_id == goal_id)
    if topic_id is not None:
        query = query.where(Task.topic_id == topic_id)
    query = _apply_search(query, search)
    query = _apply_recent_date_range(query, date_from, date_to)
    query = Task.histo_filter(query)
    result = await db.execute(query)
    total, running, completed, paused, errors = result.one()
    return int(total), TaskOverview(
        running=int(running),
        completed=int(completed),
        paused=int(paused),
        errors=int(errors),
    )
