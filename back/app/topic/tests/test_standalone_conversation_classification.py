"""Historical Chat oracle for the first proposed Topic and its durable receipt."""

import asyncio
import json
import signal
from contextlib import AsyncExitStack
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import func, select, text

from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.conversation.tests.test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter
from app.document.models import Document
from app.dream import live_topics
from app.dream.models import DreamReceipt
from app.llm import LLM, LlmProfile
from app.llm.models import LLMCall
from app.messenger import create_internal_room, publish_internal_message
from app.messenger.models import Interaction, Message
from app.services import sync_integrated_service_connections
from app.topic import Topic
from core.database import get_db_session
from core.params import runtime_settings
from core.socket.tests.test_socket_standalone import mounted_socket
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401
from tests.test_decision_inference import decisions, runtime  # noqa: F401
from tests.test_decision_workflows import profile_context
from tests.test_live_topic_decisions import memory_extraction_storage, receipt  # noqa: F401


JEV = "typesafe/jev-1.13"
PASSWORD = "Synthetic first topic workshop 82"


@pytest.mark.asyncio
@pytest.mark.parametrize("with_decision", [True, False])
async def test_first_chat_text_prepares_one_topic_without_assigning_or_creating_it(
    decisions, runtime, memory_extraction_storage, monkeypatch, with_decision,
):
    db, _, decision_requests, text_requests, _ = decisions
    _, _, _, text_mode = runtime
    installed = (await db.scalars(select(LlmProfile))).one()
    installed.vector_llm_id = None  # Empty catalogue. Do not involve the separate embedding transport.
    task, _ = await profile_context(decisions, runtime, specialized=with_decision, fallback=False)
    assert task.agent and task.agent.user_id
    agent_id, owner_id = task.agent_id, task.agent.user_id
    await sync_integrated_service_connections(agent_id)
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id, label="Synthetic topic-free Chat")
    assert room is not None
    room_id = room.id
    assert await db.scalar(select(Topic.id).where(Topic.deleted_at.is_(None)).limit(1)) is None
    document_count = await db.scalar(select(func.count()).select_from(Document))
    monkeypatch.setattr(runtime_settings, "DREAM_TOPIC_CREATION_MODE", "propose")
    draft = {"title": " Astronomie ", "description": " Observer les étoiles. ", "keywords": [" ciel ", "ciel"]}
    text_mode["outputs"] = [json.dumps(draft)]
    text = "Parlons des étoiles.\nÀ nouveau."
    client = uuid4()
    await db.commit()

    async def publish():
        return await publish_internal_message(
            user_id=owner_id, room_id=room_id, client_message_id=client, text=text,
            language="fr", release_request_transaction=True,
        )

    live_topics.start()
    try:
        source = await publish()
        assert source is not None and source.topic_id is None
        round_ = await db.scalar(select(ConversationRound).join(ConversationRoundMessage).where(
            ConversationRoundMessage.message_id == source.id, ConversationRoundMessage.role == "input",
        ))
        assert round_ is not None and round_.topic_id is None
        if not with_decision:
            await asyncio.gather(*tuple(live_topics._workers.values()))
            assert await db.scalar(select(DreamReceipt.id).where(DreamReceipt.subject_id == str(source.id))) is None
            assert await db.scalar(select(Interaction.id).where(Interaction.room_id == str(room_id))) is None
            assert decision_requests == text_requests == []
            return

        completed = await receipt(db, source.id, "success")
        proposal = completed.prepared_payload
        assert proposal and completed.result_count == 1 and completed.cost > 0
        assert proposal["classification_trigger"] == "message_admission"
        assert proposal["creation_mode"] == "propose" and proposal["language"] == "fr"
        assert proposal["candidate_ids"] == proposal["candidate_options"] == []
        decision = {"action": "create", "topic_id": proposal["decision"]["topic_id"],
                    "title": "Astronomie", "description": "Observer les étoiles.",
                    "keywords": ["ciel"], "confidence": 1.0, "reason": ""}
        assert proposal["decision"] == decision
        assert proposal["diagnostics"] == {
            "topic_id": decision["topic_id"], "resolution": "create", "temporal_prior": None,
            "semantic_continuity": None, "classification": {**decision, "topic_id": None},
        }
        choice = await db.scalar(select(Interaction).where(Interaction.room_id == str(room_id)))
        assert choice and choice.kind == "topic_creation_approval" and choice.status == "PENDING"
        assert choice.user_id == f"user:{owner_id}" and choice.agent_id == agent_id
        assert choice.metadata_["topic_payload"] == proposal
        assert choice.metadata_["idempotency_key"] == f"topic-approval:{completed.id}"
        assert choice.expires_at is not None
        assert (choice.expires_at - choice.created_at).total_seconds() == pytest.approx(7 * 86400, abs=5)
        assert [option["id"] for option in choice.options] == ["create", "reject"]
        assert choice.title == "Autorisation de créer un sujet" and "**Astronomie**" in choice.body
        assert choice.prompt_message_id is not None
        call = await db.scalar(select(LLMCall).where(LLMCall.purpose == "dream.topic_creation"))
        assert call and call.correlation_ref == f"dream-receipt:{completed.id}"
        assert call.cost == pytest.approx(completed.cost) and call.task_id is None
        assert not decision_requests and len(text_requests) == 1 and "tools" not in text_requests[0]
        assert call.prompt and "Existing thematic dossiers (JSON):\n[]" in call.prompt
        window = next(line for line in call.prompt.splitlines() if line.startswith('{"index":0,"current_message":true'))
        assert json.loads(window)["text"] == text

        replay = await publish()
        assert replay and replay.id == source.id
        await asyncio.gather(*tuple(live_topics._workers.values()))
        assert len(text_requests) == 1
        assert await db.scalar(select(func.count()).select_from(Interaction).where(Interaction.room_id == str(room_id))) == 1
        stored = await db.get(Message, source.id, populate_existing=True)
        await db.refresh(round_)
        assert stored and stored.topic_id is None and round_.topic_id is None
        assert await db.scalar(select(Topic.id).where(Topic.deleted_at.is_(None)).limit(1)) is None
        assert await db.scalar(select(func.count()).select_from(Document)) == document_count
    finally:
        await live_topics.stop()


