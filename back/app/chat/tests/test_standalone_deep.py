"""Deep receipts belong to the standalone worker, not a legacy harness."""

import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.chat.tests.test_standalone_room_write import ACTIVITY, ANSWER, MESSAGE, MODEL, PERSONAL, _watch
from app.conversation import native_scheduler
from app.conversation.deep import _claim_legacy
from app.conversation.models import DeepRoomMode, DeepSession, DeepSubmission
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message
from core.database import get_db_session
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401

SENTENCE = "Record the synthetic Deep blue iris."
STOP_SENTENCE = "This synthetic turn must never publish an answer."
FOLLOWUP = "Confirm the synthetic Deep blue iris."
CONFLICT = "Exercise the synthetic contradictory item receipt."
PASSWORD = "Synthetic dialogue receipt fixture 97"
DEEP = "chat.deep"
GROQ_MODEL = "openai/gpt-oss-20b"
OPENROUTER_MODEL = "deepseek/deepseek-v4.1-flash-1017"
PRIVATE_REASONING = "Synthetic private reasoning about orange petals."


@asynccontextmanager
async def _provider(port, encode, catalog, base_path):
    sent, disconnected = asyncio.Event(), asyncio.Event()
    calls = []
    groq = catalog == "groq"
    openrouter = catalog == "openrouter"

    async def responses(request):
        body = await request.json()
        calls.append(body)
        idx = len(calls)
        assert request.headers["Authorization"] == "Bearer synthetic-deep-key"
        assert body["stream"] is True and "tools" not in body
        if groq:
            assert set(body) == {"model", "input", "stream", "reasoning"}
            assert body["model"] == GROQ_MODEL and body["reasoning"] == {"effort":"low"}
        elif openrouter:
            assert {key: value for key, value in body.items() if key not in {"input", "instructions"}} == {
                "model": OPENROUTER_MODEL, "stream": True, "store": False,
                "temperature": 0.0, "reasoning": {"effort": "low"},
            }
            assert body["instructions"].strip()
            assert all(set(message) == {"role", "content"} and message["role"] in {"user", "assistant"}
                       for message in body["input"])
        else:
            assert body["store"] is False and body["model"] == MODEL
        if body["input"][-1]["content"] == STOP_SENTENCE:
            response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await response.prepare(request)
            await response.write(b": synthetic stream starts before Stop\n\n")
            sent.set()
            while request.transport is not None and not request.transport.is_closing():
                await asyncio.sleep(.035)
            disconnected.set()
            return response
        terminal = {
            "id":f"resp-synthetic-deep-{idx}", "object":"response", "status":"completed", "model":body["model"],
            "output":[{"id":f"msg-synthetic-deep-{idx}", "type":"message", "role":"assistant",
                       "status":"completed", "content":[{"type":"output_text", "text":ANSWER}]}],
            "usage":{"input_tokens":11, "output_tokens":7, "total_tokens":18},
        }
        if groq or openrouter:
            terminal["reasoning"] = {"effort":"low"}
            terminal["usage"]["output_tokens_details"] = {"reasoning_tokens":3}
            thought: dict[str, object] = {
                "id":f"private-synthetic-{idx}", "type":"reasoning", "status":"completed", "summary":[],
            }
            if groq:
                thought["content"] = [{"type": "reasoning_text", "text": PRIVATE_REASONING}]
            else:
                thought["summary"] = [{"type": "summary_text", "text": PRIVATE_REASONING}]
                thought["encrypted_content"] = PRIVATE_REASONING
            terminal["output"].insert(0, thought)
        if openrouter:
            terminal["usage"]["cost"] = .000023
            terminal["usage"]["cost_details"] = {"upstream_inference_cost": .000019}
            if body["input"][-1]["content"] == CONFLICT:
                terminal["model"] = "synthetic/wrong-openrouter-model"
        stream = encode(terminal, empty_terminal=groq)
        if groq and body["input"][-1]["content"] == CONFLICT:
            stream = stream.replace(f'"item_id": "msg-synthetic-deep-{idx}"', '"item_id": "wrong-item"', 1)
        return web.Response(content_type="text/event-stream", text=stream)

    app = web.Application()
    app.router.add_post(f"{base_path}/responses", responses)
    runner = web.AppRunner(app, shutdown_timeout=.5)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", port).start()
    try:
        yield calls, sent, disconnected
    finally:
        await runner.cleanup()


async def _credentials(native, email):
    native.cookies.clear()
    response = await native.post("/api/auth/login-json", json={"email":email, "password":PASSWORD})
    assert response.status_code == 200, response.text
    return {"Authorization":f"Bearer {response.json()['access_token']}"}


