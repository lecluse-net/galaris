from datetime import datetime, timedelta, timezone
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, Flow, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph
from app.process.models import ProcessNodeRun, ProcessRun, ProcessRunEvent, ProcessSignalDelivery, ProcessSignalStartDelivery
from app.process.native_definitions import create, update
from app.process.native_runs import inspect_run
from app.process.native_sharing import grant_agent
from app.process.signal_dispatch import deliver_process_signals, deliver_process_signal_starts

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed, launch


def signal_xml(elements: str, namespace: str = "urn:synthetic:signal") -> str:
    return f'''<definitions xmlns="{BPMN}" xmlns:local="{namespace}" targetNamespace="{namespace}">
      <signal id="Released" name="Release recorded"/>
      <signalEventDefinition id="release_event" signalRef="local:Released"/>
      <process id="signal_process" isExecutable="true">{elements}</process>
    </definitions>'''


CATCH = '<intermediateCatchEvent id="receive"><eventDefinitionRef>local:release_event</eventDefinitionRef></intermediateCatchEvent>'
RECEIVER = f'''<startEvent id="begin"/>{CATCH}<endEvent id="done"/>
  <sequenceFlow id="arm" sourceRef="begin" targetRef="receive"/>
  <sequenceFlow id="finish" sourceRef="receive" targetRef="done"/>'''

EMITTERS = {
    "intermediate": '''<startEvent id="begin"/>
        <intermediateThrowEvent id="publish"><signalEventDefinition signalRef="local:Released"/></intermediateThrowEvent>
        <endEvent id="done"/><sequenceFlow id="emit" sourceRef="begin" targetRef="publish"/>
        <sequenceFlow id="finish" sourceRef="publish" targetRef="done"/>''',
    "end": '''<startEvent id="begin"/><endEvent id="publish"><eventDefinitionRef>local:release_event</eventDefinitionRef></endEvent>
        <sequenceFlow id="emit" sourceRef="begin" targetRef="publish"/>''',
}


def test_qualified_signal_round_trip_and_edit_keep_shared_event_definition():
    xml = signal_xml(RECEIVER)
    graph = compile_bpmn(xml)
    signal = graph.node("receive").signal
    assert signal is not None and signal.reference.namespace == "urn:synthetic:signal" and signal.reference.id == "Released"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows[-1] = Flow(id="complete", source="receive", target="done")
    changed = edit_document_graph(xml, graph, "signal_process")
    assert compile_bpmn(changed).model_dump() == graph.model_dump()
    assert ET.fromstring(changed).findtext(f".//{{{BPMN}}}eventDefinitionRef") == "local:release_event"
    with pytest.raises(ValueError, match="requires a local BPMN Signal declaration"):
        compile_bpmn(xml.replace('signalRef="local:Released"', 'signalRef="local:missing"'))


