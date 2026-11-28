"""BPMN Call Activities exchange typed values through their XML interfaces."""

from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessNodeRun, ProcessRun
from app.process.native_definitions import create
from app.process.signal_dispatch import deliver_process_signals

from .test_bpmn_callable_imports import CHILD_PATH, LIBRARY, MAIN_PATH, PACKAGE, complete_tree, definition, importing
from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import armed


TEXT = '<itemDefinition id="Text" structureRef="xs:string"/>'


def interface(prefix, inputs, outputs):
    ports = "".join(f'<data{tag} id="{prefix}_{name}" name="{name}" itemSubjectRef="Text"/>'
        for tag, names in (("Input", inputs), ("Output", outputs)) for name in names)
    sets = "".join(f'<{tag.lower()}Set name="{tag}">'
        + "".join(f'<data{tag}Refs>{prefix}_{name}</data{tag}Refs>' for name in names)
        + f'</{tag.lower()}Set>' for tag, names in (("Input", inputs), ("Output", outputs)))
    return f'<ioSpecification id="{prefix}_io">{ports}{sets}</ioSpecification>'


def source_xml(*, starts_with_data=True):
    scope = (interface("main", ["submitted"], ["returned"]) if starts_with_data else
        interface("main", [], ["returned"]) + '<property id="main_submitted" name="submitted" itemSubjectRef="Text"/>')
    entry = '<sequenceFlow id="first" sourceRef="begin" targetRef="handover"/>'
    signal = ""
    if not starts_with_data:
        signal = '<signal id="Submission" structureRef="Text"/>'
        entry = """<parallelGateway id="available"/>
          <intermediateCatchEvent id="intake"><dataOutput id="arriving" itemSubjectRef="Text"/>
            <dataOutputAssociation><sourceRef>arriving</sourceRef><targetRef>main_submitted</targetRef></dataOutputAssociation>
            <signalEventDefinition signalRef="Submission"/>
          </intermediateCatchEvent>
          <endEvent id="stored"/>
          <sequenceFlow id="fork" sourceRef="begin" targetRef="available"/>
          <sequenceFlow id="first" sourceRef="available" targetRef="handover"/>
          <sequenceFlow id="capture" sourceRef="available" targetRef="intake"/>
          <sequenceFlow id="save" sourceRef="intake" targetRef="stored"/>"""
    return definition(PACKAGE, importing(LIBRARY, "../library/entry.bpmn") + TEXT + signal + f"""
      <process id="Main" isExecutable="true">{scope}
        <startEvent id="begin"/>
        <callActivity id="handover" calledElement="lib:Child">
          {interface("call", ["ticket"], ["receipt"])}
          <dataInputAssociation id="pass_ticket"><sourceRef>main_submitted</sourceRef><targetRef>call_ticket</targetRef></dataInputAssociation>
          <dataOutputAssociation id="return_receipt"><sourceRef>call_receipt</sourceRef><targetRef>main_returned</targetRef></dataOutputAssociation>
        </callActivity>
        <endEvent id="done"/>
        {entry}
        <sequenceFlow id="last" sourceRef="handover" targetRef="done"/>
      </process>""", prefixes=f'xmlns:lib="{LIBRARY}" xmlns:xs="http://www.w3.org/2001/XMLSchema"')


