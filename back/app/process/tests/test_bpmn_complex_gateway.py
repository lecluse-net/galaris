from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest

from app.process import native_engine, process_service, registry
from app.process.bpmn import (
    BPMN, DI, XPATH, ComplexGateway, ConditionalGateway, ExclusiveGateway, Flow, Node, Synchronization, Workflow,
    compile_bpmn, to_bpmn,
)
from app.process.bpmn_document import edit_document_graph
from app.process.native_runs import inspect_run

from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import armed, launch


def synchronization_workflow(mode, *, minimum=None, duplicate=False, bypass=False):
    synchronization = Synchronization(mode=mode, minimum=minimum)
    sync = Node(id="join", kind=synchronization.gateway_kind, synchronization=synchronization,
        inclusive_gateway=ConditionalGateway() if mode == "active" else None,
        complex_gateway=ComplexGateway() if synchronization.gateway_kind == "complex" else None)
    nodes = [Node(id="start", kind="start"), Node(id="first", kind="event_none"),
        Node(id="second", kind="timer", config={"delay_seconds": 4}),
        Node(id="third", kind="timer", config={"delay_seconds": 10}), sync,
        Node(id="work", kind="task", config={"prompt": "Handle a synthetic ticket"}), Node(id="done", kind="end")]
    edges = [("start", "first"), ("start", "second"), ("start", "third"), ("first", "join"),
        ("second", "join"), ("join", "work"), ("work", "done")]
    if duplicate:
        nodes.append(Node(id="extra", kind="event_none"))
        edges.extend([("start", "extra"), ("extra", "first")])
    if bypass:
        nodes.extend([Node(id="route", kind="if", exclusive_gateway=ExclusiveGateway(default_flow="skip")),
            Node(id="skipped", kind="end")])
        edges.append(("third", "route"))
        routing = [Flow(id="skip", source="route", target="skipped"),
            Flow(id="third_join", source="route", target="join", condition="false()")]
    else:
        edges.append(("third", "join"))
        routing = []
    if mode == "predecessors":
        # Both outputs of first arrive. Only one of the two paths from route arrives.
        routing.append(Flow(id="first_again", source="first", target="join"))
        edges.remove(("third", "join"))
        nodes.append(Node(id="route", kind="if", exclusive_gateway=ExclusiveGateway(default_flow="fallback")))
        edges.append(("third", "route"))
        routing.extend([Flow(id="fallback", source="route", target="join"),
            Flow(id="alternative", source="route", target="join", condition="false()")])
    return Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=nodes,
        flows=[Flow(id=f"{source}_{target}", source=source, target=target) for source, target in edges] + routing)


@pytest.mark.parametrize("mode,minimum,tag", [("all", None, "parallelGateway"), ("active", None, "inclusiveGateway"),
    ("minimum", 1, "complexGateway"), ("minimum", 2, "complexGateway"),
    ("predecessors", 1, "complexGateway"), ("predecessors", 2, "complexGateway"), ("predecessors", None, "complexGateway")])
def test_synchronization_round_trips_its_setting_and_standard_bpmn(mode, minimum, tag):
    graph = synchronization_workflow(mode, minimum=minimum)
    xml = to_bpmn(graph)
    process = ET.fromstring(xml).find(f"{{{BPMN}}}process")
    assert process is not None
    gateway = process.find(f"{{{BPMN}}}{tag}[@id='join']")
    assert gateway is not None
    assert gateway.get("gatewayDirection") == "Converging"
    assert compile_bpmn(xml).node("join").synchronization == graph.node("join").synchronization
    if mode == "predecessors":
        assert gateway.findtext(f"{{{BPMN}}}activationCondition") == (
            "number($alternative > 0 or $fallback > 0) + number($first_again > 0 or $first_join > 0)"
            f" + number($second_join > 0) >= {minimum or 3}")
        graph.node("join").synchronization = Synchronization(mode=mode, minimum=4)
        with pytest.raises(ValueError, match="minimum"):
            to_bpmn(graph)
    elif mode == "minimum":
        assert gateway.findtext(f"{{{BPMN}}}activationCondition") == (
            f"number($first_join > 0) + number($second_join > 0) + number($third_join > 0) >= {minimum}")
        assert compile_bpmn(xml).outgoing("join")[0].condition is None
        graph.node("join").synchronization = Synchronization(mode="minimum", minimum=4)
        with pytest.raises(ValueError, match="minimum within the number of incoming links"):
            to_bpmn(graph)


