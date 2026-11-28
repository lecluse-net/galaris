from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, compile_bpmn, to_bpmn
from app.process.bpmn_document import edit_document_graph, select_document_process
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessDefinition, ProcessMessageDispatch, ProcessNodeAttempt, ProcessNodeRun, ProcessRunEvent
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.task import task_service

from .test_native_bpmn import finish_run, native as native, tick_run


def transaction_xml(outcome='cancel', *, method=None, shared=False, notify=False, terminate=False):
    method_attribute = f' method="{method}"' if method is not None else ''
    cancel = '<eventDefinitionRef>local:Cancellation</eventDefinitionRef>' if shared else '<cancelEventDefinition/>'
    result = {'success': '', 'cancel': cancel, 'hazard': '<errorEventDefinition errorRef="Hazard"/>'}[outcome]
    if terminate:
        result = '<terminateEventDefinition id="StopBooking"/>' + result
    if notify:
        assert outcome == 'cancel'
        result = f'''<dataInput id="NoticeInput" itemSubjectRef="local:NoticeText"/>
          <dataInputAssociation><sourceRef>NoticeValue</sourceRef><targetRef>NoticeInput</targetRef></dataInputAssociation>
          <inputSet><dataInputRefs>NoticeInput</dataInputRefs></inputSet>
          <messageEventDefinition messageRef="local:CancellationNotice"/>{result}'''
    notice = '<itemDefinition id="NoticeText" structureRef="xs:string"/><message id="CancellationNotice" itemRef="local:NoticeText"/>' if notify else ''
    inputs = '<property id="NoticeValue" name="notice" itemSubjectRef="local:NoticeText"/>' if notify else ''
    entry_variables = '<extensionElements><g:variables>{"inputs":["notice"]}</g:variables></extensionElements>' if notify else ''
    recipients = '''<process id="Recipient" isExecutable="true">
      <startEvent id="Received"><messageEventDefinition messageRef="local:CancellationNotice"/></startEvent><endEvent id="Recorded"/>
      <sequenceFlow id="Record" sourceRef="Received" targetRef="Recorded"/>
    </process><collaboration id="Coordination"><participant id="Booker" processRef="local:Example"/>
      <participant id="Tracker" processRef="local:Recipient"/>
      <messageFlow id="Notify" sourceRef="local:Result" targetRef="local:Received" messageRef="local:CancellationNotice"/>
    </collaboration>''' if notify else ''
    hazard_boundary = ('''<boundaryEvent id="HazardCatch" attachedToRef="Booking"><errorEventDefinition errorRef="Hazard"/></boundaryEvent>
      <endEvent id="HazardHandled"/><sequenceFlow id="HazardFlow" sourceRef="HazardCatch" targetRef="HazardHandled"/>''')
    return f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" xmlns:local="{GALARIS}" xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{GALARIS}">
      {notice}<error id="Hazard" errorCode="BOOKING_HAZARD"/>{'<cancelEventDefinition id="Cancellation"/>' if shared else ''}
      <process id="Example" isExecutable="true">{inputs}<startEvent id="Entry">{entry_variables}</startEvent>
        <transaction id="Booking" name="Synthetic booking"{method_attribute}><startEvent id="Begin"/>
          <subProcess id="Reserve"><startEvent id="ReserveStart"/><endEvent id="Reserved"/>
            <sequenceFlow id="ReserveSlot" sourceRef="ReserveStart" targetRef="Reserved"/>
          </subProcess><boundaryEvent id="Reverse" attachedToRef="Reserve"><compensateEventDefinition/></boundaryEvent>
          <subProcess id="Release" isForCompensation="true"><startEvent id="ReleaseStart"/>
            <intermediateCatchEvent id="WaitRelease"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
            <endEvent id="Released"/><sequenceFlow id="ReleaseSlot" sourceRef="ReleaseStart" targetRef="WaitRelease"/>
            <sequenceFlow id="FinishRelease" sourceRef="WaitRelease" targetRef="Released"/>
          </subProcess>
          <parallelGateway id="Fork"/><task id="Active"><extensionElements><g:config>{{"prompt":"Hold the other synthetic activity"}}</g:config></extensionElements></task>
          <task id="Trigger"><extensionElements><g:config>{{"prompt":"Choose the synthetic transaction outcome"}}</g:config></extensionElements></task>
          <endEvent id="OtherEnd"/><endEvent id="Result">{result}</endEvent>
          <sequenceFlow id="BeforeReserve" sourceRef="Begin" targetRef="Reserve"/>
          <sequenceFlow id="ReserveDone" sourceRef="Reserve" targetRef="Fork"/>
          <sequenceFlow id="Choose" sourceRef="Fork" targetRef="Trigger"/><sequenceFlow id="Work" sourceRef="Fork" targetRef="Active"/>
          <sequenceFlow id="Outcome" sourceRef="Trigger" targetRef="Result"/><sequenceFlow id="ActiveDone" sourceRef="Active" targetRef="OtherEnd"/>
          <association id="Compensate" sourceRef="Reverse" targetRef="Release" associationDirection="One"/>
        </transaction>
        <boundaryEvent id="CancelCatch" attachedToRef="Booking">{cancel}</boundaryEvent>
        <endEvent id="CancelHandled"/><sequenceFlow id="CancelFlow" sourceRef="CancelCatch" targetRef="CancelHandled"/>
        {hazard_boundary}<endEvent id="End"/>
        <sequenceFlow id="Enter" sourceRef="Entry" targetRef="Booking"/><sequenceFlow id="Commit" sourceRef="Booking" targetRef="End"/>
      </process>{recipients}</definitions>'''


@pytest.mark.parametrize('shared', [False, True])
def test_transaction_and_cancel_definition_round_trip(shared):
    source = transaction_xml(method='##Compensate', shared=shared)
    validate_bpmn_schema(source, 'transaction.bpmn')
    graph = compile_bpmn(source)
    graph.flows[-1].id = 'Edited'
    assert graph.node('Booking').transaction.method == '##Compensate'
    assert graph.node('Booking').body.node('Result').end_event == 'cancel'
    for xml in (to_bpmn(graph), edit_document_graph(source, graph, 'synthetic-transaction')):
        validate_bpmn_schema(xml, 'transaction.bpmn')
        restored = compile_bpmn(xml)
        assert restored.node('Booking').transaction == graph.node('Booking').transaction
        assert restored.node('Booking').body.node('Result').cancel_event == graph.node('Booking').body.node('Result').cancel_event
        assert restored.node('CancelCatch').cancel_event == graph.node('CancelCatch').cancel_event
        root = ET.fromstring(xml)
        assert root.find(f'{{{BPMN}}}process/{{{BPMN}}}transaction').get('method') == '##Compensate'
        assert len(root.findall(f'{{{BPMN}}}cancelEventDefinition')) == int(shared)


@pytest.mark.parametrize('shared', [False, True], ids=['inline', 'shared'])
@pytest.mark.parametrize('terminate', [False, True], ids=['cancel', 'cancel-and-terminate'])
def test_multiple_end_preserves_the_cancel_result_and_message_data(shared, terminate):
    xml = transaction_xml(shared=shared, notify=True, terminate=terminate)
    validate_bpmn_schema(xml, 'cancel-notice.bpmn')
    source, graph = select_document_process(xml, 'Example')
    end = graph.node('Booking').body.node('Result')
    assert end.end_event == 'multiple'
    notice, *controls, cancel = end.end_results
    assert notice.data.variable == 'notice' and cancel.data is None
    assert [control.definition_id for control in controls] == (['StopBooking'] if terminate else [])
    assert (cancel.definition_ref.id if cancel.definition_ref is not None else None) == ('Cancellation' if shared else None)
    graph.flows[-1].id = 'Edited'
    for xml in (to_bpmn(graph), edit_document_graph(source, graph, 'synthetic-notification')):
        validate_bpmn_schema(xml, 'cancel-notice.bpmn')
        restored = compile_bpmn(xml)
        assert restored.node('Booking').body.node('Result') == end
        assert restored.node('CancelCatch').cancel_event == graph.node('CancelCatch').cancel_event
        assert any(flow.id == 'Edited' for flow in restored.flows)


@pytest.mark.parametrize('notify', [False, True], ids=['cancel', 'message-and-cancel'])
def test_cancel_cannot_interrupt_an_unrelated_subprocess_or_escape_its_scope(notify):
    source = transaction_xml(notify=notify)
    with pytest.raises(ValueError, match='Cancel End Event belongs directly to a Transaction'):
        compile_bpmn(source.replace('<transaction ', '<subProcess ').replace('</transaction>', '</subProcess>'), process_ref='Example')
    with pytest.raises(ValueError, match='must be interrupting and unique'):
        compile_bpmn(source.replace('id="CancelCatch"', 'id="CancelCatch" cancelActivity="false"'), process_ref='Example')
    with pytest.raises(ValueError, match='a Transaction with a Cancel End Event needs a Cancel boundary'):
        compile_bpmn(source.replace('<boundaryEvent id="CancelCatch" attachedToRef="Booking"><cancelEventDefinition/>',
            '<boundaryEvent id="CancelCatch" attachedToRef="Booking"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition>'),
            process_ref='Example')


@pytest.mark.asyncio
@pytest.mark.parametrize(('outcome', 'notify', 'terminate'), [
    ('cancel', False, False), ('hazard', False, False), ('success', False, False), ('cancel', True, False),
    ('cancel', True, True), ('hazard', False, True)],
    ids=['cancel', 'hazard', 'success', 'message-and-cancel', 'message-cancel-and-terminate', 'hazard-and-terminate'])
async def test_transaction_waits_for_stops_and_distinguishes_compensation_from_hazards(db, native, monkeypatch, outcome, notify, terminate):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    xml = transaction_xml(outcome, notify=notify, terminate=terminate)
    definition = await create(actor_agent_id=owner_id, title='Synthetic transaction', xml=xml, process_ref='Example')
    if notify:
        await create(actor_agent_id=owner_id, title='Synthetic notification receiver', xml=xml, process_ref='Recipient')
    notice = {'type': 'string', 'value': 'Synthetic reservation cancelled'}
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={'notice': notice} if notify else {})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    attempts = select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt).where(ProcessNodeRun.run_id == run_id)
    for _ in range(22):
        await process_service.refresh_run(run_id)
        active = dict((await db.execute(attempts)).all())
        if set(active) == {'Trigger', 'Active'}:
            break
    else:
        pytest.fail('Both transaction activities must start')
    active_task = active['Active'].task_id
    trigger = active['Trigger'].id
    task = await task_service.get_by_id(active_task)
    task.lease_token = uuid4()
    await db.commit()
    expected_wait = 'waiting' if outcome == 'success' else 'cancelling'
    for _ in range(12):
        await tick_run(db, run_id, result={}, complete_attempt=lambda attempt: attempt.id == trigger)
        states = (await inspect_run(run_id, owner_id))['node_statuses']
        if states.get('Active') == expected_wait and 'Result' in states:
            break
    assert states['Active'] == expected_wait
    assert states['Booking'] in {'waiting', 'cancelling'}
    assert {'CancelCatch', 'Release', 'HazardCatch', 'End'}.isdisjoint(states)
    messages = select(ProcessMessageDispatch).join(ProcessNodeRun, ProcessMessageDispatch.source_occurrence_id == ProcessNodeRun.id)
    messages = messages.where(ProcessNodeRun.run_id == run_id)
    assert [item.payload for item in await db.scalars(messages)] == ([notice] if notify else [])
    if notify:
        assert await deliver_process_messages() == 1
    task = await task_service.get_by_id(active_task)
    task.lease_token = None
    await db.commit()
    if outcome == 'cancel':
        for _ in range(20):
            await process_service.refresh_run(run_id)
            states = (await inspect_run(run_id, owner_id))['node_statuses']
            if states.get('WaitRelease') == 'waiting':
                break
        else:
            pytest.fail('Cancel must start compensation after the other activity stops')
        assert states['Active'] == 'cancelled' and states['Result'] == 'waiting'
        assert 'CancelCatch' not in states
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id, result={})
    assert finished.status == 'success', finished.error_message
    states = (await inspect_run(run_id, owner_id))['node_statuses']
    expected_end = {'success': 'End', 'cancel': 'CancelHandled', 'hazard': 'HazardHandled'}[outcome]
    assert {key for key in {'End', 'CancelHandled', 'HazardHandled'} if key in states} == {expected_end}
    assert states['Booking'] == {'success': 'success', 'cancel': 'cancelled', 'hazard': 'error'}[outcome]
    assert (states.get('Release') == 'success') == (outcome == 'cancel')
    receipts = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type.in_(['node.compensation.requested', 'node.transaction.cancelled'])).order_by(ProcessRunEvent.id)))
    assert [row.event_type for row in receipts] == (['node.compensation.requested', 'node.transaction.cancelled'] if outcome == 'cancel' else [])
    assert [item.payload for item in await db.scalars(messages)] == ([notice] if notify else [])
    if notify:
        assert await deliver_process_messages() == 0


@pytest.mark.asyncio
async def test_an_invalid_message_flow_does_not_emit_cancel_or_start_compensation(db, native):
    owner, _ = native
    xml = (transaction_xml(notify=True).replace('id="Tracker" processRef="local:Recipient"', 'id="Tracker"')
        .replace('targetRef="local:Received"', 'targetRef="local:Tracker"'))
    definition = await create(actor_agent_id=owner.id, title='Synthetic unsupported destination', xml=xml, process_ref='Example')
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={'notice': {'type': 'string', 'value': 'Synthetic notice'}})
    await process_service.process_start_jobs(engine_code='galaris')
    result = await finish_run(db, launch.run_id, result={})
    assert result.status == 'error' and 'Message Flow Notify' in result.error_message
    assert await db.scalar(select(ProcessMessageDispatch.id).limit(1)) is None
    states = (await inspect_run(launch.run_id, owner.id))['node_statuses']
    assert {'CancelCatch', 'Release', 'HazardCatch', 'End'}.isdisjoint(states)


@pytest.mark.asyncio
async def test_unavailable_transaction_method_is_preserved_without_admitting_effects(db, native):
    owner, _ = native
    method = 'urn:synthetic:transaction-provider'
    definition = await create(actor_agent_id=owner.id, title='Synthetic external coordination', xml=transaction_xml(method=method))
    persisted = await db.scalar(select(ProcessDefinition.bpmn_xml).where(ProcessDefinition.id == definition.id))
    assert persisted is not None
    assert compile_bpmn(persisted).node('Booking').transaction.method == method
    launch = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code='galaris')
    result = await finish_run(db, launch.run_id)
    assert result.status == 'error' and result.error_code == 'transaction_method_unsupported'
    assert await db.scalar(select(ProcessNodeRun.id).where(ProcessNodeRun.run_id == launch.run_id)) is None
