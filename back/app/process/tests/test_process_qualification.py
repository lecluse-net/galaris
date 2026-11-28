"""Combine executable BPMN features in reproducible business scenarios."""

from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import pytest
from sqlalchemy import func, select

from app.agent import AgentManagementScope
from app.process import native_engine, process_service
from app.process.bpmn import CONVERSATION_ACTOR, Flow, Node, Workflow
from app.process.bpmn_calls import CallOutputs
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_actors import complete_human_work, human_work
from app.process.native_definitions import CallImpactError, call_diagnostics, compatible_call_targets, create, update
from app.process.native_runs import variable_history
from app.process.simulation import compare_draft
from app.process.simulation_contracts import SimulationEvent
from app.process.values import Variable
from app.task import task_service
from core.user import UserModel

from .test_native_bpmn import finish_run, native as native


def value(kind, data):
    return {"type": kind, "value": data}


def approval_graph(*, deadline=False, include_amount=True):
    variables = [Variable(name="amount", type="int", nullable=False),
        Variable(name="approved", type="bool", nullable=False), Variable(name="comment", type="string", nullable=True),
        Variable(name="disposition", type="string", nullable=False, default=value("string", "standard"))]
    outputs = [variable.name for variable in variables]
    nodes = [Node(id="start", kind="start", inputs=["amount"]),
        Node(id="review", kind="human_task", inputs=["amount"], outputs=["approved", "comment"],
            config={"actor": CONVERSATION_ACTOR, "prompt": "Review the synthetic expense"}),
        Node(id="choose", kind="if", inputs=["approved", "disposition", *(["amount"] if include_amount else [])]),
        Node(id="escalate", kind="task", inputs=["amount"], outputs=["disposition"],
            config={"prompt": "Classify the synthetic large expense"}),
        Node(id="standard", kind="end", outputs=outputs), Node(id="escalated", kind="end", outputs=outputs)]
    flows = [Flow(id="to_review", source="start", target="review"), Flow(id="to_decision", source="review", target="choose"),
        Flow(id="large", source="choose", target="escalate",
            condition="data.approved.value and data.amount != null and data.amount.value >= 100 and input.disposition.value == 'standard'"),
        Flow(id="fallback", source="choose", target="standard"), Flow(id="closed", source="escalate", target="escalated")]
    if deadline:
        nodes.extend([Node(id="deadline", kind="timer_boundary", config={"delay_seconds": 5}),
            Node(id="expired", kind="end", outputs=["amount"])])
        flows.extend([Flow(id="attach_deadline", source="review", target="deadline"),
            Flow(id="close_expired", source="deadline", target="expired")])
    return Workflow(schema_version="galaris.bpmn/v2", variables=variables, nodes=nodes, flows=flows,
        token_semantics="bpmn" if deadline else "galaris")


async def launch_review(db, owner, graph, amount):
    actor = UserModel(email=f"review-{uuid4().hex}@example.invalid", hashed_password="synthetic", is_active=True)
    db.add(actor)
    await db.flush()
    owner.user_id = actor.id
    actor_id, owner_id = actor.id, owner.id
    definition = await create(actor_agent_id=owner_id, graph=graph, title="Synthetic expense approval")
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=definition.code,
        requester_user_id=actor_id, conversation_user_id=actor_id, external_input=True, input_data={"amount": amount})
    await process_service.process_start_jobs(engine_code="galaris")
    scope = AgentManagementScope(actor_id, frozenset({owner_id}))
    for _ in range(12):
        await process_service.refresh_run(launch.run_id)
        waiting = await human_work(scope, page=1, page_size=50)
        if waiting["items"]:
            [activity] = waiting["items"]
            assert activity["run_id"] == str(launch.run_id)
            assert activity["input"] == {"amount": value("int", amount)}
            return definition.code, launch.run_id, scope, UUID(activity["attempt_id"])
    pytest.fail("The expense never reached the conversation participant")


async def path_of(db, run_id):
    return list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)
        .order_by(ProcessNodeRun.admission_order)))