def test_one_predecessor_is_a_valid_synchronization():
    graph = Workflow(nodes=[Node(id="start", kind="start"), Node(id="join", kind="complex",
        synchronization=Synchronization(mode="predecessors"), complex_gateway=ComplexGateway()), Node(id="end", kind="end")],
        flows=[Flow(id="arrival", source="start", target="join"), Flow(id="continuation", source="join", target="end")])
    assert compile_bpmn(to_bpmn(graph)).node("join").synchronization == graph.node("join").synchronization


@pytest.mark.asyncio
@pytest.mark.parametrize("mode,minimum,bypass,duplicate", [
    ("all", None, False, False), ("active", None, True, False), ("minimum", 1, False, False), ("minimum", 2, False, True),
    ("predecessors", 1, False, False), ("predecessors", 2, False, False), ("predecessors", None, False, False),
])
async def test_synchronization_starts_the_destination_once_at_the_configured_point(
    db, native, monkeypatch, mode, minimum, bypass, duplicate,
):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = synchronization_workflow(mode, minimum=minimum, bypass=bypass, duplicate=duplicate)
    run_id = await launch(owner, graph)
    await armed(db, run_id, "third")
    for _ in range(8):
        await tick_run(db, run_id)
    initial = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in initial["nodes"] if node["node_key"] == "work"] == (
        ["success"] if minimum == 1 else [])

    clock += timedelta(seconds=5)
    for _ in range(8):
        await tick_run(db, run_id)
    second = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in second["nodes"] if node["node_key"] == "work"] == (
        ["success"] if minimum is not None else [])

    registry.register(native_engine.NativeProcessEngine())
    clock += timedelta(seconds=6)
    assert (await finish_run(db, run_id)).status == "success"
    final = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in final["nodes"] if node["node_key"] == "work"] == ["success"]


def complex_xml(*, bypass=False, reset_output=True, activation="$first + $second + $late >= 2"):
    late_source = "route" if bypass else "timer"
    route = """<exclusiveGateway id="route" default="bypass"/>
      <endEvent id="other_end"/>
      <sequenceFlow id="choose" sourceRef="timer" targetRef="route"/>
      <sequenceFlow id="bypass" sourceRef="route" targetRef="other_end"/>""" if bypass else ""
    late_condition = "<conditionExpression>false()</conditionExpression>" if bypass else ""
    reset = """<endEvent id="reset_end"/>
      <sequenceFlow id="reset" sourceRef="join" targetRef="reset_end">
        <conditionExpression>not($waitingForStart)</conditionExpression>
      </sequenceFlow>""" if reset_output else ""
    condition = (f'<activationCondition id="quorum" xsi:type="bpmn:tFormalExpression">{activation}</activationCondition>'
        if activation is not None else "")
    return f"""<definitions xmlns="{BPMN}" xmlns:bpmn="{BPMN}"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" targetNamespace="urn:test:complex">
      <process id="race" isExecutable="true">
        <startEvent id="start"/>
        <parallelGateway id="split"/>
        <intermediateThrowEvent id="immediate"/>
        <intermediateCatchEvent id="timer">
          <timerEventDefinition><timeDuration>PT10S</timeDuration></timerEventDefinition>
        </intermediateCatchEvent>
        {route}
        <complexGateway id="join">{condition}</complexGateway>
        <endEvent id="start_end"/>
        {reset}
        <sequenceFlow id="enter" sourceRef="start" targetRef="split"/>
        <sequenceFlow id="first" sourceRef="split" targetRef="join"/>
        <sequenceFlow id="advance" sourceRef="split" targetRef="immediate"/>
        <sequenceFlow id="second" sourceRef="immediate" targetRef="join"/>
        <sequenceFlow id="wait" sourceRef="split" targetRef="timer"/>
        <sequenceFlow id="late" sourceRef="{late_source}" targetRef="join">{late_condition}</sequenceFlow>
        <sequenceFlow id="activated" sourceRef="join" targetRef="start_end">
          <conditionExpression>$waitingForStart</conditionExpression>
        </sequenceFlow>
      </process>
    </definitions>"""


