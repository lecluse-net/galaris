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
from app.process.models import ProcessMessageDispatch, ProcessNodeAttempt, ProcessNodeRun, ProcessRun, ProcessRunEvent
from app.process.native_definitions import create, update
from app.process.native_runs import inspect_run
from app.task import task_service

from .test_bpmn_multi_instance import integer
from .test_native_bpmn import finish_run, native as native, tick_run


def compensation_xml(*, named=True, waiting=True, at_end=False, shared=False, repeated=False, active=False):
    def activity(key, *, undo=False, slow=False):
        marker = ('<multiInstanceLoopCharacteristics isSequential="true"><loopCardinality>2</loopCardinality>'
            '</multiInstanceLoopCharacteristics>') if repeated and key == "First" else ''
        body = f'<startEvent id="{key}Start"/><endEvent id="{key}End"/>'
        if slow:
            body += (f'<intermediateCatchEvent id="{key}Delay"><timerEventDefinition><timeDuration>PT5S</timeDuration>'
                f'</timerEventDefinition></intermediateCatchEvent><sequenceFlow id="{key}Wait" sourceRef="{key}Start" targetRef="{key}Delay"/>')
        body += f'<sequenceFlow id="{key}Path" sourceRef="{key + "Delay" if slow else key + "Start"}" targetRef="{key}End"/>'
        return f'<subProcess id="{key}" isForCompensation="{str(undo).lower()}">{marker}{body}</subProcess>'

    namespace = 'urn:synthetic:compensation'
    ref = ' activityRef="local:First"' if named else ''
    definition = f'<compensateEventDefinition id="Request"{ref} waitForCompletion="{str(waiting).lower()}"/>'
    throw = '<eventDefinitionRef>local:Request</eventDefinitionRef>' if shared else definition
    termination = f'<endEvent id="Raise">{throw}</endEvent>' if at_end else f'''
        <intermediateThrowEvent id="Raise">{throw}</intermediateThrowEvent><endEvent id="Done"/>
        <sequenceFlow id="Continue" sourceRef="Raise" targetRef="Done"/>'''
    next_flow = ('''<sequenceFlow id="ActiveBranch" sourceRef="First" targetRef="Second"/>
       <sequenceFlow id="Direct" sourceRef="First" targetRef="Raise"/>
       <endEvent id="OtherDone"/><sequenceFlow id="OtherEnd" sourceRef="Second" targetRef="OtherDone"/>'''
        if active else '''<sequenceFlow id="Next" sourceRef="First" targetRef="Second"/>
       <sequenceFlow id="Ask" sourceRef="Second" targetRef="Raise"/>''')
    return f'''<definitions xmlns="{BPMN}" xmlns:local="{namespace}" targetNamespace="{namespace}">
      {definition if shared else ''}<process id="Example" isExecutable="true"><startEvent id="Start"/>
      {activity('First')}{activity('Second', slow=active)}{activity('UndoFirst', undo=True, slow=True)}{activity('UndoSecond', undo=True)}
      <boundaryEvent id="FirstBoundary" attachedToRef="First"><compensateEventDefinition id="CatchFirst"/></boundaryEvent>
      <boundaryEvent id="SecondBoundary" attachedToRef="Second"><compensateEventDefinition/></boundaryEvent>
      {termination}<sequenceFlow id="Begin" sourceRef="Start" targetRef="First"/>{next_flow}
      <association id="FirstHandler" sourceRef="local:FirstBoundary" targetRef="local:UndoFirst" associationDirection="One"/>
      <association id="SecondHandler" sourceRef="SecondBoundary" targetRef="UndoSecond" associationDirection="One"/>
    </process></definitions>'''


def compensation_notice_xml(*, named=True, waiting=True, shared=False, repeat_async=False):
    xml = compensation_xml(named=named, waiting=waiting, at_end=True, shared=shared)
    message = '''<dataInput id="ReportInput" itemSubjectRef="local:ReportText"/>
      <dataInputAssociation><sourceRef>ReportValue</sourceRef><targetRef>ReportInput</targetRef></dataInputAssociation>
      <inputSet><dataInputRefs>ReportInput</dataInputRefs></inputSet><messageEventDefinition messageRef="local:Report"/>'''
    if repeat_async:
        message += '<compensateEventDefinition activityRef="local:First" waitForCompletion="false"/>'
    collaboration = '''<process id="Recipient" isExecutable="true">
      <startEvent id="ReceiveReport"><messageEventDefinition messageRef="local:Report"/></startEvent><endEvent id="Recorded"/>
      <sequenceFlow id="Record" sourceRef="ReceiveReport" targetRef="Recorded"/>
    </process><collaboration id="Reporting"><participant id="Sender" processRef="local:Example"/>
      <participant id="Tracker" processRef="local:Recipient"/>
      <messageFlow id="Notify" sourceRef="local:Raise" targetRef="local:ReceiveReport" messageRef="local:Report"/>
    </collaboration>'''
    return (xml.replace(' targetNamespace=', f' xmlns:g="{GALARIS}" xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace=', 1)
        .replace('<process id="Example"', '<itemDefinition id="ReportText" structureRef="xs:string"/>'
            '<message id="Report" itemRef="local:ReportText"/><process id="Example"')
        .replace('<startEvent id="Start"/>', '<property id="ReportValue" name="report" itemSubjectRef="local:ReportText"/>'
            '<startEvent id="Start"><extensionElements><g:variables>{"inputs":["report"]}</g:variables></extensionElements></startEvent>', 1)
        .replace('<endEvent id="Raise">', '<endEvent id="Raise">' + message)
        .replace('</definitions>', collaboration + '</definitions>'))


@pytest.mark.parametrize('shared', [False, True], ids=['inline', 'shared'])
def test_multiple_end_preserves_the_compensation_result_and_message_port(shared):
    source, graph = select_document_process(compensation_notice_xml(shared=shared, waiting=False), 'Example')
    end = graph.node('Raise')
    message, compensation = end.end_results
    assert message.data.variable == 'report' and compensation.data is None
    assert compensation.compensation.activity == 'First' and not compensation.compensation.wait_for_completion
    assert (compensation.definition_ref.id if shared else compensation.definition_id) == 'Request'
    graph.flows[0].id = 'Edited'
    for xml in (to_bpmn(graph), edit_document_graph(source, graph, 'synthetic-notification')):
        validate_bpmn_schema(xml, 'compensation-notice.bpmn')
        restored = compile_bpmn(xml)
        assert restored.node('Raise') == end
        assert restored.compensation_handlers() == graph.compensation_handlers()


def test_multiple_end_rejects_compensating_an_activity_outside_its_scope():
    xml = compensation_notice_xml().replace('activityRef="local:First"', 'activityRef="local:UndoFirst"')
    with pytest.raises(ValueError, match='reference an activity in its scope'):
        compile_bpmn(xml, process_ref='Example')


def compensation_escalation_xml(*, interrupting=False, waiting=True, shared=False, local_handler=True, intermediate=False):
    xml = compensation_xml(waiting=waiting, at_end=not intermediate, shared=shared)
    tag = "intermediateThrowEvent" if intermediate else "endEvent"
    escalation = '<escalationEventDefinition id="EscalateAtEnd" escalationRef="local:ReportEscalation"/>'
    handler = f'''<subProcess id="OnEscalation" triggeredByEvent="true">
      <startEvent id="CatchEscalation" isInterrupting="{str(interrupting).lower()}">
        <escalationEventDefinition escalationRef="local:ReportEscalation"/>
      </startEvent><endEvent id="EscalationHandled"/>
      <sequenceFlow id="RecordEscalation" sourceRef="CatchEscalation" targetRef="EscalationHandled"/>
    </subProcess>''' if local_handler else ''
    background = '''<intermediateCatchEvent id="Background"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
      <endEvent id="BackgroundDone"/><sequenceFlow id="BackgroundStart" sourceRef="Start" targetRef="Background"/>
      <sequenceFlow id="BackgroundFinish" sourceRef="Background" targetRef="BackgroundDone"/>''' if interrupting else ''
    return (xml.replace('<process id="Example"', '<escalation id="ReportEscalation" escalationCode="REPORT"/><process id="Example"')
        .replace(f'<{tag} id="Raise">', f'<{tag} id="Raise">' + escalation)
        .replace('<association id="FirstHandler"', handler + background + '<association id="FirstHandler"'))


