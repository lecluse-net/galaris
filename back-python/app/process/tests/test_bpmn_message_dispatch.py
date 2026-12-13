"""Collaborations deliver messages to the matching running participant."""

from datetime import datetime, timedelta, timezone

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessNodeRun, ProcessRunEvent
from app.process.native_definitions import create, update
from app.process.native_sharing import grant_agent

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


EXCHANGE = f"""
<bpmn:definitions xmlns:bpmn="{BPMN}" xmlns:tns="urn:synthetic:dispatch" targetNamespace="urn:synthetic:dispatch">
  <bpmn:message id="Dispatched" name="Order dispatched"/>
  <bpmn:process id="Sender" isExecutable="true">
    <bpmn:startEvent id="startSend"/>
    <bpmn:intermediateThrowEvent id="dispatch"><bpmn:messageEventDefinition messageRef="tns:Dispatched"/></bpmn:intermediateThrowEvent>
    <bpmn:endEvent id="endSend"/>
    <bpmn:sequenceFlow id="toSend" sourceRef="startSend" targetRef="dispatch"/>
    <bpmn:sequenceFlow id="sent" sourceRef="dispatch" targetRef="endSend"/>
  </bpmn:process>
  <bpmn:process id="Receiver" isExecutable="true">
    <bpmn:startEvent id="startReceive"/>
    <bpmn:intermediateCatchEvent id="awaitDispatch"><bpmn:messageEventDefinition messageRef="tns:Dispatched"/></bpmn:intermediateCatchEvent>
    <bpmn:endEvent id="endReceive"/>
    <bpmn:sequenceFlow id="toWait" sourceRef="startReceive" targetRef="awaitDispatch"/>
    <bpmn:sequenceFlow id="received" sourceRef="awaitDispatch" targetRef="endReceive"/>
  </bpmn:process>
  <bpmn:collaboration id="Exchange">
    <bpmn:participant id="DispatchTeam" processRef="tns:Sender"/>
    <bpmn:participant id="DeliveryTeam" processRef="tns:Receiver"/>
    <bpmn:messageFlow id="ShippingNotice" sourceRef="tns:dispatch" targetRef="tns:awaitDispatch" messageRef="tns:Dispatched"/>
  </bpmn:collaboration>
</bpmn:definitions>
"""


def work_exchange(*, send=True, receive=True):
    xml = EXCHANGE
    if send:
        xml = xml.replace('<bpmn:intermediateThrowEvent id="dispatch"><bpmn:messageEventDefinition messageRef="tns:Dispatched"/>'
            '</bpmn:intermediateThrowEvent>', '<bpmn:sendTask id="dispatch"/>')
    if receive:
        xml = xml.replace('<bpmn:intermediateCatchEvent id="awaitDispatch"><bpmn:messageEventDefinition messageRef="tns:Dispatched"/>'
            '</bpmn:intermediateCatchEvent>', '<bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched"/>')
    return xml


def gateway_exchange():
    return work_exchange().replace('<bpmn:receiveTask id="awaitDispatch"', '''
    <bpmn:eventBasedGateway id="chooseDelivery"/>
    <bpmn:intermediateCatchEvent id="timeout"><bpmn:timerEventDefinition>
      <bpmn:timeDuration>PT1H</bpmn:timeDuration>
    </bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>
    <bpmn:receiveTask id="awaitDispatch"''').replace('sourceRef="startReceive" targetRef="awaitDispatch"/>', '''
      sourceRef="startReceive" targetRef="chooseDelivery"/>
    <bpmn:sequenceFlow id="receiveBranch" sourceRef="chooseDelivery" targetRef="awaitDispatch"/>
    <bpmn:sequenceFlow id="timeoutBranch" sourceRef="chooseDelivery" targetRef="timeout"/>
    <bpmn:sequenceFlow id="timedOut" sourceRef="timeout" targetRef="endReceive"/>''')


def pool_exchange(*, parallel=False):
    alternate_start = "" if parallel else '<bpmn:startEvent id="alternateStart"/>'
    alternate_source = "startReceive" if parallel else "alternateStart"
    return (EXCHANGE.replace('</bpmn:process>\n  <bpmn:collaboration', f'''
      {alternate_start}
      <bpmn:subProcess id="work">
        <bpmn:startEvent id="workStart"/>
        <bpmn:intermediateCatchEvent id="workWait"><bpmn:timerEventDefinition>
          <bpmn:timeDuration>PT1H</bpmn:timeDuration>
        </bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>
        <bpmn:endEvent id="workEnd"/>
        <bpmn:sequenceFlow id="beginWork" sourceRef="workStart" targetRef="workWait"/>
        <bpmn:sequenceFlow id="endWork" sourceRef="workWait" targetRef="workEnd"/>
      </bpmn:subProcess>
      <bpmn:boundaryEvent id="alternateBoundary" attachedToRef="work">
        <bpmn:messageEventDefinition messageRef="tns:Dispatched"/>
      </bpmn:boundaryEvent>
      <bpmn:sequenceFlow id="toWork" sourceRef="{alternate_source}" targetRef="work"/>
      <bpmn:sequenceFlow id="normalWork" sourceRef="work" targetRef="endReceive"/>
      <bpmn:sequenceFlow id="interruptedWork" sourceRef="alternateBoundary" targetRef="endReceive"/>
    </bpmn:process>
    <bpmn:collaboration''')
        .replace('targetRef="tns:awaitDispatch" messageRef=', 'targetRef="tns:DeliveryTeam" messageRef='))


