"""Deep Chat admission and durable replay through the normal Chat endpoints."""

import asyncio
import json
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import func, select

from app.agent import AgentEvent, AIMessage, ExecutionResult
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.conversation import deep
from app.conversation.models import ConversationRoundMessage, DeepSession, DeepSubmission
from app.messenger import Message, create_internal_room
from app.llm import LLM, deep_inference_scope, llm_call_service
from app.work import Work
from core.database import get_db_session

pytestmark = pytest.mark.asyncio


async def send(context, room, text, request_id=None, **options):
    response = await context["client"].post(
        f"/api/chat/rooms/{room}/messages", headers=context["headers"],
        json={"text": text, "client_message_id": str(request_id or uuid4()), "language": "en", **options},
    )
    assert response.status_code == 201, response.text
    return response.json()["id"]


async def room_info(context, room):
    response = await context["client"].get(f"/api/chat/rooms/{room}/deep", headers=context["headers"])
    assert response.status_code == 200, response.text
    return response.json()


async def test_python_deep_workers_leave_rust_owned_waits_and_leases_untouched(attachment_context, monkeypatch):
    from app.agent import Agent
    from app.connection import Connection
    from app.connection.models import ConnectionFunctionState
    from app.services import ServiceModel, authorization
    from app.services.authorization_models import ActionAuthorization
    from app.services.authorization_notifications import reconcile_authorizations

    context = attachment_context
    rust_waiting_room = context["room_id"]
    agent_id = context["agent_id"]
    async with get_db_session():
        queued_room = await create_internal_room(actor_user_id=context["user_id"], agent_id=agent_id)
        active_room = await create_internal_room(actor_user_id=context["user_id"], agent_id=agent_id)
        legacy_room = await create_internal_room(actor_user_id=context["user_id"], agent_id=agent_id)
    assert queued_room and active_room and legacy_room
    waiting_message = await send(context, rust_waiting_room, "@deep Synthetic approval wait")
    expired_message = await send(context, rust_waiting_room, "Synthetic expired lease")
    queued_message = await send(context, queued_room.id, "@deep Synthetic Rust queue")
    active_message = await send(context, active_room.id, "@deep Synthetic live Rust lease")
    legacy_message = await send(context, legacy_room.id, "@deep Synthetic Python approval wait")
    expired_at = datetime.now(timezone.utc) - timedelta(minutes=1)
    live_until = datetime.now(timezone.utc) + timedelta(minutes=5)

    async with get_db_session() as db:
        messages = {
            str(item.message_id): (item, session)
            for item, session in (await db.execute(
                select(DeepSubmission, DeepSession).join(DeepSession).where(DeepSubmission.message_id.in_(
                    [UUID(message) for message in (
                        waiting_message, expired_message, queued_message, active_message, legacy_message,
                    )],
                )),
            )).all()
        }
        waiting, waiting_session = messages[waiting_message]
        expired, _ = messages[expired_message]
        queued, queued_session = messages[queued_message]
        active, active_session = messages[active_message]
        legacy, legacy_session = messages[legacy_message]
        for session in (waiting_session, queued_session, active_session):
            session.driver_code = "claude_embedded"
            session.target = {**session.target, "metadata": {"rust_native_text": True}}
        legacy_session.driver_code = "claude_embedded"
        # A JSON string is historical metadata, not the Rust ownership bit.
        legacy_session.target = {**legacy_session.target, "metadata": {"rust_native_text": "true"}}
        waiting.state = legacy.state = "waiting_approval"
        waiting.encrypted_checkpoint = "synthetic-opaque-rust-checkpoint"
        expired.state = active.state = "running"
        expired.lease_token, expired.lease_until = uuid4(), expired_at
        active.lease_token, active.lease_until = uuid4(), live_until
        expired_token, active_token = expired.lease_token, active.lease_token
        await db.commit()

    native_context = f"deep:{waiting_session.id}:submission:{waiting.id}"
    legacy_context = f"deep:{legacy_session.id}:submission:{legacy.id}"
    pending = AsyncMock(return_value=False)
    monkeypatch.setattr(deep, "authorization_context_pending", pending)
    assert await deep._wake_authorization_context(agent_id, native_context)
    pending.assert_not_awaited()
    assert await deep._wake_authorization_context(agent_id, legacy_context)
    pending.assert_awaited_once_with(agent_id, legacy_context)

    assert await deep._claim() == (legacy.id, legacy_room.id)
    assert await deep._claim() is None
    assert await deep._heartbeat(active.id, active_token) == "lost"
    await deep._persist(expired.id, rust_waiting_room, [("text", {"content": "Synthetic late output"})],
                        state="interrupted", lease_token=expired_token, recover_interrupted=True)
    launch = AsyncMock()
    monkeypatch.setattr(deep, "_send", launch)
    await deep._run(active.id, active_room.id)
    launch.assert_not_awaited()

    async with get_db_session() as db:
        assert await deep._authorization_scope(agent_id, native_context) == {
            "room": str(rust_waiting_room), "workspace": "", "requester": context["user_id"],
            "submission": str(waiting.id),
        }
        assert not await deep._python_authorization_dispatch(agent_id, native_context)
        assert await deep._python_authorization_dispatch(agent_id, legacy_context)
        assert not await deep._can_commit_reply(active.id, active_token)
        with pytest.raises(PermissionError):
            await deep.authorize_deep_runtime(waiting_session.id, agent_id, admitted_claude=True)
        saved = {
            row.id: row for row in (await db.scalars(select(DeepSubmission).where(
                DeepSubmission.id.in_([waiting.id, expired.id, queued.id, active.id, legacy.id]),
            ))).all()
        }
        assert saved[waiting.id].state == "waiting_approval" and saved[waiting.id].lease_token is None
        assert saved[waiting.id].encrypted_checkpoint == "synthetic-opaque-rust-checkpoint"
        assert saved[expired.id].state == "running" and saved[expired.id].lease_until == expired_at
        assert saved[expired.id].lease_token == expired_token and saved[expired.id].last_sequence == 0
        assert saved[queued.id].state == "queued" and saved[queued.id].lease_token is None
        assert saved[active.id].state == "running" and saved[active.id].lease_until == live_until
        assert saved[active.id].lease_token == active_token
        assert saved[legacy.id].state == "running" and saved[legacy.id].lease_token is not None

        agent = await db.get(Agent, agent_id)
        directory = await db.scalar(select(ServiceModel).where(ServiceModel.code == "agent"))
        assert agent is not None and directory is not None
        connection = Connection(agent_id=agent_id, service_id=directory.id, active=True)
        db.add(connection)
        await db.flush()
        db.add(ConnectionFunctionState(
            connection_id=connection.id, function_name="team_list", enabled=True, state="ask",
        ))
        now = datetime.now(timezone.utc)
        approval = ActionAuthorization(
            operation_key=uuid4().hex, agent_id=agent_id, approver_user_id=context["user_id"],
            service_id=directory.id, connection_id=connection.id, source="mcp",
            capability_kind="tool", capability_name="team_list", runtime="internal", context_key=native_context,
            fingerprint="synthetic", configuration_fingerprint="synthetic", policy_source="connection",
            mode="ask", status="approved", decision_source="human", policy_version=agent.authorization_version,
            preview="Synthetic approval", expires_at=now + timedelta(minutes=5), decided_at=now, wake_due_at=now,
        )
        db.add(approval)
        await db.commit()

    monkeypatch.setitem(authorization._context_guards, "deep", deep._authorization_scope)
    monkeypatch.setitem(authorization._authorization_wakers, "conversation-deep", deep._wake_authorization_context)
    await reconcile_authorizations()
    async with get_db_session() as db:
        decision = await db.get(ActionAuthorization, approval.id)
        parked = await db.get(DeepSubmission, waiting.id)
        assert decision is not None and decision.status == "approved" and decision.wake_due_at is None
        assert parked is not None and parked.state == "waiting_approval" and parked.lease_token is None