CHILD = definition(LIBRARY, TEXT + f"""
  <signal id="Confirmation" structureRef="Text"/>
  <process id="Child" isExecutable="true">{interface("child", ["ticket"], ["receipt"])}
    <startEvent id="open"/>
    <intermediateCatchEvent id="confirm">
      <dataOutput id="confirmation" itemSubjectRef="Text"/>
      <dataOutputAssociation><sourceRef>confirmation</sourceRef><targetRef>child_receipt</targetRef></dataOutputAssociation>
      <signalEventDefinition signalRef="Confirmation"/>
    </intermediateCatchEvent>
    <endEvent id="closed"/>
    <sequenceFlow id="wait_for_confirmation" sourceRef="open" targetRef="confirm"/>
    <sequenceFlow id="complete" sourceRef="confirm" targetRef="closed"/>
  </process>""", prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')

EMITTER = definition(LIBRARY, TEXT + f"""
  <signal id="Confirmation" structureRef="Text"/>
  <process id="Confirming" isExecutable="true">{interface("confirming", ["value"], [])}
    <startEvent id="start_confirmation"/>
    <endEvent id="confirmed"><dataInput id="sent" itemSubjectRef="Text"/>
      <dataInputAssociation><sourceRef>confirming_value</sourceRef><targetRef>sent</targetRef></dataInputAssociation>
      <signalEventDefinition signalRef="Confirmation"/>
    </endEvent>
    <sequenceFlow id="send_confirmation" sourceRef="start_confirmation" targetRef="confirmed"/>
  </process>""", prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')


def transformed_source(*, writable=True):
    initial = source_xml(starts_with_data=False)
    destination = "main_returned" if writable else "main_trace"
    return (initial.replace('xmlns:xs=', f'xmlns:m="{BPMN}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs=')
        .replace(TEXT, TEXT + '<itemDefinition id="Integer" structureRef="xs:integer"/>')
        .replace(interface("main", [], ["returned"]), interface("main", ["suffix"], ["returned", "trace"])
            .replace('name="suffix" itemSubjectRef="Text"', 'name="suffix" itemSubjectRef="Integer"'))
        .replace(interface("call", ["ticket"], ["receipt"]), interface("call", ["ticket", "priority"], ["receipt", "appendix"]))
        .replace('<dataInputAssociation id="pass_ticket"><sourceRef>main_submitted</sourceRef><targetRef>call_ticket</targetRef></dataInputAssociation>',
            """<dataInputAssociation id="pass_ticket">
              <sourceRef>main_submitted</sourceRef><sourceRef>main_suffix</sourceRef><targetRef>call_ticket</targetRef>
              <transformation id="make_ticket">concat(m:getProcessProperty('main_submitted'), '-', m:getDataInput('main_suffix'))</transformation>
            </dataInputAssociation>
            <dataInputAssociation id="set_priority"><targetRef>call_priority</targetRef>
              <assignment id="select_priority">
                <from id="priority_source" xsi:type="m:tFormalExpression">'standard'</from>
                <to xsi:type="m:tFormalExpression">m:getDataInput('priority')</to>
              </assignment>
            </dataInputAssociation>""")
        .replace('<dataOutputAssociation id="return_receipt"><sourceRef>call_receipt</sourceRef><targetRef>main_returned</targetRef></dataOutputAssociation>',
            f"""<dataOutputAssociation id="keep_receipt"><sourceRef>call_receipt</sourceRef><targetRef>main_trace</targetRef></dataOutputAssociation>
            <dataOutputAssociation id="return_receipt">
              <sourceRef>call_receipt</sourceRef><sourceRef>call_appendix</sourceRef><targetRef>main_returned</targetRef>
              <transformation id="join_receipt">concat(m:getDataOutput('receipt'), ' ', m:getDataOutput('appendix'))</transformation>
              <assignment id="punctuate">
                <from xsi:type="m:tFormalExpression">concat(m:getDataOutput('main_returned'), '!')</from>
                <to xsi:type="m:tFormalExpression">m:getDataOutput('main_returned')</to>
              </assignment>
              <assignment id="add_priority">
                <from xsi:type="m:tFormalExpression">concat(m:getDataOutput('main_returned'), ' ', m:getDataInput('priority'))</from>
                <to xsi:type="m:tFormalExpression">m:getDataOutput('{destination}')</to>
              </assignment>
            </dataOutputAssociation>"""))


TRANSFORMED_CHILD = (CHILD
    .replace('<signal id="Confirmation" structureRef="Text"/>',
        '<signal id="Confirmation" structureRef="Text"/><signal id="Supplement" structureRef="Text"/>')
    .replace(interface("child", ["ticket"], ["receipt"]), interface("child", ["ticket", "priority"], ["receipt", "appendix"]))
    .replace('<endEvent id="closed"/>', """<intermediateCatchEvent id="supplement">
      <dataOutput id="supplement_text" itemSubjectRef="Text"/>
      <dataOutputAssociation><sourceRef>supplement_text</sourceRef><targetRef>child_appendix</targetRef></dataOutputAssociation>
      <signalEventDefinition signalRef="Supplement"/>
    </intermediateCatchEvent>
    <endEvent id="closed"/>""")
    .replace('<sequenceFlow id="complete" sourceRef="confirm" targetRef="closed"/>',
        '<sequenceFlow id="continued" sourceRef="confirm" targetRef="supplement"/>'
        '<sequenceFlow id="complete" sourceRef="supplement" targetRef="closed"/>'))


def alternate_interface(prefix):
    return f"""<ioSpecification id="{prefix}_io">
      <dataInput id="{prefix}_ticket" name="ticket" itemSubjectRef="Text"/>
      <dataInput id="{prefix}_fallback" name="fallback" itemSubjectRef="Text"/>
      <dataInput id="{prefix}_note" name="note" itemSubjectRef="Text"/>
      <dataOutput id="{prefix}_receipt" name="receipt" itemSubjectRef="Text"/>
      <dataOutput id="{prefix}_rejection" name="rejection" itemSubjectRef="Text"/>
      <dataOutput id="{prefix}_attachment" name="attachment" itemSubjectRef="Text"/>
      <inputSet id="{prefix}_primary" name="Primary">
        <dataInputRefs>{prefix}_ticket</dataInputRefs><dataInputRefs>{prefix}_note</dataInputRefs>
        <optionalInputRefs>{prefix}_note</optionalInputRefs>
        <outputSetRefs>{prefix}_accepted</outputSetRefs>
      </inputSet>
      <inputSet id="{prefix}_secondary" name="Secondary">
        <dataInputRefs>{prefix}_fallback</dataInputRefs>
      </inputSet>
      <outputSet id="{prefix}_accepted" name="Accepted">
        <dataOutputRefs>{prefix}_receipt</dataOutputRefs><dataOutputRefs>{prefix}_attachment</dataOutputRefs>
        <optionalOutputRefs>{prefix}_attachment</optionalOutputRefs>
      </outputSet>
      <outputSet id="{prefix}_rejected" name="Rejected">
        <dataOutputRefs>{prefix}_rejection</dataOutputRefs><inputSetRefs>{prefix}_secondary</inputSetRefs>
      </outputSet>
    </ioSpecification>"""


def alternate_source():
    root = interface("main", ["submitted", "alternate", "comment"], ["returned", "evidence"])
    return (source_xml()
        .replace(interface("main", ["submitted"], ["returned"]), root
            .replace("</inputSet>", """<optionalInputRefs>main_submitted</optionalInputRefs>
              <optionalInputRefs>main_alternate</optionalInputRefs><optionalInputRefs>main_comment</optionalInputRefs></inputSet>""")
            .replace("</outputSet>", "<optionalOutputRefs>main_evidence</optionalOutputRefs></outputSet>"))
        .replace(interface("call", ["ticket"], ["receipt"]), alternate_interface("call"))
        .replace('<dataOutputAssociation id="return_receipt">', """<dataInputAssociation>
              <sourceRef>main_alternate</sourceRef><targetRef>call_fallback</targetRef></dataInputAssociation>
            <dataInputAssociation><sourceRef>main_comment</sourceRef><targetRef>call_note</targetRef></dataInputAssociation>
            <dataOutputAssociation id="return_receipt">""")
        .replace("</callActivity>", """<dataOutputAssociation>
              <sourceRef>call_rejection</sourceRef><targetRef>main_returned</targetRef></dataOutputAssociation>
            <dataOutputAssociation><sourceRef>call_attachment</sourceRef><targetRef>main_evidence</targetRef></dataOutputAssociation>
          </callActivity>"""))


ALTERNATE_CHILD = definition(LIBRARY, TEXT + f"""
  <signal id="Confirmation" structureRef="Text"/>
  <process id="Child" isExecutable="true">{alternate_interface("child")}
    <startEvent id="open"/>
    <exclusiveGateway id="route" default="use_fallback"/>
    <intermediateCatchEvent id="accept">
      <dataOutput id="approval" itemSubjectRef="Text"/>
      <dataOutputAssociation><sourceRef>approval</sourceRef><targetRef>child_receipt</targetRef></dataOutputAssociation>
      <signalEventDefinition signalRef="Confirmation"/>
    </intermediateCatchEvent>
    <intermediateCatchEvent id="reject">
      <dataOutput id="refusal" itemSubjectRef="Text"/>
      <dataOutputAssociation><sourceRef>refusal</sourceRef><targetRef>child_rejection</targetRef></dataOutputAssociation>
      <signalEventDefinition signalRef="Confirmation"/>
    </intermediateCatchEvent>
    <endEvent id="closed"/>
    <sequenceFlow id="entry" sourceRef="open" targetRef="route"/>
    <sequenceFlow id="use_ticket" sourceRef="route" targetRef="accept">
      <conditionExpression xsi:type="bpmn:tFormalExpression">boolean(/data/variable[@name='ticket'])</conditionExpression>
    </sequenceFlow>
    <sequenceFlow id="use_fallback" sourceRef="route" targetRef="reject"/>
    <sequenceFlow id="finish_accept" sourceRef="accept" targetRef="closed"/>
    <sequenceFlow id="finish_reject" sourceRef="reject" targetRef="closed"/>
  </process>""", prefixes=f'xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:bpmn="{BPMN}" '
    'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"')


async def emit(db, owner, xml, payload):
    emitter = await create(actor_agent_id=owner, title="Synthetic signal emitter", xml=xml)
    publication = await process_service.start_process(agent_id=owner, workflow_id=emitter.code,
        input_data={"value": payload})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, publication.run_id)).status == "success"
    assert await deliver_process_signals() == 1


