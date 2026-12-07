"""Native AI activities ask through messaging and submit validated data receipts."""

import json
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, func

from app.agent import ExecutionResult
from app.agent.executor_service import _update_work_after_execution
from app.connection import Connection
from app.conversation import ProcessHumanMessenger, ConversationTurn
from app.conversation.models import ConversationRound, ConversationRoundMessage, ConversationProcessLink
from app.conversation.mcp import process_respond, process_start_conversation
from app.process.run_resources import read_run_data
from app.messenger import Room, RoomUser, Message, MessengerUser, Interaction
from app.process import human_directory, process_service
from app.process.bpmn import Workflow, Node, Flow, Actor
from app.process.human_requests import deliver_human_requests
from app.process.mcp import process_activity_complete, process_activity_question
from app.process.models import ProcessRun, ProcessNodeRun, ProcessNodeAttempt
from app.process.native_definitions import create
from app.process.values import Variable
from app.work import WorkCreate, WorkStatus, work_service
from app.work.workflow import transition, WorkEvent
from app.services import McpToolContext
from app.services.models import Service
from app.services import RecoverableToolError
from core.user import UserModel

from .test_native_bpmn import native as native, committed_native as committed_native


async def setup_activity(db, native, monkeypatch, *, delegated=False, human_manager=True):
    owner, other = native
    user = UserModel(email=f"synthetic-input-{uuid4().hex}@example.invalid", hashed_password="synthetic", is_active=True)
    db.add(user); await db.flush()
    if human_manager:
        owner.user_id = user.id
    age = Variable(name="age", type="int", nullable=False)
    graph = Workflow(schema_version="galaris.bpmn/v2", variables=[age, Variable(name="occupation", type="string", nullable=False)], nodes=[
        Node(id="start", kind="start"), Node(id="collect", kind="task", title="Collect synthetic age",
            config={"prompt": "Ask the human for their age."}),
        Node(id="describe", kind="task", title="Describe synthetic age",
            config={"prompt": "Read age from the Dataset and describe it."}),
        Node(id="end", kind="end")], flows=[Flow(id="a", source="start", target="collect"),
            Flow(id="b", source="collect", target="describe"), Flow(id="c", source="describe", target="end")])
    graph.outputs = ["age", "occupation"]
    for node in graph.nodes[1:3]:
        node.inputs = ["age", "occupation"]
        node.outputs = ["age", "occupation"]
    if delegated:
        other.user_id = user.id
        graph.actors = [Actor(id="performer", name="Synthetic performer", kind="agent", agent_id=other.id)]
        graph.nodes[1].config["actor"] = "performer"
    definition = await create(actor_agent_id=owner.id, title="Synthetic interactive process", graph=graph)
    chat = await db.scalar(select(Service).where(Service.code == "chat"))
    connection = Connection(agent_id=owner.id, service_id=chat.id, active=True)
    db.add(connection); await db.flush()
    room = Room(connection_id=connection.id, external_id="synthetic-activity-origin",
        label="Synthetic origin", kind="direct", conversation_type="text")
    sender = MessengerUser(service_id=chat.id, external_id=f"user:{user.id}",
        display_name="Synthetic requester", is_ai=False, galaris_user_id=user.id)
    bot = MessengerUser(service_id=chat.id, external_id=f"agent:{owner.id}",
        display_name="Synthetic agent", is_ai=True, agent_id=owner.id)
    db.add_all([room, sender, bot]); await db.flush()
    db.add_all([RoomUser(room_id=room.id, user_id=sender.id), RoomUser(room_id=room.id, user_id=bot.id)])
    round_ = ConversationRound(room_id=room.id, requester_user_id=user.id, status="SUCCEEDED")
    message = Message(connection_id=connection.id, service_id=chat.id, platform="internal",
        direction="inbound", text="Launch the synthetic process", remote_message_id=uuid4().hex,
        messenger_room_id=room.id, sender_messenger_user_id=sender.id, requester_user_id=user.id)
    db.add_all([round_, message]); await db.flush()
    db.add(ConversationRoundMessage(round_id=round_.id, message_id=message.id, role="input", sequence=1))
    await db.commit()
    turn = ConversationTurn(room_id=room.id, round_id=round_.id, agent_id=owner.id, language="en",
        objective=message.text, messages=({"text": message.text},), messaging_context={
            "connection_id": connection.id, "requester_user_id": user.id})
    launch_ctx = McpToolContext(agent_id=owner.id, runtime="internal", resources={"conversation_turn": turn})
    # Only this admission's provider is replaced. The remaining workflow keeps
    # its real profile, MCP, messaging and Work implementations.
    from app.conversation.tests.test_process_admission import provider
    with monkeypatch.context() as launch_patch:
        provider(launch_patch, [{"workflow_id": definition.code, "input": {}}])
        launched = await process_start_conversation(launch_ctx, workflow_id=definition.code)
    run_id = UUID(launched["run_id"])
    assert (await db.get(ProcessRun, run_id)).requester_user_id == (user.id if human_manager else None)
    replay = await process_start_conversation(launch_ctx, workflow_id=definition.code)
    assert replay["run_id"] == str(run_id) and replay["created"] is False
    assert await db.scalar(select(func.count()).select_from(ConversationProcessLink).where(
        ConversationProcessLink.round_id == round_.id)) == 1
    await db.commit()
    monkeypatch.setattr(human_directory, "_messenger", ProcessHumanMessenger())
    monkeypatch.setattr(human_directory, "_directory", SimpleNamespace(list_humans=AsyncMock(return_value=())))
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(4): await process_service.refresh_run(run_id)
    attempt = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id))
    work = await work_service.get_by_id(attempt.work_id)
    transition(work, WorkEvent.START_EXECUTION)
    await work_service.save(work)
    return owner, other, user, run_id, room, work, attempt