@pytest.mark.parametrize("stop_first", [True, False], ids=["stop-commits-first", "reply-commits-first"])
@pytest.mark.parametrize("replace", [False, True], ids=["stop", "new-message"])
async def test_deep_stop_and_reply_have_one_durable_winner(attachment_context, monkeypatch, stop_first, replace):
    from app.messenger.facade import MessengerFacade

    context = attachment_context
    room = context["room_id"]
    entered = asyncio.Event()
    release = asyncio.Event()
    record = MessengerFacade._record

    async def generate(**request):
        yield AgentEvent.from_result(ExecutionResult(prompt=request["objective"], success=True, result="Synthetic final reply."))

    async def pause_at_publication(self, *args, **kwargs):
        if stop_first:
            entered.set()
            await release.wait()
            return await record(self, *args, **kwargs)
        reply = await record(self, *args, **kwargs)
        entered.set()
        await release.wait()
        return reply

    monkeypatch.setattr(deep, "stream_deep_submission", generate)
    monkeypatch.setattr(MessengerFacade, "_record", pause_at_publication)
    await send(context, room, "@deep Synthetic concurrent stop")
    claim = await deep._claim()
    assert claim is not None
    worker = asyncio.create_task(deep._run(*claim))
    try:
        await asyncio.wait_for(entered.wait(), timeout=5)
        if replace:
            await send(context, room, "Synthetic replacement")
        else:
            stop = await context["client"].post(f"/api/chat/rooms/{room}/deep/{claim[0]}/stop", headers=context["headers"])
            assert stop.status_code == 204
        snapshot = (await room_info(context, room))["submissions"][0]
        assert snapshot["stop_requested"] is stop_first
    finally:
        release.set()
        await asyncio.wait_for(worker, timeout=10)

    terminal = (await room_info(context, room))["submissions"][0]
    assert terminal["state"] == ("interrupted" if stop_first else "completed")
    async with get_db_session() as db:
        replies = list(await db.scalars(select(Message.id).where(
            Message.metadata_["deep_submission"].astext == str(claim[0]),
        )))
    assert [str(reply) for reply in replies] == ([] if stop_first else [terminal["response_message_id"]])


@pytest.mark.parametrize("original_state", ["queued", "claimed", "delayed"])
async def test_deep_only_sends_latest_queued_message_and_ignores_retries(attachment_context, monkeypatch, original_state):
    from app import conversation

    context = attachment_context
    room = context["room_id"]
    calls = []

    async def generate(**request):
        calls.append(request["objective"])
        yield AgentEvent.from_result(ExecutionResult(prompt=request["objective"], result="Synthetic reply", success=True))

    monkeypatch.setattr(deep, "stream_deep_submission", generate)
    original_request_id = uuid4()
    latest_text = "  Synthetic replacement\n    @work is literal  "
    if original_state == "delayed":
        journaled, release = asyncio.Event(), asyncio.Event()
        admit = conversation.admit_deep_input

        async def delay_first(message, **scope):
            if message.remote_message_id == str(original_request_id):
                journaled.set()
                await release.wait()
            return await admit(message, **scope)

        monkeypatch.setattr(conversation, "admit_deep_input", delay_first)
        async with asyncio.timeout(10), asyncio.TaskGroup() as requests:
            delayed = requests.create_task(send(context, room, "@deep Synthetic original", original_request_id))
            await journaled.wait()
            latest = await send(context, room, f"@deep {latest_text}")
            release.set()
        original = delayed.result()
    else:
        original = await send(context, room, "@deep Synthetic original", original_request_id)
        original_claim = await deep._claim() if original_state == "claimed" else None
        latest = await send(context, room, latest_text)
        if original_claim is not None:
            await deep._run(*original_claim)
    assert await send(context, room, "@deep Synthetic original", original_request_id) == original
    await deep._run(*(await deep._claim()))
    assert await deep._claim() is None

    submissions = {item["message_id"]: item for item in (await room_info(context, room))["submissions"]}
    previous, current = submissions[original], submissions[latest]
    assert previous["state"] == ("interrupted" if original_state == "claimed" else "cancelled")
    assert previous["response_message_id"] is None
    assert current["state"] == "completed"
    assert current["response_message_id"]
    assert calls == [latest_text]


