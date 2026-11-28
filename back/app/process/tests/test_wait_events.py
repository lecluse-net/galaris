"""Business guarantees of durable waits and BPMN error handling."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, Node, Workflow, compile_bpmn, to_bpmn, validate_graph
from app.process.engine import ProcessEngineError
from app.process.models import ProcessNodeRun, ProcessRun, ProcessRunEvent
from app.process.native_definitions import create, update
from app.process.native_runs import control_run
from app.process.run_observation import observe_run
from app.process.values import Variable
from app.process.wait_events import LoopReturn, MessageReference, ProcessSignal, signal_run

from .test_native_bpmn import api_server as api_server, finish_run, native as native, tick_run


def workflow(*activities: Node, edges: tuple[tuple[str, str], ...]) -> Workflow:
    return Workflow(schema_version="galaris.bpmn/v2",
        variables=[Variable(name="order", type="string", nullable=False,
            default={"type": "string", "value": "order-42"})],
        nodes=[Node(id="start", kind="start", inputs=["order"]), *activities, Node(id="end", kind="end")],
        flows=[Flow(id=f"link_{index}", source=source, target=target)
               for index, (source, target) in enumerate(edges)])


async def launch(owner, graph):
    definition = await create(actor_agent_id=owner.id, title="Synthetic event workflow", graph=graph)
    result = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    return result.run_id


async def armed(db, run_id, key):
    for _ in range(10):
        run = await process_service.refresh_run(run_id)
        assert run.status not in process_service.TERMINAL_STATUSES, run.error_message
        occurrence = await db.scalar(select(ProcessNodeRun).where(
            ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == key,
            ProcessNodeRun.status == "waiting"))
        if occurrence is not None:
            return occurrence
    raise AssertionError("The event wait was not armed")


def repeating_workflow(amount=0, limit=2):
    return Workflow(schema_version="galaris.bpmn/v2",
        variables=[Variable(name="count", type="int", nullable=False, default={"type": "int", "value": 0})],
        nodes=[Node(id="start", kind="start", inputs=["count"]), Node(id="test", kind="if", inputs=["count"]),
            Node(id="work", kind="task", config={"prompt": "Count a synthetic batch"}, inputs=["count"], outputs=["count"]),
            Node(id="end", kind="end", outputs=["count"])],
        flows=[Flow(id="enter", source="start", target="test"),
            Flow(id="yes", source="test", target="work", condition=f"data.count.value < {limit}"),
            Flow(id="no", source="test", target="end"),
            Flow(id="repeat", source="work", target="test", loop_return=LoopReturn(amount=amount, unit="minutes"))])


def test_only_the_true_branch_can_return_to_a_test_and_the_link_roundtrips():
    graph = repeating_workflow(amount=2)
    xml = to_bpmn(graph)
    assert compile_bpmn(xml).model_dump() == graph.model_dump()
    assert compile_bpmn(xml).outgoing("work")[0].loop_return == LoopReturn(amount=2, unit="minutes")
    graph.flows.append(Flow(id="bypass", source="start", target="work"))
    with pytest.raises(ValueError, match="start only on the True branch"):
        validate_graph(graph)
    graph.flows.pop()
    graph.outgoing("work")[0].loop_return = None
    with pytest.raises(ValueError, match="Cycles require an explicit return"):
        validate_graph(graph)


@pytest.mark.parametrize(("unit", "expected"), [
    ("seconds", timedelta(seconds=2)), ("minutes", timedelta(minutes=2)), ("hours", timedelta(hours=2)),
    ("days", timedelta(days=2)), ("weeks", timedelta(weeks=2)), ("months", timedelta(days=59)),
])
def test_loop_pause_units(unit, expected):
    start = datetime(2026, 12, 31, 13, tzinfo=timezone.utc)
    assert LoopReturn(amount=2, unit=unit).deadline(start) == start + expected


@pytest.mark.asyncio
@pytest.mark.parametrize(("limit", "delay"), [(0, 2), (2, 0), (2, 2)])
async def test_if_loop_retests_once_per_return_and_resumes_a_persisted_pause(db, native, monkeypatch, limit, delay):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    monkeypatch.setattr(process_service, "_utcnow", lambda: clock)
    run_id = await launch(owner, repeating_workflow(amount=delay, limit=limit))

    def increment(attempt):
        return {"count": {"type": "int", "value": attempt.input["count"]["value"] + 1}}

    for index in range(limit if delay else 0):
        for _ in range(15):
            run = await tick_run(db, run_id, result=increment)
            assert run.status not in process_service.TERMINAL_STATUSES, run.error_message
            if run.engine_metadata["native"].get("wait_refresh_at"):
                break
        else:
            pytest.fail("Return-to-test pause was not persisted")
        due = clock + timedelta(minutes=delay)
        assert datetime.fromisoformat(run.engine_metadata["native"]["wait_refresh_at"]) == due
        snapshot = await observe_run(run, can_control=True, visible_children=set())
        assert snapshot["phase"] == "waiting"
        assert snapshot["activities"][0]["node_key"] == "test"
        assert snapshot["activities"][0]["waits"][0]["flow"] == "repeat"
        if index == 0:
            registry.register(native_engine.NativeProcessEngine())
            clock = due - timedelta(seconds=1)
            assert await process_service.refresh_active_runs(engine_code="galaris") == 0
        clock = due
        assert await process_service.refresh_active_runs(engine_code="galaris") == 1

    result = await finish_run(db, run_id, result=increment)
    assert result.status == "success" and result.output == {"count": {"type": "int", "value": limit}}, result.error_message
    keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert keys == ["start", "test", *(["work", "test"] * limit), "end"]


@pytest.mark.asyncio
@pytest.mark.parametrize("by", ["duration", "date", "input"])
async def test_deadline_survives_engine_reinstantiation(db, native, monkeypatch, by):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    due = clock + timedelta(minutes=1)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    monkeypatch.setattr(process_service, "_utcnow", lambda: clock)
    config = {"duration": {"delay_seconds": 60}, "date": {"at": due.isoformat()},
              "input": {"date_variable": "deadline"}}[by]
    wait = Node(id="wait", kind="timer", config=config, inputs=["deadline"] if by == "input" else [])
    graph = workflow(wait, edges=(("start", "wait"), ("wait", "end")))
    if by == "input":
        graph.variables.append(Variable(name="deadline", type="datetime", nullable=False,
            default={"type": "datetime", "value": due.isoformat()}))
        graph.node("start").inputs.append("deadline")
    run_id = await launch(owner, graph)
    occurrence = await armed(db, run_id, "wait")
    snapshot = await observe_run(await db.get(ProcessRun, run_id), can_control=True, visible_children=set())
    assert snapshot["phase"] == "waiting"
    assert datetime.fromisoformat(snapshot["activities"][0]["waits"][0]["due_at"]) == due
    registry.register(native_engine.NativeProcessEngine())
    clock = due - timedelta(seconds=1)
    assert await process_service.refresh_active_runs(engine_code="galaris") == 0
    clock = due
    assert await process_service.refresh_active_runs(engine_code="galaris") == 1
    result = await finish_run(db, run_id)
    assert result.id == run_id and result.status == "success", result.error_message
    await db.refresh(occurrence)
    assert occurrence.output["kind"] == "timer"
    assert datetime.fromisoformat(occurrence.output["at"]) == due


def delivery_node():
    return Node(id="delivery", kind="event_wait", inputs=["order"],
                config={"event_name": "order.delivered", "correlation_variable": "order"})


PAYMENT_XML = f"""
<bpmn:definitions xmlns:bpmn="{BPMN}" xmlns:tns="urn:synthetic:payment" targetNamespace="urn:synthetic:payment">
  <bpmn:message id="Cleared" name="Paiement accepté"/>
  <bpmn:message id="Reviewed" name="Paiement accepté"/>
  <bpmn:messageEventDefinition id="PaymentCleared" messageRef="tns:Cleared"/>
  <bpmn:process id="WaitForPayment" isExecutable="true">
    <bpmn:startEvent id="begin"/>
    <bpmn:intermediateCatchEvent id="wait" name="Wait for payment">
      <bpmn:eventDefinitionRef>tns:PaymentCleared</bpmn:eventDefinitionRef>
    </bpmn:intermediateCatchEvent>
    <bpmn:endEvent id="finish"/>
    <bpmn:sequenceFlow id="waitRoute" sourceRef="begin" targetRef="wait"/>
    <bpmn:sequenceFlow id="finishRoute" sourceRef="wait" targetRef="finish"/>
  </bpmn:process>