@pytest.mark.asyncio
@pytest.mark.parametrize("reply_timing,held,legacy,human_manager", [("after", False, False, True), ("before", False, False, True), ("after", True, False, True), ("after", False, True, True), ("after", False, False, False)])
async def test_ai_activity_asks_in_origin_room_resumes_and_passes_data_to_next_work(db, native, monkeypatch, reply_timing, held, legacy, human_manager):
    owner, _, user, run_id, room, work, attempt = await setup_activity(db, native, monkeypatch, human_manager=human_manager)
    if not human_manager:
        # Admission also serves ordinary participants on external messengers.
        # Internal Chat delivery itself requires Agent-management access.
        assert (await db.get(ProcessRun, run_id)).status == "running"
        assert work.status == WorkStatus.EXEC
        return
    ctx = McpToolContext(agent_id=owner.id, runtime="openai_messages", work_id=work.id)
    assert (await process_activity_question(ctx, "What is your age?", ["age"]))["waiting_for_human"]
    assert (await process_activity_question(ctx, "What is your age?", ["age"]))["waiting_for_human"]
    assert await work_service.get_children(work.id) == []
    if legacy:
        wait = await work_service.create(WorkCreate(label="Synthetic historical wait", agent_id=owner.id,
            parent_id=work.id, source_work_id=work.id, ai=False, paused=True, status=WorkStatus.DISPATCH,
            data={"pause_reasons": ["await"], "awaiting_reply": {"kind": "human_input", "deadline": None}}))
        occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
        occurrence.context = {**occurrence.context, "activity_question": {
            **occurrence.context["activity_question"], "wait_work_id": str(wait.id)}}
        work.data = {key: value for key, value in work.data.items() if key != "input_request"}
        work_service.release(work, work_service.PAUSE_INPUT)
        await work_service.save(work)
    with pytest.raises(ValueError, match="Wait for"):
        await process_activity_complete(ctx, {"age": 37})
    if reply_timing == "after":
        await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic driver", result="What is your age?"), base_cost=0)
        assert work.paused and work.status == WorkStatus.DISPATCH
    if held:
        work_service.suspend(work, work_service.PAUSE_USER)
        await work_service.save(work)
    await process_service.refresh_run(run_id)
    assert (await db.get(ProcessRun, run_id)).status == "running"
    if legacy:
        await db.refresh(wait)
        assert wait.deleted_at is not None and wait.status == WorkStatus.ERROR
        assert await work_service.get_children(work.id, refresh=True) == []
    assert await deliver_human_requests() == 1
    assert await deliver_human_requests() == 0
    choice = await db.scalar(select(Interaction).where(Interaction.kind == "process_human_activity"))
    assert choice.room_id == str(room.id) and choice.metadata_["question_id"]
    turn = ConversationTurn(room_id=room.id, round_id=uuid4(), agent_id=owner.id, language="en",
        objective="37", messages=({"text": "37"},), messaging_context={
            "connection_id": choice.connection_id, "service_id": choice.service_id,
            "participant_id": choice.user_id, "requester_user_id": user.id})
    reply_ctx = McpToolContext(agent_id=owner.id, runtime="internal", resources={"conversation_turn": turn})
    with pytest.raises(RecoverableToolError, match="expected type int"):
        await process_respond(reply_ctx, reference=choice.reference, output={"age": {"type": "string", "value": "37"}})
    for invalid in ({"age": "37"}, {"age": True}, {"age": 37, "unknown": 1}):
        with pytest.raises(RecoverableToolError):
            await process_respond(reply_ctx, reference=choice.reference, output=invalid)
    assert choice.status == "PENDING"
    output = {"age": {"type": "int", "value": 37}}
    await process_respond(reply_ctx, reference=choice.reference, output={"age": 37})
    assert not (await process_respond(reply_ctx, reference=choice.reference, output=output))["applied"]
    if reply_timing == "before":
        await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic driver", result="What is your age?"), base_cost=0)
    await db.refresh(work)
    if held:
        assert work.paused and work_service.is_held_by_user(work)
        work_service.release(work, work_service.PAUSE_USER)
        await work_service.save(work)
    assert not work.paused and work.status != WorkStatus.SUCCESS
    assert "37" in work.data["input_context"]
    transition(work, WorkEvent.START_EXECUTION)
    await work_service.save(work)
    assert (await process_activity_question(ctx, "What is your age?", ["age"]))["response"] == output
    # A resumed model may rephrase its question. Its received answer must survive
    # that retry instead of opening a second human wait.
    question = (await db.get(ProcessNodeRun, attempt.node_run_id)).context["activity_question"]
    repeated = await process_activity_question(ctx, "Please tell me your age in years.", ["age"])
    assert repeated["answered"] and repeated["response"] == output
    assert (await db.get(ProcessNodeRun, attempt.node_run_id)).context["activity_question"] == question
    assert not work.paused
    assert await deliver_human_requests() == 0
    assert await work_service.get_children(work.id) == []
    with pytest.raises(RecoverableToolError):
        await process_activity_complete(ctx, {"age": "bad"})
    assert await process_activity_complete(ctx, {"age": 37}) == {"accepted": True}
    assert await process_activity_complete(ctx, {"age": 37}) == {"accepted": True}
    with pytest.raises(ValueError, match="different result"):
        await process_activity_complete(ctx, {"age": 38})
    await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic driver", result="Collected the answer."), base_cost=0)
    for _ in range(6): await process_service.refresh_run(run_id)
    second = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "describe"))
    assert second.work_id != work.id
    assert "age" in second.prompt and "37" in second.prompt
    second_work = await work_service.get_by_id(second.work_id)
    transition(second_work, WorkEvent.START_EXECUTION)
    await work_service.save(second_work)
    # An activity can submit an empty patch and retain its natural completion summary.
    await process_activity_complete(McpToolContext(agent_id=owner.id, runtime="internal", work_id=second_work.id), {})
    await _update_work_after_execution(second_work, ExecutionResult(prompt="Synthetic driver", result="The synthetic person is 37."), base_cost=0)
    for _ in range(8): await process_service.refresh_run(run_id)
    run = await db.get(ProcessRun, run_id)
    assert run.status == "success", run.error_message
    assert run.output == {"age": {"type": "int", "value": 37}}
    assert run.output == {"age": {"type": "int", "value": 37}}
    assert (await read_run_data(run.id, owner.id))["data"] == output
    assert await db.scalar(select(func.count()).select_from(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == attempt.node_run_id)) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("human_manager", [True, False])
