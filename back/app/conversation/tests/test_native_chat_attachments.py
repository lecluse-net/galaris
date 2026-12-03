"""Exercise live-only attachment delivery and recovery in a real Chat round."""

import asyncio
import builtins
from base64 import b64encode
import json
from uuid import uuid4
from unittest.mock import AsyncMock, Mock

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app import file_share
from app.agent import DispatchDecision, DispatchResult
from app.agent.contracts import ConversationWorkAnalysis
from app.agent.models import Agent, Title
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.chat.tests.test_native_facade import _scope
from app.conversation import control_round, controller, facade, scheduler
from app.conversation.checkpoint_journal import read_checkpoint_payload
from app.conversation.models import ConversationRound
from app.conversation.service import claim_next_round
from app.document import document_service
from app.file_share import ResourceContext
from app.harness import conversation as harness, rust_chat_attachments, rust_reply, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.harness.tests.test_rust_task_attachment_delivery import _private_png
from app.llm import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from app.services import sync_integrated_service_connections
from core import settings
from core.database import get_db_session, release_db_transaction
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


async def _journal_records(db, round_id) -> str:
    return "\n".join(await db.scalars(text("""
        WITH inferences AS (
            SELECT * FROM llm_inferences WHERE request->>'conversation_round_id' = :round_key
        ), attempts AS (
            SELECT a.* FROM llm_inference_attempts a JOIN inferences i ON i.id = a.inference_id
        ), calls AS (
            SELECT * FROM llm_calls WHERE conversation_round_id = :round_id
        )
        SELECT to_jsonb(i)::text FROM inferences i
        UNION ALL SELECT to_jsonb(a)::text FROM attempts a
        UNION ALL SELECT to_jsonb(c)::text FROM calls c
        UNION ALL SELECT to_jsonb(e)::text FROM llm_call_events e JOIN calls c ON c.id = e.call_id
    """), {"round_id": round_id, "round_key": str(round_id)}))


@pytest.mark.asyncio
async def test_chat_attachments_keep_original_turns_and_never_replay_media(
    inference_db, monkeypatch, unused_tcp_port, responses_sse,
):
    await _exercise_chat_attachments(inference_db, monkeypatch, unused_tcp_port, responses_sse)


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["png", "mutable_document", "mixed", "other_mime", "denied"])
async def test_production_local_chat_admits_only_readable_immutable_document_pngs(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, scenario,
):
    await _exercise_chat_attachments(inference_db, monkeypatch, unused_tcp_port, responses_sse,
                                     chat_context=attachment_context, scenario=scenario)


