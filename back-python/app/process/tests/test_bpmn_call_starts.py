"""A call follows the entry selected by the Sequence Flow that delivered its token."""

from collections import Counter
from xml.etree import ElementTree as ET

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, GALARIS, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_calls import CallOutputs
from app.process.models import ProcessNodeRun, ProcessRun
from app.process.native_definitions import CallImpactError, archive, call_diagnostics, compatible_call_targets, create, restore, update, validate_direct_calls
from app.process.values import Variable

from .test_bpmn_explicit_starts import MULTIPLE_STARTS
from .test_bpmn_implicit_events import process_xml
from .test_native_bpmn import finish_run, native as native, tick_run


def call_xml(reference: str, arrivals: dict[str, str], *, multi_instance: bool = False) -> str:
    loop = ('<multiInstanceLoopCharacteristics isSequential="true">'
        '<loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>') if multi_instance else ""
    links = "".join(
        f'<sequenceFlow id="{key}" sourceRef="begin" targetRef="call">'
        f'<extensionElements><g:calledStartEvent>{entry}</g:calledStartEvent></extensionElements></sequenceFlow>'
        for key, entry in arrivals.items())
    return process_xml(f"""
      <startEvent id="begin"/>
      <callActivity id="call" xmlns:target="{GALARIS}" calledElement="{reference}">{loop}</callActivity>
      <endEvent id="done"/>
      {links}
      <sequenceFlow id="returned" sourceRef="call" targetRef="done"/>
    """).replace("<definitions ", f'<definitions xmlns:g="{GALARIS}" ')


@pytest.mark.parametrize("code", ["synthetic_child", "synthetic_" + "x" * 245])
def test_call_reference_and_incoming_start_bindings_survive_xml_round_trip(code):
    graph = compile_bpmn(call_xml(f"target:Process_{code}", {"fresh": "new_request", "again": "reopened_request"}))
    assert graph.node("call").called_process_code == code
    xml = to_bpmn(graph)
    process = ET.fromstring(xml).find(f"{{{BPMN}}}process")
    assert process is not None
    chosen = {flow.get("id"): flow.findtext(f"{{{BPMN}}}extensionElements/{{{GALARIS}}}calledStartEvent")
        for flow in process.findall(f"{{{BPMN}}}sequenceFlow") if flow.get("targetRef") == "call"}
    assert chosen == {"fresh": "new_request", "again": "reopened_request"}
    assert compile_bpmn(xml).model_dump() == graph.model_dump()


def test_import_preserves_qualified_foreign_call_without_inventing_a_native_code():
    xml = call_xml("target:TicketIntake", {"fresh": "new_request"}).replace(
        f'xmlns:target="{GALARIS}"', 'xmlns:target="urn:synthetic:ticket"')
    graph = compile_bpmn(xml)
    assert graph.node("call").called_process_code is None
    assert graph.node("call").called_element.namespace == "urn:synthetic:ticket"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize(("xml", "error"), [
    (call_xml("undeclared:Child", {"fresh": "new_request"}), "undeclared namespace"),
    (call_xml("target:Process_child", {"fresh": "new_request"}).replace('targetRef="call"', 'targetRef="done"'),
        "requires a BPMN sequence flow into a Call Activity"),
])
def test_invalid_call_reference_or_binding_is_rejected(xml, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(xml)


@pytest.mark.asyncio
@pytest.mark.parametrize("multi_instance", [False, True])
async def test_call_uses_its_arriving_flow_for_every_child_across_restart(db, native, multi_instance):
    owner, _ = native
    child = await create(actor_agent_id=owner.id, title="Synthetic child with alternate starts", code="synthetic_child",
        graph=compile_bpmn(process_xml(MULTIPLE_STARTS)))
    parent = await create(actor_agent_id=owner.id, title="Synthetic call with alternate arrivals",
        xml=call_xml(f"target:Process_{child.code}", {"fresh": "new_request", "again": "reopened_request"},
            multi_instance=multi_instance))
    result = await process_service.start_process(agent_id=owner.id, workflow_id=parent.code, input_data={})
    run_id = result.run_id
    child_ids = select(ProcessRun.id).where(ProcessRun.parent_run_id == run_id)
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(15):
        await tick_run(db, run_id)
        if list(await db.scalars(child_ids)):
            break
    else:
        pytest.fail("The Call Activity did not admit a child")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()
    for _ in range(50):
        await process_service.process_start_jobs(engine_code="galaris")
        run = await tick_run(db, run_id)
        if run.status in process_service.TERMINAL_STATUSES:
            break
        for identity in await db.scalars(child_ids):
            await tick_run(db, identity)
    assert run.status == "success", run.error_message
    rows = list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == run_id)))
    each = 2 if multi_instance else 1
    assert Counter(row.launch_snapshot["start_event_id"] for row in rows) == {"new_request": each, "reopened_request": each}
    expected = {
        "new_request": {"new_request", "recorded", "notified"},
        "reopened_request": {"reopened_request", "reassigned"},
    }
    for row in rows:
        paths = set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == row.id)))
        assert paths == expected[row.launch_snapshot["start_event_id"]]
        assert row.status == "success"