@pytest.mark.asyncio
@pytest.mark.parametrize("kind", EMITTERS)
async def test_signal_wakes_all_armed_occurrences_across_runs_once_and_skips_late_waiters(db, native, kind):
    owner, other_owner = native
    owner_id = owner.id
    multiple = RECEIVER + CATCH.replace('id="receive"', 'id="also_receive"') + '''
      <endEvent id="also_done"/>
      <sequenceFlow id="also_arm" sourceRef="begin" targetRef="also_receive"/>
      <sequenceFlow id="also_finish" sourceRef="also_receive" targetRef="also_done"/>
    '''
    receiver = compile_bpmn(signal_xml(RECEIVER))
    a = await launch(owner, compile_bpmn(signal_xml(multiple)))
    b = await launch(owner, receiver)
    foreign = await launch(owner, compile_bpmn(signal_xml(RECEIVER, "urn:synthetic:other-signal")))
    shared = await create(actor_agent_id=other_owner.id, title="Synthetic differently owned receiver", graph=receiver)
    await grant_agent(shared.code, other_owner.id, owner.id)
    different_owner = await process_service.start_process(agent_id=owner.id, workflow_id=shared.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for run, node in ((a, "receive"), (a, "also_receive"), (b, "receive"), (foreign, "receive"), (different_owner.run_id, "receive")):
        await armed(db, run, node)

    sender = await launch(owner, compile_bpmn(signal_xml(EMITTERS[kind])))
    emitted = await finish_run(db, sender)
    assert emitted.status == "success", emitted.error_message
    late = await launch(owner, receiver)
    await armed(db, late, "receive")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    assert await deliver_process_signals() == 3
    assert await deliver_process_signals() == 0
    assert (await finish_run(db, a)).status == "success"
    assert (await finish_run(db, b)).status == "success"
    for run in (late, foreign, different_owner.run_id):
        snapshot = await inspect_run(run, owner_id)
        assert snapshot["node_statuses"]["receive"] == "waiting"
    deliveries = list(await db.scalars(select(ProcessSignalDelivery)))
    assert len({delivery.target_occurrence_id for delivery in deliveries}) == len(deliveries) == 3
    assert all(delivery.accepted and delivery.settled_at is not None for delivery in deliveries)


@pytest.mark.asyncio
async def test_signal_also_reaches_an_active_branch_of_its_own_run(db, native, monkeypatch):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    branches = RECEIVER + '''
      <intermediateCatchEvent id="delay"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
      <endEvent id="publish"><eventDefinitionRef>local:release_event</eventDefinitionRef></endEvent>
      <sequenceFlow id="later" sourceRef="begin" targetRef="delay"/>
      <sequenceFlow id="emit" sourceRef="delay" targetRef="publish"/>
    '''
    run = await launch(owner, compile_bpmn(signal_xml(branches)))
    await armed(db, run, "receive")
    await armed(db, run, "delay")
    clock += timedelta(seconds=6)
    for _ in range(6):
        await process_service.refresh_run(run)
        if await db.scalar(select(ProcessSignalDelivery.id)) is not None:
            break
    assert await deliver_process_signals() == 1
    assert (await finish_run(db, run)).status == "success"


@pytest.mark.asyncio
@pytest.mark.parametrize("on_time", [True, False])
async def test_signal_and_timer_race_uses_the_emission_before_the_deadline(db, native, monkeypatch, on_time):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    receiver = RECEIVER.replace('sourceRef="begin" targetRef="receive"', 'sourceRef="choice" targetRef="receive"') + '''
      <eventBasedGateway id="choice"/>
      <intermediateCatchEvent id="timer"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
      <sequenceFlow id="choose" sourceRef="begin" targetRef="choice"/>
      <sequenceFlow id="deadline" sourceRef="choice" targetRef="timer"/>
      <sequenceFlow id="timeout" sourceRef="timer" targetRef="done"/>
    '''
    run = await launch(owner, compile_bpmn(signal_xml(receiver)))
    await armed(db, run, "choice")
    clock += timedelta(seconds=2 if on_time else 6)
    emitted = await finish_run(db, await launch(owner, compile_bpmn(signal_xml(EMITTERS["end"]))))
    assert emitted.status == "success", emitted.error_message
    clock += timedelta(seconds=10)
    await process_service.refresh_run(run)
    assert await deliver_process_signals() == int(on_time)
    result = await finish_run(db, run)
    assert result.status == "success", result.error_message
    reached = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run)
        .order_by(ProcessNodeRun.admission_order)))
    assert reached == ["begin", "choice", "receive" if on_time else "timer", "done"]


MAIN = '''<startEvent id="work_start"/>
  <intermediateCatchEvent id="work_wait"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
  <endEvent id="work_end"/><sequenceFlow id="work_begin" sourceRef="work_start" targetRef="work_wait"/>
  <sequenceFlow id="work_finish" sourceRef="work_wait" targetRef="work_end"/>'''


def signal_subprocess(*, interrupting: bool, prefix: str = "handler") -> str:
    mode = str(interrupting).lower()
    return f'''<subProcess id="{prefix}" triggeredByEvent="true">
      <startEvent id="{prefix}_start" isInterrupting="{mode}"><eventDefinitionRef>local:release_event</eventDefinitionRef></startEvent>
      <endEvent id="{prefix}_end"/>
      <sequenceFlow id="{prefix}_path" sourceRef="{prefix}_start" targetRef="{prefix}_end"/>
    </subProcess>'''


def signal_scope_graph(*, boundary: bool, interrupting: bool) -> str:
    if not boundary:
        return signal_xml(MAIN + signal_subprocess(interrupting=interrupting))
    mode = str(interrupting).lower()
    return signal_xml(f'''<startEvent id="begin"/><subProcess id="work">{MAIN}</subProcess><endEvent id="done"/>
      <boundaryEvent id="handler_start" attachedToRef="work" cancelActivity="{mode}">
        <eventDefinitionRef>local:release_event</eventDefinitionRef>
      </boundaryEvent>
      <endEvent id="handler_end"/>
      <sequenceFlow id="arm" sourceRef="begin" targetRef="work"/>
      <sequenceFlow id="finish" sourceRef="work" targetRef="done"/>
      <sequenceFlow id="handler_path" sourceRef="handler_start" targetRef="handler_end"/>''')