@pytest.mark.asyncio
@pytest.mark.parametrize("held", ["topic", "reply", "completed-restart", "ambiguous-restart"])
async def test_native_first_chat_proposal_and_reply_can_finish_in_either_order(
    committed_database, unused_tcp_port_factory, responses_sse, held,
):
    port = unused_tcp_port_factory()
    ask = "Parlons des étoiles dans les récits fictifs."
    answer = "Dans ces récits, les étoiles sont argentées."
    title = "Astronomie dans la fiction"
    cost = .000023
    async with get_db_session() as db:
        agent, owner, _, model, profile = await configure_openrouter(db, port)
        decision = (await db.scalars(select(LLM).where(
            LLM.llm_provider_id == model.llm_provider_id, LLM.llm_name == JEV,
        ))).one()
        profile.decision_llm_id = decision.id
        profile.decision_fallback_policy = "disabled"
        profile.text_ultra_low_llm_id = model.id
        profile.text_ultra_low_reasoning_effort = "none"
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(PASSWORD)
        owner.language = "fr"
        await grant_privileges(db, owner.id, "CHAT_ACCESS", "CHAT_SEND")
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic first stars")
        assert room is not None
        email, user_id, agent_id, room_id = owner.email, owner.id, agent.id, room.id
        docs = await db.scalar(select(func.count()).select_from(Document))
        assert await db.scalar(select(Topic.id).where(Topic.deleted_at.is_(None)).limit(1)) is None
        await db.commit()

    arrival = {name: asyncio.Event() for name in ("topic", "reply")}
    release = asyncio.Event()
    partial_sent = asyncio.Event()
    restart = held.endswith("-restart")
    ambiguous = held == "ambiguous-restart"
    physical: list[str] = []

    async def upstream(request):
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        body = await request.json()
        if request.path == "/api/alpha/decisions":
            # Ordinary Chat dispatch can call Jev; the first Topic branch must not.
            assert body["model"] == JEV and set(body["questions"]) == {"continuity", "process"}
            physical.append("dispatch")
            return web.json_response({"model": JEV, "id": "synthetic-topic-ordinary-dispatch",
                "answers": {key: {"type": "choice", "choice": "none"} for key in body["questions"]},
                "usage": {"input_tokens": 30, "output_tokens": 2, "cost": .0002}})
        assert request.path == "/api/v1/responses" and body["model"] == MODEL
        assert body["stream"] is True and body["store"] is False and "tools" not in body
        # A prompted structured creation is a separate physical receipt, even
        # though the configuration uses the same provider/model as ordinary Chat.
        prompt = "\n".join(item["content"] for item in body["input"])
        name = "topic" if "Existing thematic dossiers (JSON):\n[]" in prompt else "reply"
        physical.append(name)
        assert ask in prompt
        if name == "topic":
            assert body.get("reasoning") == {"effort": "none"}
            assert "Creation stage:" in prompt and "Return a JSON object matching this schema:" in prompt
            reply = json.dumps({"title": title, "description": "Les étoiles des récits.", "keywords": ["étoiles"]})
        else:
            reply = answer
        arrival[name].set()
        if name == "topic" and ambiguous:
            unfinished = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await unfinished.prepare(request)
            delta = json.dumps({"type": "response.output_text.delta", "output_index": 0, "delta": '{"title":'})
            await unfinished.write(f"data: {delta}\n\n".encode())
            partial_sent.set()
            await release.wait()
            return unfinished  # no response.completed, no usage or terminal output
        if name == ("topic" if restart else held):
            await release.wait()
        return web.Response(text=responses_sse(completed(f"resp-synthetic-first-topic-{name}", answer=reply, cost=cost)),
                            content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    path = f"/api/chat/rooms/{room_id}/messages"
    body = {"client_message_id": str(uuid4()), "text": ask, "language": "fr"}

    async def wait_choice(native, headers):
        async with asyncio.timeout(12):
            while True:
                history = await native.get(path, headers=headers)
                assert history.status_code == 200, history.text
                for message in history.json()["items"]:
                    interaction = message["interaction"]
                    if interaction is not None:
                        assert interaction["can_answer"] is True and interaction["status"] == "PENDING"
                        assert [choice["id"] for choice in interaction["options"]] == ["create", "reject"]
                        assert title in message["text"]
                        return UUID(interaction["id"]), UUID(message["id"])
                await asyncio.sleep(.075)

    async def submit(native, headers):
        sent = await native.post(path, headers=headers, json=body)
        assert sent.status_code == 201, sent.text
        source_id = UUID(sent.json()["id"])
        async with get_db_session() as db:
            round_id = await db.scalar(select(ConversationRoundMessage.round_id).where(
                ConversationRoundMessage.message_id == source_id, ConversationRoundMessage.role == "input",
            ))
        assert round_id is not None
        return source_id, round_id

    async def wait_reply(round_id):
        async with asyncio.timeout(12):
            while True:
                async with get_db_session() as db:
                    state = await db.get(ConversationRound, round_id)
                    assert state and state.status not in {"ERROR_RESOLVED", "CANCELLED"}, state.last_error if state else None
                    if state.status == "SUCCEEDED":
                        assert state.execution_result and state.execution_result["result"] == answer
                        return
                await asyncio.sleep(.075)

    async def wait_topic_call(status):
        async with asyncio.timeout(10):
            while True:
                async with get_db_session() as db:
                    call = await db.scalar(select(LLMCall).where(
                        LLMCall.agent_id == agent_id, LLMCall.purpose == "dream.topic_creation",
                    ))
                    if call is not None and call.status == status:
                        return (call.id, call.correlation_ref, call.upstream_request_id, call.response_text, call.cost)
                await asyncio.sleep(.05)

    async def current_receipt(db, source_id):
        return await db.scalar(select(DreamReceipt).where(DreamReceipt.mechanism_key == "topic.classify_message",
            DreamReceipt.subject_kind == "message", DreamReceipt.subject_id == str(source_id)))

    async def open_native(stack):
        process, address = await stack.enter_async_context(mounted_socket("--conversation-scheduler"))
        native = await stack.enter_async_context(httpx.AsyncClient(base_url=address, timeout=7, trust_env=False))
        return process, native

    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        async with AsyncExitStack() as stack:
            process, native = await open_native(stack)
            login = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
            assert login.status_code == 200, login.text
            headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
            source_id, round_id = await submit(native, headers)
            original_call = None
            original_receipt = None
            if restart:
                await asyncio.wait_for(arrival["topic"].wait(), 10)
                if ambiguous:
                    await asyncio.wait_for(partial_sent.wait(), 5)
                await wait_reply(round_id)
                async with committed_database.begin() as writer:
                    # Permit the independent provider journal but deny the
                    # worker the Room lock needed for Choice publication.
                    locked = await writer.scalar(text("SELECT id FROM public.messenger_rooms"
                        " WHERE id=:room FOR NO KEY UPDATE"), {"room": room_id})
                    assert locked == room_id
                    if not ambiguous:
                        release.set()
                    original_call = await wait_topic_call("running" if ambiguous else "completed")
                    assert (original_call[2] is None) == ambiguous
                    assert original_call[4] == pytest.approx(0.0 if ambiguous else cost)
                    receipt_before_crash = await current_receipt(writer, source_id)
                    assert receipt_before_crash and receipt_before_crash.status == "running"
                    assert receipt_before_crash.prepared_payload is None and receipt_before_crash.lease_token is not None
                    assert await writer.scalar(select(Interaction.id).where(Interaction.room_id == str(room_id))) is None
                    original_receipt = (receipt_before_crash.id, receipt_before_crash.attempts)
                    process.kill()
                    assert await process.wait() == -signal.SIGKILL
                    # Expire only the exact abandoned lease. All result rows
                    # and the original source remain untouched by the fixture.
                    expired = await writer.execute(text("UPDATE public.dream_receipts"
                        " SET lease_expires_at=clock_timestamp()-interval '1 second'"
                        " WHERE id=:id AND lease_token=:lease AND status='running'"),
                        {"id": receipt_before_crash.id, "lease": receipt_before_crash.lease_token})
                    assert expired.rowcount == 1
                release.set()
                _, native = await open_native(stack)
                if ambiguous:
                    async with asyncio.timeout(12):
                        while True:
                            async with get_db_session() as db:
                                done = await current_receipt(db, source_id)
                                assert done is not None
                                if done.status == "error":
                                    assert (done.id, done.attempts) == original_receipt and done.lease_token is None
                                    assert done.result_count == 0 and done.prepared_payload is None and done.cost == 0
                                    assert done.last_error and "uncertain and was not replayed" in done.last_error
                                    break
                            await asyncio.sleep(.075)
            else:
                try:
                    await asyncio.wait_for(arrival[held].wait(), 10)
                    if held == "topic":
                        await wait_reply(round_id)
                        async with get_db_session() as db:
                            assert await db.scalar(select(Interaction.id).where(Interaction.room_id == str(room_id))) is None
                    else:
                        await wait_choice(native, headers)
                        async with get_db_session() as db:
                            state = await db.get(ConversationRound, round_id)
                            assert state and state.status != "SUCCEEDED"
                finally:
                    release.set()
            if ambiguous:
                replay, same_round = await submit(native, headers)
                assert (replay, same_round) == (source_id, round_id)
                await asyncio.sleep(.8)
                await wait_reply(round_id)
                page = await native.get(path, headers=headers)
                assert page.status_code == 200 and [item["text"] for item in page.json()["items"] if
                    item["direction"] == "outbound"] == [answer]
                assert all(item["interaction"] is None for item in page.json()["items"])
                async with get_db_session() as db:
                    call = await db.scalar(select(LLMCall).where(
                        LLMCall.agent_id == agent_id, LLMCall.purpose == "dream.topic_creation"))
                    assert original_call is not None and call is not None
                    assert (call.id, call.correlation_ref, call.upstream_request_id) == original_call[:3]
                    assert call.status == "error" and call.finish_reason == "topic_creation_unusable" and call.cost == 0
                    assert await db.scalar(select(Interaction.id).where(Interaction.room_id == str(room_id))) is None
                    assert await db.scalar(select(Topic.id).where(Topic.deleted_at.is_(None)).limit(1)) is None
                    assert await db.scalar(select(func.count()).select_from(Document)) == docs
                assert physical.count("topic") == physical.count("reply") == 1
                return
            choice_id, prompt_id = await wait_choice(native, headers)
            await wait_reply(round_id)

            # A retransmission of the same Chat submission must not reserve
            # another Topic slot, publish another prompt or assign a Topic.
            replay, same_round = await submit(native, headers)
            assert (replay, same_round) == (source_id, round_id)
            page = await native.get(path, headers=headers)
            assert page.status_code == 200, page.text
            assert [item["text"] for item in page.json()["items"] if item["direction"] == "outbound" and
                    item["interaction"] is None] == [answer]
            async with get_db_session() as db:
                source = await db.get(Message, source_id)
                state = await db.get(ConversationRound, round_id)
                choice = await db.get(Interaction, choice_id)
                prompt = await db.get(Message, prompt_id)
                done = await current_receipt(db, source_id)
                assert source and source.topic_id is None and state and state.topic_id is None
                assert done and done.status == "success" and done.lease_token is None and done.result_count == 1
                assert choice and choice.prompt_message_id == str(prompt_id) and choice.user_id == f"user:{user_id}"
                assert choice.metadata_["topic_payload"] == done.prepared_payload
                assert choice.metadata_["idempotency_key"] == f"topic-approval:{done.id}"
                assert prompt and prompt.reply_to == source.remote_message_id and prompt.topic_id is None
                call = await db.scalar(select(LLMCall).where(LLMCall.agent_id == agent_id, LLMCall.purpose == "dream.topic_creation"))
                assert call and call.status == "completed" and call.cost == pytest.approx(done.cost)
                assert call.correlation_ref and call.correlation_ref.startswith(f"dream-receipt:{done.id}:")
                assert call.task_id is None and call.conversation_round_id is None
                if restart:
                    assert (done.id, done.attempts) == original_receipt
                    assert (call.id, call.correlation_ref, call.upstream_request_id, call.response_text, call.cost) == original_call
                assert await db.scalar(select(Topic.id).where(Topic.deleted_at.is_(None)).limit(1)) is None
                assert await db.scalar(select(func.count()).select_from(Document)) == docs
                assert await db.scalar(select(func.count()).select_from(Interaction).where(Interaction.room_id == str(room_id))) == 1
            assert physical.count("topic") == physical.count("reply") == 1
    finally:
        release.set()
        await runner.cleanup()
