"""IF decisions cross Process and durable LLM execution; only provider HTTP is replaced."""

import asyncio
import builtins
import json
from uuid import UUID, uuid4

import pytest
import pytest_asyncio
from sqlalchemy import func, select

from app.agent import Agent
from app.agent.models import Title
from app.llm import LLM, LLMCall, profile_service
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import read_inference, run_decision
from app.llm.profile_models import LlmProfile
from app.process import process_service, registry
from app.process.bpmn import Actor, Flow, Node, compile_bpmn, to_bpmn, validate_graph
from app.process.activity_prompts import CONTRACT_SEPARATOR
from app.process.values import Variable
from app.process.models import ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_definitions import create
from app.process.native_engine import NativeProcessEngine
from app.process.native_runs import run_metrics
from app.task import Task
from core.user import UserModel
from tests import test_decision_inference as decision_tests
from tests.conftest import responses_sse as responses_sse
from .test_decisions import decision_graph

runtime = decision_tests.runtime
decisions = decision_tests.decisions


@pytest_asyncio.fixture
async def workflow(decisions):
    db, request, calls, text_calls, mode = decisions
    user = UserModel(email=f"synthetic-if-{uuid4().hex}@example.invalid", hashed_password="synthetic", is_active=True)
    title = Title(label="Synthetic reviewer", gender="X")
    db.add_all([user, title]); await db.flush()
    agent = Agent(user_id=user.id, title_id=title.id, code=f"if-{uuid4().hex}", first_name="Synthetic", last_name="Reviewer")
    db.add(agent); await db.commit()
    registry.register(NativeProcessEngine())
    return db, agent, request.llm_id, calls, text_calls, mode


async def launch(workflow, model_id, assigned_agent=None, *, graph=None):
    db, agent, *_ = workflow
    graph = graph or decision_graph("ai")
    graph.nodes[1].config["ai_mode"] = "llm"
    if model_id is not None:
        graph.nodes[1].config["llm_id"] = model_id
    if assigned_agent is not None:
        graph.actors = [Actor(id="reviewer", name="Reviewer", kind="agent", agent_id=assigned_agent)]
        graph.nodes[1].config["actor"] = "reviewer"
    assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    definition = await create(actor_agent_id=agent.id, title="Synthetic direct IF", graph=graph)
    response = await process_service.start_process(agent_id=agent.id, workflow_id=definition.code,
        input_data={}, requester_user_id=agent.user_id)
    await process_service.process_start_jobs(engine_code="galaris")
    return response.run_id