async def test_delegated_activity_asks_and_receives_input_in_the_launch_conversation(db, native, monkeypatch, human_manager):
    if not human_manager:
        with pytest.raises(PermissionError, match="cannot assign another agent"):
            await setup_activity(db, native, monkeypatch, delegated=True, human_manager=False)
        assert not await db.scalar(select(ProcessRun.id).where(ProcessRun.launcher_agent_id == native[0].id))
        assert not await db.scalar(select(ConversationProcessLink.id))
        return
    owner, performer, user, run_id, room, work, _ = await setup_activity(db, native, monkeypatch, delegated=True)
    assert work.agent_id == performer.id
    ctx = McpToolContext(agent_id=performer.id, runtime="openai_messages", work_id=work.id)
    await process_activity_question(ctx, "What is your age?", ["age"])
    await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic", result="Waiting"), base_cost=0)
    await deliver_human_requests()
    choice = await db.scalar(select(Interaction).where(Interaction.kind == "process_human_activity"))
    assert choice is not None and choice.agent_id == owner.id and choice.room_id == str(room.id)
    turn = ConversationTurn(room_id=room.id, round_id=uuid4(), agent_id=owner.id, language="en",
        objective="37", messages=({"text": "37"},), messaging_context={"connection_id": choice.connection_id,
            "service_id": choice.service_id, "participant_id": choice.user_id, "requester_user_id": user.id})
    reply = McpToolContext(agent_id=owner.id, runtime="internal", resources={"conversation_turn": turn})
    await process_respond(reply, reference=choice.reference, output={"age": 37})
    await db.refresh(work)
    assert work.agent_id == performer.id and not work.paused
    assert "37" in work.data["input_context"]
    assert (await db.get(ProcessRun, run_id)).status == "running"


