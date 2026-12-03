"""Durable peer communication using the existing delegated Task lifecycle."""

from uuid import UUID
from collections.abc import Sequence
from typing import Any
from pydantic import BaseModel, ConfigDict
from sqlalchemy import Select, String, cast, func, or_, select

from app.agent import get_agent_record
from core.i18n import render_prompt, t
from core.util import convert_to_html
from core.database import get_db
from .access import agent_task_filter as agent_task_filter
from .agent_adapter import authorize_internal_task_inference as authorize_internal_task_inference
from .agent_adapter import authorize_task_inference as authorize_task_inference
from .agent_adapter import authorize_task_attachment_delivery as authorize_task_attachment_delivery
from .agent_adapter import authorize_task_tool_dispatch as authorize_task_tool_dispatch
from .mcp import inspect_agent_task as inspect_agent_task, mcp_run_task as _run_task, stop_task as _stop_task
from .work_projection import (
    TaskWorkSnapshot as TaskWorkSnapshot,
    list_work_snapshots as list_work_snapshots,
)
from .input_requests import (
    request_task_input as request_task_input,
    answer_task_input as answer_task_input,
    consume_task_input as consume_task_input,
    replace_legacy_input_wait as replace_legacy_input_wait,
)
from .file_links import (
    TaskFileLink as TaskFileLink,
    complete_task_file_link as complete_task_file_link,
    process_task_file_links as process_task_file_links,
)

stop_agent_task = _stop_task
delegate_agent_task = _run_task


async def can_reuse_task_get(
    agent_id: int, selector: str, *, saved_id: str, saved_uri: str,
) -> bool:
    """Reauthorize the original Task selected by task_get without reading its content."""
    from .models import Task

    try:
        identity = UUID(saved_id)
    except ValueError:
        return False
    prefix = "galaris://task/"
    if saved_uri != f"{prefix}{identity}":
        return False
    raw = selector.strip().removeprefix(prefix).strip()
    try:
        task_uuid = UUID(raw)
    except ValueError:
        if len(raw) < 8:
            return False
        # Match task_get's visible, unique-prefix resolution. A prefix that
        # now names a different or multiple Tasks cannot release the receipt.
        selected = cast(Task.id, String).ilike(f"{raw}%")
    else:
        if task_uuid != identity:
            return False
        selected = Task.id == task_uuid
    visible = await agent_task_filter(agent_id)
    identifiers = await get_db().scalars(select(Task.id).where(
        selected, visible, Task.deleted_at.is_(None),
    ).limit(2))
    return identifiers.all() == [identity]


class CommittedProcessWaits(BaseModel):
    """Publication and scheduler hints from a committed native retirement."""

    model_config = ConfigDict(extra="forbid", strict=True)

    updated: list[UUID]
    wake: list[UUID]


async def notify_committed_process_waits(receipt: CommittedProcessWaits) -> None:
    """Publish Task-owned changes, then give eligible continuations priority."""
    from . import runner, task_service

    try:
        for task_id in receipt.updated:
            if (task := await task_service.get_by_id(task_id)) is not None:
                await task_service.publish_updated(task)
    finally:
        for task_id in receipt.wake:
            runner.go_next(task_id, fast=True)


async def task_admission_roots(task_ids: set[UUID]) -> dict[UUID, tuple[UUID, int | None]]:
    """Batch root missions and human owners for scheduling. UNION terminates historical cycles."""
    if not task_ids:
        return {}
    from .models import Task

    parent = func.coalesce(Task.parent_id, Task.source_task_id)
    lineage = select(Task.id.label("leaf"), Task.id, parent.label("parent"),
                     Task.requester_user_id).where(Task.id.in_(task_ids)).cte(recursive=True)
    lineage = lineage.union(select(lineage.c.leaf, Task.id, parent, Task.requester_user_id)
                            .join(Task, Task.id == lineage.c.parent))
    rows = await get_db().execute(select(lineage.c.leaf, lineage.c.id, lineage.c.requester_user_id)
                                  .where(lineage.c.parent.is_(None)))
    return {leaf: (root, user) for leaf, root, user in rows.tuples()}


async def memory_scope_for_task(
    task_id: UUID, *, agent_id: int
) -> tuple[UUID | None, UUID | None] | None:
    """Read only the context of a Task owned by the requesting agent."""
    from .models import Task

    row = (
        await get_db().execute(
            select(Task.topic_id, Task.contact_memory_item_id).where(
                Task.id == task_id,
                Task.agent_id == agent_id,
            )
        )
    ).one_or_none()
    return (row.topic_id, row.contact_memory_item_id) if row is not None else None


async def root_task_requester_user(task_id: UUID, *, agent_id: int) -> int | None:
    """Resolve a human recipient only for the agent's own root Task."""
    from .models import Task

    return await get_db().scalar(select(Task.requester_user_id).where(
        Task.id == task_id,
        Task.agent_id == agent_id,
        Task.parent_id.is_(None),
        Task.deleted_at.is_(None),
    ))


async def goal_task_requester_user(task_id: UUID, *, agent_id: int) -> int | None:
    """Return the requester carried by work in the agent's Goal context."""
    from .models import Task

    return await get_db().scalar(select(Task.requester_user_id).where(
        Task.id == task_id, Task.agent_id == agent_id, Task.goal_id.is_not(None), Task.deleted_at.is_(None),
    ))