async def drive(db, run_id, until=None):
    async with asyncio.timeout(15):
        while True:
            run = await process_service.refresh_run(run_id)
            if run.status in process_service.TERMINAL_STATUSES or until is not None and until():
                return run
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize("expected,delegated", [(True, False), (False, False), (True, True)])
@pytest.mark.parametrize("specialized", [True, False])
async def test_simple_if_uses_selected_model_without_task_and_reuses_completed_inference(workflow, runtime, expected, delegated, specialized):
    db, agent, decision_model, calls, text_calls, mode = workflow
    _, text_model, _, text_mode = runtime
    mode["selections"] = {"decision": "true" if expected else "false"}
    text_mode["outputs"] = [json.dumps({"decision": expected})]
    executor = agent
    if delegated:
        executor = Agent(user_id=agent.user_id, title_id=agent.title_id, code=f"delegate-{uuid4().hex}", first_name="Synthetic", last_name="Delegate")
        db.add(executor); await db.commit()
    graph = decision_graph("ai")
    file_uri = "nextcloud://Synthetic/invoice.pdf"
    document_uri = "document://00000000-0000-4000-8000-000000000001"
    graph.variables.extend([
        Variable(name="invoice", type="File", nullable=False, default={"type": "File", "value": file_uri}),
        Variable(name="document", type="Document", nullable=False, default={"type": "Document", "value": document_uri}),
        Variable(name="unused", type="string", nullable=False, default={"type": "string", "value": "Synthetic excluded LLM context"}),
        Variable(name="missing", type="string", nullable=True),
    ])
    graph.nodes[1].inputs.extend(["invoice", "document", "missing"])
    run_id = await launch(workflow, decision_model if specialized else text_model.id, executor.id if delegated else None, graph=graph)
    await drive(db, run_id, until=lambda: bool(calls or text_calls))
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check"))
    inference_id = UUID(occurrence.context["llm_inference_id"])
    completed = await decision_tests.lifecycle.state(inference_id, "completed")
    # A new engine observes the committed answer after a scheduler restart.
    registry.register(NativeProcessEngine())
    run = await drive(db, run_id)
    assert run.status == "success", run.error_message
    assert "decision" not in run.data
    nodes = list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id)))
    assert sorted(nodes) == sorted(["start", "check", "yes" if expected else "no"])
    assert await db.scalar(select(func.count()).select_from(Task)) == 0
    assert completed.request.llm_id == (decision_model if specialized else text_model.id)
    assert completed.request.agent_id == executor.id
    contract = json.loads(completed.request.prompt.rsplit(CONTRACT_SEPARATOR, 1)[1])
    inputs = {item["name"]: item for item in contract["input_variables"]}
    assert inputs["invoice"]["typed_value"] == {"type": "File", "value": file_uri}
    assert inputs["document"]["typed_value"] == {"type": "Document", "value": document_uri}
    assert inputs["variable_1"]["typed_value"] == {"type": "int", "value": 123}
    assert inputs["missing"]["initialized"] is False and "typed_value" not in inputs["missing"]
    assert contract["output_variables"] == []
    assert contract["control_result"] == {"name": "decision", "type": "bool"}
    assert "unused" not in completed.request.prompt and "Synthetic excluded LLM context" not in completed.request.prompt
    assert "process_activity_complete" not in completed.request.prompt
    attempt = await db.scalar(select(ProcessNodeAttempt).where(ProcessNodeAttempt.node_run_id == occurrence.id))
    assert attempt.prompt == completed.request.prompt
    assert not completed.request.allow_profile_fallback
    assert len(calls) == int(specialized) and len(text_calls) == int(not specialized)
    transmitted = json.dumps(calls[0] if specialized else text_calls[0], ensure_ascii=False)
    assert file_uri in transmitted and document_uri in transmitted
    assert "Synthetic excluded LLM context" not in transmitted
    if specialized:
        assert set(calls[0]["questions"]["decision"]["criteria"]) == {"true", "false"}
    metrics = await run_metrics(run_id, agent.id)
    assert metrics["direct"]["calls"] == 1
    assert metrics["occurrences"][str(occurrence.id)]["direct"]["calls"] == 1
    assert metrics["nodes"]["check"]["calls"] == 1
    call = await db.scalar(select(LLMCall).where(LLMCall.process_run_id == run_id))
    assert call is not None
    assert call.task_id is None
    assert call.user_id == agent.user_id
    await process_service.refresh_run(run_id)
    assert len(calls) + len(text_calls) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("finish_during_stop", [False, True])
async def test_stopping_if_cancels_silent_llm_and_never_admits_a_branch(workflow, monkeypatch, finish_during_stop):
    db, _, model_id, calls, text_calls, mode = workflow
    mode.update(selections={"decision": "true"}, gate=asyncio.Event())
    run_id = await launch(workflow, model_id)
    await drive(db, run_id, until=lambda: bool(calls))
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check"))
    inference_id = UUID(occurrence.context["llm_inference_id"])
    if finish_during_stop:
        from app.process import llm_decisions
        control = llm_decisions.control_inference

        async def finish_before_stop(identity, action, **kwargs):
            if action == "stop":
                mode["gate"].set()
                await decision_tests.lifecycle.state(identity, "completed")
            return await control(identity, action, **kwargs)

        monkeypatch.setattr(llm_decisions, "control_inference", finish_before_stop)
    await process_service.cancel_run(run_id)
    await decision_tests.lifecycle.state(inference_id, "completed" if finish_during_stop else "stopped")
    run = await drive(db, run_id)
    assert run.status == "cancelled"
    mode["gate"].set()
    await process_service.refresh_run(run_id)
    assert list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id).order_by(ProcessNodeRun.admission_order))) == ["start", "check"]
    assert len(calls) == 1 and text_calls == []
    assert await db.scalar(select(func.count()).select_from(Task)) == 0


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", [503, "invalid"])
async def test_llm_if_failure_is_an_error_and_never_false(workflow, failure):
    db, _, model_id, calls, text_calls, mode = workflow
    mode["selections"] = {"decision": "unavailable" if failure == "invalid" else "false"}
    if failure == 503:
        mode["status"] = failure
    run_id = await launch(workflow, model_id)
    run = await drive(db, run_id)
    assert run.status == "error"
    assert run.error_code == "llm_if_failed"
    assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id))) == {"start", "check"}
    assert len(calls) == 1 and text_calls == []


