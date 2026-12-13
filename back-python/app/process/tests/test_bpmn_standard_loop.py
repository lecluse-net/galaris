from xml.etree import ElementTree

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import BPMN, XPATH, Flow, Node, Workflow, compile_bpmn, to_bpmn
from app.process.bpmn_xpath import evaluate_loop_condition
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_bpmn_multi_instance import integer, subprocess_xml, work_xml
from .test_native_bpmn import finish_run, native as native, tick_run


@pytest.mark.parametrize("subprocess", [False, True])
def test_standard_loop_round_trips_on_the_bpmn_activity(subprocess):
    build = subprocess_xml if subprocess else work_xml
    xml = build('<standardLoopCharacteristics testBefore="true" loopMaximum="3">'
        '<loopCondition>$loopCounter &lt; 5</loopCondition></standardLoopCharacteristics>')
    graph = compile_bpmn(xml)
    assert graph.node("Repeat").standard_loop.model_dump() == {
        "condition": "$loopCounter < 5", "test_before": True, "maximum": 3,
    }
    marker = next(ElementTree.fromstring(to_bpmn(graph)).iter(f"{{{BPMN}}}standardLoopCharacteristics"))
    assert marker.attrib == {"testBefore": "true", "loopMaximum": "3"}
    assert marker[0].get("language") == XPATH
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize("marker", [
    '<standardLoopCharacteristics loopMaximum="-1"><loopCondition>true()</loopCondition></standardLoopCharacteristics>',
    '<standardLoopCharacteristics testBefore="yes"><loopCondition>true()</loopCondition></standardLoopCharacteristics>',
    '<standardLoopCharacteristics><loopCondition language="urn:other">true()</loopCondition></standardLoopCharacteristics>',
    '<standardLoopCharacteristics><loopCondition>not(</loopCondition></standardLoopCharacteristics>',
    '<standardLoopCharacteristics><loopCondition>document("file:///local.xml")</loopCondition></standardLoopCharacteristics>',
    '<standardLoopCharacteristics><loopCondition>true()</loopCondition></standardLoopCharacteristics>'
    '<multiInstanceLoopCharacteristics><loopCardinality>1</loopCardinality></multiInstanceLoopCharacteristics>',
])
def test_invalid_standard_loop_configuration_is_rejected_at_import(marker):
    with pytest.raises(ValueError, match="standard loop|multi-instance|XPath"):
        compile_bpmn(work_xml(marker))


def test_xpath_conditions_expose_process_scalars_and_structured_data():
    data = {"enabled": True, "rows": [{"status": "ready"}, {"status": "pending"}]}
    assert evaluate_loop_condition("$enabled and count($rows[field[@name='status']='ready']) = 1", data, 0)
    assert evaluate_loop_condition("/data/variable[@name='rows']/item[2]/field = 'pending'", data, 0)
    with pytest.raises(ValueError, match="must return a Boolean"):
        evaluate_loop_condition("count($rows)", data, 0)


def test_xpath_equality_uses_node_values_and_scalar_types():
    data = {"rows": [{"amount": "08"}, {"amount": "9"}]}
    assert evaluate_loop_condition("$rows/field = 8 and $rows/field != 8", data, 0)
    assert evaluate_loop_condition("$rows/field[.='08'] != '8' and 8 = '08'", data, 0)
    assert evaluate_loop_condition("$rows/field[@name='missing'] = false()", data, 0)
    assert not evaluate_loop_condition("$rows/field[@name='missing'] != 8", data, 0)


def repeated_workflow(*, subprocess, condition, test_before, maximum):
    activity = Node(id="count", kind="task", inputs=["total"], outputs=["total"], config={"prompt": "Count a synthetic item"})
    if subprocess:
        body = Workflow(schema_version="galaris.bpmn/v2", nodes=[Node(id="body_start", kind="start"), activity,
            Node(id="body_end", kind="end")], flows=[Flow(id="enter_body", source="body_start", target="count"),
            Flow(id="end_body", source="count", target="body_end")])
        activity = Node(id="repeat", kind="for", body=body)
    activity = Node.model_validate({**activity.model_dump(), "standard_loop": {
        "condition": condition, "test_before": test_before, "maximum": maximum,
    }})
    return Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name="total", type="int", nullable=False, default=integer(0))],
        nodes=[Node(id="start", kind="start"), activity, Node(id="end", kind="end", outputs=["total"])],
        flows=[Flow(id="enter", source="start", target=activity.id), Flow(id="leave", source=activity.id, target="end")])


def admitted_work_items(run_id):
    return select(ProcessNodeAttempt.id).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.work_id.is_not(None))


@pytest.mark.asyncio
@pytest.mark.parametrize(("subprocess", "condition", "test_before", "maximum", "expected"), [
    (False, "false()", True, None, 0), (False, "false()", False, None, 1),
    (False, "true()", False, 0, 0), (False, "true()", True, 2, 2),
    (False, "$total + 1 <= 3 and contains('BPMN', 'PM')", False, None, 3),
    (True, "$total < 3 and $loopCounter < 3", True, None, 3),
    (True, "$loopCounter < 3", False, 5, 3),
])
async def test_standard_loop_tests_at_the_selected_boundary_and_resumes(db, native, subprocess, condition, test_before, maximum, expected):
    owner, _ = native
    graph = repeated_workflow(subprocess=subprocess, condition=condition, test_before=test_before, maximum=maximum)
    definition = await create(actor_agent_id=owner.id, title="Synthetic standard loop", xml=to_bpmn(graph))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def result(attempt):
        return {"total": integer(attempt.input["total"]["value"] + 1)}

    for _ in range(5):
        await process_service.refresh_run(launched.run_id)
    if expected > 1:
        first = await db.scalar(admitted_work_items(launched.run_id))
        assert first is not None
        for _ in range(8):
            await tick_run(db, launched.run_id, result=result, complete_attempt=lambda attempt: attempt.id == first)
            if await db.scalar(admitted_work_items(launched.run_id).where(ProcessNodeAttempt.id != first)):
                break
        else:
            pytest.fail("The next iteration did not start before recreating the engine")
    registry.register(native_engine.NativeProcessEngine())
    db.expire_all()

    finished = await finish_run(db, launched.run_id, result=result)
    assert finished.status == "success", finished.error_message
    assert finished.output == {"total": integer(expected)}
    attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert [attempt.input["total"] for attempt in attempts] == [integer(index) for index in range(expected)]


@pytest.mark.asyncio
async def test_standard_loop_cancellation_stops_the_active_work_and_its_continuation(db, native):
    owner, _ = native
    graph = repeated_workflow(subprocess=False, condition="true()", test_before=True, maximum=None)
    definition = await create(actor_agent_id=owner.id, title="Synthetic stoppable repetition", graph=graph)
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")
    for _ in range(8):
        await process_service.refresh_run(launched.run_id)
        if await db.scalar(admitted_work_items(launched.run_id)):
            break
    else:
        pytest.fail("The first work iteration was not admitted")

    await process_service.cancel_run(launched.run_id)
    finished = await finish_run(db, launched.run_id)
    assert finished.status == "cancelled"
    inspected = await inspect_run(launched.run_id, owner.id)
    assert inspected["node_statuses"]["count"] == "cancelled"
    assert "end" not in inspected["node_statuses"]