@pytest.mark.parametrize('shared', [False, True], ids=['inline', 'shared'])
@pytest.mark.parametrize('intermediate', [False, True], ids=['end', 'intermediate'])
def test_multiple_throw_preserves_both_escalation_and_compensation_definitions(shared, intermediate):
    source = compensation_escalation_xml(shared=shared, waiting=False, intermediate=intermediate)
    validate_bpmn_schema(source, 'compensation-escalation.bpmn')
    graph = compile_bpmn(source)
    results = graph.node('Raise').multiple_results
    assert results[0].escalation.code == 'REPORT'
    assert results[1].compensation.activity == 'First' and not results[1].compensation.wait_for_completion
    graph.flows[0].id = 'Edited'
    for xml in (to_bpmn(graph), edit_document_graph(source, graph, 'synthetic-notification')):
        validate_bpmn_schema(xml, 'compensation-escalation.bpmn')
        restored = compile_bpmn(xml).node('Raise')
        assert restored.multiple_results == results
        assert restored.kind == ('multiple_throw' if intermediate else 'end')


def compensation_interruption_xml(outcome):
    xml = compensation_xml(waiting=False, at_end=True)
    result = {'error': '<errorEventDefinition errorRef="local:Fault"/>',
        'cancel': '<cancelEventDefinition/>', 'terminate': '<terminateEventDefinition/>'}[outcome]
    background = '''<intermediateCatchEvent id="Background"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
      <endEvent id="BackgroundDone"/><sequenceFlow id="BackgroundStart" sourceRef="Second" targetRef="Background"/>
      <sequenceFlow id="BackgroundFinish" sourceRef="Background" targetRef="BackgroundDone"/>'''
    xml = xml.replace('<endEvent id="Raise">', '<endEvent id="Raise">' + result)
    xml = xml.replace('<association id="FirstHandler"', background + '<association id="FirstHandler"')
    if outcome == 'cancel':
        return (xml.replace('<startEvent id="Start"/>', '<startEvent id="Entry"/><transaction id="Booking"><startEvent id="Start"/>', 1)
            .replace('</process>', '''</transaction><boundaryEvent id="OnCancel" attachedToRef="Booking"><cancelEventDefinition/></boundaryEvent>
              <endEvent id="Cancelled"/><endEvent id="Normal"/>
              <sequenceFlow id="Book" sourceRef="Entry" targetRef="Booking"/>
              <sequenceFlow id="Cancelling" sourceRef="OnCancel" targetRef="Cancelled"/>
              <sequenceFlow id="Committing" sourceRef="Booking" targetRef="Normal"/></process>'''))
    if outcome == 'error':
        handler = '''<subProcess id="OnError" triggeredByEvent="true"><startEvent id="Catch"><errorEventDefinition errorRef="local:Fault"/></startEvent>
          <endEvent id="Handled"/><sequenceFlow id="Handle" sourceRef="Catch" targetRef="Handled"/></subProcess>'''
        return (xml.replace('<process id="Example"', '<error id="Fault" errorCode="REPORT"/><process id="Example"')
            .replace('<association id="FirstHandler"', handler + '<association id="FirstHandler"'))
    return xml


@pytest.mark.parametrize('outcome', ['error', 'cancel', 'terminate'])
def test_multiple_end_round_trips_compensation_with_an_interrupting_result(outcome):
    source = compensation_interruption_xml(outcome)
    validate_bpmn_schema(source, 'compensation-interruption.bpmn')
    graph = compile_bpmn(source)
    scope = graph.node('Booking').body if outcome == 'cancel' else graph
    results = scope.node('Raise').end_results
    assert len(results) == 2 and results[1].compensation.activity == 'First'
    assert not results[1].compensation.wait_for_completion
    graph.flows[0].id = 'Edited'
    for xml in (to_bpmn(graph), edit_document_graph(source, graph, 'synthetic-interruption')):
        validate_bpmn_schema(xml, 'compensation-interruption.bpmn')
        restored = compile_bpmn(xml)
        body = restored.node('Booking').body if outcome == 'cancel' else restored
        assert body.node('Raise').end_results == results


@pytest.mark.asyncio
@pytest.mark.parametrize('outcome', ['error', 'cancel', 'terminate'])
async def test_multiple_end_stops_active_work_then_runs_explicit_compensation_once(db, native, monkeypatch, outcome):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    definition = await create(actor_agent_id=owner_id, title='Synthetic compensation during interruption',
        xml=compensation_interruption_xml(outcome))
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(40):
        run = await process_service.refresh_run(run_id)
        states = (await inspect_run(run_id, owner_id))['node_statuses']
        if states.get('UndoFirstDelay') == 'waiting':
            break
        assert run.status == 'running', run.error_message
    else:
        pytest.fail('The explicit compensation must reach its timer')
    assert states['Background'] == 'cancelled' and states['Raise'] == 'waiting'
    assert {'BackgroundDone', 'Catch', 'OnCancel', 'Handled', 'Cancelled', 'Normal'}.isdisjoint(states)
    if outcome == 'cancel':
        assert states['Booking'] == 'cancelling'
        assert states['UndoSecondEnd'] == 'success'
    else:
        assert 'UndoSecond' not in states
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id)
    assert finished.status == 'success', finished.error_message
    states = (await inspect_run(run_id, owner_id))['node_statuses']
    assert states['UndoFirstEnd'] == states['Raise'] == 'success'
    if outcome == 'cancel':
        assert states['Booking'] == 'cancelled' and states['Cancelled'] == 'success' and 'Normal' not in states
    if outcome == 'error':
        assert states['Handled'] == 'success'
    if outcome == 'terminate':
        assert 'Catch' not in states and finished.engine_metadata['native']['terminated'] is True
    events = await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type == 'node.compensation.requested').order_by(ProcessRunEvent.id))
    assert [event.payload['activity'] for event in events] == (['Second', 'First'] if outcome == 'cancel' else ['First'])


@pytest.mark.asyncio
@pytest.mark.parametrize('intermediate', [False, True], ids=['end', 'intermediate'])
@pytest.mark.parametrize('interrupting', [False, True], ids=['non-interrupting', 'interrupting'])
@pytest.mark.parametrize('waiting', [False, True], ids=['asynchronous', 'synchronous'])
async def test_multiple_throw_keeps_compensation_when_escalating_locally(db, native, monkeypatch, interrupting, waiting, intermediate):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    definition = await create(actor_agent_id=owner_id, title='Synthetic escalation and compensation',
        xml=compensation_escalation_xml(interrupting=interrupting, waiting=waiting, intermediate=intermediate))
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    receipts = select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type.in_(['node.compensation.requested', 'node.escalation.thrown'])).order_by(ProcessRunEvent.id)
    for _ in range(30):
        await process_service.refresh_run(run_id)
        states = (await inspect_run(run_id, owner_id))['node_statuses']
        if states.get('UndoFirstDelay') == 'waiting':
            break
    else:
        pytest.fail('The compensation handler must run before its timer is released')
    assert states['Raise'] == ('waiting' if waiting or interrupting else 'success')
    assert ('OnEscalation' in states) == (not interrupting)
    if interrupting:
        assert states['Background'] == 'waiting'
    assert [row.event_type for row in await db.scalars(receipts)] == (['node.compensation.requested'] if interrupting else
        ['node.compensation.requested', 'node.escalation.thrown'])
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    assert (await finish_run(db, run_id)).status == 'success'
    states = (await inspect_run(run_id, owner_id))['node_statuses']
    assert states['UndoFirstEnd'] == states['EscalationHandled'] == 'success'
    if interrupting:
        assert states['Background'] == 'cancelled'
        assert 'BackgroundDone' not in states
    if intermediate:
        assert states.get('Done') == (None if interrupting else 'success')
    assert [row.event_type for row in await db.scalars(receipts)] == ['node.compensation.requested', 'node.escalation.thrown']


