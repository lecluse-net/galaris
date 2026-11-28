from copy import deepcopy
from uuid import uuid4

import pytest
from sqlalchemy import func, select

from app.process.bpmn import Flow, Node, Workflow
from app.process.models import ProcessRun
from app.process.native_definitions import create, read
from app.process.simulation import compare_draft, matches_expectation, simulate
from app.process.simulation_contracts import SimulationEvent
from app.process.values import Variable
from app.process.variable_diagnostics import missing_variable_diagnostics

from .test_native_bpmn import committed_native as committed_native, native as native


def approval() -> Workflow:
    return Workflow(schema_version="galaris.bpmn/v2", variables=[
        Variable(name="amount", type="int", nullable=False),
        Variable(name="result", type="string", nullable=False, default={"type": "string", "value": "original"}),
    ], nodes=[
        Node(id="begin", kind="start", title="Start"),
        Node(id="decision", kind="if", title="Approval", config={"mode": "code", "code": "return True"}),
        Node(id="positive", kind="task", title="Approved", config={"prompt": "Prepare a synthetic amount"}, outputs=["amount"]),
        Node(id="negative", kind="event_none", title="Declined"),
        Node(id="finish", kind="end", title="End", outputs=["result"]),
    ], flows=[
        Flow(id="review", source="begin", target="decision"),
        Flow(id="yes", source="decision", target="positive", condition="decision"),
        Flow(id="no", source="decision", target="negative"),
        Flow(id="done_positive", source="positive", target="finish"),
        Flow(id="done_negative", source="negative", target="finish"),
    ])


@pytest.mark.asyncio
async def test_comparison_explains_the_first_different_branch():
    saved = approval()
    saved.inputs = ["amount"]
    saved.flows[1].condition = "decision and data.amount.value >= 100"
    draft = deepcopy(saved)
    draft.flows[1].condition = "decision and data.amount.value >= 150"
    result = await compare_draft(1, draft, saved, "synthetic",
        {"amount": 120}, {"decision": {"decision": True}, "positive": {"amount": 120}}, "begin")
    assert result["draft"]["output"] == result["saved"]["output"]
    difference = result["difference"]
    assert difference["kind"] == "path" and difference["draft"]["node"] == difference["saved"]["node"] == "decision"
    assert difference["saved"]["route"]["target"] == "positive"
    assert difference["draft"]["route"]["target"] == "negative"
    assert difference["draft"]["route"]["tests"] == [{
        "condition": "decision and data.amount.value >= 150", "matched": False,
        "values": {"decision": True, "data.amount": {"type": "int", "value": 120}},
    }]


@pytest.mark.asyncio
async def test_simulation_replays_an_interrupting_deadline_and_a_denied_service_without_effects():
    from .test_bpmn_timer_boundary import boundary_workflow

    graph = boundary_workflow(task=True)
    graph.nodes[1] = Node(id="activity", kind="human_task", config={"prompt": "Synthetic approval"})
    ordinary = await compare_draft(1, graph, None, "synthetic", {}, {"activity": {}}, "start")
    assert [step["node"] for step in ordinary["draft"]["steps"]] == ["start", "activity", "complete"]
    overdue = await compare_draft(1, graph, None, "synthetic", {}, {}, "start",
        events={"activity": SimulationEvent(kind="human_timeout", boundary_id="reminder")}, expected={})
    assert overdue["draft"]["exact_check"] is True
    assert [step["node"] for step in overdue["draft"]["steps"]] == ["start", "activity", "reminder", "expired"]

    graph.nodes[1] = Node(id="activity", kind="rest", config={"service_code": "synthetic"})
    graph.nodes[2] = Node(id="reminder", kind="error_boundary", config={"error_code": "rest_http_error"})
    denied = await compare_draft(1, graph, None, "synthetic", {}, {}, "start",
        events={"activity": SimulationEvent(kind="rest_denied")}, expected={})
    assert denied["draft"]["exact_check"] is True
    assert [step["node"] for step in denied["draft"]["steps"]] == ["start", "activity", "reminder", "expired"]
    refused = await compare_draft(1, graph, None, "synthetic", {}, {}, "start",
        events={"activity": SimulationEvent(kind="service_refused")}, expected_error="node_failed")
    assert refused["draft"]["error_code"] == "node_failed" and refused["draft"]["exact_check"] is True

    graph.nodes[1] = Node(id="activity", kind="call", outputs=["result"], config={"process_code": "synthetic_child", "direct_call": True})
    graph.variables = [Variable(name="result", type="string", nullable=False)]
    missing = simulate("synthetic", {"synthetic": graph}, {}, {}, start_event="start",
        events={"activity": SimulationEvent(kind="missing_output")})
    assert matches_expectation(missing, None, "missing_called_output")


def test_variable_warning_identifies_path_and_respects_start_inputs_and_call_admission():
    graph = approval()
    graph.nodes[-1].outputs = ["amount", "result"]
    [diagnostic] = missing_variable_diagnostics(graph)
    assert (diagnostic["node"], diagnostic["variable"], diagnostic["path"]) == ("finish", "amount", ["Start", "Approval", "Declined", "End"])
    graph.nodes[-1].outputs = ["result"]
    graph.nodes[3] = Node(id="negative", kind="call", inputs=["amount"],
        config={"process_code": "synthetic_child", "direct_call": True})
    assert missing_variable_diagnostics(graph) == []
    graph.nodes[-1].outputs = ["amount", "result"]
    graph.nodes[0].inputs = ["amount"]
    assert missing_variable_diagnostics(graph) == []


