from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, XPATH, XSI, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_timers import parse_cycle, parse_duration
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.values import Variable
from app.process.wait_events import activate_timer
from app.task import task_service

from .test_bpmn_event_subprocess import event_handler
from .test_bpmn_multi_instance import collection_workflow, integer
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def timer_workflow(*, interrupting=True, nested=False, delay=4, deadline=None, task=False):
    schema = "galaris.bpmn/v2"
    trigger = Node(id="timer_start", kind="start", start_event="timer", start_interrupting=interrupting,
        config={"delay_seconds": delay} if deadline is None else {"at": deadline.isoformat()})
    handler = Workflow(schema_version=schema, nodes=[trigger, Node(id="timeout_end", kind="end", outputs=["timed_out"])],
        flows=[Flow(id="on_timeout", source="timer_start", target="timeout_end")])
    work = Node(id="work", kind="task", config={"prompt": "Perform synthetic work"}) if task else Node(
        id="work", kind="timer", config={"delay_seconds": 10})
    graph = Workflow(schema_version=schema,
        nodes=[Node(id="start", kind="start"), work, Node(id="normal_end", kind="end", outputs=["completed"]),
            Node(id="timeout", kind="subprocess", event_subprocess=True, body=handler)],
        flows=[Flow(id="enter_work", source="start", target="work"), Flow(id="finish_work", source="work", target="normal_end")])
    if nested:
        graph = Workflow(schema_version=schema,
            nodes=[Node(id="outer_start", kind="start"), Node(id="activity", kind="subprocess", body=graph),
                Node(id="outer_wait", kind="timer", config={"delay_seconds": 10}),
                Node(id="outer_end", kind="end", outputs=["completed"])],
            flows=[Flow(id="enter_activity", source="outer_start", target="activity"),
                Flow(id="enter_outer_wait", source="outer_start", target="outer_wait"),
                Flow(id="finish_activity", source="activity", target="outer_end"),
                Flow(id="finish_outer_wait", source="outer_wait", target="outer_end")])
    graph.variables = [Variable(name="completed", type="int", nullable=False, default=integer(1)),
        Variable(name="timed_out", type="int", nullable=False, default=integer(2))]
    return graph


@pytest.mark.parametrize("interrupting", [True, False])
@pytest.mark.parametrize("by", ["duration", "date", "variable"])
def test_timer_start_round_trips_with_standard_xml(interrupting, by):
    graph = timer_workflow(interrupting=interrupting)
    body = graph.node("timeout").body
    start = body.node("timer_start")
    if by == "date":
        start.config = {"at": "2028-05-04T12:00:00+00:00"}
    elif by == "variable":
        graph.variables.append(Variable(name="deadline", type="datetime", nullable=False))
        start.inputs = ["deadline"]
        start.config = {"date_variable": "deadline"}
    xml = to_bpmn(graph)
    persisted = next(node for node in ET.fromstring(xml).iter(f"{{{BPMN}}}startEvent") if node.get("id") == "timer_start")
    expression = "timeDuration" if by == "duration" else "timeDate"
    assert persisted.find(f"{{{BPMN}}}timerEventDefinition/{{{BPMN}}}{expression}") is not None
    assert persisted.get("isInterrupting") == str(interrupting).lower()
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("expression", "expected"), [
    ("R3/PT2.5S", [2.5, 5, 7.5]),
    ("R3/2028-05-04T14:00:01+02:00/PT2S", [1, 3, 5]),
    ("R3/PT2S/2028-05-04T12:00:05Z", [1, 3, 5]),
    ("R3/2028-05-04T12:00:01Z/2028-05-04T12:00:03Z", [1, 3, 5]),
    ("R3/2028-05-04T11:59:58Z/PT2S", [0, 2]),
    ("R/PT2S/2028-05-04T12:00:05Z", [1, 3, 5]),
    ("R0/PT2S", []),
    ("R2/2000-01-01T00:00:00Z/PT2S", []),
])
def test_timer_cycle_uses_the_interval_and_discards_dates_before_activation(expression, expected):
    admitted = datetime(2028, 5, 4, 12, tzinfo=timezone.utc)
    cursor = parse_cycle(expression).activate(admitted)
    dates = []
    while cursor is not None:
        dates.append((cursor.due() - admitted).total_seconds())
        assert len(dates) <= len(expected)
        cursor = cursor.next()
    assert dates == expected


