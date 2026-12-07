"""Send and Receive WorkItems move a scalar through standard BPMN associations."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_schema import validate_bpmn_schema
from app.process.message_dispatch import deliver_process_messages
from app.process.models import ProcessMessageDispatch, ProcessRunEvent
from app.process.native_definitions import create, update
from app.process.run_data import integrate_workflow_values
from app.process.values import TypedValue
from app.process.wait_events import ProcessSignal, signal_run

from .test_bpmn_message_dispatch import work_exchange
from .test_native_bpmn import finish_run, native as native
from .test_wait_events import armed


def message_document():
    return (work_exchange()
        .replace('targetNamespace=', f'xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:galaris="{GALARIS}" targetNamespace=', 1)
        .replace('<bpmn:message id="Dispatched" name="Order dispatched"/>', '''
          <bpmn:itemDefinition id="NoticeText" structureRef="xsd:string"/>
          <bpmn:message id="Dispatched" name="Order dispatched" itemRef="tns:NoticeText"/>''')
        .replace('<bpmn:startEvent id="startSend"/>', '''
          <bpmn:property id="outgoingData" name="outgoing" itemSubjectRef="tns:NoticeText"/>
          <bpmn:startEvent id="startSend"><bpmn:extensionElements>
            <galaris:variables>{"inputs":["outgoing"]}</galaris:variables>
          </bpmn:extensionElements></bpmn:startEvent>''')
        .replace('<bpmn:sendTask id="dispatch"/>', '''
          <bpmn:sendTask id="dispatch">
            <bpmn:ioSpecification>
              <bpmn:dataInput id="sendValue" itemSubjectRef="tns:NoticeText"/>
              <bpmn:inputSet><bpmn:dataInputRefs>sendValue</bpmn:dataInputRefs></bpmn:inputSet>
              <bpmn:outputSet/>
            </bpmn:ioSpecification>
            <bpmn:dataInputAssociation><bpmn:sourceRef>outgoingData</bpmn:sourceRef><bpmn:targetRef>sendValue</bpmn:targetRef></bpmn:dataInputAssociation>
          </bpmn:sendTask>''')
        .replace('<bpmn:startEvent id="startReceive"/>', '''
          <bpmn:property id="receivedData" name="receivedText" itemSubjectRef="tns:NoticeText"/>
          <bpmn:startEvent id="startReceive"/>''')
        .replace('<bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched"/>', '''
          <bpmn:receiveTask id="awaitDispatch" messageRef="tns:Dispatched">
            <bpmn:ioSpecification>
              <bpmn:dataOutput id="receiveValue" itemSubjectRef="tns:NoticeText"/>
              <bpmn:inputSet/>
              <bpmn:outputSet><bpmn:dataOutputRefs>receiveValue</bpmn:dataOutputRefs></bpmn:outputSet>
            </bpmn:ioSpecification>
            <bpmn:dataOutputAssociation><bpmn:sourceRef>receiveValue</bpmn:sourceRef><bpmn:targetRef>receivedData</bpmn:targetRef></bpmn:dataOutputAssociation>
          </bpmn:receiveTask>''')
        .replace('<bpmn:endEvent id="endReceive"/>', '''
          <bpmn:endEvent id="endReceive"><bpmn:extensionElements>
            <galaris:variables>{"outputs":["receivedText"]}</galaris:variables>
          </bpmn:extensionElements></bpmn:endEvent>'''))


def structured_message_document(structure="object", *, collection=False):
    xml = message_document()
    if structure == "object":
        xml = (xml.replace("targetNamespace=", 'xmlns:orders="urn:synthetic:notice-types" targetNamespace=', 1)
            .replace('<bpmn:itemDefinition id="NoticeText"', '''
              <bpmn:import namespace="urn:synthetic:notice-types" location="order-notice.xsd"
                importType="http://www.w3.org/2001/XMLSchema"/>
              <bpmn:itemDefinition id="NoticeText"''', 1)
            .replace('structureRef="xsd:string"', 'structureRef="orders:OrderNotice"'))
    else:
        xml = xml.replace('structureRef="xsd:string"', f'structureRef="xsd:{structure}"')
    if collection:
        for identity in ("NoticeText", "sendValue", "receiveValue"):
            xml = xml.replace(f'id="{identity}"', f'id="{identity}" isCollection="true"', 1)
    return xml


def order_value(region, number):
    return {"type": "object", "value": {
        "region": {"type": "string", "value": region},
        "order": {"type": "object", "value": {"number": {"type": "string", "value": number}}},
        "lines": {"type": "array", "value": [{"type": "int", "value": 0}, {"type": "int", "value": 2}]},
        "priority": {"type": "bool", "value": False},
    }}


@pytest.mark.parametrize(("process", "node", "direction", "variable"), [
    ("Sender", "dispatch", "inputs", "outgoing"), ("Receiver", "awaitDispatch", "outputs", "receivedText"),
], ids=["sender", "receiver"])
def test_bpmn_payload_associations_round_trip(process, node, direction, variable):
    graph = compile_bpmn(message_document(), process_ref=process)
    assert graph.typed and graph.variables[0].name == variable and graph.variables[0].type == "string"
    assert getattr(graph.node(node), direction) == [variable]
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


def test_bpmn_error_and_referenced_schema_round_trip_together():
    graph = compile_bpmn(structured_message_document(), process_ref="Sender")
    end = graph.node("endSend")
    end.end_event = "error"
    end.config["error_code"] = "ORDERS_UNAVAILABLE"
    xml = to_bpmn(graph)
    validate_bpmn_schema(xml, "message and error")
    root = ET.fromstring(xml)
    assert root.find(f"{{{BPMN}}}import").get("location") == "order-notice.xsd"
    assert root.find(f"{{{BPMN}}}error").get("errorCode") == "ORDERS_UNAVAILABLE"
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("xml", "error"), [
    (message_document().replace('itemRef="tns:NoticeText"', '', 1), "same ItemDefinition"),
    (message_document().replace('structureRef="xsd:string"', 'structureRef="xsd:dateTime"'), "structure"),
    (structured_message_document().replace('importType="http://www.w3.org/2001/XMLSchema"', 'importType="urn:other"'), "structure"),
    (structured_message_document(collection=True).replace('id="sendValue" isCollection="true"', 'id="sendValue"'), "agree on isCollection"),
    (message_document().replace('<bpmn:targetRef>sendValue</bpmn:targetRef>',
        '<bpmn:targetRef>sendValue</bpmn:targetRef><bpmn:transformation/>'), "formal XPath transformation"),
], ids=["missing-item", "unsupported-structure", "missing-schema-import", "collection-mismatch", "transformation"])
def test_bpmn_payload_requires_a_supported_direct_type_and_binding(xml, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(xml, process_ref="Sender")


@pytest.mark.asyncio
@pytest.mark.parametrize(("structure", "collection", "value"), [
    ("string", False, {"type": "string", "value": "Synthetic delivery <456>"}),
    ("boolean", False, {"type": "bool", "value": False}),
    ("integer", False, {"type": "int", "value": 0}),
    ("double", False, {"type": "float", "value": 12.5}),
    ("object", False, order_value("EU", "456")),
    ("object", True, {"type": "array", "value": [order_value("EU", "456"), order_value("NA", "123")]}),
    ("integer", True, {"type": "array", "value": [{"type": "int", "value": 0}, {"type": "int", "value": 9}]}),
], ids=["text", "false", "zero", "double", "object", "object-collection", "scalar-collection"])
async def test_bpmn_payload_survives_late_delivery_restart_and_graph_edits(db, native, structure, collection, value):
    owner, _ = native
    document = structured_message_document(structure, collection=collection)
    sender = await create(actor_agent_id=owner.id, title="Dispatch data", xml=document, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Receive data", xml=document, process_ref="Receiver")
    graph = compile_bpmn(receiver.bpmn_xml)
    graph.nodes.append(Node(id="archive", kind="subprocess",
        body=Workflow(schema_version="galaris.bpmn/v2", token_semantics="bpmn", nodes=[], flows=[])))
    graph.outgoing("awaitDispatch")[0].target = "archive"
    graph.flows.append(Flow(id="completeArchive", source="archive", target="endReceive"))
    saved = await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    root = ET.fromstring(saved["xml"])
    assert len(root.findall(f"{{{BPMN}}}itemDefinition")) == 1
    assert len(root.findall(f"{{{BPMN}}}import")) == (1 if structure == "object" else 0)
    assert compile_bpmn(saved["xml"]).model_dump() == graph.model_dump()
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()

    emission = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
    await process_service.process_start_jobs(engine_code="galaris")
    emitter = await finish_run(db, emission.run_id)
    assert emitter.status == "success", emitter.error_message
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.payload == value
    assert await deliver_process_messages() == 0

    reception = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, reception.run_id, "awaitDispatch")
    reference = graph.node("awaitDispatch").message.reference
    incompatible = [None, TypedValue(type="string", value="wrong type") if structure != "string" else TypedValue(type="int", value=42)]
    if collection:
        incompatible.append(TypedValue(type="array", value=[{"type": "bool", "value": True}]))
    for payload in incompatible:
        with pytest.raises(ValueError, match="one active wait"):
            await signal_run(reception.run_id, owner.id, ProcessSignal(event_id=uuid4(), message_ref=reference, payload=payload))
    registry.register(native_engine.NativeProcessEngine())
    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    recipient = await finish_run(db, reception.run_id)
    assert recipient.status == "success", recipient.error_message
    assert recipient.output == {"receivedText": value}
    assert recipient.data == {"receivedText": value}
    receipts = list(await db.scalars(select(ProcessRunEvent).where(ProcessRunEvent.event_type == "run.signal.received")))
    assert len(receipts) == 1 and receipts[0].payload["event"]["payload"] == value


def correlated_message_document(*, structured=False):
    properties = "".join(f"""
      <bpmn:correlationProperty id="{identity}" type="xsd:string">
        <bpmn:correlationPropertyRetrievalExpression messageRef="tns:Dispatched">
          <bpmn:messagePath>{function}({source}, ':')</bpmn:messagePath>
        </bpmn:correlationPropertyRetrievalExpression>
      </bpmn:correlationProperty>
    """ for identity, function, source in [
        ("Region", "substring-before", "string(/message)"), ("Order", "substring-after", "$payload"),
    ])
    document = structured_message_document() if structured else message_document()
    xml = (document.replace('<bpmn:process id="Sender"', properties + '<bpmn:process id="Sender"', 1)
        .replace('<bpmn:startEvent id="startReceive"/>', '''
          <bpmn:startEvent id="startReceive"><bpmn:extensionElements>
            <galaris:variables>{"inputs":["receivedText"]}</galaris:variables>
          </bpmn:extensionElements></bpmn:startEvent>''', 1)
        .replace('targetRef="endReceive"/>', '''targetRef="endReceive"/>
          <bpmn:correlationSubscription correlationKeyRef="tns:DispatchKey">
            <bpmn:correlationPropertyBinding correlationPropertyRef="tns:Order">
              <bpmn:dataPath>substring-after($receivedText, ':')</bpmn:dataPath>
            </bpmn:correlationPropertyBinding>
            <bpmn:correlationPropertyBinding correlationPropertyRef="tns:Region">
              <bpmn:dataPath>substring-before($receivedText, ':')</bpmn:dataPath>
            </bpmn:correlationPropertyBinding>
          </bpmn:correlationSubscription>''', 1)
        .replace('</bpmn:collaboration>', '''
          <bpmn:conversation id="Shipping">
            <bpmn:participantRef>tns:DispatchTeam</bpmn:participantRef>
            <bpmn:participantRef>tns:DeliveryTeam</bpmn:participantRef>
            <bpmn:messageFlowRef>tns:ShippingNotice</bpmn:messageFlowRef>
            <bpmn:correlationKey id="DispatchKey">
              <bpmn:correlationPropertyRef>tns:Region</bpmn:correlationPropertyRef>
              <bpmn:correlationPropertyRef>tns:Order</bpmn:correlationPropertyRef>
            </bpmn:correlationKey>
          </bpmn:conversation>
        </bpmn:collaboration>''', 1))
    if structured:
        xml = (xml.replace("substring-before(string(/message), ':')", 'string(/message/field[@name="region"])')
            .replace("substring-after($payload, ':')", 'string($payload/field[@name="order"]/field[@name="number"])')
            .replace("substring-before($receivedText, ':')", 'string($receivedText/field[@name="region"])')
            .replace("substring-after($receivedText, ':')", 'string($receivedText/field[@name="order"]/field[@name="number"])'))
    return xml


@pytest.mark.asyncio
@pytest.mark.parametrize("structured", [False, True], ids=["scalar", "structured"])
async def test_composite_bpmn_key_matches_current_process_data_and_defers_ambiguous_delivery(db, native, structured):
    owner, _ = native
    xml = correlated_message_document(structured=structured)
    sender = await create(actor_agent_id=owner.id, title="Dispatch notice", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Track order", xml=xml, process_ref="Receiver")
    waiting = []
    def payload(region, number):
        return order_value(region, number) if structured else {"type": "string", "value": f"{region}:{number}"}

    for region, number in (("EU", "123"), ("NA", "456"), ("EU", "456"), ("EU", "456")):
        receipt = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code,
            input_data={"receivedText": payload(region, number)})
        await process_service.process_start_jobs(engine_code="galaris")
        waiting.append(await armed(db, receipt.run_id, "awaitDispatch"))
    value = payload("EU", "456")
    emitted = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": value})
    await process_service.process_start_jobs(engine_code="galaris")
    outcome = await finish_run(db, emitted.run_id)
    assert outcome.status == "success", outcome.error_message
    dispatch = (await db.scalars(select(ProcessMessageDispatch))).one()
    assert dispatch.correlation is None and dispatch.payload == value
    assert await deliver_process_messages() == 0
    assert dispatch.delivered_at is None
    if structured:
        unrelated = await create(actor_agent_id=owner.id, title="Different contract",
            xml=xml.replace("orders:OrderNotice", "orders:OtherNotice"), process_ref="Receiver")
        separate = await process_service.start_process(agent_id=owner.id, workflow_id=unrelated.code,
            input_data={"receivedText": value})
        await process_service.process_start_jobs(engine_code="galaris")
        foreign_wait = await armed(db, separate.run_id, "awaitDispatch")
    await integrate_workflow_values(waiting[2].run_id, command="update-order", files=[],
        baseline={"receivedText": value}, changes={"receivedText": payload("EU", "789")})
    registry.register(native_engine.NativeProcessEngine())
    dispatch.available_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    assert dispatch.target_occurrence_id == waiting[3].id
    recipient = await finish_run(db, waiting[3].run_id)
    assert recipient.status == "success" and recipient.output == {"receivedText": value}
    if structured:
        waiting.append(foreign_wait)
    for other in waiting[:3] + waiting[4:]:
        await db.refresh(other)
        assert other.status == "waiting" and "wake_receipt" not in other.context


@pytest.mark.asyncio
async def test_invalid_bpmn_key_prevents_partial_emission_across_message_flows(db, native):
    owner, _ = native
    xml = (correlated_message_document().replace('<bpmn:conversation id="Shipping">', '''
          <bpmn:messageFlow id="InvalidNotice" sourceRef="tns:dispatch" targetRef="tns:awaitDispatch" messageRef="tns:Dispatched"/>
          <bpmn:conversation id="Shipping">''', 1)
        .replace('<bpmn:messageFlowRef>tns:ShippingNotice', '<bpmn:messageFlowRef>tns:InvalidNotice', 1)
        .replace("substring-after($payload, ':')", "false()", 1))
    sender = await create(actor_agent_id=owner.id, title="Invalid composite key", xml=xml, process_ref="Sender")
    emitted = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code,
        input_data={"outgoing": {"type": "string", "value": "EU:456"}})
    await process_service.process_start_jobs(engine_code="galaris")
    outcome = await finish_run(db, emitted.run_id)
    assert outcome.status == "error"
    assert "InvalidNotice" in outcome.error_message and "scalar of the declared type" in outcome.error_message
    assert (await db.scalars(select(ProcessMessageDispatch))).all() == []


def transformed_message_document(*, structured=False):
    if structured:
        xml = (structured_message_document().replace('<bpmn:message id="Dispatched"', '''
          <bpmn:itemDefinition id="ResultText" structureRef="xsd:string"/>
          <bpmn:message id="Dispatched"''', 1)
            .replace('name="receivedText" itemSubjectRef="tns:NoticeText"', 'name="receivedText" itemSubjectRef="tns:ResultText"', 1))
        expression = """string(access:getDataOutput('notice')/field[@name="order"]/field[@name="number"])"""
    else:
        xml = (message_document().replace('<bpmn:message id="Dispatched"', '''
          <bpmn:itemDefinition id="Quantity" structureRef="xsd:integer"/>
          <bpmn:message id="Dispatched"''', 1)
            .replace('<bpmn:startEvent id="startSend">', '''
              <bpmn:property id="packageCount" name="quantity" itemSubjectRef="tns:Quantity"/>
              <bpmn:startEvent id="startSend">''', 1)
            .replace('<bpmn:targetRef>sendValue</bpmn:targetRef>', '''
              <bpmn:sourceRef>packageCount</bpmn:sourceRef><bpmn:targetRef>sendValue</bpmn:targetRef>
              <bpmn:transformation id="RenderNotice">concat(bpmn:getProcessProperty('outgoing'), '-', bpmn:getProcessProperty('quantity'))</bpmn:transformation>
            ''', 1)
            .replace('name="receivedText" itemSubjectRef="tns:NoticeText"', 'name="receivedText" itemSubjectRef="tns:Quantity"', 1))
        expression = "number(substring-after(access:getDataOutput('notice'), '-'))"
    return (xml.replace('<bpmn:dataOutput id="receiveValue"', '<bpmn:dataOutput id="receiveValue" name="notice"', 1)
        .replace('<bpmn:dataOutputAssociation>', '<bpmn:dataOutputAssociation id="PublishResult">', 1)
        .replace('<bpmn:targetRef>receivedData</bpmn:targetRef>', f'''
          <bpmn:targetRef>receivedData</bpmn:targetRef>
          <bpmn:transformation id="ExtractNumber" xmlns:access="{BPMN}" language="http://www.w3.org/1999/XPath">{expression}</bpmn:transformation>
        ''', 1))


@pytest.mark.parametrize("structured", [False, True], ids=["multi-source", "nested-xml-data"])
@pytest.mark.asyncio
async def test_bpmn_transformations_wait_for_sources_and_write_the_declared_target_type(db, native, structured):
    owner, _ = native
    xml = transformed_message_document(structured=structured)
    sender = await create(actor_agent_id=owner.id, title="Build transformed message", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Read transformed message", xml=xml, process_ref="Receiver")
    for definition in (sender, receiver):
        graph = compile_bpmn(definition.bpmn_xml)
        assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph = compile_bpmn(receiver.bpmn_xml)
    graph.nodes.append(Node(id="archive", kind="event_none"))
    graph.outgoing("awaitDispatch")[0].target = "archive"
    graph.flows.append(Flow(id="archiveComplete", source="archive", target="endReceive"))
    revision = await update(receiver.code, owner.id, expected_revision=1, graph=graph)
    assert compile_bpmn(revision["xml"]).model_dump() == graph.model_dump()
    names = {item["id"] for item in (node.attrib for node in ET.fromstring(revision["xml"]).iter()) if "id" in item}
    assert {"PublishResult", "ExtractNumber"} <= names
    inputs = order_value("EU", "456") if structured else {"type": "string", "value": "Batch"}
    output = {"type": "string", "value": "456"} if structured else {"type": "int", "value": 9}
    message = inputs if structured else {"type": "string", "value": "Batch-9"}
    target = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
    source = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": inputs})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, target.run_id, "awaitDispatch")
    if not structured:
        dispatch = await armed(db, source.run_id, "dispatch")
        assert (await db.scalars(select(ProcessMessageDispatch))).all() == []
        await integrate_workflow_values(source.run_id, command="make-quantity-available", files=[],
            baseline={"outgoing": inputs}, changes={"quantity": {"type": "int", "value": 9}})
        registry.register(native_engine.NativeProcessEngine())
    sent = await finish_run(db, source.run_id)
    assert sent.status == "success", sent.error_message
    delivery = (await db.scalars(select(ProcessMessageDispatch))).one()
    if not structured:
        assert delivery.source_occurrence_id == dispatch.id
    assert delivery.payload == message
    assert await deliver_process_messages() == 1
    assert await deliver_process_messages() == 0
    received = await finish_run(db, target.run_id)
    assert received.status == "success", received.error_message
    assert received.output == {"receivedText": output}


def test_a_formal_message_transformation_can_supply_a_constant_without_source_properties():
    xml = (message_document().replace('<bpmn:property id="outgoingData" name="outgoing" itemSubjectRef="tns:NoticeText"/>', '', 1)
        .replace('<galaris:variables>{"inputs":["outgoing"]}</galaris:variables>', '', 1)
        .replace('<bpmn:sourceRef>outgoingData</bpmn:sourceRef>', '', 1)
        .replace('<bpmn:targetRef>sendValue</bpmn:targetRef>', '''
          <bpmn:targetRef>sendValue</bpmn:targetRef><bpmn:transformation>'Synthetic notice'</bpmn:transformation>
        ''', 1))
    from app.process.bpmn_event_data import outgoing_payload

    graph = compile_bpmn(xml, process_ref="Sender")
    work = graph.node("dispatch")
    assert work.inputs == [] and graph.variables == []
    assert outgoing_payload(work.message_data, {}, node=work.id, family="Message") == TypedValue(type="string", value="Synthetic notice")
    assert compile_bpmn(to_bpmn(graph)) == graph


def assigned_message_document():
    return (structured_message_document()
        .replace('<bpmn:dataInput id="sendValue"', '<bpmn:dataInput id="sendValue" name="noticeToSend"', 1)
        .replace('<bpmn:targetRef>sendValue</bpmn:targetRef>', '''
          <bpmn:targetRef>sendValue</bpmn:targetRef>
          <bpmn:assignment id="PopulateNotice">
            <bpmn:from>bpmn:getProcessProperty('outgoing')</bpmn:from>
            <bpmn:to id="NoticeDestination" xmlns:access="http://www.omg.org/spec/BPMN/20100524/MODEL">access:getDataInput('noticeToSend')</bpmn:to>
          </bpmn:assignment>
          <bpmn:assignment>
            <bpmn:from>true()</bpmn:from>
            <bpmn:to>bpmn:getDataInput('noticeToSend')/field[@name="priority"]</bpmn:to>
          </bpmn:assignment>
        ''', 1)
        .replace('<bpmn:sourceRef>receiveValue</bpmn:sourceRef>', '', 1)
        .replace('<bpmn:targetRef>receivedData</bpmn:targetRef>', '''
          <bpmn:targetRef>receivedData</bpmn:targetRef>
          <bpmn:transformation>bpmn:getDataOutput('receiveValue')</bpmn:transformation>
          <bpmn:assignment>
            <bpmn:from>bpmn:getDataOutput('receiveValue')/field[@name="order"]/field[@name="number"]</bpmn:from>
            <bpmn:to>bpmn:getProcessProperty('receivedText')/field[@name="region"]</bpmn:to>
          </bpmn:assignment>
          <bpmn:assignment>
            <bpmn:from>concat('ORDER-', bpmn:getProcessProperty('receivedText')/field[@name="region"])</bpmn:from>
            <bpmn:to>bpmn:getProcessProperty('receivedText')/field[@name="order"]/field[@name="number"]</bpmn:to>
          </bpmn:assignment>
          <bpmn:assignment>
            <bpmn:from>7</bpmn:from>
            <bpmn:to>bpmn:getProcessProperty('receivedText')/field[@name="lines"]/item[2]</bpmn:to>
          </bpmn:assignment>
        ''', 1))


@pytest.mark.asyncio
async def test_bpmn_message_assignments_apply_in_order_and_preserve_other_fields_after_resume(db, native):
    owner, _ = native
    xml = assigned_message_document()
    sender = await create(actor_agent_id=owner.id, title="Assign outgoing notice", xml=xml, process_ref="Sender")
    receiver = await create(actor_agent_id=owner.id, title="Assign received notice", xml=xml, process_ref="Receiver")
    for definition in (sender, receiver):
        graph = compile_bpmn(definition.bpmn_xml)
        assert compile_bpmn(to_bpmn(graph)) == graph
    graph = compile_bpmn(sender.bpmn_xml)
    graph.node("dispatch").title = "Send revised notice"
    revision = await update(sender.code, owner.id, expected_revision=1, graph=graph)
    assert compile_bpmn(revision["xml"]).node("dispatch").message_data == graph.node("dispatch").message_data
    assignments = ET.fromstring(revision["xml"]).findall(f".//{{{BPMN}}}assignment")
    assert assignments[0].get("id") == "PopulateNotice"
    assert assignments[0].findtext(f"{{{BPMN}}}to") == "access:getDataInput('noticeToSend')"

    target = await process_service.start_process(agent_id=owner.id, workflow_id=receiver.code, input_data={})
    original = order_value("EU", "456")
    source = await process_service.start_process(agent_id=owner.id, workflow_id=sender.code, input_data={"outgoing": original})
    await process_service.process_start_jobs(engine_code="galaris")
    await armed(db, target.run_id, "awaitDispatch")
    sent = await finish_run(db, source.run_id)
    assert sent.status == "success", sent.error_message
    wire = order_value("EU", "456")
    wire["value"]["priority"]["value"] = True
    assert (await db.scalars(select(ProcessMessageDispatch))).one().payload == wire
    assert await deliver_process_messages() == 1
    registry.register(native_engine.NativeProcessEngine())
    received = await finish_run(db, target.run_id)
    assert received.status == "success", received.error_message
    result = order_value("456", "ORDER-456")
    result["value"]["priority"]["value"] = True
    result["value"]["lines"]["value"][1]["value"] = 7
    assert received.output == {"receivedText": result}
    assert original["value"]["priority"]["value"] is False


def test_bpmn_message_assignment_updates_a_previous_target_without_replacing_its_structure():
    from app.process.bpmn_event_data import received_payload

    xml = assigned_message_document().replace("<bpmn:transformation>bpmn:getDataOutput('receiveValue')</bpmn:transformation>", "")
    graph = compile_bpmn(xml, process_ref="Receiver")
    work = graph.node("awaitDispatch")
    assert work.message_data is not None
    previous = order_value("FR", "old")
    received = received_payload(work.message_data, TypedValue.model_validate(order_value("EU", "456")),
        {"receivedText": previous}, node=work.id, family="Message")
    result = order_value("456", "ORDER-456")
    result["value"]["lines"]["value"][1]["value"] = 7
    assert received.model_dump() == result
    assert previous == order_value("FR", "old")


@pytest.mark.parametrize(("target", "error"), [
    ("bpmn:getDataInput('noticeToSend')/field", "select one writable target"),
    ("bpmn:getProcessProperty('outgoing')", "element of the association target"),
    ("string(bpmn:getDataInput('noticeToSend'))", "select one writable target"),
])
def test_bpmn_message_assignments_reject_an_ambiguous_or_read_only_target(target, error):
    from app.process.bpmn_event_data import outgoing_payload

    xml = assigned_message_document().replace("bpmn:getDataInput('noticeToSend')/field[@name=\"priority\"]", target, 1)
    graph = compile_bpmn(xml, process_ref="Sender")
    original = order_value("EU", "456")
    with pytest.raises(ValueError, match=error):
        outgoing_payload(graph.node("dispatch").message_data, {"outgoing": original}, node="dispatch", family="Message")
    assert original == order_value("EU", "456")


def test_bpmn_message_assignment_requires_both_xpath_expressions():
    xml = assigned_message_document().replace("<bpmn:from>true()</bpmn:from>", "", 1)
    with pytest.raises(ValueError, match="requires from and to expressions"):
        compile_bpmn(xml, process_ref="Sender")