@pytest.mark.asyncio
@pytest.mark.parametrize(("start", "armed_node", "destination"), [
    ("startReceive", "awaitDispatch", "awaitDispatch"), ("alternateStart", "workWait", "alternateBoundary"),
])
async def test_pool_message_waits_for_an_active_destination(db, native, start, armed_node, destination):
    owner, _ = native
    xml = pool_exchange()
    sender = await create(actor_agent_id=owner.id, title="Synthetic sender to a pool", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic pool with two possible waits", xml=xml, process_ref="Receiver")
    emission = await finish_run(db, await launch(owner, sender.code, "send-to-unarmed-pool"))
    assert emission.status == "success", emission.error_message
    assert await deliver_process_messages() == 0
    dispatch, = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert dispatch.delivered_at is None

    run = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={}, start_event_id=start)
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, run.run_id, armed_node)
    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    await db.refresh(dispatch)
    receipt, = (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.event_type == "run.signal.received"))).all()
    assert receipt.payload["receipt"]["node_key"] == destination
    assert receipt.payload["receipt"]["occurrence_id"] == str(dispatch.target_occurrence_id)
    assert (await finish_run(db, run.run_id)).status == "success"


@pytest.mark.asyncio
@pytest.mark.parametrize("parallel", [True, False], ids=["one-run", "two-runs"])
async def test_pool_message_remains_pending_while_multiple_destinations_are_armed(db, native, parallel):
    owner, _ = native
    xml = pool_exchange(parallel=parallel)
    sender = await create(actor_agent_id=owner.id, title="Synthetic sender to a pool", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic pool with two active waits", xml=xml, process_ref="Receiver")
    ordinary = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={},
        start_event_id="startReceive")
    scoped = ordinary if parallel else await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code,
        input_data={}, start_event_id="alternateStart")
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, ordinary.run_id, "awaitDispatch")
    await armed(db, scoped.run_id, "workWait")

    emission = await finish_run(db, await launch(owner, sender.code, "send-to-ambiguous-pool"))
    assert emission.status == "success", emission.error_message
    assert await deliver_process_messages() == 0
    dispatch, = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert dispatch.delivered_at is None and dispatch.target_occurrence_id is None
    assert not (await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.event_type == "run.signal.received"))).all()


async def launch(owner, code, key, order=None):
    values = {"order": {"type": "string", "value": order}} if order is not None else {}
    run = await process_service.start_process(agent_id=owner.id, workflow_id=code, input_data=values, idempotency_key=key)
    await process_service.process_start_jobs(engine_code="galaris")
    return run.run_id


def test_intermediate_throw_event_round_trip():
    graph = compile_bpmn(EXCHANGE, process_ref="Sender")
    assert graph.node("dispatch").kind == "message_throw"
    assert graph.node("dispatch").message.reference.id == "Dispatched"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("process_ref", "task", "kind"), [("Sender", "dispatch", "send_task"),
    ("Receiver", "awaitDispatch", "receive_task")])
def test_message_work_items_round_trip_with_explicit_and_inferred_references(process_ref, work, kind):
    imported = compile_bpmn(work_exchange(), process_ref=process_ref)
    assert imported.node(work).kind == kind
    assert imported.node(work).message.reference.id == "Dispatched"
    assert compile_bpmn(to_bpmn(imported)).model_dump() == imported.model_dump()


