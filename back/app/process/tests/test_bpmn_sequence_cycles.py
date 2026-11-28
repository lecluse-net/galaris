from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_native_bpmn import finish_run, native as native, tick_run
from .test_wait_events import armed, launch


CYCLE = f"""<definitions xmlns="{BPMN}" xmlns:bpmn="{BPMN}" xmlns:g="{GALARIS}"
      xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" targetNamespace="urn:synthetic:repeat">
  <process id="repeat" isExecutable="true">
    <startEvent id="start"/>
    <task id="work"><extensionElements><g:config>{{"prompt":"Count a synthetic item"}}</g:config></extensionElements></task>
    <exclusiveGateway id="check" gatewayDirection="Diverging" default="finish"/>
    <intermediateCatchEvent id="delay">
      <timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition>
    </intermediateCatchEvent>
    <endEvent id="done"/>
    <sequenceFlow id="begin" sourceRef="start" targetRef="work"/>
    <sequenceFlow id="evaluate" sourceRef="work" targetRef="check"/>
    <sequenceFlow id="continue" sourceRef="check" targetRef="delay">
      <conditionExpression xsi:type="bpmn:tFormalExpression">$total &lt; 3</conditionExpression>
    </sequenceFlow>
    <sequenceFlow id="again" sourceRef="delay" targetRef="work"/>
    <sequenceFlow id="finish" sourceRef="check" targetRef="done"/>
  </process>
</definitions>"""

LINK_CYCLE = CYCLE.replace('<sequenceFlow id="again" sourceRef="delay" targetRef="work"/>', '''
    <intermediateThrowEvent id="repeat_throw"><linkEventDefinition name="repeat"/></intermediateThrowEvent>
    <intermediateCatchEvent id="repeat_catch"><linkEventDefinition name="repeat"/></intermediateCatchEvent>
    <sequenceFlow id="send_repeat" sourceRef="delay" targetRef="repeat_throw"/>
    <sequenceFlow id="receive_repeat" sourceRef="repeat_catch" targetRef="work"/>
''')


def test_sequence_flow_cycle_round_trips_without_a_vendor_loop_marker():
    graph = compile_bpmn(CYCLE)
    xml = to_bpmn(graph)
    root = ET.fromstring(xml)
    flow = next(item for item in root.iter(f"{{{BPMN}}}sequenceFlow") if item.get("id") == "again")
    assert flow.attrib["sourceRef"] == "delay"
    assert flow.attrib["targetRef"] == "work"
    assert list(flow) == []
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize("xml", [CYCLE, LINK_CYCLE], ids=["sequence-flow", "link"])
async def test_sequence_flow_cycle_repeats_an_activity_across_wait_and_restart(db, native, monkeypatch, xml):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(xml)
    graph.schema_version = "galaris.bpmn/v2"
    graph.variables = [Variable(name="total", type="int", nullable=False, default={"type": "int", "value": 0})]
    graph.node("work").inputs = graph.node("work").outputs = ["total"]
    graph.node("done").outputs = ["total"]
    run_id = await launch(owner, graph)

    def increment(attempt):
        return {"total": {"type": "int", "value": attempt.input["total"]["value"] + 1}}

    for index in range(2):
        for _ in range(12):
            await tick_run(db, run_id, result=increment)
            active = await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run_id,
                ProcessNodeRun.node_key == "delay", ProcessNodeRun.status == "waiting"))
            if active is not None:
                break
        assert active is not None
        if index == 0:
            registry.register(native_engine.NativeProcessEngine())
        clock += timedelta(seconds=6)
    run = await finish_run(db, run_id, result=increment)
    assert run.status == "success"
    assert run.output == {"total": {"type": "int", "value": 3}}
    attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "work")))
    assert sorted(attempt.input["total"]["value"] for attempt in attempts) == [0, 1, 2]


@pytest.mark.asyncio
async def test_bpmn_activity_with_two_inputs_admits_each_token_independently(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[
        Node(id="start", kind="start"), Node(id="wait", kind="timer", config={"delay_seconds": 8}),
        Node(id="work", kind="task", config={"prompt": "Handle a synthetic ticket"}), Node(id="done", kind="end"),
    ], flows=[Flow(id="direct", source="start", target="work"), Flow(id="later", source="start", target="wait"),
        Flow(id="after_wait", source="wait", target="work"), Flow(id="finish", source="work", target="done")])
    run_id = await launch(owner, graph)
    await armed(db, run_id, "wait")
    for _ in range(8):
        await tick_run(db, run_id)
    before = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in before["nodes"] if node["node_key"] == "work"] == ["success"]
    clock += timedelta(seconds=9)
    assert (await finish_run(db, run_id)).status == "success"
    final = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in final["nodes"] if node["node_key"] == "work"] == ["success", "success"]
