from __future__ import annotations

from typing import TYPE_CHECKING, AsyncIterator
from uuid import UUID

if TYPE_CHECKING:
    from app.agent.contracts import AIMessage
    from app.work.models import Work


def go_next(work_id: UUID, delay: float = 0.0, fast: bool = False) -> None:
    """Ask the durable scheduler to resume pending work processing."""
    from app.work import scheduler as work_scheduler

    work_scheduler.wake(work_id, delay=delay, fast=fast)


async def run_stream(work: "Work") -> "AsyncIterator[AIMessage]":
    """Compatibility wrapper that delegates streaming to the agent facade."""
    from app.agent import stream_workflow
    from .agent_adapter import as_agent_work

    async for message in stream_workflow(as_agent_work(work)):
        yield message