@pytest.mark.asyncio
@pytest.mark.parametrize("historical_text", [False, True], ids=["specialist", "legacy-text"])
async def test_recovery_after_lost_preparation_reply_reuses_the_same_inference(
    workflow, runtime, monkeypatch, historical_text,
):
    from app.llm import rust_structured_provider
    from app.process import llm_decisions
    db, _, model_id, calls, text_calls, mode = workflow
    _, text_model, _, text_mode = runtime
    mode["selections"] = {"decision": "true"}
    text_mode["outputs"] = ['{"decision": true}']
    run_id = await launch(workflow, text_model.id if historical_text else model_id)
    prepare = llm_decisions.prepare_inference

    async def lose_reply(*args, **kwargs):
        with monkeypatch.context() as historical:
            if historical_text:
                # The older image durably prepared the same contract before it
                # could select the provider-independent Rust output loop.
                historical.setattr(rust_structured_provider, "generic_output_available", lambda _request: False)
            await prepare(*args, **kwargs)
        raise asyncio.CancelledError("Synthetic worker loss after durable admission")

    monkeypatch.setattr(llm_decisions, "prepare_inference", lose_reply)
    with pytest.raises(asyncio.CancelledError):
        await drive(db, run_id)
    assert calls == text_calls == []
    await db.rollback()
    occurrence = await db.scalar(select(ProcessNodeRun).where(
        ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check",
    ))
    identity = UUID(occurrence.context["llm_inference_id"])
    prepared = await read_inference(identity)
    assert prepared.status == "prepared"
    if historical_text:
        assert isinstance(prepared.request, StructuredInferenceRequest)
        assert not prepared.request.rust_generic_output
        original_import = builtins.__import__

        def sdk_free_import(name, globals=None, locals=None, fromlist=(), level=0):
            assert name != "pydantic_ai" and not name.startswith("pydantic_ai.")
            return original_import(name, globals, locals, fromlist, level)

        monkeypatch.setattr(builtins, "__import__", sdk_free_import)

    run = await db.get(ProcessRun, run_id)
    state = {**run.engine_metadata["native"]}
    state.pop("lease", None); state.pop("lease_until", None)
    run.engine_metadata = {**run.engine_metadata, "native": state}
    await db.commit()
    monkeypatch.setattr(llm_decisions, "prepare_inference", prepare)
    registry.register(NativeProcessEngine())
    run = await drive(db, run_id)
    assert run.status == "success", run.error_message
    finished = await read_inference(identity)
    assert finished.request == prepared.request
    assert [attempt.id for attempt in finished.attempts] == [attempt.id for attempt in prepared.attempts]
    assert len(finished.attempts[0].call_ids) == 1
    assert len(calls) == int(not historical_text) and len(text_calls) == int(historical_text)
    if historical_text:
        assert finished.attempts[0].result.metadata["inference_backend"] == "rust_structured"
    assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id))) == {
        "start", "check", "yes",
    }
    await process_service.refresh_run(run_id)
    assert len(calls) + len(text_calls) == 1


@pytest.mark.asyncio
async def test_unassigned_agent_cannot_attribute_inference_to_process_activity(workflow, decisions):
    db, agent, model_id, calls, _, mode = workflow
    mode.update(selections={"decision": "true"}, gate=asyncio.Event())
    run_id = await launch(workflow, model_id)
    await drive(db, run_id, until=lambda: bool(calls))
    attempt = await db.scalar(select(ProcessNodeAttempt).join(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id))
    outsider = Agent(user_id=agent.user_id, title_id=agent.title_id, code=f"unassigned-{uuid4().hex}", first_name="Synthetic", last_name="Unassigned")
    db.add(outsider); await db.commit()
    request = decisions[1].model_copy(update={"process_run_id": run_id, "agent_id": outsider.id,
        "correlation_ref": f"process-attempt:{attempt.id}"})
    with pytest.raises(RuntimeError, match="not assigned to agent"):
        await run_decision(request)
    assert len(calls) == 1
    await process_service.cancel_run(run_id)
    await drive(db, run_id)


