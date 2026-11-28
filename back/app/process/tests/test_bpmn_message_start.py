"""A delivered BPMN Message starts exactly one receiving process instance."""

import asyncio
from datetime import datetime, timedelta, timezone
from uuid import UUID

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, compile_bpmn, to_bpmn
from app.process.bpmn_collaboration import MessageRoute, ParticipantReference, message_routes
from app.process.bpmn_document import edit_document_graph, select_document_process
from app.process.message_dispatch import deliver_process_messages, matches_message_route
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessRun, ProcessRunEvent
from app.process.native_definitions import archive, create, update
from core.database import get_db_session

from .test_bpmn_message_dispatch import launch, task_exchange
from .test_native_bpmn import committed_native as committed_native, finish_run, native as native
from .test_wait_events import armed


def message_start_exchange(*, manual=False):
    xml = (task_exchange()
        .replace('<bpmn:startEvent id="startReceive"/>', '')
        .replace('<bpmn:sequenceFlow id="toWait" sourceRef="startReceive" targetRef="awaitDispatch"/>', '')
        .replace('<bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched"/>', '''
          <bpmn:startEvent id="awaitDispatch" name="Order dispatched">
            <bpmn:messageEventDefinition messageRef="tns:Dispatched"/>
          </bpmn:startEvent>'''))
    if manual:
        xml = xml.replace('<bpmn:endEvent id="endReceive"/>', '''
          <bpmn:startEvent id="manual"/>
          <bpmn:endEvent id="endReceive"/>
          <bpmn:sequenceFlow id="manualPath" sourceRef="manual" targetRef="endReceive"/>''')
    return xml


def shared_receiving_process(*, starts: bool) -> str:
    xml = message_start_exchange() if starts else task_exchange()
    return (xml.replace('<bpmn:participant id="DeliveryTeam" processRef="tns:Receiver"/>', '''
      <bpmn:participant id="DeliveryEast" processRef="tns:Receiver"/>
      <bpmn:participant id="DeliveryWest" processRef="tns:Receiver"/>''')
        .replace('targetRef="tns:awaitDispatch" messageRef=', 'targetRef="tns:DeliveryWest" messageRef='))


OPERATION_EXCHANGE = f'''<definitions xmlns="{BPMN}" xmlns:m="urn:synthetic:operation-routing"
    targetNamespace="urn:synthetic:operation-routing">
  <message id="Order"/>
  <interface id="Orders" name="Orders">
    <operation id="Place" name="Place order"><inMessageRef>m:Order</inMessageRef></operation>
    <operation id="Replace" name="Replace order"><inMessageRef>m:Order</inMessageRef></operation>
  </interface>
  <process id="Sender" isExecutable="true">
    <startEvent id="openPlace"/>
    <sendTask id="place" messageRef="m:Order" operationRef="m:Place"/>
    <endEvent id="placed"/>
    <startEvent id="openReplace"/>
    <endEvent id="replace"><messageEventDefinition messageRef="m:Order"><operationRef>m:Replace</operationRef></messageEventDefinition></endEvent>
    <sequenceFlow id="preparePlace" sourceRef="openPlace" targetRef="place"/>
    <sequenceFlow id="sentPlace" sourceRef="place" targetRef="placed"/>
    <sequenceFlow id="sendReplace" sourceRef="openReplace" targetRef="replace"/>
  </process>
  <process id="Receiver" isExecutable="true">
    <startEvent id="receivePlace"><messageEventDefinition messageRef="m:Order"><operationRef>m:Place</operationRef></messageEventDefinition></startEvent>
    <receiveTask id="receiveReplace" messageRef="m:Order" operationRef="m:Replace" instantiate="true"/>
    <endEvent id="accept"/>
    <sequenceFlow id="acceptPlace" sourceRef="receivePlace" targetRef="accept"/>
    <sequenceFlow id="acceptReplace" sourceRef="receiveReplace" targetRef="accept"/>
  </process>
  <collaboration id="Exchange">
    <participant id="Customer" processRef="m:Sender"/>
    <participant id="Supplier" processRef="m:Receiver"/>
    <messageFlow id="SubmitOrder" sourceRef="m:Customer" targetRef="m:Supplier" messageRef="m:Order"/>
  </collaboration>
</definitions>'''


def test_message_operation_survives_a_graph_edit_and_fences_a_changed_receiver():
    sender, graph = select_document_process(OPERATION_EXCHANGE, "Sender")
    graph.nodes.append(Node(id="prepared", kind="event_none"))
    graph.outgoing("openPlace")[0].target = "prepared"
    graph.flows.append(Flow(id="placePrepared", source="prepared", target="place"))
    edited = edit_document_graph(sender, graph, "synthetic-operation-routing")
    reference = graph.node("place").message.reference
    route, = message_routes(edited, "place", reference)
    assert route.target_node == "receivePlace"
    receiver, _ = select_document_process(edited, "Receiver")
    assert matches_message_route(receiver, route, starting=True)
    changed, _ = select_document_process(OPERATION_EXCHANGE.replace('id="Place"', 'id="Create"').replace('m:Place', 'm:Create'), "Receiver")
    assert not matches_message_route(changed, route, starting=True)