async def test_deep_call_recovery_waits_for_live_provider_permit(attachment_context):
    from app.llm.models import LLMCall, LLMProviderPermit
    from app.llm.provider_models import LLMProvider

    context = attachment_context
    room = context["room_id"]
    await send(context, room, "@deep Synthetic trace recovery")
    claim = await deep._claim()
    assert claim is not None
    submission_id, _ = claim
    async with get_db_session() as db:
        submission = await db.get(DeepSubmission, submission_id)
        assert submission is not None and submission.lease_token is not None
        token = submission.lease_token
        provider = LLMProvider(name="Synthetic trace recovery", provider_type="openai_compatible",
                               base_url="http://synthetic.example.test", is_active=True)
        call = LLMCall(deep_submission_id=submission_id, deep_session_id=submission.session_id, status="running",
                       response_text="Synthetic partial text", upstream_request_id="synthetic-provider-receipt",
                       usage={"total_tokens": 12}, total_tokens=12)
        db.add_all([provider, call])
        await db.flush()
        call_id = call.id
        db.add(LLMProviderPermit(call_id=call_id, provider_id=provider.id, priority=0,
                                 expires_at=datetime.now(timezone.utc) - timedelta(seconds=1)))

    async with get_db_session() as db:
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(days=1)) == 0
        permit = await db.get(LLMProviderPermit, call_id)
        assert permit is not None
        permit.expires_at = datetime.now(timezone.utc) + timedelta(minutes=1)
    await deep._persist(submission_id, room, [], state="interrupted", lease_token=token)
    async with get_db_session() as db:
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(days=1)) == 0
        assert (await db.get(LLMCall, call_id)).status == "running"
        permit = await db.get(LLMProviderPermit, call_id)
        assert permit is not None
        permit.expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)

    async with get_db_session() as db:
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(days=1)) == 1
        assert await db.get(LLMProviderPermit, call_id) is None
        call = await db.get(LLMCall, call_id)
        assert call is not None and call.status == "cancelled" and call.completed_at is not None
        assert call.response_text == "Synthetic partial text" and call.total_tokens == 12
        assert call.upstream_request_id == "synthetic-provider-receipt"
        assert await llm_call_service.reconcile_stale_running_calls(stale_after=timedelta(days=1)) == 0


@pytest.mark.parametrize("stop_during_tool", [False, True], ids=["silent-stream", "stop-with-tool"])
async def test_stalled_deep_releases_room_and_keeps_partial_activity(attachment_context, monkeypatch, stop_during_tool):
    context = attachment_context
    room = context["room_id"]
    entered = asyncio.Event()
    release = asyncio.Event()
    calls = []

    async def generate(**request):
        calls.append(request["objective"])
        if request["objective"] == "Synthetic stalled turn":
            yield AgentEvent.from_message(AIMessage(type="text", content="Synthetic partial reply"))
            lock = request["tool_lock"] if stop_during_tool else asyncio.Lock()
            async with lock:
                entered.set()
                try:
                    await asyncio.Future()
                except asyncio.CancelledError:
                    await release.wait()
            return
        yield AgentEvent.from_result(ExecutionResult(prompt=request["objective"], result="Synthetic next reply.", success=True))

    monkeypatch.setattr(deep, "stream_deep_submission", generate)
    monkeypatch.setattr(deep, "_HEARTBEAT_SECONDS", 0.02, raising=False)
    monkeypatch.setattr(deep, "_PROGRESS_TIMEOUT_SECONDS", 0.35, raising=False)
    monkeypatch.setattr(deep, "_STOP_TOOL_GRACE_SECONDS", 0.15, raising=False)
    monkeypatch.setattr(deep, "_CANCEL_WAIT_SECONDS", 0.08, raising=False)
    await send(context, room, "@deep Synthetic stalled turn")
    claim = await deep._claim()
    assert claim is not None
    if stop_during_tool:
        async with get_db_session() as db:
            item = await db.get(DeepSubmission, claim[0])
            session = await db.get(DeepSession, item.session_id)
            session.driver_code = "claude_embedded"
    worker = asyncio.create_task(deep._run(*claim))
    try:
        async with asyncio.timeout(1.5):
            await entered.wait()
            if stop_during_tool:
                response = await context["client"].post(
                    f"/api/chat/rooms/{room}/deep/{claim[0]}/stop", headers=context["headers"],
                )
                assert response.status_code == 204
            await asyncio.shield(worker)
        await send(context, room, "Synthetic follow-up")
        first, second = (await room_info(context, room))["submissions"]
        assert first["state"] == "failed" and first["response_message_id"] is None
        assert first["failure"]["code"] == ("effect_unknown" if stop_during_tool else "timeout")
        events = await context["client"].get(
            f"/api/chat/rooms/{room}/deep/{first['id']}/events", headers=context["headers"],
        )
        assert events.status_code == 200
        assert any(event["kind"] == "text" and event["payload"]["content"] == "Synthetic partial reply"
                   for event in events.json())
        assert second["state"] == "queued"
        next_claim = await deep._claim()
        assert next_claim is not None
        await deep._run(*next_claim)
        first, second = (await room_info(context, room))["submissions"]
        assert first["state"] == "failed" and second["state"] == "completed"
        assert calls == ["Synthetic stalled turn", "Synthetic follow-up"]
    finally:
        release.set()
        if not worker.done():
            worker.cancel()
        await asyncio.gather(worker, return_exceptions=True)
        await deep.stop_deep()


