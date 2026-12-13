from datetime import date, datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from app.llm import llm_call_service
from app.llm.models import LLMCall
from app.llm.purposes import LLMCallPurpose
from app.work import work_service
from app.work.models import Work, WorkStatus


@pytest.mark.asyncio
@pytest.mark.parametrize("initial_cost,expected_cost", [(0.42, 0.42), (None, 0.84)])
async def test_media_completion_survives_late_failure_and_duplicate_cost(db, monkeypatch, initial_cost, expected_cost):
    from app.llm.media_facade import finish_media_call
    from app.llm.media_contracts import MediaResult

    call = LLMCall(status="running", purpose="multimedia.audio_speak")
    db.add(call)
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())
    await finish_media_call(call.id, MediaResult(state="success", text="ready", cost=initial_cost))
    await finish_media_call(call.id, MediaResult(state="error", error="stale observation", cost=0.01))
    await finish_media_call(call.id, MediaResult(state="success", text="duplicate", cost=0.84))
    await db.refresh(call)
    assert call.status == "completed" and call.error is None
    assert call.response_text == "ready" and call.cost == pytest.approx(expected_cost)


@pytest.mark.asyncio
async def test_archive_call_preserves_accounting_and_emits_websocket(db: AsyncSession, monkeypatch: pytest.MonkeyPatch) -> None:
    from app.conversation.tests.test_service import _scope

    agent, _, _ = await _scope(db)
    work = Work(label="Synthetic archive", agent_id=agent.id, status=WorkStatus.SUCCESS)
    db.add(work)
    await db.flush()
    call = LLMCall(status="completed", completed_at=datetime.now(timezone.utc),
                   prompt="User text", raw_response="Provider payload", cost=.5, total_tokens=12,
                   work_id=work.id)
    running = LLMCall(status="running", raw_response="Still in use")
    db.add_all([call, running])
    await db.commit()
    emit = AsyncMock()
    monkeypatch.setattr(llm_call_service.websocket, "emit", emit)

    assert not await llm_call_service.delete_call(call.id, agent_ids=[])
    with pytest.raises(llm_call_service.InferenceCallDeletionError):
        await llm_call_service.delete_call(running.id)
    assert await llm_call_service.delete_call(call.id, agent_ids=[agent.id])
    assert await llm_call_service.delete_call(call.id)
    assert await llm_call_service.get_call(call.id) is None
    calls, total, summary = await llm_call_service.paginate_history()
    assert calls == [] and total == summary.completed == 0
    assert summary.total_cost == .5
    assert (await llm_call_service.paginate_history(agent_ids=[agent.id]))[2].total_cost == .5
    assert (await llm_call_service.paginate_history(agent_ids=[]))[2].total_cost == 0
    archived = (await db.execute(select(LLMCall).where(LLMCall.id == call.id)
        .execution_options(include_historized=True))).scalar_one()
    assert archived.deleted_at is not None and archived.raw_response == ""
    assert archived.prompt == "User text" and archived.cost == .5 and archived.total_tokens == 12
    emit.assert_awaited_once_with("llm_call", "delete", {
        "id": str(call.id), "agent_id": None, "work_id": str(work.id),
        "conversation_round_id": None, "process_run_id": None,
    }, None)
    await llm_call_service.cleanup_all()
    assert await llm_call_service.get_call(running.id) is running


@pytest.mark.asyncio
async def test_delete_call_returns_false_when_missing(db: AsyncSession) -> None:
    assert await llm_call_service.delete_call(uuid4()) is False


def _history_call(call_id: UUID, started_at: datetime, status: str = "completed") -> LLMCall:
    return LLMCall(
        id=call_id,
        provider_name="test",
        requested_model="test-model",
        effective_model="test-model",
        status=status,
        stream=False,
        started_at=started_at,
    )