def test_pool_start_resolves_operations_from_a_bpmn_import():
    namespace = "urn:synthetic:order-contract"
    head, declarations_and_body = OPERATION_EXCHANGE.split('<message id="Order"/>', 1)
    declarations, processes = declarations_and_body.split('  <process', 1)
    imported = (f'<definitions xmlns="{BPMN}" xmlns:m="{namespace}" targetNamespace="{namespace}">'
        f'<message id="Order"/>{declarations}</definitions>')
    xml = (head.replace('targetNamespace=', f'xmlns:contract="{namespace}" targetNamespace=')
        + f'<import namespace="{namespace}" importType="{BPMN}" location="contract.bpmn"/>\n  <process' + processes)
    for reference in ("Order", "Place", "Replace"):
        xml = xml.replace(f"m:{reference}", f"contract:{reference}")
    sources = {"location": "process.bpmn", "imports": {"contract.bpmn": imported}}
    sender, graph = select_document_process(xml, "Sender", sources=sources)
    receiver, _ = select_document_process(xml, "Receiver", sources=sources)
    route, = message_routes(sender, "replace", graph.node("replace").message.reference, sources=sources)
    assert route.operation_ref.model_dump() == {"namespace": namespace, "id": "Replace"}
    assert route.target_node == "receiveReplace"
    assert matches_message_route(receiver, route, starting=True, sources=sources)


def test_pool_operation_routing_respects_an_explicit_sender_for_the_same_entry():
    xml = OPERATION_EXCHANGE.replace('<messageFlow id="SubmitOrder"', '<participant id="ReserveCustomer"/>\n'
        '    <messageFlow id="ReserveOrder" sourceRef="m:ReserveCustomer" targetRef="m:receivePlace" messageRef="m:Order"/>\n'
        '    <messageFlow id="SubmitOrder"')
    sender, graph = select_document_process(xml, "Sender")
    with pytest.raises(ValueError, match="no matching BPMN Message endpoint"):
        message_routes(sender, "place", graph.node("place").message.reference)
    route, = message_routes(sender, "replace", graph.node("replace").message.reference)
    assert route.target_node == "receiveReplace"


@pytest.mark.asyncio
async def test_pool_start_distinguishes_two_operations_with_the_same_sender_and_message(db, native):
    owner, _ = native
    sender = await create(actor_agent_id=owner.id, title="Synthetic order sender", xml=OPERATION_EXCHANGE, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic order recipient", xml=OPERATION_EXCHANGE, process_ref="Receiver")
    expected = {"openPlace": "receivePlace", "openReplace": "receiveReplace"}
    for start in expected:
        run = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={}, start_event_id=start)
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, run.run_id)).status == "success"
    assert await deliver_process_messages() == 2
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    runs = await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id))
    starts = []
    for run_id in runs:
        assert (await finish_run(db, run_id)).status == "success"
        visited = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)))
        assert "accept" in visited
        start, = visited - {"accept"}
        starts.append(start)
    assert sorted(starts) == sorted(expected.values())


def pool_start_by_sender(*, external: bool) -> str:
    reserve_process = '' if external else '''
      <bpmn:process id="ReserveSender" isExecutable="true">
        <bpmn:startEvent id="openReserve"/>
        <bpmn:sendTask id="dispatchReserve" messageRef="tns:Dispatched"/>
        <bpmn:endEvent id="sentReserve"/>
        <bpmn:sequenceFlow id="sendReserve" sourceRef="openReserve" targetRef="dispatchReserve"/>
        <bpmn:sequenceFlow id="finishReserve" sourceRef="dispatchReserve" targetRef="sentReserve"/>
      </bpmn:process>'''
    reserve_entry = ('<bpmn:receiveTask id="awaitReserve" messageRef="tns:Dispatched" instantiate="true"/>' if external else '''
      <bpmn:startEvent id="awaitReserve"><bpmn:messageEventDefinition messageRef="tns:Dispatched"/></bpmn:startEvent>''')
    reserve_ref = '' if external else ' processRef="tns:ReserveSender"'
    return (message_start_exchange()
        .replace('<bpmn:endEvent id="endReceive"/>', f'{reserve_entry}<bpmn:endEvent id="endReceive"/>'
            '<bpmn:sequenceFlow id="receivedReserve" sourceRef="awaitReserve" targetRef="endReceive"/>')
        .replace('<bpmn:collaboration', f'{reserve_process}<bpmn:collaboration')
        .replace('targetRef="tns:awaitDispatch" messageRef=', 'targetRef="tns:DeliveryTeam" messageRef=')
        .replace('<bpmn:messageFlow id="ShippingNotice"', f'<bpmn:participant id="ReserveTeam"{reserve_ref}/>\n'
            '    <bpmn:messageFlow id="ShippingNotice"')
        .replace('</bpmn:collaboration>', f'''
          <bpmn:messageFlow id="ReserveNotice" sourceRef="tns:{'ReserveTeam' if external else 'dispatchReserve'}"
            targetRef="tns:awaitReserve" messageRef="tns:Dispatched"/>
        </bpmn:collaboration>'''))