def test_calendar_timer_keeps_its_original_day_after_a_shorter_month():
    anchor = datetime(2028, 1, 31, 12, tzinfo=timezone.utc)
    cursor = parse_cycle("R3/P1M").activate(anchor)
    assert cursor.due() == datetime(2028, 2, 29, 12, tzinfo=timezone.utc)
    assert cursor.next().due() == datetime(2028, 3, 31, 12, tzinfo=timezone.utc)
    assert cursor.next().next().due() == datetime(2028, 4, 30, 12, tzinfo=timezone.utc)
    assert parse_duration("P1W").at(anchor, 1) == anchor + timedelta(days=7)
    assert parse_duration("PT1,5M").at(anchor, 1) == anchor + timedelta(seconds=90)
    instant = parse_cycle("R/2000-01-01T00:00:00Z/PT0.000001S").activate(anchor)
    assert instant.due() == anchor


@pytest.mark.parametrize("expression", [
    "PT5S", "R1/P", "R1/PT0S", "R1/PT1.5M1S",
    "R2/2028-05-04T12:00:00/PT2S", "R2/2028-05-04T12:00:02Z/2028-05-04T12:00:01Z",
])
def test_definition_rejects_invalid_timer_cycles(expression):
    graph = timer_workflow()
    graph.node("timeout").body.node("timer_start").config = {"time_cycle": expression}
    with pytest.raises(ValueError):
        to_bpmn(graph)


@pytest.mark.parametrize(("key", "expression", "tag"), [
    ("time_cycle", "R3/PT5S", "timeCycle"),
    ("time_duration", "P1DT2H", "timeDuration"),
    ("time_duration", "PT5S", "timeDuration"),
    ("time_duration", "PT0S", "timeDuration"),
])
def test_timer_literals_round_trip_in_bpmn_start_and_intermediate_events(key, expression, tag):
    graph = timer_workflow()
    graph.node("timeout").body.node("timer_start").config = {key: expression}
    graph.node("work").config = {key: expression}
    xml = to_bpmn(graph)
    definitions = list(ET.fromstring(xml).iter(f"{{{BPMN}}}{tag}"))
    assert [definition.text for definition in definitions] == [expression, expression]
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("mode", "expression", "seconds"), [
    ("timeDate", "$nextDeadline", 30),
    ("timeDuration", "concat('PT', $interval, 'S')", 4),
    ("timeCycle", "concat('R3/PT', $interval, 'S')", 4),
])
def test_formal_timer_round_trip_and_resolves_typed_inputs(mode, expression, seconds):
    graph = timer_workflow()
    timer = graph.node("work")
    timer.config = {"timer_expression": {"mode": mode, "expression": expression}}
    xml = to_bpmn(graph)
    definition = ET.fromstring(xml).find(f".//{{{BPMN}}}intermediateCatchEvent/{{{BPMN}}}timerEventDefinition/{{{BPMN}}}{mode}")
    assert definition.get(f"{{{XSI}}}type") == "bpmn:tFormalExpression"
    assert definition.get("language") == XPATH
    assert definition.text == expression
    compiled = compile_bpmn(xml)
    assert compiled.model_dump() == graph.model_dump()
    anchor = datetime(2028, 5, 4, 12, tzinfo=timezone.utc)
    data = {"interval": integer(4), "nextDeadline": {"type": "datetime", "value": "2028-05-04T12:00:30Z"}}
    due, cycle = activate_timer(compiled.node("work"), data, anchor, typed=True)
    assert due == anchor + timedelta(seconds=seconds)
    assert (cycle is not None) == (mode == "timeCycle")


@pytest.mark.parametrize(("expression", "error"), [("true()", "must return an ISO 8601 string"),
    ("'tomorrow'", "Expected an ISO 8601 timer duration"), ("$absent", "BPMN XPath timer expression failed")])