@pytest.mark.asyncio
async def test_unknown_called_start_fails_without_admitting_a_child(db, native):
    owner, _ = native
    await create(actor_agent_id=owner.id, title="Synthetic child", code="synthetic_child",
        graph=compile_bpmn(process_xml(MULTIPLE_STARTS)))
    parent = await create(actor_agent_id=owner.id, title="Synthetic broken call",
        xml=call_xml("target:Process_synthetic_child", {"fresh": "recorded"}))
    receipt = await process_service.start_process(agent_id=owner.id, workflow_id=parent.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    run = await finish_run(db, receipt.run_id)
    assert run.status == "error" and "Unknown manual Start Event" in run.error_message
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == receipt.run_id)) is None


@pytest.mark.asyncio
async def test_direct_call_filters_outputs_ignores_extra_inputs_and_revalidates_the_latest_child(db, native):
    owner, outsider = native
    request = Variable(name="request", type="string", nullable=False)
    result = Variable(name="result", type="int", nullable=False, default={"type": "int", "value": 7})
    extra = Variable(name="extra", type="bool", nullable=False, default={"type": "bool", "value": True})
    child_graph = Workflow(schema_version="galaris.bpmn/v2", variables=[request, result, extra], nodes=[
        Node(id="begin", kind="start", inputs=["request"]), Node(id="finish", kind="end", outputs=["result", "extra"]),
    ], flows=[Flow(id="link", source="begin", target="finish")])
    child = await create(actor_agent_id=owner.id, title="Compatible child", graph=child_graph)
    await create(actor_agent_id=outsider.id, title="Private child", graph=child_graph)
    input_mismatch = child_graph.model_copy(update={"variables": [
        Variable(name="request", type="bool", nullable=False), result, extra,
    ]})
    different_input = await create(actor_agent_id=owner.id, title="Different input", graph=input_mismatch)
    output_mismatch = child_graph.model_copy(update={"variables": [
        request, Variable(name="result", type="bool", nullable=False), extra,
    ]})
    await create(actor_agent_id=owner.id, title="Incompatible output", graph=output_mismatch)
    call = Node(id="call", kind="call", title="Retrieve result", inputs=["request", "unused"], outputs=["result"],
        config={"process_code": child.code, "direct_call": True})
    parent_graph = Workflow(schema_version="galaris.bpmn/v2", variables=[
        request, result, Variable(name="unused", type="string", nullable=False),
    ], nodes=[
        Node(id="begin", kind="start", inputs=["request", "unused"]), call, Node(id="finish", kind="end", outputs=["result"]),
    ], flows=[Flow(id="enter", source="begin", target="call"), Flow(id="leave", source="call", target="finish")])
    parent_graph = compile_bpmn(to_bpmn(parent_graph))
    variables = CallOutputs.from_node(parent_graph, call)
    options = await compatible_call_targets(owner.id, variables, selected_code=child.code)
    assert options == {"options": [{"code": child.code, "title": "Compatible child"},
        {"code": different_input.code, "title": "Different input"}], "selected_title": "Compatible child"}
    await validate_direct_calls(parent_graph, owner.id)
    with pytest.raises(ValueError, match="Retrieve result: The called process is unavailable"):
        await validate_direct_calls(parent_graph, outsider.id)

    parent = await create(actor_agent_id=owner.id, title="Synthetic direct caller", graph=parent_graph)
    assert parent.code is not None and child.code is not None
    inputs = {"request": {"type": "string", "value": "synthetic"}, "unused": {"type": "string", "value": "not forwarded"}}
    receipt = await process_service.start_process(agent_id=owner.id, workflow_id=parent.code, input_data=inputs, typed_input=True)
    await process_service.process_start_jobs(engine_code="galaris")
    await tick_run(db, receipt.run_id)
    await tick_run(db, receipt.run_id)
    child_run = await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == receipt.run_id))
    assert child_run is not None and child_run.launch_snapshot["definition"]["revision"] == 1
    assert child_run.input["request"] == inputs["request"] and "unused" not in child_run.input
    await process_service.process_start_jobs(engine_code="galaris")
    assert (await finish_run(db, child_run.id)).output["extra"] == {"type": "bool", "value": True}
    run = await finish_run(db, receipt.run_id)
    assert run.status == "success" and run.output == {"result": {"type": "int", "value": 7}}

    await create(actor_agent_id=outsider.id, title="Inaccessible caller", graph=parent_graph)
    conditional = child_graph.model_copy(update={"nodes": [child_graph.nodes[0],
        Node(id="decision", kind="if", config={"mode": "code", "code": "return True"}),
        child_graph.nodes[-1], Node(id="empty", kind="end", title="No result")],
        "flows": [Flow(id="enter", source="begin", target="decision"),
            Flow(id="success", source="decision", target="finish", condition="decision"),
            Flow(id="fallback", source="decision", target="empty")]})
    with pytest.raises(CallImpactError) as branching:
        await update(child.code, owner.id, expected_revision=1, graph=conditional, check_call_impact=True)
    assert branching.value.callers == [{"code": parent.code, "title": "Synthetic direct caller",
        "node": "Retrieve result", "reason": "conditional_output"}]
    with pytest.raises(CallImpactError) as archiving:
        await archive(child.code, owner.id, True, check_call_impact=True)
    assert archiving.value.callers[0]["reason"] == "archived"
    other_parent = await create(actor_agent_id=owner.id, title="New synthetic caller", graph=parent_graph)
    with pytest.raises(CallImpactError) as changed_review:
        await update(child.code, owner.id, expected_revision=1, graph=conditional, check_call_impact=True,
            call_impact_review=branching.value.review)
    assert {item["code"] for item in changed_review.value.callers} == {parent.code, other_parent.code}
    await update(child.code, owner.id, expected_revision=1, graph=conditional, check_call_impact=True,
        call_impact_review=changed_review.value.review)
    assert await call_diagnostics(parent_graph, owner.id) == [{"node": "call", "body_path": [],
        "severity": "warning", "code": "conditional_call_output", "variable": "result", "endings": ["No result"],
        "title": "Retrieve result", "message": "Retrieve result: result is not declared at these Ends: No result"}]
    parallel = conditional.model_copy(update={"nodes": [conditional.nodes[0], Node(id="decision", kind="parallel"), *conditional.nodes[2:]],
        "flows": [flow.model_copy(update={"condition": None}) for flow in conditional.flows]})
    assert variables.conditional_outputs(parallel) == {}

    with pytest.raises(CallImpactError) as incompatible:
        await update(child.code, owner.id, expected_revision=2, graph=output_mismatch, check_call_impact=True)
    assert incompatible.value.callers[0]["reason"] == "Incompatible output variable result"
    await update(child.code, owner.id, expected_revision=2, graph=output_mismatch)
    with pytest.raises(ValueError, match="Retrieve result: Incompatible output variable result"):
        await validate_direct_calls(parent_graph, owner.id)
    restarted = await process_service.start_process(agent_id=owner.id, workflow_id=parent.code, input_data=inputs, typed_input=True)
    await process_service.process_start_jobs(engine_code="galaris")
    blocked = await finish_run(db, restarted.run_id)
    assert blocked.status == "error" and "Incompatible output variable result" in blocked.error_message
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == restarted.run_id)) is None
    assert (await restore(child.code, owner.id, 1, 3, check_call_impact=True))["revision"] == 4
    with pytest.raises(CallImpactError) as historical:
        await restore(child.code, owner.id, 3, 4, check_call_impact=True)
    assert {item["code"] for item in historical.value.callers} == {parent.code, other_parent.code}
    assert (await restore(child.code, owner.id, 3, 4, check_call_impact=True,
        call_impact_review=historical.value.review))["revision"] == 5