def _legacy_conversation_call(round_id: UUID) -> LLMCall:
    now = datetime.now(timezone.utc)
    call = _history_call(uuid4(), now)
    call.conversation_round_id = round_id
    call.purpose = LLMCallPurpose.AGENT_EXEC.value
    call.request_messages = []
    call.prompt = "Hello"
    call.system_prompt = "Conversation prompt"
    call.response_text = "Hi"
    call.reasoning = ""
    call.tool_calls = []
    call.usage = {}
    call.input_tokens = 0
    call.output_tokens = 0
    call.total_tokens = 0
    call.cache_read_tokens = 0
    call.cache_write_tokens = 0
    call.reasoning_tokens = 0
    call.cost = 0.0
    call.inference_cost = 0.0
    call.cost_estimated = True
    call.is_subscription = False
    call.duration = 0.0
    call.created_at = now
    call.updated_at = now
    return call


@pytest.mark.asyncio
async def test_serialize_calls_repairs_legacy_conversation_purposes(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    text_round_id = uuid4()
    audio_round_id = uuid4()

    class FakeRows:
        def all(self) -> list[tuple[UUID, UUID | None]]:
            return [(text_round_id, None), (audio_round_id, uuid4())]

    class SerializeDb:
        async def execute(self, _query: object) -> FakeRows:
            return FakeRows()

    monkeypatch.setattr(llm_call_service, "get_db", lambda: SerializeDb())

    serialized = await llm_call_service.serialize_calls(
        [
            _legacy_conversation_call(text_round_id),
            _legacy_conversation_call(audio_round_id),
        ]
    )

    assert [call.purpose for call in serialized] == [
        LLMCallPurpose.CONVERSATION_TEXT.value,
        LLMCallPurpose.CONVERSATION_AUDIO.value,
    ]


@pytest.mark.asyncio
async def test_paginate_history_is_newest_first_and_excludes_running(db: AsyncSession) -> None:
    now = datetime.now(timezone.utc)
    oldest_id = uuid4()
    middle_id = uuid4()
    newest_id = uuid4()
    oldest = _history_call(oldest_id, now - timedelta(minutes=3))
    oldest.cost = 0.1
    oldest.inference_cost = 0.1
    middle = _history_call(middle_id, now - timedelta(minutes=2), status="error")
    middle.cost = 0.2
    middle.inference_cost = 0.2
    newest = _history_call(newest_id, now - timedelta(minutes=1))
    newest.cost = 0.3
    newest.inference_cost = 0.3
    running = _history_call(uuid4(), now, status="running")
    running.cost = 0.4
    running.inference_cost = 0.4
    db.add_all([oldest, middle, newest, running])
    await db.commit()

    first_page, total, summary = await llm_call_service.paginate_history(page=1, page_size=2)
    second_page, second_total, second_summary = await llm_call_service.paginate_history(
        page=2,
        page_size=2,
    )
    error_page, error_total, error_summary = await llm_call_service.paginate_history(
        page=1,
        page_size=2,
        errors_only=True,
    )

    assert total == second_total == 3
    assert [call.id for call in first_page] == [newest_id, middle_id]
    assert [call.id for call in second_page] == [oldest_id]
    assert summary == second_summary
    assert summary.running == 1
    assert summary.completed == 2
    assert summary.errors == 1
    assert summary.total_cost == pytest.approx(1.0)
    assert summary.total_inference_cost == pytest.approx(1.0)
    assert error_total == 1
    assert [call.id for call in error_page] == [middle_id]
    assert error_summary == summary


@pytest.mark.asyncio
async def test_list_running_calls_is_newest_first_and_excludes_history(db: AsyncSession) -> None:
    now = datetime.now(timezone.utc)
    older_id = uuid4()
    newer_id = uuid4()
    db.add_all([
        _history_call(older_id, now - timedelta(minutes=2), status="running"),
        _history_call(uuid4(), now - timedelta(minutes=1), status="completed"),
        _history_call(newer_id, now, status="running"),
    ])
    await db.commit()

    calls = await llm_call_service.list_running_calls(limit=10)

    assert [call.id for call in calls] == [newer_id, older_id]


@pytest.mark.asyncio
async def test_reconcile_stale_call_preserves_accounting_and_recent_activity(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    now = datetime.now(timezone.utc)
    stale = _history_call(
        uuid4(),
        now - timedelta(hours=2),
        status="running",
    )
    stale.updated_at = now - timedelta(hours=1)
    stale.response_text = "partial output"
    stale.usage = {"prompt_tokens": 120, "completion_tokens": 30}
    stale.input_tokens = 120
    stale.output_tokens = 30
    stale.total_tokens = 150
    stale.cost = 0.42
    recent = _history_call(
        uuid4(),
        now - timedelta(hours=2),
        status="running",
    )
    recent.updated_at = now - timedelta(minutes=1)
    db.add_all([stale, recent])
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())

    reconciled = await llm_call_service.reconcile_stale_running_calls(
        now=now,
        stale_after=timedelta(minutes=30),
    )

    assert reconciled == 1
    await db.refresh(stale)
    await db.refresh(recent)
    assert stale.status == "cancelled"
    assert stale.completed_at == now
    assert stale.response_text == "partial output"
    assert stale.usage == {"prompt_tokens": 120, "completion_tokens": 30}
    assert stale.input_tokens == 120
    assert stale.output_tokens == 30
    assert stale.total_tokens == 150
    assert stale.cost == pytest.approx(0.42)
    assert await db.get(LLMCall, stale.id) is stale
    assert recent.status == "running"

    # A detached finalizer can arrive after reconciliation without a terminal usage block.
    # It must not erase counters already captured by partial stream updates.
    await llm_call_service.finalize_call(
        stale.id,
        trace={},
        status="cancelled",
        error="late stream finalization",
    )
    await db.refresh(stale)
    assert stale.response_text == "partial output"
    assert stale.usage == {"prompt_tokens": 120, "completion_tokens": 30}
    assert stale.total_tokens == 150
    assert stale.cost == pytest.approx(0.42)


@pytest.mark.asyncio
async def test_finalize_subscription_call_keeps_comparable_inference_cost(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    call = _history_call(uuid4(), datetime.now(timezone.utc), status="running")
    call.is_subscription = True
    db.add(call)
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())

    await llm_call_service.finalize_call(
        call.id,
        trace={
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "cost": 0.42,
            }
        },
        raw_response='{"type":"response.completed"}',
        input_rate=2.0,
        output_rate=4.0,
    )

    await db.refresh(call)
    assert call.cost == 0.0
    assert call.inference_cost == pytest.approx(0.42)
    assert call.cost_estimated is False
    assert call.is_subscription is True
    assert call.raw_response == '{"type":"response.completed"}'


