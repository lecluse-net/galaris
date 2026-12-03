"""Resume the third Chat reply from the original text-only provider exchange."""

import asyncio
from base64 import b64decode, b64encode
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import delete, select

from app.agent import conversation_reply_text, message_prompt
from app.agent.contracts import AgentRunCheckpoint, TaskMessage
from app.chat.tests.test_native_facade import _scope
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.contracts import ConversationLeaseLostError, ConversationOutcome
from app.conversation.models import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
from app.conversation.service import build_turn, claim_next_round, complete_round, interrupt_round
from app.harness.conversation import HarnessConversationController
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.protocol_inference import proxy_chat_completion, proxy_responses
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import build_conversation_session, create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from core.authorize import Assignment
from core.database import get_db_session
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges
from tests.conftest import chat_completions_sse, responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("protocol", "case"), [
    *(("responses", case) for case in ("lost_ack", "journal_edited", "speaker_changed", "wire_reordered",
                                       "checkpoint_changed", "role_revoked", "late_revocation", "wire_no_terminal")),
    *(("chat", case) for case in ("lost_ack", "journal_edited", "wire_reordered", "wire_stripped_assistant",
                                  "role_revoked", "late_revocation", "late_edit", "wire_no_terminal")),
])
async def test_historical_third_chat_reply_reuses_only_its_original_exchange(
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
        provider = LLMProvider(catalog_code=catalog, name="Synthetic multi-turn provider")
        db.add(provider)
    provider.api_key = get_encryption_service().encrypt("synthetic-multi-turn-key")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    llm = LLM(provider=provider, code=f"historical-multi-turn-{uuid4().hex}",
              llm_name="mistral-small-latest" if chat else "gpt-4.1",
              label="Synthetic multi-turn Chat", cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Synthetic multi-turn profile", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    await db.commit()
    room = await create_internal_room(actor_user_id=human_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id
    signal = Signal("synthetic-multi-turn-recovery")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    posts = []
    prior = ("The ferry is blue.", "Blue noted.", "Its deck is teak.", "Teak noted.")
    ask = "What color was the ferry and what is its deck made of?"
    answer, provider_reply, item = "Blue with a teak deck.", "resp_synthetic_third_turn", "msg_synthetic_third_turn"
    wire_model = "mistral-small-2503" if chat else llm.llm_name
    if chat:
        provider_reply, item = "synthetic-chat", None

    async def generation(incoming):
        posts.append(await incoming.json())
        assert incoming.headers["Authorization"] == "Bearer synthetic-multi-turn-key" and len(posts) == 1
        if chat:
            return web.Response(text=chat_completions_sse(wire_model, text=answer), content_type="text/event-stream")
        return web.Response(text=responses_sse({
            "id": provider_reply, "object": "response", "model": llm.llm_name,
            "status": "completed", "created_at": 1,
            "output": [{"type": "message", "role": "assistant", "status": "completed", "id": item,
                        "content": [{"type": "output_text", "text": answer, "annotations": []}]}],
            "usage": {"input_tokens": 9, "output_tokens": 4, "total_tokens": 13},
        }, empty_terminal=True), content_type="text/event-stream")

    async def claim(text):
        async with get_db_session():
            assert await native_facade.publish_internal_message(
                user_id=human_id, room_id=room_id, client_message_id=uuid4(), text=text, release_request_transaction=True,
            ) is not None
            row = await claim_next_round("synthetic-multi-turn")
            assert row is not None and row.room_id == room_id and row.lease_token is not None
            return row.id, row.lease_token, await build_turn(row.id, lease_token=row.lease_token)

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if chat else "/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            # Keep durable earlier replies and their links through the normal
            # Conversation delivery entry, without making extra provider calls.
            older = []
            base_time = datetime.now(timezone.utc) - timedelta(minutes=5)
            for index in (0, 2):
                earlier, earlier_lease, _ = await claim(prior[index])
                async with get_db_session() as writer:
                    assert await complete_round(earlier, ConversationOutcome(prior[index + 1]),
                                                lease_token=earlier_lease) == "SUCCEEDED"
                    rows = (await writer.scalars(select(Message).join(ConversationRoundMessage).where(
                        ConversationRoundMessage.round_id == earlier).order_by(ConversationRoundMessage.role))).all()
                    assert [row.conversation_text for row in rows] == list(prior[index:index + 2])
                    # Session ordering is second-granular. Set distinct original
                    # times without sleeps; the last input sets the real cursor.
                    for position, row in enumerate(rows):
                        row.created_at = base_time + timedelta(seconds=index + position)
                        older.append(row.id)
                    await writer.commit()

            round_id, lease, turn = await claim(ask)
            current = TaskMessage.model_validate(turn.messages[0])
            sender_prompt = message_prompt(current)
            assert sender_prompt == turn.source_request and current.messenger_message_id is not None
            snapshot = await build_conversation_session(
                connection_id=int(turn.messaging_context["connection_id"]), agent_id=agent_id, platform="internal",
                room_id=str(room_id), current_message_id=str(current.messenger_message_id), preserve_complete_messages=True,
            )
            assert len(snapshot.messages) == 4 and not snapshot.truncated
            assert [row["text"] for row in snapshot.messages] == list(prior)
            history = []
            inputs = []
            for index, row in enumerate(snapshot.messages):
                msg = TaskMessage.model_validate(row)
                text = message_prompt(msg, self_agent_id=agent_id)
                if index % 2 == 0:
                    history.append({"kind": "request", "state": "complete", "run_id": None,
                                    "parts": [{"part_kind": "user-prompt", "content": text}]})
                    inputs.append({"role": "user", "content": text})
                else:
                    history.append({"kind": "response", "state": "complete", "run_id": None,
                                    "parts": [{"part_kind": "text", "id": None, "content": text}]})
                    # The pinned OpenAIChatModel sends plain TextPart verbatim,
                    # including its historical Galaris assistant envelope.
                    inputs.append({"role": "assistant", "content": text if chat else conversation_reply_text(text)})
            inputs.append({"role": "user", "content": sender_prompt})
            if case == "wire_reordered":
                inputs[0], inputs[2] = inputs[2], inputs[0]
            if case == "wire_stripped_assistant":
                assert inputs[1]["content"] != conversation_reply_text(inputs[1]["content"])
                inputs[1]["content"] = conversation_reply_text(inputs[1]["content"])
            instructions = "Refer to the authenticated room's earlier messages."
            options = dict(llm_override=llm, sdk_request=True, route_executor_model=False, task_id=None, agent_id=agent_id,
                           agent_run_id=round_id, conversation_round_id=round_id, purpose="conversation.text")
            if chat:
                stream = await proxy_chat_completion({"model": llm.code, "stream": True,
                    "messages": [{"role": "system", "content": instructions}, *inputs],
                    "tools": [{"type": "function", "function": {"name": "task_get",
                               "parameters": {"type": "object", "properties": {"task_id": {"type": "string"}}}}}],
                    "tool_choice": "auto"}, **options)
            else:
                stream = await proxy_responses({"model": llm.llm_name, "store": False, "stream": True,
                    "instructions": instructions, "input": inputs}, model_code=llm.code, operation="create", **options)
            assert isinstance(stream, StreamingResponse)
            assert (b"[DONE]" if chat else b"response.completed") in b"".join([part async for part in stream.body_iterator])

            saved_history = deepcopy(history)
            if case == "checkpoint_changed":
                saved_history[0]["parts"][0]["content"] += " Fake appended text."
            sdk_run = str(uuid4())
            checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_id), status="interrupted", data={
                "version": 5, "resume_safe": True, "resume_reconcilable": False, "waiting_for_children": False,
                "execution_strategy": "direct", "effects": [], "message_history": [*saved_history,
                    {"kind": "request", "state": "complete", "instructions": instructions, "run_id": sdk_run,
                     "parts": [{"part_kind": "user-prompt", "content": sender_prompt}]},
                    {"kind": "response", "state": "complete", "finish_reason": "stop", "model_name": wire_model,
                     "run_id": sdk_run, "provider_response_id": provider_reply,
                     "parts": [{"part_kind": "text", "id": item, "content": answer}]},
                ],
            })
            await RoundCheckpointWriter(round_id, lease).save(checkpoint)
            async with get_db_session():
                await interrupt_round(round_id, lease_token=lease)
                resumed = await claim_next_round("synthetic-multi-turn-recovery")
                assert resumed is not None and resumed.id == round_id and resumed.lease_token not in (None, lease)
                second_lease = resumed.lease_token
                turn = await build_turn(round_id, lease_token=second_lease)
            assert turn.resume_checkpoint is not None and turn.resume_checkpoint.data == checkpoint.data

            if case == "journal_edited":
                changed = await db.get(Message, older[0])
                assert changed is not None
                changed.text = "The earlier answer is no longer authorized in this form."
                await db.commit()
            if case == "speaker_changed":
                earlier_input, earlier_output = await db.get(Message, older[0]), await db.get(Message, older[1])
                assert earlier_input is not None and earlier_output is not None
                assert earlier_input.messenger_user_id is not None
                # The session's projected assistant role is unaffected. The
                # canonical Messenger author must still disagree with it.
                earlier_output.sender_messenger_user_id = earlier_input.messenger_user_id
                earlier_output.metadata_ = {**earlier_output.metadata_, "sender_id": f"user:{human_id}"}
                await db.commit()
            if case == "role_revoked":
                await db.execute(delete(Assignment).where(Assignment.user_id == human_id))
                await db.commit()
            if case == "wire_no_terminal":
                events = (await db.scalars(select(LLMCallEvent).join(LLMCall).where(
                    LLMCall.conversation_round_id == round_id, LLMCallEvent.payload["kind"].astext == "wire"))).all()
                corrupted = 0
                marker = b"data: [DONE]" if chat else b'"type": "response.completed"'
                for event in events:
                    frame = event.payload["wire"]
                    if frame.get("phase") == "chunk" and marker in (data := b64decode(frame["data"])):
                        kept = data.replace(marker, b"") if chat else b"\n"
                        event.payload = {**event.payload, "wire": {**frame, "data": b64encode(kept).decode()}}
                        corrupted += 1
                assert corrupted == 1
                await db.commit()

            controller = HarnessConversationController()
            if case in ("lost_ack", "late_revocation", "late_edit"):
                outcome = await controller.run(turn)
                assert outcome.text == answer
                if case in ("late_revocation", "late_edit"):
                    if case == "late_revocation":
                        await db.execute(delete(Assignment).where(Assignment.user_id == human_id))
                    else:
                        changed = await db.get(Message, older[0])
                        assert changed is not None
                        changed.text = "This earlier message changed after recovery began."
                    await db.commit()
                    with pytest.raises((PermissionError, RuntimeError), match="saved Chat|legacy Chat"):
                        async with get_db_session():
                            await complete_round(round_id, outcome, lease_token=second_lease)
                else:
                    async with get_db_session():
                        assert await complete_round(round_id, outcome, lease_token=second_lease) == "SUCCEEDED"
                    with pytest.raises(ConversationLeaseLostError):
                        async with get_db_session():
                            await complete_round(round_id, outcome, lease_token=second_lease)
            else:
                with pytest.raises((PermissionError, RuntimeError), match="saved Chat|legacy Chat"):
                    await controller.run(turn)
            async with get_db_session() as observer:
                calls = (await observer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id))).all()
                rounds = (await observer.scalars(select(ConversationRoundAttempt).where(
                    ConversationRoundAttempt.round_id == round_id).order_by(ConversationRoundAttempt.attempt_number))).all()
                outputs = (await observer.scalars(select(Message).join(ConversationRoundMessage).where(
                    ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output"))).all()
                row = await observer.get(ConversationRound, round_id)
                assert len(calls) == len(posts) == 1 and calls[0].status == "completed"
                assert [attempt.lease_token for attempt in rounds] == [lease, second_lease]
                assert row is not None
                if case == "lost_ack":
                    assert row.status == "SUCCEEDED" and len(outputs) == 1 and outputs[0].text == answer
                    assert row.execution_result["cost"] == calls[0].cost > 0
                    assert row.execution_result["metadata"]["source_round_attempt_id"] == str(rounds[0].id)
                else:
                    assert outputs == [] and row.delivery_state == "PENDING" and not row.effect_started
    finally:
        await runner.cleanup()