@pytest.mark.asyncio
async def test_draft_simulation_compares_the_same_case_and_preserves_saved_revision(db, native):
    owner, _ = native
    saved = approval()
    definition = await create(actor_agent_id=owner.id, title="Synthetic comparison", graph=saved)
    draft = deepcopy(saved)
    draft.variables[-1].default = draft.variables[-1].default.model_copy(update={"value": "edited"})
    draft.nodes[-1].title = "Edited end"
    before = await db.scalar(select(func.count()).select_from(ProcessRun))
    required = await compare_draft(owner.id, draft, saved, definition.code, {}, {}, "begin")
    assert required["draft"]["request"]["variables"][0]["name"] == "decision"
    assert required["draft"]["request"]["variables"][0]["type"] == "bool"

    case = await compare_draft(owner.id, draft, saved, definition.code, {}, {"decision": {"decision": False}}, "begin")
    assert [step["title"] for step in case["draft"]["steps"]] == ["Start", "Approval", "Declined", "Edited end"]
    assert case["draft"]["output"] == {"result": {"type": "string", "value": "edited"}}
    assert case["saved"]["output"] == {"result": {"type": "string", "value": "original"}}
    assert (await read(definition.code, owner.id))["revision"] == 1
    assert await db.scalar(select(func.count()).select_from(ProcessRun)) == before


@pytest.mark.asyncio
async def test_editor_posts_draft_and_renders_validation_evidence_through_authorized_routes(client, inference_db, committed_native):
    from core.authorize.models import Assignment, Privilege, Role
    from core.user import UserModel
    from core.user.user_service import encrypt_password

    owner, _ = committed_native
    db = inference_db
    password = "synthetic-process-password"
    user = UserModel(email=f"process-editor-{uuid4().hex}@example.com",
        hashed_password=encrypt_password(password), is_active=True)
    privileges = list(await db.scalars(select(Privilege).where(Privilege.code.in_([
        "PROCESS_EDIT", "PROCESS_READ", "PROCESS_EVALUATION_EDIT",
    ]))))
    role = Role(code=f"process-editor-{uuid4().hex}", privileges=privileges)
    db.add_all([user, role])
    await db.flush()
    db.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
    owner.user_id = user.id
    saved = approval()
    definition = await create(actor_agent_id=owner.id, owner_user_id=user.id, title="Synthetic saved approval", graph=saved)
    login = await client.post("/api/auth/login-json", json={"email": user.email, "password": password})
    assert login.status_code == 200, login.text
    headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
    draft = approval()
    draft.nodes[-1].outputs = ["amount"]
    design = {"graph": draft.model_dump(mode="json"), "definition": {"code": definition.code, "revision": 1}}
    validation = await client.post("/api/processes/internal/validate", headers=headers, json=design)
    assert validation.status_code == 200, validation.text
    assert any(issue["code"] == "variable_missing_on_path" and issue["node"] == "finish"
        and "Declined" in issue["path"] for issue in validation.json()["diagnostics"])
    compared = await client.post("/api/processes/internal/simulate", headers=headers,
        json={**design, "start_event_id": "begin", "responses": {"decision": {"decision": False}}})
    assert compared.status_code == 200, compared.text
    versions = compared.json()
    assert versions["saved"]["output"] == {"result": {"type": "string", "value": "original"}}
    assert versions["draft"]["output"] == {}
    assert versions["difference"]["kind"] == "values"

    trial = {"input": {}, "responses": {"decision": {"decision": False}},
        "simulation_context": {"start_event_id": "begin"}, "expected": versions["saved"]["output"]}
    datasets = "/api/evaluation/process-campaigns/datasets"
    preserved = await client.post(datasets, headers=headers, json={
        "agent_id": owner.id, "title": "Synthetic approval test", "invocation_key": "approval-test", "cases": [trial],
        "process_code": definition.code})
    assert preserved.status_code == 201, preserved.text
    tests = "/api/evaluation/process-campaigns/tests"
    listing = await client.get(tests, headers=headers, params={"code": definition.code})
    assert listing.json() == {"items": [{"id": preserved.json()["dataset_id"], "title": "Synthetic approval test"}], "total": 1}
    linked = await client.post(tests, headers=headers, json={"code": definition.code, "dataset_id": preserved.json()["dataset_id"]})
    assert linked.status_code == 204, linked.text
    assert (await client.get(tests, params={"code": definition.code})).status_code in (401, 403)
    loaded = await client.get(f"{datasets}/{preserved.json()['dataset_id']}", headers=headers)
    assert loaded.status_code == 200, loaded.text
    restored = loaded.json()[0]
    replay = await client.post("/api/processes/internal/simulate", headers=headers, json={
        **design, "start_event_id": restored["simulation_context"]["start_event_id"],
        **{key: restored[key] for key in ("input", "responses", "expected")},
    })
    assert replay.status_code == 200, replay.text
    assert replay.json()["saved"]["exact_check"] and not replay.json()["draft"]["exact_check"]
