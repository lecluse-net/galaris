"""Alternative BPMN starts keep separate input dossiers and launch permissions."""

import json
from uuid import UUID

import pytest
from sqlalchemy import func, select

from app.agent import AgentManagementScope
from app.conversation.mcp import process_prepare, process_start_conversation
from app.conversation.process_admission import admit_process_launch
from app.conversation.process_inputs import pending_process_preparations
from app.process import process_service
from app.process.bpmn import Actor, Flow, Node, Workflow
from app.process.input_preparation import sync_input_run
from app.process.input_editing import update_inputs
from app.process.models import ProcessRun, ProcessStartJob, ProcessNodeRun
from app.process.native_definitions import create
from app.process.tests.test_native_bpmn import finish_run, native as native
from app.process.values import Variable
from app.services import RecoverableToolError

from .test_process_admission import context
from .test_process_inputs import assessment, human, human_turn, inference


@pytest.mark.asyncio
@pytest.mark.parametrize("prepared", [False, True])
async def test_conversation_participant_receives_human_step_without_manager_rights(db, native, monkeypatch, prepared):
    from dataclasses import replace
    from types import SimpleNamespace
    from unittest.mock import AsyncMock
    from app.conversation import ProcessHumanMessenger
    from app.conversation.mcp import process_respond
    from app.conversation.models import ConversationRoundMessage
    from app.messenger import Interaction, Message, MessengerUser, Room, create_internal_room
    from app.services.models import Service
    from app.process import human_directory
    from app.process.human_requests import deliver_human_requests
    from app.process.bpmn import CONVERSATION_ACTOR
    from app.process.native_actors import complete_human_work, human_work
    from app.connection import Connection
    from app.agent.dialogue_service import set_agent_membership
    from core.team import TeamModel
    from core.team.service import set_human_membership

    owner, _ = native
    manager = await human(db, "manager")
    participant = await human(db, "participant")
    owner.user_id = manager.id
    team = TeamModel(name="Synthetic conversation team")
    db.add(team)
    await db.flush()
    await set_agent_membership(team.id, owner.id, True)
    await set_human_membership(team.id, participant.id, True)
    actor = "reviewer" if prepared else CONVERSATION_ACTOR
    definition = await create(actor_agent_id=owner.id, title="Synthetic participant review", graph=Workflow(
        schema_version="galaris.bpmn/v2", actors=[Actor(id=actor, name="Reviewer", kind="human")] if prepared else [],
        nodes=[Node(id="start", kind="start"), Node(id="review", kind="human_task",
            config={"prompt": "Confirm the synthetic review.", "actor": actor}), Node(id="end", kind="end")],
        flows=[Flow(id="first", source="start", target="review"), Flow(id="last", source="review", target="end")]))
    with pytest.raises(ValueError, match="identified human participant|process roles: reviewer"):
        await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    with pytest.raises(ValueError, match="Only unassigned roles"):
        await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={},
            actor_assignments={CONVERSATION_ACTOR: manager.id})

    chat = await db.scalar(select(Service).where(Service.code == "chat"))
    connection = Connection(agent_id=owner.id, service_id=chat.id, active=True)
    db.add(connection)
    await db.flush()
    direct = await create_internal_room(actor_user_id=participant.id, agent_id=owner.id)
    turn, room = await human_turn(db, owner, "Start the synthetic participant review.", participant,
        room=await db.get(Room, direct.id))
    sender = await db.scalar(select(MessengerUser).where(MessengerUser.service_id == chat.id,
        MessengerUser.galaris_user_id == participant.id))
    message = await db.scalar(select(Message).join(ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id)
        .where(ConversationRoundMessage.round_id == turn.round_id))
    message.sender_messenger_user_id = sender.id
    await db.commit()
    inference(monkeypatch, [assessment(single=True)] if prepared else [], [[{"workflow_id": definition.code, "input": {}}]])
    if prepared:
        draft = await process_prepare(context(turn), workflow_id=definition.code)
        assert draft["status"] == "ready"
    started = await process_start_conversation(context(turn), workflow_id=definition.code)
    run_id = UUID(started["run_id"])
    if prepared:
        assert draft["run_id"] == str(run_id)
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(4):
        await process_service.refresh_run(run_id)
    assert (await db.get(ProcessRun, run_id)).requester_user_id is None
    assigned = AgentManagementScope(participant.id, frozenset())
    work = (await human_work(assigned, page=1, page_size=50))["items"]
    assert len(work) == 1 and work[0]["run_id"] == str(run_id)
    attempt = UUID(work[0]["attempt_id"])
    with pytest.raises(PermissionError, match="Only the assigned human"):
        await complete_human_work(attempt, AgentManagementScope(manager.id, frozenset()), {})
    monkeypatch.setattr(human_directory, "_directory", SimpleNamespace(list_humans=AsyncMock(return_value=())))
    monkeypatch.setattr(human_directory, "_messenger", ProcessHumanMessenger())
    await deliver_human_requests()
    choice = await db.scalar(select(Interaction).where(Interaction.room_id == str(room.id)))
    assert choice.user_id == sender.external_id and choice.metadata_["assigned_user_id"] == participant.id
    reply = replace(turn, messaging_context={"connection_id": connection.id, "service_id": connection.service_id,
        "requester_user_id": participant.id, "participant_id": sender.external_id})
    assert (await process_respond(context(reply), reference=choice.reference, output={}))["applied"]
    assert (await finish_run(db, run_id)).status == "success"


