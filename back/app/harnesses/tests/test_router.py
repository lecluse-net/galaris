from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.harnesses import router
from app.agent import AgentWorkBlocker, AgentWorkBlockers


@pytest.mark.asyncio
async def test_work_blockers_expose_paused_work_items_and_active_count(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work_id = uuid4()
    monkeypatch.setattr(
        router,
        "get_agent_work_blockers",
        AsyncMock(
            return_value=AgentWorkBlockers(
                paused_work_items=(AgentWorkBlocker(id=work_id, label="Paused work"),),
                active_count=1,
                active_work_items=(AgentWorkBlocker(id=work_id, label="Retry pending"),),
            )
        ),
    )

    result = await router.harness_work_blockers(7)

    assert result.active_count == 1
    assert [(work.id, work.label) for work in result.active_work_items] == [
        (work_id, "Retry pending")
    ]
    assert [(work.id, work.label) for work in result.paused_work_items] == [
        (work_id, "Paused work")
    ]


@pytest.mark.asyncio
async def test_terminate_paused_work_blockers_returns_remaining_state(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    terminate = AsyncMock(return_value=AgentWorkBlockers(active_count=1))
    monkeypatch.setattr(router, "terminate_paused_agent_work_items", terminate)

    result = await router.terminate_harness_paused_work_items(8)

    terminate.assert_awaited_once_with(8)
    assert result.paused_work_items == []
    assert result.active_count == 1