@pytest.mark.asyncio
async def test_multiple_end_settles_compensation_before_escalating_to_its_caller(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    child = await create(actor_agent_id=owner_id, title='Synthetic escalating child',
        xml=compensation_escalation_xml(waiting=False, local_handler=False))
    caller = await create(actor_agent_id=owner_id, title='Synthetic interrupting caller', xml=f'''
      <definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="urn:synthetic:caller">
        <escalation id="Escalated" escalationCode="REPORT"/>
        <process id="Caller" isExecutable="true"><startEvent id="Start"/>
          <callActivity id="Call" calledElement="g:Process_{child.code}"/>
          <boundaryEvent id="Catch" attachedToRef="Call"><escalationEventDefinition escalationRef="Escalated"/></boundaryEvent>
          <endEvent id="Handled"/><endEvent id="Done"/>
          <sequenceFlow id="Begin" sourceRef="Start" targetRef="Call"/>
          <sequenceFlow id="Alternative" sourceRef="Catch" targetRef="Handled"/>
          <sequenceFlow id="Normal" sourceRef="Call" targetRef="Done"/>
        </process>
      </definitions>''')
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=caller.code, input_data={})
    run_id = launch.run_id
    for _ in range(35):
        await process_service.process_start_jobs(engine_code='galaris')
        await process_service.refresh_run(run_id)
        child_id = await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id))
        if child_id is not None:
            await process_service.refresh_run(child_id)
            states = (await inspect_run(child_id, owner_id))['node_statuses']
            if states.get('UndoFirstDelay') == 'waiting':
                break
    else:
        pytest.fail('The child must reach its compensation before escalating')
    assert states['Raise'] == 'waiting'
    escalation = select(ProcessRunEvent.id).where(ProcessRunEvent.run_id == child_id,
        ProcessRunEvent.event_type == 'run.escalation.upward')
    assert await db.scalar(escalation) is None
    assert 'Catch' not in (await inspect_run(run_id, owner_id))['node_statuses']
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    for _ in range(30):
        await process_service.refresh_run(child_id)
        result = await process_service.refresh_run(run_id)
        if result.status in process_service.TERMINAL_STATUSES:
            break
    assert result.status == 'success', result.error_message
    assert (await inspect_run(child_id, owner_id))['node_statuses']['UndoFirstEnd'] == 'success'
    states = (await inspect_run(run_id, owner_id))['node_statuses']
    assert states['Handled'] == 'success' and 'Done' not in states
    assert len((await db.scalars(escalation)).all()) == 1


@pytest.mark.parametrize('shared', [False, True])
def test_compensation_association_and_events_round_trip_as_bpmn_artifacts(shared):
    xml = compensation_xml(shared=shared, waiting=False)
    validate_bpmn_schema(xml, 'compensation.bpmn')
    graph = compile_bpmn(xml)
    assert graph.compensation_handlers() == {'First': 'UndoFirst', 'Second': 'UndoSecond'}
    assert graph.node('Raise').compensation_event.activity == 'First'
    assert graph.node('UndoFirst').is_for_compensation
    graph.flows[0].id = 'Edited'
    for exported in (to_bpmn(graph), edit_document_graph(xml, graph, 'synthetic-compensation')):
        validate_bpmn_schema(exported, 'compensation.bpmn')
        restored = compile_bpmn(exported)
        assert restored.flows == graph.flows
        assert [node.model_dump(exclude={'x', 'y'}) for node in restored.nodes] == [
            node.model_dump(exclude={'x', 'y'}) for node in graph.nodes]
        ns = {'b': BPMN}
        root = ET.fromstring(exported)
        assert len(root.findall('b:process/b:association', ns)) == 2
        assert root.find('b:process/b:sequenceFlow[@sourceRef="FirstBoundary"]', ns) is None


@pytest.mark.parametrize(('old', 'new', 'message'), [
    ('targetRef="local:UndoFirst"', 'targetRef="First"', 'link its boundary'),
    ('activityRef="local:First"', 'activityRef="local:UndoFirst"', 'reference an activity in its scope'),
    ('sourceRef="Start" targetRef="First"', 'sourceRef="Start" targetRef="UndoFirst"', 'cannot have sequence flows'),
])
def test_compensation_semantics_reject_invalid_artifact_endpoints(old, new, message):
    with pytest.raises(ValueError, match=message):
        compile_bpmn(compensation_xml().replace(old, new))


@pytest.mark.asyncio
@pytest.mark.parametrize(('named', 'waiting', 'at_end', 'repeated', 'active', 'notify'), [
    (True, True, False, False, False, False),
    (False, False, False, False, False, False),
    (False, True, True, False, False, False),
    (True, False, True, True, False, False),
    (False, True, False, False, True, False),
    (True, True, True, False, False, True),
    (False, False, True, False, False, True),
])
async def test_compensation_resumes_after_restart_and_never_compensates_an_active_activity(
        db, native, monkeypatch, named, waiting, at_end, repeated, active, notify):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    if notify:
        xml = compensation_notice_xml(named=named, waiting=waiting, repeat_async=named and waiting)
        await create(actor_agent_id=owner_id, title='Synthetic report recipient', xml=xml, process_ref='Recipient')
    else:
        xml = compensation_xml(named=named, waiting=waiting, at_end=at_end, repeated=repeated, active=active)
    definition = await create(actor_agent_id=owner_id, title='Synthetic compensation', xml=xml, process_ref='Example')
    report = {'type': 'string', 'value': 'Synthetic compensation report'}
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={'report': report} if notify else {})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(30):
        run = await process_service.refresh_run(run_id)
        assert run.status == 'running', run.error_message
        snapshot = await inspect_run(run_id, owner_id)
        if snapshot['node_statuses'].get('UndoFirstDelay') == 'waiting':
            break
    else:
        pytest.fail('The compensation activity must start and wait on its own timer')
    before = snapshot['node_statuses']
    assert before['Raise'] == ('waiting' if waiting else 'success')
    assert ('Done' in before) == (not waiting and not at_end)
    if active:
        assert before['Second'] == 'waiting'
    if notify:
        assert [message.payload for message in await db.scalars(select(ProcessMessageDispatch))] == [report]
        assert await deliver_process_messages() == 1
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id)
    assert finished.status == 'success', finished.error_message
    requests = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type == 'node.compensation.requested').order_by(ProcessRunEvent.id)))
    expected = ['First'] if named or active else ['Second', 'First']
    assert [receipt.payload['activity'] for receipt in requests] == expected
    compensations = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
        ProcessNodeRun.node_key.in_(['UndoFirst', 'UndoSecond'])).order_by(ProcessNodeRun.admission_order)))
    assert [row.node_key for row in compensations] == ['Undo' + name for name in expected]
    assert all(row.status == 'success' for row in compensations)
    if len(compensations) == 2:
        assert compensations[0].finished_at <= compensations[1].started_at
    if notify:
        assert [message.payload for message in await db.scalars(select(ProcessMessageDispatch))] == [report]
        assert await deliver_process_messages() == 0