@pytest.mark.asyncio
async def test_voice_participant_is_resolved_before_a_transcript_exists(db, native):
    from dataclasses import replace
    from uuid import uuid4
    from app.connection import Connection
    from app.conversation import ConversationTurn
    from app.conversation.process_inputs import conversation_participant_user
    from app.messenger import create_internal_room
    from app.services.models import Service
    from app.voice import conversation_service

    owner, other = native
    participant = await human(db, "voice-participant")
    owner.user_id = participant.id
    chat = await db.scalar(select(Service).where(Service.code == "chat"))
    connection = Connection(agent_id=owner.id, service_id=chat.id, active=True)
    db.add(connection)
    await db.flush()
    room = await create_internal_room(actor_user_id=participant.id, agent_id=owner.id)
    session = await conversation_service.start_session(agent_id=owner.id, connection_id=connection.id,
        transport_kind="internal", room_id=str(room.id), conversation_room_id=room.id, language="en")
    round_ = await conversation_service.start_audio_turn(session_id=session.id, run_id=uuid4())
    turn = ConversationTurn(room_id=room.id, round_id=round_.id, agent_id=owner.id,
        language="en", objective="Review synthetic audio input", messages=(), origin="voice")
    assert await conversation_participant_user(turn) == participant.id
    assert await conversation_participant_user(replace(turn, agent_id=other.id)) is None
    assert await conversation_participant_user(replace(turn, origin="text")) is None


async def workflow(owner, fields=True, with_role=False):
    first, second = (["contact"], ["case_number"]) if fields else ([], [])
    return await create(actor_agent_id=owner.id, title="Synthetic case intake", graph=Workflow(
        schema_version="galaris.bpmn/v2", token_semantics="bpmn",
        actors=[Actor(id="clerk", name="Case clerk", kind="agent")] if with_role else [],
        variables=[Variable(name=name, type="string", nullable=False) for name in [*first, *second]],
        nodes=[
            Node(id="open_case", kind="start", title="Open a case", inputs=first),
            Node(id="reopen_case", kind="start", title="Reopen a case", inputs=second),
            Node(id="opened", kind="end", outputs=first),
            Node(id="reopened", kind="end", outputs=second, config={"actor": "clerk"} if with_role else {}),
        ],
        flows=[Flow(id="open", source="open_case", target="opened"),
            Flow(id="reopen", source="reopen_case", target="reopened")]))


