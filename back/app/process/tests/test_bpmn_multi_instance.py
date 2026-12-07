from datetime import datetime, timezone
from uuid import uuid4
from xml.etree import ElementTree

import pytest
from sqlalchemy import select, text

from app.agent import Agent
from app.agent.models import Title
from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, XPATH, ExclusiveGateway, Flow, MultiInstanceCardinality, MultiInstanceCollection, Node, Workflow, compile_bpmn, to_bpmn, validate_graph
from app.process.bpmn_document import edit_document_graph
from app.process.bpmn_event_data import EventExpression
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.models import ProcessDefinition, ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessSignalDelivery, ProcessSignalStartDelivery
from app.process.native_definitions import create
from app.process.native_runs import control_run, inspect_run
from app.process.run_data import integrate_workflow_values
from app.process.run_resources import read_run_data
from app.process.signal_dispatch import deliver_process_signals, deliver_process_signal_starts
from app.process.values import Variable, unwrap
from app.process.wait_events import ProcessSignal, scope_messages, signal_run
from app.services import ServiceModel
from app.work import WorkStatus, work_service
from core import settings
from core.dbadmin import DbAdminRegistry, DbAdminVerdict, orchestrator
from core.dbadmin._internal import atlas
from core.user import UserModel

from .test_native_bpmn import finish_run, native as native, tick_run


def subprocess_xml(characteristics):
    return f"""<definitions xmlns="{BPMN}" targetNamespace="urn:test:multi-instance">
      <process id="Example" isExecutable="true">
        <startEvent id="Entry"/>
        <subProcess id="Repeat">
          {characteristics}
          <startEvent id="BodyStart"/><endEvent id="BodyEnd"/>
          <sequenceFlow id="BodyFlow" sourceRef="BodyStart" targetRef="BodyEnd"/>
        </subProcess>
        <endEvent id="Exit"/>
        <sequenceFlow id="EnterRepeat" sourceRef="Entry" targetRef="Repeat"/>
        <sequenceFlow id="Continue" sourceRef="Repeat" targetRef="Exit"/>
      </process>
    </definitions>"""


def notification_xml(behavior, *, sequential, count=3, interrupting=False, threshold=None, implicit=False):
    attribute = "oneBehaviorEventRef" if behavior == "One" else "noneBehaviorEventRef"
    condition = f"<completionCondition>$numberOfCompletedInstances &gt;= {threshold}</completionCondition>" if threshold else ""
    reference = "" if implicit else f' {attribute}="events:InstanceFinished"'
    marker = (f'<multiInstanceLoopCharacteristics xmlns:events="urn:test:multi-instance" behavior="{behavior}"'
        f' isSequential="{str(sequential).lower()}"{reference}>'
        f'<loopCardinality>{count}</loopCardinality>{condition}</multiInstanceLoopCharacteristics>')
    source = subprocess_xml(marker)
    if implicit:
        boundary = '<signalEventDefinition id="CompletionCatch"/>'
    else:
        source = source.replace('<process id=', '<signal id="Progress"/><signalEventDefinition id="InstanceFinished" signalRef="Progress"/><process id=')
        boundary = '<eventDefinitionRef>InstanceFinished</eventDefinitionRef>'
    return source.replace('<endEvent id="Exit"/>', f'''<boundaryEvent id="Notice" attachedToRef="Repeat" cancelActivity="{str(interrupting).lower()}">
          {boundary}</boundaryEvent><endEvent id="Exit"/><endEvent id="NoticeExit"/>
          <sequenceFlow id="FinishNotice" sourceRef="Notice" targetRef="NoticeExit"/>''')


def complex_notification_xml(*, sequential=True, second="$numberOfCompletedInstances &lt; 3"):
    def rule(index, condition, definition):
        return f'''<complexBehaviorDefinition id="Rule{index}">
          <condition id="Predicate{index}" xmlns:m="{BPMN}">{condition}</condition>
          <event id="Throw{index}" name="Report progress">
            <dataInput id="Value{index}" itemSubjectRef="Counter"/>
            <dataInputAssociation id="Map{index}">
              <targetRef>Value{index}</targetRef>
              <transformation id="Expression{index}">($numberOfInstances - $numberOfActiveInstances - $numberOfTerminatedInstances) * 10 + {index}</transformation>
            </dataInputAssociation>
            <inputSet><dataInputRefs>Value{index}</dataInputRefs></inputSet>
            {definition}
          </event>
        </complexBehaviorDefinition>'''

    rules = "".join([
        rule(1, "m:getActivityInstanceAttribute('Repeat','numberOfCompletedInstances') = 1",
            '<signalEventDefinition id="Inline" signalRef="Progress"/>'),
        rule(2, second, '<eventDefinitionRef>InstanceFinished</eventDefinitionRef>'),
        rule(3, "false()", '<eventDefinitionRef>InstanceFinished</eventDefinitionRef>'),
    ])
    original = notification_xml("None", sequential=sequential)
    return (original.replace('behavior="None"', 'behavior="Complex"')
        .replace(' noneBehaviorEventRef="events:InstanceFinished"', '')
        .replace('</loopCardinality>', '</loopCardinality>' + rules, 1)
        .replace('<signal id="Progress"/>', '<itemDefinition id="Counter" xmlns:xs="http://www.w3.org/2001/XMLSchema"'
            ' structureRef="xs:integer"/><signal id="Progress" structureRef="Counter"/>'))


def test_complex_behavior_preserves_inline_and_shared_events_formal_ids_and_payloads_after_edit():
    source = complex_notification_xml()
    graph = compile_bpmn(source)
    settings = graph.node("Repeat").multi_instance
    assert [rule.id for rule in settings.notification.rules] == ["Rule1", "Rule2", "Rule3"]
    assert settings.notification.rules[0].definition_id == "Inline"
    assert settings.notification.rules[1].definition_ref.id == "InstanceFinished"
    assert settings.notification.rules[0].condition.namespaces == {"m": BPMN}
    for xml in (to_bpmn(graph), edit_document_graph(source, graph.model_copy(update={
            "flows": [graph.flows[0].model_copy(update={"id": "updated"}), *graph.flows[1:]]}), "notification")):
        assert compile_bpmn(xml).node("Repeat").multi_instance == settings
        parsed = ElementTree.fromstring(xml)
        assert [event.attrib["id"] for event in parsed.findall(f"{{{BPMN}}}signalEventDefinition")] == ["InstanceFinished"]


@pytest.mark.asyncio
async def test_complex_behavior_without_rules_round_trips_and_completes_without_emission(db, native):
    source = subprocess_xml('<multiInstanceLoopCharacteristics behavior="Complex" isSequential="true">'
        '<loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>')
    validate_bpmn_schema(source, "multi-instance.bpmn")
    graph = compile_bpmn(source)
    assert graph.node("Repeat").multi_instance.notification.rules == []
    exported = to_bpmn(graph)
    validate_bpmn_schema(exported, "multi-instance.bpmn")
    assert compile_bpmn(exported).model_dump() == graph.model_dump()
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic empty Complex behavior", xml=exported)
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, launch.run_id)
    assert run.status == "success", run.error_message
    nodes = await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == launch.run_id,
        ProcessNodeRun.status == "success"))
    completed = list(nodes)
    assert completed.count("BodyEnd") == 2 and completed.count("Exit") == 1
    assert await deliver_process_signals() == 0


def complex_error_xml(*, sequential, attached, work):
    definition = ('<eventDefinitionRef>SharedError</eventDefinitionRef>' if work else
        '<errorEventDefinition id="InlineError" errorRef="Failure"/>')
    marker = f'''<multiInstanceLoopCharacteristics behavior="Complex" isSequential="{str(sequential).lower()}">
      <loopCardinality>3</loopCardinality><complexBehaviorDefinition id="Rule">
        <condition>$numberOfCompletedInstances = 1</condition><event id="ReportFailure">{definition}</event>
      </complexBehaviorDefinition></multiInstanceLoopCharacteristics>'''
    xml = work_xml(marker) if work else subprocess_xml(marker)
    declarations = '<error id="Failure" name="Batch threshold" errorCode="BATCH_FAILED"/>'
    if work:
        declarations += '<errorEventDefinition id="SharedError" errorRef="Failure"/>'
    xml = xml.replace('<process id=', declarations + '<process id=', 1)
    if attached:
        xml = xml.replace('<endEvent id="Exit"/>', '''<endEvent id="Exit"/>
          <boundaryEvent id="Catch" attachedToRef="Repeat"><errorEventDefinition errorRef="Failure"/></boundaryEvent>
          <endEvent id="Recovered"/><sequenceFlow id="Recover" sourceRef="Catch" targetRef="Recovered"/>''')
    return xml