def compensation_dependencies_xml(*, boundary, targeted=False):
    def activity(key, delay=None, *, undo=False):
        middle = f'<intermediateCatchEvent id="{key}Wait"><timerEventDefinition><timeDuration>PT{delay}S</timeDuration></timerEventDefinition></intermediateCatchEvent>' if delay else ''
        after = f'<sequenceFlow id="{key}After" sourceRef="{key}Wait" targetRef="{key}End"/>' if delay else ''
        first = f'{key}Wait' if delay else f'{key}End'
        return f'''<subProcess id="{key}" isForCompensation="{str(undo).lower()}">
            <startEvent id="{key}Start"/>{middle}<endEvent id="{key}End"/>
            <sequenceFlow id="{key}Path" sourceRef="{key}Start" targetRef="{first}"/>{after}</subProcess>'''

    def compensate(key):
        return f'<boundaryEvent id="Reverse{key}" attachedToRef="{key}"><compensateEventDefinition/></boundaryEvent>'

    handlers = ''.join(f'<association id="Handle{key}" sourceRef="Reverse{key}" targetRef="Undo{key}" associationDirection="One"/>'
        for key in ('AB' if boundary else 'ABCD'))

    fork = ('''<boundaryEvent id="WhileA" attachedToRef="A" cancelActivity="false"><timerEventDefinition>
          <timeDuration>PT1S</timeDuration></timerEventDefinition></boundaryEvent>
        <sequenceFlow id="TimerPath" sourceRef="WhileA" targetRef="B"/>
        <sequenceFlow id="NormalPath" sourceRef="A" targetRef="Join"/>''' if boundary else '''
        <parallelGateway id="Fork"/><sequenceFlow id="Split" sourceRef="A" targetRef="Fork"/>
        <sequenceFlow id="Left" sourceRef="Fork" targetRef="B"/><sequenceFlow id="Right" sourceRef="Fork" targetRef="C"/>
        <sequenceFlow id="FromC" sourceRef="C" targetRef="Join"/>''')
    follow_join = ('''<sequenceFlow id="Stop" sourceRef="Join" targetRef="Reverse"/>''' if boundary else '''
        <sequenceFlow id="Joined" sourceRef="Join" targetRef="D"/>''')
    if targeted:
        follow_join += '''<intermediateThrowEvent id="Targeted"><compensateEventDefinition activityRef="B" waitForCompletion="false"/></intermediateThrowEvent>
        <sequenceFlow id="SelectB" sourceRef="D" targetRef="Targeted"/>
        <sequenceFlow id="Stop" sourceRef="Targeted" targetRef="Reverse"/>'''
    elif not boundary:
        follow_join += '<sequenceFlow id="Stop" sourceRef="D" targetRef="Reverse"/>'
    return f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:compensation-dependencies">
      <process id="Example" isExecutable="true"><startEvent id="Start"/><parallelGateway id="Join"/>
        {activity("A", 8 if boundary else None)}{activity("B")}{activity("C") if not boundary else ''}
        {activity("UndoA", undo=True)}{activity("UndoB", 15 if targeted else 5, undo=True)}
        {activity("UndoC", 5 if targeted else 15, undo=True) if not boundary else ''}
        {compensate("A")}{compensate("B")}{compensate("C") if not boundary else ''}
        {activity("D") + activity("UndoD", 2, undo=True) + compensate("D") if not boundary else ''}
        {fork}
        <endEvent id="Reverse"><compensateEventDefinition/></endEvent>
        <sequenceFlow id="Begin" sourceRef="Start" targetRef="A"/>
        <sequenceFlow id="FromB" sourceRef="B" targetRef="Join"/>
        {follow_join}{handlers}
      </process></definitions>'''


@pytest.mark.asyncio
async def test_broadcast_waits_for_a_dependent_compensation_already_in_progress(db, native, monkeypatch):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    definition = await create(actor_agent_id=owner_id, title='Synthetic overlapping compensation',
        xml=compensation_dependencies_xml(boundary=False, targeted=True))
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(25):
        await tick_run(db, launch.run_id)
    before = (await inspect_run(launch.run_id, owner_id))['node_statuses']
    assert before['UndoBWait'] == 'waiting' and before['UndoDWait'] == 'waiting'
    clock += timedelta(seconds=3)
    for _ in range(12):
        await tick_run(db, launch.run_id)
    clock += timedelta(seconds=6)
    for _ in range(12):
        await tick_run(db, launch.run_id)
    during = (await inspect_run(launch.run_id, owner_id))['node_statuses']
    assert during['UndoC'] == 'success'
    assert during['UndoBWait'] == 'waiting'
    assert during.get('UndoAStart') is None
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=7)
    finished = await finish_run(db, launch.run_id)
    assert finished.status == 'success', finished.error_message
    requests = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == launch.run_id,
        ProcessRunEvent.event_type == 'node.compensation.requested')))
    assert sorted(event.payload['activity'] for event in requests) == ['A', 'B', 'C', 'D']


def compensation_data_xml(*, consumes, local, wrapped):
    options = '{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","variables":[{"name":"receipt","type":"int","nullable":false}]}'
    typed_body = '<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn"}</g:workflow></extensionElements>'
    links = ''.join(f'<boundaryEvent id="Reverse{key}" attachedToRef="{key}"><compensateEventDefinition/></boundaryEvent>'
        for key in 'BCD')
    associations = ''.join(f'<association id="Handle{key}" sourceRef="Reverse{key}" targetRef="Undo{key}" associationDirection="One"/>'
        for key in 'BCD')
    nodes = ''.join(f'''<subProcess id="Undo{key}" isForCompensation="true">{typed_body}<startEvent id="StartUndo{key}"/>
        <intermediateCatchEvent id="Undo{key}Wait"><timerEventDefinition><timeDuration>PT{delay}S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <endEvent id="EndUndo{key}"/><sequenceFlow id="Undo{key}Begin" sourceRef="StartUndo{key}" targetRef="Undo{key}Wait"/>
        <sequenceFlow id="Undo{key}End" sourceRef="Undo{key}Wait" targetRef="EndUndo{key}"/></subProcess>'''
        for key, delay in [('B', 5), ('C', 8), ('D', 25)])
    def activity(key, prompt, bindings):
        task_key = f'{key}Task' if wrapped else key
        task = (f'<task id="{task_key}"><extensionElements><g:config>{{"prompt":"{prompt}"}}</g:config>'
            f'{bindings}</extensionElements></task>')
        if not wrapped:
            return task
        return f'''<subProcess id="{key}">{typed_body}<startEvent id="Start{key}"/>{task}<endEvent id="End{key}"/>
          <sequenceFlow id="Begin{key}" sourceRef="Start{key}" targetRef="{task_key}"/>
          <sequenceFlow id="Finish{key}" sourceRef="{task_key}" targetRef="End{key}"/></subProcess>'''

    writer = activity('B', 'Produce a synthetic receipt', '<g:variables>{"outputs":["receipt"]}</g:variables>')
    reader = activity('C', 'Verify the synthetic receipt', '<g:variables>{"inputs":["receipt"]}</g:variables>' if consumes else '')
    inner = f'''<startEvent id="Start"/><parallelGateway id="Fork"/><parallelGateway id="Join"/>
        {writer}
        <intermediateCatchEvent id="ReadAfter"><timerEventDefinition><timeDuration>PT2S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        {reader}
        <subProcess id="D">{typed_body}<startEvent id="DS"/><endEvent id="DE"/>
          <sequenceFlow id="DoD" sourceRef="DS" targetRef="DE"/></subProcess>
        {nodes}{links}
        <endEvent id="Reverse"><compensateEventDefinition/></endEvent>
        <sequenceFlow id="Enter" sourceRef="Start" targetRef="Fork"/>
        <sequenceFlow id="Write" sourceRef="Fork" targetRef="B"/><sequenceFlow id="LeadRead" sourceRef="Fork" targetRef="ReadAfter"/>
        <sequenceFlow id="Read" sourceRef="ReadAfter" targetRef="C"/><sequenceFlow id="Independent" sourceRef="Fork" targetRef="D"/>
        <sequenceFlow id="FromB" sourceRef="B" targetRef="Join"/><sequenceFlow id="FromC" sourceRef="C" targetRef="Join"/>
        <sequenceFlow id="FromD" sourceRef="D" targetRef="Join"/><sequenceFlow id="Request" sourceRef="Join" targetRef="Reverse"/>
        {associations}'''
    if local:
        options = '{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn"}'
        inner = f'''<startEvent id="OuterStart"/><endEvent id="OuterDone"/>
          <subProcess id="Holder">{typed_body}<property id="Receipt" name="receipt" itemSubjectRef="m:Int"/>{inner}</subProcess>
          <sequenceFlow id="StartHolder" sourceRef="OuterStart" targetRef="Holder"/>
          <sequenceFlow id="FinishHolder" sourceRef="Holder" targetRef="OuterDone"/>'''
    return f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:m="urn:synthetic:compensation-data" targetNamespace="urn:synthetic:compensation-data">
      <itemDefinition id="Int" structureRef="xs:integer"/>
      <process id="Example" isExecutable="true"><extensionElements><g:workflow>{options}</g:workflow></extensionElements>
          {inner}
      </process></definitions>'''


@pytest.mark.asyncio
@pytest.mark.parametrize(('consumes', 'local', 'wrapped'), [(True, False, False), (False, False, False),
    (True, True, False), (True, True, True)])