def test_direct_call_associations_survive_xml_round_trip_and_graph_edit():
    xml = source_xml()
    graph = compile_bpmn(xml)
    call = graph.node("handover")
    assert (graph.inputs, graph.outputs, call.inputs, call.outputs) == (["submitted"], ["returned"], ["submitted"], ["returned"])
    assert graph.node("begin").inputs == ["submitted"]
    for model in (graph, compile_bpmn(CHILD)):
        assert compile_bpmn(to_bpmn(model)).model_dump() == model.model_dump()
    graph.flows[0].id = "after_intake"
    edited = edit_document_graph(xml, graph, "synthetic")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    root = ET.fromstring(edited)
    assert root.findtext(f".//{{{BPMN}}}dataInputAssociation/{{{BPMN}}}sourceRef") == "main_submitted"
    assert root.findtext(f".//{{{BPMN}}}dataOutputAssociation/{{{BPMN}}}targetRef") == "main_returned"
    assert root.find(f"{{{BPMN}}}import").get("namespace") == LIBRARY


def test_edit_preserves_the_namespace_of_imported_port_types():
    namespace = "urn:synthetic:bpmn:types"
    xml = (source_xml().replace('xmlns:xs=', f'xmlns:types="{namespace}" xmlns:xs=')
        .replace(TEXT, importing(namespace, "../library/types.bpmn"))
        .replace('itemSubjectRef="Text"', 'itemSubjectRef="types:Text"'))
    datatype = definition(namespace, TEXT, prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')
    sources = {"location": MAIN_PATH, "imports": {CHILD_PATH: CHILD, "library/types.bpmn": datatype}}
    graph = compile_bpmn(xml, sources=sources)
    graph.flows[0].id = "after_intake"
    changed = edit_document_graph(xml, graph, "synthetic", sources=sources)
    assert compile_bpmn(changed, sources=sources).model_dump() == graph.model_dump()
    assert ET.fromstring(changed).find(f"{{{BPMN}}}itemDefinition") is None


def test_call_transform_and_assignment_ids_and_xpath_namespaces_survive_graph_edit():
    xml = transformed_source()
    graph = compile_bpmn(xml)
    assert graph.node("handover").inputs == ["submitted", "suffix"]
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "after_intake"
    edited = edit_document_graph(xml, graph, "synthetic")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    result = ET.fromstring(edited)
    association = result.find(f".//{{{BPMN}}}dataOutputAssociation[@id='return_receipt']")
    assert [source.text for source in association.findall(f"{{{BPMN}}}sourceRef")] == ["call_receipt", "call_appendix"]
    assert [item.get("id") for item in association.findall(f"{{{BPMN}}}assignment")] == ["punctuate", "add_priority"]


def test_alternate_sets_preserve_order_optional_ports_and_rules_across_graph_edits():
    xml = alternate_source()
    graph = compile_bpmn(xml)
    call = graph.node("handover").call_data
    assert call is not None
    interface = call.specification
    assert [group.name for group in interface.input_sets] == ["Primary", "Secondary"]
    assert interface.input_sets[0].optional == ["call_note"]
    assert interface.output_sets[1].opposite_refs == ["call_secondary"]
    assert interface.matches(compile_bpmn(ALTERNATE_CHILD).io_specification)
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "start_call"
    assert compile_bpmn(edit_document_graph(xml, graph, "synthetic")).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("before", "after"), [
    ("<optionalInputRefs>call_note</optionalInputRefs>", "<optionalInputRefs>call_fallback</optionalInputRefs>"),
    ("<outputSetRefs>call_accepted</outputSetRefs>", "<outputSetRefs>call_secondary</outputSetRefs>"),
])
def test_optional_ports_and_io_rules_must_reference_their_sets(before, after):
    with pytest.raises(ValueError, match="Invalid BPMN interface set references"):
        compile_bpmn(alternate_source().replace(before, after))