@pytest.mark.asyncio
async def test_deleting_work_cancels_call_without_deleting_token_history(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = Work(
        id=uuid4(),
        label="Completed Work",
        status=WorkStatus.SUCCESS,
        ai=True,
    )
    call = _history_call(uuid4(), datetime.now(timezone.utc), status="running")
    call.work_id = work.id
    call.usage = {"total_tokens": 77}
    call.input_tokens = 50
    call.output_tokens = 27
    call.total_tokens = 77
    call.cost = 0.19
    db.add(work)
    await db.flush()
    db.add(call)
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())

    assert await work_service.delete(work.id)

    retained = await db.get(LLMCall, call.id)
    assert retained is not None
    assert retained.status == "cancelled"
    assert retained.completed_at is not None
    assert retained.usage == {"total_tokens": 77}
    assert retained.input_tokens == 50
    assert retained.output_tokens == 27
    assert retained.total_tokens == 77
    assert retained.cost == pytest.approx(0.19)


@pytest.mark.asyncio
async def test_unobserved_stream_with_a_provider_permit_is_not_stale(db: AsyncSession) -> None:
    from app.llm import provider_scheduler

    now = datetime.now(timezone.utc)
    call = _history_call(uuid4(), now - timedelta(minutes=15), status="running")
    db.add(call)
    await db.commit()
    permit = await provider_scheduler.acquire_call(123456, 1, 0, owner=None)
    provider_scheduler.bind_call(call.id, permit)
    try:
        assert await llm_call_service.reconcile_stale_running_calls(
            now=now, stale_after=timedelta(minutes=5),
        ) == 0
        await db.refresh(call)
        assert call.status == "running"
    finally:
        provider_scheduler.release_call(call.id)