@pytest.mark.asyncio
@pytest.mark.parametrize(("send_task", "receive_task"), [(False, False), (True, False), (False, True), (True, True)])
async def test_message_is_persisted_until_matching_receiver_and_delivered_once(db, native, send_task, receive_task):
    owner, outsider = native
    xml = work_exchange(send=send_task, receive=receive_task)
    sent = await create(actor_agent_id=owner.id, title="Synthetic sender", xml=xml, process_ref="Sender")
    received = await create(actor_agent_id=owner.id, title="Synthetic receiver", xml=xml, process_ref="Receiver")
    if receive_task:
        graph = compile_bpmn(received.bpmn_xml)
        graph.nodes.append(Node(id="archive", kind="subprocess", body=Workflow(token_semantics="bpmn", nodes=[], flows=[])))
        graph.outgoing("awaitDispatch")[0].target = "archive"
        graph.flows.append(Flow(id="archived", source="archive", target="endReceive"))
        saved = await update(received.code, owner.id, expected_revision=1, graph=graph)
        assert compile_bpmn(saved["xml"]).node("awaitDispatch").kind == "receive_task"
    unrelated = await create(actor_agent_id=owner.id, title="Other collaboration",
        xml=EXCHANGE.replace('id="Exchange"', 'id="UnrelatedExchange"'), process_ref="Receiver")
    other_owner = await create(actor_agent_id=outsider.id, title="Other owner", xml=EXCHANGE, process_ref="Receiver")
    await grant_agent(other_owner.code, outsider.id, owner.id)

    wrong_route = await launch(owner, unrelated.code, "unrelated-wait")
    wrong_owner = await launch(owner, other_owner.code, "other-owner-wait")
    wrong_route_wait = await armed(db, wrong_route, "awaitDispatch")
    wrong_owner_wait = await armed(db, wrong_owner, "awaitDispatch")
    sender_id = await launch(owner, sent.code, "one-shipment")
    outcome = await finish_run(db, sender_id)
    assert outcome.status == "success", outcome.error_message
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.flow_key == "ShippingNotice"
    assert await deliver_process_messages() == 0
    assert dispatch.delivered_at is None

    receiver_id = await launch(owner, received.code, "receiving-shipment")
    wait = await armed(db, receiver_id, "awaitDispatch")
    registry.register(native_engine.NativeProcessEngine())
    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    assert dispatch.target_occurrence_id == wait.id
    receiver = await finish_run(db, receiver_id)
    assert receiver.status == "success", receiver.error_message
    for ignored in (wrong_route_wait, wrong_owner_wait):
        await db.refresh(ignored)
        assert ignored.status == "waiting" and "wake_receipt" not in ignored.context
    receipts = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.event_type == "run.signal.received")))
    assert [receipt.event_id for receipt in receipts] == [f"signal:{dispatch.id}"]


@pytest.mark.asyncio
@pytest.mark.parametrize("winner", ["awaitDispatch", "timeout"])
async def test_event_based_gateway_waits_for_receive_work_or_timer(db, native, monkeypatch, winner):
    owner, _ = native
    clock = datetime.now(timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: clock)
    xml = gateway_exchange()
    sender = await create(actor_agent_id=owner.id, title="Synthetic sender", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Synthetic race", xml=xml, process_ref="Receiver")
    receiving = await launch(owner, receiver.code, "receive-or-timeout")
    await armed(db, receiving, "chooseDelivery")
    if winner == "timeout":
        clock += timedelta(hours=1, seconds=1)
    else:
        await finish_run(db, await launch(owner, sender.code, "send-before-timeout"))
        assert await deliver_process_messages() == 1
    outcome = await finish_run(db, receiving)
    assert outcome.status == "success", outcome.error_message
    reached = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == receiving)
        .order_by(ProcessNodeRun.admission_order)))
    assert reached == ["startReceive", "chooseDelivery", winner, "endReceive"]


def test_event_based_gateway_rejects_mixed_message_receivers_and_attached_events():
    xml = gateway_exchange()
    mixed = xml.replace('<bpmn:timerEventDefinition>\n      <bpmn:timeDuration>PT1H</bpmn:timeDuration>\n    </bpmn:timerEventDefinition>',
        '<bpmn:messageEventDefinition messageRef="tns:Dispatched"/>')
    with pytest.raises(ValueError, match="choose either Receive WorkItems or Message catch events"):
        compile_bpmn(mixed, process_ref="Receiver")
    attached = xml.replace('<bpmn:endEvent id="endReceive"/>', '''
      <bpmn:boundaryEvent id="attached" attachedToRef="tns:awaitDispatch">
        <bpmn:timerEventDefinition><bpmn:timeDuration>PT1H</bpmn:timeDuration></bpmn:timerEventDefinition>
      </bpmn:boundaryEvent>
      <bpmn:sequenceFlow id="attachedBranch" sourceRef="attached" targetRef="endReceive"/>
      <bpmn:endEvent id="endReceive"/>''')
    with pytest.raises(ValueError, match="Receive Work cannot have attached events"):
        compile_bpmn(attached, process_ref="Receiver")