@pytest.mark.asyncio
@pytest.mark.parametrize(("keys", "selected", "catch", "result_name"), [
    (["submitted", "alternate", "comment"], 0, "accept", "receipt"),
    (["submitted"], 0, "accept", "receipt"),
    (["alternate"], 1, "reject", "rejection"),
])
async def test_call_uses_first_ready_input_set_and_returns_only_produced_ports(db, native, keys, selected, catch, result_name):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic alternative request",
        xml=alternate_source(), imports={CHILD_PATH: ALTERNATE_CHILD}, location=MAIN_PATH)
    owner_id = owner.id
    values = {key: {"type": "string", "value": key.title()} for key in keys}
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=record.code, input_data=values)
    await process_service.process_start_jobs(engine_code="galaris")
    children = select(ProcessRun).where(ProcessRun.parent_run_id == launched.run_id)
    for _ in range(10):
        await tick_run(db, launched.run_id)
        child = await db.scalar(children)
        if child is not None:
            break
    else:
        pytest.fail("The runnable BPMN set did not admit the child")
    chosen_inputs = {"ticket": values["submitted"]} if selected == 0 else {"fallback": values["alternate"]}
    if "comment" in values:
        chosen_inputs["note"] = values["comment"]
    assert child.input == chosen_inputs
    assert child.launch_snapshot["bpmn_input_set"] == selected
    child_id = child.id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, child_id, catch)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    reply = {"type": "string", "value": "Decision"}
    await emit(db, owner_id, EMITTER, reply)
    parent = await complete_tree(db, launched.run_id)
    assert parent.status == "success", parent.error_message
    assert parent.output == {"returned": reply}
    assert (await db.scalars(children)).one().output == {result_name: reply}


