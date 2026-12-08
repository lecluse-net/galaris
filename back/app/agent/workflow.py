"""Agent pipeline orchestration independent from the scheduler."""

from __future__ import annotations

from collections.abc import AsyncIterator
from .contracts import AIMessage, AgentWork, WorkPhase, WorkTransition
from .work_port import work_port


def route_to_driver_pipeline(work: AgentWork) -> WorkPhase:
    """Route the admitted objective directly to its selected executor."""
    return work_port.transition(work, WorkTransition.ROUTE_TO_EXECUTION)


async def run_stream(work: AgentWork) -> AsyncIterator[AIMessage]:
    """Run the dispatcher and driver for the OpenAI stream."""
    from . import executor_service

    if not await should_execute(work):
        return
    async for message in executor_service.stream(work):
        yield message


async def should_execute(work: AgentWork) -> bool:
    """Honor the dispatch decision and prevent direct execution of PLAN."""
    from . import dispatcher_service

    if work.paused or work.status == WorkPhase.PLAN:
        return False
    if work.status == WorkPhase.CREATE:
        dispatch_result = await dispatcher_service.run(work)
        if (not dispatch_result.success or dispatch_result.decision.route == "PLAN"
            or dispatch_result.decision.organization == "clarify" or work.paused):
            return False
    return True


async def run_step(work: AgentWork) -> None:
    """Execute exactly the agentic step for the current durable phase."""
    from . import dispatcher_service, executor_service, planner_service

    if work.paused:
        return
    if work.status == WorkPhase.CREATE:
        await dispatcher_service.run(work)
        return
    if work.status == WorkPhase.PLAN:
        await planner_service.advance(work)
        return
    if work.status == WorkPhase.DISPATCH:
        await executor_service.run(work)
