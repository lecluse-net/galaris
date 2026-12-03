"""Factory adapting the internal Pydantic AI harness to ``AgentDriver``."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from collections.abc import AsyncGenerator, AsyncIterator
from contextlib import aclosing, asynccontextmanager
from importlib.util import find_spec
from typing import cast
from uuid import UUID

from app.agent import HarnessCheckpointError
from app.agent.contracts import (
    AgentDriverSpec,
    AgentEvent,
    AgentRunRequest,
    ExecutionResult,
    HarnessCancellationReceipt,
)
from app.agent.registry import INTERNAL_HARNESS

from .checkpoint import completed_internal_result
from .legacy_task_completion import (
    authorize_completed_legacy_sources, complete_legacy_task, historical_exchange_recovery_required, historical_task_resume,
)


@asynccontextmanager
async def _terminal_delivery(request: AgentRunRequest) -> AsyncGenerator[ExecutionResult | None]:
    result = completed_internal_result(request)
    recover_original = result is None and historical_task_resume(request)
    if result is None and not recover_original:
        yield None
        return
    from . import run_control

    resources = run_control.RunResources()
    await run_control.register(request.run_id, request.task_id, resources)
    try:
        if result is not None:
            await authorize_completed_legacy_sources(request)
        elif recover_original:
            result = await complete_legacy_task(request)
            if result is None and (historical_exchange_recovery_required(request) or find_spec("pydantic_ai") is None):
                raise HarnessCheckpointError(
                    "The original internal Task exchange cannot be verified without its legacy runtime. "
                    "No provider request or tool was replayed."
                )
        yield result
    finally:
        await asyncio.shield(resources.close())
        await run_control.unregister(request.run_id, request.task_id)


@dataclass(frozen=True)
class InternalHarness:
    """Internal harness adapter for the shared ``AgentRunRequest`` contract."""

    spec: AgentDriverSpec = INTERNAL_HARNESS

    async def run(self, request: AgentRunRequest) -> ExecutionResult:
        async with _terminal_delivery(request) as terminal:
            if terminal is not None:
                return terminal
        from .executor import run

        return await run(request)

    async def stream(self, request: AgentRunRequest) -> AsyncIterator[AgentEvent]:
        async with _terminal_delivery(request) as terminal:
            if terminal is not None:
                yield AgentEvent.from_result(terminal)
                return
        from .executor import stream

        async with aclosing(cast(AsyncGenerator[AgentEvent, None], stream(request))) as events:
            async for event in events:
                yield event

    async def cancel(self, run_id: UUID) -> None:
        from .run_control import cancel

        await cancel(run_id)

    async def request_call_recovery(self, run_id: UUID) -> bool:
        from .run_control import request_call_recovery

        return await request_call_recovery(run_id)

    async def request_cancellation(self, run_id: UUID) -> HarnessCancellationReceipt:
        from .run_control import request_cancellation

        return await request_cancellation(run_id)

def create_driver() -> InternalHarness:
    return InternalHarness()