@pytest.mark.parametrize("expired", [False, True], ids=["worker-error", "expired-lease"])
async def test_deep_recovers_a_reply_already_recorded_in_messenger(attachment_context, monkeypatch, expired):
    context = attachment_context
    room = context["room_id"]
    history = []

    async def generate(**request):
        history.append(request["history"])
        yield AgentEvent.from_result(ExecutionResult(prompt=request["objective"], result="Synthetic durable reply."))

    monkeypatch.setattr(deep, "stream_deep_submission", generate)
    await send(context, room, "@deep First request")
    claim = await deep._claim()
    assert claim is not None
    submission_id, _ = claim
    persist = deep._persist

    async def lose_worker(*args, **kwargs):
        if kwargs.get("response_message_id") is not None:
            if expired:
                async with get_db_session() as db:
                    active = await db.get(DeepSubmission, submission_id)
                    active.lease_until = datetime.now(timezone.utc) - timedelta(seconds=1)
                return
            raise RuntimeError("Synthetic interruption after outbound commit")
        await persist(*args, **kwargs)

    with monkeypatch.context() as fault:
        fault.setattr(deep, "_persist", lose_worker)
        await deep._run(*claim)

    await send(context, room, "Follow-up request")
    next_claim = await deep._claim()
    assert next_claim is not None
    await deep._run(*next_claim)

    first, second = (await room_info(context, room))["submissions"]
    assert first["state"] == second["state"] == "completed"
    async with get_db_session() as db:
        receipts = (await db.scalars(select(Message).where(
            Message.metadata_["deep_submission"].astext == str(submission_id),
        ))).all()
        [receipt] = receipts
        assert first["response_message_id"] == str(receipt.id)
    assert len(history) == 2 and history[1][-1]["text"] == "Synthetic durable reply."


@pytest.mark.parametrize("inline_command", [False, True], ids=["standalone", "prefixed"])
async def test_deep_toggle_bypasses_rounds_and_replays_from_event_cursor(attachment_context, monkeypatch, inline_command):
    context = attachment_context
    room = context["room_id"]
    literal = "  Build the sample @work\n    keep this indentation  "
    pending = asyncio.Event()
    finish = asyncio.Event()

    async def synthetic_harness(**request):
        assert request["objective"] == literal
        assert request["room_id"] == room
        yield AgentEvent.from_message(AIMessage(type="text", content="Synthetic "))
        yield AgentEvent.from_message(AIMessage(type="tool", content="Completed", tool_name="Fixture"))
        yield AgentEvent.from_message(AIMessage(type="text", content="answer."))
        pending.set()
        await finish.wait()
        yield AgentEvent.from_result(ExecutionResult(prompt=request["objective"], success=True, result="Synthetic answer."))

    monkeypatch.setattr(deep, "stream_deep_submission", synthetic_harness)
    if not inline_command:
        command_id = uuid4()
        await send(context, room, "@deep", command_id)
        await send(context, room, "@deep", command_id)
        assert (await room_info(context, room))["enabled"]

    first_input = f"@Deep\n{literal}" if inline_command else literal
    request_id = uuid4()
    message_id = await send(context, room, first_input, request_id)
    assert await send(context, room, first_input, request_id) == message_id
    activated = await room_info(context, room)
    assert activated["enabled"]
    [submission] = activated["submissions"]
    assert submission["state"] == "queued"
    assert submission["message_id"] == message_id
    assert not submission["has_activity"]
    async with get_db_session() as db:
        assert await db.scalar(select(func.count(ConversationRoundMessage.message_id))) == 0
        assert await db.scalar(select(func.count(Work.id)).where(Work.agent_id == context["agent_id"])) == 0

    claim = await deep._claim()
    assert str(claim[0]) == submission["id"]
    async with asyncio.timeout(10), asyncio.TaskGroup() as workers:
        workers.create_task(deep._run(*claim))
        await pending.wait()
        async with asyncio.timeout(2):
            while True:
                current = await context["client"].get(
                    f"/api/chat/rooms/{room}/deep/{submission['id']}/events", headers=context["headers"],
                )
                assert current.status_code == 200, current.text
                if len(current.json()) == 3:
                    break
                await asyncio.sleep(0.025)
        assert [item["kind"] for item in current.json()] == ["text", "activity", "text"]
        assert current.json()[-1]["payload"] == {"content": "answer."}
        [running] = (await room_info(context, room))["submissions"]
        assert running["state"] == "running" and not running["response_message_id"]
        finish.set()
    [finished] = (await room_info(context, room))["submissions"]
    assert finished["state"] == "completed"
    assert finished["response_message_id"]
    assert finished["has_activity"]

    response = await context["client"].get(
        f"/api/chat/rooms/{room}/deep/{submission['id']}/events", headers=context["headers"],
        params={"after": 1},
    )
    assert response.status_code == 200, response.text
    assert [(item["sequence"], item["kind"]) for item in response.json()] == [(2, "activity"), (3, "text")]

    if inline_command:
        second_id = await send(context, room, "@deep Continue the sample")
        continued = await room_info(context, room)
        assert continued["enabled"]
        _, second = continued["submissions"]
        assert second["message_id"] == second_id
        assert second["session_id"] == submission["session_id"]

    await send(context, room, "@deep")
    assert not (await room_info(context, room))["enabled"]
    await send(context, room, "Use the standard conversation and explain @deep")
    assert len((await room_info(context, room))["submissions"]) == (2 if inline_command else 1)
    async with get_db_session() as db:
        assert await db.scalar(select(func.count(ConversationRoundMessage.message_id))) == 1