@pytest.mark.asyncio
async def test_question_keys_keep_their_answer_when_later_questions_are_pending(db, native, monkeypatch):
    from app.process.activity_controls import answer_input

    owner, _, user, run_id, _, work, attempt = await setup_activity(db, native, monkeypatch)
    ctx = McpToolContext(agent_id=owner.id, runtime="openai_messages", work_id=work.id)
    await process_activity_question(ctx, "What is your age?", ["age"], question_key="age-request")
    occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
    first_id = UUID(occurrence.context["activity_question"]["id"])
    answer = {"age": {"type": "int", "value": 37}}
    run = await db.get(ProcessRun, run_id)
    await answer_input(run, occurrence, question_id=first_id, user_id=user.id, output=answer)
    await db.commit()
    occupation = ["occupation"]
    await process_activity_question(ctx, "What is your occupation?", occupation, question_key="occupation-request")
    next_id = occurrence.context["activity_question"]["id"]
    assert (await process_activity_question(ctx, "An old age request retry", ["age"], question_key="age-request"))["response"] == answer
    await answer_input(run, occurrence, question_id=first_id, user_id=user.id, output=answer)
    await db.commit()
    assert occurrence.context["activity_question"]["id"] == next_id
    assert occurrence.context["activity_question"]["status"] == "pending"
    assert work.data["input_request"]["key"] == next_id
    with pytest.raises(ValueError, match="variables"):
        await process_activity_question(ctx, "Changed request", occupation, question_key="age-request")


@pytest.mark.asyncio
async def test_old_question_snapshot_is_not_offered_after_a_followup_opens(db, native, monkeypatch):
    from app.process.activity_controls import answer_input
    from app.conversation.process_interactions import live_process_choices
    from app.messenger import list_pending_choices

    owner, _, user, run_id, _, work, attempt = await setup_activity(db, native, monkeypatch)
    ctx = McpToolContext(agent_id=owner.id, runtime="openai_messages", work_id=work.id)
    await process_activity_question(ctx, "What is your age?", ["age"])
    await deliver_human_requests()
    choice = await db.scalar(select(Interaction).where(Interaction.kind == "process_human_activity"))
    captured = await list_pending_choices(agent_id=owner.id, connection_id=choice.connection_id,
        service_id=choice.service_id, room_id=choice.room_id, user_id=choice.user_id)
    occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
    await answer_input(await db.get(ProcessRun, run_id), occurrence,
        question_id=UUID(occurrence.context["activity_question"]["id"]), user_id=user.id,
        output={"age": {"type": "int", "value": 37}})
    await db.commit()
    await process_activity_question(ctx, "What is your occupation?", ["occupation"])
    assert await live_process_choices(captured, requester_user_id=user.id) == []


@pytest.mark.asyncio
@pytest.mark.parametrize("transport_fails", [False, True])
async def test_withdrawal_of_an_old_question_cannot_close_a_new_question(db, native, monkeypatch, transport_fails):
    from app.process.activity_controls import answer_input
    from app.process.human_requests import withdraw_finished_requests

    owner, _, user, run_id, _, work, attempt = await setup_activity(db, native, monkeypatch)
    ctx = McpToolContext(agent_id=owner.id, runtime="openai_messages", work_id=work.id)
    await process_activity_question(ctx, "What is your age?", ["age"])
    await deliver_human_requests()
    occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
    old_id = UUID(occurrence.context["activity_question"]["id"])
    await answer_input(await db.get(ProcessRun, run_id), occurrence, question_id=old_id,
        user_id=user.id, output={"age": {"type": "int", "value": 37}})
    await db.commit()

    async def withdraw(**kwargs):
        assert kwargs["question_id"] == old_id
        await process_activity_question(ctx, "What is your occupation?", ["occupation"])
        if transport_fails:
            raise OSError("Synthetic failed withdrawal")

    messenger = ProcessHumanMessenger()
    monkeypatch.setattr(messenger, "withdraw", withdraw)
    monkeypatch.setattr(human_directory, "_messenger", messenger)
    await withdraw_finished_requests()
    await db.refresh(occurrence)
    current_id = occurrence.context["activity_question"]["id"]
    assert current_id != str(old_id)
    assert occurrence.context["human_request_closed"] is None

    monkeypatch.setattr(human_directory, "_messenger", ProcessHumanMessenger())
    await deliver_human_requests()
    choice = await db.scalar(select(Interaction).where(Interaction.metadata_["question_id"].as_string() == current_id))
    assert choice.status == "PENDING"
    await process_service.cancel_run(run_id)
    await withdraw_finished_requests()
    await db.refresh(choice)
    from app.messenger import list_pending_choices
    remaining = await list_pending_choices(agent_id=owner.id, connection_id=choice.connection_id,
        service_id=choice.service_id, room_id=choice.room_id, user_id=choice.user_id)
    assert choice.id not in {item.id for item in remaining}


