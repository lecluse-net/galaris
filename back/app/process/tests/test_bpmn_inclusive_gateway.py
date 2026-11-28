from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, DC, DI, XPATH, compile_bpmn, to_bpmn
from app.process.native_runs import inspect_run

from .test_bpmn_exclusive_gateway import decision_xml
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def inclusive_decision(first, second, *, default):
    return decision_xml(first, second, default=default).replace("exclusiveGateway", "inclusiveGateway")


def test_inclusive_gateway_exports_a_bpmn_shape_with_an_explicit_default():
    graph = compile_bpmn(inclusive_decision("true()", "false()", default=True))
    exported = to_bpmn(graph)
    root = ET.fromstring(exported)
    gateway = next(root.iter(f"{{{BPMN}}}inclusiveGateway"))
    assert gateway.attrib["default"] == "fallback"
    assert gateway.attrib["gatewayDirection"] == "Diverging"
    shape = next(item for item in root.iter(f"{{{DI}}}BPMNShape") if item.get("bpmnElement") == "decision")
    bounds = shape.find(f"{{{DC}}}Bounds")
    assert bounds.get("width") == bounds.get("height")
    assert shape.get("isMarkerVisible") is None  # The inclusive circle is part of the symbol.
    assert [item.get("language") for item in root.iter(f"{{{BPMN}}}conditionExpression")] == [XPATH, XPATH]
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize("first, second, default, expected", [
    ("true()", "true()", True, {"first_end", "second_end"}),
    ("false()", "true()", True, {"second_end"}),
    ("false()", "false()", True, {"fallback_end"}),
    ("false()", "false()", False, set()),
    ("true()", "$missing", True, set()),
])
async def test_inclusive_decision_evaluates_every_condition_before_opening_paths(db, native, first, second, default, expected):
    owner, _ = native
    run_id = await launch(owner, compile_bpmn(inclusive_decision(first, second, default=default)))
    run = await finish_run(db, run_id)
    inspection = await inspect_run(run_id, owner.id)
    assert {node["node_key"] for node in inspection["nodes"] if node["node_key"].endswith("_end")} == expected
    assert run.status == ("success" if expected else "error")


def merge_xml(*, alternative_to_occupied_input, mixed=False, bypass=False):
    # Initially only "occupied" has a token. The waiting timer can always reach
    # "empty". In one case it can also reach "occupied" without visiting "join".
    alternate_target = "finish_elsewhere" if bypass else "first_merge"
    route = f"""<exclusiveGateway id="route" default="alternate" gatewayDirection="Diverging"/>
      <sequenceFlow id="approach_route" sourceRef="timer" targetRef="route"/>
      <sequenceFlow id="alternate" sourceRef="route" targetRef="{alternate_target}"/>""" if alternative_to_occupied_input or bypass else ""
    first_merge = '<exclusiveGateway id="first_merge" gatewayDirection="Converging"/>' if alternative_to_occupied_input else ""
    occupied_source = "first_merge" if alternative_to_occupied_input else "split"
    first = '<sequenceFlow id="direct" sourceRef="split" targetRef="first_merge"/>' if alternative_to_occupied_input else ""
    empty_source = "route" if route else "timer"
    true = '<conditionExpression xsi:type="bpmn:tFormalExpression">true()</conditionExpression>'
    empty_condition = true.replace("true()", "false()") if bypass else true if route else ""
    bypass_end = '<endEvent id="finish_elsewhere"/>' if bypass else ""
    second_end = '<endEvent id="audit"/>' if mixed else ""
    extra = f'<sequenceFlow id="audit_flow" sourceRef="join" targetRef="audit">{true}</sequenceFlow>' if mixed else ""
    direction = "Mixed" if mixed else "Converging"
    return f"""<definitions xmlns="{BPMN}" xmlns:bpmn="{BPMN}" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        targetNamespace="urn:synthetic:inclusive-merge">
      <process id="test_join" isExecutable="true">
        <startEvent id="start"/>
        <parallelGateway id="split" gatewayDirection="Diverging"/>
        <intermediateCatchEvent id="timer">
          <timerEventDefinition><timeDuration>PT10S</timeDuration></timerEventDefinition>
        </intermediateCatchEvent>
        {first_merge}
        {route}
        <inclusiveGateway id="join" gatewayDirection="{direction}"/>
        <endEvent id="done"/>
        {bypass_end}
        {second_end}
        <sequenceFlow id="enter" sourceRef="start" targetRef="split"/>
        {first}
        <sequenceFlow id="occupied" sourceRef="{occupied_source}" targetRef="join"/>
        <sequenceFlow id="delay" sourceRef="split" targetRef="timer"/>
        <sequenceFlow id="empty" sourceRef="{empty_source}" targetRef="join">{empty_condition}</sequenceFlow>
        <sequenceFlow id="leave" sourceRef="join" targetRef="done">{true if mixed else ""}</sequenceFlow>
        {extra}
      </process>
    </definitions>"""


@pytest.mark.asyncio
@pytest.mark.parametrize("alternative, typed, mixed, bypass", [
    (False, False, False, False), (True, False, False, False), (True, True, True, False), (False, True, False, True),
])
async def test_inclusive_merge_uses_live_paths_per_arriving_token_across_recovery(db, native, monkeypatch, alternative, typed, mixed, bypass):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(merge_xml(alternative_to_occupied_input=alternative, mixed=mixed, bypass=bypass))
    if typed:
        graph.schema_version = "galaris.bpmn/v2"
    run_id = await launch(owner, graph)
    await armed(db, run_id, "timer")
    for _ in range(8):
        run = await process_service.refresh_run(run_id)
    assert run.status == "running"
    before = await inspect_run(run_id, owner.id)
    assert sum(node["node_key"] == "done" and node["status"] == "success" for node in before["nodes"]) == int(alternative)
    registry.register(native_engine.NativeProcessEngine())
    clock += timedelta(seconds=11)
    assert (await finish_run(db, run_id)).status == "success"
    final = await inspect_run(run_id, owner.id)
    assert sum(node["node_key"] == "done" and node["status"] == "success" for node in final["nodes"]) == 1 + int(alternative)
    if mixed:
        assert sum(node["node_key"] == "audit" and node["status"] == "success" for node in final["nodes"]) == 2
    if bypass:
        assert final["node_statuses"]["finish_elsewhere"] == "success"