@pytest.mark.asyncio
async def test_profile_decision_uses_frozen_fallback_decision_and_advances_one_branch(workflow):
    db, _, selected_id, native_calls, text_calls, mode = workflow
    selected = await db.get(LLM, selected_id)
    backup = LLM(llm_provider_id=selected.llm_provider_id, code=f"decision-backup-{uuid4()}",
                 label="Synthetic backup decision", llm_name="test/backup-decision",
                 primary_capability="decision", service_capabilities=["decision"])
    db.add(backup)
    await db.flush()
    primary = LlmProfile(label="Synthetic primary", decision_llm_id=selected_id)
    fallback = LlmProfile(label="Synthetic fallback", decision_llm_id=backup.id)
    db.add_all([primary, fallback])
    await db.commit()
    assert await profile_service.set_default_fallback_profile(fallback.id)
    await db.commit()

    async def fail_first_call():
        mode["status"] = 503 if len(native_calls) == 1 else 200

    mode.update(selections={"decision": "false"}, before_response=fail_first_call)
    graph = decision_graph("ai")
    graph.nodes[1].config["llm_profile"] = {"profile_id": primary.id, "model_field": "decision_llm_id"}
    run_id = await launch(workflow, None, graph=graph)
    run = await drive(db, run_id)
    assert run.status == "success", run.error_message
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check"))
    completed = await read_inference(UUID(occurrence.context["llm_inference_id"]))
    assert completed.request.llm_id == selected_id
    assert completed.request.fallback_decision_llm_id == backup.id
    assert completed.attempts[-1].result.structured_output["fallback_reason"]
    assert [call["model"] for call in native_calls] == [selected.llm_name, backup.llm_name]
    assert text_calls == []
    nodes = await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id))
    assert set(nodes) == {"start", "check", "no"}


@pytest.mark.asyncio
@pytest.mark.parametrize("lane,use_profile", [(None, False), ("agent", False), ("human", False), (None, True)])
async def test_llm_task_integrates_only_selected_outputs_once_without_creating_a_task(workflow, runtime, lane, use_profile):
    db, agent, *_ = workflow
    _, text_model, calls, mode = runtime
    mode["outputs"] = [json.dumps({"output": {"variable_1": 124, "variable_2": "Synthetic result"}})]
    graph = decision_graph("ai")
    config = {"ai_mode": "llm", "prompt": "Return the next number and a synthetic label."}
    if use_profile:
        primary = LlmProfile(label="Synthetic preferred text", text_low_llm_id=text_model.id,
                             text_low_reasoning_effort="low")
        db.add(primary)
        await db.commit()
        config["llm_profile"] = {"profile_id": primary.id, "model_field": "text_low_llm_id"}
    graph.nodes = [graph.nodes[0], Node(id="check", kind="task", inputs=["variable_1"],
        outputs=["variable_1", "variable_2"], config=config), graph.nodes[2]]
    graph.flows = [Flow(id="a", source="start", target="check"), Flow(id="b", source="check", target="yes")]
    if lane:
        executor = agent
        if lane == "agent":
            executor = Agent(user_id=agent.user_id, title_id=agent.title_id, code=f"delegate-{uuid4().hex}", first_name="Synthetic", last_name="Delegate")
            db.add(executor); await db.commit()
        graph.actors = [Actor(id="role", name="Synthetic role", kind=lane,
            **({"agent_id": executor.id} if lane == "agent" else {"user_id": agent.user_id}))]
        graph.nodes[1].config["actor"] = "role"
    run_id = await launch(workflow, None if use_profile else text_model.id, graph=graph)
    await drive(db, run_id, until=lambda: bool(calls))
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check"))
    completed = await decision_tests.lifecycle.state(UUID(occurrence.context["llm_inference_id"]), "completed")
    registry.register(NativeProcessEngine())
    run = await drive(db, run_id)
    assert run.status == "success", run.error_message
    assert run.data == {"variable_1": {"type": "int", "value": 124}, "variable_2": {"type": "string", "value": "Synthetic result"}}
    assert run.output == run.data
    assert await db.scalar(select(func.count()).select_from(Task)) == 0
    assert completed.request.request_limit == 1 and completed.request.output_retries == 0
    assert completed.request.allow_profile_fallback == use_profile
    if use_profile:
        assert completed.request.model_field == "text_low_llm_id"
        assert completed.request.reasoning_effort == "low"
    contract = json.loads(completed.request.prompt.rsplit(CONTRACT_SEPARATOR, 1)[1])
    assert [item["name"] for item in contract["input_variables"]] == ["variable_1"]
    assert [item["name"] for item in contract["output_variables"]] == ["variable_1", "variable_2"]
    assert "control_result" not in contract and "process_activity_complete" not in completed.request.prompt
    await process_service.refresh_run(run_id)
    assert len(calls) == 1