@pytest.mark.asyncio
async def test_call_waits_when_no_input_set_is_ready(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic unavailable request",
        xml=alternate_source(), imports={CHILD_PATH: ALTERNATE_CHILD}, location=MAIN_PATH)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={
        "comment": {"type": "string", "value": "Optional data only"}})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, launched.run_id, "handover")
    assert await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == launched.run_id)) is None


@pytest.mark.asyncio
async def test_callable_output_set_is_checked_against_admitted_input_set(db, native):
    owner, _ = native
    target = ALTERNATE_CHILD.replace("boolean(/data/variable[@name='ticket'])", "true()")
    record = await create(actor_agent_id=owner.id, title="Synthetic mismatched output",
        xml=alternate_source(), imports={CHILD_PATH: target}, location=MAIN_PATH)
    source = {"type": "string", "value": "Alternative"}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"alternate": source})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(10):
        await tick_run(db, launched.run_id)
        child = await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == launched.run_id))
        if child is not None:
            break
    else:
        failed = await db.get(ProcessRun, launched.run_id)
        pytest.fail(f"The alternative call did not start: {failed.error_message}")
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, child.id, "accept")
    await emit(db, owner.id, EMITTER, {"type": "string", "value": "Incompatible decision"})
    parent = await complete_tree(db, launched.run_id)
    assert parent.status == "error" and "does not match a BPMN output set" in parent.error_message
    assert parent.data == {"alternate": source}


@pytest.mark.parametrize(("original", "replacement", "error"), [
    ('id="make_ticket"', 'id="make_ticket" language="urn:synthetic:unsupported"', "formal XPath transformation"),
    ('<sourceRef>call_appendix</sourceRef>', '<sourceRef>main_submitted</sourceRef>', "sources must be activity outputs"),
    ('<targetRef>call_ticket</targetRef>', '<targetRef>call_ticket</targetRef><targetRef>call_priority</targetRef>',
        "invalid BPMN Call Activity data association"),
])
def test_call_mapping_rejects_invalid_expression_languages_and_references(original, replacement, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(transformed_source().replace(original, replacement))


@pytest.mark.asyncio
@pytest.mark.parametrize("writable", [True, False])
async def test_call_mappings_wait_for_sources_and_integrate_ordered_assignments_atomically(db, native, writable):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic transformed confirmation",
        xml=transformed_source(writable=writable), imports={CHILD_PATH: TRANSFORMED_CHILD}, location=MAIN_PATH)
    owner_id = owner.id
    suffix = {"type": "int", "value": 7}
    response = await process_service.start_process(agent_id=owner_id, workflow_id=record.code, input_data={"suffix": suffix})
    root = response.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, root, "handover")
    await armed(db, root, "intake")
    children = select(ProcessRun).where(ProcessRun.parent_run_id == root)
    assert await db.scalar(children) is None
    request = {"type": "string", "value": "Ticket"}
    await emit(db, owner_id, EMITTER.replace(LIBRARY, PACKAGE).replace("Confirmation", "Submission"), request)
    for _ in range(10):
        await tick_run(db, root)
        child = await db.scalar(children)
        if child is not None:
            break
    else:
        pytest.fail("The Call Activity did not evaluate its input associations")
    assert child.input == {"ticket": {"type": "string", "value": "Ticket-7"},
        "priority": {"type": "string", "value": "standard"}}
    child_id = child.id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, child_id, "confirm")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    receipt = {"type": "string", "value": "Payment"}
    await emit(db, owner_id, EMITTER, receipt)
    await armed(db, child_id, "supplement")
    await emit(db, owner_id, EMITTER.replace("Confirmation", "Supplement"), {"type": "string", "value": "accepted"})
    outcome = await complete_tree(db, root)
    if writable:
        assert outcome.status == "success", outcome.error_message
        assert outcome.output == {"trace": receipt, "returned": {"type": "string", "value": "Payment accepted! standard"}}
    else:
        assert outcome.status == "error" and "must select an element of the association target" in outcome.error_message
        assert outcome.data == {"suffix": suffix, "submitted": request}