async def test_compensation_follows_the_consumed_value_and_allows_unrelated_handlers(db, native, monkeypatch, consumes, local, wrapped):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    definition = await create(actor_agent_id=owner_id, title='Synthetic compensation data dependency',
        xml=compensation_data_xml(consumes=consumes, local=local, wrapped=wrapped))
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(20):
        await tick_run(db, launch.run_id)
        attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
            ProcessNodeRun.run_id == launch.run_id, ProcessNodeRun.node_key == ('BTask' if wrapped else 'B'))))
        if attempts:
            break
    assert attempts
    for _ in range(10):
        await tick_run(db, launch.run_id, result=lambda attempt: attempt.input if attempt.id != attempts[0].id else {'receipt': integer(7)})
    initial = (await inspect_run(launch.run_id, owner_id))['node_statuses']
    assert initial['B'] == 'success' and initial['ReadAfter'] == 'waiting'
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=3)
    for _ in range(22):
        await tick_run(db, launch.run_id, result={})
    during = (await inspect_run(launch.run_id, owner_id))['node_statuses']
    assert during['C'] == 'success'
    assert during['UndoCWait'] == 'waiting' and during['UndoDWait'] == 'waiting'
    assert during.get('UndoBWait') == (None if consumes else 'waiting')
    if consumes:
        receipt = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
            ProcessNodeRun.run_id == launch.run_id, ProcessNodeRun.node_key == ('CTask' if wrapped else 'C')))
        assert receipt.input['receipt'] == integer(7)
    clock += timedelta(seconds=9)
    for _ in range(12):
        await tick_run(db, launch.run_id)
    later = (await inspect_run(launch.run_id, owner_id))['node_statuses']
    assert later['UndoC'] == 'success' and later['UndoDWait'] == 'waiting'
    if consumes:
        assert later['UndoBWait'] == 'waiting'
    clock += timedelta(seconds=25)
    finished = await finish_run(db, launch.run_id)
    assert finished.status == 'success', finished.error_message


@pytest.mark.asyncio
@pytest.mark.parametrize('boundary', [False, True])
async def test_compensation_reverses_token_dependencies_while_independent_handlers_overlap(db, native, monkeypatch, boundary):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    definition = await create(actor_agent_id=owner_id, title='Synthetic dependency reversal',
        xml=compensation_dependencies_xml(boundary=boundary))
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launch.run_id
    await process_service.process_start_jobs(engine_code='galaris')

    async def advance(ticks):
        for _ in range(ticks):
            await tick_run(db, run_id)

    if boundary:
        await advance(12)
        clock += timedelta(seconds=2)
        await advance(12)
        snapshot = await inspect_run(run_id, owner_id)
        assert snapshot['node_statuses']['B'] == 'success'
        assert snapshot['node_statuses']['A'] == 'waiting'
        clock += timedelta(seconds=7)
    await advance(24)
    snapshot = await inspect_run(run_id, owner_id)
    if not boundary:
        assert snapshot['node_statuses']['UndoDWait'] == 'waiting'
        assert {'UndoAStart', 'UndoBStart', 'UndoCStart'}.isdisjoint(snapshot['node_statuses'])
        clock += timedelta(seconds=3)
        await advance(12)
        snapshot = await inspect_run(run_id, owner_id)
        assert snapshot['node_statuses'].get('UndoCWait') == 'waiting'
    assert snapshot['node_statuses'].get('UndoBWait') == 'waiting'
    assert snapshot['node_statuses'].get('UndoAStart') is None
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    if not boundary:
        await advance(12)
        snapshot = await inspect_run(run_id, owner_id)
        assert snapshot['node_statuses']['UndoB'] == 'success'
        assert snapshot['node_statuses']['UndoCWait'] == 'waiting'
        assert snapshot['node_statuses'].get('UndoAStart') is None
        clock += timedelta(seconds=10)
    finished = await finish_run(db, run_id)
    assert finished.status == 'success', finished.error_message
    handlers = {row.node_key: row for row in await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id,
        ProcessNodeRun.node_key.in_(['UndoA', 'UndoB', 'UndoC'])))}
    assert all(handler.status == 'success' for handler in handlers.values())
    assert handlers['UndoB'].finished_at <= handlers['UndoA'].started_at
    if not boundary:
        assert handlers['UndoC'].started_at < handlers['UndoB'].finished_at
        assert handlers['UndoC'].finished_at <= handlers['UndoA'].started_at


def compensation_subprocess_xml(*, loop=None, waiting=True, shared=False, recursive=False):
    characteristics = (f'<multiInstanceLoopCharacteristics isSequential="{str(loop == "sequential").lower()}">'
        '<loopDataInputRef>Collection</loopDataInputRef><inputDataItem id="Item" name="current"/>'
        '</multiInstanceLoopCharacteristics>') if loop else ''
    collection = '<dataObject id="Collection" name="items" isCollection="true"/>' if loop else ''
    recurse = ('''<intermediateThrowEvent id="UndoNested"><compensateEventDefinition activityRef="Nested"/></intermediateThrowEvent>
          <sequenceFlow id="UndoInner" sourceRef="Changed" targetRef="UndoNested"/>''') if recursive else ''
    nested = ('''<subProcess id="Nested"><startEvent id="Reserve"/><endEvent id="Reserved"/>
        <sequenceFlow id="ReservePath" sourceRef="Reserve" targetRef="Reserved"/>
      </subProcess><boundaryEvent id="NestedBoundary" attachedToRef="Nested"><compensateEventDefinition/></boundaryEvent>
      <subProcess id="Release" isForCompensation="true"><startEvent id="Free"/><endEvent id="Freed"/>
        <sequenceFlow id="FreePath" sourceRef="Free" targetRef="Freed"/>
      </subProcess><sequenceFlow id="ToNested" sourceRef="Record" targetRef="Nested"/>''') if recursive else ''
    catch = '<compensateEventDefinition id="RestoreDefinition"/>'
    start_catch = '<eventDefinitionRef>local:RestoreDefinition</eventDefinitionRef>' if shared else catch
    return f'''<definitions xmlns="{BPMN}" xmlns:local="{GALARIS}" xmlns:g="{GALARIS}"
      xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{GALARIS}">
      <itemDefinition id="WholeNumber" structureRef="xs:integer"/>{catch if shared else ''}
      <process id="Example" isExecutable="true"><extensionElements><g:workflow>{{"schema_version":"galaris.bpmn/v2",
      "token_semantics":"bpmn","variables":[{{"name":"live","type":"int","nullable":false,"default":{{"type":"int","value":1}}}},
      {{"name":"current","type":"int","nullable":false,"default":{{"type":"int","value":7}}}},
      {{"name":"items","type":"array","nullable":false,"default":{{"type":"array","value":[{{"type":"int","value":11}},{{"type":"int","value":22}}]}}}}]}}
      </g:workflow></extensionElements>{collection}<startEvent id="Start"/>
      <subProcess id="Host" name="Synthetic scope"><property id="Receipt" name="receipt" itemSubjectRef="local:WholeNumber"/>
        {characteristics}<startEvent id="HostStart"/><task id="Record"><extensionElements><g:config>{{"prompt":"Record the synthetic item"}}</g:config>
          <g:variables>{{"inputs":["current"],"outputs":["receipt"]}}</g:variables></extensionElements></task>
        {nested}<endEvent id="HostEnd"/>
        <subProcess id="Restore" triggeredByEvent="true"><startEvent id="RestoreStart">{start_catch}</startEvent>
          <task id="Observe"><extensionElements><g:config>{{"prompt":"Observe the saved value"}}</g:config>
            <g:variables>{{"inputs":["receipt","live","current"],"outputs":["receipt"]}}</g:variables></extensionElements></task>
          <task id="Changed"><extensionElements><g:config>{{"prompt":"Read the local change"}}</g:config>
            <g:variables>{{"inputs":["receipt"]}}</g:variables></extensionElements></task>
          {recurse}<endEvent id="RestoreEnd"/><sequenceFlow id="Inspect" sourceRef="RestoreStart" targetRef="Observe"/>
          <sequenceFlow id="Verify" sourceRef="Observe" targetRef="Changed"/>
          <sequenceFlow id="Restored" sourceRef="{'UndoNested' if recursive else 'Changed'}" targetRef="RestoreEnd"/>
        </subProcess>
        <sequenceFlow id="RecordStep" sourceRef="HostStart" targetRef="Record"/>
        <sequenceFlow id="Saved" sourceRef="{'Nested' if recursive else 'Record'}" targetRef="HostEnd"/>
        {'<association id="NestedAssociation" sourceRef="NestedBoundary" targetRef="Release" associationDirection="One"/>' if recursive else ''}
      </subProcess>
      <task id="Update"><extensionElements><g:config>{{"prompt":"Change the outer value"}}</g:config>
        <g:variables>{{"inputs":["live"],"outputs":["live"]}}</g:variables></extensionElements></task>
      <endEvent id="Compensate"><compensateEventDefinition activityRef="Host" waitForCompletion="{str(waiting).lower()}"/></endEvent>
      <sequenceFlow id="Begin" sourceRef="Start" targetRef="Host"/><sequenceFlow id="UpdateOuter" sourceRef="Host" targetRef="Update"/>
      <sequenceFlow id="Request" sourceRef="Update" targetRef="Compensate"/>
      </process></definitions>'''


