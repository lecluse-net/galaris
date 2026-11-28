"""Run processes that reference declarations from versioned BPMN imports."""


import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, compile_bpmn
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessRun, ProcessSignalStartDelivery
from app.process.native_definitions import create, read, update
from app.process.signal_dispatch import deliver_process_signal_starts

from .test_bpmn_message_dispatch import launch, task_exchange
from .test_bpmn_message_start import message_start_exchange
from .test_bpmn_signal_data import recipient_xml, sender_xml
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


ROOT_PATH = "model/main.bpmn"
EVENTS_PATH = "shared/events.bpmn"
DATA_PATH = "shared/contracts/data.bpmn"
EVENTS_NS = "urn:synthetic:runtime:events"
DATA_NS = "urn:synthetic:runtime:data"
DATA = f"""<definitions xmlns="{BPMN}" xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{DATA_NS}">
  <itemDefinition id="ReleaseData" structureRef="xs:integer"/>
  <signal id="Released" name="Release recorded" structureRef="ReleaseData"/>
  <message id="Dispatched" name="Order dispatched"/>
  <error id="Rejected" errorCode="ORDER_REJECTED"/>
</definitions>"""
EVENTS = f"""<definitions xmlns="{BPMN}" xmlns:d="{DATA_NS}" targetNamespace="{EVENTS_NS}">
  <import importType="{BPMN}" namespace="{DATA_NS}" location="contracts/data.bpmn"/>
  <signalEventDefinition id="release_event" signalRef="d:Released"/>
  <messageEventDefinition id="notice_event" messageRef="d:Dispatched"/>
  <timerEventDefinition id="schedule"><timeDate>2037-08-03T09:30:00Z</timeDate></timerEventDefinition>
  <errorEventDefinition id="rejected_event" errorRef="d:Rejected"/>
</definitions>"""
SOURCES = {EVENTS_PATH: EVENTS, DATA_PATH: DATA}


def with_event_import(xml: str) -> str:
    xml = xml.replace("targetNamespace=", f'xmlns:events="{EVENTS_NS}" xmlns:data="{DATA_NS}" targetNamespace=', 1)
    position = xml.index(">", xml.index("targetNamespace=")) + 1
    return xml[:position] + (
        f'<import xmlns="{BPMN}" importType="{BPMN}" namespace="{EVENTS_NS}" location="../{EVENTS_PATH}"/>'
    ) + xml[position:]


def split_message_exchange(starts: bool, inferred: bool, multiple_flows: bool) -> tuple[dict[str, str], str, str, str, str]:
    sender_ns = "urn:synthetic:sender"
    receiver_ns = "urn:synthetic:receiver"
    collaboration_ns = "urn:synthetic:shipping"
    catalogue_ns = "urn:synthetic:catalogue"
    sender_file = "participants/send.bpmn"
    receiver_file = "participants/receive.bpmn"
    message_import = f'<import importType="{BPMN}" namespace="{DATA_NS}" location="../{DATA_PATH}"/>'
    catalogue_import = f'<import importType="{BPMN}" namespace="{catalogue_ns}" location="../exchange/catalogue.bpmn"/>'
    task_message = '' if inferred else ' messageRef="data:Dispatched"'
    sender = f'''<definitions xmlns="{BPMN}" xmlns:data="{DATA_NS}" targetNamespace="{sender_ns}">
      {catalogue_import}{message_import}
      <process id="Work" isExecutable="true">
        <startEvent id="begin"/><sendTask id="transfer"{task_message}/><endEvent id="done"/>
        <sequenceFlow id="enter" sourceRef="begin" targetRef="transfer"/>
        <sequenceFlow id="exit" sourceRef="transfer" targetRef="done"/>
      </process>
    </definitions>'''
    receiver_entry = ('<startEvent id="transfer"><messageEventDefinition messageRef="data:Dispatched"/></startEvent>'
        if starts else f'''<startEvent id="begin"/><receiveTask id="transfer"{task_message}/>
          <sequenceFlow id="enter" sourceRef="begin" targetRef="transfer"/>''')
    receiver = f'''<definitions xmlns="{BPMN}" xmlns:data="{DATA_NS}" targetNamespace="{receiver_ns}">
      {catalogue_import}{message_import}
      <process id="Work" isExecutable="true">
        {receiver_entry}<endEvent id="done"/>
        <sequenceFlow id="exit" sourceRef="transfer" targetRef="done"/>
      </process>
    </definitions>'''
    sources = {
        sender_file: sender,
        receiver_file: receiver,
        DATA_PATH: DATA,
        "exchange/catalogue.bpmn": f'''<definitions xmlns="{BPMN}" targetNamespace="{catalogue_ns}">
          <import importType="{BPMN}" namespace="{collaboration_ns}" location="shipping.bpmn"/>
        </definitions>''',
        "exchange/shipping.bpmn": f'''<definitions xmlns="{BPMN}" targetNamespace="{collaboration_ns}"
          xmlns:ship="{sender_ns}" xmlns:recv="{receiver_ns}" xmlns:data="{DATA_NS}">
          <import importType="{BPMN}" namespace="{sender_ns}" location="../{sender_file}"/>
          <import importType="{BPMN}" namespace="{receiver_ns}" location="../{receiver_file}"/>
          {message_import}
          <collaboration id="Shipping">
            <participant id="Sender" processRef="ship:Work"/>
            <participant id="Receiver" processRef="recv:Work"/>
            <messageFlow id="Delivery" sourceRef="ship:transfer" targetRef="recv:transfer" messageRef="data:Dispatched"/>
          </collaboration>
        </definitions>''',
    }
    if multiple_flows:
        other = collaboration_ns + ":alternate"
        sources["exchange/alternate.bpmn"] = sources["exchange/shipping.bpmn"].replace(collaboration_ns, other)
        sources["exchange/catalogue.bpmn"] = sources["exchange/catalogue.bpmn"].replace("</definitions>",
            f'<import importType="{BPMN}" namespace="{other}" location="alternate.bpmn"/></definitions>')
    return sources, sender_file, receiver_file, sender_ns, receiver_ns


