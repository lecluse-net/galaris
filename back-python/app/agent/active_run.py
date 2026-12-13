"""In-memory active-work registry used by stateless per-agent MCP gateways.

Executors push and pop around a run. The implicit per-agent lookup is deliberately
available only when exactly one work item is active, so future concurrency fails closed
instead of attributing an LLM or tool call to an arbitrary sibling run.
"""

from __future__ import annotations

from collections import defaultdict
from uuid import UUID

_active: dict[int, list[UUID]] = defaultdict(list)


def push(agent_id: int | None, work_id: UUID) -> None:
    """Mark ``work_id`` as an active run for ``agent_id``."""
    if agent_id is None:
        return
    _active[agent_id].append(work_id)


def pop(agent_id: int | None, work_id: UUID) -> None:
    """Remove ``work_id`` from the active runs for ``agent_id``."""
    if agent_id is None:
        return
    stack = _active.get(agent_id)
    if not stack:
        return
    try:
        stack.remove(work_id)
    except ValueError:
        pass
    if not stack:
        _active.pop(agent_id, None)


def get_current_work(agent_id: int) -> UUID | None:
    """Return the sole active Work, or no implicit correlation when ambiguous."""
    stack = _active.get(agent_id)
    return stack[0] if stack is not None and len(stack) == 1 else None


def current(agent_id: int) -> UUID | None:
    """Backward-compatible alias for ``get_current_work``."""
    return get_current_work(agent_id)