@pytest.mark.parametrize('shared', [False, True])
def test_compensation_event_subprocess_and_local_property_round_trip(shared):
    xml = compensation_subprocess_xml(loop='sequential', shared=shared, recursive=True)
    validate_bpmn_schema(xml, 'compensation.bpmn')
    graph = compile_bpmn(xml)
    assert graph.node('Host').body.local_properties[0].binding.ref == 'Receipt'
    assert graph.node('Host').compensation_subprocess.body.node('RestoreStart').start_interrupting is False
    graph.flows[0].id = 'Edited'
    for source in (to_bpmn(graph), edit_document_graph(xml, graph, 'compensation')):
        validate_bpmn_schema(source, 'compensation.bpmn')
        imported = compile_bpmn(source)
        assert imported.node('Host').body.local_properties == graph.node('Host').body.local_properties
        assert imported.node('Host').compensation_subprocess.body.node('RestoreStart').compensation_event == (
            graph.node('Host').compensation_subprocess.body.node('RestoreStart').compensation_event)
        assert '<bpmn:property' in source
    with pytest.raises(ValueError, match='unique declared process variables'):
        compile_bpmn(xml.replace('"inputs":["live"],"outputs":["live"]', '"inputs":["receipt"],"outputs":["live"]'))


@pytest.mark.asyncio
@pytest.mark.parametrize(('loop', 'waiting', 'recursive'), [(None, True, True), ('sequential', False, True), ('parallel', True, False)])
async def test_event_subprocess_restores_each_snapshot_and_reads_live_outer_data(db, native, loop, waiting, recursive):
    owner, _ = native
    owner_id = owner.id
    xml = compensation_subprocess_xml(loop=loop, waiting=waiting, recursive=recursive)
    definition = await create(actor_agent_id=owner_id, title='Synthetic compensation snapshots', xml=xml)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code='galaris')

    def result(attempt):
        inputs = attempt.input
        if set(inputs) == {'current'}:
            return {'receipt': integer(inputs['current']['value'] * 10)}
        if set(inputs) == {'live'}:
            return {'live': integer(99)}
        if 'live' in inputs:
            return {'receipt': integer(-inputs['receipt']['value'])}
        return {}

    attempts = select(ProcessNodeAttempt, ProcessNodeRun.node_key).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id)
    expected_simultaneous = 2 if loop == 'parallel' else 1
    for _ in range(45):
        run = await tick_run(db, run_id, result=result,
            complete_attempt=lambda attempt: not {'receipt', 'live'} <= attempt.input.keys())
        assert run.status == 'running', run.error_message
        admitted = (await db.execute(attempts.where(ProcessNodeRun.node_key == 'Observe'))).all()
        if len(admitted) == expected_simultaneous:
            break
    else:
        pytest.fail('Compensation did not start from the saved snapshot')
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    finished = await finish_run(db, run_id, result=result)
    assert finished.status == 'success', finished.error_message
    observations = [(attempt.input['current']['value'], attempt.input['receipt']['value'], attempt.input['live']['value'])
        for attempt, node in await db.execute(attempts) if node == 'Observe']
    current = [7] if loop is None else [11, 22]
    assert sorted(observations) == [(item, item * 10, 99) for item in current]
    assert sorted(attempt.input['receipt']['value'] for attempt, node in await db.execute(attempts) if node == 'Changed') == (
        sorted(-item * 10 for item in current))
    assert 'receipt' not in finished.data
    assert finished.data['live'] == integer(99)
    runs = (await inspect_run(run_id, owner_id))['nodes']
    assert sum(row['node_key'] == 'Release' and row['status'] == 'success' for row in runs) == (len(current) if recursive else 0)


