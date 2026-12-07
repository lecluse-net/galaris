from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from pydantic import ValidationError

from app.agent import AIMessage, AIResult
from app.conversation import (
    ConversationOutcome,
    ConversationRuntimeEvent,
    ConversationTurn,
    controller,
    facade,
    scheduler,
    service,
)


@pytest.mark.asyncio
async def test_superseded_preparation_completes_through_the_freshness_barrier(monkeypatch):
    from app.conversation import ConversationSuperseded

    turn = ConversationTurn(room_id=uuid4(), round_id=uuid4(), agent_id=1,
        language="fr", objective="Old request", messages=())
    @asynccontextmanager
    async def session():
        yield
    events = []
    async def publish(room_id, event):
        events.append(event)
    async def run(current):
        await current.publish_progress(AIMessage(type="tool", tool_name="read", content="source read"))
        raise ConversationSuperseded
    complete = AsyncMock(return_value="SUPERSEDED")
    fail = AsyncMock()
    monkeypatch.setattr(scheduler, "get_db_session", session)
    monkeypatch.setattr(service, "build_turn", AsyncMock(return_value=turn))
    monkeypatch.setattr(service, "complete_round", complete)
    monkeypatch.setattr(service, "fail_round", fail)
    monkeypatch.setattr(facade, "publish_runtime_event", publish)
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(controller, "run", run)
    await scheduler._execute_action(turn.round_id, uuid4())
    outcome = complete.await_args.args[1]
    assert outcome.metadata["interrupted"] is True
    assert outcome.text == ""
    assert outcome.execution_result.messages[0].content == "source read"
    fail.assert_not_awaited()
    assert events[-1].kind == "finished" and events[-1].success is False
    assert events[-1].result.metadata["interrupted_by_new_input"] is True


@pytest.mark.asyncio
@pytest.mark.parametrize("status", ["SUCCEEDED", "SUPERSEDED", "STALE_AFTER_EFFECT", "INTERRUPTED"])
async def test_round_stream_starts_before_the_controller_and_finishes_in_order(
    monkeypatch: pytest.MonkeyPatch,
    status: str,
) -> None:
    round_id = uuid4()
    room_id = uuid4()
    topic_id = uuid4()
    events: list[ConversationRuntimeEvent] = []

    @asynccontextmanager
    async def fake_db_session() -> AsyncIterator[None]:
        yield

    async def build_turn(_round_id: object, *, lease_token: object, should_suspend: object = None) -> ConversationTurn:
        return ConversationTurn(
            room_id=room_id,
            round_id=round_id,
            agent_id=1,
            language="fr",
            objective="Salut",
            messages=(),
            topic_id=topic_id,
        )

    async def publish_runtime_event(
        current_room_id: object,
        event: ConversationRuntimeEvent,
    ) -> None:
        assert current_room_id == room_id
        events.append(event)

    async def run(turn: ConversationTurn) -> ConversationOutcome:
        assert [event.kind for event in events] == ["started"]
        assert turn.publish_progress is not None
        await turn.publish_progress(
            AIMessage(type="text", content="Bon")
        )
        await turn.publish_progress(AIMessage(type="text", content="jour"))
        return ConversationOutcome(
            text="Bonjour",
            execution_result=AIResult(prompt="Salut", result="Bonjour"),
        )

    monkeypatch.setattr(scheduler, "get_db_session", fake_db_session)
    monkeypatch.setattr(service, "build_turn", build_turn)
    monkeypatch.setattr(service, "complete_round", AsyncMock(return_value=status))
    monkeypatch.setattr(service, "fail_round", AsyncMock())
    monkeypatch.setattr(facade, "publish_runtime_event", publish_runtime_event)
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(controller, "run", run)

    await scheduler._execute_action(round_id, uuid4())  # pyright: ignore[reportPrivateUsage]

    assert [event.kind for event in events] == ["started", "message", "message", "finished"]
    assert [event.sequence for event in events] == [0, 1, 2, 3]
    assert {event.topic_id for event in events} == {topic_id}
    assert [event.message.content for event in events[1:3] if event.message] == [
        "Bon",
        "jour",
    ]
    assert events[-1].success is (status == "SUCCEEDED")
    assert events[-1].result is not None
    assert (events[-1].result.metadata.get("interrupted_by_new_input") is True) is (status != "SUCCEEDED")
    assert events[-1].result.result == "Bonjour"
    assert [message.content for message in events[-1].result.messages] == ["Bonjour"]
    completed_outcome = service.complete_round.await_args.args[1]
    assert completed_outcome.execution_result is not None
    assert [
        message.content for message in completed_outcome.execution_result.messages
    ] == ["Bonjour"]