async def task_origin_requester_user(task_id: UUID, *, agent_id: int) -> int | None:
    """Resolve the original requester through the executing agent's Task lineage."""
    from .models import Task

    owned = await get_db().scalar(select(Task.id).where(
        Task.id == task_id, Task.agent_id == agent_id, Task.deleted_at.is_(None),
    ))
    if owned is None:
        return None
    origin = (await task_admission_roots({owned})).get(owned)
    return origin[1] if origin is not None else None


def memory_capture_blocked_tasks() -> Select[tuple[UUID]]:
    """A refusal survives archiving and propagates through either lineage edge."""
    from .models import Task

    roots = Task.__table__.alias("memory_capture_root")
    descendants = Task.__table__.alias("memory_capture_descendant")
    blocked = select(roots.c.id).where(roots.c.data["memory_capture"].as_boolean().is_(False)).cte(
        "memory_capture_blocked", recursive=True, nesting=True,
    )
    blocked = blocked.union(select(descendants.c.id).join(blocked, or_(
        descendants.c.parent_id == blocked.c.id, descendants.c.source_task_id == blocked.c.id,
    )))
    return select(blocked.c.id)


def memory_evidence_task_tree(root_ids: Select[tuple[UUID]]) -> Select[tuple[UUID]]:
    """Query live descendants without widening an evidence consumer's agent ACL.

    Nest the CTE inside the consuming subquery: roots can be correlated to a
    conversation round. Distinct UNION terminates even with historical cycles.
    """
    from .models import Task

    blocked = memory_capture_blocked_tasks()
    tree = select(Task.id).where(Task.id.in_(root_ids), Task.deleted_at.is_(None),
        Task.id.not_in(blocked)).cte(
        "memory_evidence_task_tree", recursive=True, nesting=True,
    )
    tree = tree.union(select(Task.id).join(tree, or_(Task.parent_id == tree.c.id,
        Task.source_task_id == tree.c.id)).where(Task.deleted_at.is_(None),
            Task.id.not_in(blocked)))
    return select(tree.c.id)


async def inspect_workflow_tasks(identities: Sequence[UUID]) -> dict[UUID, dict[str, Any]]:
    """Read bounded Task states after the owning workflow has authorized its run."""
    from .models import Task
    from .operational_state import operational_snapshot

    if len(identities) > 500:
        raise ValueError("Inspect at most 500 workflow Tasks at once")
    if not identities:
        return {}
    tasks = list(await get_db().scalars(select(Task).where(Task.id.in_(identities))))
    children = list(await get_db().scalars(select(Task).where(Task.parent_id.in_(identities))))
    grouped: dict[UUID, list[Task]] = {}
    for child in children:
        if child.parent_id is not None:
            grouped.setdefault(child.parent_id, []).append(child)
    snapshots = {task.id: operational_snapshot(task, grouped.get(task.id, [])) for task in tasks}
    return {task.id: {"operational_state": snapshots[task.id]["operational_state"],
        "pause_reasons": snapshots[task.id]["pause_reasons"], "waits": snapshots[task.id]["waits"],
        "status": task.status.value, "agent_id": task.agent_id,
        "last_error": task.last_error[:1000] if task.last_error else None,
        "lease_expires_at": task.lease_expires_at.isoformat() if task.lease_expires_at else None,
        "next_attempt_at": task.next_attempt_at.isoformat() if task.next_attempt_at else None,
        "updated_at": (task.updated_at or task.created_at).isoformat(),
    } for task in tasks}


async def request_peer_message(
    *,
    requester_agent_id: int,
    peer_agent_id: int,
    message: str,
    language: str,
    source_task_id: UUID,
    connection_id: int | None = None,
) -> UUID:
    """Admit a colleague request without inventing a human Chat room.

    The normal delegated-child marker makes the source wait and resume with the
    peer's result. Admission does not grant contact, document or action permissions.
    """
    from . import mcp, runner, task_service
    from .models import TaskStatus

    if peer_agent_id == requester_agent_id:
        raise ValueError("A peer request must target another agent.")
    peer = await get_agent_record(peer_agent_id)
    if peer is None:
        raise ValueError("The recipient agent does not exist.")
    from app.messenger.facade import require_internal_peer_contact

    await require_internal_peer_contact(requester_agent_id, peer_agent_id, connection_id=connection_id)
    source = await task_service.get_by_id(source_task_id)
    if source is None or source.agent_id != requester_agent_id:
        raise PermissionError("The source task does not belong to the requesting agent.")
    if source.status in {TaskStatus.SUCCESS, TaskStatus.ERROR}:
        raise ValueError("A terminal task cannot create a peer request.")
    blocked = await mcp.delegation_blocked_message(source_task_id)
    if blocked is not None:
        raise ValueError(blocked)
    peer_name = " ".join(part for part in (peer.first_name, peer.last_name) if part) or peer.code
    task_id = await mcp.create_task(
        requester_agent_id=requester_agent_id,
        agent_id=peer_agent_id,
        label=render_prompt(t("task_collab.request_label", language), peer=peer_name),
        objective=convert_to_html(message, "text/markdown"),
        source_task_id=source_task_id,
    )
    runner.go_next(task_id, fast=True)
    return task_id