def abort_compensation_xml(mode):
    def compensable(name, *, slow=False):
        undo = f'Undo{name}'
        work = (f'<intermediateCatchEvent id="{undo}Delay"><timerEventDefinition><timeDuration>PT5S</timeDuration>'
            f'</timerEventDefinition></intermediateCatchEvent><sequenceFlow id="{undo}Wait" sourceRef="{undo}Start" targetRef="{undo}Delay"/>'
            if slow else '')
        return f'''<subProcess id="{name}"><startEvent id="{name}Start"/><endEvent id="{name}Done"/>
            <sequenceFlow id="{name}Work" sourceRef="{name}Start" targetRef="{name}Done"/></subProcess>
          <boundaryEvent id="{name}Boundary" attachedToRef="{name}"><compensateEventDefinition/></boundaryEvent>
          <subProcess id="{undo}" isForCompensation="true"><startEvent id="{undo}Start"/>{work}<endEvent id="{undo}End"/>
            <sequenceFlow id="{undo}Done" sourceRef="{undo + ('Delay' if slow else 'Start')}" targetRef="{undo}End"/></subProcess>'''

    def association(name):
        return f'<association id="{name}Undo" sourceRef="{name}Boundary" targetRef="Undo{name}" associationDirection="One"/>'

    def handler(target=None):
        end = f'<compensateEventDefinition activityRef="{target}"/>' if target else ''
        return f'''<subProcess id="Custom" triggeredByEvent="true">
          <startEvent id="Succeed"><errorEventDefinition errorRef="Failure"/></startEvent><endEvent id="Recovered">{end}</endEvent>
          <sequenceFlow id="Recover" sourceRef="Succeed" targetRef="Recovered"/></subProcess>'''

    outer_handler = handler() if mode == 'outer_event' else ''
    inner_handler = handler('Second' if mode == 'inline_explicit' else None) if mode in {'inline', 'inline_explicit'} else ''
    catcher = ('''<boundaryEvent id="Caught" attachedToRef="Outer"><errorEventDefinition errorRef="Failure"/></boundaryEvent>
      <endEvent id="CaughtEnd"/><sequenceFlow id="RecoverOutside" sourceRef="Caught" targetRef="CaughtEnd"/>''' if mode == 'boundary' else '')
    return f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="{GALARIS}">
      <error id="Failure" errorCode="OUT_OF_STOCK"/><process id="Example" isExecutable="true"><startEvent id="Entry"/>
        <subProcess id="Outer"><startEvent id="OuterStart"/>{compensable('First')}
          <subProcess id="Inner"><startEvent id="InnerStart"/>{compensable('Second', slow=True)}
            <parallelGateway id="Fork"/><task id="Active"><extensionElements><g:config>{{"prompt":"Wait for a synthetic response"}}</g:config></extensionElements></task>
            <task id="Trigger"><extensionElements><g:config>{{"prompt":"Open the synthetic error path"}}</g:config></extensionElements></task>
            <endEvent id="Raise"><errorEventDefinition errorRef="Failure"/></endEvent><endEvent id="InnerEnd"/>{inner_handler}
            <sequenceFlow id="BeforeSecond" sourceRef="InnerStart" targetRef="Second"/>
            <sequenceFlow id="AfterSecond" sourceRef="Second" targetRef="Fork"/>
            <sequenceFlow id="TakeActive" sourceRef="Fork" targetRef="Active"/><sequenceFlow id="TakeTrigger" sourceRef="Fork" targetRef="Trigger"/>
            <sequenceFlow id="StillActive" sourceRef="Active" targetRef="InnerEnd"/><sequenceFlow id="Fault" sourceRef="Trigger" targetRef="Raise"/>
            {association('Second')}
          </subProcess><endEvent id="OuterEnd"/>{outer_handler}
          <sequenceFlow id="ReserveFirst" sourceRef="OuterStart" targetRef="First"/><sequenceFlow id="Inward" sourceRef="First" targetRef="Inner"/>
          <sequenceFlow id="Outward" sourceRef="Inner" targetRef="OuterEnd"/>{association('First')}
        </subProcess>{catcher}<endEvent id="End"/><sequenceFlow id="Enter" sourceRef="Entry" targetRef="Outer"/>
        <sequenceFlow id="Finish" sourceRef="Outer" targetRef="End"/>
      </process></definitions>'''


@pytest.mark.asyncio
@pytest.mark.parametrize(('mode', 'expected', 'automatic'), [
    ('boundary', ['Second', 'First'], True), ('unhandled', ['Second', 'First'], True),
    ('outer_event', ['Second'], True), ('inline', [], False), ('inline_explicit', ['Second'], False),
])
async def test_modeled_error_waits_for_stops_then_compensates_unwound_scopes_before_propagation(
        db, native, monkeypatch, mode, expected, automatic):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    xml = abort_compensation_xml(mode)
    validate_bpmn_schema(xml, 'abort-compensation.bpmn')
    definition = await create(actor_agent_id=owner_id, title='Synthetic fault compensation', xml=xml)
    launched = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code, input_data={})
    run_id = launched.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    attempts = select(ProcessNodeRun.node_key, ProcessNodeAttempt).join(ProcessNodeAttempt).where(ProcessNodeRun.run_id == run_id)
    for _ in range(28):
        await process_service.refresh_run(run_id)
        active = dict((await db.execute(attempts)).all())
        if set(active) == {'Active', 'Trigger'}:
            break
    else:
        pytest.fail('Both activities must be admitted before the modeled Error')
    held_task = active['Active'].task_id
    trigger = active['Trigger'].id
    held = await task_service.get_by_id(held_task)
    held.lease_token = uuid4()
    await db.commit()
    for _ in range(12):
        await tick_run(db, run_id, result={}, complete_attempt=lambda attempt: attempt.id == trigger)
        statuses = (await inspect_run(run_id, owner_id))['node_statuses']
        if statuses.get('Active') == 'cancelling':
            break
    assert statuses['Active'] == 'cancelling' and statuses['Raise'] == 'waiting'
    assert {'UndoSecond', 'UndoFirst', 'Caught', 'Custom'}.isdisjoint(statuses)
    held = await task_service.get_by_id(held_task)
    held.lease_token = None
    await db.commit()
    if expected:
        for _ in range(24):
            run = await process_service.refresh_run(run_id)
            assert run.status == 'running', run.error_message
            statuses = (await inspect_run(run_id, owner_id))['node_statuses']
            if statuses.get('UndoSecondDelay') == 'waiting':
                break
        else:
            pytest.fail('The first compensation must remain active before Error propagation')
        assert statuses['Active'] == 'cancelled'
        assert statuses.get('UndoFirst') in {None, 'ready'}
        assert 'Caught' not in statuses
        if automatic:
            assert statuses['Raise'] == 'waiting' and 'Custom' not in statuses
        else:
            assert statuses['Recovered'] == 'waiting' and statuses['Raise'] == 'success'
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    finished = await finish_run(db, run_id, result={})
    assert finished.status == ('error' if mode == 'unhandled' else 'success'), finished.error_message
    if mode == 'unhandled':
        assert finished.error_code == 'OUT_OF_STOCK'
    receipts = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id,
        ProcessRunEvent.event_type == 'node.compensation.requested').order_by(ProcessRunEvent.id)))
    assert [receipt.payload['activity'] for receipt in receipts] == expected
    assert all(receipt.payload.get('error_code') == ('OUT_OF_STOCK' if automatic else None) for receipt in receipts)
    final = (await inspect_run(run_id, owner_id))['node_statuses']
    assert all(final['Undo' + name] == 'success' for name in expected)
    assert ('CaughtEnd' in final) == (mode == 'boundary')
    assert (final.get('End') == 'success') == (mode not in {'boundary', 'unhandled'})


@pytest.mark.asyncio
async def test_call_activity_receives_the_original_error_after_the_called_process_compensates(db, native, monkeypatch):
    owner, _ = native
    owner_id = owner.id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    child = await create(actor_agent_id=owner_id, title='Synthetic child with abort compensation', xml=abort_compensation_xml('unhandled'))
    xml = f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="{GALARIS}">
      <error id="Failure" errorCode="OUT_OF_STOCK"/>
      <process id="Caller" isExecutable="true"><startEvent id="Entry"/>
        <callActivity id="Call" calledElement="g:Process_{child.code}"/><endEvent id="End"/>
        <boundaryEvent id="Catch" attachedToRef="Call"><errorEventDefinition errorRef="Failure"/></boundaryEvent><endEvent id="Handled"/>
        <sequenceFlow id="Launch" sourceRef="Entry" targetRef="Call"/><sequenceFlow id="Complete" sourceRef="Call" targetRef="End"/>
        <sequenceFlow id="CatchError" sourceRef="Catch" targetRef="Handled"/>
      </process></definitions>'''
    parent = await create(actor_agent_id=owner_id, title='Synthetic caller observing the compensated fault', xml=xml)
    started = await process_service.start_process(agent_id=owner_id, workflow_id=parent.code, input_data={})
    run_id = started.run_id
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(12):
        status = await process_service.refresh_run(run_id)
        assert status.status == 'running', status.error_message
        child_id = await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id))
        if child_id is not None:
            break
    else:
        pytest.fail('The Call Activity must admit a child process')
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(25):
        await process_service.refresh_run(child_id)
        trigger = await db.scalar(select(ProcessNodeAttempt.id).join(ProcessNodeRun)
            .where(ProcessNodeRun.run_id == child_id, ProcessNodeRun.node_key == 'Trigger', ProcessNodeAttempt.task_id.is_not(None)))
        if trigger is not None:
            break
    else:
        pytest.fail('The child must reach the branch that throws the BPMN error')
    for _ in range(25):
        await tick_run(db, child_id, result={}, complete_attempt=lambda attempt: attempt.id == trigger)
        await process_service.refresh_run(run_id)
        if (await inspect_run(child_id, owner_id))['node_statuses'].get('UndoSecondDelay') == 'waiting':
            break
    else:
        pytest.fail('The child must compensate before reporting a terminal error')
    caller = await inspect_run(run_id, owner_id)
    assert caller['node_statuses']['Call'] == 'waiting' and 'Catch' not in caller['node_statuses']
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    failed = await finish_run(db, child_id)
    assert failed.status == 'error' and failed.error_code == 'OUT_OF_STOCK'
    finished = await finish_run(db, run_id)
    assert finished.status == 'success', finished.error_message
    caller = await inspect_run(run_id, owner_id)
    assert caller['node_statuses']['Handled'] == 'success' and 'End' not in caller['node_statuses']


