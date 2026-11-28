from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, XPATH, compile_bpmn, to_bpmn
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def decision_xml(first, second, *, default, order=("first", "second"), fallback=""):
    refs = "".join(f"<outgoing>{key}</outgoing>" for key in order)
    default_attribute = ' default="fallback"' if default else ""
    default_ref = "<outgoing>fallback</outgoing>" if default else ""
    default_flow = (f'<sequenceFlow id="fallback" sourceRef="decision" targetRef="fallback_end">{fallback}</sequenceFlow>'
        if default else "")
    default_end = '<endEvent id="fallback_end"/>' if default else ""
    return f"""<definitions xmlns="{BPMN}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
      xmlns:bpmn="{BPMN}" targetNamespace="urn:synthetic:routing">
      <process id="routing" isExecutable="true">
        <startEvent id="start"/>
        <exclusiveGateway id="decision" gatewayDirection="Diverging"{default_attribute}>{refs}{default_ref}</exclusiveGateway>
        <endEvent id="first_end"/>
        <endEvent id="second_end"/>
        {default_end}
        <sequenceFlow id="enter" sourceRef="start" targetRef="decision"/>
        <sequenceFlow id="first" sourceRef="decision" targetRef="first_end">
          <conditionExpression xsi:type="bpmn:tFormalExpression">{first}</conditionExpression>
        </sequenceFlow>
        <sequenceFlow id="second" sourceRef="decision" targetRef="second_end">
          <conditionExpression xsi:type="bpmn:tFormalExpression">{second}</conditionExpression>
        </sequenceFlow>
        {default_flow}
      </process>
    </definitions>"""


def test_exclusive_gateway_keeps_declared_order_and_a_named_default_across_export():
    xml = decision_xml("true()", "true()", default=True, order=("second", "first"))
    xml = xml.replace('targetNamespace="urn:synthetic:routing"',
        'xmlns:model="urn:synthetic:routing" targetNamespace="urn:synthetic:routing"')
    graph = compile_bpmn(xml.replace("<outgoing>second</outgoing>", "<outgoing>model:second</outgoing>"))
    root = ET.fromstring(to_bpmn(graph))
    gateway = next(root.iter(f"{{{BPMN}}}exclusiveGateway"))
    assert gateway.get("default") == "fallback"
    assert [ref.text for ref in gateway.findall(f"{{{BPMN}}}outgoing")] == ["second", "first", "fallback"]
    conditions = list(root.iter(f"{{{BPMN}}}conditionExpression"))
    assert [item.get("language") for item in conditions] == [XPATH, XPATH]
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


def test_case_when_preserves_its_ports_and_uses_the_standard_bpmn_default():
    graph = compile_bpmn(decision_xml("true()", "true()", default=True, order=("second", "first")))
    graph.node("decision").config["case_when"] = ["second", "unused", "first"]
    xml = to_bpmn(graph)
    restored = compile_bpmn(xml)
    assert restored.node("decision").config["case_when"] == ["second", "unused", "first"]
    assert restored.node("decision").exclusive_gateway.default_flow == "fallback"
    assert [flow.id for flow in restored.outgoing("decision")] == ["second", "first", "fallback"]
    restored.node("decision").config["case_when"] = ["first", "second"]
    with pytest.raises(ValueError, match="declared CASE WHEN order"):
        to_bpmn(restored)