def test_formal_timer_rejects_invalid_runtime_results(expression, error):
    node = Node(id="dynamic", kind="timer", config={"timer_expression": {"mode": "timeDuration", "expression": expression}})
    with pytest.raises(ValueError, match=error):
        activate_timer(node, {}, datetime(2028, 5, 4, 12, tzinfo=timezone.utc))


PURE_TIMER_BPMN = f"""<definitions xmlns="{BPMN}"
    xmlns:tns="urn:synthetic:timer" targetNamespace="urn:synthetic:timer">
  <timerEventDefinition id="cycle"><timeCycle>R2/PT2S</timeCycle></timerEventDefinition>
  <process id="process" isExecutable="true">
    <startEvent id="start"/>
    <intermediateCatchEvent id="work">
      <timerEventDefinition><timeDuration>PT7S</timeDuration></timerEventDefinition>
    </intermediateCatchEvent>
    <endEvent id="end"/>
    <subProcess id="handler" triggeredByEvent="true">
      <startEvent id="timer_start" isInterrupting="false">
        <eventDefinitionRef>tns:cycle</eventDefinitionRef>
      </startEvent>
      <endEvent id="handled"/>
      <sequenceFlow id="on_cycle" sourceRef="timer_start" targetRef="handled"/>
    </subProcess>
    <sequenceFlow id="enter_work" sourceRef="start" targetRef="work"/>
    <sequenceFlow id="finish_work" sourceRef="work" targetRef="end"/>
  </process>
</definitions>"""


def test_import_accepts_formal_timer_language_inheritance_and_legacy_iso_literals():
    start = "<timeDuration>PT7S</timeDuration>"
    formal = f'<timeDuration xmlns:xsi="{XSI}" xsi:type="tFormalExpression">{{}}</timeDuration>'
    expression = "concat('PT', '7', 'S')"
    imported = PURE_TIMER_BPMN.replace(start, formal.format(expression))
    assert compile_bpmn(imported).node("work").config == {"timer_expression": {"mode": "timeDuration", "expression": expression}}
    assert compile_bpmn(PURE_TIMER_BPMN.replace(start, formal.format("PT7S"))).node("work").config == {"delay_seconds": 7}
    declared = formal.replace(' xsi:type=', f' language="{XPATH}" xsi:type=')
    explicit = compile_bpmn(PURE_TIMER_BPMN.replace(start, declared.format("PT7S")))
    assert explicit.node("work").config == {"timer_expression": {"mode": "timeDuration", "expression": "PT7S"}}
    assert compile_bpmn(to_bpmn(explicit)).model_dump() == explicit.model_dump()
    foreign = imported.replace("<definitions ", '<definitions expressionLanguage="urn:unknown:language" ', 1)
    with pytest.raises(ValueError, match="formal BPMN timer requires XPath"):
        compile_bpmn(foreign)


@pytest.mark.asyncio
async def test_pure_bpmn_import_executes_a_referenced_recurring_timer(db, native, monkeypatch):
    owner, _ = native
    begins = datetime.now(timezone.utc)
    clock = begins
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(PURE_TIMER_BPMN)
    assert graph.node("handler").body.node("timer_start").config == {"time_cycle": "R2/PT2S"}
    definition = await create(actor_agent_id=owner.id, title="Synthetic pure BPMN import", xml=PURE_TIMER_BPMN)
    assert definition.bpmn_xml == PURE_TIMER_BPMN
    execution = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    run_id = execution.run_id
    await armed(db, run_id, "work")
    clock = begins + timedelta(seconds=4)
    for _ in range(12):
        await process_service.refresh_run(run_id)
    clock = begins + timedelta(seconds=7)
    assert (await finish_run(db, run_id)).status == "success"
    inspected = await inspect_run(run_id, owner.id)
    assert [node["node_key"] for node in inspected["nodes"]].count("timer_start") == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupting", [False, True])