@pytest.mark.asyncio
@pytest.mark.parametrize("external", [False, True], ids=["modeled-sender", "black-box-sender"])
async def test_pool_start_distinguishes_senders_of_the_same_message(db, native, external):
    owner, _ = native
    xml = pool_start_by_sender(external=external)
    receiver = await create(actor_agent_id=owner.id, title="Synthetic dispatch recipient", xml=xml, process_ref="Receiver")
    sources = [("Sender", "ShippingNotice", "awaitDispatch")]
    if not external:
        sources.append(("ReserveSender", "ReserveNotice", "awaitReserve"))
    for process, _, _ in sources:
        sender = await create(actor_agent_id=owner.id, title=process, xml=xml, process_ref=process)
        sent = await finish_run(db, await launch(owner, sender.code, "send-dispatch"))
        assert sent.status == "success", sent.error_message
    assert await deliver_process_messages() == len(sources)
    assert await deliver_process_messages() == 0
    await process_service.process_start_jobs(engine_code="galaris")
    dispatches = {item.flow_key: item for item in await db.scalars(select(ProcessMessageDispatch))}
    assert dispatches.keys() == {flow for _, flow, _ in sources}
    for _, flow, entry in sources:
        run = await finish_run(db, dispatches[flow].target_run_id)
        assert run.process_id == receiver.id and run.status == "success"
        visited = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run.id)))
        assert visited == {entry, "endReceive"}


@pytest.mark.asyncio
async def test_message_addressed_to_a_pool_starts_the_shared_process_for_that_participant(db, native):
    owner, _ = native
    xml = shared_receiving_process(starts=True)
    sender = await create(actor_agent_id=owner.id, title="Synthetic dispatch sender", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic shared receiver", xml=xml, process_ref="Receiver")
    sent = await finish_run(db, await launch(owner, sender.code, "start-recipient-pool"))
    assert sent.status == "success", sent.error_message
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    run, = (await db.scalars(select(ProcessRun).where(ProcessRun.process_id == receiver.id))).all()
    assert run.launch_snapshot["bpmn_participant"] == {
        "namespace": "urn:synthetic:dispatch", "collaboration": "Exchange", "id": "DeliveryWest"}
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, run.id)).status == "success"


@pytest.mark.asyncio
async def test_delivery_and_retry_keep_the_selected_pool_when_waits_share_a_process(db, native):
    owner, _ = native
    xml = shared_receiving_process(starts=False)
    sender = await create(actor_agent_id=owner.id, title="Synthetic dispatch sender", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic shared receiver", xml=xml, process_ref="Receiver")
    east, west, invalid = (ParticipantReference(namespace="urn:synthetic:dispatch", collaboration="Exchange", id=identity)
        for identity in ("DeliveryEast", "DeliveryWest", "DispatchTeam"))
    for role in (east, west):
        await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={},
            idempotency_key=role.id, bpmn_participant=role)
    with pytest.raises(ValueError, match="different BPMN participant"):
        await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={},
            idempotency_key=west.id, bpmn_participant=east)
    with pytest.raises(ValueError, match="does not represent this process"):
        await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={}, bpmn_participant=invalid)
    unassigned = await launch(owner, receiver.code, "shared-receiver-without-selected-pool")
    waits = {}
    for role in (east, west):
        run_id = await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == receiver.id,
            ProcessRun.idempotency_key == role.id))
        waits[role.id] = await armed(db, run_id, "awaitDispatch")
    unassigned_wait = await armed(db, unassigned, "awaitDispatch")
    sent = await finish_run(db, await launch(owner, sender.code, "wake-recipient-pool"))
    assert sent.status == "success", sent.error_message
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    dispatched, = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert dispatched.target_occurrence_id == waits[west.id].id
    for waiting in (waits[east.id], unassigned_wait):
        await db.refresh(waiting)
        assert waiting.status == "waiting"
    finished = await finish_run(db, waits[west.id].run_id)
    assert finished.status == "success"
    retried = await process_service.launch_retry(finished, agent_id=owner.id, workflow_id=receiver.code,
        idempotency_key="retry-west-pool")
    retry = await db.get(ProcessRun, retried.run_id)
    assert retry.launch_snapshot["bpmn_participant"] == west.model_dump(mode="json")


@pytest.mark.asyncio
async def test_message_can_start_another_participant_of_the_sending_process(db, native):
    owner, _ = native
    xml = f'''<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:handoff">
      <message id="Order"/>
      <process id="HandleOrder" isExecutable="true">
        <startEvent id="manual"/><sendTask id="handoff" messageRef="Order"/><endEvent id="sent"/>
        <startEvent id="receipt"><messageEventDefinition messageRef="Order"/></startEvent><endEvent id="accepted"/>
        <sequenceFlow id="prepare" sourceRef="manual" targetRef="handoff"/>
        <sequenceFlow id="send" sourceRef="handoff" targetRef="sent"/>
        <sequenceFlow id="accept" sourceRef="receipt" targetRef="accepted"/>
      </process>
      <collaboration id="Orders">
        <participant id="East" processRef="HandleOrder"/><participant id="West" processRef="HandleOrder"/>
        <messageFlow id="Westbound" sourceRef="East" targetRef="West" messageRef="Order"/>
      </collaboration>
    </definitions>'''
    definition = await create(actor_agent_id=owner.id, title="Synthetic internal handoff", xml=xml)
    east = ParticipantReference(namespace="urn:synthetic:handoff", collaboration="Orders", id="East")
    emission = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code,
        input_data={}, start_event_id="manual", bpmn_participant=east)
    await process_service.process_start_jobs(engine_code="galaris")
    sent = await finish_run(db, emission.run_id)
    assert sent.status == "success", sent.error_message
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    run, = (await db.scalars(select(ProcessRun).where(ProcessRun.process_id == definition.id,
        ProcessRun.id != emission.run_id))).all()
    assert run.launch_snapshot["bpmn_participant"]["id"] == "West"
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, run.id)).status == "success"


