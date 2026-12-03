"""A configured Process editor can resume its exact approved BPMN save in Rust."""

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
from app.connection import Connection
from app.connection.facade import set_connection_active, set_connection_function_state
from app.conversation import controller, scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.models import ConversationRound
from app.conversation.service import claim_next_round, control_round
from app.harness import conversation as harness
from app.harness.contracts import RUST_HARNESS_CODE
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import inbound
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.process import native_definitions, native_sharing
from app.process.models import ProcessDefinitionRevision, ProcessRun
from app.process.tests.test_native_bpmn import graph
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from core.database import get_db_session
from core.util import decrypt_value, get_encryption_service
from tests import conftest as inference_fixtures

from .test_attachment_http import attachment_context as attachment_context


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("operation", "recovery"), [
    *(("update", case) for case in ("live", "resume", "revoked", "lost_receipt", "reply", "other_write")),
    *(("restore", case) for case in ("live", "resume", "revoked", "lost_receipt", "reply", "drift")),
    *(("mixed", case) for case in ("live", "resume", "revoked", "lost_receipt", "reply", "drift", "historical_deleted")),
])
async def test_saved_process_editor_preserves_the_owner_revision_and_approved_update(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, operation, recovery,
):
    ctx = attachment_context
    agent_id, user_id, author_id = ctx["agent_id"], ctx["user_id"], ctx["other_agent_id"]
    mixed = operation == "mixed"
    restoring = operation in {"restore", "mixed"}
    write_tool = "process_restore" if restoring else "process_update"
    configured_writes = {"process_update", "process_restore"} if mixed else {write_tool}
    blocked = recovery in {"revoked", "lost_receipt", "drift", "historical_deleted"}
    subject = ("Apply the reviewed edit, then restore the selected activity from the first saved revision." if mixed
               else "Restore the original saved revision for the selected activity." if restoring
               else "Save the revised label and layout for the selected activity.")
    initial_graph = graph()
    draft = graph("Review the synthetic draft before collecting the result.")
    draft.node("work").title = "Reviewed activity"
    draft.node("work").x = 240
    draft_graph = draft.model_dump(mode="json")
    async with get_db_session() as db:
        agent = await db.get(Agent, agent_id)
        assert agent is not None
        await sync_integrated_service_connections(agent_id)
        connections = dict((await db.execute(select(ServiceModel.code, Connection.id).join(
            Connection, Connection.service_id == ServiceModel.id,
        ).where(Connection.agent_id == agent_id))).all())
        await set_connection_active(connections["process"], True)
        for action in ("process_create", "process_update", "process_restore", "process_archive", "process_share"):
            state = "ask" if action in configured_writes or recovery == "other_write" and action == "process_archive" else "disabled"
            await set_connection_function_state(connections["process"], action, state, commit=False)
        for action in ("file_create", "file_write", "file_append", "file_edit", "file_rename", "file_copy", "file_move"):
            await set_connection_function_state(connections["file_sharing"], action, "disabled", commit=False)
        for read in ("process_history", "process_validate"):
            await set_connection_function_state(connections["process"], read, "enabled", commit=False)
        definition = await native_definitions.create(actor_agent_id=author_id, title="Synthetic review process", graph=initial_graph)
        assert definition.code is not None
        code, definition_id = definition.code, definition.id
        await native_sharing.grant_agent(code, author_id, agent_id, can_write=True)
        source = await native_definitions.read(code, author_id)
        seeded = graph("Use the existing synthetic collection procedure.") if mixed else draft
        initial = (await native_definitions.update(code, author_id, expected_revision=source["revision"], graph=seeded)
                   if restoring else source)
        provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
        if provider is None:
            provider = LLMProvider(name="Synthetic process editor provider", catalog_code="openai-api")
            db.add(provider)
        provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-process-editor-key")
        provider.is_active = True
        model = LLM(code=f"rust-process-editor-{uuid4()}", label="Synthetic process model", llm_name="gpt-5.4", provider=provider)
        db.add(model)
        await db.flush()
        profile = LlmProfile(label="Synthetic saved editor profile", text_low_llm_id=model.id)
        db.add(profile)
        await db.flush()
        agent.profile_id = profile.id
        agent.agent_driver = RUST_HARNESS_CODE

    signal = Signal("synthetic-native-process-editor")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    monkeypatch.setattr(harness, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic dispatch", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(harness, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))

    def forbid_sdk(*_args, **_kwargs):
        raise AssertionError("This saved Process editor reached the SDK compatibility path.")

    for fallback in ("create_agent", "build_conversation_toolset", "sdk_conversation_toolset"):
        monkeypatch.setattr(harness, fallback, forbid_sdk)

    boundary, release = asyncio.Event(), asyncio.Event()
    save = RoundCheckpointWriter.save

    async def hold_saved_write(self, checkpoint):
        after = recovery != "live" and not boundary.is_set() and any(
            effect["tool_name"] == write_tool and effect["status"] == "completed"
            for effect in checkpoint.data.get("effects", [])
        )
        if not after or recovery != "lost_receipt":
            await save(self, checkpoint)
        if after:
            boundary.set()
            await release.wait()

    monkeypatch.setattr(RoundCheckpointWriter, "save", hold_saved_write)
    calls = []
    final_answer = "The selected activity's saved process was restored." if restoring else "The selected activity's saved process was updated."
    expected_history = [initial["revision"], source["revision"]] if restoring else [initial["revision"]]
    head_revision = initial["revision"] + 1 + mixed
    head_lock = initial["lock_version"] + 1 + mixed
    write_arguments = {
        "process_code": code, "expected_revision": head_revision - 1,
        **({"revision": source["revision"]} if restoring else {"graph": draft_graph}),
    }
    stage_title = "Synthetic approved reviewed workflow"
    stage_arguments = {"process_code": code, "expected_revision": initial["revision"], "title": stage_title, "graph": draft_graph}
    history_request = {"process_code": code, "page": 1, "page_size": 10}
    planned = [
        ("history", "process_history", history_request),
        ("validate", "process_validate", {"graph": initial_graph.model_dump(mode="json") if operation == "restore" else draft_graph}),
        *([("stage", "process_update", stage_arguments), ("review", "process_history", history_request)] if mixed else []),
        ("save", write_tool, write_arguments),
    ]

    def assert_saved_xml(xml):
        if restoring:
            assert xml == source["xml"] and xml != initial["xml"]
        else:
            assert "Reviewed activity" in xml and "Review the synthetic draft" in xml

    async def provider_responses(request):
        assert request.headers["Authorization"] == "Bearer synthetic-process-editor-key"
        body = await request.json()
        assert body["stream"] and not body["store"]
        index = len(calls)
        calls.append(body)
        tools = {item["name"] for item in body.get("tools", [])}
        reply_only = recovery == "reply" and index == len(planned)
        if reply_only:
            assert not tools and "previous draft was stopped" in body["instructions"]
            if mixed:
                assert "process_update" in body["instructions"] and "process_restore" in body["instructions"]
        else:
            assert {"process_history", "process_validate", *configured_writes} <= tools
            assert not (({"process_update", "process_restore", "process_create", "file_edit"} - configured_writes) & tools)
        [focus] = [item for item in body["input"] if item.get("role") == "user" and subject in json.dumps(item)]
        text = focus["content"] if isinstance(focus["content"], str) else "\n".join(x.get("text", "") for x in focus["content"])
        assert f"galaris://processes/{code}" in text and '"selected_node_id":"work"' in text
        assert '"selected_flow_id":"last"' in text and '"scope_path":["root"]' in text
        values = {item["call_id"]: json.loads(item["output"]) for item in body["input"]
                  if item.get("type") == "function_call_output"}
        if not reply_only:
            if index >= 1:
                assert [entry["revision"] for entry in values["history"]["items"]] == expected_history
            if index >= 2:
                assert values["validate"]["valid"] is True
            if mixed and index >= 3:
                assert values["stage"]["revision"] == head_revision - 1
                assert values["stage"]["lock_version"] == head_lock - 1 and values["stage"]["title"] == stage_title
                assert "Reviewed activity" in values["stage"]["xml"]
            if mixed and index >= 4:
                assert [entry["revision"] for entry in values["review"]["items"]] == [head_revision - 1, *expected_history]
        if index < len(planned):
            call_id, name, arguments = planned[index]
            item = {"type": "function_call", "id": f"{call_id}-item", "call_id": call_id, "status": "completed",
                    "name": name, "arguments": json.dumps(arguments)}
        else:
            assert index == len(planned) and not blocked and recovery != "other_write"
            if reply_only:
                assert not values
            else:
                assert values["save"]["id"] == definition_id and values["save"]["revision"] == head_revision
                assert values["save"]["lock_version"] == head_lock
                if mixed:
                    assert values["save"]["title"] == stage_title
                assert_saved_xml(values["save"]["xml"])
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "editor-answer",
                    "content": [{"type": "output_text", "annotations": [], "text": final_answer}]}
        wire = responses_sse({
            "id": f"synthetic-editor-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item], "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    async def start():
        async with get_db_session():
            claimed = await claim_next_round("synthetic-native-process-editor")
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
                "text": subject, "client_message_id": str(uuid4()), "process_editor_context": {
                    "code": code, "revision": initial["revision"], "title": initial["title"], "description": "",
                    "scope_path": ["root"], "selected_node_id": "work", "selected_node_title": "Reviewed activity",
                    "selected_node_kind": "task", "selected_flow_id": "last", "diagram_format": "graph",
                    "diagram": json.dumps(draft_graph),
                },
            })
            assert response.status_code == 201, response.text
            round_id, work = await start()
            await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None
                before = await native_definitions.read(code, author_id)
                assert before["revision"] == initial["revision"] and before["xml"] == initial["xml"]
                if recovery == "other_write":
                    assert not calls and "pydantic_ai" in (saved.last_error or ""), saved.last_error
                    return
                assert saved.status == "WAITING_APPROVAL", saved.last_error
                [approval] = list(await db.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"round:{round_id}",
                )))
                assert approval.status == "pending" and approval.capability_name == ("process_update" if mixed else write_tool)
                assert len(calls) == 3
                if mixed:
                    accepted = json.loads(decrypt_value(approval.encrypted_arguments))
                    assert accepted["expected_revision"] == stage_arguments["expected_revision"]
                    assert accepted["title"] == stage_title
                elif restoring:
                    assert json.loads(decrypt_value(approval.encrypted_arguments)) == write_arguments
                approval_id = approval.id
                assert await answer_action(approval_id, user_id=user_id, approved=True)
            assert await wake_authorization_context(agent_id, f"round:{round_id}")
            resumed_id, work = await start()
            assert resumed_id == round_id
            if mixed:
                await work
                async with get_db_session() as db:
                    pending = await db.get(ConversationRound, round_id)
                    assert pending is not None and pending.status == "WAITING_APPROVAL", pending.last_error
                    assert len(calls) == len(planned)
                    staged = await native_definitions.read(code, author_id)
                    assert staged["title"] == stage_title and "Reviewed activity" in staged["xml"]
                    assert (staged["revision"], staged["lock_version"]) == (head_revision - 1, head_lock - 1)
                    first = await db.get(ActionAuthorization, approval_id)
                    assert first is not None and first.status == "completed" and first.encrypted_receipt
                    assert json.loads(decrypt_value(first.encrypted_receipt))["xml"] == staged["xml"]
                    [restore_approval] = list(await db.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"round:{round_id}", ActionAuthorization.status == "pending",
                    )))
                    assert restore_approval.id != first.id and restore_approval.capability_name == "process_restore"
                    assert json.loads(decrypt_value(restore_approval.encrypted_arguments)) == write_arguments
                    first_approval_id, approval_id = first.id, restore_approval.id
                    assert await answer_action(approval_id, user_id=user_id, approved=True)
                assert await wake_authorization_context(agent_id, f"round:{round_id}")
                resumed_id, work = await start()
                assert resumed_id == round_id
            if recovery != "live":
                reached = asyncio.create_task(boundary.wait())
                try:
                    await asyncio.wait({work, reached}, return_when=asyncio.FIRST_COMPLETED)
                    async with get_db_session() as db:
                        current = await db.get(ConversationRound, round_id)
                        assert boundary.is_set(), current.last_error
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
                assert len(calls) == len(planned)
                if recovery == "revoked":
                    async with get_db_session():
                        await native_sharing.grant_agent(code, author_id, agent_id, revoke=True)
                if recovery == "drift":
                    async with get_db_session():
                        # The owner independently saves the same content. The
                        # BPMN revision is unchanged but the old receipt is not
                        # the authoritative result at this lock version.
                        later = await native_definitions.restore(code, author_id, head_revision, head_revision)
                        assert later["revision"] == head_revision and later["lock_version"] == head_lock + 1
                if recovery == "historical_deleted":
                    async with get_db_session():
                        await native_definitions.delete_revision(code, author_id, head_revision - 1)
                if recovery == "lost_receipt":
                    async with get_db_session():
                        assert await claim_next_round("synthetic-native-process-editor") is None
                else:
                    resumed_id, work = await start()
                    assert resumed_id == round_id
            if recovery != "lost_receipt":
                await work
            async with get_db_session() as db:
                saved = await db.get(ConversationRound, round_id)
                assert saved is not None
                ledger = (await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                assert len(calls) == len(ledger) == (len(planned) if blocked else len(planned) + 1), saved.last_error
                current = await native_definitions.read(code, author_id)
                assert current["revision"] == head_revision
                assert current["lock_version"] == head_lock + (recovery in {"revoked", "drift"})
                assert_saved_xml(current["xml"])
                versions = (await db.scalars(select(ProcessDefinitionRevision.revision).where(
                    ProcessDefinitionRevision.process_id == definition_id,
                ).order_by(ProcessDefinitionRevision.revision))).all()
                expected_versions = [*reversed(expected_history), head_revision]
                if mixed and recovery != "historical_deleted":
                    expected_versions.insert(-1, head_revision - 1)
                assert list(versions) == expected_versions
                assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == definition_id)) is None
                settled = await db.get(ActionAuthorization, approval_id)
                assert settled is not None and settled.status == "completed" and settled.encrypted_receipt is not None
                returned = json.loads(decrypt_value(settled.encrypted_receipt))
                assert returned["revision"] == current["revision"] and returned["xml"] == current["xml"]
                assert returned["lock_version"] == head_lock
                if mixed:
                    grants = list(await db.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"round:{round_id}",
                    )))
                    assert {grant.id for grant in grants if grant.status == "completed"} == {first_approval_id, approval_id}
                    assert len(grants) == 2 and returned["title"] == current["title"] == stage_title
                if blocked:
                    assert saved.status == "ERROR_RESOLVED" and saved.last_error
                    if recovery == "historical_deleted":
                        assert "could not verify the saved editor revision" in saved.last_error
                else:
                    assert saved.status == "SUCCEEDED" and saved.execution_result["result"] == final_answer, saved.last_error
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