@pytest.mark.asyncio
@pytest.mark.parametrize(("starts", "inferred", "multiple_flows", "defining_collaboration", "shared_receiver"), [
    pytest.param(False, False, False, False, False, id="waiting"),
    pytest.param(False, True, False, False, False, id="message-inferred-from-imported-flow"),
    pytest.param(True, False, False, False, False, id="start"),
    pytest.param(True, True, True, False, False, id="homonymous-flows-from-distinct-collaborations"),
    pytest.param(True, True, True, True, False, id="only-the-imported-defining-collaboration"),
    pytest.param(True, False, False, False, True, id="target-is-a-shared-pool-in-an-imported-collaboration"),
])
async def test_message_crosses_files_with_identical_process_and_node_ids(db, native, starts, inferred, multiple_flows,
                                                                       defining_collaboration, shared_receiver):
    owner, _ = native
    sources, sender_file, receiver_file, sender_ns, receiver_ns = split_message_exchange(starts, inferred, multiple_flows)
    if shared_receiver:
        path = "exchange/shipping.bpmn"
        sources[path] = (sources[path].replace('<participant id="Receiver" processRef="recv:Work"/>',
            '<participant id="Receiver" processRef="recv:Work"/><participant id="Backup" processRef="recv:Work"/>')
            .replace('targetRef="recv:transfer"', 'targetRef="Backup"'))
    if defining_collaboration:
        for path in (sender_file, receiver_file):
            sources[path] = sources[path].replace("targetNamespace=", 'xmlns:chosen="urn:synthetic:shipping:alternate" targetNamespace=', 1)
            sources[path] = sources[path].replace('<process id="Work"', '<process id="Work" definitionalCollaborationRef="chosen:Shipping"')
        sources[DATA_PATH] = DATA.replace("</definitions>", '<message id="Cancelled"/></definitions>')
        sources["exchange/shipping.bpmn"] = sources["exchange/shipping.bpmn"].replace('messageRef="data:Dispatched"',
            'messageRef="data:Cancelled"')
    sender = await create(actor_agent_id=owner.id, title="Synthetic shipping emitter",
        xml=sources[sender_file], imports={key: xml for key, xml in sources.items() if key != sender_file},
        location=sender_file)
    receiver = await create(actor_agent_id=owner.id, title="Synthetic receiving process",
        xml=sources[receiver_file], imports={key: xml for key, xml in sources.items() if key != receiver_file},
        location=receiver_file)
    unrelated = await create(actor_agent_id=owner.id, title="Synthetic homonymous receiving process",
        xml=sources[receiver_file].replace(receiver_ns, "urn:synthetic:other-receiver").replace(
            '<receiveTask id="transfer"/>', '<receiveTask id="transfer" messageRef="data:Dispatched"/>'),
        imports=sources, location="participants/other.bpmn")
    target_occurrence = None
    unrelated_occurrence = None
    if not starts:
        target_run = await launch(owner, receiver.code, "active-file-receiver")
        target_occurrence = await armed(db, target_run, "transfer")
        other_run = await launch(owner, unrelated.code, "other-file-receiver")
        unrelated_occurrence = await armed(db, other_run, "transfer")

    emission = await launch(owner, sender.code, "file-emitter")
    sent = await finish_run(db, emission)
    assert sent.status == "success", sent.error_message
    dispatches = (await db.scalars(select(ProcessMessageDispatch))).all()
    collaborations = set() if defining_collaboration else {"urn:synthetic:shipping"}
    if multiple_flows:
        collaborations.add("urn:synthetic:shipping:alternate")
    assert len(dispatches) == len(collaborations)
    assert {dispatch.route["collaboration_namespace"] for dispatch in dispatches} == collaborations
    assert {dispatch.route["flow"] for dispatch in dispatches} == {"Delivery"}
    assert all(dispatch.route["source_namespace"] == sender_ns
        and dispatch.route["target_namespace"] == receiver_ns for dispatch in dispatches)
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == len(dispatches)
    assert await deliver_process_messages() == 0
    for dispatch in dispatches:
        await db.refresh(dispatch)
        assert dispatch.delivered_at is not None
    if starts:
        target_runs = {dispatch.target_run_id for dispatch in dispatches}
        assert None not in target_runs and len(target_runs) == len(dispatches)
        assert not (await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == unrelated.id))).all()
    else:
        assert dispatches[0].target_occurrence_id == target_occurrence.id
        target_runs = {target_run}
        await db.refresh(unrelated_occurrence)
        assert unrelated_occurrence.status == "waiting"
    await process_service.process_start_jobs(engine_code="galaris")
    for target_run in target_runs:
        selected = await db.get(ProcessRun, target_run)
        assert selected.process_id == receiver.id
        if shared_receiver:
            assert selected.launch_snapshot["bpmn_participant"] == {
                "namespace": "urn:synthetic:shipping", "collaboration": "Shipping", "id": "Backup"}
        assert (await finish_run(db, selected.id)).status == "success"