def test_message_start_round_trips_and_keeps_manual_start_separate():
    graph = compile_bpmn(message_start_exchange(manual=True), process_ref="Receiver")
    node = graph.node("awaitDispatch")
    assert node.start_event == "message" and node.message.reference.id == "Dispatched"
    assert graph.select_start_event().id == "manual"
    with pytest.raises(ValueError, match="Unknown manual Start Event"):
        graph.select_start_event(node.id)
    assert graph.message_start(node.id, node.message.reference).id == node.id
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


async def make_due(db, dispatch):
    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()


@pytest.mark.asyncio
async def test_message_start_waits_for_a_unique_active_definition_and_creates_one_run(db, native):
    owner, outsider = native
    document = message_start_exchange()
    emitter = await create(actor_agent_id=owner.id, title="Message producer", xml=document, process_ref="Sender")
    await create(actor_agent_id=outsider.id, title="Another owner's receiver", xml=document, process_ref="Receiver")
    await create(actor_agent_id=owner.id, title="Unrelated collaboration",
        xml=document.replace('id="Exchange"', 'id="OtherExchange"'), process_ref="Receiver")
    documentation = await create(actor_agent_id=owner.id, title="Synthetic receiver documentation",
        xml=document, process_ref="Receiver")
    assert documentation.bpmn_xml is not None
    documentation.bpmn_xml = documentation.bpmn_xml.replace('id="Receiver" isExecutable="true"', 'id="Receiver" isExecutable="false"')
    await db.commit()
    emitted = await launch(owner, emitter.code, "emit-before-receiver")
    outcome = await finish_run(db, emitted)
    assert outcome.status == "success", outcome.error_message
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.route["instantiates"] and dispatch.target_run_id is None
    assert await deliver_process_messages() == 0

    destination = await create(actor_agent_id=owner.id, title="Message receiver", xml=document, process_ref="Receiver")
    duplicate = await create(actor_agent_id=owner.id, title="Copy of receiver", xml=document, process_ref="Receiver")
    with pytest.raises(ValueError, match="requires a BPMN Message"):
        await process_service.start_process(agent_id=owner.id, workflow_id=destination.code, input_data={})
    with pytest.raises(ValueError, match="Unknown manual Start Event"):
        await process_service.start_process(agent_id=owner.id, workflow_id=destination.code, input_data={}, start_event_id="awaitDispatch")
    with pytest.raises(ValueError, match="reserved"):
        await process_service.start_process(agent_id=owner.id, workflow_id=destination.code, input_data={},
            idempotency_key=f"bpmn-message:{dispatch.id}")
    await make_due(db, dispatch)
    assert await deliver_process_messages() == 0
    assert dispatch.target_run_id is None

    await archive(duplicate.code, owner.id, True)
    await make_due(db, dispatch)
    registry.register(native_engine.NativeProcessEngine())
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    receiver_id = dispatch.target_run_id
    assert receiver_id is not None and dispatch.delivered_at is not None
    runs = list(await db.scalars(select(ProcessRun).where(ProcessRun.process_id == destination.id)))
    assert [run.id for run in runs] == [receiver_id]
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.process_id == documentation.id)) is None
    assert runs[0].launch_snapshot["start_message"]["event_id"] == str(dispatch.id)
    assert runs[0].launch_snapshot["start_event_id"] == "awaitDispatch"
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, receiver_id)).status == "success"
    nodes = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == receiver_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert nodes == ["awaitDispatch", "endReceive"]


@pytest.mark.asyncio
async def test_failed_message_admission_rolls_back_run_job_and_delivery(db, native, monkeypatch):
    owner, _ = native
    xml = message_start_exchange()
    emitter = await create(actor_agent_id=owner.id, title="Message producer", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Message receiver", xml=xml, process_ref="Receiver")
    target_definition_id = receiver.id
    emitted = await launch(owner, emitter.code, "emit-for-admission-rollback")
    assert (await finish_run(db, emitted)).status == "success"
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    dispatch_id = dispatch.id
    append_event = process_service._append_event

    async def fail_after_staging_run(run, event_type, **kwargs):
        if event_type == "run.message.started":
            await db.flush()
            raise ValueError("Synthetic admission interruption")
        return await append_event(run, event_type, **kwargs)

    with monkeypatch.context() as interruption:
        interruption.setattr(process_service, "_append_event", fail_after_staging_run)
        assert await deliver_process_messages() == 0
    dispatch = await db.get(ProcessMessageDispatch, dispatch_id)
    assert dispatch.delivered_at is None and dispatch.target_run_id is None
    assert (await db.scalars(select(ProcessRun).where(ProcessRun.process_id == target_definition_id))).all() == []
    await make_due(db, dispatch)
    assert await deliver_process_messages() == 1
    starts = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == dispatch.target_run_id,
        ProcessRunEvent.event_type == "run.message.started"))).all()
    assert len(starts) == 1


