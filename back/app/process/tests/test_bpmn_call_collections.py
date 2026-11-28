"""BPMN multi-instance Call Activities with typed outer and inner ports."""

from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessRun
from app.process.native_definitions import create

from .test_bpmn_call_data import CHILD, EMITTER, TEXT, emit, interface, source_xml
from .test_bpmn_callable_imports import CHILD_PATH, LIBRARY, MAIN_PATH, PACKAGE, complete_tree
from .test_native_bpmn import native as native, tick_run
from .test_wait_events import armed


TEXTS = '<itemDefinition id="TextList" structureRef="xs:string" isCollection="true"/>'


def collection_source(*, sequential=False, as_data_object=False, delayed=False):
    output = '<dataOutput id="main_returned" name="returned" itemSubjectRef="Text"/>'
    source = source_xml(starts_with_data=not delayed).replace(TEXT, TEXT + TEXTS)
    if delayed:
        source = (source.replace('id="Submission" structureRef="Text"', 'id="Submission" structureRef="TextList"')
            .replace('id="arriving" itemSubjectRef="Text"', 'id="arriving" itemSubjectRef="TextList" isCollection="true"')
            .replace('id="main_submitted" name="submitted" itemSubjectRef="Text"',
                'id="main_submitted" name="submitted" itemSubjectRef="TextList"'))
    else:
        source = source.replace('id="main_submitted" name="submitted" itemSubjectRef="Text"',
            'id="main_submitted" name="submitted" itemSubjectRef="TextList" isCollection="true"')
    if as_data_object:
        source = (source.replace(output, "").replace("<dataOutputRefs>main_returned</dataOutputRefs>", "")
            .replace('<startEvent id="begin"/>', '<dataObject id="main_returned" name="returned" '
                'itemSubjectRef="TextList" isCollection="true"/><startEvent id="begin"/>'))
    else:
        source = source.replace(output, output.replace('itemSubjectRef="Text"', 'itemSubjectRef="TextList" isCollection="true"'))
    return (source.replace(interface("call", ["ticket"], ["receipt"]), """<ioSpecification id="call_io">
          <dataInput id="batch" name="batch" itemSubjectRef="TextList" isCollection="true"/>
          <dataInput id="call_ticket" name="ticket" itemSubjectRef="Text"/>
          <dataOutput id="receipts" name="receipts" itemSubjectRef="TextList" isCollection="true"/>
          <dataOutput id="call_receipt" name="receipt" itemSubjectRef="Text"/>
          <inputSet name="Input"><dataInputRefs>batch</dataInputRefs><dataInputRefs>call_ticket</dataInputRefs></inputSet>
          <outputSet name="Output"><dataOutputRefs>receipts</dataOutputRefs><dataOutputRefs>call_receipt</dataOutputRefs></outputSet>
        </ioSpecification>""")
        .replace('<dataInputAssociation id="pass_ticket"><sourceRef>main_submitted</sourceRef><targetRef>call_ticket</targetRef></dataInputAssociation>',
            """<dataInputAssociation id="pass_batch"><sourceRef>main_submitted</sourceRef><targetRef>batch</targetRef></dataInputAssociation>
            <dataInputAssociation id="pass_item"><sourceRef>current_ticket</sourceRef><targetRef>call_ticket</targetRef></dataInputAssociation>""")
        .replace('<dataOutputAssociation id="return_receipt"><sourceRef>call_receipt</sourceRef><targetRef>main_returned</targetRef></dataOutputAssociation>',
            """<dataOutputAssociation id="return_item"><sourceRef>call_receipt</sourceRef><targetRef>current_receipt</targetRef></dataOutputAssociation>
            <dataOutputAssociation id="return_batch"><sourceRef>receipts</sourceRef><targetRef>main_returned</targetRef></dataOutputAssociation>""")
        .replace("</callActivity>", f"""<multiInstanceLoopCharacteristics isSequential="{str(sequential).lower()}">
          <loopDataInputRef>batch</loopDataInputRef><loopDataOutputRef>receipts</loopDataOutputRef>
          <inputDataItem id="current_ticket" name="current" itemSubjectRef="Text"/>
          <outputDataItem id="current_receipt" name="reply" itemSubjectRef="Text"/>
        </multiInstanceLoopCharacteristics></callActivity>"""))


ITEM_CHILD = (CHILD.replace('xmlns:xs=', f'xmlns:bpmn="{BPMN}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs=')
    .replace('<signal id="Confirmation" structureRef="Text"/>',
        '<signal id="Confirmation" structureRef="Text"/><signal id="SecondConfirmation" structureRef="Text"/>')
    .replace('<startEvent id="open"/>', '<startEvent id="open"/><exclusiveGateway id="route" default="first"/>')
    .replace('<endEvent id="closed"/>', """<intermediateCatchEvent id="confirm_second">
      <dataOutput id="second_confirmation" itemSubjectRef="Text"/>
      <dataOutputAssociation><sourceRef>second_confirmation</sourceRef><targetRef>child_receipt</targetRef></dataOutputAssociation>
      <signalEventDefinition signalRef="SecondConfirmation"/>
    </intermediateCatchEvent>
    <endEvent id="closed"/>""")
    .replace('<sequenceFlow id="wait_for_confirmation" sourceRef="open" targetRef="confirm"/>',
        """<sequenceFlow id="wait_for_confirmation" sourceRef="open" targetRef="route"/>
        <sequenceFlow id="first" sourceRef="route" targetRef="confirm"/>
        <sequenceFlow id="second" sourceRef="route" targetRef="confirm_second">
          <conditionExpression xsi:type="bpmn:tFormalExpression">$ticket = 'Second'</conditionExpression>
        </sequenceFlow>
        <sequenceFlow id="complete_second" sourceRef="confirm_second" targetRef="closed"/>"""))