async def test_recurring_timer_preserves_the_cursor_and_delivers_overdue_occurrences_once(db, native, monkeypatch, interrupting):
    owner, _ = native
    owner_id = owner.id
    begins = datetime.now(timezone.utc)
    clock = begins
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    monkeypatch.setattr(process_service, "_utcnow", lambda: clock)
    graph = timer_workflow(interrupting=interrupting)
    graph.node("timeout").body.node("timer_start").config = {"time_cycle": "R3/PT2S"}
    run_id = await launch(owner, graph)
    await armed(db, run_id, "work")
    clock = begins + timedelta(seconds=2)
    assert await process_service.refresh_active_runs(engine_code="galaris") == 1
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock = begins + timedelta(seconds=8)
    for _ in range(25):
        await process_service.refresh_run(run_id)
    inspected = await inspect_run(run_id, owner_id)
    hits = [datetime.fromisoformat(node["output"]["at"]) for node in inspected["nodes"] if node["node_key"] == "timer_start"]
    expected = [begins + timedelta(seconds=n) for n in ([2] if interrupting else [2, 4, 6])]
    assert hits == expected
    assert "scope_timers" not in (await process_service.get_run(run_id)).engine_metadata["native"]
    clock = begins + timedelta(seconds=10)
    result = await finish_run(db, run_id)
    output = {"timed_out": integer(2)}
    if not interrupting:
        output["completed"] = integer(1)
    assert result.status == "success" and result.output == output


@pytest.mark.asyncio
@pytest.mark.parametrize("nested", [False, True])
async def test_completing_scope_waits_for_active_handler_without_initiating_new_ones(db, native, monkeypatch, nested):
    owner, _ = native
    begins = datetime.now(timezone.utc)
    clock = begins
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = timer_workflow(interrupting=False, nested=nested)
    scope = graph.node("activity").body if nested else graph
    scope.node("work").config = {"delay_seconds": 5}
    if nested:
        graph.node("outer_wait").config = {"delay_seconds": 20}
    handler = scope.node("timeout").body
    handler.node("timer_start").config = {"time_cycle": "R/PT4S"}
    handler.nodes.append(Node(id="handler_work", kind="timer", config={"delay_seconds": 12}))
    handler.flows[0].target = "handler_work"
    handler.flows.append(Flow(id="finish_handler_work", source="handler_work", target="timeout_end"))
    run_id = await launch(owner, graph)
    await armed(db, run_id, "work")
    clock = begins + timedelta(seconds=4)
    await armed(db, run_id, "handler_work")
    clock = begins + timedelta(seconds=5)
    for _ in range(10):
        await process_service.refresh_run(run_id)
    clock = begins + timedelta(seconds=8)
    for _ in range(10):
        run = await process_service.refresh_run(run_id)
    assert run.status == "running" and "scope_timers" not in run.engine_metadata["native"]
    clock = begins + timedelta(seconds=20)
    assert (await finish_run(db, run_id)).status == "success"
    inspected = await inspect_run(run_id, owner.id)
    assert [node["node_key"] for node in inspected["nodes"]].count("timer_start") == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("main_delay", [5, 20])
async def test_error_from_timer_handler_starts_new_handler_only_during_main_flow(db, native, monkeypatch, main_delay):
    owner, _ = native
    begins = datetime.now(timezone.utc)
    clock = begins
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = timer_workflow(interrupting=False)
    graph.variables.append(Variable(name="recovered", type="int", nullable=False, default=integer(3)))
    graph.nodes.append(event_handler())
    graph.node("work").config = {"delay_seconds": main_delay}
    handler = graph.node("timeout").body
    handler.nodes[1] = Node(id="timeout_end", kind="end", end_event="error", config={"error_code": "OUT_OF_STOCK"})
    handler.nodes.append(Node(id="handler_work", kind="timer", config={"delay_seconds": 5}))
    handler.flows[0].target = "handler_work"
    handler.flows.append(Flow(id="finish_handler_work", source="handler_work", target="timeout_end"))
    run_id = await launch(owner, graph)
    await armed(db, run_id, "work")
    clock = begins + timedelta(seconds=4)
    await armed(db, run_id, "handler_work")
    clock = begins + timedelta(seconds=5)
    for _ in range(10):
        await process_service.refresh_run(run_id)
    clock = begins + timedelta(seconds=9)
    result = await finish_run(db, run_id)
    observed = (await inspect_run(run_id, owner.id))["node_statuses"]
    if main_delay == 5:
        assert result.status == "error" and result.error_code == "OUT_OF_STOCK"
        assert observed["normal_end"] == "success" and "handler" not in observed
    else:
        assert result.status == "success" and result.output == {"recovered": integer(3)}
        assert observed["work"] == "cancelled" and observed["handler"] == "success"