@pytest.mark.asyncio
async def test_stopping_llm_task_cancels_inference_and_discards_late_output(workflow, runtime):
    db, _, *_ = workflow
    _, model, calls, mode = runtime
    mode.update(gate=asyncio.Event(), outputs=[json.dumps({"output": {"variable_1": 999}})])
    graph = decision_graph("ai")
    graph.nodes = [graph.nodes[0], Node(id="check", kind="task", outputs=["variable_1"],
        config={"ai_mode": "llm", "llm_id": model.id, "prompt": "Return a synthetic value."}), graph.nodes[2]]
    graph.flows = [Flow(id="a", source="start", target="check"), Flow(id="b", source="check", target="yes")]
    run_id = await launch(workflow, model.id, graph=graph)
    await drive(db, run_id, until=lambda: bool(calls))
    occurrence = await db.scalar(select(ProcessNodeRun).where(ProcessNodeRun.run_id == run_id, ProcessNodeRun.node_key == "check"))
    await process_service.cancel_run(run_id)
    await decision_tests.lifecycle.state(UUID(occurrence.context["llm_inference_id"]), "stopped")
    mode["gate"].set()
    run = await drive(db, run_id)
    assert run.status == "cancelled"
    assert run.data["variable_1"] == {"type": "int", "value": 123}
    await process_service.refresh_run(run_id)
    assert len(calls) == 1
    assert await db.scalar(select(func.count()).select_from(Task)) == 0
    assert set(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run_id))) == {"start", "check"}


@pytest.mark.asyncio
@pytest.mark.parametrize("output", [{"unknown": 1}, {"variable_1": "not an integer"}])
async def test_llm_task_rejects_invalid_outputs_without_changing_data(workflow, runtime, output):
    db, _, *_ = workflow
    _, model, calls, mode = runtime
    mode["outputs"] = [json.dumps({"output": output})]
    graph = decision_graph("ai")
    graph.nodes = [graph.nodes[0], Node(id="check", kind="task", outputs=["variable_1"],
        config={"ai_mode": "llm", "llm_id": model.id, "prompt": "Return a synthetic value."}), graph.nodes[2]]
    graph.flows = [Flow(id="a", source="start", target="check"), Flow(id="b", source="check", target="yes")]
    run = await drive(db, await launch(workflow, model.id, graph=graph))
    assert run.status == "error"
    assert run.data["variable_1"] == {"type": "int", "value": 123}
    assert len(calls) == 1
    assert "yes" not in list(await db.scalars(select(ProcessNodeRun.node_key).where(ProcessNodeRun.run_id == run.id)))


@pytest.mark.parametrize("kind,config,allowed", [
    ("task", {"prompt": "Synthetic task"}, False),
    ("human_task", {"prompt": "Synthetic task"}, True),
    ("task", {"prompt": "Synthetic task", "ai_mode": "llm", "llm_id": 7}, True),
    ("code", {"code": "return {}"}, True),
    ("if", {"mode": "code", "code": "return True"}, True),
    ("if", {"mode": "ai", "ai_mode": "llm", "llm_id": 7, "prompt": "Synthetic decision"}, True),
])
def test_human_lane_does_not_turn_code_or_llm_activities_into_human_work(kind, config, allowed):
    graph = decision_graph("ai")
    graph.actors = [Actor(id="reviewer", name="Synthetic reviewer", kind="human", user_id=1)]
    graph.nodes[1] = Node(id="check", kind=kind, config={**config, "actor": "reviewer"})
    if kind != "if":
        graph.nodes.pop(); graph.flows.pop(); graph.flows[1].condition = None
    if allowed:
        validate_graph(graph)
        assert compile_bpmn(to_bpmn(graph)).model_dump() == graph.model_dump()
    else:
        with pytest.raises(ValueError, match="actor types"):
            validate_graph(graph)


@pytest.mark.parametrize("config", [{"ai_mode": "unknown"}, {"ai_mode": "llm"}, {"ai_mode": "llm", "llm_id": True}])
def test_simple_if_requires_known_mode_and_explicit_model(config):
    graph = decision_graph("ai")
    graph.nodes[1].config.update(config)
    with pytest.raises(ValueError):
        validate_graph(graph)
