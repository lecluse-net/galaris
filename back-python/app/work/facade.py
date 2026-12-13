"""Durable peer communication using the existing delegated Work lifecycle."""

from uuid import UUID
from collections.abc import Sequence
from typing import Any
from sqlalchemy import Select, func, or_, select

from app.agent import get_agent_record
from core.i18n import render_prompt, t
from core.util import convert_to_html
from core.database import get_db
from .access import agent_work_filter as agent_work_filter
from .project import admit_project_work as admit_project_work
from .project import project_task_number as project_task_number
from .project import register_project_reads as register_project_reads
from .agent_adapter import authorize_internal_work_inference as authorize_internal_work_inference
from .agent_adapter import authorize_work_inference as authorize_work_inference
from .agent_adapter import authorize_work_tool_dispatch as authorize_work_tool_dispatch
from .mcp import (
    amend_agent_work as amend_agent_work,
    control_agent_work as control_agent_work,
    inspect_agent_work as inspect_agent_work,
    mcp_run_work as _run_work,
    stop_work as _stop_work,
)
from .work_projection import (
    WorkWorkSnapshot as WorkWorkSnapshot,
    list_work_snapshots as list_work_snapshots,
)
from .input_requests import (
    request_work_input as request_work_input,
    answer_work_input as answer_work_input,
    consume_work_input as consume_work_input,
    replace_legacy_input_wait as replace_legacy_input_wait,
)
from .file_links import (
    WorkFileLink as WorkFileLink,
    complete_work_file_link as complete_work_file_link,
    process_work_file_links as process_work_file_links,
)

stop_agent_work = _stop_work
delegate_agent_work = _run_work


async def work_admission_roots(work_ids: set[UUID]) -> dict[UUID, tuple[UUID, int | None]]:
    """Batch root missions and human owners for scheduling. UNION terminates historical cycles."""
    if not work_ids:
        return {}
    from .models import Work

    parent = func.coalesce(Work.parent_id, Work.source_work_id)
    lineage = select(Work.id.label("leaf"), Work.id, parent.label("parent"),
                     Work.requester_user_id).where(Work.id.in_(work_ids)).cte(recursive=True)
    lineage = lineage.union(select(lineage.c.leaf, Work.id, parent, Work.requester_user_id)
                            .join(Work, Work.id == lineage.c.parent))
    rows = await get_db().execute(select(lineage.c.leaf, lineage.c.id, lineage.c.requester_user_id)
                                  .where(lineage.c.parent.is_(None)))
    return {leaf: (root, user) for leaf, root, user in rows.tuples()}


async def memory_scope_for_work(
    work_id: UUID, *, agent_id: int
) -> tuple[UUID | None, UUID | None] | None:
    """Read only the context of a work item owned by the requesting agent."""
    from .models import Work

    row = (
        await get_db().execute(
            select(Work.topic_id, Work.contact_memory_item_id).where(
                Work.id == work_id,
                Work.agent_id == agent_id,
            )
        )
    ).one_or_none()
    return (row.topic_id, row.contact_memory_item_id) if row is not None else None


async def root_work_requester_user(work_id: UUID, *, agent_id: int) -> int | None:
    """Resolve a human recipient only for the agent's own root work item."""
    from .models import Work

    return await get_db().scalar(select(Work.requester_user_id).where(
        Work.id == work_id,
        Work.agent_id == agent_id,
        Work.parent_id.is_(None),
        Work.deleted_at.is_(None),
    ))


async def goal_work_requester_user(work_id: UUID, *, agent_id: int) -> int | None:
    """Return the requester carried by work in the agent's Goal context."""
    from .models import Work

    return await get_db().scalar(select(Work.requester_user_id).where(
        Work.id == work_id, Work.agent_id == agent_id, Work.goal_id.is_not(None), Work.deleted_at.is_(None),
    ))


async def work_origin_requester_user(work_id: UUID, *, agent_id: int) -> int | None:
    """Resolve the original requester through the executing agent's Work lineage."""
    from .models import Work

    owned = await get_db().scalar(select(Work.id).where(
        Work.id == work_id, Work.agent_id == agent_id, Work.deleted_at.is_(None),
    ))
    if owned is None:
        return None
    origin = (await work_admission_roots({owned})).get(owned)
    return origin[1] if origin is not None else None


def memory_capture_blocked_work_items() -> Select[tuple[UUID]]:
    """A refusal survives archiving and propagates through either lineage edge."""
    from .models import Work

    roots = Work.__table__.alias("memory_capture_root")
    descendants = Work.__table__.alias("memory_capture_descendant")
    blocked = select(roots.c.id).where(roots.c.data["memory_capture"].as_boolean().is_(False)).cte(
        "memory_capture_blocked", recursive=True, nesting=True,
    )
    blocked = blocked.union(select(descendants.c.id).join(blocked, or_(
        descendants.c.parent_id == blocked.c.id, descendants.c.source_work_id == blocked.c.id,
    )))
    return select(blocked.c.id)