@pytest.mark.parametrize("multipart", [False, True], ids=["text", "attachments"])
async def test_composer_sends_literal_deep_input_and_normalizes_standard_text(attachment_context, multipart):
    context = attachment_context
    room = context["room_id"]
    raw = "  @topic   Explain the sample.\n    Keep indentation.  "

    async def post(text, request_id):
        values = {"text": text, "client_message_id": str(request_id), "text_format": "composer_with_topic"}
        if multipart:
            response = await context["client"].post(
                f"/api/chat/rooms/{room}/attachments", headers=context["headers"],
                data={"composer_text": json.dumps(text), "client_message_id": str(request_id),
                      "text_format": values["text_format"]},
                files={"files": ("sample.txt", b"Synthetic attachment.", "text/plain")},
            )
            assert response.status_code == 201, response.text
            return response.json()["id"]
        return await send(context, room, text, request_id, text_format=values["text_format"])

    await send(context, room, "@deep")
    direct = await post(raw, uuid4())
    await send(context, room, "@deep")
    standard_client_id = uuid4()
    standard = await post(raw, standard_client_id)
    await send(context, room, "@deep")
    assert await post(raw, standard_client_id) == standard
    [submission] = (await room_info(context, room))["submissions"]
    assert submission["message_id"] == direct
    async with get_db_session() as db:
        deep_message = await db.get(Message, UUID(direct))
        standard_message = await db.get(Message, UUID(standard))
        assert deep_message.text == raw
        assert standard_message.text == "Explain the sample.\n    Keep indentation."
        assert await db.scalar(select(ConversationRoundMessage.message_id).where(
            ConversationRoundMessage.message_id == UUID(standard), ConversationRoundMessage.role == "input",
        )) == UUID(standard)


async def test_standard_composer_retry_keeps_its_route_after_deep_is_enabled(attachment_context, monkeypatch):
    from app import conversation

    context = attachment_context
    room = context["room_id"]
    request_id = uuid4()
    raw = "  @topic  Synthetic standard request.  "

    async def interrupt_admission(*args, **kwargs):
        raise PermissionError("Synthetic interruption after journaling and before routing")

    with monkeypatch.context() as fault:
        fault.setattr(conversation, "admit_deep_input", interrupt_admission)
        response = await context["client"].post(
            f"/api/chat/rooms/{room}/messages", headers=context["headers"],
            json={"text": raw, "client_message_id": str(request_id), "text_format": "composer_with_topic",
                  "expected_deep": False},
        )
    assert response.status_code == 409

    await send(context, room, "@deep")
    message_id = UUID(await send(context, room, raw, request_id, text_format="composer_with_topic", expected_deep=True))
    assert (await room_info(context, room))["submissions"] == []
    async with get_db_session() as db:
        assert await db.scalar(select(ConversationRoundMessage.message_id).where(
            ConversationRoundMessage.message_id == message_id, ConversationRoundMessage.role == "input",
        )) == message_id
        assert await db.scalar(select(Message.text).where(Message.id == message_id)) == "Synthetic standard request."


@pytest.mark.parametrize("enabled", [False, True], ids=["switched-to-standard", "switched-to-deep"])
@pytest.mark.parametrize("multipart", [False, True], ids=["text", "attachment"])
async def test_stale_mode_keeps_the_request_out_of_both_routes(attachment_context, enabled, multipart):
    context = attachment_context
    room = context["room_id"]
    text = "  @work Explicit synthetic input.\n    Keep indentation.  "
    request_id = str(uuid4())
    if enabled:
        await send(context, room, "@deep")

    async def post(message, expected_deep):
        fields = {"client_message_id": request_id, "text_format": "composer", "expected_deep": expected_deep}
        if multipart:
            return await context["client"].post(
                f"/api/chat/rooms/{room}/attachments", headers=context["headers"],
                data={**fields, "expected_deep": str(expected_deep).lower(), "composer_text": json.dumps(message)},
                files={"files": ("sample.txt", b"Synthetic attachment.", "text/plain")},
            )
        return await context["client"].post(f"/api/chat/rooms/{room}/messages", headers=context["headers"],
            json={**fields, "text": message})

    rejected = await post(text, not enabled)
    assert rejected.status_code == 409, rejected.text
    assert rejected.json()["detail"] == {"code": "chat_mode_changed", "deep_enabled": enabled}
    async with get_db_session() as db:
        assert await db.scalar(select(Message.id).where(Message.remote_message_id == request_id)) is None
        assert await db.scalar(select(func.count(ConversationRoundMessage.message_id))) == 0
        assert await db.scalar(select(func.count(Work.id)).where(Work.agent_id == context["agent_id"])) == 0
    assert (await room_info(context, room))["submissions"] == []

    accepted = await post(text, enabled)
    assert accepted.status_code == 201, accepted.text
    if enabled:
        [submission] = (await room_info(context, room))["submissions"]
        assert submission["message_id"] == accepted.json()["id"]
    else:
        assert (await room_info(context, room))["submissions"] == []
        async with get_db_session() as db:
            assert await db.scalar(select(ConversationRoundMessage.message_id).where(
                ConversationRoundMessage.message_id == UUID(accepted.json()["id"]),
                ConversationRoundMessage.role == "input",
            )) is not None
        # A prefixed message still explicitly opens Deep, even if the expected mode is stale.
        inline_id = await send(context, room, "@deep Synthetic direct request.", expected_deep=True)
        [submission] = (await room_info(context, room))["submissions"]
        assert submission["message_id"] == inline_id
    await send(context, room, "@deep")
    duplicate = await post(text, True)
    assert duplicate.status_code == 201 and duplicate.json()["id"] == accepted.json()["id"]