@pytest.mark.asyncio
async def test_tool_only_effect_persists_its_visible_acknowledgement(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    round_id = uuid4()
    room_id = uuid4()
    completed = AsyncMock(return_value="SUCCEEDED")

    @asynccontextmanager
    async def fake_db_session() -> AsyncIterator[None]:
        yield

    async def build_turn(_round_id: object, *, lease_token: object, should_suspend: object = None) -> ConversationTurn:
        return ConversationTurn(
            room_id=room_id,
            round_id=round_id,
            agent_id=1,
            language="fr",
            objective="@work dis bonjour",
            messages=(),
        )

    async def run(_turn: ConversationTurn) -> ConversationOutcome:
        acknowledgement = (
            "J’ai créé et lancé le travail « Dire bonjour ». "
            "Je publierai son résultat ici dès qu’elle sera terminée."
        )
        return ConversationOutcome(
            text=acknowledgement,
            effect_started=True,
            execution_result=AIResult(
                prompt="@work dis bonjour",
                result=acknowledgement,
                messages=[
                    AIMessage(
                        type="tool",
                        tool_name="work_submit",
                        content="Work admission completed",
                    )
                ],
            ),
        )

    monkeypatch.setattr(scheduler, "get_db_session", fake_db_session)
    monkeypatch.setattr(service, "build_turn", build_turn)
    monkeypatch.setattr(service, "complete_round", completed)
    monkeypatch.setattr(service, "fail_round", AsyncMock())
    monkeypatch.setattr(facade, "publish_runtime_event", AsyncMock())
    monkeypatch.setattr(facade, "publish_round_activity", AsyncMock())
    monkeypatch.setattr(controller, "run", run)

    await scheduler._execute_action(round_id, uuid4())  # pyright: ignore[reportPrivateUsage]

    completed_outcome = completed.await_args.args[1]
    assert completed_outcome.execution_result is not None
    assert [
        (message.type, message.content)
        for message in completed_outcome.execution_result.messages
    ] == [
        ("tool", "Work admission completed"),
        (
            "text",
            "J’ai créé et lancé le travail « Dire bonjour ». "
            "Je publierai son résultat ici dès qu’elle sera terminée.",
        ),
    ]


def test_conversation_live_contract_rejects_parallel_message_payloads() -> None:
    round_id = uuid4()
    with pytest.raises(ValidationError, match="must contain an AIMessage"):
        ConversationRuntimeEvent(
            round_id=round_id,
            kind="message",
            sequence=1,
        )
    with pytest.raises(ValidationError, match="Only a snapshot or finished conversation"):
        ConversationRuntimeEvent(
            round_id=round_id,
            kind="started",
            sequence=0,
            result=AIResult(prompt="Test", result="Interdit"),
        )


@pytest.mark.asyncio
@pytest.mark.parametrize("fallback", [False, True])
async def test_cancel_round_cancels_a_local_worker_and_waits_for_cleanup(fallback: bool) -> None:
    round_id = uuid4()
    started = asyncio.Event()
    cancelled = asyncio.Event()

    async def blocked_worker() -> None:
        started.set()
        try:
            await asyncio.Event().wait()
        finally:
            cancelled.set()

    worker = asyncio.create_task(blocked_worker())
    workers = scheduler._notifications if fallback else scheduler._running
    workers[worker] = round_id
    try:
        await started.wait()

        assert await scheduler.cancel_round(round_id)

        assert worker.cancelled()
        assert cancelled.is_set()
    finally:
        workers.pop(worker, None)
        worker.cancel()
        await asyncio.gather(worker, return_exceptions=True)


@pytest.mark.asyncio
async def test_long_rounds_leave_capacity_for_all_three_notification_kinds(monkeypatch):
    from app.conversation import contact_authorization

    release = asyncio.Event()
    first_delivery = asyncio.Event()
    deliveries = []
    two_rounds = asyncio.Event()
    notifications_ready = False
    scanned_empty = asyncio.Event()
    active_rounds = []
    claims = [(uuid4(), uuid4()) for _ in range(2)]

    async def claim():
        return claims.pop() if claims else None

    async def run_round(round_id, _token):
        active_rounds.append(round_id)
        if len(active_rounds) == 2:
            two_rounds.set()
        await release.wait()

    def install_notifications(kind):
        ids = [uuid4() for _ in range(2)]

        async def next_id():
            if not notifications_ready:
                scanned_empty.set()
                return None
            return ids.pop() if ids else None

        async def deliver(_id):
            deliveries.append(kind)
            await first_delivery.wait()

        monkeypatch.setattr(scheduler, f"_claim_{kind}_notification", next_id)
        monkeypatch.setattr(scheduler, f"_execute_{kind}_notification", deliver)

    @asynccontextmanager
    async def session():
        yield

    monkeypatch.setattr(scheduler, "get_db_session", session)
    monkeypatch.setattr(service, "reconcile_terminal_round_llm_calls", AsyncMock(return_value=0))
    monkeypatch.setattr(contact_authorization, "reconcile_contact_authorizations", AsyncMock(return_value=False))
    monkeypatch.setattr(scheduler, "_POLL_SECONDS", .1)
    monkeypatch.setattr(scheduler.settings, "CONVERSATION_WORKER_CONCURRENCY", 2)
    monkeypatch.setattr(scheduler, "_claim", claim)
    monkeypatch.setattr(scheduler, "_execute", run_round)
    for kind in ("round", "work", "process"):
        install_notifications(kind)
    monkeypatch.setattr(scheduler, "_running", {})
    monkeypatch.setattr(scheduler, "_notifications", {})
    monkeypatch.setattr(scheduler, "_loop", asyncio.get_running_loop())
    monkeypatch.setattr(scheduler, "_wake_event", asyncio.Event())
    root = asyncio.create_task(scheduler._run_loop())
    try:
        async with asyncio.timeout(1):
            await two_rounds.wait()
            await scanned_empty.wait()
            # Simulate a remote commit whose wake never reached this process.
            notifications_ready = True
            while not deliveries:
                scheduler.wake()  # Ordinary traffic must not postpone periodic recovery.
                await asyncio.sleep(.01)
            assert len(deliveries) == 1
            first_delivery.set()
            while len(deliveries) < 6:
                await asyncio.sleep(.01)
            assert len(set(deliveries[:3])) == 3
    finally:
        first_delivery.set()
        release.set()
        root.cancel()
        await asyncio.gather(root, *scheduler._running, *scheduler._notifications, return_exceptions=True)


@pytest.mark.asyncio
async def test_round_action_is_cancelled_immediately_after_lease_loss(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    started = asyncio.Event()
    cancelled = asyncio.Event()

    async def blocked_action(_round_id: object, _lease_token: object) -> None:
        started.set()
        try:
            await asyncio.Event().wait()
        finally:
            cancelled.set()

    async def lose_lease(_round_id: object, _lease_token: object) -> None:
        await started.wait()
        raise scheduler.ConversationLeaseLostError("lease lost")

    monkeypatch.setattr(scheduler, "_execute_action", blocked_action)
    monkeypatch.setattr(scheduler, "_heartbeat_round", lose_lease)

    await scheduler._execute(uuid4(), uuid4())  # pyright: ignore[reportPrivateUsage]

    assert cancelled.is_set()


@pytest.mark.asyncio
async def test_round_can_finish_after_a_long_model_and_search_cycle(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A five-minute inference must still leave time to consume search results."""
    completed = asyncio.Event()
    original_timeout = asyncio.timeout
    scale = 1_000

    async def action(_round_id: object, _lease_token: object) -> None:
        await asyncio.sleep(350 / scale)
        completed.set()

    async def heartbeat(_round_id: object, _lease_token: object) -> None:
        await asyncio.Event().wait()

    def scaled_timeout(delay: float | None) -> asyncio.Timeout:
        return original_timeout(None if delay is None else delay / scale)

    fail_timed_out_round = AsyncMock()
    monkeypatch.setattr(scheduler, "_execute_action", action)
    monkeypatch.setattr(scheduler, "_heartbeat_round", heartbeat)
    monkeypatch.setattr(scheduler, "_fail_timed_out_round", fail_timed_out_round)
    monkeypatch.setattr(scheduler.asyncio, "timeout", scaled_timeout)

    await scheduler._execute(uuid4(), uuid4())  # pyright: ignore[reportPrivateUsage]

    assert completed.is_set()
    fail_timed_out_round.assert_not_awaited()


@pytest.mark.asyncio
async def test_round_action_timeout_cancels_runtime_and_releases_durable_round(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    cancelled = asyncio.Event()

    async def blocked(_round_id: object, *_args: object) -> None:
        try:
            await asyncio.Event().wait()
        finally:
            cancelled.set()

    fail_timed_out_round = AsyncMock()
    monkeypatch.setattr(scheduler, "_execute_action", blocked)
    monkeypatch.setattr(scheduler, "_heartbeat_round", blocked)
    monkeypatch.setattr(scheduler, "_fail_timed_out_round", fail_timed_out_round)
    monkeypatch.setattr(scheduler, "_ACTION_TIMEOUT_SECONDS", 0.01)
    round_id = uuid4()
    lease_token = uuid4()

    await scheduler._execute(  # pyright: ignore[reportPrivateUsage]
        round_id, lease_token
    )

    assert cancelled.is_set()
    fail_timed_out_round.assert_awaited_once_with(round_id, lease_token)