</bpmn:definitions>
"""


def test_message_wait_binds_to_qname_independent_of_label_and_prefix():
    graph = compile_bpmn(PAYMENT_XML)
    message = graph.node("wait").message
    assert message.reference == MessageReference(namespace="urn:synthetic:payment", id="Cleared")
    assert message.name == "Paiement accepté"
    assert graph.node("wait").config == {}
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    assert compile_bpmn(PAYMENT_XML.replace('name="Paiement accepté"', "")).node("wait").message.name is None
    with pytest.raises(ValueError, match="unknown BPMN Message"):
        compile_bpmn(PAYMENT_XML.replace('messageRef="tns:Cleared"', 'messageRef="tns:Missing"'))
    with pytest.raises(ValueError, match="reference namespace"):
        compile_bpmn(PAYMENT_XML.replace('messageRef="tns:Cleared"', 'xmlns:tns="urn:unrelated" messageRef="tns:Cleared"'))


@pytest.mark.asyncio
@pytest.mark.parametrize("event_gateway", [False, True])
async def test_standard_message_wait_survives_save_and_matches_the_exact_qname(db, native, event_gateway):
    owner, outsider = native
    xml = PAYMENT_XML
    if event_gateway:
        xml = xml.replace('<bpmn:startEvent id="begin"/>', '''
          <bpmn:startEvent id="begin"/>
          <bpmn:eventBasedGateway id="choose"/>
          <bpmn:intermediateCatchEvent id="reminder" name="Reminder">
            <bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition>
          </bpmn:intermediateCatchEvent>''').replace('sourceRef="begin" targetRef="wait"/>', '''
            sourceRef="begin" targetRef="choose"/>
          <bpmn:sequenceFlow id="messageRoute" sourceRef="choose" targetRef="wait"/>
          <bpmn:sequenceFlow id="reminderRoute" sourceRef="choose" targetRef="reminder"/>
          <bpmn:sequenceFlow id="reminderFinished" sourceRef="reminder" targetRef="finish"/>''')
    record = await create(actor_agent_id=owner.id, title="Synthetic payment receiver", xml=xml)
    graph = compile_bpmn(xml)
    graph.nodes.append(Node(id="archive", kind="subprocess", body=Workflow(token_semantics="bpmn", nodes=[], flows=[])))
    next(flow for flow in graph.flows if flow.id == "finishRoute").target = "archive"
    graph.flows.append(Flow(id="archiveRoute", source="archive", target="finish"))
    saved = await update(record.code, owner.id, expected_revision=1, graph=graph)
    root = ET.fromstring(saved["xml"])
    assert root.get("targetNamespace") == "urn:synthetic:payment"
    assert [element.get("id") for element in root.findall(f"{{{BPMN}}}message")] == ["Cleared", "Reviewed"]
    assert root.findtext(f".//{{{BPMN}}}eventDefinitionRef") == "tns:PaymentCleared"
    assert compile_bpmn(saved["xml"]).model_dump() == graph.model_dump()

    started = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    waiting = await armed(db, started.run_id, "choose" if event_gateway else "wait")
    registry.register(native_engine.NativeProcessEngine())
    signal = ProcessSignal(event_id=uuid4(), message_ref=graph.node("wait").message.reference)
    with pytest.raises(PermissionError):
        await signal_run(started.run_id, outsider.id, signal)
    for update_fields in ({"id": "Reviewed"}, {"namespace": "urn:synthetic:unrelated"}):
        wrong = signal.model_copy(update={"message_ref": signal.message_ref.model_copy(update=update_fields)})
        with pytest.raises(ValueError, match="one active wait"):
            await signal_run(started.run_id, owner.id, wrong)
    receipt = await signal_run(started.run_id, owner.id, signal)
    assert receipt["occurrence_id"] == str(waiting.id)
    assert receipt["node_key"] == "wait"
    result = await finish_run(db, started.run_id)
    assert result.status == "success", result.error_message
    reached = await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == started.run_id))
    assert "reminder" not in reached
    assert await signal_run(started.run_id, owner.id, signal) == receipt


@pytest.mark.asyncio
async def test_wait_requires_run_control_and_exact_signal_and_deduplicates(db, native):
    owner, outsider = native
    run_id = await launch(owner, workflow(delivery_node(), edges=(("start", "delivery"), ("delivery", "end"))))
    occurrence = await armed(db, run_id, "delivery")
    signal = ProcessSignal(event_id=uuid4(), name="order.delivered", correlation="order-42")
    run = await db.get(ProcessRun, run_id)
    run.updated_at = datetime.now(timezone.utc) - timedelta(seconds=2)
    await db.commit()
    assert await process_service.refresh_active_runs(engine_code="galaris") == 0
    with pytest.raises(PermissionError):
        await signal_run(run_id, outsider.id, signal)
    for updates in ({"correlation": "order-99"}, {"name": "order.cancelled"}):
        with pytest.raises(ValueError, match="one active wait"):
            await signal_run(run_id, owner.id, signal.model_copy(update=updates))
    receipt = await signal_run(run_id, owner.id, signal)
    assert receipt["occurrence_id"] == str(occurrence.id)
    assert run.engine_metadata["next_refresh_at"] is None
    assert (await finish_run(db, run_id)).status == "success"
    assert await signal_run(run_id, owner.id, signal) == receipt
    with pytest.raises(ValueError, match="different signal"):
        await signal_run(run_id, owner.id, signal.model_copy(update={"correlation": "order-99"}))
    with pytest.raises(ValueError, match="no longer accepts"):
        await signal_run(run_id, owner.id, signal.model_copy(update={"event_id": uuid4()}))


@pytest.mark.asyncio
async def test_paused_run_accepts_the_event_but_only_resumes_its_successor_after_control(db, native):
    owner, _ = native
    run_id = await launch(owner, workflow(delivery_node(), edges=(("start", "delivery"), ("delivery", "end"))))
    occurrence = await armed(db, run_id, "delivery")
    await control_run(run_id, owner.id, "pause")
    signal = ProcessSignal(event_id=uuid4(), name="order.delivered", correlation="order-42")
    await signal_run(run_id, owner.id, signal)
    for _ in range(3):
        assert (await process_service.refresh_run(run_id)).status == "running"
    await db.refresh(occurrence)
    assert occurrence.status == "success"
    assert occurrence.output["event"]["event_id"] == str(signal.event_id)
    end = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "end"))
    assert end.status == "ready" and end.started_at is None
    await control_run(run_id, owner.id, "resume")
    assert (await finish_run(db, run_id)).status == "success"


@pytest.mark.asyncio
async def test_cancellation_reawakens_an_event_wait_after_an_interrupted_request(db, native, monkeypatch):
    owner, _ = native
    run_id = await launch(owner, workflow(delivery_node(), edges=(("start", "delivery"), ("delivery", "end"))))
    await armed(db, run_id, "delivery")
    run = await db.get(ProcessRun, run_id)

    async def interrupted_cancel(_):
        raise ProcessEngineError("engine_unreachable", "Synthetic interruption", retryable=True)

    with monkeypatch.context() as interrupted:
        interrupted.setattr(registry.get("galaris"), "cancel_run", interrupted_cancel)
        with pytest.raises(ProcessEngineError, match="Synthetic interruption"):
            await process_service.cancel_run(run_id)
    run.updated_at = datetime.now(timezone.utc) - timedelta(seconds=2)
    await db.commit()
    assert await process_service.refresh_active_runs(engine_code="galaris") == 1
    await db.refresh(run)
    assert run.status == "cancelled"


@pytest.mark.asyncio
@pytest.mark.parametrize("winner", ["delivery", "deadline"])
async def test_only_first_event_path_is_executed(db, native, winner):
    owner, _ = native
    due = datetime.now(timezone.utc) + timedelta(hours=1 if winner == "delivery" else -1)
    waypoints = [{"x": 300, "y": 200}, {"x": 500, "y": 200}]
    graph = workflow(Node(id="choice", kind="event_choice"), delivery_node(),
        Node(id="deadline", kind="timer", config={"at": due.isoformat(), "branch_flow": "link_2",
            "branch_waypoints": waypoints}),
        edges=(("start", "choice"), ("choice", "delivery"), ("choice", "deadline"),
               ("delivery", "end"), ("deadline", "end")))
    xml = to_bpmn(graph)
    assert "eventBasedGateway" in xml and "messageEventDefinition" in xml and "timerEventDefinition" in xml
    compiled = compile_bpmn(xml)
    assert compiled.node("deadline").config["branch_flow"] == "link_2"
    assert compiled.node("deadline").config["branch_waypoints"] == waypoints
    run_id = await launch(owner, compiled)
    await armed(db, run_id, "choice")
    event = ProcessSignal(event_id=uuid4(), name="order.delivered", correlation="order-42")
    if winner == "delivery":
        assert (await signal_run(run_id, owner.id, event))["node_key"] == winner
        with pytest.raises(ValueError, match="one active wait"):
            await signal_run(run_id, owner.id, event.model_copy(update={"event_id": uuid4()}))
    else:
        with pytest.raises(ValueError, match="one active wait"):
            await signal_run(run_id, owner.id, event)
    run = await finish_run(db, run_id)
    assert run.status == "success", run.error_message
    rows = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id)))
    assert sorted(item.node_key for item in rows) == sorted(["start", "choice", winner, "end"])
    assert next(item for item in rows if item.node_key == winner).output["kind"] == (
        "event" if winner == "delivery" else "timer")


@pytest.mark.asyncio
@pytest.mark.parametrize(("path", "filter_code", "expected"), [
    ("denied", "rest_http_error", "caught"),
    ("synthetic", "rest_http_error", "regular"),
    ("denied", "some_other_code", "error"),
])
async def test_boundary_handles_only_matching_confirmed_errors(db, native, api_server, path, filter_code, expected):
    from app.connection import connection_service
    from app.services import service
    from app.services.schemas import ServiceCreate

    owner, _ = native
    base, requests = api_server
    api = await service.create_service(ServiceCreate(code=f"synthetic_api_{uuid4().hex}", label="Synthetic API",
        rest_config={"base_url": base, "auth": {"type": "none"}}))
    await connection_service.get_or_create_connection(api.id, owner.id)
    graph = workflow(Node(id="api", kind="rest", config={"service_code": api.code,
            "request": {"method": "POST", "path": path}, "external_output": {}}),
        Node(id="caught", kind="error_boundary", config={"error_code": filter_code}),
        Node(id="regular", kind="end"),
        edges=(("start", "api"), ("api", "regular"), ("api", "caught"), ("caught", "end")))
    xml = to_bpmn(graph)
    assert 'attachedToRef="api"' in xml and "errorEventDefinition" in xml
    run_id = await launch(owner, compile_bpmn(xml))
    run = await finish_run(db, run_id)
    assert len(requests) == 1
    captured = await db.scalar(select(ProcessRunEvent).where(
        ProcessRunEvent.run_id == run_id, ProcessRunEvent.event_type == "node.error.caught"))
    keys = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)))
    assert ("caught" in keys) == (expected == "caught")
    assert ("regular" in keys) == (expected == "regular")
    assert run.status == ("error" if expected == "error" else "success"), run.error_message
    if expected == "caught":
        assert captured is not None and captured.payload["error"]["code"] == "rest_http_error"
    else:
        assert captured is None


@pytest.mark.asyncio
async def test_boundary_handles_monty_failure(db, native):
    owner, _ = native
    graph = workflow(Node(id="calc", kind="code", config={"code": 'return {"amount": 1 // 0}', "dataset_code": True}),
        Node(id="caught", kind="error_boundary", config={"error_code": "isolated_code_failed"}),
        Node(id="regular", kind="end"),
        edges=(("start", "calc"), ("calc", "regular"), ("calc", "caught"), ("caught", "end")))
    run_id = await launch(owner, graph)
    run = await finish_run(db, run_id)
    assert run.status == "success", run.error_message
    result = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "caught"))
    assert result.output["code"] == "isolated_code_failed"