@pytest.mark.parametrize("enabled", [False, True], ids=["now-standard", "now-deep"])
async def test_standalone_deep_rejects_a_stale_toggle_and_preserves_the_receipt(attachment_context, enabled):
    context, request_id = attachment_context, uuid4()
    room = context["room_id"]
    if enabled:
        await send(context, room, "@deep")

    text = "  @Deep \n  "
    stale = await context["client"].post(
        f"/api/chat/rooms/{room}/messages", headers=context["headers"],
        json={"text": text, "client_message_id": str(request_id), "expected_deep": not enabled},
    )
    assert stale.status_code == 409, stale.text
    assert stale.json()["detail"] == {"code": "chat_mode_changed", "deep_enabled": enabled}
    async with get_db_session() as db:
        assert await db.scalar(select(Message.id).where(Message.remote_message_id == str(request_id))) is None
    assert (await room_info(context, room))["enabled"] is enabled

    accepted = await send(context, room, text, request_id, expected_deep=enabled)
    assert await send(context, room, text, request_id, expected_deep=enabled) == accepted
    info = await room_info(context, room)
    assert info["enabled"] is not enabled
    assert info["submissions"] == []


async def test_two_confirmed_deep_enables_set_the_same_mode(attachment_context, monkeypatch):
    from app import conversation

    context, delayed_request = attachment_context, uuid4()
    room = context["room_id"]
    journaled, release = asyncio.Event(), asyncio.Event()
    admit = conversation.admit_deep_input

    async def delay_first_toggle(message, **scope):
        if message.remote_message_id == str(delayed_request):
            journaled.set()
            await release.wait()
        return await admit(message, **scope)

    monkeypatch.setattr(conversation, "admit_deep_input", delay_first_toggle)
    async with asyncio.timeout(10), asyncio.TaskGroup() as requests:
        requests.create_task(send(context, room, "@deep", delayed_request, expected_deep=False))
        await journaled.wait()
        await send(context, room, "@deep", expected_deep=False)
        assert (await room_info(context, room))["enabled"]
        release.set()
    assert (await room_info(context, room))["enabled"]


@pytest.mark.parametrize(("original_text", "initial_enabled", "later_request", "final_enabled"), [
    ("@deep", False, None, False),
    ("@deep", True, "@deep Continue the synthetic exchange.", True),
    ("@deep", True, "Explain the literal @deep syntax.", False),
    ("@deep Old synthetic request.", False, None, False),
], ids=["later-toggle", "later-direct-request", "later-ordinary-message", "interrupted-direct-request"])
async def test_retried_deep_command_respects_the_newer_mode_command(
    attachment_context, monkeypatch, original_text, initial_enabled, later_request, final_enabled,
):
    from app import conversation

    context, request_id = attachment_context, uuid4()
    room = context["room_id"]
    if initial_enabled:
        await send(context, room, "@deep", expected_deep=False)

    async def interrupt_admission(*args, **kwargs):
        raise PermissionError("Synthetic interruption after the command was journaled")

    with monkeypatch.context() as fault:
        fault.setattr(conversation, "admit_deep_input", interrupt_admission)
        response = await context["client"].post(
            f"/api/chat/rooms/{room}/messages", headers=context["headers"],
            json={"text": original_text, "client_message_id": str(request_id), "expected_deep": initial_enabled},
        )
    assert response.status_code == 409
    assert response.json()["detail"] == "Synthetic interruption after the command was journaled"
    async with get_db_session() as db:
        accepted = await db.scalar(select(Message.id).where(Message.remote_message_id == str(request_id)))
    assert accepted is not None

    expected_submissions = []
    if later_request is not None:
        expected_submissions.append(await send(context, room, later_request))
    else:
        await send(context, room, "@deep", expected_deep=False)
        await send(context, room, "@deep", expected_deep=True)
    assert (await room_info(context, room))["enabled"] is initial_enabled

    for _ in range(2):
        assert await send(context, room, original_text, request_id, expected_deep=initial_enabled) == str(accepted)
        info = await room_info(context, room)
        assert info["enabled"] is final_enabled
    if original_text != "@deep":
        expected_submissions.append(str(accepted))
    assert [item["message_id"] for item in info["submissions"]] == expected_submissions


async def test_deep_with_an_attachment_is_a_direct_request_even_when_the_badge_is_stale(attachment_context):
    context = attachment_context
    room = context["room_id"]
    response = await context["client"].post(
        f"/api/chat/rooms/{room}/attachments", headers=context["headers"],
        data={"client_message_id": str(uuid4()), "text": "@deep", "expected_deep": "true"},
        files={"files": ("sample.txt", b"Synthetic attachment.", "text/plain")},
    )
    assert response.status_code == 201, response.text
    info = await room_info(context, room)
    assert info["enabled"]
    [submission] = info["submissions"]
    assert submission["message_id"] == response.json()["id"]