@pytest.mark.asyncio
async def test_separate_imported_collaborations_can_correlate_different_values_under_the_same_key_name(db, native):
    owner, _ = native
    sources, sender_file, receiver_file, _, _ = split_message_exchange(False, False, True)
    sources[DATA_PATH] = DATA.replace('<message id="Dispatched" name="Order dispatched"/>', '''
        <itemDefinition id="OrderText" structureRef="xs:string"/>
        <message id="Dispatched" itemRef="OrderText"/>''')
    task = '''<sendTask id="{task}" messageRef="data:Dispatched">
      <ioSpecification>
        <dataInput id="{task}Value" itemSubjectRef="data:OrderText"/>
        <inputSet><dataInputRefs>{task}Value</dataInputRefs></inputSet><outputSet/>
      </ioSpecification>
      <dataInputAssociation><sourceRef>{source}Data</sourceRef><targetRef>{task}Value</targetRef></dataInputAssociation>
    </sendTask>'''
    sender = (sources[sender_file].replace("targetNamespace=", f'xmlns:g="{GALARIS}" targetNamespace=', 1)
        .replace('<startEvent id="begin"/>', '''
          <property id="orderData" name="order" itemSubjectRef="data:OrderText"/>
          <property id="backupData" name="backup" itemSubjectRef="data:OrderText"/>
          <startEvent id="begin"><extensionElements><g:variables>{"inputs":["order","backup"]}</g:variables>
          </extensionElements></startEvent>''')
        .replace('<sendTask id="transfer" messageRef="data:Dispatched"/>',
            task.format(task="transfer", source="order") + task.format(task="backupTransfer", source="backup"))
        .replace('sourceRef="transfer" targetRef="done"/>', '''sourceRef="transfer" targetRef="backupTransfer"/>
          <sequenceFlow id="finish" sourceRef="backupTransfer" targetRef="done"/>'''))
    receiver = (sources[receiver_file].replace("targetNamespace=", f'xmlns:g="{GALARIS}" targetNamespace=', 1)
        .replace('<startEvent id="begin"/>', '''
          <property id="orderData" name="order" itemSubjectRef="data:OrderText"/>
          <startEvent id="begin"><extensionElements><g:variables>{"inputs":["order"]}</g:variables>
          </extensionElements></startEvent>''')
        .replace('<receiveTask id="transfer" messageRef="data:Dispatched"/>', '''
          <receiveTask id="transfer" messageRef="data:Dispatched">
            <ioSpecification><dataOutput id="receiveValue" itemSubjectRef="data:OrderText"/>
              <inputSet/><outputSet><dataOutputRefs>receiveValue</dataOutputRefs></outputSet></ioSpecification>
            <dataOutputAssociation><sourceRef>receiveValue</sourceRef><targetRef>orderData</targetRef></dataOutputAssociation>
          </receiveTask>''')
        .replace('<endEvent id="done"/>', '''<endEvent id="done"><extensionElements>
          <g:variables>{"outputs":["order"]}</g:variables></extensionElements></endEvent>'''))
    for name, namespace, source_node in [
        ("shipping", "urn:synthetic:shipping", "transfer"),
        ("alternate", "urn:synthetic:shipping:alternate", "backupTransfer"),
    ]:
        path = f"exchange/{name}.bpmn"
        sources[path] = (sources[path].replace("targetNamespace=", 'xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace=', 1)
            .replace('sourceRef="ship:transfer"', f'sourceRef="ship:{source_node}"')
            .replace('<collaboration id="Shipping">', '''
              <correlationProperty id="OrderNumber" type="xs:string">
                <correlationPropertyRetrievalExpression messageRef="data:Dispatched">
                  <messagePath>string($payload)</messagePath>
                </correlationPropertyRetrievalExpression>
              </correlationProperty>
              <collaboration id="Shipping">''')
            .replace('</collaboration>', '''
              <correlationKey id="DeliveryKey"><correlationPropertyRef>OrderNumber</correlationPropertyRef></correlationKey>
              </collaboration>'''))
        receiver = receiver.replace("targetNamespace=", f'xmlns:{name}="{namespace}" targetNamespace=', 1)
        receiver = receiver.replace("</process>", f'''
          <correlationSubscription correlationKeyRef="{name}:DeliveryKey">
            <correlationPropertyBinding correlationPropertyRef="{name}:OrderNumber">
              <dataPath>string($order)</dataPath>
            </correlationPropertyBinding>
          </correlationSubscription></process>''')
    sources.update({sender_file: sender, receiver_file: receiver})
    emitter, recipient = [await create(actor_agent_id=owner.id, title=f"Synthetic correlated {path}",
        xml=sources[path], imports={key: xml for key, xml in sources.items() if key != path},
        location=path) for path in (sender_file, receiver_file)]
    recipients = {number: await launch(owner, recipient.code, number, order=number) for number in ("original", "backup")}
    for run in recipients.values():
        await armed(db, run, "transfer")

    values = {"order": {"type": "string", "value": "original"}, "backup": {"type": "string", "value": "backup"}}
    emitted = await process_service.start_process(agent_id=owner.id, workflow_id=emitter.code, input_data=values)
    await process_service.process_start_jobs(engine_code="galaris")
    outcome = await finish_run(db, emitted.run_id)
    assert outcome.status == "success", outcome.error_message
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 2
    assert await deliver_process_messages() == 0
    for number, run in recipients.items():
        received = await finish_run(db, run)
        assert received.status == "success", received.error_message
        assert received.output == {"order": {"type": "string", "value": number}}


