"""Public cross-domain background Work submission contract."""

from types import SimpleNamespace
from uuid import uuid4

import pytest

from app.agent import AgentWorkDraft, submit_background_work
from app.agent.work_port import work_port


@pytest.mark.asyncio
async def test_submit_background_work_uses_registered_port(monkeypatch) -> None:
    work_id = uuid4()
    scheduled = []

    async def create(draft):
        assert draft.agent_id == 7
        return SimpleNamespace(id=work_id)

    monkeypatch.setattr(work_port, "create", create)
    monkeypatch.setattr(work_port, "schedule", lambda value: scheduled.append(value))

    result = await submit_background_work(
        AgentWorkDraft(label="Calendar", objective="Review", ai=True, agent_id=7)
    )

    assert result == work_id
    assert scheduled == [work_id]
