"""BPMN global business rules use the caller's authorized Service operation."""

import json
from uuid import UUID, uuid4

import pytest
from sqlalchemy import select

from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.process import activity_jobs, native_engine, process_service, registry
from app.process.bpmn import compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create
from app.services import ServiceModel
from app.services.facade import answer_action
from app.work import WorkStatus, work_service
from core.user import UserModel
from tests.authorization_fixtures import grant_privileges

from .test_bpmn_call_data import TEXT, interface, source_xml
from .test_bpmn_callable_imports import CHILD_PATH, LIBRARY, MAIN_PATH, PACKAGE, definition, importing
from .test_native_bpmn import committed_native as committed_native, finish_run, graph, native as native


def rule_declaration(implementation="urn:galaris:workflow-tool:file_info"):
    return (f'<globalBusinessRuleTask id="CheckPolicy" name="Check policy" implementation="{implementation}">'
        f'{interface("global", ["uri"], ["value"])}</globalBusinessRuleTask>')


def rule_library(implementation="urn:galaris:workflow-tool:file_info"):
    return definition(LIBRARY, TEXT + rule_declaration(implementation),
        prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')


def rule_source(*, local=False):
    xml = (source_xml().replace('calledElement="lib:Child"', 'calledElement="lib:CheckPolicy"')
        .replace(interface("call", ["ticket"], ["receipt"]), interface("call", ["uri"], ["value"]))
        .replace("<targetRef>call_ticket</targetRef>", "<targetRef>call_uri</targetRef>")
        .replace("<sourceRef>call_receipt</sourceRef>", "<sourceRef>call_value</sourceRef>"))
    if local:
        return (xml.replace(importing(LIBRARY, "../library/entry.bpmn"), "")
            .replace(f'xmlns:lib="{LIBRARY}"', f'xmlns:lib="{PACKAGE}"')
            .replace("</definitions>", rule_declaration() + "</definitions>"))
    return xml


@pytest.mark.parametrize("local", [False, True])
def test_global_rule_contract_and_service_uri_survive_xml_edits(local):
    source = rule_source(local=local)
    sources = None if local else {"imports": {CHILD_PATH: rule_library()}, "location": MAIN_PATH}
    workflow = compile_bpmn(source, sources=sources)
    node = workflow.node("handover")
    assert node.kind == "call" and node.global_rule_task is not None and node.tool_operation == "file_info"
    if local:
        assert compile_bpmn(to_bpmn(workflow)).model_dump() == workflow.model_dump()
    workflow.flows[0].id = "start_rule"
    changed = edit_document_graph(source, workflow, "synthetic", sources=sources)
    assert compile_bpmn(changed, sources=sources).model_dump() == workflow.model_dump()


@pytest.mark.asyncio
async def test_rule_without_supported_implementation_stops_before_operation_admission(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic unbound rule", xml=rule_source(),
        location=MAIN_PATH, imports={CHILD_PATH: rule_library("##WebService")})
    source = {"type": "string", "value": "No provider"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": source})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "error" and result.error_code == "bpmn_rule_engine_unavailable"
    attempt = (await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == result.id))).one()
    assert attempt.work_id is None and attempt.child_run_id is None and result.data == {"submitted": source}


async def prepare_rule(db, run_id):
    await process_service.process_start_jobs(engine_code="galaris")
    query = select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
        ProcessNodeRun.node_key == "handover")
    for _ in range(9):
        current = await process_service.refresh_run(run_id)
        attempt = await db.scalar(query)
        if attempt is not None and attempt.status == "tool_ready":
            return attempt
        assert current.status not in process_service.TERMINAL_STATUSES, current.error_message
    pytest.fail("The Global Business Rule Task did not prepare its Service operation")


