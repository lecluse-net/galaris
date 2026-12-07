from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from fastapi import HTTPException

from app.harnesses import router, supervision
from app.agent import AgentWorkBlocker, AgentWorkBlockers
from app.harnesses.contracts import HarnessTarget


@pytest.fixture(autouse=True)
def default_configuration(monkeypatch):
    from app.harnesses import skill_sync

    monkeypatch.setattr(skill_sync, "skill_sync_status", AsyncMock(return_value=("not_applicable", None)))
    monkeypatch.setattr(supervision, "skill_sync_status", AsyncMock(return_value=("not_applicable", None)))
    from app.harnesses import configuration
    from app.agent import HarnessExecutionPolicy

    monkeypatch.setattr(configuration, "read_policy", AsyncMock(return_value=(HarnessExecutionPolicy(), 0)))
    monkeypatch.setattr(configuration, "get_provider", lambda code: router.get_provider(code), raising=False)
    async def configured(code):
        return router.get_provider(code).capabilities()
    monkeypatch.setattr(router, "configured_provider_capabilities", configured)
    monkeypatch.setattr(supervision, "configured_provider_capabilities", configured)


@pytest.mark.asyncio
async def test_status_exposes_runtime_manager_unavailability_as_503(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    agent = SimpleNamespace(id=2)
    provider = SimpleNamespace(
        containerized=True,
        capabilities=lambda: frozenset({"status"}),
        status=AsyncMock(side_effect=RuntimeError("manager unavailable")),
    )
    target = HarnessTarget(
        id=uuid4(),
        harness_id=uuid4(),
        agent_id=2,
        name="Codex",
        provider_code="codex",
        driver_code="openai_messages",
        base_url=None,
        model=None,
        revision=1,
        status="ready",
        capabilities=frozenset({"status"}),
    )
    monkeypatch.setattr(supervision, "get_agent_record", AsyncMock(return_value=agent))
    monkeypatch.setattr(router.service, "resolve_target", AsyncMock(return_value=target))
    monkeypatch.setattr(router, "get_provider", lambda _code: provider)
    monkeypatch.setattr(supervision, "get_provider", lambda _code: provider)

    with pytest.raises(HTTPException) as error:
        await router.harness_status(2)

    assert error.value.status_code == 503


@pytest.mark.asyncio
async def test_logs_return_persisted_diagnostic_while_runtime_is_not_ready(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    provider = SimpleNamespace(
        capabilities=lambda: frozenset({"logs"}),
        logs=AsyncMock(),
    )
    target = HarnessTarget(
        id=uuid4(),
        harness_id=uuid4(),
        agent_id=2,
        name="Hermes Agent",
        provider_code="hermes",
        driver_code="hermes",
        base_url=None,
        model=None,
        revision=1,
        status="error",
        last_error="The previous runtime could not be removed.",
        capabilities=frozenset({"logs"}),
    )
    monkeypatch.setattr(router, "get_provider", lambda _code: provider)
    monkeypatch.setattr(
        supervision,
        "selected",
        AsyncMock(return_value=(SimpleNamespace(id=2), target, provider)),
    )

    result = await router.harness_logs(2, lines=300)

    assert result.lines == ["The previous runtime could not be removed."]
    provider.logs.assert_not_awaited()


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
