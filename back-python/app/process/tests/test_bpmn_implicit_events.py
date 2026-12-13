from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, compile_bpmn, to_bpmn
from app.process.models import ProcessRunEvent
from app.process.native_runs import inspect_run

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def process_xml(elements: str) -> str:
    return f"""<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:implicit-events">
      <process id="dispatch" isExecutable="true">{elements}</process>
    </definitions>"""


PARALLEL_PATHS = """
    <subProcess id="fast"/>
    <subProcess id="slow">
      <startEvent id="enter"/>
      <intermediateCatchEvent id="deadline">
        <timerEventDefinition><timeDuration>PT30S</timeDuration></timerEventDefinition>
      </intermediateCatchEvent>
      <endEvent id="leave"/>
      <sequenceFlow id="begin_wait" sourceRef="enter" targetRef="deadline"/>
      <sequenceFlow id="complete_wait" sourceRef="deadline" targetRef="leave"/>
    </subProcess>
"""


def test_implicit_boundaries_remain_absent_after_round_trip():
    graph = compile_bpmn(process_xml(PARALLEL_PATHS))
    exported = to_bpmn(graph)
    process = ET.fromstring(exported).find(f"{{{BPMN}}}process")
    assert process is not None
    assert process.findall(f"{{{BPMN}}}startEvent") == []
    assert process.findall(f"{{{BPMN}}}endEvent") == []
    assert [node.get("id") for node in process.findall(f"{{{BPMN}}}subProcess")] == ["fast", "slow"]
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("elements", "message"), [
    ('<startEvent id="start"/>', "Start Event requires at least one End Event"),
    ('<subProcess id="first"/><endEvent id="end"/>'
     '<sequenceFlow id="finish" sourceRef="first" targetRef="end"/>', "End Event requires at least one Start Event"),
    ('<startEvent id="start"/><endEvent id="end"/><endEvent id="disconnected"/>'
     '<sequenceFlow id="finish" sourceRef="start" targetRef="end"/>', "Every node must be reachable from the start"),
])
def test_implicit_boundaries_respect_explicit_event_constraints(elements, message):
    with pytest.raises(ValueError, match=message):
        compile_bpmn(process_xml(elements))


@pytest.mark.asyncio
async def test_implicit_paths_start_together_and_wait_for_the_last_branch_after_restart(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    at = datetime(2025, 6, 20, tzinfo=timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: at)
    run_id = await launch(owner, compile_bpmn(process_xml(PARALLEL_PATHS)))
    await armed(db, run_id, "deadline")
    waiting = await inspect_run(run_id, owner_id)
    assert waiting["status"] != "success"
    assert waiting["node_statuses"]["fast"] == "success"
    assert waiting["node_statuses"]["slow"] == "waiting"

    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    at += timedelta(seconds=31)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    assert result.output == {}
    finished = await inspect_run(run_id, owner_id)
    assert sorted(node["node_key"] for node in finished["nodes"]) == ["deadline", "enter", "fast", "leave", "slow"]


@pytest.mark.asyncio
async def test_root_timer_handler_remains_armed_after_the_first_implicit_path_ends(db, native, monkeypatch):
    owner, _ = native
    at = datetime(2025, 6, 20, tzinfo=timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: at)
    graph = compile_bpmn(process_xml(PARALLEL_PATHS + """
        <subProcess id="interrupt" triggeredByEvent="true">
            <startEvent id="timer">
                <timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition>
            </startEvent>
            <endEvent id="handled"/>
            <sequenceFlow id="handle" sourceRef="timer" targetRef="handled"/>
        </subProcess>
    """))
    run_id = await launch(owner, graph)
    await armed(db, run_id, "deadline")
    assert (await inspect_run(run_id, owner.id))["node_statuses"]["fast"] == "success"
    at += timedelta(seconds=6)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    finished = await inspect_run(run_id, owner.id)
    assert finished["node_statuses"]["handled"] == "success"
    assert "leave" not in finished["node_statuses"]


@pytest.mark.asyncio
@pytest.mark.parametrize("terminal", ["exclusiveGateway", "parallelGateway", "inclusiveGateway"])
async def test_implicit_starts_can_reach_a_terminal_merge(db, native, terminal):
    owner, _ = native
    graph = compile_bpmn(process_xml(f"""
        <subProcess id="left"/><subProcess id="right"/><{terminal} id="settle"/>
        <sequenceFlow id="left_path" sourceRef="left" targetRef="settle"/>
        <sequenceFlow id="right_path" sourceRef="right" targetRef="settle"/>
    """))
    run_id = await launch(owner, graph)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    merged = list(await db.scalars(select(ProcessRunEvent.id).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type == "node.completed", ProcessRunEvent.payload["node"].astext == "settle")))
    assert len(merged) == (1 if terminal in {"parallelGateway", "inclusiveGateway"} else 2)


@pytest.mark.asyncio
async def test_empty_process_completes_without_creating_synthetic_occurrences(db, native):
    owner, _ = native
    run_id = await launch(owner, compile_bpmn(process_xml("")))
    assert (await finish_run(db, run_id)).status == "success"
    assert (await inspect_run(run_id, owner.id))["nodes"] == []


@pytest.mark.asyncio
@pytest.mark.parametrize("characteristics", [
    '<standardLoopCharacteristics testBefore="false" loopMaximum="2">'
    '<loopCondition>true()</loopCondition></standardLoopCharacteristics>',
    '<multiInstanceLoopCharacteristics isSequential="true">'
    '<loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>',
    '<multiInstanceLoopCharacteristics isSequential="false">'
    '<loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>',
])
async def test_repeating_subprocess_admits_every_implicit_entry_once_per_iteration(db, native, characteristics):
    owner, _ = native
    graph = compile_bpmn(process_xml(f"""
        <subProcess id="repeat">{characteristics}<subProcess id="left"/><subProcess id="right"/></subProcess>
    """))
    run_id = await launch(owner, graph)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    nodes = (await inspect_run(run_id, owner.id))["nodes"]
    assert sorted(node["node_key"] for node in nodes if node["status"] == "success") == ["left", "left", "repeat", "right", "right"]