@pytest.mark.asyncio
async def test_sequential_message_work_items_send_once_and_wait_once_per_instance(db, native):
    owner, _ = native
    instances = ('<bpmn:multiInstanceLoopCharacteristics isSequential="true">'
        '<bpmn:loopCardinality>2</bpmn:loopCardinality></bpmn:multiInstanceLoopCharacteristics>')
    xml = (work_exchange().replace('<bpmn:sendTask id="dispatch"/>', f'<bpmn:sendTask id="dispatch">{instances}</bpmn:sendTask>')
        .replace('<bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched"/>',
            f'<bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched">{instances}</bpmn:receiveTask>'))
    sent = await create(actor_agent_id=owner.id, title="Two send instances", xml=xml, process_ref="Sender")
    received = await create(actor_agent_id=owner.id, title="Two receive instances", xml=xml, process_ref="Receiver")
    sending = await launch(owner, sent.code, "send-twice")
    receiving = await launch(owner, received.code, "receive-twice")
    sender_outcome = await finish_run(db, sending)
    assert sender_outcome.status == "success", sender_outcome.error_message
    dispatches = (await db.scalars(select(ProcessMessageDispatch))).all()
    assert len(dispatches) == 2 and len({dispatch.source_occurrence_id for dispatch in dispatches}) == 2

    for _ in range(2):
        for _ in range(10):
            await process_service.refresh_run(receiving)
            deliveries = await deliver_process_messages(batch_size=1)
            if deliveries:
                break
            for dispatch in dispatches:
                if dispatch.delivered_at is None:
                    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
            await db.commit()
        else:
            pytest.fail("The next receiving instance did not accept its message")
    receiver_outcome = await finish_run(db, receiving)
    assert receiver_outcome.status == "success", receiver_outcome.error_message
    assert len({dispatch.target_occurrence_id for dispatch in dispatches}) == 2
    reached = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == receiving)
        .order_by(ProcessNodeRun.admission_order)))
    assert reached == ["startReceive", "awaitDispatch", "awaitDispatch", "awaitDispatch", "endReceive"]


@pytest.mark.asyncio
async def test_correlated_message_only_resumes_the_matching_order(db, native):
    owner, _ = native
    settings = '''<bpmn:extensionElements><galaris:workflow>{"schema_version":"galaris.bpmn/v2",
      "token_semantics":"bpmn","variables":[{"name":"order","type":"string","nullable":false}]}
      </galaris:workflow></bpmn:extensionElements>'''
    inputs = '<galaris:variables>{"inputs":["order"]}</galaris:variables>'
    correlation = '<galaris:config>{"correlation_variable":"order"}</galaris:config>'
    xml = (EXCHANGE.replace('targetNamespace=', f'xmlns:galaris="{GALARIS}" targetNamespace=', 1)
        .replace('isExecutable="true">', 'isExecutable="true">' + settings)
        .replace('<bpmn:startEvent id="startSend"/>',
            f'<bpmn:startEvent id="startSend"><bpmn:extensionElements>{inputs}</bpmn:extensionElements></bpmn:startEvent>')
        .replace('<bpmn:startEvent id="startReceive"/>',
            f'<bpmn:startEvent id="startReceive"><bpmn:extensionElements>{inputs}</bpmn:extensionElements></bpmn:startEvent>')
        .replace('<bpmn:messageEventDefinition', f'<bpmn:extensionElements>{inputs}{correlation}</bpmn:extensionElements><bpmn:messageEventDefinition'))
    sent = await create(actor_agent_id=owner.id, title="Correlated sender", xml=xml, process_ref="Sender")
    received = await create(actor_agent_id=owner.id, title="Correlated receiver", xml=xml, process_ref="Receiver")
    unrelated = await launch(owner, received.code, "wait-order-123", "123")
    matching = await launch(owner, received.code, "wait-order-456", "456")
    for run_id in (unrelated, matching):
        await armed(db, run_id, "awaitDispatch")
    sender = await launch(owner, sent.code, "send-order-456", "456")
    outcome = await finish_run(db, sender)
    assert outcome.status == "success", outcome.error_message
    assert await deliver_process_messages() == 1
    assert (await finish_run(db, matching)).status == "success"
    assert (await armed(db, unrelated, "awaitDispatch")).context.get("wake_receipt") is None


@pytest.mark.asyncio
async def test_one_unsupported_outgoing_flow_rolls_back_the_emission(db, native):
    owner, _ = native
    xml = (EXCHANGE.replace('<bpmn:messageFlow id="ShippingNotice"', '''
      <bpmn:participant id="ExternalCarrier"/>
      <bpmn:messageFlow id="ShippingNotice"''').replace('</bpmn:collaboration>', '''
      <bpmn:messageFlow id="UnsupportedTarget" sourceRef="tns:dispatch" targetRef="tns:ExternalCarrier"/>
    </bpmn:collaboration>'''))
    sender = await create(actor_agent_id=owner.id, title="Synthetic incompatible delivery", xml=xml, process_ref="Sender")
    run_id = await launch(owner, sender.code, "rollback-message")
    run = await finish_run(db, run_id)
    assert run.status == "error" and "UnsupportedTarget" in run.error_message
    assert (await db.scalars(select(ProcessMessageDispatch))).all() == []