ORDER_CONVERSATION = f"""
<bpmn:definitions xmlns:bpmn="{BPMN}" xmlns:tns="urn:synthetic:order" targetNamespace="urn:synthetic:order"
    xmlns:galaris="{GALARIS}" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <bpmn:itemDefinition id="OrderNumberType" structureRef="xsd:string"/>
  <bpmn:message id="Ordered" itemRef="tns:OrderNumberType"/>
  <bpmn:message id="Accepted" itemRef="tns:OrderNumberType"/>
  <bpmn:correlationProperty id="OrderNumber" type="xsd:string">
    <bpmn:correlationPropertyRetrievalExpression messageRef="tns:Ordered">
      <bpmn:messagePath>string(/message)</bpmn:messagePath>
    </bpmn:correlationPropertyRetrievalExpression>
    <bpmn:correlationPropertyRetrievalExpression messageRef="tns:Accepted">
      <bpmn:messagePath>$payload</bpmn:messagePath>
    </bpmn:correlationPropertyRetrievalExpression>
  </bpmn:correlationProperty>
  <bpmn:correlationProperty id="Acknowledgement" type="xsd:string">
    <bpmn:correlationPropertyRetrievalExpression messageRef="tns:Accepted">
      <bpmn:messagePath>concat('ACK-', $payload)</bpmn:messagePath>
    </bpmn:correlationPropertyRetrievalExpression>
  </bpmn:correlationProperty>
  <bpmn:process id="Buyer" isExecutable="true">
    <bpmn:property id="orderInput" name="order" itemSubjectRef="tns:OrderNumberType"/>
    <bpmn:startEvent id="buyerStart"><bpmn:extensionElements>
      <galaris:variables>{{"inputs":["order"]}}</galaris:variables>
    </bpmn:extensionElements></bpmn:startEvent>
    <bpmn:intermediateThrowEvent id="placeOrder">
      <bpmn:dataInput id="sentNumber" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataInputAssociation><bpmn:sourceRef>orderInput</bpmn:sourceRef><bpmn:targetRef>sentNumber</bpmn:targetRef></bpmn:dataInputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Ordered"/>
    </bpmn:intermediateThrowEvent>
    <bpmn:receiveTask id="awaitReply" messageRef="tns:Accepted"/>
    <bpmn:endEvent id="buyerDone"/>
    <bpmn:sequenceFlow id="buy" sourceRef="buyerStart" targetRef="placeOrder"/>
    <bpmn:sequenceFlow id="await" sourceRef="placeOrder" targetRef="awaitReply"/>
    <bpmn:sequenceFlow id="confirmed" sourceRef="awaitReply" targetRef="buyerDone"/>
  </bpmn:process>
  <bpmn:process id="Seller" isExecutable="true">
    <bpmn:property id="orderReceived" name="received" itemSubjectRef="tns:OrderNumberType"/>
    <bpmn:startEvent id="sellerStart">
      <bpmn:dataOutput id="receivedNumber" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataOutputAssociation><bpmn:sourceRef>receivedNumber</bpmn:sourceRef><bpmn:targetRef>orderReceived</bpmn:targetRef></bpmn:dataOutputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Ordered"/>
    </bpmn:startEvent>
    <bpmn:intermediateThrowEvent id="acceptOrder">
      <bpmn:dataInput id="confirmedNumber" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataInputAssociation><bpmn:sourceRef>orderReceived</bpmn:sourceRef><bpmn:targetRef>confirmedNumber</bpmn:targetRef></bpmn:dataInputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Accepted"/>
    </bpmn:intermediateThrowEvent>
    <bpmn:endEvent id="sellerDone"/>
    <bpmn:sequenceFlow id="accept" sourceRef="sellerStart" targetRef="acceptOrder"/>
    <bpmn:sequenceFlow id="replied" sourceRef="acceptOrder" targetRef="sellerDone"/>
  </bpmn:process>
  <bpmn:collaboration id="Orders">
    <bpmn:participant id="Purchaser" processRef="tns:Buyer"/>
    <bpmn:participant id="Dispatcher" processRef="tns:Seller"/>
    <bpmn:messageFlow id="Order" sourceRef="placeOrder" targetRef="sellerStart" messageRef="tns:Ordered"/>
    <bpmn:messageFlow id="Reply" sourceRef="acceptOrder" targetRef="awaitReply" messageRef="tns:Accepted"/>
    <bpmn:correlationKey id="OrderKey"><bpmn:correlationPropertyRef>tns:OrderNumber</bpmn:correlationPropertyRef></bpmn:correlationKey>
    <bpmn:correlationKey id="AcknowledgementKey"><bpmn:correlationPropertyRef>tns:Acknowledgement</bpmn:correlationPropertyRef></bpmn:correlationKey>
  </bpmn:collaboration>
</bpmn:definitions>
"""