@pytest.mark.asyncio
@pytest.mark.parametrize("ask_again", [False, True])
async def test_activity_can_request_new_information_without_losing_received_answers(db, native, monkeypatch, ask_again):
    from app.process.activity_controls import answer_input

    owner, _, user, run_id, _, work, attempt = await setup_activity(db, native, monkeypatch)
    ctx = McpToolContext(agent_id=owner.id, runtime="openai_messages", work_id=work.id)
    await process_activity_question(ctx, "What is your age?", ["age"])
    occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
    first_id = UUID(occurrence.context["activity_question"]["id"])
    await answer_input(await db.get(ProcessRun, run_id), occurrence, question_id=first_id,
        user_id=user.id, output={"age": {"type": "int", "value": 37}})
    await db.commit()
    variables = ["age"] if ask_again else ["occupation"]
    question = "Please confirm your age." if ask_again else "What is your occupation?"
    key = "confirm-age" if ask_again else None
    assert (await process_activity_question(ctx, question, variables, question_key=key))["waiting_for_human"]
    current = occurrence.context["activity_question"]
    assert current["id"] != str(first_id) and current["status"] == "pending"
    assert "What is your age?" in work.data["input_context"]
    assert '"value": 37' in work.data["input_context"]
    assert await work_service.get_children(work.id) == []
    answer = {"age": {"type": "int", "value": 38}} if ask_again else {"occupation": {"type": "string", "value": "Synthetic occupation"}}
    await answer_input(await db.get(ProcessRun, run_id), occurrence, question_id=UUID(current["id"]),
        user_id=user.id, output=answer)
    await db.commit()
    assert (await process_activity_question(ctx, "A reworded retry", variables, question_key=key))["response"] == answer


@pytest.mark.asyncio
@pytest.mark.parametrize("stop", ["process", "activity"])
async def test_activity_controls_reject_foreign_work_items_and_cancelled_questions(db, native, monkeypatch, stop):
    owner, other, user, run_id, _, work, attempt = await setup_activity(db, native, monkeypatch)
    with pytest.raises(PermissionError):
        await process_activity_complete(McpToolContext(agent_id=other.id, runtime="internal", work_id=work.id), {"age": 37})
    with pytest.raises(PermissionError):
        await process_activity_question(McpToolContext(agent_id=owner.id, runtime="internal"), "What is your age?")
    ctx = McpToolContext(agent_id=owner.id, runtime="internal", work_id=work.id)
    for names in (["unknown"], ["age", "age"]):
        with pytest.raises(ValueError, match="declared process variables"):
            await process_activity_question(ctx, "Synthetic invalid question", names)
    await process_activity_question(ctx, "What is your age?", ["age"])
    occurrence = await db.get(ProcessNodeRun, attempt.node_run_id)
    question_id = UUID(occurrence.context["activity_question"]["id"])
    if stop == "process":
        await process_service.cancel_run(run_id)
    else:
        await work_service.cancel(work.id, work.revision)
        for _ in range(4): await process_service.refresh_run(run_id)
        assert (await db.get(ProcessRun, run_id)).error_code == "human_input_cancelled"
    from app.process.facade import complete_human_activity
    with pytest.raises(ValueError, match="no longer"):
        await complete_human_activity(attempt.id, question_id=question_id, user_id=user.id,
            output={"age": {"type": "int", "value": 37}})


@pytest.mark.asyncio
async def test_activity_tools_are_available_and_callable_through_the_real_mcp_boundary(inference_db, committed_native, monkeypatch):
    from fastmcp import Client
    from app.services.mcp_loader import build_agent_galaris_fastmcp
    from app.services.mandatory_services import sync_integrated_service_connections

    db = inference_db
    owner, _, _, _, _, work, _ = await setup_activity(db, committed_native, monkeypatch)
    await sync_integrated_service_connections(owner.id)
    await db.commit()
    server = await build_agent_galaris_fastmcp(owner.id, runtime="internal", work_id=work.id)
    async with Client(server) as client:
        names = {tool.name for tool in await client.list_tools()}
        assert {"process_activity_complete", "process_activity_question"} <= names
        invalid = await client.call_tool("process_activity_complete", {"output": {"age": "invalid"}}, raise_on_error=False)
        assert invalid.is_error and "int" in str(invalid.content)
        result = await client.call_tool("process_activity_question", {"question": "What is your age?", "variables": ["age"]})
        assert not result.is_error
    assert await work_service.get_children(work.id, refresh=True) == []
    await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic MCP driver", result="Waiting for the reply."), base_cost=0)
    assert work.paused and work.status == WorkStatus.DISPATCH