@pytest.mark.asyncio
async def test_registered_call_cycle_is_diagnosed_and_cannot_admit_another_ancestor(db, native):
    owner, _ = native

    def graph(target: str | None = None) -> Workflow:
        if target is None:
            return Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="start", kind="start"), Node(id="end", kind="end")],
                flows=[Flow(id="flow", source="start", target="end")])
        return Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="start", kind="start"),
            Node(id="call", kind="call", config={"process_code": target, "direct_call": True}), Node(id="end", kind="end")],
            flows=[Flow(id="first", source="start", target="call"), Flow(id="last", source="call", target="end")])

    first = await create(actor_agent_id=owner.id, title="Synthetic A", graph=graph())
    second = await create(actor_agent_id=owner.id, title="Synthetic B", graph=graph(first.code))
    updated = graph(second.code)
    issues = await call_diagnostics(updated, owner.id, process_code=first.code)
    assert issues[0]["code"] == "call_chain" and issues[0]["node"] == "call"
    assert f"{first.code} → {second.code} → {first.code}" in issues[0]["message"]
    await update(first.code, owner.id, expected_revision=1, graph=updated)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=first.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(4):
        await tick_run(db, launched.run_id)
    child = await db.scalar(select(ProcessRun).where(ProcessRun.parent_run_id == launched.run_id))
    assert child is not None
    await process_service.process_start_jobs(engine_code="galaris")
    failed = await finish_run(db, child.id)
    assert failed.status == "error" and "Process call cycle" in failed.error_message
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == child.id)) is None