def order_conversation(entry):
    if entry == "message":
        return ORDER_CONVERSATION
    start = """<bpmn:startEvent id="sellerStart">
      <bpmn:dataOutput id="receivedNumber" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataOutputAssociation><bpmn:sourceRef>receivedNumber</bpmn:sourceRef><bpmn:targetRef>orderReceived</bpmn:targetRef></bpmn:dataOutputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Ordered"/>
    </bpmn:startEvent>"""
    if entry == "receive":
        return ORDER_CONVERSATION.replace(start, """
    <bpmn:receiveTask id="sellerStart" instantiate="true" messageRef="tns:Ordered">
      <bpmn:ioSpecification>
        <bpmn:dataOutput id="receivedNumber" itemSubjectRef="tns:OrderNumberType"/>
        <bpmn:inputSet/><bpmn:outputSet><bpmn:dataOutputRefs>receivedNumber</bpmn:dataOutputRefs></bpmn:outputSet>
      </bpmn:ioSpecification>
      <bpmn:dataOutputAssociation><bpmn:sourceRef>receivedNumber</bpmn:sourceRef><bpmn:targetRef>orderReceived</bpmn:targetRef></bpmn:dataOutputAssociation>
    </bpmn:receiveTask>""", 1)
    catch = start.replace("startEvent", "intermediateCatchEvent")
    return (ORDER_CONVERSATION.replace(start, '''
      <bpmn:eventBasedGateway id="SellerEntry" instantiate="true" eventGatewayType="Exclusive"/>
      <bpmn:intermediateCatchEvent id="SellerSignal"><bpmn:signalEventDefinition signalRef="tns:SellerCancelled"/></bpmn:intermediateCatchEvent>
      <bpmn:endEvent id="SellerAbandoned"/>''' + catch, 1)
        .replace('<bpmn:message id="Ordered"', '<bpmn:signal id="SellerCancelled"/><bpmn:message id="Ordered"', 1)
        .replace('<bpmn:sequenceFlow id="accept"', '''
          <bpmn:sequenceFlow id="StartOrder" sourceRef="SellerEntry" targetRef="sellerStart"/>
          <bpmn:sequenceFlow id="StartCancel" sourceRef="SellerEntry" targetRef="SellerSignal"/>
          <bpmn:sequenceFlow id="CancelSeller" sourceRef="SellerSignal" targetRef="SellerAbandoned"/>
          <bpmn:sequenceFlow id="accept"''', 1))


@pytest.mark.parametrize("entry", ["message", "receive", "gateway"])
@pytest.mark.asyncio
async def test_first_message_seeds_correlation_at_both_participants_and_routes_out_of_order_replies(db, native, entry):
    owner, _ = native
    xml = order_conversation(entry)
    buyer = await create(actor_agent_id=owner.id, title="Place order", xml=xml, process_ref="Buyer")
    seller = await create(actor_agent_id=owner.id, title="Confirm order", xml=xml, process_ref="Seller")
    buyers = {order: await armed(db, await launch(owner, buyer.code, order, order), "awaitReply")
        for order in ("ORD-17", "ORD-18")}
    assert await deliver_process_messages() == 2
    assert await deliver_process_messages() == 0
    starts = {item.payload["value"]: item.target_run_id for item in (await db.scalars(
        select(ProcessMessageDispatch).where(ProcessMessageDispatch.flow_key == "Order"))).all()}
    assert set(starts) == set(buyers) and len(set(starts.values())) == 2
    for order, identity in starts.items():
        admitted = await db.get(ProcessRun, identity)
        assert admitted.status == "queued"
        graph = compile_bpmn(admitted.launch_snapshot["definition"]["xml"])
        assert graph.node("sellerStart").kind == {"message": "start", "receive": "receive_task", "gateway": "event_wait"}[entry]
        assert admitted.execution_state["bpmn_correlation"] == {"OrderKey": [["string", order]]}
    registry.register(native_engine.NativeProcessEngine())
    await process_service.process_start_jobs(engine_code="galaris")
    for order in ("ORD-18", "ORD-17"):
        matched = buyers[order]
        response = await finish_run(db, starts[order])
        assert response.status == "success", response.error_message
        assert await deliver_process_messages() == 1
        assert await deliver_process_messages() == 0
        delivered = await db.scalar(select(ProcessMessageDispatch).where(ProcessMessageDispatch.target_occurrence_id == matched.id))
        assert delivered.flow_key == "Reply" and delivered.payload["value"] == order
        origin = await finish_run(db, matched.run_id)
        assert origin.status == "success"
        for participant in (origin, response):
            assert participant.execution_state["bpmn_correlation"] == {
                "OrderKey": [["string", order]], "AcknowledgementKey": [["string", f"ACK-{order}"]],
            }
        if order == "ORD-18":
            other = buyers["ORD-17"]
            await db.refresh(other)
            assert other.status == "waiting" and "wake_receipt" not in other.context
    retry = await process_service.launch_retry(response, agent_id=owner.id, workflow_id=seller.code)
    copied = await db.get(ProcessRun, retry.run_id)
    assert copied.execution_state["bpmn_correlation"] == {"OrderKey": [["string", "ORD-17"]]}
    await update(seller.code, owner.id, expected_revision=1, process_ref="Seller",
        xml=xml.replace("string(/message)", "concat('new-', string(/message))", 1))
    with pytest.raises(ValueError, match="current BPMN revision does not contain the previous Message route"):
        await process_service.launch_retry(response, agent_id=owner.id, workflow_id=seller.code)