@pytest.mark.asyncio
@pytest.mark.parametrize("starts", [False, True])
async def test_a_message_declared_in_an_import_wakes_or_starts_the_other_pool(db, native, starts):
    owner, _ = native
    xml = message_start_exchange() if starts else task_exchange()
    xml = with_event_import(xml).replace('<bpmn:message id="Dispatched" name="Order dispatched"/>', "")
    xml = xml.replace('<bpmn:messageEventDefinition messageRef="tns:Dispatched"/>',
        '<bpmn:eventDefinitionRef>events:notice_event</bpmn:eventDefinitionRef>').replace("tns:Dispatched", "data:Dispatched")
    sender = await create(actor_agent_id=owner.id, title="Synthetic shipping sender", xml=xml, process_ref="Sender",
        imports=SOURCES, location=ROOT_PATH)
    receiver = await create(actor_agent_id=owner.id, title="Synthetic shipping receiver", xml=xml, process_ref="Receiver",
        imports=SOURCES, location=ROOT_PATH)
    wrong_scope = await create(actor_agent_id=owner.id, title="Synthetic separate shipping collaboration",
        xml=xml.replace("urn:synthetic:dispatch", "urn:synthetic:other-collaboration"), process_ref="Receiver",
        imports=SOURCES, location=ROOT_PATH)
    target_run = None
    target_occurrence = None
    unrelated = None
    if not starts:
        target_run = await launch(owner, receiver.code, "receive-imported-message")
        target_occurrence = await armed(db, target_run, "awaitDispatch")
        other = await launch(owner, wrong_scope.code, "unrelated-imported-message")
        unrelated = await armed(db, other, "awaitDispatch")
    emission = await launch(owner, sender.code, "emit-imported-message")
    assert (await finish_run(db, emission)).status == "success"
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.route["message_ref"] == {"namespace": DATA_NS, "id": "Dispatched"}
    assert dispatch.route["collaboration_namespace"] == "urn:synthetic:dispatch"
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    await db.refresh(dispatch)
    if starts:
        target_run = dispatch.target_run_id
    else:
        assert dispatch.target_occurrence_id == target_occurrence.id
        await db.refresh(unrelated)
        assert unrelated.status == "waiting" and "wake_receipt" not in unrelated.context
    assert dispatch.delivered_at is not None and target_run is not None
    selected = await db.get(ProcessRun, target_run)
    assert selected.process_id == receiver.id
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, selected.id)).status == "success"