@pytest.mark.parametrize("xml, error", [
    (decision_xml("true()", "false()", default=True).replace('default="fallback"', 'default="enter"'), "default.*outgoing"),
    (decision_xml("true()", "false()", default=False).replace("<outgoing>second</outgoing>", "<outgoing>first</outgoing>"),
        "outgoing references"),
    (decision_xml("true()", "false()", default=False).replace("<outgoing>second</outgoing>", ""), "outgoing references"),
    (decision_xml("true()", "false()", default=False).replace('gatewayDirection="Diverging"', 'gatewayDirection="Mixed"'),
        "gatewayDirection Mixed"),
    (decision_xml("true()", "false()", default=False).replace('xsi:type="bpmn:tFormalExpression"',
        'xsi:type="bpmn:tFormalExpression" language="urn:synthetic:unknown"'), "XPath"),
])
def test_invalid_exclusive_routing_cannot_pass_execution_validation(xml, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(xml)


def test_an_exclusive_gateway_must_split_or_merge_the_sequence_flows():
    xml = f"""<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:gateway">
      <process id="routing" isExecutable="true">
        <startEvent id="start"/>
        <exclusiveGateway id="gateway"/>
        <endEvent id="end"/>
        <sequenceFlow id="from_start" sourceRef="start" targetRef="gateway"/>
        <sequenceFlow id="to_end" sourceRef="gateway" targetRef="end"/>
      </process>
    </definitions>"""
    with pytest.raises(ValueError, match="must split or merge"):
        compile_bpmn(xml)


@pytest.mark.asyncio
@pytest.mark.parametrize("first, second, default, order, destination", [
    ("true()", "true()", True, ("second", "first"), "second_end"),
    ("true()", "$missing", False, ("first", "second"), "first_end"),
    ("false()", "false()", True, ("first", "second"), "fallback_end"),
    ("false()", "false()", False, ("first", "second"), None),
    ("1", "true()", True, ("first", "second"), None),
])
async def test_exclusive_gateway_takes_one_ordered_flow_or_reports_routing_failure(db, native, first, second, default, order, destination):
    owner, _ = native
    graph = compile_bpmn(decision_xml(first, second, default=default, order=order,
        fallback='<conditionExpression xsi:type="bpmn:tFormalExpression">$missing</conditionExpression>'))
    run_id = await launch(owner, graph)
    run = await finish_run(db, run_id)
    inspection = await inspect_run(run_id, owner.id)
    ends = [item["node_key"] for item in inspection["nodes"] if item["node_key"].endswith("_end")]
    assert ends == ([destination] if destination else [])
    assert run.status == ("success" if destination else "error")


@pytest.mark.asyncio
@pytest.mark.parametrize(("first", "second", "destination"), [
    ("true()", "true()", "second_end"),
    ("false()", "false()", "fallback_end"),
])
async def test_case_when_executes_one_matching_branch_or_else(db, native, first, second, destination):
    owner, _ = native
    graph = compile_bpmn(decision_xml(first, second, default=True, order=("second", "first")))
    graph.node("decision").config["case_when"] = ["second", "first"]
    run_id = await launch(owner, graph)
    assert (await finish_run(db, run_id)).status == "success"
    inspection = await inspect_run(run_id, owner.id)
    assert [item["node_key"] for item in inspection["nodes"] if item["node_key"].endswith("_end")] == [destination]


@pytest.mark.asyncio
async def test_exclusive_condition_reads_the_current_typed_process_variables(db, native):
    owner, _ = native
    graph = compile_bpmn(decision_xml("($amount > 2)", "false()", default=True))
    graph.schema_version = "galaris.bpmn/v2"
    graph.variables = [Variable(name="amount", type="int", nullable=False, default={"type": "int", "value": 5})]
    run_id = await launch(owner, graph)
    assert (await finish_run(db, run_id)).status == "success"
    inspection = await inspect_run(run_id, owner.id)
    assert inspection["node_statuses"]["first_end"] == "success"
    assert inspection["node_statuses"].get("fallback_end") != "success"


MERGE = f"""<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:merge">
  <process id="routing" isExecutable="true">
    <startEvent id="start"/>
    <parallelGateway id="split" gatewayDirection="Diverging"/>
    <intermediateCatchEvent id="later">
      <timerEventDefinition><timeDuration>PT10S</timeDuration></timerEventDefinition>
    </intermediateCatchEvent>
    <exclusiveGateway id="merge" gatewayDirection="Converging"/>
    <endEvent id="done"/>
    <sequenceFlow id="enter" sourceRef="start" targetRef="split"/>
    <sequenceFlow id="early" sourceRef="split" targetRef="merge"/>
    <sequenceFlow id="wait" sourceRef="split" targetRef="later"/>
    <sequenceFlow id="late" sourceRef="later" targetRef="merge"/>
    <sequenceFlow id="leave" sourceRef="merge" targetRef="done"/>
  </process>
</definitions>"""


@pytest.mark.asyncio
@pytest.mark.parametrize("typed", [False, True])
async def test_exclusive_merge_passes_each_token_independently_across_restart(db, native, monkeypatch, typed):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(MERGE)
    if typed:
        graph.schema_version = "galaris.bpmn/v2"
    run_id = await launch(owner, graph)
    await armed(db, run_id, "later")
    for _ in range(6):
        run = await process_service.refresh_run(run_id)
    assert run.status == "running"
    inspection = await inspect_run(run_id, owner.id)
    assert [item["status"] for item in inspection["nodes"] if item["node_key"] == "done"] == ["success"]
    registry.register(native_engine.NativeProcessEngine())
    clock += timedelta(seconds=11)
    assert (await finish_run(db, run_id)).status == "success"
    inspection = await inspect_run(run_id, owner.id)
    assert [item["status"] for item in inspection["nodes"] if item["node_key"] == "done"] == ["success", "success"]