@pytest.mark.asyncio
@pytest.mark.parametrize("boundary", [False, True], ids=["event-subprocess", "boundary"])
@pytest.mark.parametrize("interrupting", [False, True], ids=["non-interrupting", "interrupting"])
async def test_scoped_signal_preserves_its_mode_even_when_work_could_finish_before_delivery(db, native, monkeypatch, boundary, interrupting):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    graph = compile_bpmn(signal_scope_graph(boundary=boundary, interrupting=interrupting))
    exported = to_bpmn(graph)
    restored = compile_bpmn(exported)
    if boundary:
        received = restored.node("handler_start")
        assert received.cancel_activity is interrupting
        assert restored.incoming(received.id)[0].source == "work"
    else:
        received = restored.node("handler").body.node("handler_start")
        assert received.start_interrupting is interrupting and received.start_event == "signal"
    assert received.signal.reference.id == "Released"

    run = await launch(owner, restored)
    await armed(db, run, "work_wait")
    clock += timedelta(seconds=1)
    assert (await finish_run(db, await launch(owner, compile_bpmn(signal_xml(EMITTERS["end"]))))).status == "success"
    clock += timedelta(seconds=7)
    for _ in range(4):
        await process_service.refresh_run(run)
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_signals() == 1
    assert await deliver_process_signals() == 0
    result = await finish_run(db, run)
    assert result.status == "success", result.error_message
    nodes = {item.node_key: item.status for item in await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run))}
    assert nodes["handler_start"] == nodes["handler_end"] == "success"
    assert nodes["work_end"] == ("cancelled" if interrupting else "success")
    if boundary:
        assert (nodes.get("done") == "success") is not interrupting


@pytest.mark.asyncio
async def test_last_signal_end_starts_both_local_non_interrupting_subprocesses_once(db, native):
    owner, _ = native
    xml = signal_xml(EMITTERS["end"] + signal_subprocess(interrupting=False) + signal_subprocess(interrupting=False, prefix="also"))
    run = await launch(owner, compile_bpmn(xml))
    for _ in range(6):
        await process_service.refresh_run(run)
        if await db.scalar(select(ProcessSignalDelivery.id).limit(1)) is not None:
            break
    assert await deliver_process_signals() == 2
    result = await finish_run(db, run)
    assert result.status == "success", result.error_message
    assert await deliver_process_signals() == 0
    keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run)))
    assert keys.count("handler_start") == keys.count("also_start") == 1


def root_signal_start(key: str) -> str:
    return f'''<startEvent id="{key}"><eventDefinitionRef>local:release_event</eventDefinitionRef></startEvent>
      <endEvent id="{key}_done"/><sequenceFlow id="{key}_path" sourceRef="{key}" targetRef="{key}_done"/>'''


