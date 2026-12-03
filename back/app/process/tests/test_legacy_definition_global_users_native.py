"""Transfer local Global User Tasks without bypassing the human wait."""

from dataclasses import replace
from hashlib import sha256
import json
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select, text

from app.agent import AgentScopeDeniedError, AgentTeamModel, require_agent_contact
from app.connection import Connection
from app.conversation import ConversationTurn, ProcessHumanMessenger
from app.conversation.mcp import process_respond
from app.conversation.process_interactions import PROCESS_HUMAN_INTERACTION
from app.messenger import Interaction, create_internal_room
from app.process import definition_migration, human_directory, human_requests, process_service, registry
from app.process.bpmn import GALARIS, compile_bpmn
from app.process.dbadmin import register_dbadmin
from app.process.human_requests import deliver_human_requests
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_engine import NativeProcessEngine
from app.services import McpToolContext, RecoverableToolError
from app.services.models import Service
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.storage import NativeFileStorage, register_storage, reset_storage_registry
from core.team import TeamModel, TeamUserModel
from core.user import UserModel
from tests.authorization_fixtures import grant_privileges

from .test_bpmn_callable_imports import PACKAGE, definition, process
from .test_bpmn_global_user_tasks import XML_PREFIXES, performer, user_task_source
from .test_legacy_definition_calls_native import _store_xml
from .test_legacy_definition_global_tasks_native import _projection
from .test_legacy_definition_storage_native import KEY, _compile, _sources, _versions
from .test_native_bpmn import finish_run
from .test_wait_events import armed


INSTRUCTIONS = "Confirm the synthetic intake."


def confirmation(reviewer=7, backup=11, *, binding="override"):
    settings = json.dumps({"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn", "actors": [
        {"id": "reviewer", "name": "Reviewer", "kind": "human", "user_id": reviewer},
        {"id": "backup", "name": "Backup", "kind": "human", "user_id": backup},
    ]})
    default = performer("default", "'reviewer'") if binding != "configured" else ""
    override = performer("override", '"backup"') if binding == "override" else ""
    config = ('<extensionElements><g:config>{"actor":"backup"}</g:config></extensionElements>'
        if binding == "configured" else "")
    global_task = ('<globalUserTask id="Confirm" name="Review intake" implementation="##unspecified">'
        f'<documentation>{INSTRUCTIONS}</documentation>{default}</globalUserTask>')
    activity = f'<callActivity id="Main_call" calledElement="local:Confirm">{config}{override}</callActivity>'
    workflow = process("Main", activity).replace('<startEvent id="Main_start"/>',
        f'<extensionElements><g:workflow>{settings}</g:workflow></extensionElements><startEvent id="Main_start"/>')
    return definition(PACKAGE, global_task + workflow, prefixes=f'{XML_PREFIXES} xmlns:g="{GALARIS}" xmlns:local="{PACKAGE}"')


@pytest.mark.parametrize("binding", ["configured", "default", "override"])
def test_native_local_confirmation_preserves_the_owner_kind_actor_and_instructions(binding):
    xml = confirmation(binding=binding)
    historical = compile_bpmn(xml)
    node = historical.node("Main_call")
    assert node.human_activity and node.human_instructions == INSTRUCTIONS
    expected = _projection(historical)
    expected["actors"] = [actor.model_dump() for actor in historical.actors]
    if node.human_performer is not None:
        expected["nodes"][1]["human_performer"] = node.human_performer.model_dump()
    assert _compile(xml) == expected


def test_native_confirmation_refuses_to_guess_dynamic_bindings_or_typed_call_associations():
    ambiguous = confirmation().replace('\'reviewer\'', "concat('review','er')")
    assert compile_bpmn(ambiguous).node("Main_call").global_user_task is not None
    assert _compile(ambiguous) is None
    with_ports = user_task_source(local=True)
    assert compile_bpmn(with_ports).node("handover").call_data is not None
    assert _compile(with_ports) is None
    assert _compile(confirmation().replace('##unspecified', 'urn:synthetic:remote-task')) is None
    assert _compile(confirmation().replace('"backup"</expression>', "'unknown'</expression>")) is None
    assert _compile(confirmation(binding="configured").replace('{"actor":"backup"}', '{}')) is None


