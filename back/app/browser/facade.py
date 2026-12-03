"""Browser-owned operations for Task receipt verification and resource lifetime."""

from uuid import UUID

from . import service


async def matches_task_browser_receipt(agent_id: int, task_id: UUID, session_id: str, revision: int) -> bool:
    """A saved receipt belongs to the same owned view at this or a later revision."""
    try:
        live = await service.browser_executor.inspect_action(agent_id=agent_id, task_id=task_id, session_id=session_id)
    except service.BrowserExecutorError:
        return False
    current_revision = live.get("revision")
    return (live.get("session_id") == session_id and type(current_revision) is int
            and current_revision >= revision >= 0)


async def close_task_browser_owner(agent_id: int, task_id: UUID) -> None:
    """Close only sessions belonging to this Task and agent."""
    await service.browser_executor.close_owner(agent_id=agent_id, task_id=task_id)