def test_root_signal_starts_survive_xml_edits_and_keep_manual_paths_separate():
    xml = signal_xml(root_signal_start("by_signal") + '<startEvent id="manually"/><endEvent id="manual_done"/>'
        '<sequenceFlow id="manual_path" sourceRef="manually" targetRef="manual_done"/>')
    graph = compile_bpmn(xml)
    assert graph.select_start_event().id == "manually"
    with pytest.raises(ValueError, match="Unknown manual Start Event"):
        graph.select_start_event("by_signal")
    graph.flows[0] = Flow(id="renamed", source="by_signal", target="by_signal_done")
    edited = edit_document_graph(xml, graph, "signal_process")
    assert "local:release_event" in edited
    assert compile_bpmn(edited).model_dump() == graph.model_dump()
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.asyncio
async def test_signal_starts_each_matching_entry_of_each_definition_once_and_rechecks_edits(db, native):
    owner, outsider = native
    primary = await create(actor_agent_id=owner.id, title="Two synthetic subscriptions",
        xml=signal_xml(root_signal_start("first") + root_signal_start("second")))
    peer = await create(actor_agent_id=owner.id, title="A separate synthetic subscription",
        xml=signal_xml(root_signal_start("third")))
    peer_code, owner_id = peer.code, owner.id
    revised = await create(actor_agent_id=owner.id, title="A synthetic subscription to be edited",
        xml=signal_xml(root_signal_start("retired")))
    await create(actor_agent_id=owner.id, title="Another Signal namespace",
        xml=signal_xml(root_signal_start("foreign"), "urn:synthetic:foreign-start"))
    with pytest.raises(ValueError, match="A saved Process must be executable"):
        await create(actor_agent_id=owner.id, title="Non-executable Signal documentation",
            xml=signal_xml(root_signal_start("documentation")).replace('isExecutable="true"', 'isExecutable="false"'))
    shared = await create(actor_agent_id=outsider.id, title="A different owner", xml=signal_xml(root_signal_start("shared")))
    await grant_agent(shared.code, outsider.id, owner.id)
    with pytest.raises(ValueError, match="requires a BPMN Signal to start"):
        await process_service.start_process(agent_id=owner.id, workflow_id=primary.code, input_data={})
    sender = await launch(owner, compile_bpmn(signal_xml(EMITTERS["end"])))
    assert (await finish_run(db, sender)).status == "success"
    pending = list(await db.scalars(select(ProcessSignalStartDelivery)))
    assert {delivery.target_node_key for delivery in pending} == {"first", "second", "third", "retired"}
    with pytest.raises(ValueError, match="reserved for BPMN Signal deliveries"):
        await process_service.start_process(agent_id=owner.id, workflow_id=primary.code, input_data={},
            idempotency_key=f"bpmn-signal:{pending[0].id}")
    await create(actor_agent_id=owner.id, title="A late synthetic subscription", xml=signal_xml(root_signal_start("late")))
    replacement = compile_bpmn(revised.bpmn_xml)
    replacement.node("retired").start_event = None
    replacement.node("retired").signal = None
    await update(revised.code, owner.id, expected_revision=1, graph=replacement)
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    assert await deliver_process_signal_starts() == 3
    assert await deliver_process_signal_starts() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    rows = list(await db.scalars(select(ProcessSignalStartDelivery)))
    for delivery in rows:
        assert delivery.settled_at is not None
        if delivery.target_node_key == "retired":
            assert delivery.target_run_id is None
            continue
        final = await finish_run(db, delivery.target_run_id)
        assert final.status == "success", final.error_message
        assert final.launch_snapshot["start_event_id"] == delivery.target_node_key
        assert final.launch_snapshot["start_signal"]["event_id"] == str(delivery.id)
        keys = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == final.id)
            .order_by(ProcessNodeRun.admission_order)))
        assert keys == [delivery.target_node_key, delivery.target_node_key + "_done"]
        assert await db.scalar(select(ProcessRunEvent.id).where(
            ProcessRunEvent.run_id == final.id, ProcessRunEvent.event_type == "run.signal.started")) is not None
    assert len(list(await db.scalars(select(ProcessRun.id)))) == 4
    third_run_id = next(delivery.target_run_id for delivery in rows if delivery.target_node_key == "third")
    previous = await db.get(ProcessRun, third_run_id)
    assert previous is not None
    retry = await process_service.launch_retry(previous, agent_id=owner_id, workflow_id=peer_code)
    await process_service.process_start_jobs(engine_code="galaris")
    replay = await finish_run(db, retry.run_id)
    assert replay.id != previous.id and replay.status == "success"
    assert replay.launch_snapshot["start_signal"] == previous.launch_snapshot["start_signal"]
    assert await deliver_process_signal_starts() == 0


@pytest.mark.asyncio
async def test_failed_signal_admission_does_not_leave_a_partial_run_or_job(db, native, monkeypatch):
    owner, _ = native
    target = await create(actor_agent_id=owner.id, title="Synthetic rejected start", xml=signal_xml(root_signal_start("entry")))
    target_id = target.id
    sender = await launch(owner, compile_bpmn(signal_xml(EMITTERS["end"])))
    assert (await finish_run(db, sender)).status == "success"
    append = process_service._append_event

    async def reject(run, kind, **kwargs):
        if kind == "run.signal.started":
            await db.flush()
            raise ValueError("Synthetic admission rejected")
        return await append(run, kind, **kwargs)

    monkeypatch.setattr(process_service, "_append_event", reject)
    assert await deliver_process_signal_starts() == 0
    delivery = (await db.scalars(select(ProcessSignalStartDelivery))).one()
    assert delivery.settled_at is not None and delivery.target_run_id is None
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == target_id)) is None