async def _exercise_chat_attachments(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, *, chat_context=None, scenario=None,
):
    db = inference_db
    legacy_local = chat_context is not None
    kept_legacy = legacy_local and scenario != "png"
    if chat_context is None:
        viewer, requester, owner = await _scope(db)
        requester_id = requester.id
        author_title = Title(label=f"Synthetic document role {uuid4().hex}", gender="X")
        db.add(author_title)
        await db.flush()
        author = Agent(code=f"author-{uuid4().hex}", first_name="Synthetic", last_name="Author",
                       user_id=owner.id, title_id=author_title.id)
        db.add(author)
        await db.flush()
    else:
        viewer = await db.get(Agent, chat_context["agent_id"])
        author = await db.get(Agent, chat_context["other_agent_id"])
        assert viewer is not None and author is not None
        requester_id = chat_context["user_id"]
    for agent in (viewer, author):
        await sync_integrated_service_connections(agent.id)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Chat attachment provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-chat-attachment-key")
    provider.is_active = True
    llm = LLM(provider=provider, code=f"synthetic-chat-attachment-{uuid4().hex}", llm_name="gpt-5.4",
              label="Synthetic attachment model", input_image=True, context_length=196_608)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Synthetic Chat attachment profile", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    viewer.profile_id = profile.id
    viewer.agent_driver = "internal" if legacy_local else RUST_HARNESS_CODE
    author_id, viewer_id = author.id, viewer.id

    cleartext = f"Synthetic-private-text-{uuid4().hex}"
    png_marker = f"Synthetic-private-png-{uuid4().hex}"
    png = _private_png(png_marker)
    png_wire = b64encode(png).decode("ascii")
    document = await document_service.create_document(
        owner_agent_id=author_id, title="Synthetic historical attachment", content=f"<p>{cleartext}</p>", task_id=None,
    )
    document_id = document.id
    document_uri = f"document://{document_id}"
    image = await file_share.resource_create(
        ResourceContext(author_id, "internal"), f"{document_uri}/attachments/", png, name="synthetic.png",
    )
    historical_uri, history_content = document_uri, cleartext
    if legacy_local:
        historical_png = _private_png(f"Synthetic-historical-png-{uuid4().hex}")
        history_file = await file_share.resource_create(
            ResourceContext(author_id, "internal"), f"{document_uri}/attachments/", historical_png, name="historical.png",
        )
        historical_uri, history_content = history_file.uri, b64encode(historical_png).decode("ascii")
    await document_service.share_document(
        document_id, owner_agent_id=author_id, target_agent_id=viewer_id, access="read", task_id=None,
    )
    legacy_references = [image.uri]
    if scenario == "mutable_document":
        legacy_references = [document_uri]
    elif scenario == "mixed":
        assert chat_context is not None
        legacy_references.append(chat_context["uri"])
    elif scenario == "other_mime":
        text_file = await file_share.resource_create(
            ResourceContext(author_id, "internal"), f"{document_uri}/attachments/", b"Synthetic text", name="readme.txt",
        )
        legacy_references = [text_file.uri]
    await db.commit()
    if chat_context is None:
        room = await create_internal_room(actor_user_id=requester_id, agent_id=viewer_id)
        assert room is not None
        room_id = room.id
    else:
        room_id = chat_context["room_id"]
        monkeypatch.setattr(settings, "APP_ENV", "prod")

    signal = Signal("synthetic-chat-attachment")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    dispatch = AsyncMock(wraps=harness.dispatch_conversation) if legacy_local else AsyncMock(return_value=DispatchResult(
        prompt="Synthetic dispatch", decision=DispatchDecision(route="EXEC"),
    ))
    analyze = (AsyncMock(wraps=harness.analyze_conversation_work) if legacy_local else
               AsyncMock(return_value=ConversationWorkAnalysis()))
    monkeypatch.setattr(harness, "dispatch_conversation", dispatch)
    monkeypatch.setattr(harness, "analyze_conversation_work", analyze)

    original_import = builtins.__import__
    sdk_imports: list[str] = []
    compatibility = Mock(side_effect=RuntimeError("This attachment declaration stays on the historical engine."))
    if legacy_local:
        async def open_legacy_tools(*args, **kwargs):
            return compatibility(*args, **kwargs)

        monkeypatch.setattr(harness, "build_conversation_toolset", open_legacy_tools)
        monkeypatch.setattr(harness, "sdk_conversation_toolset", compatibility)

    def forbid_sdk(name, *args, **kwargs):
        if legacy_local and name == "conversation_interrupt":
            return compatibility()
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            sdk_imports.append(name)
            raise ImportError("Native Chat media must not use the historical SDK.")
        return original_import(name, *args, **kwargs)

    references = {historical_uri, image.uri}
    media_reads = []
    preflight_reads = []
    info = file_share.resource_info
    preflight_info = file_share.accessible_resource_info

    async def observe_info(ctx, uri, *args, **kwargs):
        if uri in references:
            assert ctx.agent_id == viewer_id and ctx.task_id is None
            media_reads.append(uri)
        return await info(ctx, uri, *args, **kwargs)

    monkeypatch.setattr(file_share, "resource_info", observe_info)

    async def observe_preflight(ctx, uri, capability, *args, **kwargs):
        if uri in references:
            assert ctx.agent_id == viewer_id and ctx.task_id is None and capability == "read"
            preflight_reads.append(uri)
        return await preflight_info(ctx, uri, capability, *args, **kwargs)

    monkeypatch.setattr(file_share, "accessible_resource_info", observe_preflight)
    provider_requests = []
    answer = "Synthetic attachment dialogue complete."

    async def respond(request):
        assert request.headers["Authorization"] == "Bearer synthetic-chat-attachment-key"
        body = await request.json()
        provider_requests.append(body)
        assert body["stream"] is True and body["store"] is False
        wire = responses_sse({
            "id": f"synthetic-attachment-{len(provider_requests)}", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"],
            "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "annotations": [], "text": answer}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    relay = rust_tool_turn.relay_native_turn
    current_text = "Read the synthetic image in this turn."
    after_provider_commit = asyncio.Event()

    async def hold_current_completion(process, request, **kwargs):
        result = await relay(process, request, **kwargs)
        if current_text in request.prompt and not kwargs["replay"] and not after_provider_commit.is_set():
            after_provider_commit.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold_current_completion)

    async def send(value, uris):
        if chat_context is None:
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=requester_id, room_id=room_id, client_message_id=uuid4(), text=value,
                    resource_uris=uris, release_request_transaction=True,
                ) is not None
        else:
            response = await chat_context["client"].post(
                f"/api/chat/rooms/{room_id}/messages", headers=chat_context["headers"],
                json={"client_message_id": str(uuid4()), "text": value, "resource_uris": uris},
            )
            assert response.status_code == 201, response.text

    async def start():
        async with get_db_session():
            row = await claim_next_round("chat-attachments")
            assert row is not None and row.lease_token is not None
            if legacy_local:
                assert row.driver_code == "internal"
            return row.id, asyncio.create_task(scheduler._execute(row.id, row.lease_token))

    server = web.Application()
    server.router.add_post("/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", forbid_sdk)
        async with asyncio.timeout(35):
            if kept_legacy:
                await send("Inspect this synthetic attachment.", legacy_references)
                if scenario == "denied":
                    async with get_db_session():
                        await document_service.share_document(
                            document_id, owner_agent_id=author_id, target_agent_id=viewer_id, access="none", task_id=None,
                        )
                round_id, work = await start()
                await work
                compatibility.assert_called_once()
                row = await db.get(ConversationRound, round_id)
                assert row is not None and row.encrypted_checkpoint is None
                assert row.last_error == "This attachment declaration stays on the historical engine."
                assert not provider_requests and not media_reads and not sdk_imports
                return

            await send("", [historical_uri])
            history_id, historical_run = await start()
            await historical_run
            assert len(provider_requests) == 1, (await db.get(ConversationRound, history_id)).last_error
            assert history_content in json.dumps(provider_requests[0]["input"]), provider_requests[0]["input"]
            await send(current_text, [image.uri])
            round_id, interrupted = await start()
            waiting = asyncio.create_task(after_provider_commit.wait())
            try:
                await asyncio.wait({waiting, interrupted}, return_when=asyncio.FIRST_COMPLETED)
                failed = await db.get(ConversationRound, round_id)
                assert after_provider_commit.is_set(), failed.last_error
            finally:
                waiting.cancel()
                interrupted.cancel()
                await asyncio.gather(waiting, interrupted, return_exceptions=True)

            assert len(provider_requests) == 2
            turns = provider_requests[1]["input"]
            [historical] = [index for index, item in enumerate(turns) if history_content in json.dumps(item)] or pytest.fail(str(turns))
            current = next(index for index, item in enumerate(turns) if current_text in json.dumps(item))
            assert historical < current and any(item.get("role") == "assistant" for item in turns[historical + 1:current])
            assert turns[historical]["role"] == "user" and historical_uri in json.dumps(turns[historical])
            assert {part["image_url"] for part in turns[current]["content"] if part.get("type") == "input_image"} == {
                f"data:image/png;base64,{png_wire}",
            }
            assert png_wire not in json.dumps(turns[historical]) and history_content not in json.dumps(turns[current])
            reads = list(media_reads)
            assert {uri for uri in reads} == references
            qualified_before = list(preflight_reads)
            if legacy_local:
                assert qualified_before == [historical_uri, historical_uri, image.uri]
            await db.refresh(failed)
            saved_checkpoint = await asyncio.to_thread(read_checkpoint_payload, failed.encrypted_checkpoint)
            checkpoint = json.dumps(saved_checkpoint)
            assert historical_uri in checkpoint and image.uri in checkpoint
            assert history_content not in checkpoint and png_wire not in checkpoint
            if legacy_local:
                assert saved_checkpoint["driver_code"] == "internal"
                assert saved_checkpoint["data"]["rust_tool_turn"]["production_local"] is True

            await document_service.share_document(
                document_id, owner_agent_id=author_id, target_agent_id=viewer_id, access="none", task_id=None,
            )
            resumed_id, resumed = await start()
            assert resumed_id == round_id
            await resumed
            assert len(provider_requests) == 2 and media_reads == reads and preflight_reads == qualified_before
            await db.refresh(failed)
            assert failed.status == "SUCCEEDED" and failed.execution_result["result"] == answer, failed.last_error

            rounds = [history_id, round_id]
            denied_requests = []
            if not legacy_local:
                await send("Check the revoked attachment without guessing.", [image.uri])
                denied_id, denied = await start()
                await denied
                saved_denial = await db.get(ConversationRound, denied_id)
                assert saved_denial.status == "SUCCEEDED" and len(provider_requests) == 3, saved_denial.last_error
                assert "Media not supplied natively" in json.dumps(provider_requests[2])
                denied_requests.append(provider_requests[2])
                rounds.append(denied_id)

            await document_service.share_document(
                document_id, owner_agent_id=author_id, target_agent_id=viewer_id, access="read", task_id=None,
            )
            if legacy_local:
                history_only_prompt = "Review the two previously attached synthetic images."
                await send(history_only_prompt, [])
                history_only_id, history_only = await start()
                await history_only
                saved_history = await db.get(ConversationRound, history_only_id)
                assert saved_history is not None and saved_history.status == "SUCCEEDED", saved_history.last_error
                assert len(provider_requests) == 3
                [first_image] = [item for item in provider_requests[2]["input"] if history_content in json.dumps(item)]
                [second_image] = [item for item in provider_requests[2]["input"] if png_wire in json.dumps(item)]
                [history_only_turn] = [item for item in provider_requests[2]["input"] if history_only_prompt in json.dumps(item)]
                assert historical_uri in json.dumps(first_image) and current_text in json.dumps(second_image)
                assert history_content not in json.dumps(history_only_turn) and png_wire not in json.dumps(history_only_turn)
                rounds.append(history_only_id)
            prepare = rust_chat_attachments.prepare_native_inputs
            prepared_before_revocation = False

            async def revoke_after_preparation(*args, **kwargs):
                nonlocal prepared_before_revocation
                prepared = await prepare(*args, **kwargs)
                assert prepared[image.uri].content is not None and prepared[image.uri].content.data == png
                prepared_before_revocation = True
                await release_db_transaction()
                async with get_db_session():
                    await document_service.share_document(
                        document_id, owner_agent_id=author_id, target_agent_id=viewer_id, access="none", task_id=None,
                    )
                return prepared

            monkeypatch.setattr(rust_chat_attachments, "prepare_native_inputs", revoke_after_preparation)
            await send("Check the attachment while its authorization changes.", [image.uri])
            revoked_id, revoked = await start()
            await revoked
            saved_revocation = await db.get(ConversationRound, revoked_id)
            assert prepared_before_revocation and saved_revocation.status == "SUCCEEDED", saved_revocation.last_error
            assert len(provider_requests) == 4
            assert "Media not supplied natively" in json.dumps(provider_requests[-1])
            denied_requests.append(provider_requests[-1])

            records = "\n".join([await _journal_records(db, identifier) for identifier in (*rounds, revoked_id)])
            assert all(value in records for value in ("galaris.round-attachment-inference-request/v1", historical_uri, image.uri))
            for private in (history_content, cleartext, png_marker, png_wire, png_marker.encode().hex()):
                assert private not in records and private not in json.dumps(denied_requests)
            assert sdk_imports == []
            if legacy_local:
                compatibility.assert_not_called()
                configured = await db.get(Agent, viewer_id)
                assert configured is not None and configured.agent_driver == "internal"
    finally:
        monkeypatch.setattr(builtins, "__import__", original_import)
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("revoke", [False, True])
@pytest.mark.parametrize("driver", [RUST_HARNESS_CODE, "internal"])
async def test_reply_now_replaces_chat_draft_with_current_attachment_grants(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, attachment_context, revoke, driver,
):
    db = inference_db
    if driver == "internal":
        agent = await db.get(Agent, attachment_context["agent_id"])
        author = await db.get(Agent, attachment_context["other_agent_id"])
        assert agent is not None and author is not None
        user_id, room_id = attachment_context["user_id"], attachment_context["room_id"]
        monkeypatch.setattr(settings, "APP_ENV", "prod")
    else:
        agent, requester, owner = await _scope(db)
        title = Title(label=f"Synthetic document role {uuid4().hex}", gender="X")
        db.add(title)
        await db.flush()
        author = Agent(code=f"author-{uuid4().hex}", first_name="Synthetic", last_name="Author",
                       user_id=owner.id, title_id=title.id)
        db.add(author)
        await db.flush()
        user_id = requester.id
    agent_id, author_id = agent.id, author.id
    for principal in (agent_id, author_id):
        await sync_integrated_service_connections(principal)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic reply provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-reply-key")
    provider.is_active = True
    llm = LLM(provider=provider, code=f"synthetic-reply-{uuid4().hex}", llm_name="gpt-5.4",
              label="Synthetic reply model", input_image=True, context_length=196_608)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Synthetic reply profile", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = driver
    data_marker = f"Synthetic reply image-{uuid4().hex}"
    png = _private_png(data_marker)
    encoded = b64encode(png).decode("ascii")
    container = await document_service.create_document(
        owner_agent_id=author_id, title="Synthetic reply source", content="<p>Synthetic source</p>", task_id=None,
    )
    document_id = container.id
    resource = await file_share.resource_create(
        ResourceContext(author_id, "internal"), f"document://{document_id}/attachments/", png, name="synthetic.png",
    )
    await document_service.share_document(
        document_id, owner_agent_id=author_id, target_agent_id=agent_id, access="read", task_id=None,
    )
    await db.commit()
    if driver != "internal":
        room = await create_internal_room(actor_user_id=user_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id

    signal = Signal("synthetic-reply-attachment")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic dispatch", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))
    monkeypatch.setattr(harness, "create_agent", AsyncMock(side_effect=AssertionError("Reply Now must not use the historical SDK.")))

    draft, answer = "Synthetic abandoned draft.", "Synthetic replacement reply."
    prompt = "Describe my synthetic attachment."
    draft_progress, disconnected, completed = asyncio.Event(), asyncio.Event(), asyncio.Event()
    published = []

    async def publish(target, event):
        assert target == room_id
        published.append(event)
        if event.message is not None and event.message.type == "text" and draft in event.message.content:
            draft_progress.set()

    monkeypatch.setattr(facade, "publish_runtime_event", publish)
    provider_calls = []

    async def respond(request):
        assert request.headers["Authorization"] == "Bearer synthetic-reply-key"
        body = await request.json()
        provider_calls.append(body)
        assert body["stream"] is True and body["store"] is False
        first = len(provider_calls) == 1
        wire = responses_sse({
            "id": f"synthetic-reply-{len(provider_calls)}", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"],
            "output": [{"id": "answer", "type": "message", "role": "assistant", "status": "completed",
                        "content": [{"type": "output_text", "annotations": [], "text": draft if first else answer}]}],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        }, empty_terminal=True)
        if not first:
            return web.Response(text=wire, content_type="text/event-stream")
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        await response.prepare(request)
        try:
            for frame in wire.strip().split("\n\n"):
                await response.write((frame + "\n\n").encode())
                if json.loads(frame.removeprefix("data: "))["type"] == "response.output_text.delta":
                    await asyncio.Future()
        finally:
            disconnected.set()
        return response

    relay = rust_reply.relay_native_turn
    media_reads = []
    info = file_share.resource_info

    async def observe_info(ctx, uri, *args, **kwargs):
        if uri == resource.uri:
            assert ctx.agent_id == agent_id and ctx.task_id is None
            media_reads.append(uri)
        return await info(ctx, uri, *args, **kwargs)

    async def suspend_after_settlement(*args, **kwargs):
        result = await relay(*args, **kwargs)
        if not kwargs["replay"]:
            completed.set()
            await asyncio.Future()
        return result

    monkeypatch.setattr(file_share, "resource_info", observe_info)
    monkeypatch.setattr(rust_reply, "relay_native_turn", suspend_after_settlement)

    async def start():
        async with get_db_session():
            row = await claim_next_round("chat-reply-attachment")
            assert row is not None and row.lease_token is not None
            return row.id, row.lease_token, asyncio.create_task(scheduler._execute(row.id, row.lease_token))

    async def wait_for(event, running, round_id):
        waiter = asyncio.create_task(event.wait())
        try:
            await asyncio.wait({waiter, running}, return_when=asyncio.FIRST_COMPLETED)
            if not event.is_set():
                await running
                async with get_db_session() as observer:
                    failed = await observer.get(ConversationRound, round_id)
                    pytest.fail(f"The Chat round did not reach its expected runtime event: {failed.last_error}")
        finally:
            waiter.cancel()
            await asyncio.gather(waiter, return_exceptions=True)

    server = web.Application()
    server.router.add_post("/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(35):
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=user_id, room_id=room_id, client_message_id=uuid4(), text=prompt,
                    resource_uris=[resource.uri], release_request_transaction=True,
                ) is not None
            round_id, original_lease, work = await start()
            await wait_for(draft_progress, work, round_id)
            async with get_db_session():
                await control_round(room_id, round_id, "respond", expected_attempt=1)
            await work
            await disconnected.wait()
            async with get_db_session() as observer:
                stopped = await observer.get(ConversationRound, round_id)
                assert stopped.status == "FROZEN" and stopped.response_only and stopped.lease_token is None, stopped.last_error
                payload = await asyncio.to_thread(read_checkpoint_payload, stopped.encrypted_checkpoint)
                assert payload["data"]["rust_tool_turn"]["production_local"] is (driver == "internal")
                assert payload["driver_code"] == stopped.driver_code == "internal"

            if revoke:
                async with get_db_session():
                    await document_service.share_document(
                        document_id, owner_agent_id=author_id, target_agent_id=agent_id, access="none", task_id=None,
                    )
            next_round, reply_lease, work = await start()
            assert next_round == round_id and reply_lease != original_lease
            await wait_for(completed, work, round_id)
            assert len(provider_calls) == 2
            [ordinary, replacement] = provider_calls
            assert encoded in json.dumps(ordinary) and "input_image" in json.dumps(ordinary)
            assert not replacement.get("tools") and draft not in json.dumps(replacement)
            [current] = [item for item in replacement["input"] if prompt in json.dumps(item)]
            assert current["role"] == "user" and resource.uri in json.dumps(current)
            image_urls = [part["image_url"] for part in current["content"] if part["type"] == "input_image"]
            if revoke:
                assert not image_urls and "Media not supplied natively" in json.dumps(current)
            else:
                assert image_urls == [f"data:image/png;base64,{encoded}"]

            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
            assert work.cancelled()
            reads = list(media_reads)
            async with get_db_session() as observer:
                stopped = await observer.get(ConversationRound, round_id)
                payload = await asyncio.to_thread(read_checkpoint_payload, stopped.encrypted_checkpoint)
                assert "rust_reply" in payload["data"] and resource.uri in json.dumps(payload)
                assert all(private not in json.dumps(payload) for private in (data_marker, encoded, draft))
            recovered, recovery_lease, work = await start()
            assert recovered == round_id and recovery_lease not in {reply_lease, original_lease}
            await work
            assert len(provider_calls) == 2 and media_reads == reads
            async with get_db_session() as observer:
                final = await observer.get(ConversationRound, round_id)
                assert final.status == "SUCCEEDED" and final.execution_result["result"] == answer, final.last_error
                assert final.driver_code == "internal" and (await observer.get(Agent, agent_id)).agent_driver == driver
                assert final.execution_result["metadata"]["inference_backend"] == "rust_conversation_reply"
                outbound = list(await observer.scalars(select(Message).where(
                    Message.messenger_room_id == room_id, Message.direction == "outbound",
                )))
                assert [item.text for item in outbound] == [answer]
                records = await _journal_records(observer, round_id)
                assert "galaris.round-attachment-inference-request/v1" in records and resource.uri in records
                assert all(private not in records for private in (data_marker, encoded, data_marker.encode().hex()))
            assert [(event.round_id, event.success) for event in published if event.kind == "finished" and event.success] == [
                (round_id, True),
            ]
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
