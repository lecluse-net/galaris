"""BPMN Global User Tasks use the durable human work API of the caller."""

import json
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select

from app.agent import AgentManagementScope
from app.memory import MemoryConflictError
from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessRun
from app.process.native_actors import complete_human_work, human_work
from app.process.native_definitions import create
from core.user import UserModel

from .test_bpmn_call_data import TEXT, interface, source_xml
from .test_bpmn_callable_imports import CHILD_PATH, LIBRARY, MAIN_PATH, PACKAGE, definition, importing
from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import armed


XML_PREFIXES = f'xmlns:m="{BPMN}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"'
INSTRUCTIONS = "Confirm the synthetic ticket and return the decision."


def performer(prefix, expression):
    return f"""<humanPerformer id="{prefix}_role" name="Reviewer">
      <resourceAssignmentExpression id="{prefix}_assignment">
        <expression id="{prefix}_expression" xsi:type="m:tFormalExpression">{expression}</expression>
      </resourceAssignmentExpression>
    </humanPerformer>"""


def task_declaration():
    role = performer("standard", "'reviewer'")
    return (f'<globalUserTask id="Review" name="Review ticket" implementation="##unspecified">'
        f'<documentation>{INSTRUCTIONS}</documentation>{interface("global", ["ticket"], ["receipt"])}'
        f'{role}</globalUserTask>')


def task_library():
    return definition(LIBRARY, TEXT + task_declaration(),
        prefixes=XML_PREFIXES + ' xmlns:xs="http://www.w3.org/2001/XMLSchema"')


def user_task_source(reviewer=7, backup=11, *, local=False, override=True):
    actors = [{"id": "reviewer", "name": "Standard reviewer", "kind": "human", "user_id": reviewer},
        {"id": "backup", "name": "Backup reviewer", "kind": "human", "user_id": backup}]
    settings = json.dumps({"schema_version": "galaris.bpmn/v2", "token_semantics": "bpmn", "actors": actors})
    xml = (source_xml().replace('xmlns:xs=', f'{XML_PREFIXES} xmlns:galaris="{GALARIS}" xmlns:xs=')
        .replace('calledElement="lib:Child"', 'calledElement="lib:Review"')
        .replace('<process id="Main" isExecutable="true">', '<process id="Main" isExecutable="true">'
            f'<extensionElements><galaris:workflow>{settings}</galaris:workflow></extensionElements>'))
    if override:
        xml = xml.replace("</callActivity>", performer("override", "m:getDataInput('call_ticket')") + "</callActivity>")
    if local:
        return (xml.replace(importing(LIBRARY, "../library/entry.bpmn"), "")
            .replace(f'xmlns:lib="{LIBRARY}"', f'xmlns:lib="{PACKAGE}"')
            .replace("</definitions>", task_declaration() + "</definitions>"))
    return xml


@pytest.mark.parametrize("local", [False, True])
def test_global_user_call_xml_keeps_human_performer_contract_after_edit(local):
    source = user_task_source(local=local)
    sources = None if local else {"imports": {CHILD_PATH: task_library()}, "location": MAIN_PATH}
    graph = compile_bpmn(source, sources=sources)
    node = graph.node("handover")
    assert node.kind == "call" and node.global_user_task is not None
    assert node.global_user_task.performer is not None
    assert node.human_performer is not None and node.human_performer.expression.namespaces == {"m": BPMN}
    if local:
        assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "launch_review"
    edited = edit_document_graph(source, graph, "synthetic", sources=sources)
    assert compile_bpmn(edited, sources=sources).model_dump() == graph.model_dump()


async def add_humans(db):
    reviewer, backup = (UserModel(email=f"{role}-{uuid4().hex}@example.invalid", hashed_password="synthetic", is_active=True)
        for role in ("reviewer", "backup"))
    db.add_all([reviewer, backup])
    await db.flush()
    return reviewer.id, backup.id


@pytest.mark.asyncio
@pytest.mark.parametrize("override", [True, False])
async def test_global_user_task_waits_for_authorized_human_and_maps_named_reply(db, native, monkeypatch, override):
    from app.process import human_requests

    owner, _ = native
    reviewer, backup = await add_humans(db)
    record = await create(actor_agent_id=owner.id, title="Synthetic Global User Task",
        xml=user_task_source(reviewer, backup, override=override), location=MAIN_PATH,
        imports={CHILD_PATH: task_library()})
    submitted = {"type": "string", "value": "backup"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": submitted})
    root = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, root, "handover")
    wanted, other = (backup, reviewer) if override else (reviewer, backup)
    assigned = AgentManagementScope(wanted, frozenset())
    unassigned = AgentManagementScope(other, frozenset())
    assert (await human_work(unassigned, page=1, page_size=50))["items"] == []
    work, = (await human_work(assigned, page=1, page_size=50))["items"]
    assert work["instructions"] == INSTRUCTIONS
    assert work["input"] == {"ticket": submitted}
    assert [port["name"] for port in work["inputs"]] == ["ticket"]
    assert [port["name"] for port in work["outputs"]] == ["receipt"]
    attempt = UUID(work["attempt_id"])
    dispatched = []

    async def capture(request):
        dispatched.append(request)

    monkeypatch.setattr(human_requests, "deliver_process_human_request", capture)
    assert await human_requests.deliver_human_requests() == 1
    request, = dispatched
    assert request.user_id == wanted and request.attempt_id == attempt
    assert request.instructions == INSTRUCTIONS and [port["name"] for port in request.outputs] == ["receipt"]
    accepted = {"type": "string", "value": "Approved"}
    response = {"receipt": accepted}
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    with pytest.raises(PermissionError, match="Only the assigned human"):
        await complete_human_work(attempt, unassigned, response)
    with pytest.raises(ValueError, match="incompatible BPMN Global Task output returned"):
        await complete_human_work(attempt, assigned, {"returned": accepted})
    with pytest.raises(ValueError, match="did not produce BPMN output receipt"):
        await complete_human_work(attempt, assigned, {})
    assert (await tick_run(db, root)).data == {"submitted": submitted}
    receipt = await complete_human_work(attempt, assigned, response)
    result = await finish_run(db, root)
    assert result.status == "success", result.error_message
    assert result.output == {"returned": accepted}
    assert await complete_human_work(attempt, assigned, response) == receipt
    with pytest.raises(MemoryConflictError, match="different result"):
        await complete_human_work(attempt, assigned, {"receipt": {"type": "string", "value": "Different"}})
    with pytest.raises(PermissionError, match="Only the assigned human"):
        await complete_human_work(attempt, unassigned, response)
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == root)) is None


@pytest.mark.asyncio
async def test_invalid_performer_does_not_create_unassigned_human_work(db, native):
    owner, _ = native
    reviewer, backup = await add_humans(db)
    record = await create(actor_agent_id=owner.id, title="Synthetic invalid performer",
        xml=user_task_source(reviewer, backup), location=MAIN_PATH, imports={CHILD_PATH: task_library()})
    submitted = {"type": "string", "value": "unavailable-actor"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": submitted})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "error" and "must select a declared human actor" in result.error_message
    assert (await human_work(AgentManagementScope(reviewer, frozenset()), page=1, page_size=50))["items"] == []