async def test_five_conversations_claim_independent_sessions_and_deny_cross_room_replay(attachment_context):
    context = attachment_context
    rooms = [context["room_id"]]
    async with get_db_session() as db:
        for _ in range(4):
            room = await create_internal_room(actor_user_id=context["user_id"], agent_id=context["agent_id"])
            assert room
            rooms.append(room.id)

    for room in rooms:
        await send(context, room, "@deep")
        await send(context, room, "Synthetic independent work")
    await send(context, rooms[0], "Synthetic next input")
    claims = [await deep._claim() for _ in range(5)]
    assert {room for _, room in claims} == set(rooms)
    assert await deep._claim() is None
    async with get_db_session() as db:
        sessions = (await db.scalars(select(DeepSession).where(DeepSession.room_id.in_(rooms)))).all()
        assert len(sessions) == 5
        assert {row.agent_id for row in sessions} == {context["agent_id"]}

    wrong_room = next(room for room in rooms if room != claims[0][1])
    response = await context["client"].get(
        f"/api/chat/rooms/{wrong_room}/deep/{claims[0][0]}/events", headers=context["headers"],
    )
    assert response.status_code == 404


@pytest.mark.parametrize(("origin", "code", "status"), [
    ("exception", "http", 422), ("result", "quota", None),
    ("historic", "skills_work_required", None), ("unrecorded", "unrecorded", None),
])
async def test_deep_projects_safe_failure_details(attachment_context, monkeypatch, origin, code, status):
    from app.agent.contracts import HarnessFailure
    from app.incident import service as incidents
    from core import failure_journal

    context = attachment_context
    room = context["room_id"]
    private_detail = "synthetic-private-exception-text"

    async def rejected_harness(**_request):
        if origin == "exception":
            request = httpx.Request("POST", f"https://harness.test/{private_detail}")
            response = httpx.Response(422, request=request)
            response.raise_for_status()
        yield AgentEvent.from_result(ExecutionResult(prompt="Sample", success=False, result=private_detail,
            failure=HarnessFailure(code="quota", message=private_detail)))

    await send(context, room, "@deep Synthetic request")
    submission_id, _ = await deep._claim()
    if origin in {"historic", "unrecorded"}:
        await deep._persist(submission_id, room, [], state="failed")
        if origin == "historic":
            monkeypatch.setattr(failure_journal, "_read_run_failures", incidents.read_taskless_run_failures)
            async with get_db_session() as db:
                await incidents.record_failure(db, failure_journal.FailureEvent(
                    idempotency_key=f"agent-run:{submission_id}:terminal", kind="llm", phase="agent_run",
                    run_uuid=submission_id, agent_id=context["agent_id"], error_type="HarnessConflictError",
                    error_message=f"HarnessConflictError: Skill synchronization requires an admitted Work. {private_detail}",
                ))
    else:
        monkeypatch.setattr(deep, "stream_deep_submission", rejected_harness)
        await deep._run(submission_id, room)

    [failed] = (await room_info(context, room))["submissions"]
    assert failed["state"] == "failed" and failed["response_message_id"] is None
    assert not failed["has_activity"]
    assert failed["failure"] == {"code": code, "http_status": status}
    endpoint = f"/api/chat/rooms/{room}/deep/{submission_id}/events"
    replay = await context["client"].get(endpoint, headers=context["headers"])
    assert replay.status_code == 200
    assert replay.json() == ([{"sequence": 1, "kind": "failure", "payload": failed["failure"]}]
                             if origin in {"exception", "result"} else [])
    history = await context["client"].get(f"/api/chat/rooms/{room}/messages", headers=context["headers"])
    assert history.status_code == 200 and private_detail not in history.text


