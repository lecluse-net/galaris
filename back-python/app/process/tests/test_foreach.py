"""Typed FOREACH branches, per-iteration bindings, and durable traversal."""

import pytest
from sqlalchemy import select

from app.process import native_engine, process_service, registry
from app.process.bpmn import Flow, Node, Workflow, compile_bpmn, to_bpmn, validate_graph
from app.process.models import ProcessNodeAttempt, ProcessNodeRun
from app.process.native_definitions import create, read, restore, update
from app.process.native_runs import variable_history
from app.process.values import Variable

from .test_native_bpmn import finish_run, native as native, tick_run


def integer(value):
    return {"type": "int", "value": value}


def workflow(items, token_semantics="bpmn"):
    return Workflow(schema_version="galaris.bpmn/v2", token_semantics=token_semantics, variables=[
        Variable(name="batches", type="array", nullable=False, default={"type": "array", "value": items}),
        Variable(name="current", type="int", nullable=False, default=integer(99)),
        Variable(name="total", type="int", nullable=False, default=integer(0)),
    ], nodes=[
        Node(id="start", kind="start", inputs=["batches"]),
        Node(id="repeat", kind="foreach", config={"array_variable": "batches", "item_variable": "current"}),
        Node(id="batch", kind="task", inputs=["current", "total"], outputs=["total", "batches"],
            config={"prompt": "Add the number in the synthetic batch"}),
        Node(id="done", kind="end", outputs=["total", "current"]),
    ], flows=[
        Flow(id="entry", source="start", target="repeat"),
        Flow(id="each", source="repeat", target="batch", foreach_branch="each"),
        Flow(id="exit", source="repeat", target="done", foreach_branch="done"),
    ])


def test_foreach_bpmn_keeps_both_branches_and_rejects_external_edges_and_item_writes():
    graph = workflow([integer(8)])
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    graph.flows.append(Flow(id="escaped", source="batch", target="done"))
    with pytest.raises(ValueError, match="body and its continuation must be separate"):
        validate_graph(graph)
    graph.flows.pop()
    graph.node("batch").outputs.append("current")
    with pytest.raises(ValueError, match="item variable is read-only"):
        validate_graph(graph)


@pytest.mark.parametrize("config", [{}, {"array_variable": "batches"}, {"item_variable": "current"}])
def test_foreach_reports_unset_variable_bindings(config):
    graph = workflow([integer(8)])
    graph.node("repeat").config = config
    with pytest.raises(ValueError, match=r"^repeat: FOREACH requires an Array and a distinct item variable from the process registry$"):
        validate_graph(graph)


@pytest.mark.asyncio
@pytest.mark.parametrize("as_xml", [False, True], ids=["graph", "xml"])
async def test_new_definitions_and_revisions_can_save_foreach(db, native, as_xml):
    owner, _ = native
    loop = workflow([integer(8)])
    source = {"xml": to_bpmn(loop)} if as_xml else {"graph": loop}
    definition = await create(actor_agent_id=owner.id, title="Synthetic batch traversal", **source)
    code = definition.code
    existing = await read(code, owner.id)
    assert existing["graph"]["nodes"][1]["kind"] == "foreach"
    standard = Workflow(nodes=[Node(id="start", kind="start"), Node(id="done", kind="end")],
        flows=[Flow(id="entry", source="start", target="done")])
    revised = await update(code, owner.id, graph=standard, expected_revision=1)
    assert revised["revision"] == 2
    loop.node("repeat").title = "Review each batch"
    revised = await update(code, owner.id, graph=loop, expected_revision=2)
    assert revised["graph"]["nodes"][1]["title"] == "Review each batch"
    assert revised["revision"] == 3
    restored = await restore(code, owner.id, revision=1, expected_revision=3)
    assert restored["graph"] == existing["graph"]


@pytest.mark.asyncio
@pytest.mark.parametrize("token_semantics", ["bpmn", "galaris"])
@pytest.mark.parametrize("items", [[], [integer(3), integer(2), integer(3)], [integer(3), {"type": "string", "value": "bad"}]])
async def test_foreach_binds_the_current_item_and_spawns_each_body_once_before_done(db, native, items, token_semantics):
    owner, outsider = native
    outsider_id = outsider.id
    definition = await create(actor_agent_id=owner.id, title="Synthetic batch traversal", graph=workflow(items, token_semantics))
    launched = await process_service.start_process(agent_id=owner.id, workflow_id=definition.code, input_data={})
    await process_service.process_start_jobs(engine_code="galaris")

    def accumulate(attempt):
        return {"total": integer(attempt.input["total"]["value"] + attempt.input["current"]["value"]),
                "batches": {"type": "array", "value": []}}

    valid = all(item["type"] == "int" for item in items)
    if items and valid:
        for _ in range(12):
            await tick_run(db, launched.run_id, result=accumulate)
            admitted = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun)
                .where(ProcessNodeRun.run_id == launched.run_id))
            if admitted is not None:
                break
        else:
            pytest.fail("The first iteration was not admitted")
        registry.register(native_engine.NativeProcessEngine())
        db.expire_all()

    result = await finish_run(db, launched.run_id, result=accumulate)
    attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun)
        .where(ProcessNodeRun.run_id == launched.run_id).order_by(ProcessNodeRun.admission_order)))
    if not valid:
        assert result.status == "error" and "expected type int" in result.error_message
        assert attempts == []
        return
    assert result.status == "success", result.error_message
    assert result.output == {"total": integer(sum(item["value"] for item in items)), "current": integer(99)}
    assert [attempt.input["current"] for attempt in attempts] == items
    occurrences = list(await db.scalars(select(ProcessNodeRun).where(ProcessNodeRun.run_id == launched.run_id)
        .order_by(ProcessNodeRun.admission_order)))
    assert [item.node_key for item in occurrences] == ["start", "repeat", *(["batch"] * len(items)), "done"]
    assert [item.context["foreach_index"] for item in occurrences if item.node_key == "batch"] == list(range(len(items)))
    history = await variable_history(launched.run_id, owner.id, "total", before=None, page_size=2)
    first = history["items"]
    second = (await variable_history(launched.run_id, owner.id, "total", before=history["before"], page_size=50))["items"] if history["before"] else []
    changes = list(reversed([*first, *second]))
    assert changes[0]["origin"] == "initial" and changes[0]["value"] == integer(0)
    assert [item["iteration"] for item in changes[1:]] == list(range(len(items)))
    assert [item["node_key"] for item in changes[1:]] == ["batch"] * len(items)
    assert [item["previous"] for item in changes[1:]] == [item["value"] for item in changes[:-1]]
    with pytest.raises(PermissionError):
        await variable_history(launched.run_id, outsider_id, "total", before=None, page_size=50)