def shared_start_conversation(*, grouped=True, destination="events"):
    start = ORDER_CONVERSATION.index('    <bpmn:receiveTask id="awaitReply"')
    end = ORDER_CONVERSATION.index('  <bpmn:collaboration id="Orders">', start)
    xml = ORDER_CONVERSATION[:start] + '''
    <bpmn:startEvent id="submitConfirmation"><bpmn:extensionElements>
      <galaris:variables>{"inputs":["order"]}</galaris:variables>
    </bpmn:extensionElements></bpmn:startEvent>
    <bpmn:intermediateThrowEvent id="confirmOrder">
      <bpmn:dataInput id="sentConfirmation" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataInputAssociation><bpmn:sourceRef>orderInput</bpmn:sourceRef><bpmn:targetRef>sentConfirmation</bpmn:targetRef></bpmn:dataInputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Accepted"/>
    </bpmn:intermediateThrowEvent>
    <bpmn:endEvent id="buyerDone"/>
    <bpmn:sequenceFlow id="buy" sourceRef="buyerStart" targetRef="placeOrder"/>
    <bpmn:sequenceFlow id="buyDone" sourceRef="placeOrder" targetRef="buyerDone"/>
    <bpmn:sequenceFlow id="confirm" sourceRef="submitConfirmation" targetRef="confirmOrder"/>
    <bpmn:sequenceFlow id="confirmDone" sourceRef="confirmOrder" targetRef="buyerDone"/>
  </bpmn:process>
  <bpmn:process id="Seller" isExecutable="true">
    <bpmn:property id="orderReceived" name="received" itemSubjectRef="tns:OrderNumberType"/>
    <bpmn:property id="confirmationReceived" name="confirmed" itemSubjectRef="tns:OrderNumberType"/>
    <bpmn:startEvent id="sellerStart">
      <bpmn:dataOutput id="receivedNumber" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataOutputAssociation><bpmn:sourceRef>receivedNumber</bpmn:sourceRef><bpmn:targetRef>orderReceived</bpmn:targetRef></bpmn:dataOutputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Ordered"/>
    </bpmn:startEvent>
    <bpmn:startEvent id="sellerConfirmation">
      <bpmn:dataOutput id="receivedConfirmation" itemSubjectRef="tns:OrderNumberType"/>
      <bpmn:dataOutputAssociation><bpmn:sourceRef>receivedConfirmation</bpmn:sourceRef><bpmn:targetRef>confirmationReceived</bpmn:targetRef></bpmn:dataOutputAssociation>
      <bpmn:messageEventDefinition messageRef="tns:Accepted"/>
    </bpmn:startEvent>
    <bpmn:intermediateCatchEvent id="holdOrder"><bpmn:timerEventDefinition>
      <bpmn:timeDuration>PT1H</bpmn:timeDuration>
    </bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>
    <bpmn:intermediateCatchEvent id="holdConfirmation"><bpmn:timerEventDefinition>
      <bpmn:timeDuration>PT1H</bpmn:timeDuration>
    </bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>
    <bpmn:endEvent id="sellerDone"/>
    <bpmn:sequenceFlow id="accept" sourceRef="sellerStart" targetRef="holdOrder"/>
    <bpmn:sequenceFlow id="acceptConfirmation" sourceRef="sellerConfirmation" targetRef="holdConfirmation"/>
    <bpmn:sequenceFlow id="orderDone" sourceRef="holdOrder" targetRef="sellerDone"/>
    <bpmn:sequenceFlow id="confirmationDone" sourceRef="holdConfirmation" targetRef="sellerDone"/>
  </bpmn:process>
''' + ORDER_CONVERSATION[end:]
    xml = xml.replace('id="Reply" sourceRef="acceptOrder" targetRef="awaitReply"',
        'id="Confirmation" sourceRef="confirmOrder" targetRef="sellerConfirmation"')
    if grouped:
        start = xml.index('    <bpmn:correlationKey id="OrderKey"')
        end = xml.index('    <bpmn:correlationKey id="AcknowledgementKey"', start)
        xml = xml[:start] + '''    <bpmn:conversation id="Purchase">
      <bpmn:participantRef>tns:Purchaser</bpmn:participantRef>
      <bpmn:participantRef>tns:Dispatcher</bpmn:participantRef>
      <bpmn:messageFlowRef>tns:Order</bpmn:messageFlowRef>
      <bpmn:messageFlowRef>tns:Confirmation</bpmn:messageFlowRef>
''' + xml[start:end] + '    </bpmn:conversation>\n' + xml[end:]
    if destination != "events":
        xml = xml.replace('targetRef="sellerStart" messageRef=', 'targetRef="tns:Dispatcher" messageRef=')
    if destination in {"pool", "split-pools"}:
        confirmation_pool = "Dispatcher" if destination == "pool" else "BackupDispatcher"
        xml = (xml.replace('targetRef="sellerConfirmation" messageRef="tns:Accepted"',
            f'targetRef="tns:{confirmation_pool}"')
            .replace('<bpmn:participant id="Dispatcher" processRef="tns:Seller"/>', '''
              <bpmn:participant id="Dispatcher" processRef="tns:Seller"/>
              <bpmn:participant id="BackupDispatcher" processRef="tns:Seller"/>''')
            .replace('<bpmn:participantRef>tns:Dispatcher</bpmn:participantRef>', '''
              <bpmn:participantRef>tns:Dispatcher</bpmn:participantRef>
              <bpmn:participantRef>tns:BackupDispatcher</bpmn:participantRef>'''))
    return xml


def test_start_conversation_route_uses_its_own_complete_keys():
    for grouped in (False, True):
        xml = shared_start_conversation(grouped=grouped)
        document, buyer = select_document_process(xml, "Buyer")
        buyer.node("placeOrder").title = "Place the order"
        exported = edit_document_graph(document, buyer, "synthetic-purchase")
        recipient, _ = select_document_process(exported, "Seller")
        for node_key in ("placeOrder", "confirmOrder"):
            node = buyer.node(node_key)
            route, = message_routes(exported, node_key, node.message.reference)
            assert route.instantiates and route.parallel_gateway is None
            assert route.start_conversation == ("Purchase" if grouped else None)
            assert route.start_conversation_keys == (["OrderKey"] if grouped else [])
            assert {key.id for key in route.correlation_keys} == {"OrderKey", "AcknowledgementKey"}
            legacy_route = MessageRoute.model_validate(route.model_dump(mode="json", exclude={"source_pool", "target_pool"}))
            assert matches_message_route(recipient, legacy_route)