@pytest.mark.asyncio
@pytest.mark.parametrize("amount", [0, 99, 100, 101])
@pytest.mark.parametrize("approved", [True, False], ids=["approved", "rejected"])
@pytest.mark.parametrize("explicit_null", [True, False], ids=["comment-null", "comment-omitted"])
@pytest.mark.parametrize("include_amount", [True, False], ids=["amount-bound", "amount-unbound"])
async def test_expense_triage_agrees_with_simulation_and_records_confirmed_values(db, native, amount, approved, explicit_null, include_amount):
    owner, _ = native
    owner_id = owner.id
    graph = approval_graph(include_amount=include_amount)
    process_code, run_id, scope, attempt_id = await launch_review(db, owner, graph, amount)
    receipt = {"approved": value("bool", approved), **({"comment": value("string", None)} if explicit_null else {})}
    confirmed = await complete_human_work(attempt_id, scope, receipt)
    assert await complete_human_work(attempt_id, scope, receipt) == confirmed
    escalation = {"disposition": value("string", "manual")}
    needs_escalation = include_amount and amount >= 100 and approved
    expected = {"amount": value("int", amount), **receipt,
        "disposition": value("string", "manual" if needs_escalation else "standard")}
    expected_path = ["start", "review", "choose", *(["escalate", "escalated"] if needs_escalation else ["standard"])]
    run = await finish_run(db, run_id, result=escalation)
    assert (run.status, run.output) == ("success", expected), run.error_message
    assert await path_of(db, run_id) == expected_path
    attempts = list(await db.scalars(select(ProcessNodeAttempt).join(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeAttempt.task_id.is_not(None))))
    if needs_escalation:
        [execution] = attempts
        assert (await task_service.get_by_id(execution.task_id)).agent_id == owner_id
    else:
        assert not attempts
    history = await variable_history(run_id, owner_id, "comment", before=None, page_size=50)
    assert [(item["node_key"], item["previous"], item["value"]) for item in history["items"]] == (
        [("review", None, value("string", None))] if explicit_null else [])

    count = select(func.count()).select_from(ProcessRun)
    existing_runs = await db.scalar(count)
    simulation = await compare_draft(owner_id, graph, None, process_code, {"amount": amount},
        {"review": {key: item["value"] for key, item in receipt.items()}, "escalate": {"disposition": "manual"}}, "start", expected=expected)
    assert simulation["draft"]["exact_check"] is True, simulation["draft"]
    assert [step["node"] for step in simulation["draft"]["steps"]] == expected_path
    assert await db.scalar(count) == existing_runs


@pytest.mark.asyncio
@pytest.mark.parametrize("timing", ["reply-before-deadline", "reply-after-deadline", "cancelled"])
async def test_expense_deadline_and_late_reply_agree_with_run_state(db, native, monkeypatch, timing):
    owner, _ = native
    owner_id = owner.id
    now = datetime(2030, 1, 1, tzinfo=timezone.utc)
    monkeypatch.setattr(native_engine, "now", lambda: now)
    graph = approval_graph(deadline=True)
    code, run_id, scope, attempt = await launch_review(db, owner, graph, 99)
    receipt = {"approved": value("bool", True)}
    if timing == "cancelled":
        await process_service.cancel_run(run_id)
    elif timing == "reply-before-deadline":
        now += timedelta(seconds=4)
        await complete_human_work(attempt, scope, receipt)
    else:
        now += timedelta(seconds=6)
    completed = await finish_run(db, run_id)
    if timing == "cancelled":
        assert completed.status == "cancelled"
    else:
        events = {"review": SimulationEvent(kind="human_timeout", boundary_id="deadline")} if timing == "reply-after-deadline" else {}
        expected = {"amount": value("int", 99), **({**receipt, "disposition": value("string", "standard")} if not events else {})}
        assert (completed.status, completed.output) == ("success", expected), completed.error_message
        simulation = await compare_draft(owner_id, graph, None, code, {"amount": 99}, {"review": {"approved": True}},
            "start", expected=expected, events=events)
        assert simulation["draft"]["exact_check"] is True, simulation["draft"]
        assert [step["node"] for step in simulation["draft"]["steps"]] == await path_of(db, run_id)
    if timing != "reply-before-deadline":
        with pytest.raises(ValueError, match="no longer"):
            await complete_human_work(attempt, scope, receipt)