@pytest.mark.parametrize("activation", ["$first + $second + $late >= 2", None])
def test_complex_gateway_round_trip_preserves_its_activation_expression(activation):
    graph = compile_bpmn(complex_xml(activation=activation))
    exported = to_bpmn(graph)
    document = ET.fromstring(exported)
    gateway = next(document.iter(f"{{{BPMN}}}complexGateway"))
    assert gateway.get("gatewayDirection") == "Mixed"
    expression = gateway.find(f"{{{BPMN}}}activationCondition")
    if activation is not None:
        assert expression is not None
        assert expression.text == activation
        assert expression.get("id") == "quorum"
        assert expression.get("language") == XPATH
    else:
        assert expression is None
    assert any(shape.get("bpmnElement") == "join" for shape in document.iter(f"{{{DI}}}BPMNShape"))
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


def test_editing_a_complex_gateway_preserves_the_condition_id_in_a_collaboration():
    xml = complex_xml().replace('</definitions>', '''
      <collaboration id="participants"><participant id="case" processRef="race"/></collaboration>
      </definitions>''')
    graph = compile_bpmn(xml)
    graph.node("join").x = 200
    edited = edit_document_graph(xml, graph, "complex-edit")
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    root = ET.fromstring(edited)
    assert root.find(f"{{{BPMN}}}collaboration/{{{BPMN}}}participant").get("processRef") == "race"


@pytest.mark.asyncio
@pytest.mark.parametrize("bypass,reset_output,nested", [
    (False, True, False), (True, True, False), (False, False, False), (True, False, False),
    (False, False, True), (True, True, True),
])
async def test_complex_gateway_resets_after_the_live_path_resolves(db, native, monkeypatch, bypass, reset_output, nested):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = complex_xml(bypass=bypass, reset_output=reset_output)
    if nested:
        xml = xml.replace('<process id="race" isExecutable="true">',
            '<process id="race" isExecutable="true"><startEvent id="parent_start"/><subProcess id="scope">')
        xml = xml.replace('</process>', '''</subProcess><endEvent id="completed"/>
          <sequenceFlow id="enter_scope" sourceRef="parent_start" targetRef="scope"/>
          <sequenceFlow id="leave_scope" sourceRef="scope" targetRef="completed"/>
          </process>''')
    run_id = await launch(owner, compile_bpmn(xml))
    await armed(db, run_id, "timer")
    for _ in range(8):
        run = await process_service.refresh_run(run_id)
    assert run.status == "running"
    before = await inspect_run(run_id, owner.id)
    assert [node["node_key"] for node in before["nodes"] if node["node_key"].endswith("_end")] == ["start_end"]

    registry.register(native_engine.NativeProcessEngine())
    clock += timedelta(seconds=11)
    assert (await finish_run(db, run_id)).status == "success"
    final = await inspect_run(run_id, owner.id)
    ends = [node["node_key"] for node in final["nodes"] if node["node_key"].endswith("_end") and node["status"] == "success"]
    assert sorted(ends) == sorted(["start_end", *(["reset_end"] if reset_output else []), *(["other_end"] if bypass else [])])
    if nested:
        assert final["node_statuses"]["completed"] == "success"