def memory_evidence_work_tree(root_ids: Select[tuple[UUID]]) -> Select[tuple[UUID]]:
    """Query live descendants without widening an evidence consumer's agent ACL.

    Nest the CTE inside the consuming subquery: roots can be correlated to a
    conversation round. Distinct UNION terminates even with historical cycles.
    """
    from .models import Work

    blocked = memory_capture_blocked_work_items()
    tree = select(Work.id).where(Work.id.in_(root_ids), Work.deleted_at.is_(None),
        Work.id.not_in(blocked)).cte(
        "memory_evidence_work_tree", recursive=True, nesting=True,
    )
    tree = tree.union(select(Work.id).join(tree, or_(Work.parent_id == tree.c.id,
        Work.source_work_id == tree.c.id)).where(Work.deleted_at.is_(None),
            Work.id.not_in(blocked)))
    return select(tree.c.id)


async def inspect_workflow_work_items(identities: Sequence[UUID]) -> dict[UUID, dict[str, Any]]:
    """Read bounded Work states after the owning workflow has authorized its run."""
    from .models import Work
    from .operational_state import operational_snapshot

    if len(identities) > 500:
        raise ValueError("Inspect at most 500 workflow WorkItems at once")
    if not identities:
        return {}
    work_items = list(await get_db().scalars(select(Work).where(Work.id.in_(identities))))
    children = list(await get_db().scalars(select(Work).where(Work.parent_id.in_(identities))))
    grouped: dict[UUID, list[Work]] = {}
    for child in children:
        if child.parent_id is not None:
            grouped.setdefault(child.parent_id, []).append(child)
    snapshots = {work.id: operational_snapshot(work, grouped.get(work.id, [])) for work in work_items}
    return {work.id: {"operational_state": snapshots[work.id]["operational_state"],
        "pause_reasons": snapshots[work.id]["pause_reasons"], "waits": snapshots[work.id]["waits"],
        "status": work.status.value, "agent_id": work.agent_id,
        "last_error": work.last_error[:1000] if work.last_error else None,
        "lease_expires_at": work.lease_expires_at.isoformat() if work.lease_expires_at else None,
        "next_attempt_at": work.next_attempt_at.isoformat() if work.next_attempt_at else None,
        "updated_at": (work.updated_at or work.created_at).isoformat(),
    } for work in work_items}


async def request_peer_message(
    *,
    requester_agent_id: int,
    peer_agent_id: int,
    message: str,
    language: str,
    source_work_id: UUID,
    connection_id: int | None = None,
) -> UUID:
    """Admit a colleague request without inventing a human Chat room.

    The normal delegated-child marker makes the source wait and resume with the
    peer's result. Admission does not grant contact, document or action permissions.
    """
    from . import mcp, runner, work_service
    from .models import WorkStatus

    if peer_agent_id == requester_agent_id:
        raise ValueError("A peer request must target another agent.")
    peer = await get_agent_record(peer_agent_id)
    if peer is None:
        raise ValueError("The recipient agent does not exist.")
    from app.messenger.facade import require_internal_peer_contact

    await require_internal_peer_contact(requester_agent_id, peer_agent_id, connection_id=connection_id)
    source = await work_service.get_by_id(source_work_id)
    if source is None or source.agent_id != requester_agent_id:
        raise PermissionError("The source work does not belong to the requesting agent.")
    if source.status in {WorkStatus.SUCCESS, WorkStatus.ERROR}:
        raise ValueError("A terminal work cannot create a peer request.")
    blocked = await mcp.delegation_blocked_message(source_work_id)
    if blocked is not None:
        raise ValueError(blocked)
    peer_name = " ".join(part for part in (peer.first_name, peer.last_name) if part) or peer.code
    work_id = await mcp.create_work(
        requester_agent_id=requester_agent_id,
        agent_id=peer_agent_id,
        label=render_prompt(t("work_collab.request_label", language), peer=peer_name),
        objective=convert_to_html(message, "text/markdown"),
        source_work_id=source_work_id,
        through_messenger=True,
    )
    runner.go_next(work_id, fast=True)
    return work_id


async def observe_coexisting_stop(work_id: UUID, revision: int, *, terminal: bool) -> None:
    """Deliver a committed Rust stop only while that same outcome is current."""
    from app.agent import handle_terminal_work
    from .agent_adapter import as_agent_work
    from .models import Work, WorkStatus

    work = await get_db().get(Work, work_id, execution_options={"include_historized": True})
    if work is None or work.status != WorkStatus.ERROR or work.revision != revision:
        return
    from . import scheduler

    scheduler.cancel(work_id)
    if terminal and work.lease_token is None:
        await handle_terminal_work(as_agent_work(work))


async def observe_coexisting_deletion(work_id: UUID) -> None:
    """Resolve the current tombstone before publishing it to authorized readers."""
    from app.llm import llm_call_service
    from core import websocket
    from .models import Work

    work = await get_db().get(Work, work_id, execution_options={"include_historized": True})
    if work is None or work.deleted_at is None:
        return
    await websocket.emit("work", "delete", {"id": str(work_id), "agent_id": work.agent_id}, None)
    await llm_call_service.cancel_running_calls_for_work_items([work_id])