@pytest.mark.asyncio
@pytest.mark.parametrize("formal", [False, True])
async def test_intermediate_timer_cycle_consumes_only_one_occurrence(db, native, monkeypatch, formal):
    owner, _ = native
    begins = datetime.now(timezone.utc)
    clock = begins
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = timer_workflow()
    graph.nodes.remove(graph.node("timeout"))
    graph.node("work").config = {"time_cycle": "R3/PT2S"}
    if formal:
        graph.variables.append(Variable(name="interval", type="int", nullable=False, default=integer(2)))
        graph.node("work").config = {"timer_expression": {"mode": "timeCycle", "expression": "concat('R3/PT', $interval, 'S')"}}
    run_id = await launch(owner, graph)
    waiting = await armed(db, run_id, "work")
    assert datetime.fromisoformat(waiting.context["pending_waits"][0]["due_at"]) == begins + timedelta(seconds=2)
    registry.register(native_engine.NativeProcessEngine())
    clock = begins + timedelta(seconds=2)
    assert (await finish_run(db, run_id)).status == "success"
    clock += timedelta(seconds=4)
    await process_service.refresh_run(run_id)
    inspected = await inspect_run(run_id, owner.id)
    assert [node["node_key"] for node in inspected["nodes"]].count("work") == 1


@pytest.mark.asyncio
async def test_missing_timer_date_fails_before_admitting_the_root_scope(db, native):
    owner, _ = native
    graph = timer_workflow()
    graph.variables.append(Variable(name="deadline", type="datetime", nullable=True))
    start = graph.node("timeout").body.node("timer_start")
    start.inputs = ["deadline"]
    start.config = {"date_variable": "deadline"}
    run_id = await launch(owner, graph)
    run = await process_service.get_run(run_id)
    assert run.status == "error" and "deadline input" in run.error_message
    assert (await inspect_run(run_id, owner.id))["nodes"] == []


@pytest.mark.asyncio
@pytest.mark.parametrize("interrupting", [True, False])
@pytest.mark.parametrize("nested", [True, False])
@pytest.mark.parametrize("formal", [False, True])
async def test_timer_uses_its_scope_and_persisted_deadline(db, native, monkeypatch, interrupting, nested, formal):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    began = clock
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    monkeypatch.setattr(process_service, "_utcnow", lambda: clock)
    graph = timer_workflow(interrupting=interrupting, nested=nested)
    if formal:
        graph.variables.append(Variable(name="timeoutSeconds", type="int", nullable=False, default=integer(4)))
        scope = graph.node("activity").body if nested else graph
        scope.node("timeout").body.node("timer_start").config = {
            "timer_expression": {"mode": "timeDuration", "expression": "concat('PT', $timeoutSeconds, 'S')"}}
    run_id = await launch(owner, graph)
    await armed(db, run_id, "work")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock = began + timedelta(seconds=3)
    if nested:
        await process_service.refresh_run(run_id)
    else:
        assert await process_service.refresh_active_runs(engine_code="galaris") == 0
    assert "timeout" not in (await inspect_run(run_id, owner_id))["node_statuses"]
    clock = began + timedelta(seconds=4)
    for _ in range(14):
        run = await process_service.refresh_run(run_id)
        states = (await inspect_run(run_id, owner_id))["node_statuses"]
        if states.get("timeout") == "success":
            break
    assert states["timeout"] == "success", run.error_message
    assert states["work"] == ("cancelled" if interrupting else "waiting")
    if nested:
        assert states["outer_wait"] == "waiting"
    clock = began + timedelta(seconds=10)
    result = await finish_run(db, run_id)
    expected = {"completed": integer(1)} if nested else {"timed_out": integer(2)}
    if not nested and not interrupting:
        expected["completed"] = integer(1)
    assert result.status == "success" and result.output == expected, result.error_message
    inspected = await inspect_run(run_id, owner_id)
    hits = [node for node in inspected["nodes"] if node["node_key"] == "timer_start"]
    assert len(hits) == 1 and datetime.fromisoformat(hits[0]["output"]["at"]) == began + timedelta(seconds=4)