async def _state(native, room, headers, message, wanted, *, timeout=10):
    async with asyncio.timeout(timeout):
        while True:
            response = await native.get(f"/api/chat/rooms/{room}/deep", headers=headers)
            assert response.status_code == 200, response.text
            item = next((row for row in response.json()["submissions"] if row["message_id"] == message), None)
            if item is not None:
                if item["state"] in wanted:
                    return item
                assert item["state"] in {"queued", "running"}, item
            await asyncio.sleep(.075)


async def _message_and_deep_wakeups(client, room, message):
    seen = set()
    async with asyncio.timeout(5):
        while seen != {PERSONAL, MESSAGE, DEEP}:
            event, payload = await client.events.get()
            assert event != ACTIVITY, "Deep must not invent a conversation round."
            data = payload["data"]
            if event == DEEP:
                # The event refreshes state. It is not a second API projection
                # or a place to emit the user's or the provider's text.
                assert set(data) == {"room_id"}
                if data["room_id"] == str(room) and {PERSONAL, MESSAGE} <= seen:
                    seen.add(event)
            elif data["message_id"] == message:
                assert event in (PERSONAL, MESSAGE)
                assert data == {"room_id":str(room), "message_id":message, "is_new":True, "personal_room":True}
                seen.add(event)


@pytest.mark.asyncio
@pytest.mark.parametrize("catalog,base_path,model_name", [
    pytest.param("openai-api", "/v1", MODEL, id="openai"),
    pytest.param("groq", "/openai/v1", GROQ_MODEL, id="groq"),
    pytest.param("openrouter", "/api/v1", OPENROUTER_MODEL, id="openrouter"),
])
async def test_standalone_deep_owns_provider_receipt_and_stop_without_legacy_claim(
    committed_database, unused_tcp_port_factory, responses_sse, catalog, base_path, model_name,
):
    groq = catalog == "groq"
    openrouter = catalog == "openrouter"
    effort = "low" if groq or openrouter else None
    port = unused_tcp_port_factory()
    async with get_db_session() as writer:
        agent, owner, outsider = await _scope(writer)
        for person in (owner, outsider):
            person.email = person.email.replace("@example.test", "@example.com")
            person.hashed_password = encrypt_password(PASSWORD)
            await grant_privileges(writer, person.id, "CHAT_ACCESS", "CHAT_SEND")
        await configure_empty_normal_chat(writer, agent.id)
        await writer.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
        if provider is None:
            provider = LLMProvider(name="Synthetic Deep provider", catalog_code=catalog)
            writer.add(provider)
        provider.base_url = f"http://127.0.0.1:{port}{base_path}"
        provider.api_key = get_encryption_service().encrypt("synthetic-deep-key")
        provider.is_active = True
        if openrouter:
            model = (await writer.scalars(select(LLM).where(LLM.llm_provider_id == provider.id,
                                                          LLM.llm_name == model_name))).one()
        else:
            model = LLM(provider=provider, code=f"deep-native-{uuid4().hex[:8]}", llm_name=model_name,
                        label="Synthetic Deep reply", cost_per_input_token=1, cost_per_output_token=2)
            writer.add(model)
        await writer.flush()
        profile = LlmProfile(label="Synthetic embedded Deep profile", text_standard_llm_id=model.id,
                             text_standard_reasoning_effort=effort)
        writer.add(profile)
        await writer.flush()
        agent.profile_id = profile.id
        profile_id = profile.id
        agent.personality = "Use the synthetic blue-petal vocabulary."
        agent.job_description = "Keep the synthetic flower ledger."

        rooms = [await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label=label)
                 for label in ("Native Deep", "Another Deep room", "Historical Deep")]
        assert all(room is not None for room in rooms)
        room_id, other_id, historical_id = [room.id for room in rooms]
        historic = DeepSession(room_id=historical_id, agent_id=agent.id, requester_user_id=owner.id,
                               driver_code="internal", target={"legacy":"synthetic previous driver selection"})
        writer.add(historic)
        await writer.flush()
        historic_session, agent_id, owner_id = historic.id, agent.id, owner.id
        identities = owner.email, outsider.email
        await writer.commit()

    def base(room):
        return f"/api/chat/rooms/{room}"

    def turn(content, expected):
        return {"text":content, "text_format":"composer", "expected_deep":expected,
                "language":"en", "client_message_id":str(uuid4())}

    crashed = invalid_item = None
    async with (
        _provider(port, responses_sse, catalog, base_path) as (calls, started, disconnected),
        mounted_socket("--conversation-scheduler") as (process, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=7, trust_env=False) as native,
        AsyncExitStack() as sockets,
    ):
        owner, outsider = [await _credentials(native, email) for email in identities]
        native.cookies.clear()
        await expect_listener(endpoint, "socket_chat_listener")
        # Deep, like the historical Chat message invalidations, can reach a
        # subscribed owner without room.join. Runtime/ordinary activity still
        # have their separate explicit-join rules.
        mine = await _watch(sockets, endpoint, owner, (DEEP, PERSONAL, MESSAGE, ACTIVITY))
        stranger = await _watch(sockets, endpoint, outsider, (DEEP, PERSONAL, MESSAGE, ACTIVITY))
        assert await stranger.call("room.join", room=f"ChatRoom:{room_id}") is False

        async def submit(room, body, headers=owner):
            return await native.post(base(room)+"/messages", headers=headers, json=body)

        async def stop(room, sid, headers=owner):
            return await native.post(base(room)+f"/deep/{sid}/stop", headers=headers)

        forbidden = await submit(room_id, turn("@deep", False), outsider)
        assert forbidden.status_code == 403
        historical = await submit(historical_id, turn("@deep Should not restart historical Deep.", False))
        assert historical.status_code == 501, historical.text
        attached = {**turn("@deep Should not accept attachments.", False),
                    "resource_uris":[f"document://{uuid4()}"]}
        assert (await submit(room_id, attached)).status_code == 501
        if groq or openrouter:
            async with committed_database.begin() as writer:
                (await writer.get(LlmProfile, profile_id)).text_standard_reasoning_effort = "high"
            refused = await submit(room_id, turn("@deep", False))
            assert refused.status_code == 501, refused.text
            async with committed_database.begin() as writer:
                (await writer.get(LlmProfile, profile_id)).text_standard_reasoning_effort = "low"

        async with committed_database.begin() as writer:
            await writer.execute(text("""
                CREATE FUNCTION synthetic_deep_socket_rollback() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN RAISE EXCEPTION 'synthetic Deep commit rollback'; END $$;
            """))
            await writer.execute(text("""
                CREATE CONSTRAINT TRIGGER synthetic_deep_socket_rollback AFTER INSERT ON public.messenger_messages
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.text='@deep Synthetic rollback boundary')
                EXECUTE FUNCTION synthetic_deep_socket_rollback();
            """))
        failed = await submit(room_id, turn("@deep Synthetic rollback boundary", False))
        assert failed.status_code == 500, failed.text
        await asyncio.gather(mine.expect_no_event(), stranger.expect_no_event())
        assert (await native.get(base(room_id)+"/deep", headers=owner)).json() == {"enabled":False, "submissions":[]}
        assert calls == []
        async with committed_database.begin() as writer:
            await writer.execute(text("DROP TRIGGER synthetic_deep_socket_rollback ON public.messenger_messages"))

        activate = turn("\n  @DeEp \t", False)
        enabled, repeated = await asyncio.gather(submit(room_id, activate), submit(room_id, activate))
        assert enabled.status_code == repeated.status_code == 201, (enabled.text, repeated.text)
        assert enabled.json() == repeated.json()
        await _message_and_deep_wakeups(mine, room_id, enabled.json()["id"])
        outside = await native.get(base(room_id)+"/deep", headers=outsider)
        assert outside.status_code == 403
        initial = await native.get(base(room_id)+"/deep", headers=owner)
        assert initial.status_code == 200 and initial.json() == {"enabled":True, "submissions":[]}
        assert calls == []

        input_body = turn(SENTENCE, True)
        incoming = await submit(room_id, input_body)
        assert incoming.status_code == 201, incoming.text
        echo = await submit(room_id, input_body)
        assert echo.status_code == 201 and echo.json() == incoming.json()
        await _message_and_deep_wakeups(mine, room_id, incoming.json()["id"])
        first = await _state(native, room_id, owner, incoming.json()["id"], {"completed"})
        first_id = UUID(first["id"])
        first_outgoing = UUID(first["response_message_id"])
        await _message_and_deep_wakeups(mine, room_id, str(first_outgoing))
        timeline = await native.get(base(room_id)+"/messages", headers=owner)
        assert timeline.status_code == 200 and str(first_outgoing) in [m["id"] for m in timeline.json()["items"]]
        async with committed_database.begin() as writer:
            for room, candidate in ((room_id, incoming.json()["id"]), (other_id, str(first_outgoing))):
                await writer.execute(text("SELECT pg_notify('galaris_chat_commit', :notice)"), {
                    "notice":f"deep-output:{room}:{first_id}:{candidate}",
                })
        await mine.expect_no_event()
        assert (await stop(other_id, first_id)).status_code == 404
        assert (await stop(room_id, first_id, outsider)).status_code == 403
        assert (await stop(room_id, first_id)).status_code == 204
        visible = await native.get(base(room_id)+f"/deep/{first_id}/events", headers=owner)
        assert visible.status_code == 200
        assert visible.json() == [{"sequence":1, "kind":"text", "payload":{"content":ANSWER}}]
        assert [item["content"] for item in calls[0]["input"] if item["role"] != "system"] == [SENTENCE]
        instructions = calls[0]["instructions"] if openrouter else calls[0]["input"][0]["content"]
        assert "Native Agent" in instructions and "conversation language (en)" in instructions
        # Agent profile editors persist sanitized HTML. Deep forwards its
        # approved prompt as stored, without stripping the formatting.
        assert "<p>Use the synthetic blue-petal vocabulary.</p>\n\n<p>Keep the synthetic flower ledger.</p>" in instructions
        assert calls[0]["stream"] is True and "tools" not in calls[0]
        if groq:
            assert "store" not in calls[0]
        else:
            assert calls[0]["store"] is False

        stalled = await submit(room_id, turn(STOP_SENTENCE, True))
        assert stalled.status_code == 201, stalled.text
        await asyncio.wait_for(started.wait(), 10)
        running = await _state(native, room_id, owner, stalled.json()["id"], {"running"})
        assert [m["content"] for m in calls[1]["input"] if m["role"] != "system"] == [SENTENCE, ANSWER, STOP_SENTENCE]
        assert PRIVATE_REASONING not in str(calls[1]["input"])

        to_cancel = await submit(room_id, turn("Never claim this synthetic queue item.", True))
        assert to_cancel.status_code == 201, to_cancel.text
        queued = await _state(native, room_id, owner, to_cancel.json()["id"], {"queued"})
        assert (await stop(room_id, queued["id"])).status_code == 204
        cancelled = await _state(native, room_id, owner, to_cancel.json()["id"], {"cancelled"})
        assert cancelled["response_message_id"] is None

        # For this second room there is no active item in its session. The
        # isolated standalone worker is busy waiting above, so an old scheduler
        # could really steal this receipt if the target exclusion were missing.
        independent = await submit(other_id, turn(f"@deep\r\n{FOLLOWUP}", False))
        assert independent.status_code == 201, independent.text
        independent_item = await _state(native, other_id, owner, independent.json()["id"], {"queued"})
        assert await _claim_legacy() is None

        async def unexpected_receipt(receipt):
            pytest.fail(f"Hybrid worker modified a standalone Deep receipt: {receipt}")

        assert native_scheduler.supported()
        try:
            assert await native_scheduler.claim_deep(45, 16, unexpected_receipt, unexpected_receipt) is None
        finally:
            await native_scheduler.stop(deep=True)

        assert not disconnected.is_set() and len(calls) == 2
        assert (await stop(room_id, running["id"])).status_code == 204
        await asyncio.wait_for(disconnected.wait(), 6)
        interrupted = await _state(native, room_id, owner, stalled.json()["id"], {"interrupted"})
        assert interrupted["stop_requested"] is True and interrupted["response_message_id"] is None
        assert (await stop(room_id, running["id"])).status_code == 204

        independent_done = await _state(native, other_id, owner, independent.json()["id"], {"completed"})
        assert independent_done["id"] == independent_item["id"]
        assert [m["content"] for m in calls[2]["input"] if m["role"] != "system"] == [FOLLOWUP]
        assert len(calls) == 3

        left = await submit(room_id, turn("@deep", True))
        assert left.status_code == 201, left.text
        await _message_and_deep_wakeups(mine, room_id, left.json()["id"])
        exact_echo = await submit(room_id, input_body)
        assert exact_echo.status_code == 201 and exact_echo.json() == incoming.json()
        assert len(calls) == 3
        await asyncio.gather(mine.expect_no_event(), stranger.expect_no_event())

        if groq or openrouter:
            conflicted = await submit(other_id, turn(CONFLICT, True))
            assert conflicted.status_code == 201, conflicted.text
            invalid_item = await _state(native, other_id, owner, conflicted.json()["id"], {"failed"})
            assert invalid_item["response_message_id"] is None and len(calls) == 4

            started.clear()
            disconnected.clear()
            crash_input = turn(STOP_SENTENCE, True)
            underway = await submit(other_id, crash_input)
            assert underway.status_code == 201, underway.text
            await asyncio.wait_for(started.wait(), 10)
            crashed = await _state(native, other_id, owner, underway.json()["id"], {"running"})
            assert not disconnected.is_set() and len(calls) == 5
            process.kill()  # No graceful stop can settle this physical request.
            await process.wait()
            await asyncio.wait_for(disconnected.wait(), 6)
            async with committed_database.begin() as writer:
                # Advance exactly this abandoned lease without waiting 45 s.
                await writer.execute(text(
                    "UPDATE public.deep_submissions SET lease_until=clock_timestamp()-interval '1 second' "
                    "WHERE id=CAST(:receipt AS uuid) AND state='running'",
                ), {"receipt":crashed["id"]})
            assert await _claim_legacy() is None
            async with (
                mounted_socket("--conversation-scheduler") as (_, restarted_endpoint),
                httpx.AsyncClient(base_url=restarted_endpoint, timeout=7, trust_env=False) as restarted,
            ):
                reopened = await _credentials(restarted, identities[0])
                restarted.cookies.clear()
                recovered = await _state(restarted, other_id, reopened, underway.json()["id"], {"interrupted"})
                assert recovered["response_message_id"] is None
                recovery = await restarted.get(base(other_id)+f"/deep/{crashed['id']}/events", headers=reopened)
                assert recovery.json() == [{"sequence":1, "kind":"failure",
                                             "payload":{"code":"effect_unknown", "http_status":None}}]
                retry_crash = await restarted.post(base(other_id)+"/messages", headers=reopened, json=crash_input)
                assert retry_crash.status_code == 201 and retry_crash.json() == underway.json()
                assert len(calls) == 5

    async with committed_database.begin() as writer:
        saved = await writer.get(DeepSubmission, first_id)
        reply = await writer.get(Message, first_outgoing)
        assert saved is not None and saved.state == "completed" and saved.last_sequence == 1
        assert saved.lease_token is None and saved.lease_until is None
        assert reply is not None and reply.direction == "outbound" and reply.status == "accepted"
        assert reply.text == ANSWER and reply.reply_to == input_body["client_message_id"]
        assert reply.metadata_["deep_session"] == first["session_id"] and reply.metadata_["deep_submission"] == str(first_id)
        traces = {str(call.deep_submission_id):call for call in await writer.scalars(
            select(LLMCall).where(LLMCall.agent_id == agent_id),
        )}
        expected = {str(first_id), running["id"], independent_done["id"]}
        if crashed is not None and invalid_item is not None:
            expected.update({crashed["id"], invalid_item["id"]})
            assert traces[crashed["id"]].status == traces[invalid_item["id"]].status == "error"
            assert traces[crashed["id"]].upstream_request_id is None
        assert set(traces) == expected
        assert traces[str(first_id)].status == "completed"
        assert traces[str(first_id)].requester_user_id == owner_id
        assert traces[str(first_id)].input_tokens == 11 and traces[str(first_id)].output_tokens == 7
        assert traces[str(first_id)].reasoning_tokens == (3 if effort else 0)
        if openrouter:
            assert traces[str(first_id)].inference_cost == pytest.approx(.000023)
        assert all(trace.provider_code == catalog and trace.reasoning_effort == effort
                   for trace in traces.values())
        assert all(PRIVATE_REASONING not in trace.response_text and PRIVATE_REASONING not in trace.reasoning
                   and PRIVATE_REASONING not in str(trace.request_messages) for trace in traces.values())
        snapshot = (await writer.get(DeepSession, saved.session_id)).target["metadata"]
        if effort:
            assert snapshot["provider"] == catalog and snapshot["reasoning_effort"] == effort
        else:
            assert set(snapshot) == {"role", "profile", "model"}
        assert traces[running["id"]].status == "cancelled"
        assert all(trace.purpose == "conversation.deep" and trace.agent_run_id == trace.deep_submission_id
                   for trace in traces.values())
        assert not await writer.scalar(text(
            "SELECT count(*) FROM public.llm_provider_permits p JOIN public.llm_calls c ON c.id=p.call_id "
            "WHERE c.agent_id=:agent",
        ), {"agent":agent_id})
        assert (await writer.get(DeepRoomMode, room_id)).enabled is False
        assert await writer.get(DeepRoomMode, historical_id) is None
        assert (await writer.get(DeepSession, historic_session)).closed_at is None