@pytest.mark.asyncio
@pytest.mark.parametrize("function_state", ["enabled", "disabled", "ask"])
async def test_global_rule_uses_live_service_authority_and_keeps_its_result_across_restart(
        inference_db, committed_native, function_state):
    db = inference_db
    owner, _ = committed_native
    approver_id = None
    if function_state == "ask":
        approver = UserModel(email=f"rule-approval-{uuid4().hex}@example.invalid", hashed_password="synthetic")
        db.add(approver)
        await db.flush()
        await grant_privileges(db, approver.id, "PERMISSION_DECIDE")
        owner.user_id = approver.id
        approver_id = approver.id
    service = (await db.scalars(select(ServiceModel).where(ServiceModel.code == "file_sharing"))).one()
    connection = Connection(service_id=service.id, agent_id=owner.id, active=True)
    db.add(connection)
    await db.flush()
    await set_connection_function_state(connection.id, "file_info", function_state)
    target = await create(actor_agent_id=owner.id, title="Synthetic rule input resource", graph=graph())
    expected_code = target.code
    record = await create(actor_agent_id=owner.id, title="Synthetic service-based validation", xml=rule_source(),
        location=MAIN_PATH, imports={CHILD_PATH: rule_library()})
    uri = f"galaris://processes/{expected_code}"
    source = {"type": "string", "value": uri}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": source})
    run_id = launched.run_id
    attempt = await prepare_rule(db, run_id)
    assert attempt.input == {"uri": source} and attempt.receipt["arguments"] == {"uri": uri}
    attempt_id, work_id = attempt.id, attempt.work_id
    await activity_jobs.execute_external_activity(attempt_id)
    await db.refresh(attempt)
    if approver_id is not None:
        assert attempt.status == "authorization"
        assert (await process_service.refresh_run(run_id)).data == {"submitted": source}
        assert await answer_action(UUID(attempt.receipt["authorization"]["request_id"]), user_id=approver_id, approved=True)
    elif function_state == "enabled":
        assert attempt.status == "returned"
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    result = await finish_run(db, run_id)
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id)) is None
    task = await work_service.get_by_id(work_id)
    assert not task.ai and task.lease_token is None
    if function_state == "disabled":
        assert result.status == "error" and result.data == {"submitted": source}
        assert task.status == WorkStatus.ERROR
    else:
        assert result.status == "success", result.error_message
        assert json.loads(result.output["returned"]["value"])["metadata"]["native_code"] == expected_code
        assert task.status == WorkStatus.SUCCESS


@pytest.mark.asyncio
async def test_invalid_rule_reply_is_never_integrated_or_dispatched_again(db, native, monkeypatch):
    owner, _ = native
    calls = []

    async def rule_provider(**request):
        calls.append(request["operation_id"])
        return {"status": "completed", "output": {"value": 7}}

    monkeypatch.setattr(activity_jobs, "execute_workflow_tool", rule_provider)
    record = await create(actor_agent_id=owner.id, title="Synthetic rule with invalid result", xml=rule_source(),
        location=MAIN_PATH, imports={CHILD_PATH: rule_library("urn:galaris:workflow-tool:evaluate_policy")})
    source = {"type": "string", "value": "Fake business input"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": source})
    attempt = await prepare_rule(db, launched.run_id)
    await activity_jobs.execute_external_activity(attempt.id)
    result = await finish_run(db, launched.run_id)
    assert result.status == "error" and "value" in result.error_message
    assert result.data == {"submitted": source} and calls == [attempt.id]


@pytest.mark.asyncio
async def test_invalid_rule_collection_input_is_rejected_before_dispatch(db, native):
    owner, _ = native

    def with_text_list(xml):
        return (xml.replace(TEXT, TEXT + '<itemDefinition id="TextList" structureRef="xs:string" isCollection="true"/>')
            .replace('name="submitted" itemSubjectRef="Text"', 'name="submitted" itemSubjectRef="TextList" isCollection="true"')
            .replace('name="uri" itemSubjectRef="Text"', 'name="uri" itemSubjectRef="TextList" isCollection="true"'))

    record = await create(actor_agent_id=owner.id, title="Synthetic rule list validation",
        xml=with_text_list(rule_source()), location=MAIN_PATH, imports={CHILD_PATH: with_text_list(rule_library())})
    invalid = {"type": "array", "value": [{"type": "int", "value": 7}]}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": invalid})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "error" and "incompatible BPMN Global Task input uri" in result.error_message
    attempts = select(ProcessNodeAttempt.id).join(ProcessNodeRun).where(ProcessNodeRun.run_id == result.id)
    assert await db.scalar(attempts) is None
