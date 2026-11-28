"""Global BPMN tasks are frozen, reusable activities in their caller's run."""

from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessNodeRun, ProcessRun
from app.process.native_definitions import create, update

from .test_bpmn_call_data import TEXT, interface, source_xml
from .test_bpmn_callable_imports import CHILD_PATH, LIBRARY, MAIN_PATH, PACKAGE, definition, importing
from .test_native_bpmn import finish_run, native as native


SCRIPT = "output['receipt'] = {'type': 'string', 'value': input['ticket']['value'].upper() + ' v1'}"


def global_script(source=SCRIPT):
    return (f'<globalScriptTask id="FormatReceipt" name="Format receipt" scriptLanguage="text/x-python">'
        f'{interface("global", ["ticket"], ["receipt"])}<script>{source}</script></globalScriptTask>')


def script_source(*, local=False):
    xml = source_xml().replace('calledElement="lib:Child"', 'calledElement="lib:FormatReceipt"')
    if local:
        return (xml.replace(importing(LIBRARY, "../library/entry.bpmn"), "")
            .replace(f'xmlns:lib="{LIBRARY}"', f'xmlns:lib="{PACKAGE}"')
            .replace("</definitions>", global_script() + "</definitions>"))
    return xml


def script_library(source=SCRIPT):
    return definition(LIBRARY, TEXT + global_script(source), prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')


def non_operational_source(kind):
    return definition(PACKAGE, f"""<{kind} id="DocumentStep" name="Keep a paper copy"/>
      <process id="Main" isExecutable="true">
        <startEvent id="opened"/><callActivity id="document" calledElement="DocumentStep"/><endEvent id="closed"/>
        <sequenceFlow id="begin" sourceRef="opened" targetRef="document"/>
        <sequenceFlow id="finish" sourceRef="document" targetRef="closed"/>
      </process>""")


@pytest.mark.parametrize("local", [True, False])
def test_global_script_definition_and_qualified_call_survive_xml_edit(local):
    xml = script_source(local=local)
    sources = None if local else {"location": MAIN_PATH, "imports": {CHILD_PATH: script_library()}}
    graph = compile_bpmn(xml, sources=sources)
    node = graph.node("handover")
    assert node.kind == "call" and node.global_task is not None and node.global_task.local is local
    assert node.global_task.script == SCRIPT
    if local:
        assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "launch_formatter"
    edited = edit_document_graph(xml, graph, "synthetic", sources=sources)
    assert compile_bpmn(edited, sources=sources).model_dump() == graph.model_dump()
    root = ET.fromstring(edited)
    assert len(root.findall(f"{{{BPMN}}}globalScriptTask")) == int(local)
    if local:
        assert root.findtext(f"{{{BPMN}}}globalScriptTask/{{{BPMN}}}script") == SCRIPT


@pytest.mark.parametrize(("before", "after", "error"), [
    ('scriptLanguage="text/x-python"', 'scriptLanguage="urn:synthetic:unavailable"',
        "unsupported BPMN Global Script Task language"),
    ('name="receipt" itemSubjectRef="Text"', 'name="number" itemSubjectRef="Text"',
        "does not match its Global Task"),
])
def test_unsupported_global_script_contract_does_not_compile(before, after, error):
    sources = {"location": MAIN_PATH, "imports": {CHILD_PATH: script_library().replace(before, after)}}
    with pytest.raises(ValueError, match=error):
        compile_bpmn(script_source(), sources=sources)


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", ["globalTask", "globalManualTask"])
async def test_non_operational_global_task_advances_in_process_scope(db, native, kind):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic documentation step", xml=non_operational_source(kind))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    assert (await db.scalars(select(ProcessNodeRun.status).where(ProcessNodeRun.run_id == result.id,
        ProcessNodeRun.node_key == "document"))).one() == "success"
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == result.id)) is None


@pytest.mark.asyncio
async def test_imported_global_script_executes_the_admitted_revision_without_a_child_process(db, native):
    owner, _ = native
    owner_id = owner.id
    xml = script_source()
    record = await create(actor_agent_id=owner_id, title="Synthetic reusable formatter", xml=xml,
        location=MAIN_PATH, imports={CHILD_PATH: script_library()})
    code = record.code
    request = {"type": "string", "value": "ticket"}
    first = await process_service.start_process(agent_id=owner_id, workflow_id=code, input_data={"submitted": request},
        idempotency_key="first-formatter-revision")
    revision = await update(code, owner_id, expected_revision=1, xml=xml, imports={CHILD_PATH: script_library(SCRIPT.replace("v1", "v2"))})
    assert revision["revision"] == 2
    second = await process_service.start_process(agent_id=owner_id, workflow_id=code, input_data={"submitted": request},
        idempotency_key="second-formatter-revision")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    await process_service.process_start_jobs(engine_code="galaris")
    for started, version in ((first, "v1"), (second, "v2")):
        result = await finish_run(db, started.run_id)
        expected = {"type": "string", "value": f"TICKET {version}"}
        assert result.status == "success", result.error_message
        assert result.input == {"submitted": request}
        assert result.output == {"returned": expected}
        assert (await db.scalars(select(ProcessNodeRun.output).where(ProcessNodeRun.run_id == result.id,
            ProcessNodeRun.node_key == "handover"))).one() == result.output
        assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == result.id)) is None


@pytest.mark.asyncio
async def test_invalid_global_script_output_leaves_caller_data_intact(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic invalid response", xml=script_source(),
        location=MAIN_PATH, imports={CHILD_PATH: script_library("output['receipt'] = {'type': 'int', 'value': 7}")})
    request = {"type": "string", "value": "ticket"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": request})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "error" and "incompatible BPMN Global Task output receipt" in result.error_message
    assert result.data == {"submitted": request}
