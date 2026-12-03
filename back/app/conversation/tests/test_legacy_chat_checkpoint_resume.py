"""Recover a text reply already seen by the historical Chat runtime."""

import asyncio
from base64 import b64decode, b64encode
from datetime import datetime, timezone
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import delete, select

from app.agent import message_prompt
from app.agent.contracts import AgentRunCheckpoint
from app.chat.tests.test_native_facade import _scope
from app.conversation.contracts import ConversationLeaseLostError
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.models import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
from app.conversation.service import build_turn, claim_next_round, complete_round, interrupt_round
from app.harness.conversation import HarnessConversationController
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.protocol_inference import proxy_chat_completion, proxy_responses
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from core.authorize import Assignment
from core.database import get_db_session
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges
from tests.conftest import chat_completions_sse, responses_sse


_CASES = ["lost_ack", "wrong_response", "partial_response", "privilege_revoked", "late_revocation"]


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "case"), [
    *(("responses", case) for case in _CASES),
    *(("chat", case) for case in (*_CASES, "missing_done", "foreign_wire", "foreign_header")),
])
async def test_legacy_chat_reopens_only_the_saved_text_reply(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, protocol, case,
):
    db = inference_db
    agent, human, _ = await _scope(db)
    agent_id, human_id = agent.id, human.id
    await grant_privileges(db, human_id, "CHAT_ACCESS", "CHAT_SEND")
    chat = protocol == "chat"
    catalog = "mistral" if chat else "openai-api"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(catalog_code=catalog, name="Synthetic original Chat provider")
        db.add(provider)
    provider.api_key = get_encryption_service().encrypt("synthetic-old-chat-key")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    llm = LLM(provider=provider, code=f"old-chat-{uuid4().hex}",
              llm_name="mistral-small-latest" if chat else "gpt-4.1", label="Synthetic old Chat",
              cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Synthetic old Chat profile", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    await db.commit()
    room = await create_internal_room(actor_user_id=human_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id
    signal = Signal("synthetic-original-chat-recovery")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    answer, provider_reply, item = "The synthetic ferry sailed at noon.", "resp_original_chat", "msg_original_chat"
    if chat:
        provider_reply, item = "synthetic-chat", None
    wire_model = "mistral-small-2503" if chat else llm.llm_name
    posts = []

    async def generation(incoming):
        posts.append(await incoming.json())
        assert incoming.headers["Authorization"] == "Bearer synthetic-old-chat-key" and len(posts) == 1
        if chat:
            return web.Response(text=chat_completions_sse(wire_model, text=answer), content_type="text/event-stream")
        return web.Response(text=responses_sse({
            "id": provider_reply, "object": "response", "model": llm.llm_name,
            "status": "completed", "created_at": 1,
            "output": [{"type": "message", "role": "assistant", "status": "completed", "id": item,
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 4, "total_tokens": 13},
        }, empty_terminal=True), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if chat else "/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=human_id, room_id=room_id, client_message_id=uuid4(),
                    text="When did the fictional ferry sail?", release_request_transaction=True,
                ) is not None
                original = await claim_next_round("synthetic-legacy-chat")
                assert original is not None and original.room_id == room_id and original.lease_token is not None
                round_id, lease = original.id, original.lease_token
                turn = await build_turn(round_id, lease_token=lease)
            [current] = turn.messages
            prompt = message_prompt(current)
            # The old SDK used this exact proxy method. The external test double
            # replaces only the provider. The checkpoint uses the detachable DTO
            # shape emitted by HarnessRunCheckpoint.interrupted at worker shutdown.
            instructions = "Answer with the synthetic ferry schedule only."
            options = dict(llm_override=llm, sdk_request=True, route_executor_model=False, task_id=None,
                           agent_id=agent_id, agent_run_id=round_id, conversation_round_id=round_id, purpose="conversation.text")
            function = {"name": "task_get", "description": "Read an authorized Task.",
                        "parameters": {"type": "object", "properties": {"task_id": {"type": "string"}}}}
            if chat:
                # The historical OpenAIChatModel uses the model's canonical code
                # at the internal SDK boundary, with instructions as a system message.
                stream = await proxy_chat_completion({"model": llm.code, "stream": True, "tool_choice": "auto",
                    "messages": [{"role": "system", "content": instructions}, {"role": "user", "content": prompt}],
                    "tools": [{"type": "function", "function": function}]}, **options)
            else:
                stream = await proxy_responses({"model": llm.llm_name, "store": False, "stream": True,
                    "instructions": instructions, "input": [{"role": "user", "content": prompt}], "tool_choice": "auto",
                    "tools": [{"type": "function", **function}]}, model_code=llm.code, operation="create", **options)
            assert isinstance(stream, StreamingResponse)
            assert (b"[DONE]" if chat else b"response.completed") in b"".join([part async for part in stream.body_iterator])
            stamp = datetime.now(timezone.utc).isoformat()
            sdk_run = str(uuid4())
            await RoundCheckpointWriter(round_id, lease).save(AgentRunCheckpoint(
                driver_code="internal", runtime_run_id=str(round_id), status="interrupted", data={
                    "version": 5, "resume_safe": True, "resume_reconcilable": False,
                    "waiting_for_children": False, "execution_strategy": "direct", "effects": [], "message_history": [
                        {"kind": "request", "state": "complete", "run_id": sdk_run, "instructions": instructions,
                         "parts": [{"part_kind": "user-prompt", "content": prompt, "timestamp": stamp}]},
                        {"kind": "response", "state": "incomplete" if case == "partial_response" else "complete",
                         "finish_reason": "stop", "model_name": wire_model,
                         "run_id": sdk_run, "provider_response_id": provider_reply if case != "wrong_response" else "resp_other",
                         "timestamp": stamp, "parts": [{"part_kind": "text", "id": item, "content": answer}]},
                    ],
                },
            ))
            async with get_db_session():
                await interrupt_round(round_id, lease_token=lease)
                resumed = await claim_next_round("synthetic-legacy-chat-recovery")
                assert resumed is not None and resumed.id == round_id and resumed.lease_token not in (None, lease)
                replacement_lease = resumed.lease_token
                turn = await build_turn(round_id, lease_token=replacement_lease)
            assert turn.resume_checkpoint is not None
            await db.refresh(llm)
            disrupted_wire = case in ("missing_done", "foreign_wire", "foreign_header")
            if disrupted_wire:
                # Corrupt only retained wire, leaving the successful call row
                # and both terminal result copies intact.
                events = (await db.scalars(select(LLMCallEvent).join(LLMCall).where(
                    LLMCall.conversation_round_id == round_id, LLMCallEvent.payload["kind"].astext == "wire",
                ))).all()
                original_wire, replacement = ((b"data: [DONE]", b"") if case == "missing_done"
                                              else (b"synthetic-chat", b"foreign-thread"))
                changed = 0
                for event in events:
                    frame = event.payload["wire"]
                    if case == "foreign_header" and frame.get("phase") == "headers":
                        headers = {key.lower(): value for key, value in frame["headers"].items()}
                        assert headers["x-galaris-llm-call-id"]
                        headers["x-galaris-llm-call-id"] = str(uuid4())
                        event.payload = {**event.payload, "wire": {**frame, "headers": headers}}
                        changed += 1
                    elif (case != "foreign_header" and frame.get("phase") == "chunk"
                            and original_wire in (body := b64decode(frame["data"]))):
                        event.payload = {**event.payload, "wire": {**frame,
                            "data": b64encode(body.replace(original_wire, replacement)).decode()}}
                        changed += 1
                assert changed > 0
                await db.commit()
            if case == "privilege_revoked":
                await db.execute(delete(Assignment).where(Assignment.user_id == human_id))
                await db.commit()
            controller = HarnessConversationController()
            if disrupted_wire or case in ("wrong_response", "partial_response", "privilege_revoked"):
                with pytest.raises((PermissionError, RuntimeError), match="saved Chat|legacy Chat"):
                    await controller.run(turn)
            else:
                outcome = await controller.run(turn)
                assert outcome.text == answer
                if case == "late_revocation":
                    await db.execute(delete(Assignment).where(Assignment.user_id == human_id))
                    await db.commit()
                    with pytest.raises(PermissionError, match="saved Chat|legacy Chat"):
                        async with get_db_session():
                            await complete_round(round_id, outcome, lease_token=replacement_lease)
                else:
                    async with get_db_session():
                        assert await complete_round(round_id, outcome, lease_token=replacement_lease) == "SUCCEEDED"
                    with pytest.raises(ConversationLeaseLostError):
                        async with get_db_session():
                            await complete_round(round_id, outcome, lease_token=replacement_lease)

            async with get_db_session() as observer:
                calls = (await observer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                row = await observer.get(ConversationRound, round_id)
                assert len(calls) == len(posts) == 1 and calls[0].status == "completed"
                attempts = (await observer.scalars(select(ConversationRoundAttempt).where(
                    ConversationRoundAttempt.round_id == round_id).order_by(ConversationRoundAttempt.attempt_number))).all()
                assert [attempt.lease_token for attempt in attempts] == [lease, replacement_lease]
                replies = (await observer.scalars(select(Message).join(ConversationRoundMessage).where(
                    ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output"))).all()
                assert row is not None
                if case == "lost_ack":
                    assert row.status == "SUCCEEDED" and len(replies) == 1 and replies[0].text == answer
                    assert row.execution_result["cost"] == calls[0].cost > 0
                    assert row.execution_result["metadata"]["llm_call_id"] == str(calls[0].id)
                    assert row.execution_result["metadata"]["source_round_attempt_id"] == str(attempts[0].id)
                else:
                    assert replies == [] and row.delivery_state == "PENDING" and not row.effect_started
    finally:
        await runner.cleanup()