@pytest.mark.asyncio
async def test_real_atlas_transfer_preserves_a_human_confirmation_and_its_messaging_receipt(dbadmin_db, monkeypatch, tmp_path):
    from main import ProcessHumanDirectoryAdapter

    db = dbadmin_db
    records = await _sources(db, mixed=False)
    caller, rival = records
    reviewer = UserModel(email="migration-reviewer@example.test", hashed_password="unused", is_active=True)
    backup = UserModel(email="migration-backup@example.test", hashed_password="unused", is_active=True)
    db.add_all([reviewer, backup])
    chat_id = await db.scalar(select(Service.id).where(Service.code == "chat"))
    assert chat_id is not None
    db.add(Connection(agent_id=caller["agent"], service_id=chat_id, active=True))
    await db.flush()
    assigned_id, other_id = backup.id, reviewer.id
    source = confirmation(other_id, assigned_id)
    historic = confirmation(other_id, assigned_id, binding="default")
    await _store_xml(db, caller, source, historic)
    await _store_xml(db, rival, historic, source)
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()

    catalog = DbAdminRegistry()
    register_dbadmin(catalog)
    actions = DbAdminRegistry()
    actions.register_action(next(action for action in catalog.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    fallback = AsyncMock(side_effect=AssertionError("Local Global User Task fell back to the Python migration"))
    monkeypatch.setattr(definition_migration, "transfer_definitions", fallback)
    transfer = await orchestrator.synchronize_database(target_registry=actions)
    assert transfer.verdict is DbAdminVerdict.CONVERGED, transfer.issues
    assert transfer.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(item.key == KEY and item.status is DbAdminActionStatus.APPLIED for item in transfer.action_results)
    assert fallback.await_count == 0
    preserved = (await db.execute(text("""SELECT definition.id,definition.document_id,definition.bpmn_xml,
              revision.id,revision.revision,revision.bpmn_xml,revision.author_agent_id,revision.created_at,
              source.deleted_at,run.launch_snapshot
            FROM public.process_definitions definition
            JOIN public.process_definition_revisions revision ON revision.process_id=definition.id
            JOIN public.documents source ON source.id=:source
            JOIN public.process_runs run ON run.id=:old_run AND run.process_id=definition.id
            WHERE definition.id=:identity AND revision.id=:revision"""), {
        "source": caller["source"], "old_run": caller["run"], "identity": caller["target"], "revision": caller["revision"],
    })).one()
    assert preserved[:8] == (caller["target"], None, source, caller["revision"], 1, historic, caller["agent"], caller["date"])
    assert preserved[8] is not None and preserved[9] == {"original": ["preserved"]}
    versions = await _versions(db, records)
    await db.commit()
    replay = await orchestrator.synchronize_database(target_registry=actions)
    assert replay.verdict is DbAdminVerdict.CONVERGED and not replay.action_results
    assert await _versions(db, records) == versions
    await db.commit()

    # The fixture contains one reachable private recipient, not an external
    # provider contact or a stubbed messaging response.
    await grant_privileges(db, assigned_id, "CHAT_ACCESS", "CHAT_SEND")
    team = TeamModel(name="Synthetic intake review team")
    db.add(team)
    await db.flush()
    db.add_all([AgentTeamModel(agent_id=caller["agent"], team_id=team.id), TeamUserModel(user_id=assigned_id, team_id=team.id)])
    await db.flush()
    await require_agent_contact(caller["agent"], human_user_id=assigned_id)
    with pytest.raises(AgentScopeDeniedError):
        await require_agent_contact(caller["agent"], human_user_id=other_id)
    room = await create_internal_room(actor_user_id=assigned_id, agent_id=caller["agent"], label="Synthetic intake review")
    assert room is not None
    monkeypatch.setattr(human_directory, "_directory", ProcessHumanDirectoryAdapter())
    monkeypatch.setattr(human_directory, "_messenger", ProcessHumanMessenger())
    delivery_errors = []

    async def observe_delivery(request):
        try:
            return await human_directory.deliver_process_human_request(request)
        except Exception as exc:
            delivery_errors.append(exc)
            raise

    monkeypatch.setattr(human_requests, "deliver_process_human_request", observe_delivery)
    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=2_000_000))
    try:
        registry.register(NativeProcessEngine())
        launch = dict(agent_id=caller["agent"], workflow_id="synthetic_linear_live", input_data={},
                      idempotency_key="synthetic-user-task-confirmation")
        receipt = await process_service.start_process(**launch)
        run_id = receipt.run_id
        await process_service.process_start_jobs(engine_code="galaris")
        waiting = await armed(db, run_id, "Main_call")
        occurrence_id = waiting.id
        attempt = (await db.scalars(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence_id))).one()
        attempt_id = attempt.id
        assert attempt.status == "human_waiting" and attempt.task_id is None and attempt.child_run_id is None
        assert waiting.context["human_user_id"] == assigned_id
        assert await deliver_human_requests() == 1
        assert not delivery_errors, delivery_errors

        # Replace the engine and reload the persisted wait before answering.
        registry.register(NativeProcessEngine())
        db.expire_all()
        resumed = await armed(db, run_id, "Main_call")
        assert resumed.id == occurrence_id and (await process_service.start_process(**launch)).run_id == run_id
        assert await deliver_human_requests() == 0
        assert await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run_id,
            ProcessNodeRun.node_key == "Main_done")) is None
        interaction = (await db.scalars(select(Interaction).where(Interaction.kind == PROCESS_HUMAN_INTERACTION))).one()
        assert interaction.prompt_message_id and interaction.user_id == f"user:{assigned_id}"
        assert interaction.metadata_["attempt_id"] == str(attempt_id) and INSTRUCTIONS in interaction.body
        turn = ConversationTurn(room_id=UUID(interaction.room_id), round_id=uuid4(), agent_id=caller["agent"], language="en",
            objective="Confirm the synthetic intake", messages=({"text": "I confirm the synthetic intake"},),
            messaging_context={"connection_id": interaction.connection_id, "service_id": interaction.service_id,
                "participant_id": interaction.user_id, "requester_user_id": assigned_id})

        def context(reply_turn):
            return McpToolContext(agent_id=caller["agent"], runtime="internal", resources={"conversation_turn": reply_turn})

        reference = interaction.reference
        foreign = replace(turn, messaging_context={**turn.messaging_context, "requester_user_id": other_id})
        with pytest.raises(PermissionError):
            await process_respond(context(foreign), reference=reference, output={})
        with pytest.raises(RecoverableToolError):
            await process_respond(context(turn), reference=reference, output={"unexpected": True})
        assert (await db.get(ProcessNodeAttempt, attempt_id)).status == "human_waiting"
        assert (await process_respond(context(turn), reference=reference, output={}))["applied"]
        assert not (await process_respond(context(turn), reference=reference, output={}))["applied"]

        registry.register(NativeProcessEngine())
        db.expire_all()
        finished = await finish_run(db, run_id)
        assert finished.status == "success", finished.error_message
        assert finished.launch_snapshot["definition"]["xml"] == source
        assert finished.launch_snapshot["definition"]["revision"] == 2
        states = dict((await db.execute(select(ProcessNodeRun.node_key, ProcessNodeRun.status).where(
            ProcessNodeRun.run_id == run_id))).all())
        assert states == {"Main_start": "success", "Main_call": "success", "Main_done": "success"}
        attempt = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id))).one()
        assert attempt.id == attempt_id and attempt.task_id is None and attempt.child_run_id is None
        assert attempt.receipt == {"global_user_response": sha256(b"{}").hexdigest(), "global_user_id": assigned_id, "output": {}}
        assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id)) is None
        assert (await process_service.start_process(**launch)).run_id == run_id
    finally:
        reset_storage_registry()