@pytest.mark.asyncio
async def test_managed_deepseek_http_mcp_uses_its_driver_and_keeps_activity_work_scope(inference_db, committed_native, monkeypatch):
    from dataclasses import replace
    from datetime import datetime, timedelta, timezone
    from httpx import ASGITransport, AsyncClient
    from app.agent import AgentSnapshot, ResolvedExecutionTarget
    from app.agent.tests.test_driver_testkit import _request
    from app.harnesses.models import AgentHarness
    from app.mcp.service import rotate_system_token
    from app.services.facade import issue_runtime_run_grant
    from app.services.mandatory_services import sync_integrated_service_connections
    from app.work import scheduler
    from app.work.models import WorkAttempt
    from main import app

    db = inference_db
    owner, _, _, _, _, work, _ = await setup_activity(db, committed_native, monkeypatch)
    lease = uuid4()
    work.lease_token = lease
    work.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=2)
    db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="DISPATCH",
        status="CLAIMED", worker_id="synthetic-http-runtime", lease_token=lease))
    assignment = AgentHarness(agent_id=owner.id, provider_code="deepseek_harness",
        lifecycle_status="ready", runtime_base_url="http://synthetic-harness.invalid/v1",
        runtime_model="synthetic", provider_metadata={"authorization_enabled": True})
    db.add(assignment)
    await db.flush()
    assignment_id = assignment.id
    bearer = await rotate_system_token(owner.id)
    await sync_integrated_service_connections(owner.id)
    await db.commit()
    request = replace(_request(), work_id=work.id, driver_code="openai_messages",
        agent=AgentSnapshot(id=owner.id, code=owner.code, first_name="Synthetic", last_name="Runtime", driver_code="openai_messages"),
        target=ResolvedExecutionTarget(provider_code="deepseek_harness", target_ref=f"harness:{assignment_id}", revision="1"))
    credential = await issue_runtime_run_grant(request)
    headers = {"Authorization": f"Bearer {bearer}", "X-Galaris-Run-Context": credential,
        "Accept": "application/json, text/event-stream"}
    async with AsyncClient(transport=ASGITransport(app=app, raise_app_exceptions=False), base_url="http://localhost") as client:
        async def invoke(method, params=None):
            response = await client.post(f"/api/mcp/{owner.code}", headers=headers,
                json={"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}})
            assert response.status_code == 200, response.text
            payload = next(json.loads(line[5:].strip()) for line in response.text.splitlines()
                if line.startswith("data:")) if response.headers.get("Content-Type", "").startswith("text/event-stream") else response.json()
            assert "error" not in payload, payload
            return payload["result"]

        catalog = await invoke("tools/list")
        assert {"process_activity_complete", "process_activity_question"} <= {tool["name"] for tool in catalog["tools"]}
        asked = await invoke("tools/call", {"name": "process_activity_question",
            "arguments": {"question": "What is your age?", "variables": ["age"]}})
        assert not asked.get("isError"), asked
    await db.refresh(work)
    assert not work.paused and await scheduler._renew_lease(work.id, lease)
    await db.commit()
    assert await work_service.get_children(work.id, refresh=True) == []
    await _update_work_after_execution(work, ExecutionResult(prompt="Synthetic HTTP driver", result="Waiting for the reply."), base_cost=0)
    assert work.paused and work.status == WorkStatus.DISPATCH
    await scheduler._complete_claim(work.id, WorkStatus.DISPATCH, lease)
    await db.refresh(work)
    assert work.lease_token is None and work.paused and work.status == WorkStatus.DISPATCH


@pytest.mark.asyncio
@pytest.mark.parametrize("followup,transport_loss", [(False, False), (True, False), (False, True)])
async def test_managed_activity_continues_after_human_reply_with_a_new_runtime_run(inference_db, committed_native, monkeypatch, followup, transport_loss):
    import asyncio
    import hashlib
    import httpx
    from app.agent import agent_skill_revision
    from app.harnesses.driver import OpenAIMessagesDriver
    from app.harnesses.models import AgentHarness
    from app.harnesses.openai_client import OpenAIHarnessClient
    from app.llm.profile_models import LlmProfile
    from app.llm.provider_models import LLM, LLMProvider
    from app.mcp.service import rotate_system_token
    from app.work import scheduler
    from app.conversation.service import claim_next_process_notification, deliver_process_notification
    from app.services.mandatory_services import sync_integrated_service_connections
    from main import app

    db = inference_db
    owner, _, user, run_id, room, work, _ = await setup_activity(db, committed_native, monkeypatch)
    provider = LLMProvider(name="Synthetic managed model", base_url="https://model.example.invalid")
    db.add(provider); await db.flush()
    model = LLM(llm_provider_id=provider.id, code="synthetic-managed", llm_name="synthetic", label="Synthetic")
    db.add(model); await db.flush()
    profile = LlmProfile(code="synthetic-managed", label="Synthetic", text_standard_llm_id=model.id)
    db.add(profile); await db.flush()
    owner.profile_id = profile.id
    owner.agent_driver = "openai_messages"
    await sync_integrated_service_connections(owner.id)
    bearer = await rotate_system_token(owner.id)
    db.add(AgentHarness(agent_id=owner.id, provider_code="deepseek_harness",
        lifecycle_status="ready", runtime_base_url="http://synthetic-harness.invalid/v1", runtime_model="synthetic",
        capabilities=["execute", "streaming", "checkpoints"],
        provider_metadata={"authorization_enabled": True, "skill_revision": await agent_skill_revision(owner.id)}))
    transition(work, WorkEvent.INTERRUPT_EXECUTION)
    await work_service.save(work)
    started = []
    results = {}
    lost_reply = False

    async def respond(request):
        nonlocal lost_reply
        if request.url.path.endswith("/galaris/capabilities"):
            return httpx.Response(200, json={"authorization_protocol": "galaris.runtime-authorization/v1", "resumable_runs": True})
        if request.method == "POST":
            identifier = hashlib.sha256(request.headers["X-Galaris-Run-Context"].encode()).hexdigest()
            started.append(identifier)
            if len(started) <= 2:
                name = "process_activity_question" if len(started) == 1 else "process_activity_complete"
                arguments = {"question": "What is your age?", "variables": ["age"]} if len(started) == 1 else {"output": {"age": 37}}
                if len(started) == 2:
                    context = json.loads(request.content)["messages"][0]["content"]
                    assert "What is your age?" in context
                    assert '"response": {"age": {"type": "int", "value": 37}}' in context
                async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as mcp:
                    if len(started) == 2:
                        repeated = await mcp.post(f"/api/mcp/{owner.code}", headers={
                            "Authorization": f"Bearer {bearer}", "X-Galaris-Run-Context": request.headers["X-Galaris-Run-Context"],
                            "Accept": "application/json, text/event-stream"},
                            json={"jsonrpc": "2.0", "id": "retry", "method": "tools/call", "params": {
                                "name": "process_activity_question", "arguments": {"question": "Please tell me your age in years.", "variables": ["age"]}}})
                        repeated_payload = next(json.loads(line[5:].strip()) for line in repeated.text.splitlines() if line.startswith("data:"))
                        assert not repeated_payload["result"].get("isError"), repeated_payload
                        answer = repeated_payload["result"]["structuredContent"]
                        assert answer["answered"]
                        arguments = {"output": {"age": answer["response"]["age"]["value"]}}
                    response = await mcp.post(f"/api/mcp/{owner.code}", headers={
                        "Authorization": f"Bearer {bearer}", "X-Galaris-Run-Context": request.headers["X-Galaris-Run-Context"],
                        "Accept": "application/json, text/event-stream"},
                        json={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
                    assert response.status_code == 200, response.text
                    payload = next(json.loads(line[5:].strip()) for line in response.text.splitlines() if line.startswith("data:"))
                    assert "error" not in payload and not payload["result"].get("isError"), payload
                results[identifier] = "Waiting for the human." if len(started) == 1 else "Collected the answer."
            else:
                assert "37" in request.content.decode()
                if followup and len(started) == 3:
                    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as mcp:
                        response = await mcp.post(f"/api/mcp/{owner.code}", headers={
                            "Authorization": f"Bearer {bearer}", "X-Galaris-Run-Context": request.headers["X-Galaris-Run-Context"],
                            "Accept": "application/json, text/event-stream"},
                            json={"jsonrpc": "2.0", "id": "followup", "method": "tools/call", "params": {
                                "name": "process_activity_question", "arguments": {"question": "What is your occupation?",
                                    "variables": ["occupation"]}}})
                        payload = next(json.loads(line[5:].strip()) for line in response.text.splitlines() if line.startswith("data:"))
                        assert not payload["result"].get("isError"), payload
                    results[identifier] = "Waiting for the occupation."
                else:
                    if followup:
                        assert "Synthetic occupation" in request.content.decode()
                    async with httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as mcp:
                        response = await mcp.post(f"/api/mcp/{owner.code}", headers={
                            "Authorization": f"Bearer {bearer}", "X-Galaris-Run-Context": request.headers["X-Galaris-Run-Context"],
                            "Accept": "application/json, text/event-stream"},
                            json={"jsonrpc": "2.0", "id": "complete", "method": "tools/call", "params": {
                                "name": "process_activity_complete", "arguments": {"output": {}}}})
                        payload = next(json.loads(line[5:].strip()) for line in response.text.splitlines() if line.startswith("data:"))
                        assert not payload["result"].get("isError"), payload
                    results[identifier] = "The synthetic person is 37."
            return httpx.Response(200, json={"runtime_run_id": identifier})
        identifier = request.url.path.rsplit("/", 1)[-1]
        if transport_loss and not lost_reply:
            lost_reply = True
            raise httpx.ReadError("Synthetic lost runtime reply", request=request)
        return httpx.Response(200, json={"runtime_run_id": identifier, "status": "completed", "result": results[identifier]})

    client = OpenAIHarnessClient(base_url="http://synthetic-harness.invalid/v1", token="synthetic", transport=httpx.MockTransport(respond))
    monkeypatch.setattr(OpenAIMessagesDriver, "_client", AsyncMock(return_value=client))
    async def execute(current):
        await db.commit()
        assert await asyncio.wait_for(scheduler.run_once(), timeout=20)
        await db.refresh(current)
        return current.get_execution_result()

    first_result = await execute(work)
    if not transport_loss:
        assert first_result.success
    await db.refresh(work)
    assert work.status == WorkStatus.DISPATCH
    assert work.paused == (not transport_loss)
    assert await work_service.get_children(work.id) == []
    await process_service.refresh_run(run_id)
    await deliver_human_requests()
    if followup:
        from app.process import registry
        from app.process.native_engine import NativeProcessEngine
        from app.process.native_runs import control_run
        registry.register(NativeProcessEngine())
        await control_run(run_id, owner.id, "pause")
    choice = await db.scalar(select(Interaction).where(Interaction.kind == "process_human_activity"))
    turn = ConversationTurn(room_id=room.id, round_id=uuid4(), agent_id=owner.id, language="en",
        objective="37", messages=({"text": "37"},), messaging_context={"connection_id": choice.connection_id,
            "service_id": choice.service_id, "participant_id": choice.user_id, "requester_user_id": user.id})
    reply = McpToolContext(agent_id=owner.id, runtime="internal", resources={"conversation_turn": turn})
    await process_respond(reply, reference=choice.reference, output={"age": 37})
    if transport_loss:
        # Expediting the persisted timer replaces only the clock boundary. The
        # scheduler must reconcile the existing remote turn before a fresh turn.
        await db.refresh(work)
        work.next_attempt_at = None
        await work_service.save(work)
        assert (await execute(work)).success
        assert work.status == WorkStatus.DISPATCH and not work.paused
        assert len(started) == 1
    assert (await execute(work)).success
    for _ in range(6): await process_service.refresh_run(run_id)
    if followup:
        assert await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
            ProcessNodeRun.node_key == "describe")) is None
        await control_run(run_id, owner.id, "resume")
        for _ in range(6): await process_service.refresh_run(run_id)
    second = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
        ProcessNodeRun.node_key == "describe"))
    second_work = await work_service.get_by_id(second.work_id)
    assert (await execute(second_work)).success
    if followup:
        assert second_work.paused and second_work.status == WorkStatus.DISPATCH
        await deliver_human_requests()
        pending = await db.scalar(select(Interaction).where(Interaction.kind == "process_human_activity", Interaction.status == "PENDING"))
        assert pending.id != choice.id
        # A repeated reply to the first question cannot wake the second Work.
        assert not (await process_respond(reply, reference=choice.reference, output={"age": 37}))["applied"]
        await db.refresh(second_work)
        assert second_work.paused
        await process_respond(reply, reference=pending.reference, output={"occupation": "Synthetic occupation"})
        assert (await execute(second_work)).success
    for _ in range(8): await process_service.refresh_run(run_id)
    run = await db.get(ProcessRun, run_id)
    assert run.status == "success", run.error_message
    assert run.engine_metadata["native"]["summary"] == "The synthetic person is 37."
    assert run.output == {"age": {"type": "int", "value": 37}}
    assert (await read_run_data(run.id, owner.id))["data"] == {"age": {"type": "int", "value": 37}}
    assert len(set(started)) == len(started) == (4 if followup else 3)
    assert "_agent_run_checkpoint" not in work.data
    assert not await scheduler.run_once()
    notification_id = await claim_next_process_notification()
    assert notification_id is not None
    await deliver_process_notification(notification_id)
    assert await claim_next_process_notification() is None
    assert await db.scalar(select(func.count()).select_from(Message).where(
        Message.messenger_room_id == room.id, Message.direction == "outbound",
        Message.text.contains("The synthetic person is 37."))) == 1