async def test_managed_deep_stream_survives_skill_projection_and_resumes(attachment_context, monkeypatch):
    from app.agent import get_agent_record
    from app.harnesses.driver import OpenAIMessagesDriver
    from app.harnesses.models import AgentHarness
    from app.harnesses.openai_client import OpenAIHarnessClient
    from app.harnesses.registry import get_provider
    from app.mcp import mcp_token_service
    from app.services import authorization
    from app.services.runtime_authorization import resolve_runtime_run_grant
    from app.services.runtime_principals import runtime_principal_port

    context = attachment_context
    agent_id = context["agent_id"]
    room = context["room_id"]
    async with get_db_session() as db:
        agent = await get_agent_record(agent_id)
        agent.agent_driver = "openai_messages"
        agent.personality = "<p>Synthetic personality</p>"
        agent.job_description = "<p>Synthetic role</p>"
        db.add(AgentHarness(agent_id=agent_id, provider_code="deepseek_harness", lifecycle_status="ready",
            runtime_model="synthetic-model", provider_metadata={"galaris_extensions": True, "skill_revision": "stale"}))
        await mcp_token_service.ensure_system_token(agent_id)

    operations = []
    controls = []
    native_ref = str(uuid4())
    first_text = "  Start the sample @work\n    indented  "
    next_text = "  Continue the sample @topic  "

    async def project(_agent, action):
        operations.append(action)
        return "synchronized"

    async def harness(request):
        if request.method == "GET":
            assert request.url.path.endswith("/galaris/capabilities")
            return httpx.Response(200, json={"authorization_protocol": "galaris.runtime-authorization/v1",
                "resumable_runs": True, "deep_sessions": True})
        assert request.url.path.endswith("/chat/completions")
        assert "X-Galaris-Deep-Control" in request.headers and "X-Galaris-Deep-Context" in request.headers
        assert "X-Galaris-Work-Id" not in request.headers
        expected_text = next_text if request.headers.get("X-Galaris-Deep-Native-Session") else first_text
        assert json.loads(request.content)["messages"] == [
            {"role": "system", "content": "<p>Synthetic personality</p>\n\n<p>Synthetic role</p>"},
            {"role": "user", "content": expected_text},
        ]
        session_id = UUID(request.headers["X-Galaris-Deep-Session"])
        async with get_db_session():
            assert await deep.authorize_deep_runtime(session_id, agent_id) == context["user_id"]
            principal = await runtime_principal_port().for_agent(agent_id)
            assert principal is not None
            credential = request.headers["X-Galaris-Deep-Control"]
            grant = await resolve_runtime_run_grant(credential, principal=principal)
            assert grant.context_key == f"deep:{session_id}:submission:{grant.run_key}"
            if controls:
                # The native harness session continues, but the prior input's
                # control no longer authorizes even a late tool callback.
                with pytest.raises(PermissionError):
                    await resolve_runtime_run_grant(controls[-1], principal=principal)
            controls.append(credential)
        operations.append(request.headers.get("X-Galaris-Deep-Native-Session"))
        return httpx.Response(200, headers={"Content-Type": "text/event-stream"}, text=(
            f'event: galaris.deep-session/v1\ndata: {json.dumps({"session": native_ref})}\n\n'
            'data: {"choices":[{"delta":{"content":"Synthetic response"}}]}\n\n'
            'data: [DONE]\n\n'))

    async def client(_driver, _request):
        return OpenAIHarnessClient(base_url="http://harness.test/v1", token="synthetic", transport=httpx.MockTransport(harness))

    monkeypatch.setattr(get_provider("deepseek_harness"), "run_action", project)
    monkeypatch.setattr(OpenAIMessagesDriver, "_client", client)
    monkeypatch.setitem(authorization._context_guards, "deep", deep._authorization_scope)

    await send(context, room, f"@deep {first_text}")
    [queued] = (await room_info(context, room))["submissions"]
    async with get_db_session() as db:
        session = await db.get(DeepSession, UUID(queued["session_id"]))
        session.target = {**session.target, "metadata": {**session.target["metadata"], "skill_revision": "stale"}}
    await deep._run(*(await deep._claim()))
    [first] = (await room_info(context, room))["submissions"]
    assert first["state"] == "completed" and first["response_message_id"]
    timeline = await context["client"].get(f"/api/chat/rooms/{room}/messages", headers=context["headers"])
    assert timeline.status_code == 200
    reply = next(message for message in timeline.json()["items"] if message["id"] == first["response_message_id"])
    assert reply["deep_submission_id"] == first["id"]
    events = await context["client"].get(f"/api/chat/rooms/{room}/deep/{first['id']}/events", headers=context["headers"])
    assert events.status_code == 200
    assert [(event["kind"], event["payload"]) for event in events.json()] == [("text", {"content": "Synthetic response"})]

    await send(context, room, next_text)
    await deep._run(*(await deep._claim()))
    _, second = (await room_info(context, room))["submissions"]
    assert second["state"] == "completed" and second["session_id"] == first["session_id"]
    assert operations == ["refresh", None, native_ref]
    assert len(set(controls)) == 2


async def test_deep_call_filters_exact_origin_without_round_or_work(attachment_context):
    context = attachment_context
    room = context["room_id"]
    await send(context, room, "@deep")
    await send(context, room, "Synthetic inference")
    [submission] = (await room_info(context, room))["submissions"]
    session_id = UUID(submission["session_id"])

    async with get_db_session() as db:
        llm_id = await db.scalar(select(LLM.id).limit(1))
        assert llm_id is not None
        with deep_inference_scope(session_id):
            call = await llm_call_service.create_running_call(
                purpose=None, work_id=None, agent_run_id=None, agent_id=context["agent_id"], llm_id=llm_id,
                provider_name="Synthetic", provider_code="synthetic", requested_model="sample",
                effective_model="sample", stream=True, request_body={},
            )
        assert call.deep_session_id == session_id
        assert call.work_id is None and call.conversation_round_id is None
        [projected] = await llm_call_service.serialize_calls(await llm_call_service.list_calls(deep_room_id=room))
        assert projected.deep_room_id == room
        assert await llm_call_service.list_calls(deep_room_id=uuid4()) == []


async def test_gateway_validates_deep_scope_and_ignores_other_lineage(attachment_context, monkeypatch):
    from fastapi.responses import JSONResponse
    from app.llm import call_router
    from app.llm.correlation import current_deep_session
    from core.util import get_encryption_service

    context = attachment_context
    room = context["room_id"]
    await send(context, room, "@deep")
    await send(context, room, "Synthetic scope")
    [submission] = (await room_info(context, room))["submissions"]
    session_id = UUID(submission["session_id"])
    credential = get_encryption_service().encrypt(f"galaris:deep:v1:{session_id}")

    async def runtime_agent(request):
        return int(request.headers["X-Synthetic-Agent"])

    async def observed(_body, **options):
        assert current_deep_session() == session_id
        assert options["work_id"] is None
        assert "conversation_round_id" not in options
        return JSONResponse({"status": "observed"})

    monkeypatch.setattr(call_router, "_llm_api_auth", runtime_agent)
    monkeypatch.setattr(call_router, "proxy_responses", observed)
    endpoint = "/api/llm/openai/responses"
    headers = {"X-Synthetic-Agent": str(context["agent_id"]), "X-Galaris-Deep-Context": credential}
    response = await context["client"].post(endpoint, headers=headers, json={"galaris_work_id": str(uuid4())})
    assert response.status_code == 200
    assert current_deep_session() is None
    response = await context["client"].post(endpoint, headers={**headers, "X-Synthetic-Agent": "999999"}, json={})
    assert response.status_code == 403
    response = await context["client"].post(endpoint, headers={**headers, "X-Galaris-Deep-Context": "tampered"}, json={})
    assert response.status_code == 403