@pytest.mark.asyncio
@pytest.mark.parametrize("threshold", [1, 2])
async def test_complex_gateway_counts_every_token_and_consumes_one_per_input(db, native, monkeypatch, threshold):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = complex_xml(reset_output=False, activation=f"$first >= {threshold}").replace(
        '<intermediateThrowEvent id="immediate"/>', '<intermediateThrowEvent id="immediate"/><exclusiveGateway id="merge"/>').replace(
        '<sequenceFlow id="first" sourceRef="split" targetRef="join"/>',
        '<sequenceFlow id="both" sourceRef="split" targetRef="merge"/><sequenceFlow id="first" sourceRef="merge" targetRef="join"/>').replace(
        '<sequenceFlow id="second" sourceRef="immediate" targetRef="join"/>',
        '<sequenceFlow id="second" sourceRef="immediate" targetRef="merge"/>')
    run_id = await launch(owner, compile_bpmn(xml))
    await armed(db, run_id, "timer")
    for _ in range(10):
        await process_service.refresh_run(run_id)
    before = await inspect_run(run_id, owner.id)
    assert sum(node["node_key"] == "start_end" for node in before["nodes"]) == 1
    registry.register(native_engine.NativeProcessEngine())
    clock += timedelta(seconds=11)
    if threshold == 1:
        assert (await finish_run(db, run_id)).status == "success"
    else:
        for _ in range(10):
            run = await process_service.refresh_run(run_id)
        assert run.status == "running"
    after = await inspect_run(run_id, owner.id)
    assert sum(node["node_key"] == "start_end" for node in after["nodes"]) == (2 if threshold == 1 else 1)
    assert sum(node["node_key"] == "join" and node["status"] == "waiting" for node in after["nodes"]) == (0 if threshold == 1 else 1)


@pytest.mark.asyncio
async def test_complex_gateway_reset_can_follow_a_path_that_can_also_reach_an_occupied_input(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = complex_xml(bypass=True).replace('<exclusiveGateway id="route"', '<exclusiveGateway id="merge"/><exclusiveGateway id="route"').replace(
        '<sequenceFlow id="first" sourceRef="split" targetRef="join"/>',
        '''<sequenceFlow id="early" sourceRef="split" targetRef="merge"/>
          <sequenceFlow id="alternative" sourceRef="route" targetRef="merge"><conditionExpression>false()</conditionExpression></sequenceFlow>
          <sequenceFlow id="first" sourceRef="merge" targetRef="join"/>''')
    run_id = await launch(owner, compile_bpmn(xml))
    await armed(db, run_id, "timer")
    for _ in range(10):
        run = await process_service.refresh_run(run_id)
    before = await inspect_run(run_id, owner.id)
    assert run.status == "running"
    assert before["node_statuses"]["start_end"] == before["node_statuses"]["reset_end"] == "success"
    clock += timedelta(seconds=11)
    assert (await finish_run(db, run_id)).status == "success"


@pytest.mark.asyncio
@pytest.mark.parametrize("default", [True, False])
async def test_complex_gateway_routes_an_activation_with_no_matching_condition(db, native, monkeypatch, default):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = complex_xml(reset_output=False, activation=None).replace(
        "<conditionExpression>$waitingForStart</conditionExpression>", "<conditionExpression>false()</conditionExpression>")
    if default:
        xml = xml.replace('<complexGateway id="join">', '<complexGateway id="join" default="activated">')
    run_id = await launch(owner, compile_bpmn(xml))
    if not default:
        run = await finish_run(db, run_id)
        assert run.status == "error"
        assert "no complex gateway condition matched" in run.error_message
    else:
        await armed(db, run_id, "timer")
        for _ in range(6):
            await process_service.refresh_run(run_id)
        snapshot = await inspect_run(run_id, owner.id)
        assert snapshot["node_statuses"]["start_end"] == "success"
        clock += timedelta(seconds=11)
        assert (await finish_run(db, run_id)).status == "success"
        final = await inspect_run(run_id, owner.id)
        assert sum(node["node_key"] == "start_end" and node["status"] == "success" for node in final["nodes"]) == 2