@pytest.mark.asyncio
@pytest.mark.parametrize(("state", "destination"), [
    ("queued", "events"), ("waiting", "events"), ("independent", "events"),
    ("queued", "pool"), ("waiting", "pool"), ("waiting", "mixed"), ("queued", "split-pools"),
])
async def test_message_starts_route_to_an_active_run_only_in_the_same_conversation(inference_db, committed_native,
                                                                                  monkeypatch, state, destination):
    db = inference_db
    owner, _ = committed_native
    grouped = state != "independent"
    combines_starts = grouped and destination != "split-pools"
    xml = shared_start_conversation(grouped=grouped, destination=destination)
    buyer = await create(actor_agent_id=owner.id, title="Supply the order and confirmation", xml=xml, process_ref="Buyer")
    seller = await create(actor_agent_id=owner.id, title="Track the order and confirmation", xml=xml, process_ref="Seller")
    seller_id = seller.id
    agent_id = owner.id
    seller_code = seller.code
    async def emit(entry, number):
        launched = await process_service.start_process(agent_id=agent_id, workflow_id=buyer.code,
            start_event_id=entry, input_data={"order": {"type": "string", "value": number}})
        await process_service.process_start_jobs(engine_code="galaris")
        assert (await finish_run(db, launched.run_id)).status == "success"

    # Enqueue all source messages before any receiver can be scheduled in the queued case.
    await emit("buyerStart", "A-14")
    if state == "waiting":
        assert await deliver_process_messages() == 1
        await process_service.process_start_jobs(engine_code="galaris")
        waiting, = (await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == seller_id))).all()
        await armed(db, waiting, "holdOrder")
    await emit("submitConfirmation", "A-14")
    await emit("submitConfirmation", "B-15")

    async def worker():
        async with get_db_session():
            return await deliver_process_messages(batch_size=1)

    assert sum(await asyncio.wait_for(asyncio.gather(worker(), worker(), worker()), 10)) == (2 if state == "waiting" else 3)
    assert await deliver_process_messages() == 0
    db.expire_all()
    deliveries = list(await db.scalars(select(ProcessMessageDispatch)))
    matched = [dispatch for dispatch in deliveries if dispatch.payload["value"] == "A-14"]
    unrelated, = [dispatch for dispatch in deliveries if dispatch.payload["value"] == "B-15"]
    targets = {dispatch.target_run_id for dispatch in matched}
    assert len(targets) == (1 if combines_starts else 2)
    assert unrelated.target_run_id not in targets
    assert len(list(await db.scalars(select(ProcessRun.id).where(ProcessRun.process_id == seller_id)))) == (2 if combines_starts else 3)
    if destination in {"pool", "split-pools"}:
        for dispatch in deliveries:
            run = await db.get(ProcessRun, dispatch.target_run_id)
            expected = "BackupDispatcher" if destination == "split-pools" and dispatch.flow_key == "Confirmation" else "Dispatcher"
            assert run.launch_snapshot["bpmn_participant"]["id"] == expected
    if combines_starts:
        identity, = targets
        assert identity is not None
        if state == "queued":
            assert all(dispatch.target_occurrence_id is None for dispatch in matched)
        await process_service.process_start_jobs(engine_code="galaris")
        await armed(db, identity, "holdOrder")
        await armed(db, identity, "holdConfirmation")
        receipts = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == identity,
            ProcessRunEvent.event_type == "run.signal.received")))
        received, = receipts
        linked = await db.get(ProcessMessageDispatch, UUID(received.payload["event"]["event_id"]), populate_existing=True)
        assert str(linked.target_occurrence_id) == received.payload["receipt"]["occurrence_id"]
        target = await db.get(ProcessRun, identity, populate_existing=True)
        assert target.data["received"]["value"] == target.data["confirmed"]["value"] == "A-14"
        assert target.execution_state["bpmn_correlation"]["OrderKey"] == [["string", "A-14"]]
        await armed(db, unrelated.target_run_id, "holdConfirmation")
        registry.register(native_engine.NativeProcessEngine())
        deadline = datetime.now(timezone.utc) + timedelta(hours=2)
        monkeypatch.setattr(native_engine, "now", lambda: deadline)
        completed = await finish_run(db, identity)
        assert completed.status == "success", completed.error_message
        retry = await process_service.launch_retry(completed, agent_id=agent_id, workflow_id=seller_code)
        await process_service.process_start_jobs(engine_code="galaris")
        await armed(db, retry.run_id, "holdOrder")
        replayed = await armed(db, retry.run_id, "holdConfirmation")
        replay = await db.get(ProcessRun, replayed.run_id, populate_existing=True)
        assert replay.data["received"]["value"] == replay.data["confirmed"]["value"] == "A-14"
        if destination == "pool":
            assert replay.launch_snapshot["bpmn_participant"] == target.launch_snapshot["bpmn_participant"]
        audit, = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.run_id == retry.run_id,
            ProcessRunEvent.event_type == "run.signal.received"))).all()
        assert audit.payload["replayed_from"] == str(identity)