def called_compensation_xml():
    profile = '<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn"}</g:workflow></extensionElements>'
    root_profile = profile.replace('"token_semantics":"bpmn"', '"token_semantics":"bpmn","variables":'
        '[{"name":"receipt","type":"int","nullable":false}]')
    return f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="urn:synthetic:called-compensation">
      <process id="Service" isExecutable="true">{root_profile}<startEvent id="Start"/>
        <task id="Record"><extensionElements><g:config>{{"prompt":"Produce a synthetic receipt"}}</g:config>
          <g:variables>{{"outputs":["receipt"]}}</g:variables></extensionElements></task>
        <endEvent id="Finish"/>
        <boundaryEvent id="UndoRecord" attachedToRef="Record"><compensateEventDefinition/></boundaryEvent>
        <subProcess id="Release" isForCompensation="true">{profile}<startEvent id="ReleaseStart"/><endEvent id="Released"/>
          <sequenceFlow id="ReleasePath" sourceRef="ReleaseStart" targetRef="Released"/>
        </subProcess>
        <subProcess id="Restore" triggeredByEvent="true">{profile}
          <startEvent id="Compensation" isInterrupting="false"><compensateEventDefinition/></startEvent>
          <intermediateCatchEvent id="Delay"><timerEventDefinition><timeDuration>PT5S</timeDuration></timerEventDefinition></intermediateCatchEvent>
          <task id="Verify"><extensionElements><g:config>{{"prompt":"Read the original receipt"}}</g:config>
            <g:variables>{{"inputs":["receipt"]}}</g:variables></extensionElements></task>
          <endEvent id="ReverseRecord"><compensateEventDefinition activityRef="Record"/></endEvent>
          <sequenceFlow id="Hold" sourceRef="Compensation" targetRef="Delay"/>
          <sequenceFlow id="Inspect" sourceRef="Delay" targetRef="Verify"/>
          <sequenceFlow id="Reverse" sourceRef="Verify" targetRef="ReverseRecord"/>
        </subProcess>
        <sequenceFlow id="Begin" sourceRef="Start" targetRef="Record"/>
        <sequenceFlow id="Complete" sourceRef="Record" targetRef="Finish"/>
        <association id="UndoAssociation" sourceRef="UndoRecord" targetRef="Release" associationDirection="One"/>
      </process></definitions>'''


@pytest.mark.asyncio
@pytest.mark.parametrize(('waiting', 'cancelled'), [(False, False), (True, False), (True, True)])
async def test_call_compensates_the_frozen_child_and_can_reverse_its_completed_steps(db, native, monkeypatch, waiting, cancelled):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    original_xml = called_compensation_xml()
    child = await create(actor_agent_id=owner_id, title='Synthetic compensable called process', xml=original_xml)
    parent_xml = f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="{GALARIS}">
      <process id="Caller" isExecutable="true"><startEvent id="Entry"/>
        <callActivity id="Call" calledElement="g:Process_{child.code}"/>
        <intermediateCatchEvent id="Hold"><timerEventDefinition><timeDuration>PT2S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <intermediateThrowEvent id="Undo"><compensateEventDefinition activityRef="Call" waitForCompletion="{str(waiting).lower()}"/></intermediateThrowEvent>
        <intermediateThrowEvent id="Duplicate"><compensateEventDefinition activityRef="Call" waitForCompletion="false"/></intermediateThrowEvent>
        <endEvent id="End"/>
        <sequenceFlow id="Launch" sourceRef="Entry" targetRef="Call"/>
        <sequenceFlow id="Pause" sourceRef="Call" targetRef="Hold"/>
        <sequenceFlow id="Request" sourceRef="Hold" targetRef="Undo"/>
        <sequenceFlow id="RepeatedRequest" sourceRef="Undo" targetRef="Duplicate"/>
        <sequenceFlow id="Continue" sourceRef="Duplicate" targetRef="End"/>
      </process></definitions>'''
    parent = await create(actor_agent_id=owner_id, title='Synthetic caller requesting compensation', xml=parent_xml)
    started = await process_service.start_process(agent_id=owner_id, workflow_id=parent.code, input_data={})
    run_id = started.run_id

    async def descendants():
        return list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run_id).order_by(ProcessRun.created_at)))

    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(12):
        await process_service.refresh_run(run_id)
        if rows := await descendants():
            break
    assert len(rows) == 1
    original_id = rows[0].id
    await process_service.process_start_jobs(engine_code='galaris')
    original = await finish_run(db, original_id, result={'receipt': integer(7)})
    assert original.status == 'success' and original.data == {'receipt': integer(7)}
    original_finished = original.finished_at
    original_state = await inspect_run(original_id, owner_id)
    assert 'Restore' not in original_state['node_statuses']
    for _ in range(10):
        await process_service.refresh_run(run_id)
    assert (await inspect_run(run_id, owner_id))['node_statuses']['Hold'] == 'waiting'
    await update(child.code, owner_id, expected_revision=child.revision, xml=original_xml.replace('id="Restore"', 'id="NewRestore"'))
    clock += timedelta(seconds=3)
    for _ in range(16):
        await process_service.refresh_run(run_id)
        rows = await descendants()
        if len(rows) == 2:
            break
    assert len(rows) == 2
    compensation_id = next(row.id for row in rows if row.id != original_id)
    await process_service.process_start_jobs(engine_code='galaris')
    for _ in range(12):
        await process_service.refresh_run(compensation_id)
        await process_service.refresh_run(run_id)
    caller = (await inspect_run(run_id, owner_id))['node_statuses']
    undo = (await inspect_run(compensation_id, owner_id))['node_statuses']
    assert undo['Delay'] == 'waiting' and 'Record' not in undo and 'NewRestore' not in undo
    assert caller['Undo'] == ('waiting' if waiting else 'success')
    assert ('End' in caller) is not waiting
    if cancelled:
        await process_service.cancel_run(run_id)
        compensated = await finish_run(db, compensation_id)
        caller_finished = await finish_run(db, run_id)
        assert compensated.status == caller_finished.status == 'cancelled'
        original = await db.get(ProcessRun, original_id, populate_existing=True)
        assert original.status == 'success' and original.finished_at == original_finished and original.data == {'receipt': integer(7)}
        assert len(await descendants()) == 2
        return
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    compensated = await finish_run(db, compensation_id, result={})
    assert compensated.status == 'success', compensated.error_message
    verified = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == compensation_id, ProcessNodeRun.node_key == 'Verify'))
    assert verified.input == {'receipt': integer(7)}
    undo = (await inspect_run(compensation_id, owner_id))['node_statuses']
    assert undo['Release'] == 'success'
    caller_finished = await finish_run(db, run_id)
    assert caller_finished.status == 'success', caller_finished.error_message
    original = await db.get(ProcessRun, original_id, populate_existing=True)
    assert original.status == 'success' and original.finished_at == original_finished and original.data == {'receipt': integer(7)}
    assert (await inspect_run(original_id, owner_id))['node_statuses'] == original_state['node_statuses']
    assert len(await descendants()) == 2


@pytest.mark.asyncio
@pytest.mark.parametrize('sequential', [False, True])
async def test_each_completed_call_instance_compensates_its_own_snapshot(db, native, monkeypatch, sequential):
    owner_id = native[0].id
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, 'now', lambda: clock)
    child = await create(actor_agent_id=owner_id, title='Synthetic repeated called process', xml=called_compensation_xml())
    xml = f'''<definitions xmlns="{BPMN}" xmlns:g="{GALARIS}" targetNamespace="{GALARIS}">
      <process id="Caller" isExecutable="true"><startEvent id="Entry"/>
        <callActivity id="Call" calledElement="g:Process_{child.code}">
          <multiInstanceLoopCharacteristics isSequential="{str(sequential).lower()}"><loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>
        </callActivity>
        <endEvent id="Undo"><compensateEventDefinition activityRef="Call"/></endEvent>
        <sequenceFlow id="Launch" sourceRef="Entry" targetRef="Call"/>
        <sequenceFlow id="Request" sourceRef="Call" targetRef="Undo"/>
      </process></definitions>'''
    parent = await create(actor_agent_id=owner_id, title='Synthetic repeated compensating caller', xml=xml)
    started = await process_service.start_process(agent_id=owner_id, workflow_id=parent.code, input_data={})
    run_id = started.run_id
    snapshots = {}

    async def advance(ticks):
        compensations = []
        for _ in range(ticks):
            await process_service.process_start_jobs(engine_code='galaris')
            await process_service.refresh_run(run_id)
            children = list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run_id)
                .order_by(ProcessRun.created_at, ProcessRun.id)))
            compensations = []
            for row in children:
                if row.launch_snapshot.get('compensation_source'):
                    compensations.append(row)
                    await tick_run(db, row.id, result={})
                else:
                    receipt = snapshots.setdefault(str(row.id), integer(7 + len(snapshots)))
                    await tick_run(db, row.id, result={'receipt': receipt})
        return compensations

    first = await advance(32)
    assert len(snapshots) == 2
    assert len(first) == (1 if sequential else 2)
    if sequential:
        assert first[0].launch_snapshot['compensation_source'] == list(snapshots)[-1]
    for row in first:
        assert (await inspect_run(row.id, owner_id))['node_statuses']['Delay'] == 'waiting'
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    clock += timedelta(seconds=6)
    await advance(18)
    clock += timedelta(seconds=6)
    compensations = await advance(18)
    assert len(compensations) == 2
    assert (await finish_run(db, run_id)).status == 'success'
    assert {row.launch_snapshot['compensation_source'] for row in compensations} == snapshots.keys()
    for row in compensations:
        verified = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
            ProcessNodeRun.run_id == row.id, ProcessNodeRun.node_key == 'Verify'))
        assert verified.input == {'receipt': snapshots[row.launch_snapshot['compensation_source']]}