BATCH_EMITTER = (EMITTER.replace(LIBRARY, PACKAGE).replace("Confirmation", "Submission")
    .replace('structureRef="xs:string"', 'structureRef="xs:string" isCollection="true"')
    .replace('itemSubjectRef="Text"', 'itemSubjectRef="Text" isCollection="true"'))


@pytest.mark.parametrize("as_data_object", [False, True])
def test_multi_instance_call_preserves_outer_and_inner_xml_associations(as_data_object):
    xml = collection_source(as_data_object=as_data_object)
    graph = compile_bpmn(xml)
    settings = graph.node("handover").multi_instance
    assert settings is not None and settings.output is not None and settings.output.array_variable == "returned"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "launch_batch"
    edited = edit_document_graph(xml, graph, "synthetic")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    element = ET.fromstring(edited).find(f".//{{{BPMN}}}callActivity")
    assert len(element.findall(f"{{{BPMN}}}ioSpecification")) == 1
    assert element.findtext(f"{{{BPMN}}}dataInputAssociation[@id='pass_item']/{{{BPMN}}}sourceRef") == "current_ticket"
    if as_data_object:
        assert ET.fromstring(edited).find(f".//{{{BPMN}}}dataObject[@id='main_returned']") is not None


def test_multi_instance_call_rejects_an_incompatible_item_definition():
    xml = collection_source().replace('id="TextList" structureRef="xs:string"', 'id="TextList" structureRef="xs:integer"')
    with pytest.raises(ValueError, match="matching collection and scalar ItemDefinitions"):
        compile_bpmn(xml)


async def children_ready(db, root, count):
    query = select(ProcessRun).where(ProcessRun.parent_run_id == root)
    for _ in range(12):
        parent = await tick_run(db, root)
        children = list(await db.scalars(query))
        if len(children) == count:
            return {child.input["ticket"]["value"]: child.id for child in children}
        assert parent.status not in process_service.TERMINAL_STATUSES, parent.error_message
    pytest.fail("The expected number of child processes was not admitted")


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "delayed"), [(False, False), (True, True)])
async def test_multi_instance_calls_freeze_each_item_and_publish_ordered_outputs(db, native, sequential, delayed):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic confirmation batch",
        xml=collection_source(sequential=sequential, delayed=delayed), imports={CHILD_PATH: ITEM_CHILD},
        location=MAIN_PATH)
    owner_id = owner.id
    batch = {"type": "array", "value": [{"type": "string", "value": item} for item in ("First", "Second")]}
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=record.code,
        input_data={} if delayed else {"submitted": batch})
    root = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    if delayed:
        await armed(db, root, "handover")
        await armed(db, root, "intake")
        assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == root)) is None
        await emit(db, owner_id, BATCH_EMITTER, batch)
    children = await children_ready(db, root, 1 if sequential else 2)
    assert set(children) == ({"First"} if sequential else {"First", "Second"})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, children["First"], "confirm")
    if not sequential:
        await armed(db, children["Second"], "confirm_second")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    first = {"type": "string", "value": "First receipt"}
    second = {"type": "string", "value": "Second receipt"}
    if sequential:
        await emit(db, owner_id, EMITTER, first)
        for _ in range(6):
            child = await tick_run(db, children["First"])
            if child.status == "success":
                break
        assert child.status == "success", child.error_message
        children = await children_ready(db, root, 2)
        await process_service.process_start_jobs(engine_code="galaris")
        await armed(db, children["Second"], "confirm_second")
    else:
        await emit(db, owner_id, EMITTER.replace("Confirmation", "SecondConfirmation"), second)
        for _ in range(6):
            child = await tick_run(db, children["Second"])
            if child.status == "success":
                break
        assert child.status == "success", child.error_message
    pending = await tick_run(db, root)
    assert pending.status not in process_service.TERMINAL_STATUSES and pending.data == {"submitted": batch}
    await (emit(db, owner_id, EMITTER.replace("Confirmation", "SecondConfirmation"), second) if sequential
        else emit(db, owner_id, EMITTER, first))
    result = await complete_tree(db, root)
    assert result.status == "success", result.error_message
    assert result.output == {"returned": {"type": "array", "value": [first, second]}}
    assert result.data == {"submitted": batch, **result.output}


@pytest.mark.asyncio
async def test_empty_collection_completes_without_admitting_a_child(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic empty batch",
        xml=collection_source(as_data_object=True), imports={CHILD_PATH: ITEM_CHILD}, location=MAIN_PATH)
    batch = {"type": "array", "value": []}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": batch})
    result = await complete_tree(db, launched.run_id)
    assert result.status == "success", result.error_message
    assert result.data == {"submitted": batch, "returned": batch}
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == launched.run_id)) is None