@pytest.mark.asyncio
async def test_two_start_events_prepare_and_release_independently_across_turns(db, native, monkeypatch):
    owner, _ = native
    user = await human(db)
    owner.user_id = user.id
    definition = await workflow(owner, with_role=True)
    plan = {"workflow_id": definition.code, "start_event_id": "reopen_case", "input": {"case_number": "SYN-42"}}
    calls = inference(monkeypatch, [assessment({"contact": "Synthetic contact"}), assessment(),
        assessment({"case_number": "SYN-42"})], [[plan]])

    first, room = await human_turn(db, owner, "Open a case for Synthetic contact and reopen another case.", user)
    with pytest.raises(RecoverableToolError, match="Select a Start Event"):
        await process_start_conversation(context(first), workflow_id=definition.code)
    assert await db.scalar(select(func.count()).select_from(ProcessRun)) == 0
    assignments = {"clerk": owner.id}
    opened = await process_prepare(context(first), workflow_id=definition.code, start_event_id="open_case")
    reopened = await process_prepare(context(first), workflow_id=definition.code, start_event_id="reopen_case",
        actor_assignments=assignments)
    assert opened["status"] == "ready" and reopened["missing"] == ["case_number"]
    assert opened["run_id"] != reopened["run_id"]
    waiting_id = UUID(reopened["run_id"])
    waiting = await db.get(ProcessRun, waiting_id)
    assert waiting.launch_snapshot["start_event_id"] == "reopen_case"
    assert waiting.launch_snapshot["actor_assignments"] == assignments
    assert waiting.engine_metadata["input_preparation"]["names"] == ["case_number"]
    with pytest.raises(ValueError, match="different Start Event"):
        await sync_input_run(agent_id=owner.id, workflow_id=definition.code, start_event_id="open_case",
            invocation_key="synthetic", identity=waiting_id, values={}, missing=[], issues={}, question="")
    scope = AgentManagementScope(user.id, frozenset({owner.id}))
    with pytest.raises(ValueError, match="undeclared variable"):
        await update_inputs(waiting_id, scope, {"contact": "Wrong form"}, expected_revision=waiting.data_revision)
    updated = await update_inputs(waiting_id, scope, {"case_number": "SYN-42"}, expected_revision=waiting.data_revision)
    assert updated["status"] == "waiting"
    assert await db.scalar(select(func.count()).select_from(ProcessStartJob)) == 0

    next_turn, _ = await human_turn(db, owner, "Reopen case SYN-42.", user, room=room)
    pending = [json.loads(item["process_data"]) for item in await pending_process_preparations(next_turn)]
    assert {item["start_event_id"] for item in pending} == {"open_case", "reopen_case"}
    assert {item["workflow_id"] for item in pending} == {definition.code}
    with pytest.raises(RecoverableToolError, match="different actor assignments"):
        await process_start_conversation(context(next_turn), workflow_id=definition.code, start_event_id="reopen_case",
            actor_assignments={"clerk": owner.id + 1000})
    started = await process_start_conversation(context(next_turn), workflow_id=definition.code, start_event_id="reopen_case")
    assert started["started"] and started["run_id"] == reopened["run_id"]
    replayed = await process_start_conversation(context(next_turn), workflow_id=definition.code, start_event_id="reopen_case")
    assert not replayed["started"] and replayed["run_id"] == reopened["run_id"]
    assert await db.scalar(select(func.count()).select_from(ProcessStartJob)) == 1
    assert len(calls) == 4 and "Reopen a case" in calls[-1]["messages"]

    await process_service.process_start_jobs(engine_code="galaris")
    done = await finish_run(db, waiting_id)
    assert done.status == "success" and done.output == {"case_number": {"type": "string", "value": "SYN-42"}}
    nodes = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == waiting_id)))
    assert nodes == {"reopen_case", "reopened"}
    assert (await db.get(ProcessRun, UUID(opened["run_id"]))).status == "waiting"


@pytest.mark.asyncio
async def test_frozen_permission_distinguishes_starts_with_identical_inputs(db, native, monkeypatch):
    owner, _ = native
    user = await human(db)
    definition = await workflow(owner, fields=False)
    turn, _ = await human_turn(db, owner, "Reopen a case once.", user)
    calls = inference(monkeypatch, [], [[{"workflow_id": definition.code, "start_event_id": "reopen_case"}]])
    with pytest.raises(RecoverableToolError, match="outside the current request"):
        await process_start_conversation(context(turn), workflow_id=definition.code, start_event_id="open_case")
    assert await db.scalar(select(func.count()).select_from(ProcessRun)) == 0
    launched = await process_start_conversation(context(turn), workflow_id=definition.code, start_event_id="reopen_case")
    assert launched["created"] and len(calls) == 1
    assert (await db.get(ProcessRun, UUID(launched["run_id"]))).launch_snapshot["start_event_id"] == "reopen_case"
    with pytest.raises(RecoverableToolError, match="outside the current request"):
        await admit_process_launch(turn, definition.code, {}, start_event_id="open_case")