def imported_signal_xml(xml: str) -> str:
    return (with_event_import(xml)
        .replace('<itemDefinition id="ReleaseData" structureRef="xsd:integer"/>', "")
        .replace('<signal id="Released" name="Release recorded" structureRef="local:ReleaseData"/>', '<signal id="Released"/>')
        .replace('<signalEventDefinition id="release_event" signalRef="local:Released"/>', "")
        .replace("local:release_event", "events:release_event")
        .replace("local:ReleaseData", "data:ReleaseData"))


@pytest.mark.asyncio
async def test_a_transitively_imported_signal_starts_with_typed_data(db, native):
    owner, _ = native
    receiver_xml, key, _ = recipient_xml("integer", "start")
    receiver_xml = imported_signal_xml(receiver_xml)
    sender = await create(actor_agent_id=owner.id, title="Synthetic imported Signal emitter",
        xml=imported_signal_xml(sender_xml("integer", end=True)), imports=SOURCES, location=ROOT_PATH)
    receiver = await create(actor_agent_id=owner.id, title="Synthetic imported Signal start", xml=receiver_xml,
        imports=SOURCES, location=ROOT_PATH)
    graph = (await read(receiver.code, owner.id))["graph"]
    trigger = next(node for node in graph["nodes"] if node["id"] == key)
    assert trigger["signal"]["reference"] == {"namespace": DATA_NS, "id": "Released"}
    assert trigger["signal_data"]["structure"] == "integer"
    value = {"type": "int", "value": 0}
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, launched.run_id)).status == "success"
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_signal_starts() == 1
    assert await deliver_process_signal_starts() == 0
    delivery = (await db.scalars(select(ProcessSignalStartDelivery))).one()
    assert delivery.target_process_id == receiver.id and delivery.payload == value
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, delivery.target_run_id)).output == {"incoming": value}

    incorrect = receiver_xml.replace('itemSubjectRef="data:ReleaseData"',
        'itemSubjectRef="local:ReleaseData"', 1).replace('<signal id="Released"/>',
        '<itemDefinition id="ReleaseData" structureRef="xsd:integer"/><signal id="Released"/>')
    with pytest.raises(ValueError, match="same ItemDefinition"):
        compile_bpmn(incorrect, sources={"imports": SOURCES, "location": ROOT_PATH})


@pytest.mark.asyncio
async def test_an_imported_error_matches_its_boundary_handler(db, native):
    owner, _ = native
    xml = with_event_import(f"""<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:imported-error">
      <process id="order" isExecutable="true">
        <startEvent id="opened"/>
        <subProcess id="check">
          <startEvent id="checking"/>
          <endEvent id="rejected"><eventDefinitionRef>events:rejected_event</eventDefinitionRef></endEvent>
          <sequenceFlow id="reject" sourceRef="checking" targetRef="rejected"/>
        </subProcess>
        <boundaryEvent id="handle" attachedToRef="check">
          <eventDefinitionRef>events:rejected_event</eventDefinitionRef>
        </boundaryEvent>
        <endEvent id="recorded"/><endEvent id="accepted"/>
        <sequenceFlow id="begin" sourceRef="opened" targetRef="check"/>
        <sequenceFlow id="success" sourceRef="check" targetRef="accepted"/>
        <sequenceFlow id="failure" sourceRef="handle" targetRef="recorded"/>
      </process>
    </definitions>""")
    record = await create(actor_agent_id=owner.id, title="Synthetic imported error handler", xml=xml,
        imports=SOURCES, location=ROOT_PATH)
    run_id = await launch(owner, record.code, "catch-imported-error")
    result = await finish_run(db, run_id)
    assert result.status == "success", result.error_message
    steps = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)))
    assert {"rejected", "handle", "recorded"} <= steps
    assert "accepted" not in steps