@pytest.mark.parametrize("task", [True, False])
def test_complex_error_preserves_the_bpmn_declaration_and_the_throw_after_edit(work):
    source = complex_error_xml(sequential=True, attached=True, work=work)
    validate_bpmn_schema(source, "multi-instance.bpmn")
    graph = compile_bpmn(source)
    rule = graph.node("Repeat").multi_instance.notification.rules[0]
    assert rule.error.code == "BATCH_FAILED"
    assert rule.error.reference.id == "Failure"
    edited = graph.model_copy(update={"flows": [graph.flows[0].model_copy(update={"id": "updated"}), *graph.flows[1:]]})
    for xml in (to_bpmn(graph), edit_document_graph(source, edited, "error")):
        validate_bpmn_schema(xml, "multi-instance.bpmn")
        assert compile_bpmn(xml).node("Repeat").multi_instance == graph.node("Repeat").multi_instance
        root = ElementTree.fromstring(xml)
        assert [error.get("id") for error in root.findall(f"{{{BPMN}}}error")] == ["Failure"]


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "handler", "task"), [
    (True, "boundary", False), (False, "boundary", False), (False, None, False), (False, "boundary", True),
    (False, "event_subprocess", False),
])
async def test_complex_error_fences_other_instances_and_reaches_its_handler_after_restart(db, native, sequential, handler, work):
    owner, _ = native
    owner_id = owner.id
    xml = complex_error_xml(sequential=sequential, attached=handler == "boundary", work=work)
    if handler == "event_subprocess":
        xml = xml.replace('<endEvent id="Exit"/>', '''<endEvent id="Exit"/>
          <subProcess id="Catch" triggeredByEvent="true">
            <startEvent id="OnError"><errorEventDefinition errorRef="Failure"/></startEvent>
            <endEvent id="Recovered"/><sequenceFlow id="Recover" sourceRef="OnError" targetRef="Recovered"/>
          </subProcess>''')
    definition = await create(actor_agent_id=owner_id, title="Synthetic multi-instance error", xml=xml)
    started = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    occurrences = select(ProcessNodeRun).where(ProcessNodeRun.run_id == started.run_id).order_by(ProcessNodeRun.admission_order)
    held_work = None
    if work:
        for _ in range(12):
            await process_service.refresh_run(started.run_id)
            instances = {node.context.get("foreach_index"): node.id for node in await db.scalars(occurrences)}
            if 1 in instances:
                maintained = await db.scalar(select(ProcessNodeAttempt.work_id).where(ProcessNodeAttempt.node_run_id == instances[1]))
                if maintained is not None:
                    held_work = maintained
                    break
        assert held_work is not None
        held = await work_service.get_by_id(held_work)
        held.lease_token = uuid4()
        await db.commit()
    for _ in range(25):
        first = {node.id for node in await db.scalars(occurrences) if node.context.get("foreach_index") == 0}
        await tick_run(db, started.run_id, result={} if work else None,
            complete_attempt=lambda attempt: attempt.node_run_id in first)
        nodes = list(await db.scalars(occurrences))
        if any(node.status == "waiting" and node.context.get("propagating_error") for node in nodes):
            break
    else:
        pytest.fail("The Error must be committed before its handler is admitted")
    assert {node.node_key for node in nodes}.isdisjoint({"Catch", "Exit", "Recovered"})
    if not sequential:
        assert any(node.status == "cancelling" and node.context.get("foreach_index", 0) > 0 for node in nodes)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    if held_work is not None:
        for _ in range(3):
            await process_service.refresh_run(started.run_id)
        assert "Catch" not in {node.node_key for node in await db.scalars(occurrences)}
        held = await work_service.get_by_id(held_work)
        held.lease_token = None
        await db.commit()
    finished = await finish_run(db, started.run_id, result={} if work else None)
    nodes = list(await db.scalars(occurrences))
    assert all(node.node_key != "Exit" for node in nodes)
    if handler is not None:
        assert finished.status == "success", finished.error_message
        assert [node.status for node in nodes if node.node_key == "Recovered"] == ["success"]
    else:
        assert finished.status == "error"
        assert finished.error_code == "BATCH_FAILED"
    assert sum(node.output is not None and node.output.get("node_name") == "ReportFailure" for node in nodes) >= 1