def tax_graph(revision):
    result_kind = "int" if revision == "changed-type" else "string"
    result = 17 if result_kind == "int" else revision
    return Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name="amount", type="int", nullable=False),
        Variable(name="tax_record", type=result_kind, nullable=False, default=value(result_kind, result))],
        nodes=[Node(id="input", kind="start", inputs=["amount"]), Node(id="output", kind="end",
            outputs=[] if revision == "removed-output" else ["tax_record"])],
        flows=[Flow(id="prepare_tax", source="input", target="output")])


@pytest.mark.asyncio
@pytest.mark.parametrize("revision", ["compatible", "changed-type", "removed-output"])
@pytest.mark.parametrize("extra", [False, True], ids=["declared-input", "extra-input"])
async def test_expense_call_rechecks_latest_child_contract_between_admission_and_execution(db, native, revision, extra):
    owner, _ = native
    owner_id = owner.id
    child = await create(actor_agent_id=owner_id, graph=tax_graph("initial"), title="Synthetic tax record")
    parent_graph = Workflow(schema_version="galaris.bpmn/v2", variables=[Variable(name="amount", type="int", nullable=False),
        Variable(name="tax_record", type="string", nullable=False),
        Variable(name="label", type="string", nullable=False, default=value("string", "expense details"))], nodes=[
        Node(id="start", kind="start", inputs=["amount"]), Node(id="tax", kind="call",
            inputs=["amount", *(["label"] if extra else [])], outputs=["tax_record"],
            config={"process_code": child.code, "direct_call": True}), Node(id="end", kind="end", outputs=["tax_record"])],
        flows=[Flow(id="submit", source="start", target="tax"), Flow(id="return_tax", source="tax", target="end")])
    parent = await create(actor_agent_id=owner_id, graph=parent_graph, title="Synthetic expense tax calculation")
    child_code = child.code
    launch = await process_service.start_process(agent_id=owner_id, workflow_id=parent.code, input_data={"amount": 100}, external_input=True)
    changed = tax_graph(revision)
    options = {"actor": owner_id, "expected_revision": 1, "graph": changed, "check_call_impact": True}
    if revision == "compatible":
        saved = await update(child_code, **options)
    else:
        with pytest.raises(CallImpactError) as warning:
            await update(child_code, **options)
        assert warning.value.callers
        saved = await update(child_code, **options, call_impact_review=warning.value.review)
    assert saved["revision"] == 2
    candidates = await compatible_call_targets(owner_id, CallOutputs.from_node(parent_graph, parent_graph.node("tax")), selected_code=child_code)
    assert (child_code in {item["code"] for item in candidates["options"]}) is (revision == "compatible")
    issues = await call_diagnostics(parent_graph, owner_id)
    assert [item["node"] for item in issues if item["severity"] == "error"] == ([] if revision == "compatible" else ["tax"])

    root, children = None, []
    for _ in range(30):
        await process_service.process_start_jobs(engine_code="galaris")
        children = list(await db.scalars(select(ProcessRun).where(ProcessRun.parent_run_id == launch.run_id)))
        for run in children:
            if run.status not in process_service.TERMINAL_STATUSES:
                await process_service.refresh_run(run.id)
        root = await process_service.refresh_run(launch.run_id)
        if root.status in process_service.TERMINAL_STATUSES:
            break
    assert root is not None
    if revision == "compatible":
        [run] = children
        assert (root.status, root.output) == ("success", {"tax_record": value("string", "compatible")}), root.error_message
        assert run.launch_snapshot["definition"]["revision"] == 2
        assert run.input["amount"] == value("int", 100) and "label" not in run.input
    else:
        assert root.status == "error" and not children, root.error_message
