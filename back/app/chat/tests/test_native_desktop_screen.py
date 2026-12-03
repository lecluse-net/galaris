"""Qualify capture from the admitted desktop tab through the native Chat loop."""

import asyncio
import json
from base64 import b64encode
from io import BytesIO
from secrets import token_urlsafe
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from PIL import Image
from sqlalchemy import select

from app.agent import DispatchDecision, DispatchResult
from app.agent.contracts import ConversationWorkAnalysis
from app.agent.models import Agent
from app.conversation import controller, scheduler
from app.conversation.models import ConversationRound
from app.conversation.service import claim_next_round, control_round
from app.file_share import ResourceContext, resource_delete, resource_list
from app.harness import conversation as harness, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import inbound
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.services import sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures

from ..desktop_screen import SCREEN_HEADER
from ..models import ChatDesktopScreenRequest
from .test_desktop_screen import ROOT, attachment_context as attachment_context, web_headers


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("recovery", ["live", "resume", "deleted", "reply"])
async def test_native_round_capture_keeps_tab_consent_and_the_private_jpeg(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, recovery,
):
    ctx = attachment_context
    agent_id, user_id = ctx["agent_id"], ctx["user_id"]
    async with get_db_session() as db:
        agent = await db.get(Agent, agent_id)
        assert agent is not None
        await sync_integrated_service_connections(agent.id)
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic screen provider", catalog_code="openai-api")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-native-screen-key")
        provider.is_active = True
        model = LLM(code=f"rust-screen-{uuid4()}", label="Synthetic screen model", llm_name="gpt-5.4",
                    provider=provider, input_image=True, context_length=196_608)
        db.add(model)
        await db.flush()
        profile = LlmProfile(label="Synthetic desktop screen profile", text_low_llm_id=model.id)
        db.add(profile)
        await db.flush()
        agent.profile_id = profile.id
        agent.agent_driver = RUST_HARNESS_CODE
        await db.commit()
        scope = ResourceContext(agent_id, "internal")
        initial = {entry.uri for entry in (await resource_list(scope, "file://")).entries}

    signal = Signal("synthetic-native-screen")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic dispatch", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))

    def forbid_sdk(*_args, **_kwargs):
        raise AssertionError("The desktop-screen turn used the SDK adapter.")

    for fallback in ("create_agent", "build_conversation_toolset", "sdk_conversation_toolset"):
        monkeypatch.setattr(harness, fallback, forbid_sdk)

    calls = []
    turn_output = "The approved synthetic screenshot is ready."
    attach_text = "Inspect the attached screenshot now."
    reason = "Check the synthetic desktop chart"
    boundary, release = asyncio.Event(), asyncio.Event()
    relay = rust_tool_turn.relay_native_turn

    async def hold_next_open(*args, **kwargs):
        if not kwargs["replay"] and len(calls) == 1 and not boundary.is_set():
            boundary.set()
            await release.wait()
        return await relay(*args, **kwargs)

    monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold_next_open)

    async def provider_responses(request):
        assert request.headers["Authorization"] == "Bearer synthetic-native-screen-key"
        body = await request.json()
        assert body["stream"] and not body["store"]
        index = len(calls)
        calls.append(body)
        tools = {item["name"] for item in body.get("tools", [])}
        if not index:
            assert "chat_screenshot" in tools
            item = {"type": "function_call", "id": "capture-item", "call_id": "capture-1", "status": "completed",
                    "name": "chat_screenshot", "arguments": json.dumps({"reason": reason})}
        elif index == 1:
            receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
            if recovery == "reply":
                assert not tools and not receipts and uri not in json.dumps(body)
            else:
                assert "chat_screenshot" in tools
                [result] = receipts
                assert result["call_id"] == "capture-1"
                assert json.loads(result["output"]) == {
                    "uri": uri, "name": "screenshot.jpg", "media_type": "image/jpeg",
                }
            assert "data:image" not in json.dumps(body)
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "screen-answer",
                    "content": [{"type": "output_text", "annotations": [], "text": turn_output}]}
        else:
            assert index == 2 and recovery == "live"
            [current] = [item for item in body["input"] if attach_text in json.dumps(item)]
            [picture] = [part for part in current["content"] if part.get("type") == "input_image"]
            assert current["role"] == "user" and picture["image_url"] == f"data:image/jpeg;base64,{b64encode(data).decode()}"
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "attachment-answer",
                    "content": [{"type": "output_text", "annotations": [], "text": "The synthetic attachment is visible."}]}
        wire = responses_sse({
            "id": f"synthetic-screen-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item], "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    async def start():
        async with get_db_session():
            claimed = await claim_next_round("synthetic-native-screen")
            assert claimed is not None and claimed.lease_token is not None
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post("/v1/responses", provider_responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    uri = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            client = ctx["client"]
            desktop = await web_headers(ctx, token_urlsafe(32))
            foreign = {**desktop, SCREEN_HEADER: token_urlsafe(32)}
            for headers in (desktop, foreign):
                assert (await client.post(ROOT + "/poll?initialize=true", headers=headers)).status_code == 200
            sent = await client.post(ctx["url"].replace("/attachments", "/messages"), headers=desktop,
                json={"text": "Inspect this synthetic desktop chart.", "client_message_id": str(uuid4())})
            assert sent.status_code == 201, sent.text
            round_id, work = await start()
            await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None and saved.status == "WAITING_APPROVAL", saved.last_error
                assert not list(await db.scalars(select(ChatDesktopScreenRequest.id)))
                [approval] = list(await db.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"round:{round_id}",
                )))
                assert approval.status == "pending" and approval.capability_name == "chat_screenshot"
                assert await answer_action(approval.id, user_id=user_id, approved=True)
            assert await wake_authorization_context(agent_id, f"round:{round_id}")
            assert (await client.post(ROOT + "/poll?initialize=true", headers=desktop)).status_code == 200
            reclaimed, work = await start()
            assert reclaimed == round_id
            poll = await client.post(ROOT + "/poll", headers=desktop)
            assert poll.status_code == 200 and poll.json()["reason"] == reason
            target = f'{ROOT}/{poll.json()["id"]}/complete'
            jpeg = BytesIO()
            Image.new("RGB", (32, 24), "#008080").save(jpeg, format="JPEG")
            data = jpeg.getvalue()
            assert (await client.post(target, headers={**foreign, "Content-Type": "image/jpeg"}, content=data)).status_code == 404
            approved = await client.post(target, headers={**desktop, "Content-Type": "image/jpeg"}, content=data)
            assert approved.status_code == 204, approved.text
            reached = asyncio.create_task(boundary.wait())
            try:
                await asyncio.wait({work, reached}, return_when=asyncio.FIRST_COMPLETED)
                assert boundary.is_set(), "The provider continuation did not follow a settled screen receipt"
            finally:
                reached.cancel()
                await asyncio.gather(reached, return_exceptions=True)
            async with get_db_session() as db:
                assert not list(await db.scalars(select(ChatDesktopScreenRequest.id)))
                [uri] = {entry.uri for entry in (await resource_list(scope, "file://")).entries} - initial
            file_url = f"/api/file-share/files/{uri.removeprefix('file://')}/content"
            fetched = await client.get(file_url, headers=desktop, params={"agent_id": agent_id})
            assert fetched.status_code == 200 and fetched.content == data and fetched.headers["content-type"] == "image/jpeg"
            assert (await client.get(file_url, headers=desktop, params={"agent_id": ctx["other_agent_id"]})).status_code == 404
            if recovery != "live":
                if recovery == "reply":
                    async with get_db_session() as db:
                        current = await db.get(ConversationRound, round_id)
                        assert current is not None
                        await control_round(ctx["room_id"], round_id, "respond", expected_attempt=current.attempt_count)
                    await work
                else:
                    work.cancel()
                    await asyncio.gather(work, return_exceptions=True)
                    assert work.cancelled()
                assert len(calls) == 1
                if recovery == "deleted":
                    async with get_db_session():
                        await resource_delete(scope, uri)
                assert (await client.post(ROOT + "/poll?initialize=true", headers=desktop)).status_code == 200
                reclaimed, work = await start()
                assert reclaimed == round_id
            release.set()
            await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None
                ledger = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                assert len(calls) == len(ledger) == (1 if recovery == "deleted" else 2)
                assert not list(await db.scalars(select(ChatDesktopScreenRequest.id)))
                if recovery == "deleted":
                    assert saved.status == "ERROR_RESOLVED" and "capture" in saved.last_error.casefold(), saved.last_error
                else:
                    assert saved.status == "SUCCEEDED" and saved.execution_result["result"] == turn_output, saved.last_error
                    backend = "rust_conversation_reply" if recovery == "reply" else "rust_conversation_tools"
                    assert saved.execution_result["metadata"]["inference_backend"] == backend
                    assert {entry.uri for entry in (await resource_list(scope, "file://")).entries} == initial | {uri}
            if recovery == "live":
                attached = await client.post(ctx["url"].replace("/attachments", "/messages"), headers=desktop,
                    json={"text": attach_text, "resource_uris": [uri], "client_message_id": str(uuid4())})
                assert attached.status_code == 201, attached.text
                attached_round, work = await start()
                assert attached_round != round_id
                await work
                async with get_db_session() as db:
                    saved = await db.get(ConversationRound, attached_round)
                    assert saved is not None and saved.status == "SUCCEEDED" and len(calls) == 3, saved.last_error
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
