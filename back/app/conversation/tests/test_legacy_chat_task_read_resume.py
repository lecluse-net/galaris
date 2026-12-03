"""Resume an already answered historical Task read without running it again."""

import asyncio
import json
from base64 import b64decode, b64encode
from datetime import datetime, timezone
from uuid import uuid4

import pytest
from aiohttp import web
from fastapi.responses import StreamingResponse
from sqlalchemy import select

from app.agent import message_prompt
from app.agent.contracts import AgentRunCheckpoint
from app.agent.models import Agent
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import mcp
from app.conversation.checkpoint_journal import RoundCheckpointWriter
from app.conversation.contracts import ConversationLeaseLostError
from app.conversation.models import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
from app.conversation.service import build_turn, claim_next_round, complete_round, interrupt_round
from app.harness.checkpoint import _signature
from app.harness.conversation import HarnessConversationController
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.protocol_inference import proxy_chat_completion, proxy_responses
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Message
from app.messenger.service import handle_incoming
from app.services import ServiceModel, execute_native_mcp_tool, sync_integrated_service_connections
from app.services.contracts import ToolExecutionContext, tool_execution
from app.task.models import Task, TaskStatus
from core.database import get_db_session
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("case", ["lost_ack", "wrong_resource", "wrong_wire_return", "wrong_first_receipt", "partial_effect", "no_final_checkpoint",
    "task_revoked", "task_revoked_late", "service_revoked", "service_revoked_late",
    *(f"seq_{case}" for case in (
        "lost_ack", "task_revoked", "task_revoked_late", "service_revoked", "service_revoked_late", "broken_prefix",
        "wrong_middle_receipt", "wrong_item", "partial_effect", "truncated_middle",
    )),
    *(f"mistral_{case}" for case in (
        "lost_ack", "task_revoked", "task_revoked_late", "service_revoked", "service_revoked_late",
        "wrong_wire_return", "wrong_first_receipt", "partial_effect", "truncated_first", "foreign_header", "opaque_tool_delta",
    )),
])
async def test_historical_chat_read_reuses_only_the_original_completed_receipt(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, case,
):
    db = inference_db
    seq = case.startswith("seq_")
    mistral = case.startswith("mistral_")
    case = case.removeprefix("seq_").removeprefix("mistral_")
    agent, human, unrelated = await _scope(db)
    agent_id, human_id = agent.id, human.id
    await grant_privileges(db, human_id, "CHAT_ACCESS", "CHAT_SEND", "TASK_ACCESS", "TASK_EDIT")
    await sync_integrated_service_connections(agent_id)
    connection = await db.scalar(select(Connection.id).join(ServiceModel).where(
        Connection.agent_id == agent_id, ServiceModel.code == "task",
    ))
    assert connection is not None
    task = Task(label="Synthetic completed ferry inspection", objective="<p>Inspect a toy ferry.</p>",
                status=TaskStatus.SUCCESS, agent_id=agent_id, requester_user_id=human_id, created_by=human_id)
    other_task = Task(label="Synthetic pending caboose inspection", objective="<p>Inspect a toy caboose.</p>",
                      status=TaskStatus.CREATE, agent_id=agent_id, requester_user_id=human_id, created_by=human_id)
    other_agent = Agent(user_id=unrelated.id, title_id=agent.title_id, code=f"other-{uuid4().hex}",
                        first_name="Synthetic", last_name="Unrelated reader")
    db.add_all([task, other_agent])
    if seq:
        db.add(other_task)
    catalog = "mistral" if mistral else "openai-api"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == catalog))
    if provider is None:
        provider = LLMProvider(catalog_code=catalog, name="Synthetic Task-read provider")
        db.add(provider)
    provider.api_key = get_encryption_service().encrypt("synthetic-chat-read-key")
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    llm = LLM(provider=provider, code=f"historical-chat-read-{uuid4().hex}",
              llm_name="mistral-small-latest" if mistral else "gpt-4.1",
              label="Synthetic Chat Task reader", cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Synthetic Chat Task reader", text_low_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    task_id, other_agent_id = task.id, other_agent.id
    await db.commit()
    room = await create_internal_room(actor_user_id=human_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id
    signal = Signal("synthetic-chat-read-recovery")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    target_ids = [task_id, other_task.id] if seq else [task_id]
    operations = [uuid4() for _ in target_ids]
    uris = [f"galaris://task/{target}" for target in target_ids]
    uri, operation, sdk_run = uris[0], operations[0], str(uuid4())
    answer, first_id, last_id = "The synthetic ferry inspection had succeeded.", "resp_public_task_read", "resp_public_task_answer"
    if mistral:
        first_id, last_id = "mistral-synthetic-read", "mistral-synthetic-terminal"
    last_item = None if mistral else "msg_public_task_answer"
    wire_model = "mistral-small-2503" if mistral else llm.llm_name
    input_key = "messages" if mistral else "input"
    read_ids = [first_id, "resp_public_task_middle"] if seq else [first_id]
    function_calls = [
        {"type": "function_call", "id": None if mistral else f"fc_public_task_read_{index}",
         "call_id": "A1b2C3d4E" if mistral else f"call_public_task_read_{index}",
         "name": "task_get", "arguments": json.dumps({"task_id": target}, separators=(",", ":")), "status": "completed"}
        for index, target in enumerate(uris)
    ]
    posts = []

    def chat_call(call):
        return {"id": call["call_id"], "type": "function",
                "function": {"name": "task_get", "arguments": call["arguments"]}}

    async def generation(incoming):
        posts.append(await incoming.json())
        assert incoming.headers["Authorization"] == "Bearer synthetic-chat-read-key" and len(posts) <= len(uris) + 1
        index = len(posts) - 1
        read = index < len(uris)
        if mistral:
            if read:
                delta = {"role": "assistant", "tool_calls": [{"index": 0, **chat_call(function_calls[index])}]}
            else:
                delta = {"role": "assistant", "content": answer}
            frames = [
                {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if read else "stop"}]},
                {"choices": [], "usage": {"prompt_tokens": 9 + index, "completion_tokens": 4 + 2 * index,
                                         "total_tokens": 13 + 3 * index}},
            ]
            wire = "".join("data: " + json.dumps({
                "id": read_ids[index] if read else last_id, "object": "chat.completion.chunk", "model": wire_model,
                "created": 1, **frame,
            }) + "\n\n" for frame in frames) + "data: [DONE]\n\n"
            return web.Response(text=wire, content_type="text/event-stream")
        output = [function_calls[index]] if read else [{"type": "message", "role": "assistant", "status": "completed", "id": last_item,
            "content": [{"type": "output_text", "text": answer, "annotations": []}]}]
        return web.Response(text=responses_sse({
            "id": read_ids[index] if read else last_id, "object": "response", "model": llm.llm_name,
            "status": "completed", "created_at": 1, "output": output,
            "usage": {"input_tokens": 9 + index, "output_tokens": 4 + 2 * index, "total_tokens": 13 + 3 * index},
        }, empty_terminal=True), content_type="text/event-stream")

    async def revoke():
        if case.startswith("task_"):
            row = await db.get(Task, target_ids[-1])
            assert row is not None
            row.agent_id = other_agent_id
        else:
            await set_connection_function_state(connection, "task_get", "ask")
        await db.commit()

    app = web.Application()
    app.router.add_post("/v1/chat/completions" if mistral else "/v1/responses", generation)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            async with get_db_session():
                assert await native_facade.publish_internal_message(
                    user_id=human_id, room_id=room_id, client_message_id=uuid4(),
                    text=f"Check the earlier inspection at {uri}.", release_request_transaction=True,
                ) is not None
                original = await claim_next_round("synthetic-old-chat-read")
                assert original is not None and original.room_id == room_id and original.lease_token is not None
                round_id, lease = original.id, original.lease_token
                turn = await build_turn(round_id, lease_token=lease)
            [current] = turn.messages
            prompt = message_prompt(current)
            body = {"model": llm.llm_name, "store": False, "stream": True, "tool_choice": "auto",
                    "input": [{"role": "user", "content": prompt}], "tools": [{"type": "function", "name": "task_get",
                        "description": "Read an authorized Task.", "parameters": {"type": "object", "properties": {"task_id": {"type": "string"}}}}]}
            if seq:
                body.update(parallel_tool_calls=False, reasoning={"summary": "auto"}, tools=[{
                    "type": "function", "name": "task_get", "description": None, "strict": True,
                    "parameters": {"type": "object", "additionalProperties": False, "required": ["task_id"],
                                   "properties": {"task_id": {"type": "string"}}},
                }])
            if mistral:
                tool = {"name": "task_get", "description": "", "strict": True,
                        "parameters": {"type": "object", "additionalProperties": False, "required": ["task_id"],
                                       "properties": {"task_id": {"type": "string"}}}}
                body = {"model": llm.code, "stream": True, "tool_choice": "auto", "parallel_tool_calls": False,
                        "stream_options": {"include_usage": True}, "messages": body["input"],
                        "tools": [{"type": "function", "function": tool}]}

            async def submit(payload):
                options = {"llm_override": llm, "sdk_request": True, "route_executor_model": False, "task_id": None,
                           "agent_id": agent_id, "agent_run_id": round_id, "conversation_round_id": round_id,
                           "purpose": "conversation.text"}
                stream = (await proxy_chat_completion(payload, **options) if mistral
                          else await proxy_responses(payload, model_code=llm.code, operation="create", **options))
                assert isinstance(stream, StreamingResponse)
                assert (b"[DONE]" if mistral else b"response.completed") in b"".join([part async for part in stream.body_iterator])

            inputs = list(body[input_key])
            history = [{"kind": "request", "run_id": sdk_run, "parts": [{"part_kind": "user-prompt", "content": prompt}]}]
            effects = []
            for index, (target, call, read_id) in enumerate(zip(uris, function_calls, read_ids, strict=True)):
                await submit({**body, input_key: inputs})
                read_operation = operations[index]
                args = {"task_id": target}
                stamp = datetime.now(timezone.utc).isoformat()
                with tool_execution(ToolExecutionContext(read_operation, "task_get")):
                    result = await execute_native_mcp_tool(agent_id, runtime="internal", task_id=None, tool_name="task_get",
                        arguments=args, resources={"conversation_turn": turn}, enabled_read_only=True, conversation_only=True)
                assert result["resource_uri"] == target and result["id"] == str(target_ids[index])
                assert result["status"] == (TaskStatus.CREATE if index else TaskStatus.SUCCESS).value
                assert result["label"] == ("Synthetic pending caboose inspection" if index else "Synthetic completed ferry inspection")
                finished_at = datetime.now(timezone.utc).isoformat()
                returned = dict(result)
                if case == "wrong_resource":
                    returned["resource_uri"] = f"galaris://task/{uuid4()}"
                receipt = json.dumps(returned if case != "wrong_wire_return" else {**returned, "status": "CREATE"})
                # The pinned sequential SDK has an item ID even with store=false.
                # Keep the older compatible single-exchange input without it.
                wire_call = {key: value for key, value in call.items() if key != "status" and (seq or key != "id")}
                if mistral:
                    inputs = [*inputs, {"role": "assistant", "content": None, "tool_calls": [chat_call(call)]},
                              {"role": "tool", "tool_call_id": call["call_id"], "content": receipt}]
                else:
                    inputs = [*inputs, wire_call, {"type": "function_call_output", "call_id": call["call_id"], "output": receipt}]
                effects.append({
                    "id": str(read_operation), "operation_id": str(read_operation), "recovery_scope": None,
                    "started_at": stamp, "finished_at": finished_at, "tool_name": "task_get",
                    "tool_call_id": call["call_id"], "response_ref": json.dumps([sdk_run, stamp, read_id]), "arguments": args,
                    "signature": _signature("task_get", args), "status": (
                        "started" if case == "partial_effect" and index == len(uris) - 1 else "completed"
                    ), "outcome": "returned", "policy_version": 5, "effect_policy": "read", "concurrency_policy": "safe",
                    "result": returned,
                })
                history.extend([
                    {"kind": "response", "state": "complete", "finish_reason": "tool_call" if mistral else "stop",
                     "model_name": wire_model,
                     "run_id": sdk_run, "provider_response_id": read_id, "timestamp": stamp, "parts": [{
                         "part_kind": "tool-call", "tool_name": "task_get", "id": call["id"], "tool_call_id": call["call_id"],
                         "args": call["arguments"],
                    }]},
                    {"kind": "request", "run_id": sdk_run, "parts": [{"part_kind": "tool-return", "tool_name": "task_get",
                        "tool_call_id": call["call_id"], "outcome": "success", "content": returned}]},
                ])
            if case == "broken_prefix":
                inputs[0] = {"role": "user", "content": "Modified initial prompt only in the terminal POST."}
            if case == "wrong_item":
                inputs[-2] = {**inputs[-2], "id": function_calls[0]["id"]}
            await submit({**body, input_key: inputs})
            history.append({"kind": "response", "state": "complete", "finish_reason": "stop", "model_name": wire_model,
                "run_id": sdk_run, "provider_response_id": last_id, "parts": [{"part_kind": "text", "id": last_item, "content": answer}]})
            checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id=str(round_id), status="interrupted", data={
                "version": 5, "resume_safe": True, "resume_reconcilable": False, "waiting_for_children": False,
                "execution_strategy": "direct", "effects": effects, "message_history": history,
            })
            if case == "no_final_checkpoint":
                # The durable provider exchange alone cannot assert that the
                # exact SDK terminal checkpoint completed. Do not redispatch.
                checkpoint.data["message_history"].pop()
            await RoundCheckpointWriter(round_id, lease).save(checkpoint)
            async with get_db_session():
                await interrupt_round(round_id, lease_token=lease)
                resumed = await claim_next_round("synthetic-recovered-chat-read")
                assert resumed is not None and resumed.id == round_id and resumed.lease_token not in (None, lease)
                second_lease = resumed.lease_token
                turn = await build_turn(round_id, lease_token=second_lease)
            assert turn.resume_checkpoint is not None and turn.resume_checkpoint.data == checkpoint.data
            if case in ("task_revoked", "service_revoked"):
                await revoke()
            if case == "lost_ack":
                # The still-visible Task has moved on. Recovery publishes the
                # original answer and must not read its new projection.
                moved = await db.get(Task, task_id)
                assert moved is not None
                moved.label = "Synthetic inspection reopened later"
                moved.status = TaskStatus.CREATE
                await db.commit()
            if case in {"wrong_first_receipt", "wrong_middle_receipt", "truncated_middle",
                        "truncated_first", "foreign_header", "opaque_tool_delta"}:
                index = int(case in {"wrong_middle_receipt", "truncated_middle"})
                physical = await db.scalar(select(LLMCall).where(LLMCall.conversation_round_id == round_id)
                                           .order_by(LLMCall.started_at).offset(index).limit(1))
                assert physical is not None
                [observed] = physical.tool_calls
                assert observed["status"] == "completed"
                if case in {"truncated_middle", "truncated_first"}:
                    event = await db.scalar(select(LLMCallEvent).where(
                        LLMCallEvent.call_id == physical.id, LLMCallEvent.payload["kind"].astext == "wire",
                    ).order_by(LLMCallEvent.inference_sequence.desc()).limit(1))
                    assert event is not None and (b"[DONE]" if mistral else b"response.completed") in b64decode(event.payload["wire"]["data"])
                    await db.delete(event)
                elif case == "foreign_header":
                    event = await db.scalar(select(LLMCallEvent).where(
                        LLMCallEvent.call_id == physical.id, LLMCallEvent.payload["kind"].astext == "wire",
                        LLMCallEvent.payload["wire"]["phase"].astext == "headers",
                    ))
                    assert event is not None and event.payload["wire"]["headers"]["x-galaris-llm-call-id"] == str(physical.id)
                    wire = event.payload["wire"]
                    event.payload = {**event.payload, "wire": {**wire, "headers": {
                        **wire["headers"], "x-galaris-llm-call-id": str(uuid4()),
                    }}}
                elif case == "opaque_tool_delta":
                    events = (await db.scalars(select(LLMCallEvent).where(
                        LLMCallEvent.call_id == physical.id, LLMCallEvent.payload["kind"].astext == "wire",
                        LLMCallEvent.payload["wire"]["phase"].astext == "chunk",
                    ))).all()
                    changed = 0
                    for event in events:
                        wire = event.payload["wire"]
                        parts = b64decode(wire["data"]).split(b"\n\n")
                        for index, part in enumerate(parts):
                            if not part.startswith(b"data:") or part[5:].strip() == b"[DONE]":
                                continue
                            frame = json.loads(part[5:])
                            for choice in frame["choices"]:
                                if choice["finish_reason"] == "tool_calls":
                                    choice["delta"]["tool_calls"] = [{"index": 0, "function": "opaque"}]
                                    parts[index] = b"data: " + json.dumps(frame).encode()
                                    event.payload = {**event.payload, "wire": {**wire, "data": b64encode(
                                        b"\n\n".join(parts),
                                    ).decode()}}
                                    changed += 1
                    assert changed == 1
                else:
                    physical.tool_calls = [{**observed, "result": json.dumps({**effects[index]["result"], "status": "ERROR"})}]
                await db.commit()

            async def never_read_again(*_args, **_kwargs):
                raise AssertionError("Recovery must not run the Task read again.")

            monkeypatch.setattr(mcp, "_task_dict", never_read_again)
            controller = HarnessConversationController()
            if case == "lost_ack" or case.endswith("_late"):
                outcome = await controller.run(turn)
                assert outcome.text == answer
                if case.endswith("_late"):
                    await revoke()
                    with pytest.raises(PermissionError, match="saved Chat|legacy Chat"):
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
                calls = (await observer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id).order_by(LLMCall.started_at))).all()
                attempts = (await observer.scalars(select(ConversationRoundAttempt).where(
                    ConversationRoundAttempt.round_id == round_id).order_by(ConversationRoundAttempt.attempt_number))).all()
                outputs = (await observer.scalars(select(Message).join(ConversationRoundMessage).where(
                    ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output"))).all()
                row = await observer.get(ConversationRound, round_id)
                assert len(calls) == len(posts) == len(uris) + 1 and all(call.status == "completed" for call in calls)
                assert [attempt.lease_token for attempt in attempts] == [lease, second_lease]
                assert row is not None
                if case == "lost_ack":
                    assert row.status == "SUCCEEDED" and len(outputs) == 1 and outputs[0].text == answer
                    assert row.execution_result["cost"] == pytest.approx(sum(call.cost for call in calls))
                    assert len({call.cost for call in calls}) == len(calls)
                    assert row.execution_result["usage"]["requests"] == len(calls)
                    assert row.execution_result["usage"]["input_tokens"] == sum(call.input_tokens for call in calls)
                    assert row.execution_result["usage"]["tool_calls"] == len(uris)
                    assert row.execution_result["tools_used"] == ["task_get"] * len(uris)
                    tools = [message for message in row.execution_result["messages"] if message["type"] == "tool"]
                    assert [tool["tool_result"] for tool in tools] == [
                        {"resource_uri": target, "status": (TaskStatus.CREATE if index else TaskStatus.SUCCESS).value}
                        for index, target in enumerate(uris)
                    ]
                    if seq:
                        assert row.execution_result["metadata"]["source_task_read_call_ids"] == [str(call.id) for call in calls[:-1]]
                        assert row.execution_result["metadata"]["source_task_read_operation_ids"] == [str(item) for item in operations]
                    else:
                        assert row.execution_result["metadata"]["source_task_read_call_id"] == str(calls[0].id)
                        assert row.execution_result["metadata"]["source_task_read_operation_id"] == str(operation)
                else:
                    assert outputs == [] and row.delivery_state == "PENDING" and not row.effect_started
    finally:
        await runner.cleanup()
