from xml.etree import ElementTree as ET

import pytest

from app.process.bpmn import BPMN, DC, DD, DI, GALARIS, XPATH, MultiInstanceCardinality, compile_bpmn, to_bpmn
from app.process.native_runs import inspect_run
from app.process.values import Variable

from .test_native_bpmn import finish_run, native as native
from .test_wait_events import launch


def dispatch_xml(conditions, *, default=False):
    paths = "".join(
        f'<sequenceFlow id="{name}" sourceRef="review" targetRef="{name}_end">'
        + (f'<conditionExpression xsi:type="bpmn:tFormalExpression">{condition}</conditionExpression>' if condition is not None else "")
        + "</sequenceFlow>"
        for name, condition in conditions.items()
    )
    ends = "".join(f'<endEvent id="{name}_end"/>' for name in conditions)
    default_attribute = ' default="fallback"' if default else ""
    return f"""<definitions xmlns="{BPMN}" xmlns:bpmn="{BPMN}" xmlns:g="{GALARIS}"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" targetNamespace="urn:synthetic:activity-flows">
      <process id="ticket" isExecutable="true">
        <startEvent id="start"/>
        <task id="review"{default_attribute}>
          <extensionElements><g:config>{{"prompt":"Check a synthetic request"}}</g:config></extensionElements>
        </task>
        {ends}
        <sequenceFlow id="enter" sourceRef="start" targetRef="review"/>
        {paths}
      </process>
    </definitions>"""


def test_activity_conditions_and_the_default_round_trip_as_bpmn_attributes():
    xml = dispatch_xml({"chosen": "true()", "fallback": None}, default=True)
    graph = compile_bpmn(xml)
    graph.node("review").x, graph.node("review").y = 100, 20
    graph.node("chosen_end").x = graph.node("fallback_end").x = 400
    root = ET.fromstring(to_bpmn(graph))
    assert next(root.iter(f"{{{BPMN}}}task")).get("default") == "fallback"
    condition = next(root.iter(f"{{{BPMN}}}conditionExpression"))
    assert condition.get("language") == XPATH
    assert condition.text == "true()"
    shape = next(item for item in root.iter(f"{{{DI}}}BPMNShape") if item.get("bpmnElement") == "review")
    bounds = shape.find(f"{{{DC}}}Bounds")
    starts = {edge.get("bpmnElement"): edge.find(f"{{{DD}}}waypoint")
        for edge in root.iter(f"{{{DI}}}BPMNEdge")}
    assert float(starts["chosen"].get("x")) == float(bounds.get("x")) + float(bounds.get("width"))
    assert float(starts["fallback"].get("y")) == float(bounds.get("y")) + float(bounds.get("height"))
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()


@pytest.mark.parametrize("xml, error", [
    (dispatch_xml({"chosen": "true()"}), "another outgoing"),
    (dispatch_xml({"chosen": "true()", "fallback": None}, default=True).replace('default="fallback"', 'default="enter"'),
        "default.*outgoing"),
    (dispatch_xml({"chosen": "true()", "fallback": None}, default=True).replace('xsi:type="bpmn:tFormalExpression"',
        'xsi:type="bpmn:tFormalExpression" language="urn:synthetic:unsupported"'), "XPath"),
    (dispatch_xml({"chosen": "true()", "fallback": None}, default=True).replace('<startEvent id="start"/>',
        '<startEvent id="start" default="enter"/>'), "only an activity or a conditional gateway"),
])
def test_activity_route_validation_reports_an_invalid_model(xml, error):
    with pytest.raises(ValueError, match=error):
        compile_bpmn(xml)


@pytest.mark.asyncio
@pytest.mark.parametrize("conditions, default, expected", [
    ({"notify": None, "chosen": "$amount &gt; 1", "archive": "$amount &lt; 4", "fallback": "$ignored"},
        True, {"notify_end", "chosen_end", "archive_end"}),
    ({"notify": None, "chosen": "$amount &lt; 1", "fallback": None}, True, {"notify_end"}),
    ({"chosen": "$amount &gt; 9", "fallback": "$ignored"}, True, {"fallback_end"}),
    ({"chosen": "$amount &gt; 9", "archive": "false()"}, False, set()),
    ({"notify": None, "chosen": "$missing"}, False, set()),
])
async def test_completed_activity_routes_each_eligible_output_using_its_integrated_data(db, native, conditions, default, expected):
    owner, _ = native
    graph = compile_bpmn(dispatch_xml(conditions, default=default))
    graph.schema_version = "galaris.bpmn/v2"
    graph.variables = [Variable(name="amount", type="int", nullable=False, default={"type": "int", "value": 0})]
    graph.node("review").outputs = ["amount"]
    run_id = await launch(owner, graph)
    run = await finish_run(db, run_id, result=lambda _: {"amount": {"type": "int", "value": 3}})
    trace = await inspect_run(run_id, owner.id)
    assert {item["node_key"] for item in trace["nodes"] if item["node_key"].endswith("_end")} == expected
    assert run.status == ("success" if expected else "error")


@pytest.mark.asyncio
async def test_multi_instance_activity_routes_its_outputs_once_after_the_wrapper_completes(db, native):
    owner, _ = native
    graph = compile_bpmn(dispatch_xml({"chosen": "true()", "fallback": None}, default=True))
    graph.node("review").multi_instance = MultiInstanceCardinality(cardinality=2, is_sequential=False)
    run_id = await launch(owner, graph)
    assert (await finish_run(db, run_id)).status == "success"
    trace = await inspect_run(run_id, owner.id)
    assert [item["node_key"] for item in trace["nodes"] if item["node_key"].endswith("_end")] == ["chosen_end"]