@pytest.mark.asyncio
async def test_timer_expires_with_its_enclosing_scope(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = timer_workflow(nested=True, delay=120)
    graph.node("outer_wait").config = {"delay_seconds": 180}
    run_id = await launch(owner, graph)
    await armed(db, run_id, "work")
    clock += timedelta(seconds=10)
    for _ in range(12):
        run = await process_service.refresh_run(run_id)
        if "scope_timers" not in run.engine_metadata["native"]:
            break
    assert run.status == "running"
    assert "scope_timers" not in run.engine_metadata["native"]
    clock += timedelta(seconds=110)
    await process_service.refresh_run(run_id)
    assert "timeout" not in (await inspect_run(run_id, owner.id))["node_statuses"]
    clock += timedelta(seconds=60)
    assert (await finish_run(db, run_id)).output == {"completed": integer(1)}


@pytest.mark.asyncio
async def test_parallel_instances_arm_independent_timers_from_the_current_item(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    deadlines = [clock + timedelta(seconds=seconds) for seconds in [4, 20]]
    graph = collection_workflow([])
    graph.variables[0] = Variable(name="batches", type="array", nullable=False,
        default={"type": "array", "value": [{"type": "datetime", "value": at.isoformat()} for at in deadlines]})
    graph.variables[1] = Variable(name="current", type="datetime", nullable=True)
    graph.node("end").outputs = []
    repeat = graph.node("repeat")
    repeat.multi_instance.is_sequential = False
    body = repeat.body
    body.nodes[1] = Node(id="work", kind="timer", config={"delay_seconds": 10})
    handler = timer_workflow().node("timeout")
    handler.body.node("timeout_end").outputs = []
    start = handler.body.node("timer_start")
    start.inputs = ["current"]
    start.config = {"date_variable": "current"}
    body.nodes.append(handler)
    run_id = await launch(owner, graph)

    async def work_states():
        inspected = await inspect_run(run_id, owner.id)
        return [node["status"] for node in inspected["nodes"] if node["node_key"] == "work"]

    for _ in range(12):
        await process_service.refresh_run(run_id)
        if await work_states() == ["waiting", "waiting"]:
            break
    assert await work_states() == ["waiting", "waiting"]
    clock = deadlines[0]
    for _ in range(12):
        await process_service.refresh_run(run_id)
        if await work_states() == ["cancelled", "waiting"]:
            break
    assert await work_states() == ["cancelled", "waiting"]
    clock += timedelta(seconds=6)
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    assert await work_states() == ["cancelled", "success"]
    inspected = await inspect_run(run_id, owner.id)
    hits = [node for node in inspected["nodes"] if node["node_key"] == "timer_start"]
    assert len(hits) == 1 and datetime.fromisoformat(hits[0]["output"]["at"]) == deadlines[0]


@pytest.mark.asyncio
async def test_interrupting_timer_waits_for_effect_shutdown_after_restart(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    run_id = await launch(owner, timer_workflow(task=True, deadline=clock + timedelta(seconds=4)))
    for _ in range(12):
        await process_service.refresh_run(run_id)
        task_id = await db.scalar(select(ProcessNodeAttempt.task_id).join(ProcessNodeRun)
            .where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "work"))
        if task_id is not None:
            break
    assert task_id is not None
    held = await task_service.get_by_id(task_id)
    held.lease_token = uuid4()
    await db.commit()
    clock += timedelta(seconds=4)
    await process_service.refresh_run(run_id)
    await process_service.refresh_run(run_id)
    states = (await inspect_run(run_id, owner.id))["node_statuses"]
    assert states["work"] == "cancelling" and states["timeout"] == "waiting"
    assert "timer_start" not in states
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    held = await task_service.get_by_id(task_id)
    held.lease_token = None
    await db.commit()
    result = await finish_run(db, run_id, complete_attempt=lambda _attempt: False)
    assert result.status == "success" and result.output == {"timed_out": integer(2)}
    states = (await inspect_run(run_id, owner.id))["node_statuses"]
    assert states["work"] == "cancelled" and states["timer_start"] == "success"