@pytest.mark.asyncio
async def test_reconciler_detects_recent_call_linked_to_soft_deleted_work(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    now = datetime.now(timezone.utc)
    work = Work(
        id=uuid4(),
        label="Deleted before trace finalization",
        status=WorkStatus.SUCCESS,
        ai=True,
    )
    call = _history_call(uuid4(), now, status="running")
    call.work_id = work.id
    db.add(work)
    await db.flush()
    db.add(call)
    await db.commit()
    work.soft_delete()
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())

    reconciled = await llm_call_service.reconcile_stale_running_calls(
        now=now,
        stale_after=timedelta(days=1),
    )

    assert reconciled == 1
    await db.refresh(call)
    assert call.status == "cancelled"
    assert call.error == "LLM trace stopped because its work item was deleted."


@pytest.mark.asyncio
async def test_reconciler_immediately_closes_agent_call_of_terminal_work(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    now = datetime.now(timezone.utc)
    work = Work(
        id=uuid4(),
        label="Completed execution",
        status=WorkStatus.SUCCESS,
        ai=True,
    )
    call = _history_call(uuid4(), now - timedelta(minutes=1), status="running")
    call.work_id = work.id
    call.purpose = LLMCallPurpose.AGENT_EXEC
    call.updated_at = now
    db.add(work)
    await db.flush()
    db.add(call)
    await db.commit()
    monkeypatch.setattr(llm_call_service.websocket, "emit", AsyncMock())

    reconciled = await llm_call_service.reconcile_stale_running_calls(
        now=now,
        stale_after=timedelta(days=1),
    )

    assert reconciled == 1
    await db.refresh(call)
    assert call.status == "cancelled"
    assert call.error == (
        "LLM trace stopped after its work item reached terminal status SUCCESS."
    )


@pytest.mark.asyncio
async def test_call_date_range_is_inclusive_and_updates_global_summary(db: AsyncSession) -> None:
    completed = _history_call(
        uuid4(),
        datetime(2025, 2, 1, 0, 0, tzinfo=timezone.utc),
    )
    completed.cost = 0.1
    error = _history_call(
        uuid4(),
        datetime(2025, 3, 1, 23, 59, tzinfo=timezone.utc),
        status="error",
    )
    error.cost = 0.2
    archived = _history_call(uuid4(), datetime(2025, 3, 1, 12, tzinfo=timezone.utc))
    archived.cost = archived.inference_cost = 0.5
    archived.deleted_at = datetime(2025, 3, 2, tzinfo=timezone.utc)
    running = _history_call(
        uuid4(),
        datetime(2025, 3, 2, 0, 0, tzinfo=timezone.utc),
        status="running",
    )
    running.cost = 0.4
    db.add_all([completed, error, archived, running])
    await db.commit()

    calls, total, summary = await llm_call_service.paginate_history(
        page=1,
        page_size=10,
        date_from=date(2025, 2, 1),
        date_to=date(2025, 3, 1),
    )
    running_calls = await llm_call_service.list_running_calls(
        limit=10,
        date_from=date(2025, 2, 1),
        date_to=date(2025, 3, 1),
    )

    assert {call.id for call in calls} == {completed.id, error.id}
    assert total == 2
    assert summary.completed == 1
    assert summary.errors == 1
    assert summary.running == 0
    assert summary.total_cost == pytest.approx(0.8)
    assert summary.total_inference_cost == pytest.approx(0.5)
    assert running_calls == []


@pytest.mark.asyncio
async def test_serialize_call_includes_work_context_and_call_type(db: AsyncSession) -> None:
    now = datetime.now(timezone.utc)
    work = Work(
        id=uuid4(),
        label="Composer le PDF",
        objective="<p>Contrôler l’illustration et composer le PDF final.</p>",
        status=WorkStatus.SUCCESS,
        ai=True,
    )
    call = _history_call(uuid4(), now)
    call.work_id = work.id
    call.purpose = LLMCallPurpose.AGENT_EXEC
    call.prompt = "<system-reminder>Skill catalogue reminder</system-reminder>"
    call.request_messages = [{
        "role": "user",
        "content": [
            {"type": "text", "text": "Contrôler l’illustration"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,eA=="}},
        ],
    }]
    db.add(work)
    await db.flush()
    db.add(call)
    await db.commit()

    payload = await llm_call_service.serialize_call(call)

    assert payload.work_label == "Composer le PDF"
    assert payload.work_status == WorkStatus.SUCCESS.value
    assert payload.prompt == "<p>Contrôler l’illustration et composer le PDF final.</p>"
    assert payload.call_type == "vision"