@pytest.mark.asyncio
@pytest.mark.parametrize("sequential", [True, False])
async def test_complex_behavior_delivers_overlapping_rules_with_distinct_payloads_after_restart(db, native, sequential):
    owner, _ = native
    xml = complex_notification_xml(sequential=sequential)
    subscriber = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:test:multi-instance">
      <signal id="Progress"/><process id="Receiver" isExecutable="true">
        <startEvent id="Receive"><signalEventDefinition signalRef="Progress"/></startEvent><endEvent id="Received"/>
        <sequenceFlow id="Finish" sourceRef="Receive" targetRef="Received"/>
      </process></definitions>'''
    await create(actor_agent_id=owner.id, title="Synthetic Signal subscriber", xml=subscriber)
    definition = await create(actor_agent_id=owner.id, title="Synthetic overlapping Signal rules", xml=xml)
    started = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    by_run = select(ProcessSignalDelivery).join(ProcessNodeRun, ProcessSignalDelivery.source_occurrence_id == ProcessNodeRun.id).where(
        ProcessNodeRun.run_id == started.run_id).order_by(ProcessSignalDelivery.emitted_at, ProcessSignalDelivery.emission_index)
    for _ in range(25):
        await tick_run(db, started.run_id)
        if await db.scalar(by_run.limit(1)) is not None:
            break
    pending = list(await db.scalars(by_run))
    assert len(pending) >= 2 and all(delivery.settled_at is None for delivery in pending)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(25):
        await deliver_process_signals()
        run = await tick_run(db, started.run_id)
        if run.status in process_service.TERMINAL_STATUSES:
            break
    assert run.status == "success", run.error_message
    deliveries = list(await db.scalars(by_run))
    assert [(delivery.emission_index, unwrap(delivery.payload), delivery.accepted) for delivery in deliveries] == [
        (1, 11, True), (2, 12, True), (2, 22, True),
    ]
    assert deliveries[0].source_occurrence_id == deliveries[1].source_occurrence_id
    completed = await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == started.run_id,
        ProcessNodeRun.status == "success", ProcessNodeRun.node_key.in_(["BodyEnd", "NoticeExit", "Exit"])))
    assert sorted(completed) == ["BodyEnd"] * 3 + ["Exit"] + ["NoticeExit"] * 3
    assert await deliver_process_signal_starts() == 3
    assert await deliver_process_signal_starts() == 0
    starts = list(await db.scalars(select(ProcessSignalStartDelivery).where(
        ProcessSignalStartDelivery.source_occurrence_id.in_([delivery.source_occurrence_id for delivery in deliveries]))))
    assert len({delivery.target_run_id for delivery in starts if delivery.target_run_id is not None}) == 3
    assert await deliver_process_signals() == 0


@pytest.mark.asyncio
async def test_invalid_complex_condition_does_not_commit_an_earlier_signal(db, native):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic invalid Signal condition", xml=complex_notification_xml(second="1"))
    started = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, started.run_id)
    assert run.status == "error" and "must return a Boolean" in run.error_message
    assert await db.scalar(select(ProcessSignalDelivery.id).limit(1)) is None


@pytest.mark.asyncio
async def test_signal_schema_upgrade_preserves_pending_rows_and_allows_additional_emissions(committed_database, monkeypatch):
    engine = committed_database.kw["bind"]
    monkeypatch.setattr(orchestrator, "engine", engine)
    monkeypatch.setattr(atlas, "engine", engine)
    monkeypatch.setattr(settings, "POSTGRES_DB", engine.url.database)
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda registry: None)
    ref = {"namespace": "urn:synthetic:legacy", "id": "Progress"}
    payload = {"type": "int", "value": 17}
    async with committed_database() as db:
        owner = Agent(user=UserModel(email="synthetic-signal-owner@example.test", hashed_password="unused", is_active=True),
            title=Title(label="Synthetic Signal owner", gender="X"), code="synthetic-signal-owner",
            first_name="Synthetic", last_name="Signal", agent_driver="internal")
        db.add(owner)
        service = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "galaris"))
        definition = ProcessDefinition(service_id=service, label="Synthetic historical Signal", engine_process_id="legacy")
        db.add(definition)
        await db.flush()
        run = ProcessRun(process_id=definition.id, launcher_agent_id=owner.id, engine_code="galaris",
            correlation_id="synthetic-legacy-signal", callback_token="synthetic-legacy-token")
        db.add(run)
        await db.flush()
        nodes = [ProcessNodeRun(run_id=run.id, node_key=key, occurrence=key) for key in ("source", "target")]
        db.add_all(nodes)
        await db.flush()
        shared = {"source_occurrence_id": nodes[0].id, "target_node_key": "target", "reference": ref,
            "payload": payload, "emitted_at": datetime.now(timezone.utc)}
        receiver = ProcessSignalDelivery(target_occurrence_id=nodes[1].id, **shared)
        starter = ProcessSignalStartDelivery(target_process_id=definition.id, **shared)
        db.add_all([receiver, starter])
        await db.flush()
        identities = receiver.id, starter.id
        targets = nodes[1].id, definition.id
        for table, target in (("process_signal_deliveries", "target_occurrence_id"),
                              ("process_signal_start_deliveries", "target_process_id")):
            await db.execute(text(f"ALTER TABLE {table} DROP COLUMN emission_index, "
                f"ADD UNIQUE (source_occurrence_id, {target}, target_node_key)"))
        await db.commit()

    result = await orchestrator.synchronize_database(target_registry=DbAdminRegistry())
    assert result.verdict is DbAdminVerdict.CONVERGED, result.issues
    async with committed_database() as db:
        for model, identity in zip((ProcessSignalDelivery, ProcessSignalStartDelivery), identities, strict=True):
            delivery = await db.get(model, identity)
            assert delivery is not None and delivery.payload == payload and delivery.settled_at is None and delivery.emission_index == 0
        db.add_all([ProcessSignalDelivery(target_occurrence_id=targets[0], emission_index=1, **shared),
            ProcessSignalStartDelivery(target_process_id=targets[1], emission_index=1, **shared)])
        await db.commit()
        assert list(await db.scalars(select(ProcessSignalDelivery.emission_index).order_by(ProcessSignalDelivery.emission_index))) == [0, 1]
        assert list(await db.scalars(select(ProcessSignalStartDelivery.emission_index).order_by(ProcessSignalStartDelivery.emission_index))) == [0, 1]


@pytest.mark.parametrize("behavior", ["One", "None"])
def test_multi_instance_signal_reference_round_trips_without_duplicating_the_shared_definition(behavior):
    source = notification_xml(behavior, sequential=True)
    graph = compile_bpmn(source)
    notice = graph.node("Repeat").multi_instance.notification
    assert notice.behavior == behavior and notice.event.id == "InstanceFinished"
    assert notice.event.namespace == "urn:test:multi-instance" and notice.signal.reference.id == "Progress"
    for original in (graph, compile_bpmn(to_bpmn(graph))):
        assert original.node("Repeat").multi_instance.notification == notice
        assert original.node("Notice").signal == notice.signal and not original.node("Notice").cancel_activity
        assert original.incoming("Notice")[0].source == "Repeat"
    graph.flows[0].id = "updated"
    edited = edit_document_graph(source, graph, "notification")
    restored = compile_bpmn(edited)
    assert restored.node("Repeat").multi_instance.notification == notice
    assert restored.node("Notice").signal == notice.signal and not restored.node("Notice").cancel_activity
    assert restored.flows == graph.flows
    definitions = ElementTree.fromstring(edited).findall(f"{{{BPMN}}}signalEventDefinition")
    assert [item.get("id") for item in definitions] == ["InstanceFinished"]


@pytest.mark.parametrize(("before", "after", "reason"), [
    ('oneBehaviorEventRef="events:InstanceFinished"', 'noneBehaviorEventRef="events:InstanceFinished"', "requires oneBehaviorEventRef"),
    ("events:InstanceFinished", "events:Missing", "requires a declared Signal Event Definition"),
    ("events:InstanceFinished", "unbound:InstanceFinished", "requires a declared Signal Event Definition"),
])
def test_multi_instance_notification_requires_a_resolvable_reference_for_the_selected_behavior(before, after, reason):
    source = notification_xml("One", sequential=True).replace(before, after, 1)
    with pytest.raises(ValueError, match=reason):
        compile_bpmn(source)


@pytest.mark.parametrize("behavior", ["One", "None"])
@pytest.mark.parametrize("shared", [False, True])
def test_implicit_multi_instance_signal_round_trips_without_a_named_signal(behavior, shared):
    source = notification_xml(behavior, sequential=True, implicit=True)
    if shared:
        source = source.replace('<signalEventDefinition id="CompletionCatch"/>', '<eventDefinitionRef>CompletionCatch</eventDefinitionRef>')
        source = source.replace('<process id=', '<signalEventDefinition id="CompletionCatch"/><process id=')
    validate_bpmn_schema(source, "multi-instance.bpmn")
    graph = compile_bpmn(source)
    graph.node("Repeat").title = "Updated activity"
    edited_xml = edit_document_graph(source, graph, "notification")
    assert ElementTree.fromstring(edited_xml).get("targetNamespace") == "urn:test:multi-instance"
    for xml in (to_bpmn(graph), edited_xml):
        validate_bpmn_schema(xml, "multi-instance.bpmn")
        edited = compile_bpmn(xml)
        assert edited.node("Repeat").title == "Updated activity"
        assert edited.node("Repeat").multi_instance.notification.model_dump() == {"behavior": behavior}
        assert edited.node("Notice").signal is None
        root = ElementTree.fromstring(xml)
        assert not list(root.iter(f"{{{BPMN}}}signal"))
        assert [element.attrib for element in root.iter(f"{{{BPMN}}}signalEventDefinition")] == [{"id": "CompletionCatch"}]
        marker = next(root.iter(f"{{{BPMN}}}multiInstanceLoopCharacteristics"))
        assert not marker.attrib.keys() & {"oneBehaviorEventRef", "noneBehaviorEventRef"}
        assert bool(root.findall(f"{{{BPMN}}}signalEventDefinition")) == shared


@pytest.mark.asyncio
@pytest.mark.parametrize("implicit", [False, True], ids=["explicit", "implicit"])
@pytest.mark.parametrize(("behavior", "sequential", "count", "interrupting", "threshold", "completions", "signals"), [
    ("One", True, 3, False, None, 3, 1),
    ("None", True, 3, False, None, 3, 3),
    ("None", False, 3, False, None, 3, 3),
    ("None", False, 3, False, 2, 2, 2),
    ("One", True, 3, True, None, 1, 1),
    ("One", False, 3, True, None, 1, 1),
    ("None", True, 0, False, None, 0, 0),
])
async def test_multi_instance_signals_reach_the_boundary_once_per_committed_completion(
        db, native, behavior, sequential, count, interrupting, threshold, completions, signals, implicit):
    owner, _ = native
    source = notification_xml(behavior, sequential=sequential, count=count, interrupting=interrupting, threshold=threshold, implicit=implicit)
    definition = await create(actor_agent_id=owner.id, title="Synthetic multi-instance completion notification", xml=source)
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(50):
        await tick_run(db, launch.run_id)
        if await db.scalar(select(ProcessSignalDelivery.id).limit(1)) is not None:
            break
        run = await db.get(ProcessRun, launch.run_id, populate_existing=True)
        if run.status in {"success", "error"}:
            break
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(60):
        await deliver_process_signals()
        await tick_run(db, launch.run_id)
        run = await db.get(ProcessRun, launch.run_id, populate_existing=True)
        if run.status in {"success", "error", "cancelled"}:
            break
    assert run.status == "success", run.error_message
    occurrences = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launch.run_id)))
    counts = {name: sum(item.node_key == name and item.status == "success" for item in occurrences)
        for name in ("BodyEnd", "Notice", "NoticeExit", "Exit")}
    assert counts == {"BodyEnd": completions, "Notice": signals, "NoticeExit": signals, "Exit": 0 if interrupting else 1}
    deliveries = list(await db.scalars(select(ProcessSignalDelivery)
        .where(ProcessSignalDelivery.source_occurrence_id.in_([item.id for item in occurrences]))
        .order_by(ProcessSignalDelivery.emitted_at)))
    assert len(deliveries) == signals
    if implicit:
        outer = next(item for item in occurrences if item.node_key == "Repeat" and "foreach_index" not in item.context)
        assert all(delivery.target_occurrence_id == outer.id and delivery.target_scope_key == str(outer.id) for delivery in deliveries)
        assert await db.scalar(select(ProcessSignalStartDelivery.id).limit(1)) is None
    for index, delivery in enumerate(deliveries, 1):
        payload = unwrap(delivery.payload)
        assert payload["numberOfCompletedInstances"] == index
        assert payload["numberOfInstances"] == (index if sequential else count)
        assert payload["numberOfInstances"] == (payload["numberOfCompletedInstances"]
            + payload["numberOfActiveInstances"] + payload["numberOfTerminatedInstances"])
        assert payload["numberOfTerminatedInstances"] == 0
        if sequential:
            assert payload["loopCounter"] == index and payload["numberOfActiveInstances"] == 0
    assert await deliver_process_signals() == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("transform", [False, True], ids=["copy", "xpath"])
async def test_default_signal_stays_with_its_activity_and_exposes_the_counters(db, native, transform):
    owner, _ = native
    source = (notification_xml("One", sequential=False, implicit=True, interrupting=True)
        .replace('targetNamespace=', 'xmlns:counters="urn:test:counters" targetNamespace=', 1)
        .replace('<process id=', '<import importType="http://www.w3.org/2001/XMLSchema" namespace="urn:test:counters" location="counters.xsd"/>'
            '<itemDefinition id="Counters" structureRef="counters:InstanceCounters"/><process id=')
        .replace('<startEvent id="Entry"/>', '<property id="LastCounters" name="counters" itemSubjectRef="Counters"/>'
            '<startEvent id="Entry"/><parallelGateway id="Fork"/>'
            '<sequenceFlow id="EnterFork" sourceRef="Entry" targetRef="Fork"/>'
            '<sequenceFlow id="SecondRepeat" sourceRef="Fork" targetRef="Repeat"/>')
        .replace('id="EnterRepeat" sourceRef="Entry"', 'id="EnterRepeat" sourceRef="Fork"')
        .replace('<signalEventDefinition id="CompletionCatch"/>', '<dataOutput id="ReadCounters" itemSubjectRef="Counters"/>'
            '<dataOutputAssociation><sourceRef>ReadCounters</sourceRef><targetRef>LastCounters</targetRef></dataOutputAssociation>'
            '<outputSet><dataOutputRefs>ReadCounters</dataOutputRefs></outputSet><signalEventDefinition id="CompletionCatch"/>'))
    if transform:
        source = (source.replace('xmlns:counters=', 'xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:counters=', 1)
            .replace('<process id=', '<itemDefinition id="Count" structureRef="xs:integer"/><process id=')
            .replace('name="counters" itemSubjectRef="Counters"', 'name="counters" itemSubjectRef="Count"')
            .replace('</targetRef></dataOutputAssociation>', '</targetRef>'
                f'<transformation xmlns:m="{BPMN}">number(m:getDataOutput(\'ReadCounters\')/field[@name="numberOfCompletedInstances"])'
                '</transformation></dataOutputAssociation>'))
    validate_bpmn_schema(source, "multi-instance.bpmn")
    graph = compile_bpmn(source)
    graph.node("Notice").title = "Read the first completion"
    source = edit_document_graph(source, graph, "counters")
    validate_bpmn_schema(source, "multi-instance.bpmn")
    assert compile_bpmn(source).node("Notice").signal_data == graph.node("Notice").signal_data
    definition = await create(actor_agent_id=owner.id, title="Synthetic concurrent multi-instance activities", xml=source)
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(35):
        await tick_run(db, launch.run_id)
        run = await db.get(ProcessRun, launch.run_id, populate_existing=True)
        activity_ids = {entry.anchor for entry in scope_messages(run) if entry.handler == "Notice"}
        if len(activity_ids) == 2:
            break
    assert len(activity_ids) == 2
    with pytest.raises(ValueError, match="emitted by the activity"):
        await signal_run(launch.run_id, owner.id, ProcessSignal(event_id=uuid4(), completion_activity=next(iter(activity_ids))))
    for _ in range(60):
        await deliver_process_signals()
        result = await tick_run(db, launch.run_id)
        if result.status in {"success", "error", "cancelled"}:
            break
    assert result.status == "success", result.error_message
    counters = unwrap(result.data["counters"])
    assert (counters if transform else counters["numberOfCompletedInstances"]) == 1
    deliveries = list(await db.scalars(select(ProcessSignalDelivery).where(ProcessSignalDelivery.target_occurrence_id.in_(activity_ids))))
    assert len(deliveries) == 2 and {delivery.target_occurrence_id for delivery in deliveries} == activity_ids
    for delivery in deliveries:
        origin = await db.get(ProcessNodeRun, delivery.source_occurrence_id)
        assert origin.context["return_node"] == str(delivery.target_occurrence_id)


def cardinality_xml(count, mode="true"):
    attribute = f' isSequential="{mode}"' if mode is not None else ""
    return subprocess_xml(f'<multiInstanceLoopCharacteristics{attribute}>'
        f'<loopCardinality>{count}</loopCardinality></multiInstanceLoopCharacteristics>')


def early_completion_xml(*, work=False, count=5, threshold=2, mode="true"):
    xml = work_xml if work else subprocess_xml
    return xml(f'<multiInstanceLoopCharacteristics isSequential="{mode}">'
        f'<loopCardinality>{count}</loopCardinality>'
        f'<completionCondition>$numberOfCompletedInstances &gt;= {threshold}</completionCondition>'
        '</multiInstanceLoopCharacteristics>')


@pytest.mark.parametrize("task", [True, False])
def test_bpmn_sequential_completion_condition_round_trips_on_the_activity(work):
    graph = compile_bpmn(early_completion_xml(work=work))
    settings = graph.node("Repeat").multi_instance
    assert settings.model_dump() == {"cardinality": 5, "completion_after": 2}
    exported = to_bpmn(graph)
    expression = next(ElementTree.fromstring(exported).iter(f"{{{BPMN}}}completionCondition"))
    assert expression.text == "$numberOfCompletedInstances >= 2"
    assert expression.get("language") == XPATH
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


@pytest.mark.parametrize("source", ["collection", "variable"])
def test_bpmn_completion_condition_round_trips_with_other_instance_sources(source):
    graph = collection_workflow([1, 2]) if source == "collection" else compile_bpmn(variable_cardinality_xml(sequential=True))
    graph.node("repeat").multi_instance.completion_after = 1
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


def formal_condition_xml():
    return subprocess_xml(f"""<multiInstanceLoopCharacteristics isSequential="true">
      <loopCardinality>3</loopCardinality>
      <completionCondition id="finished_enough" xmlns:spec="{BPMN}">
        spec:getActivityInstanceAttribute('Repeat', 'numberOfInstances') = 2
        and $numberOfInstances = $numberOfCompletedInstances + $numberOfActiveInstances + $numberOfTerminatedInstances
      </completionCondition>
    </multiInstanceLoopCharacteristics>""")


def test_formal_completion_condition_preserves_xml_identifier_and_xpath_namespace():
    xml = formal_condition_xml()
    graph = compile_bpmn(xml)
    condition = graph.node("Repeat").multi_instance.completion_condition
    assert condition.expression_ref == "finished_enough" and condition.namespaces == {"spec": BPMN}
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "launch_instances"
    assert compile_bpmn(edit_document_graph(xml, graph, "synthetic")).model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize("count", [0, 3])
async def test_formal_completion_counts_instances_created_so_far_without_typed_data(db, native, count):
    owner, _ = native
    xml = formal_condition_xml() if count else subprocess_xml("""
      <multiInstanceLoopCharacteristics><loopCardinality>0</loopCardinality>
        <completionCondition>$missing = true()</completionCondition>
      </multiInstanceLoopCharacteristics>""")
    record = await create(actor_agent_id=owner.id, title="Synthetic instance count predicate", xml=xml)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    finished = await finish_run(db, launched.run_id)
    assert finished.status == "success", finished.error_message
    completed = select(ProcessNodeRun).where(ProcessNodeRun.run_id == finished.id, ProcessNodeRun.node_key == "BodyEnd")
    assert len(list(await db.scalars(completed))) == (2 if count else 0)


def integer(value):
    return {"type": "int", "value": value}


def work_xml(characteristics):
    xml = subprocess_xml(characteristics)
    return xml.replace('<subProcess id="Repeat">', f'<task id="Repeat"><extensionElements>'
        f'<g:config xmlns:g="{GALARIS}">{{"prompt":"Check a synthetic batch"}}</g:config></extensionElements>').replace(
        '<startEvent id="BodyStart"/><endEvent id="BodyEnd"/>', '').replace(
        '<sequenceFlow id="BodyFlow" sourceRef="BodyStart" targetRef="BodyEnd"/>', '').replace('</subProcess>', '</task>')


@pytest.mark.parametrize("mode", ["true", "false", None])
def test_work_multi_instance_round_trips_without_a_subprocess(mode):
    attribute = f' isSequential="{mode}"' if mode is not None else ""
    graph = compile_bpmn(work_xml(f'<multiInstanceLoopCharacteristics{attribute}>'
        '<loopCardinality>3</loopCardinality></multiInstanceLoopCharacteristics>'))
    work = graph.node("Repeat")
    assert work.kind == "task" and work.body is None
    assert work.multi_instance == MultiInstanceCardinality(cardinality=3, is_sequential=mode == "true")
    process = ElementTree.fromstring(to_bpmn(graph)).find(f"{{{BPMN}}}process")
    assert process.find(f"{{{BPMN}}}work/{{{BPMN}}}multiInstanceLoopCharacteristics") is not None
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


def collection_workflow(items):
    body = Workflow(schema_version="galaris.bpmn/v2", nodes=[
        Node(id="body_start", kind="start"),
        Node(id="work", kind="task", inputs=["current", "total"], outputs=["total", "batches"],
            config={"prompt": "Accumulate the synthetic batch"}),
        Node(id="body_end", kind="end"),
    ], flows=[Flow(id="run_work", source="body_start", target="work"), Flow(id="finish_work", source="work", target="body_end")])
    return Workflow(schema_version="galaris.bpmn/v2", variables=[
        Variable(name="batches", type="array", nullable=False,
            default={"type": "array", "value": [integer(item) for item in items]}),
        Variable(name="current", type="int", nullable=False, default=integer(99)),
        Variable(name="total", type="int", nullable=False, default=integer(0)),
    ], nodes=[
        Node(id="start", kind="start", inputs=["batches"]),
        Node(id="repeat", kind="for", body=body, multi_instance=MultiInstanceCollection(array_variable="batches", item_variable="current")),
        Node(id="end", kind="end", outputs=["current", "total"]),
    ], flows=[Flow(id="enter", source="start", target="repeat"), Flow(id="done", source="repeat", target="end")])


def work_collection_workflow(items, sequential):
    graph = collection_workflow(items)
    graph.nodes[1] = Node(id="repeat", kind="task", inputs=["current"], config={"prompt": "Check a synthetic batch"},
        multi_instance=MultiInstanceCollection(array_variable="batches", item_variable="current", is_sequential=sequential))
    return graph


def work_result_workflow(items, sequential, source, threshold=None):
    graph = work_collection_workflow(items, sequential)
    graph.variables.extend([Variable(name="item_result", type="int", nullable=False),
        Variable(name="batch_results", type="array", nullable=False)])
    work = graph.node("repeat")
    work.outputs = ["item_result"]
    graph.node("end").outputs = ["batch_results"]
    settings = work.multi_instance.model_dump() if source == "collection" else {"cardinality": len(items)}
    work.multi_instance = work.model_validate({**work.model_dump(), "multi_instance": {
        **settings, "is_sequential": sequential, "completion_after": threshold,
        "output": {"array_variable": "batch_results", "item_variable": "item_result"},
    }}).multi_instance
    return graph


def subprocess_result_workflow(items, sequential, threshold=None):
    graph = work_result_workflow(items, sequential, "collection", threshold)
    repeat = graph.node("repeat")
    repeat.kind = "for"
    repeat.inputs = []
    repeat.outputs = []
    repeat.config = {}
    repeat.body = Workflow(schema_version="galaris.bpmn/v2", nodes=[
        Node(id="body_start", kind="start"),
        Node(id="produce", kind="task", inputs=["current", "item_result"], outputs=["item_result"],
            config={"prompt": "Produce the synthetic item result"}),
        Node(id="update", kind="task", inputs=["item_result"], outputs=["item_result"],
            config={"prompt": "Update the synthetic item result"}),
        Node(id="body_end", kind="end"),
    ], flows=[Flow(id="produce_flow", source="body_start", target="produce"),
        Flow(id="update_flow", source="produce", target="update"), Flow(id="return_flow", source="update", target="body_end")])
    return graph


def test_subprocess_multi_instance_binds_its_output_to_a_visible_data_object():
    graph = subprocess_result_workflow([1, 2], False)
    xml = to_bpmn(graph)
    bpmn = f"{{{BPMN}}}"
    process = ElementTree.fromstring(xml).find(bpmn + "process")
    collection = next(obj for obj in process.findall(bpmn + "dataObject") if obj.get("name") == "batch_results")
    subprocess = process.find(bpmn + "subProcess")
    marker = subprocess.find(bpmn + "multiInstanceLoopCharacteristics")
    assert marker.findtext(bpmn + "loopDataOutputRef") == collection.get("id")
    assert marker.find(bpmn + "outputDataItem").get("name") == "item_result"
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "items", "threshold"), [
    (True, [1, 3, 1], None), (False, [1, 3, 5], None), (False, [1, 3, 5], 1), (False, [], None),
])
async def test_subprocess_multi_instance_keeps_outputs_local_until_each_instance_finishes(db, native, sequential, items, threshold):
    agent, _ = native
    owner_id = agent.id
    graph = subprocess_result_workflow(items, sequential, threshold)
    definition = await create(actor_agent_id=owner_id, title="Synthetic scoped outputs", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        if "current" in attempt.input:
            assert "item_result" not in attempt.input
            return {"item_result": integer(attempt.input["current"]["value"] * 10)}
        return {"item_result": integer(attempt.input["item_result"]["value"] + 1)}

    if not sequential and items:
        for _ in range(16):
            await tick_run(db, run_id, result=result, complete_attempt=lambda attempt: "current" in attempt.input)
            updates = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
                ProcessNodeRun.node_key == "update").order_by(ProcessNodeRun.admission_order)))
            if len(updates) == len(items) and all(attempt.work_id for attempt in updates):
                break
        else:
            pytest.fail("The subprocess instances did not reach the update step")
        data = (await read_run_data(run_id, owner_id))["data"]
        assert {"batch_results", "item_result"}.isdisjoint(data)
        last = updates[-1].id
        await tick_run(db, run_id, result=result, complete_attempt=lambda attempt: attempt.id == last)
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    finished = await finish_run(db, run_id, result=result, max_ticks=80)
    assert finished.status == "success", finished.error_message
    expected = [integer(10 * item + 1) for item in (items[-1:] if threshold else items)]
    assert finished.output == {"batch_results": {"type": "array", "value": expected}}
    assert "item_result" not in (await read_run_data(run_id, owner_id))["data"]


@pytest.mark.asyncio
async def test_nested_subprocesses_can_bind_the_same_scalar_in_separate_scopes(db, native):
    owner, _ = native
    graph = subprocess_result_workflow([2, 4], True)
    graph.variables.append(Variable(name="inner_results", type="array", nullable=False))
    body = graph.node("repeat").body
    inner_graph = Workflow(schema_version="galaris.bpmn/v2", nodes=[
        Node(id="inner_start", kind="start"),
        Node(id="inner_work", kind="task", inputs=["item_result"], outputs=["item_result"], config={"prompt": "Produce a nested value"}),
        Node(id="inner_end", kind="end"),
    ], flows=[Flow(id="inner_work", source="inner_start", target="inner_work"),
        Flow(id="inner_done", source="inner_work", target="inner_end")])
    body.nodes.append(Node(id="inner_repeat", kind="for", body=inner_graph, multi_instance=MultiInstanceCardinality(
        cardinality=1, output={"array_variable": "inner_results", "item_variable": "item_result"})))
    body.flows[1].target = "inner_repeat"
    body.flows.append(Flow(id="after_inner", source="inner_repeat", target="update"))
    graph.node("end").outputs.append("inner_results")
    definition = await create(actor_agent_id=owner.id, title="Synthetic nested outputs", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        if "current" in attempt.input:
            return {"item_result": attempt.input["current"]}
        if "item_result" in attempt.input:
            return {"item_result": integer(attempt.input["item_result"]["value"] + 1)}
        return {"item_result": integer(99)}

    finished = await finish_run(db, launched.run_id, result=result, max_ticks=90)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(3), integer(5)]},
        "inner_results": {"type": "array", "value": [integer(99)]}}


@pytest.mark.asyncio
@pytest.mark.parametrize("produce_output", [True, False])
async def test_subprocess_must_finish_with_an_unambiguous_scoped_output(db, native, produce_output):
    owner, _ = native
    graph = subprocess_result_workflow([1], False)
    body = graph.node("repeat").body
    body.nodes.extend([Node(id="fork", kind="parallel"), Node(id="second_end", kind="end")])
    body.node("update").inputs = []
    body.flows = [Flow(id="split", source="body_start", target="fork"),
        Flow(id="left", source="fork", target="produce"), Flow(id="right", source="fork", target="update"),
        Flow(id="left_end", source="produce", target="body_end"), Flow(id="right_end", source="update", target="second_end")]
    definition = await create(actor_agent_id=owner.id, title="Synthetic ambiguous outputs", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(launched.run_id)
        attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id)))
        if len(attempts) == 2 and all(attempt.work_id for attempt in attempts):
            break
    else:
        pytest.fail("Both branches must be admitted before they produce a result")

    def result(attempt):
        return {"item_result": integer(1 if attempt.input else 2)} if produce_output else {}

    finished = await finish_run(db, launched.run_id, result=result)
    assert finished.status == "error"
    assert ("Concurrent instance writes" if produce_output else "missing multi-instance output") in finished.error_message
    data = (await read_run_data(launched.run_id, owner.id))["data"]
    assert {"batch_results", "item_result"}.isdisjoint(data)
    assert "end" not in (await inspect_run(launched.run_id, owner.id))["node_statuses"]


@pytest.mark.parametrize("source", ["collection", "cardinality"])
def test_work_multi_instance_output_uses_a_bpmn_collection_association(source):
    graph = work_result_workflow([2, 3], False, source)
    xml = to_bpmn(graph)
    bpmn = f"{{{BPMN}}}"
    process = ElementTree.fromstring(xml).find(bpmn + "process")
    collection = next(obj for obj in process.findall(bpmn + "dataObject") if obj.get("name") == "batch_results")
    activity = process.find(bpmn + "task")
    data_output = activity.find(f"{bpmn}ioSpecification/{bpmn}dataOutput")
    marker = activity.find(bpmn + "multiInstanceLoopCharacteristics")
    assert data_output.get("isCollection") == "true"
    assert marker.findtext(bpmn + "loopDataOutputRef") == data_output.get("id")
    assert marker.find(bpmn + "outputDataItem").get("name") == "item_result"
    assert activity.findtext(f"{bpmn}dataOutputAssociation/{bpmn}sourceRef") == data_output.get("id")
    assert activity.findtext(f"{bpmn}dataOutputAssociation/{bpmn}targetRef") == collection.get("id")
    assert compile_bpmn(xml).model_dump() == graph.model_dump()
    with pytest.raises(ValueError, match="output association"):
        compile_bpmn(xml.replace(f">{collection.get('id')}</bpmn:targetRef>", ">missing</bpmn:targetRef>"))


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "items", "threshold"), [
    (True, [3, 2, 3], None), (False, [3, 2, 4], None), (False, [3, 2, 4], 1), (False, [], None),
])
async def test_work_multi_instance_publishes_only_completed_outputs_in_instance_order(db, native, sequential, items, threshold):
    agent, _ = native
    owner_id = agent.id
    graph = work_result_workflow(items, sequential, "collection", threshold)
    definition = await create(actor_agent_id=owner_id, title="Synthetic result collection", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        return {"item_result": integer(2 * attempt.input["current"]["value"])}

    if not sequential and items:
        for _ in range(9):
            await process_service.refresh_run(run_id)
            attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id)
                .order_by(ProcessNodeRun.admission_order)))
            if len(attempts) == len(items) and all(attempt.work_id for attempt in attempts):
                break
        else:
            pytest.fail("The work item instances were not admitted")
        last = attempts[-1].id
        await tick_run(db, run_id, result=result, complete_attempt=lambda attempt: attempt.id == last)
        if threshold is None:
            data = (await read_run_data(run_id, owner_id))["data"]
            assert {"batch_results", "item_result"}.isdisjoint(data)
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    finished = await finish_run(db, run_id, result=result)
    assert finished.status == "success", finished.error_message
    expected = [integer(2 * item) for item in (items[-1:] if threshold else items)]
    assert finished.output == {"batch_results": {"type": "array", "value": expected}}
    data = (await read_run_data(run_id, owner_id))["data"]
    assert "item_result" not in data


@pytest.mark.asyncio
@pytest.mark.parametrize("sequential", [True, False])
async def test_formal_completion_reads_current_items_counters_and_private_outputs_after_restart(db, native, sequential):
    owner, _ = native
    owner_id = owner.id
    graph = work_result_workflow([3, 2, 4], sequential, "collection")
    graph.node("repeat").multi_instance.completion_condition = EventExpression(
        expression=f"""$loopCounter > 0 and $numberOfCompletedInstances >= 2
        and $numberOfTerminatedInstances = 0 and count($loopDataInput) = 3
        and $numberOfInstances = $numberOfCompletedInstances + $numberOfActiveInstances + $numberOfTerminatedInstances
        and spec:getActivityInstanceAttribute('repeat', 'numberOfActiveInstances') = {0 if sequential else 1}
        and $outputDataItem = 2 * $inputDataItem and sum($loopDataOutput) >= 10
        and sum($loopDataOutput[1]) = 6""", namespaces={"spec": BPMN})
    record = await create(actor_agent_id=owner_id, title="Synthetic completion based on response data", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=record.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        return {"item_result": integer(2 * attempt.input["current"]["value"])}

    first_value = 3 if sequential else 4
    query = select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "repeat",
        ProcessNodeRun.context.has_key("iteration_output"))
    for _ in range(12):
        observed = await tick_run(db, run_id, result=result,
            complete_attempt=lambda attempt: attempt.input["current"]["value"] == first_value)
        assert observed.status not in process_service.TERMINAL_STATUSES, observed.error_message
        if await db.scalar(query) is not None:
            break
    else:
        pytest.fail("The first synthetic completion was not recorded")
    assert "batch_results" not in (await read_run_data(run_id, owner_id))["data"]
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    next_value = 2 if sequential else 3
    finished = await finish_run(db, run_id, result=result,
        complete_attempt=lambda attempt: attempt.input["current"]["value"] == next_value)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(6), integer(4 if sequential else 8)]}}
    assert len(list(await db.scalars(query))) == 2
    if not sequential:
        assert await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run_id,
            ProcessNodeRun.node_key == "repeat", ProcessNodeRun.status == "cancelled")) is not None


@pytest.mark.asyncio
async def test_formal_subprocess_completion_reads_the_final_scoped_output(db, native):
    owner, _ = native
    graph = subprocess_result_workflow([2, 4], True)
    graph.node("repeat").multi_instance.completion_condition = EventExpression(
        expression="number(bpmn:getDataOutput('item_result')) = 21 and sum($loopDataOutput) = 21")
    record = await create(actor_agent_id=owner.id, title="Synthetic scoped predicate", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        if "current" in attempt.input:
            return {"item_result": integer(10 * attempt.input["current"]["value"])}
        return {"item_result": integer(attempt.input["item_result"]["value"] + 1)}

    finished = await finish_run(db, launched.run_id, result=result)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(21)]}}


@pytest.mark.asyncio
@pytest.mark.parametrize("repeated", [False, True], ids=["single-fields", "repeated-fields"])
async def test_multi_instance_completion_reads_structured_fields_in_the_current_item_and_collections(db, native, repeated):
    owner, _ = native
    graph = work_result_workflow([], True, "collection")

    def item(status, amount, code):
        fields = {"status": {"type": "string", "value": status},
            "details": {"type": "object", "value": {"amount": integer(amount)}},
            "ticket": {"type": "object", "value": {"code": {"type": "string", "value": code}}}}
        if repeated:
            fields["measure"] = {"type": "array", "value": [integer(amount), integer(amount + 10)]}
            fields["line"] = {"type": "array", "value": [
                {"type": "object", "value": {"amount": integer(value)}} for value in (amount, amount + 1)]}
        return {"type": "object", "value": fields}

    source = [item("ready", 3, "in3"), item("ready", 4, "approved"), item("queued", 5, "in5")]
    graph.variables[0] = Variable(name="batches", type="array", nullable=False, default={"type": "array", "value": source})
    graph.variables[1] = Variable(name="current", type="object", nullable=False)
    graph.variables[-2] = Variable(name="item_result", type="object", nullable=False)
    amount = "field[@name='details']/field[@name='amount']"
    code = "field[@name='ticket']/field[@name='code']"
    condition = (
        f"$inputDataItem/{code} = 'approved' and $outputDataItem/{amount} = 8 "
        "and count($loopDataInput[field[@name='status'] = 'ready']) = 2 "
        f"and sum($loopDataOutput/{amount}) = 14")
    if repeated:
        measures = "field[@name='measure']/item"
        condition += (f" and $inputDataItem/{measures}[last()] = 14 "
            f"and count($loopDataInput/{measures}[1]) = 3 and sum(($loopDataInput/{measures})[2]) = 13 "
            f"and $outputDataItem/field[@name='line']/item[2]/field[@name='amount'] = 9 "
            f"and sum($loopDataOutput/{measures}[1]) = 14")
    graph.node("repeat").multi_instance.completion_condition = EventExpression(expression=condition)
    record = await create(actor_agent_id=owner.id, title="Synthetic structured completion", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        value = unwrap(attempt.input["current"])["details"]["amount"]
        return {"item_result": item("done", value * 2, f"out{value}")}

    finished = await finish_run(db, launched.run_id, result=result)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [item("done", 6, "out3"), item("done", 8, "out4")]}}


@pytest.mark.asyncio
@pytest.mark.parametrize("sequential", [True, False], ids=["sequential", "parallel"])
async def test_terminate_counts_only_the_affected_subprocess_instance(db, native, sequential):
    owner, _ = native
    graph = subprocess_result_workflow([3, 4, 5], sequential)
    repeat = graph.node("repeat")
    repeat.body.nodes.extend([Node(id="check", kind="if", exclusive_gateway=ExclusiveGateway(default_flow="produce_flow")),
        Node(id="stop_item", kind="end", end_event="terminate")])
    repeat.body.flows[0].source = "check"
    repeat.body.flows.extend([Flow(id="check_flow", source="body_start", target="check"),
        Flow(id="stop_flow", source="check", target="stop_item", condition="$current = 3")])
    repeat.multi_instance.completion_condition = EventExpression(expression=(
        "$numberOfTerminatedInstances = 1 and $numberOfCompletedInstances = 1 "
        f"and $numberOfInstances = {2 if sequential else 3} "
        f"and $numberOfActiveInstances = {0 if sequential else 1} and sum($loopDataOutput) = 41"))
    record = await create(actor_agent_id=owner.id, title="Synthetic MI Terminate", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    termination = select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == launched.run_id,
        ProcessNodeRun.node_key == "stop_item", ProcessNodeRun.status == "success")
    for _ in range(12):
        await tick_run(db, launched.run_id, complete_attempt=lambda _: False)
        if await db.scalar(termination) is not None:
            break
    else:
        pytest.fail("Terminate did not finish the first subprocess instance")

    def result(attempt):
        if "current" in attempt.input:
            return {"item_result": integer(10 * attempt.input["current"]["value"])}
        return {"item_result": integer(attempt.input["item_result"]["value"] + 1)}

    finished = await finish_run(db, launched.run_id, result=result, complete_attempt=lambda attempt:
        attempt.input.get("current", {}).get("value") == 4 or attempt.input.get("item_result", {}).get("value") == 40)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(41)]}}


@pytest.mark.asyncio
async def test_completion_expression_that_returns_text_does_not_publish_a_collection(db, native):
    owner, _ = native
    graph = work_result_workflow([3, 2], True, "collection")
    graph.node("repeat").multi_instance.completion_condition = EventExpression(expression="'enough'")
    record = await create(actor_agent_id=owner.id, title="Synthetic invalid completion result", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    finished = await finish_run(db, launched.run_id, result={"item_result": integer(7)})
    assert finished.status == "error" and "must return a Boolean" in finished.error_message
    assert "batch_results" not in finished.data


@pytest.mark.asyncio
@pytest.mark.parametrize("conflict", [True, False])
async def test_work_multi_instance_does_not_publish_an_incomplete_or_conflicting_collection(db, native, conflict):
    agent, _ = native
    owner_id = agent.id
    graph = work_result_workflow([1, 2], True, "collection")
    definition = await create(actor_agent_id=owner_id, title="Synthetic rejected collection", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(8):
        await process_service.refresh_run(run_id)
        if await db.scalar(select(ProcessNodeAttempt.work_id).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id)):
            break
    else:
        pytest.fail("The first instance was not admitted")
    external_value = {"type": "array", "value": [integer(42)]}
    if conflict:
        await integrate_workflow_values(run_id, command="other-branch", baseline={},
            changes={"batch_results": external_value}, files=[])

    def result(attempt):
        current = attempt.input["current"]
        return {"item_result": current} if conflict or current == integer(1) else {}

    finished = await finish_run(db, run_id, result=result)
    assert finished.status == "error"
    assert ("Concurrent workflow writes" if conflict else "missing multi-instance output") in finished.error_message
    data = (await read_run_data(run_id, owner_id))["data"]
    assert data.get("batch_results") == (external_value if conflict else None)
    assert "item_result" not in data
    assert "end" not in (await inspect_run(run_id, owner_id))["node_statuses"]


def test_work_collection_uses_an_activity_input_and_a_data_association():
    graph = work_collection_workflow([1, 2], False)
    xml = to_bpmn(graph)
    bpmn = f"{{{BPMN}}}"
    process = ElementTree.fromstring(xml).find(bpmn + "process")
    collection = process.find(bpmn + "dataObject")
    activity = process.find(bpmn + "task")
    data_input = activity.find(f"{bpmn}ioSpecification/{bpmn}dataInput")
    assert data_input.get("isCollection") == "true"
    assert activity.findtext(f"{bpmn}multiInstanceLoopCharacteristics/{bpmn}loopDataInputRef") == data_input.get("id")
    assert activity.findtext(f"{bpmn}dataInputAssociation/{bpmn}sourceRef") == collection.get("id")
    assert activity.findtext(f"{bpmn}dataInputAssociation/{bpmn}targetRef") == data_input.get("id")
    assert compile_bpmn(xml).model_dump() == graph.model_dump()
    with pytest.raises(ValueError, match="single collection input association"):
        compile_bpmn(xml.replace("<bpmn:targetRef>", "<bpmn:sourceRef>").replace("</bpmn:targetRef>", "</bpmn:sourceRef>"))
    graph.node("repeat").outputs.append("current")
    with pytest.raises(ValueError, match="item variable is read-only"):
        validate_graph(graph)


def variable_cardinality_xml(*, work=False, sequential=False, expression="$instance_count", count_type="int"):
    graph = work_collection_workflow([], sequential) if work else collection_workflow([])
    graph.node("repeat").multi_instance = MultiInstanceCardinality(cardinality=3, is_sequential=sequential)
    graph.variables.append(Variable(name="instance_count", type=count_type, nullable=True))
    return to_bpmn(graph).replace(">3</bpmn:loopCardinality>", f">{expression}</bpmn:loopCardinality>")


@pytest.mark.parametrize("task", [True, False])
def test_bpmn_variable_cardinality_round_trips_for_both_activity_shapes(work):
    graph = compile_bpmn(variable_cardinality_xml(work=work))
    assert graph.node("repeat").multi_instance.model_dump() == {"count_variable": "instance_count", "is_sequential": False}
    exported = to_bpmn(graph)
    expression = next(ElementTree.fromstring(exported).iter(f"{{{BPMN}}}loopCardinality"))
    assert expression.text == "number($instance_count)"
    assert expression.get("language") == XPATH
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


def test_bpmn_cardinality_language_can_override_the_definitions_default():
    xml = variable_cardinality_xml().replace("<bpmn:definitions ", '<bpmn:definitions expressionLanguage="urn:foreign" ', 1)
    with pytest.raises(ValueError, match="unsupported multi-instance cardinality expression language"):
        compile_bpmn(xml)
    explicit = xml.replace("<bpmn:loopCardinality ", f'<bpmn:loopCardinality language="{XPATH}" ', 1)
    assert compile_bpmn(explicit).model_dump() == compile_bpmn(variable_cardinality_xml()).model_dump()


@pytest.mark.parametrize(("expression", "count_type"), [("$undeclared", "int"), ("$instance_count", "float")])
def test_bpmn_variable_cardinality_requires_a_declared_integer(expression, count_type):
    with pytest.raises(ValueError, match="requires a declared integer variable"):
        compile_bpmn(variable_cardinality_xml(expression=expression, count_type=count_type))


def test_sequential_multi_instance_bpmn_roundtrip_uses_standard_elements():
    cardinality = compile_bpmn(cardinality_xml(3))
    assert cardinality.node("Repeat").multi_instance.model_dump() == {"cardinality": 3}
    assert compile_bpmn(to_bpmn(cardinality)).model_dump() == cardinality.model_dump()
    graph = collection_workflow([1, 4])
    xml = to_bpmn(graph)
    process = ElementTree.fromstring(xml).find(f"{{{BPMN}}}process")
    marker = process.find(f"{{{BPMN}}}subProcess/{{{BPMN}}}multiInstanceLoopCharacteristics")
    collection = process.find(f"{{{BPMN}}}dataObject")
    assert marker.get("isSequential") == "true"
    assert marker.findtext(f"{{{BPMN}}}loopDataInputRef") == collection.get("id")
    assert collection.get("isCollection") == "true"
    assert marker.find(f"{{{BPMN}}}inputDataItem").get("name") == "current"
    assert compile_bpmn(xml).model_dump() == graph.model_dump()
    graph.node("repeat").body.node("work").outputs.append("current")
    with pytest.raises(ValueError, match="item variable is read-only"):
        validate_graph(graph)


@pytest.mark.parametrize("mode", ["false", "0", None])
def test_bpmn_parallel_cardinality_is_preserved_including_the_xml_default(mode):
    graph = compile_bpmn(cardinality_xml(3, mode))
    assert graph.node("Repeat").multi_instance.model_dump() == {"cardinality": 3, "is_sequential": False}
    exported = to_bpmn(graph)
    assert 'isSequential="false"' in exported
    assert compile_bpmn(exported).model_dump() == graph.model_dump()


@pytest.mark.parametrize("xml, message", [
    (cardinality_xml(3, "unknown"), "invalid multi-instance isSequential"),
    (cardinality_xml(3).replace("</loopCardinality>", "</loopCardinality><completionCondition>true</completionCondition>"),
        "unsupported multi-instance completion condition"),
    (cardinality_xml(3).replace("<loopCardinality>3", "<loopCardinality>count($items)"), "requires a declared BPMN variable items"),
    (cardinality_xml(3).replace("<subProcess", "<exclusiveGateway").replace("</subProcess>", "</exclusiveGateway>"), "requires a BPMN activity"),
])
def test_executable_import_rejects_unsupported_multi_instance_instead_of_running_once(xml, message):
    with pytest.raises(ValueError, match=message):
        compile_bpmn(xml)


@pytest.mark.asyncio
@pytest.mark.parametrize("count", [0, 3])
async def test_bpmn_cardinality_executes_each_instance_before_continuation(db, native, count):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic cardinality", xml=cardinality_xml(count))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    occurrences = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert [node.node_key for node in occurrences] == ["Entry", "Repeat", *(["BodyStart", "BodyEnd"] * count), "Exit"]
    assert [node.context["foreach_index"] for node in occurrences if node.node_key == "BodyStart"] == list(range(count))


@pytest.mark.asyncio
@pytest.mark.parametrize("items", [[], [2, 4, 2]])
async def test_bpmn_collection_is_frozen_and_restores_the_outer_item_after_execution(db, native, items):
    owner, _ = native
    definition = await create(actor_agent_id=owner.id, title="Synthetic collection loop", graph=collection_workflow(items))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def exhaust_source(attempt):
        return {"total": integer(attempt.input["total"]["value"] + attempt.input["current"]["value"]),
            "batches": {"type": "array", "value": []}}

    if items:
        for _ in range(12):
            await tick_run(db, launched.run_id, result=exhaust_source)
            if await db.scalar(select(ProcessNodeAttempt.id).join(ProcessNodeRun)
                    .where(ProcessNodeRun.run_id == launched.run_id).limit(1)):
                break
        else:
            pytest.fail("The first iteration was not admitted")
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    result = await finish_run(db, launched.run_id, result=exhaust_source)
    assert result.status == "success", result.error_message
    assert result.output == {"current": integer(99), "total": integer(sum(items))}
    attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun)
        .where(ProcessNodeRun.run_id == launched.run_id).order_by(ProcessNodeRun.admission_order)))
    assert [attempt.input["current"] for attempt in attempts] == [integer(item) for item in items]


@pytest.mark.asyncio
@pytest.mark.parametrize("count", [0, 53])
async def test_parallel_bpmn_cardinality_resumes_admission_after_engine_recreation(db, native, count):
    owner, _ = native
    owner_id = owner.id
    definition = await create(actor_agent_id=owner_id, title="Parallel cardinality", xml=cardinality_xml(count, None))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    async def occurrences(key):
        return list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id,
            ProcessNodeRun.node_key == key).order_by(ProcessNodeRun.admission_order)))

    if count:
        await control_run(launched.run_id, owner_id, "breakpoints", ["Repeat"])
        for _ in range(10):
            run = await process_service.refresh_run(launched.run_id)
            if run.engine_metadata["native"]["paused"]:
                break
        else:
            pytest.fail("The multi-instance breakpoint was not reached")
        await control_run(launched.run_id, owner_id, "step")
        for _ in range(10):
            await process_service.refresh_run(launched.run_id)
            admitted = await occurrences("BodyStart")
            if admitted:
                break
        else:
            pytest.fail("No parallel instances were admitted")
        assert 1 < len(admitted) < count
        assert await occurrences("Exit") == []
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()
        for _ in range(25):
            run = await process_service.refresh_run(launched.run_id)
            if (await occurrences("Repeat"))[0].status == "success":
                break
        else:
            pytest.fail("A step did not complete the parallel subprocess")
        exits = await occurrences("Exit")
        assert len(exits) == 1 and exits[0].status == "ready"
        assert run.engine_metadata["native"]["paused"]
        await control_run(launched.run_id, owner_id, "resume")

    result = await finish_run(db, launched.run_id)
    assert result.status == "success", result.error_message
    assert [start.context["foreach_index"] for start in await occurrences("BodyStart")] == list(range(count))
    ends = await occurrences("BodyEnd")
    exits = await occurrences("Exit")
    assert len(ends) == count
    assert len(exits) == 1
    assert all(end.status == "success" and end.finished_at <= exits[0].finished_at for end in ends)


@pytest.mark.asyncio
@pytest.mark.parametrize("cancel", [False, True])
async def test_parallel_collection_keeps_instance_joins_local_and_waits_for_all_work(db, native, cancel):
    owner, _ = native
    graph = collection_workflow([2, 4, 2])
    repeat = graph.node("repeat")
    repeat.multi_instance.is_sequential = False
    body = repeat.body
    work = body.node("work")
    work.inputs, work.outputs = ["current"], []
    body.nodes.append(Node(id="audit", kind="task", inputs=["current"], config={"prompt": "Audit the synthetic batch"}))
    body.flows.extend([Flow(id="audit_work", source="body_start", target="audit"),
        Flow(id="finish_audit", source="audit", target="body_end")])
    definition = await create(actor_agent_id=owner.id, title="Parallel collection", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    for _ in range(12):
        running = await process_service.refresh_run(launched.run_id)
        attempts = list((await db.execute(select(ProcessNodeRun, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == launched.run_id))).all())
        if len(attempts) == 6:
            break
    else:
        pytest.fail("The parallel activities did not run concurrently")
    assert running.status == "running"
    assert {(node.context["foreach_index"], node.node_key, attempt.input["current"]["value"])
        for node, attempt in attempts} == {(index, name, value) for index, value in enumerate([2, 4, 2])
            for name in ["work", "audit"]}
    assert all(attempt.work_id is not None for _, attempt in attempts)

    if cancel:
        await process_service.cancel_run(launched.run_id)
    else:
        first_instance = {attempt.id for node, attempt in attempts if node.context["foreach_index"] == 0}
        for _ in range(4):
            running = await tick_run(db, launched.run_id, result={}, complete_attempt=lambda attempt: attempt.id in first_instance)
        assert running.status == "running"
        partial = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id,
            ProcessNodeRun.node_key.in_(["body_end", "end"]))))
        assert {node.context["foreach_index"] for node in partial
            if node.node_key == "body_end" and node.output is not None} == {0}
        assert not any(node.node_key == "end" for node in partial)
    result = await finish_run(db, launched.run_id, result={})
    assert result.status == ("cancelled" if cancel else "success"), result.error_message
    nodes = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id)))
    assert [node.status for node in nodes if node.node_key == "end"] == ([] if cancel else ["success"])
    if not cancel:
        assert result.output == {"current": integer(99), "total": integer(0)}
        converged = [node for node in nodes if node.node_key == "body_end" and node.output is not None]
        assert sorted(node.context["foreach_index"] for node in converged) == [0, 1, 2]


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "items", "cancel"), [
    (True, [4, 2, 4], False), (False, [4, 2, 4], False), (False, [4, 2, 4], True), (False, [], False),
])
async def test_direct_multi_instance_work_executes_and_continues_once(db, native, sequential, items, cancel):
    owner, _ = native
    owner_id = owner.id
    graph = work_collection_workflow(items, sequential)
    definition = await create(actor_agent_id=owner_id, title="Synthetic repeated work", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    async def work_attempts():
        return list((await db.execute(select(ProcessNodeRun, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id).order_by(ProcessNodeRun.admission_order))).all())

    if items:
        expected_active = 1 if sequential else len(items)
        for _ in range(9):
            await process_service.refresh_run(run_id)
            active = await work_attempts()
            if len(active) == expected_active and all(attempt.work_id is not None for _, attempt in active):
                break
        else:
            pytest.fail("The expected work instances were not admitted")
        assert (await inspect_run(run_id, owner_id))["node_statuses"]["repeat"] == "waiting"
        if not sequential and not cancel:
            # Completing the last admitted instance leaves the activity waiting.
            last = active[-1][1].id
            await tick_run(db, run_id, result={}, complete_attempt=lambda attempt: attempt.id == last)
            assert (await inspect_run(run_id, owner_id))["node_statuses"]["repeat"] == "waiting"
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()
    if cancel:
        await process_service.cancel_run(run_id)

    result = await finish_run(db, run_id, result={})
    assert result.status == ("cancelled" if cancel else "success"), result.error_message
    attempts = await work_attempts()
    assert [attempt.input["current"] for _, attempt in attempts] == [integer(item) for item in items]
    assert [occurrence.context["foreach_index"] for occurrence, _ in attempts] == list(range(len(items)))
    assert len({attempt.work_id for _, attempt in attempts}) == len(items)
    inspection = await inspect_run(run_id, owner_id)
    assert inspection["node_statuses"]["repeat"] == result.status
    if cancel:
        assert "end" not in inspection["node_statuses"]
    else:
        assert result.output == {"current": integer(99), "total": integer(0)}
        assert sum(node["node_key"] == "end" for node in inspection["nodes"]) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize(("sequential", "count"), [(True, 2), (False, 2), (False, 0)])
async def test_direct_multi_instance_work_runs_the_imported_cardinality(db, native, sequential, count):
    owner, _ = native
    xml = work_xml(f'<multiInstanceLoopCharacteristics isSequential="{str(sequential).lower()}">'
        f'<loopCardinality>{count}</loopCardinality></multiInstanceLoopCharacteristics>')
    definition = await create(actor_agent_id=owner.id, title="Synthetic work count", xml=xml)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id, result={})
    assert result.status == "success", result.error_message
    inspection = await inspect_run(launched.run_id, owner.id)
    assert [node["node_key"] for node in inspection["nodes"]] == ["Entry", *(["Repeat"] * (1 + count)), "Exit"]
    attempts = await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun)
        .where(ProcessNodeRun.run_id == launched.run_id))
    assert len({attempt.work_id for attempt in attempts}) == count


@pytest.mark.asyncio
@pytest.mark.parametrize(("task", "sequential", "count"), [(True, True, 3), (False, False, 53)])
@pytest.mark.parametrize("computed", [False, True])
async def test_dynamic_cardinality_is_fixed_before_the_first_instance_and_survives_restart(db, native, work, sequential, count, computed):
    owner, _ = native
    owner_id = owner.id
    formula = "$instance_count + 1" if computed else "$instance_count"
    graph = compile_bpmn(variable_cardinality_xml(work=work, sequential=sequential, expression=formula))
    graph.node("start").inputs.append("instance_count")
    graph.node("end").outputs = ["instance_count"]
    activity = graph.node("repeat")
    if activity.body is not None:
        activity.body.nodes = [node for node in activity.body.nodes if node.kind != "task"]
        activity.body.flows = [Flow(id="finish_body", source="body_start", target="body_end")]
    definition = await create(actor_agent_id=owner_id, title="Synthetic variable cardinality", graph=graph)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
        input_data={"instance_count": integer(count - 1 if computed else count)})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    async def instances():
        occurrences = await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
            ProcessNodeRun.node_key == ("repeat" if work else "body_start")).order_by(ProcessNodeRun.admission_order))
        return [item.context["foreach_index"] for item in occurrences if "foreach_index" in item.context]

    for _ in range(9):
        await process_service.refresh_run(run_id)
        admitted = await instances()
        if admitted:
            break
    else:
        pytest.fail("No instances were admitted")
    assert 0 < len(admitted) < count
    workspace = await read_run_data(run_id, owner_id)
    await integrate_workflow_values(run_id, command="synthetic-concurrent-output", baseline=workspace["data"],
        changes={"instance_count": integer(1)}, files=[], actor_agent_id=owner_id)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    result = await finish_run(db, run_id, result={})
    assert result.status == "success", result.error_message
    assert result.output == {"instance_count": integer(1)}
    assert await instances() == list(range(count))


def cardinality_from_input_xml():
    xml = subprocess_xml(f"""<multiInstanceLoopCharacteristics isSequential="true">
      <loopCardinality id="calculate_count" xmlns:m="{BPMN}">count(m:getDataInput('BatchPort')/item) + 1</loopCardinality>
    </multiInstanceLoopCharacteristics>""")
    return (xml.replace("<process id=", '<itemDefinition id="BatchText" isCollection="true" '
        'xmlns:xs="http://www.w3.org/2001/XMLSchema" structureRef="xs:string"/><process id=')
        .replace('<startEvent id="Entry"/>', """<ioSpecification>
          <dataInput id="BatchPort" name="batch" itemSubjectRef="BatchText" isCollection="true"/>
          <inputSet><dataInputRefs>BatchPort</dataInputRefs></inputSet><outputSet/>
        </ioSpecification><startEvent id="Entry"/>"""))


def test_calculated_cardinality_preserves_xpath_identifier_and_property_references_after_edit():
    source = subprocess_xml(f"""<multiInstanceLoopCharacteristics isSequential="true">
      <loopCardinality id="calculate_count" xmlns:m="{BPMN}">number(m:getProcessProperty('Ceiling')) + 1</loopCardinality>
    </multiInstanceLoopCharacteristics>""")
    xml = (source.replace("<process id=", '<itemDefinition id="Limit" '
            'xmlns:xs="http://www.w3.org/2001/XMLSchema" structureRef="xs:integer"/><process id=')
        .replace('<startEvent id="Entry"/>', '<property id="Ceiling" name="limit" itemSubjectRef="Limit"/><startEvent id="Entry"/>'))
    graph = compile_bpmn(xml)
    settings = graph.node("Repeat").multi_instance
    assert settings.cardinality_expression.expression_ref == "calculate_count"
    assert settings.properties[0].binding.ref == "Ceiling"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[0].id = "launch"
    assert compile_bpmn(edit_document_graph(xml, graph, "synthetic")).model_dump() == graph.model_dump()


@pytest.mark.asyncio
async def test_calculated_cardinality_reads_a_standard_process_input_port(db, native):
    owner, _ = native
    record = await create(actor_agent_id=owner.id, title="Synthetic count of a BPMN input", xml=cardinality_from_input_xml())
    batch = {"type": "array", "value": [{"type": "string", "value": item} for item in ("one", "two")]}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={"batch": batch})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, launched.run_id)
    assert run.status == "success", run.error_message
    starts = await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run.id, ProcessNodeRun.node_key == "BodyStart")
        .order_by(ProcessNodeRun.admission_order))
    assert [instance.context["foreach_index"] for instance in starts] == [0, 1, 2]


@pytest.mark.asyncio
@pytest.mark.parametrize("expression", ["1 div 2", "0 - 1", "true()", "'2'", "number('absent')", "9007199254740991 + 1"])
async def test_invalid_computed_cardinality_stops_before_creating_any_instance(db, native, expression):
    owner, _ = native
    source = cardinality_xml(3).replace("<loopCardinality>3", f"<loopCardinality>{expression}")
    record = await create(actor_agent_id=owner.id, title="Synthetic invalid calculated count", xml=source)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=record.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, launched.run_id)
    assert run.status == "error" and "must return a non-negative integer" in run.error_message
    assert await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == run.id,
        ProcessNodeRun.node_key == "BodyStart")) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("source", ["missing", None, -1, 0])
async def test_dynamic_cardinality_checks_the_value_before_admitting_children(db, native, source):
    owner, _ = native
    graph = compile_bpmn(variable_cardinality_xml(work=True))
    if source != "missing":
        graph.node("start").inputs.append("instance_count")
    definition = await create(actor_agent_id=owner.id, title="Synthetic cardinality edge case", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={} if source == "missing" else {"instance_count": integer(source)})
    await process_service.process_start_jobs(engine_code="galaris")
    result = await finish_run(db, launched.run_id)
    if source == 0:
        assert result.status == "success", result.error_message
    else:
        assert result.status == "error"
        assert "instance_count must contain a non-negative integer" in result.error_message
    inspection = await inspect_run(launched.run_id, owner.id)
    assert [node["node_key"] for node in inspection["nodes"]] == ["start", "repeat", *(["end"] if source == 0 else [])]


@pytest.mark.asyncio
@pytest.mark.parametrize(("task", "count", "threshold", "expected"), [
    (True, 5, 2, 2), (False, 5, 2, 2), (False, 1, 4, 1), (True, 0, 2, 0),
])
async def test_sequential_completion_condition_stops_admission_and_continues_once(db, native, work, count, threshold, expected):
    owner, _ = native
    owner_id = owner.id
    xml = early_completion_xml(work=work, count=count, threshold=threshold)
    definition = await create(actor_agent_id=owner_id, title="Synthetic early completion", xml=xml)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    if expected > 1:
        for _ in range(12):
            await tick_run(db, run_id, result={})
            completed = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
                ProcessNodeRun.node_key == ("Repeat" if work else "BodyEnd"), ProcessNodeRun.status == "success")))
            if sum("foreach_index" in occurrence.context for occurrence in completed) == 1:
                break
        else:
            pytest.fail("The first instance did not complete before restart")
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    result = await finish_run(db, run_id, result={})
    assert result.status == "success", result.error_message
    inspection = await inspect_run(run_id, owner_id)
    instances = [node for node in inspection["nodes"] if node["node_key"] == ("Repeat" if work else "BodyEnd")]
    assert len(instances) == expected + int(work)
    assert len([node for node in inspection["nodes"] if node["node_key"] == "Exit"]) == 1


@pytest.mark.asyncio
async def test_parallel_completion_waits_for_scoped_stop_and_leaves_other_work_running(db, native):
    owner, _ = native
    owner_id = owner.id
    graph = work_collection_workflow([1, 2, 3], False)
    graph.node("repeat").multi_instance.completion_after = 1
    graph.nodes.extend([Node(id="unrelated", kind="task", config={"prompt": "Independent synthetic work"}),
        Node(id="other_end", kind="end")])
    graph.flows.extend([Flow(id="split_other", source="start", target="unrelated"),
        Flow(id="finish_other", source="unrelated", target="other_end")])
    definition = await create(actor_agent_id=owner_id, title="Synthetic scoped stop", graph=graph)
    definition_code = definition.code
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition_code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    async def admitted():
        return list((await db.execute(select(ProcessNodeRun, ProcessNodeAttempt).join(ProcessNodeAttempt)
            .where(ProcessNodeRun.run_id == run_id).order_by(ProcessNodeRun.admission_order))).all())

    for _ in range(12):
        await process_service.refresh_run(run_id)
        rows = await admitted()
        if len(rows) == 4 and all(attempt.work_id is not None for _, attempt in rows):
            break
    else:
        pytest.fail("The parallel branch work_items were not admitted")
    repeated = [attempt for node, attempt in rows if node.node_key == "repeat"]
    first_attempt, held_work_id = repeated[0].id, repeated[1].work_id
    first_work_id, queued_work_id = repeated[0].work_id, repeated[2].work_id
    other_work_id = next(attempt.work_id for node, attempt in rows if node.node_key == "unrelated")
    held = await work_service.get_by_id(held_work_id)
    held.lease_token = uuid4()
    await db.commit()

    await tick_run(db, run_id, result={}, complete_attempt=lambda attempt: attempt.id == first_attempt)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(8):
        await process_service.refresh_run(run_id)
    inspection = await inspect_run(run_id, owner_id)
    assert "end" not in inspection["node_statuses"]
    assert (await work_service.get_by_id(first_work_id)).status == WorkStatus.SUCCESS
    assert (await work_service.get_by_id(queued_work_id)).status == WorkStatus.ERROR
    assert (await work_service.get_by_id(other_work_id)).status == WorkStatus.DISPATCH
    with pytest.raises(PermissionError, match="calling activity has stopped"):
        await process_service.start_process(agent_id=owner_id, workflow_id=definition_code, input_data={}, work_id=held_work_id)
    await db.rollback()

    held = await work_service.get_by_id(held_work_id)
    held.lease_token = None
    await db.commit()
    result = await finish_run(db, run_id, result={})
    assert result.status == "success", result.error_message
    inspection = await inspect_run(run_id, owner_id)
    assert [node["status"] for node in inspection["nodes"] if node["node_key"] == "repeat"] == [
        "success", "success", "cancelled", "cancelled",
    ]
    assert [node["node_key"] for node in inspection["nodes"]].count("end") == 1
    assert (await work_service.get_by_id(other_work_id)).status == WorkStatus.SUCCESS


@pytest.mark.asyncio
async def test_parallel_completion_threshold_counts_completions_across_admission_batches(db, native):
    owner, _ = native
    graph = collection_workflow([1] * 51)
    repeated = graph.node("repeat")
    repeated.multi_instance.is_sequential = False
    repeated.multi_instance.completion_after = 1
    repeated.body.nodes[1] = Node(id="work", kind="timer", config={"delay_seconds": 300})
    definition = await create(actor_agent_id=owner.id, title="Synthetic threshold across batches", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(18):
        await process_service.refresh_run(launched.run_id)
        inspection = await inspect_run(launched.run_id, owner.id, page_size=500)
        starts = [node for node in inspection["nodes"] if node["node_key"] == "body_start"]
        if len(starts) == 51:
            break
    else:
        pytest.fail("A completion threshold must not stop admission when no instance has finished")
    assert inspection["node_statuses"]["repeat"] == "waiting"
    assert "end" not in inspection["node_statuses"]
    await process_service.cancel_run(launched.run_id)


@pytest.mark.asyncio
async def test_parallel_completion_counts_a_subprocess_only_after_all_its_branches_finish(db, native):
    owner, _ = native
    graph = collection_workflow([1, 2])
    repeated = graph.node("repeat")
    repeated.multi_instance.is_sequential = False
    repeated.multi_instance.completion_after = 1
    repeated.body.node("work").outputs = []
    repeated.body.nodes.append(Node(id="quick_end", kind="end"))
    repeated.body.flows.append(Flow(id="quick_flow", source="body_start", target="quick_end"))
    definition = await create(actor_agent_id=owner.id, title="Synthetic two-branch scope", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")

    for _ in range(10):
        await process_service.refresh_run(run_id)
    inspection = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in inspection["nodes"] if node["node_key"] == "quick_end"] == ["success", "success"]
    assert "end" not in inspection["node_statuses"]
    first = await db.scalar(select(ProcessNodeAttempt.id).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "work",
        ProcessNodeRun.context["foreach_index"].as_integer() == 0))
    for _ in range(12):
        observed = await tick_run(db, run_id, result={}, complete_attempt=lambda attempt: attempt.id == first)
        if observed.status in process_service.TERMINAL_STATUSES:
            break
    assert observed.status == "success", observed.error_message
    inspection = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in inspection["nodes"] if node["node_key"] == "work"] == ["success", "cancelled"]
    assert [node["node_key"] for node in inspection["nodes"]].count("end") == 1


@pytest.mark.asyncio
async def test_parallel_completion_waits_for_linked_processes_in_the_remaining_instances(db, native):
    owner, _ = native
    graph = work_result_workflow([1, 2], False, "collection", threshold=1)
    repeated = graph.node("repeat")
    child_graph = Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name="item_result", type="int", nullable=False)], nodes=[
        Node(id="start", kind="start"), Node(id="work", kind="task", outputs=["item_result"], config={"prompt": "Check the synthetic item"}),
        Node(id="end", kind="end", outputs=["item_result"]),
    ], flows=[Flow(id="enter", source="start", target="work"), Flow(id="done", source="work", target="end")])
    child = await create(actor_agent_id=owner.id, title="Synthetic called process", graph=child_graph)
    repeated.kind = "call"
    repeated.inputs = []
    repeated.config = {"process_code": child.code}
    definition = await create(actor_agent_id=owner.id, title="Synthetic parallel calls", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(12):
        await process_service.refresh_run(run_id)
        children = list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run_id)
            .order_by(ProcessRun.created_at)))
        if len(children) == 2:
            break
    else:
        pytest.fail("The child processes were not admitted")
    first_id, second_id = (child.id for child in children)
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, first_id, result={"item_result": integer(10)})).status == "success"
    for _ in range(5):
        await process_service.refresh_run(run_id)
    inspection = await inspect_run(run_id, owner.id)
    assert "end" not in inspection["node_statuses"]
    assert (await process_service.refresh_run(second_id)).status == "cancelled"
    finished = await finish_run(db, run_id)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"batch_results": {"type": "array", "value": [integer(10)]}}
    inspection = await inspect_run(run_id, owner.id)
    assert [node["status"] for node in inspection["nodes"] if node["node_key"] == "repeat"] == ["success", "success", "cancelled"]
