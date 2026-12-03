"""An editor message keeps its selection and exact closed edit across native recovery."""

import asyncio
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import DispatchDecision, DispatchResult
from app.agent.contracts import ConversationWorkAnalysis
from app.agent.models import Agent
from app.conversation import controller, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.models import ConversationRound
from app.conversation.service import claim_next_round, control_round
from app.document import document_service
from app.file_share import ResourceContext, resource_info, resource_read
from app.harness import conversation as harness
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
from core.util import decrypt_value, get_encryption_service
from tests import conftest as inference_fixtures

from .test_attachment_http import attachment_context as attachment_context


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("operation", "recovery"), [
    ("edit", "live"), ("edit", "resume"), ("edit", "revoked"), ("edit", "lost_receipt"), ("edit", "reply"),
    ("rename", "resume"),
])
async def test_document_editor_keeps_focus_approval_and_revision_across_native_recovery(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, operation, recovery,
):
    ctx = attachment_context
    agent_id, user_id, author_id = ctx["agent_id"], ctx["user_id"], ctx["other_agent_id"]
    selected, replacement = "café🎛", "café réglé"
    rename = operation == "rename"
    subject = "Rename this displayed document without changing its content." if rename else (
        "Correct only the selected phrase and keep the other blocks."
    )
    title, new_title = "Synthetic draft", "Synthetic reviewed draft"
    read_tool, write_tool = ("file_info", "file_rename") if rename else ("file_read", "file_edit")
    async with get_db_session() as db:
        agent = await db.get(Agent, agent_id)
        assert agent is not None
        await sync_integrated_service_connections(agent_id)
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic editor provider", catalog_code="openai-api")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-native-editor-key")
        provider.is_active = True
        model = LLM(code=f"rust-editor-{uuid4()}", label="Synthetic editor model", llm_name="gpt-5.4", provider=provider)
        db.add(model)
        await db.flush()
        profile = LlmProfile(label="Synthetic document editor profile", text_low_llm_id=model.id)
        db.add(profile)
        await db.flush()
        agent.profile_id = profile.id
        agent.agent_driver = RUST_HARNESS_CODE
        document = await document_service.create_document(owner_agent_id=author_id, title=title,
            content=f"<h1>Synthetic overview</h1><p>{selected}.</p><p>Keep this sibling.</p>", task_id=None)
        document_id, uri = document.id, f"document://{document.id}"
        await document_service.share_document(document_id, owner_agent_id=author_id,
            target_agent_id=agent_id, access="edit", task_id=None)
        await db.commit()
        original = await resource_read(ResourceContext(author_id, "internal"), uri)
        assert original.revision is not None
        revision = original.revision
        initial = await resource_info(ResourceContext(author_id, "internal"), uri)
        lock_version = initial.lock_version
        assert lock_version is not None
        new_revision = revision if rename else revision + 1

    signal = Signal("synthetic-native-editor")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic dispatch", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))

    def forbid_sdk(*_args, **_kwargs):
        raise AssertionError("The document editor used the SDK adapter.")

    for fallback in ("create_agent", "build_conversation_toolset", "sdk_conversation_toolset"):
        monkeypatch.setattr(harness, fallback, forbid_sdk)

    boundary, release = asyncio.Event(), asyncio.Event()
    save = RoundCheckpointWriter.save

    async def hold_saved_edit(self, checkpoint):
        after_edit = recovery != "live" and not boundary.is_set() and any(
            effect["tool_name"] == write_tool and effect["status"] == "completed"
            for effect in checkpoint.data.get("effects", [])
        )
        if not after_edit or recovery != "lost_receipt":
            await save(self, checkpoint)
        if after_edit:
            boundary.set()
            await release.wait()

    monkeypatch.setattr(RoundCheckpointWriter, "save", hold_saved_edit)
    calls = []
    final_answer = "The displayed document was renamed." if rename else "The selected paragraph was corrected."

    def assert_original_read(value):
        assert value["revision"] == revision
        if rename:
            assert value["name"] == title and value["lock_version"] == lock_version
        else:
            assert selected in value["content"]

    async def provider_responses(request):
        assert request.headers["Authorization"] == "Bearer synthetic-native-editor-key"
        body = await request.json()
        assert body["stream"] and not body["store"]
        index = len(calls)
        calls.append(body)
        reply_only = recovery == "reply" and index == 2
        tools = {item["name"] for item in body.get("tools", [])}
        if reply_only:
            assert not tools and "previous draft was stopped" in body["instructions"]
        else:
            assert {"file_read", "file_create", "file_write", "file_append", "file_edit", "file_rename", "file_copy", "file_move"} <= tools
            assert "Editor conversation exception" in body["instructions"]
        [focus] = [item for item in body["input"] if item.get("role") == "user" and subject in json.dumps(item)]
        text = focus["content"] if isinstance(focus["content"], str) else "\n".join(x.get("text", "") for x in focus["content"])
        assert uri in text and "UTF-16" in text and selected in text
        assert '"cursor":{"offset":24,"before":"café🎛","after":"."}' in text
        values = {item["call_id"]: json.loads(item["output"]) for item in body["input"]
                  if item.get("type") == "function_call_output"}
        if not index:
            item = {"type": "function_call", "id": "read-item", "call_id": "read-editor", "status": "completed",
                    "name": read_tool, "arguments": json.dumps({"uri": uri})}
        elif index == 1:
            assert_original_read(values["read-editor"])
            arguments = ({"uri": uri, "name": new_title, "expected_lock_version": lock_version} if rename else
                         {"uri": uri, "start_line": 2, "end_line": 2, "expected_revision": revision,
                          "content": f"<p>{replacement}.</p>"})
            item = {"type": "function_call", "id": "edit-item", "call_id": "edit-editor", "status": "completed",
                    "name": write_tool, "arguments": json.dumps(arguments)}
        else:
            assert index == 2 and recovery not in {"revoked", "lost_receipt"}
            if reply_only:
                assert not values
            else:
                assert_original_read(values["read-editor"])
                changed = values["edit-editor"]
                assert changed["uri"] == uri and changed["revision"] == new_revision and changed["operation"] == operation
                if rename:
                    assert changed["name"] == new_title and changed["lock_version"] == lock_version + 1
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "editor-answer",
                    "content": [{"type": "output_text", "annotations": [], "text": final_answer}]}
        wire = responses_sse({
            "id": f"synthetic-editor-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item], "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    async def start():
        async with get_db_session():
            claimed = await claim_next_round("synthetic-native-editor")
            assert claimed is not None and claimed.lease_token is not None
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post("/v1/responses", provider_responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(35):
            response = await ctx["client"].post(ctx["url"].replace("/attachments", "/messages"), headers=ctx["headers"], json={
                "text": subject, "client_message_id": str(uuid4()), "displayed_document_id": str(document_id),
                "document_editor": True, "document_focus": {"revision": revision, "surface": "rendered",
                    "selection": {"start": 18, "end": 24, "text": selected},
                    "cursor": {"offset": 24, "before": selected, "after": "."}},
            })
            assert response.status_code == 201, response.text
            round_id, work = await start()
            await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None and saved.status == "WAITING_APPROVAL", saved.last_error
                before = await resource_read(ResourceContext(author_id, "internal"), uri)
                assert before.revision == revision and selected in before.content
                [approval] = list(await db.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"round:{round_id}",
                )))
                assert approval.status == "pending" and approval.capability_name == write_tool
                approval_id = approval.id
                assert await answer_action(approval_id, user_id=user_id, approved=True)
            assert await wake_authorization_context(agent_id, f"round:{round_id}")
            resumed_id, work = await start()
            assert resumed_id == round_id
            if recovery != "live":
                reached = asyncio.create_task(boundary.wait())
                try:
                    await asyncio.wait({work, reached}, return_when=asyncio.FIRST_COMPLETED)
                    assert boundary.is_set(), "The editor never settled its approved write"
                finally:
                    reached.cancel()
                    await asyncio.gather(reached, return_exceptions=True)
                if recovery == "reply":
                    async with get_db_session() as db:
                        current = await db.get(ConversationRound, round_id)
                        assert current is not None
                        await control_round(ctx["room_id"], round_id, "respond", expected_attempt=current.attempt_count)
                    release.set()
                    await work
                else:
                    work.cancel()
                    await asyncio.gather(work, return_exceptions=True)
                assert len(calls) == 2
                if recovery == "revoked":
                    async with get_db_session():
                        await document_service.share_document(document_id, owner_agent_id=author_id,
                            target_agent_id=agent_id, access="none", task_id=None)
                if recovery == "lost_receipt":
                    async with get_db_session():
                        assert await claim_next_round("synthetic-native-editor") is None
                else:
                    resumed_id, work = await start()
                    assert resumed_id == round_id
            if recovery != "lost_receipt":
                await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None
                ledger = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                assert len(calls) == len(ledger) == (2 if recovery in {"revoked", "lost_receipt"} else 3), saved.last_error
                result = await resource_read(ResourceContext(author_id, "internal"), uri)
                assert result.revision == new_revision
                if rename:
                    assert result.content == original.content
                    renamed = await resource_info(ResourceContext(author_id, "internal"), uri)
                    assert renamed.name == new_title and renamed.lock_version == lock_version + 1
                else:
                    assert replacement in result.content
                assert "Keep this sibling." in result.content and "Synthetic overview" in result.content
                settled = await db.get(ActionAuthorization, approval_id)
                assert settled is not None and settled.status == "completed" and settled.encrypted_receipt is not None
                effect = json.loads(decrypt_value(settled.encrypted_receipt))
                if isinstance(effect, str):
                    effect = json.loads(effect)
                assert effect["uri"] == uri and effect["revision"] == new_revision and effect["operation"] == operation
                if recovery in {"revoked", "lost_receipt"}:
                    assert saved.status == "ERROR_RESOLVED" and saved.last_error
                else:
                    assert saved.status == "SUCCEEDED" and saved.execution_result["result"] == final_answer, saved.last_error
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