@pytest.mark.asyncio
@pytest.mark.parametrize("starts_with_data", [False, True])
async def test_call_transfers_input_and_output_by_port_name_across_restart(db, native, starts_with_data):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic confirmation call",
        xml=source_xml(starts_with_data=starts_with_data), imports={CHILD_PATH: CHILD}, location=MAIN_PATH)
    owner_id = owner.id
    request = {"type": "string", "value": "Synthetic ticket"}
    response = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
        input_data={"submitted": request} if starts_with_data else {})
    root = response.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    children = select(ProcessRun).where(ProcessRun.parent_run_id == root)
    if not starts_with_data:
        await armed(db, root, "handover")
        await armed(db, root, "intake")
        assert await db.scalar(children) is None
        await emit(db, owner_id, EMITTER.replace(LIBRARY, PACKAGE).replace("Confirmation", "Submission"), request)
    for _ in range(10):
        await tick_run(db, root)
        child = await db.scalar(children)
        if child is not None:
            break
    else:
        pytest.fail("The Call Activity did not pass its declared input")
    assert child.input == {"ticket": request}
    child_id = child.id
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, child_id, "confirm")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    receipt = {"type": "string", "value": "Synthetic confirmation"}
    await emit(db, owner_id, EMITTER, receipt)
    outcome = await complete_tree(db, root)
    assert outcome.status == "success", outcome.error_message
    assert outcome.output == {"returned": receipt}
    assert outcome.data == {"submitted": request, "returned": receipt}
    assert (await db.scalars(children)).one().output == {"receipt": receipt}
    call = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == root, ProcessNodeRun.node_key == "handover"))
    assert call.output == {"returned": receipt}


@pytest.mark.asyncio
@pytest.mark.parametrize(("before", "after"), [
    ('name="ticket"', 'name="unknown"'),
    ('inputSet name="Input"', 'inputSet name="Different"'),
    ('structureRef="xs:string"', 'structureRef="xs:integer"'),
])
async def test_incompatible_callable_interface_fails_before_admission(db, native, before, after):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic mismatched call",
        xml=source_xml(), imports={CHILD_PATH: CHILD.replace(before, after)}, location=MAIN_PATH)
    response = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={"submitted": {"type": "string", "value": "Synthetic ticket"}})
    result = await complete_tree(db, response.run_id)
    assert result.status == "error" and "I/O specification does not match" in result.error_message
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == response.run_id)) is None


@pytest.mark.asyncio
async def test_missing_callable_output_does_not_write_any_result_in_the_caller(db, native):
    owner, _ = native
    child = definition(LIBRARY, TEXT + f"""<process id="Child" isExecutable="true">
      {interface("child", ["ticket"], ["receipt"])}
      <startEvent id="open"/><endEvent id="closed"/>
      <sequenceFlow id="complete" sourceRef="open" targetRef="closed"/>
    </process>""", prefixes='xmlns:xs="http://www.w3.org/2001/XMLSchema"')
    record = await create(actor_agent_id=owner.id, title="Synthetic missing confirmation",
        xml=source_xml(), imports={CHILD_PATH: child}, location=MAIN_PATH)
    value = {"type": "string", "value": "Synthetic ticket"}
    response = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"submitted": value})
    result = await complete_tree(db, response.run_id)
    assert result.status == "error" and "did not produce BPMN output receipt" in result.error_message
    assert result.data == {"submitted": value}
