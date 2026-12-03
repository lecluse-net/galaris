"""The orchestrator delegates recovery to an opaque, driver-owned policy."""

from dataclasses import replace
from copy import deepcopy
import json
from types import SimpleNamespace

import pytest

from app.agent import checkpoints, registry
from app.agent.contracts import AgentRunCheckpoint, CheckpointAssessment, ExecutionResult, HarnessFailure
from app.agent.execution_errors import HarnessCheckpointError
from app.harness.checkpoint_policy import InternalCheckpointPolicy
from app.task import scheduler
from app.task.models import TaskStatus
from core.native_runtime import RuntimeFeature, run_core_rule


def _native_checkpoint(envelope):
    return json.loads(run_core_rule("checkpoint-policy", {"checkpoint": envelope},
                                    feature=RuntimeFeature.TASK_CHECKPOINT_POLICY))


def test_new_driver_can_own_an_unfamiliar_checkpoint_format(monkeypatch):
    spec = replace(registry.INTERNAL_HARNESS, code="opaque-test", checkpoint_policy_path="test:policy")
    monkeypatch.setitem(registry._DRIVER_SPECS, spec.code, spec)

    class Policy:
        def assess(self, checkpoint):
            return CheckpointAssessment(state="reconcile", execution_strategy="custom-recover")

        def rebase(self, checkpoint):
            return replace(checkpoint, data={"cursor": checkpoint.data["cursor"], "amended": True})

    monkeypatch.setattr(registry, "_resolve_entrypoint", lambda _: Policy)
    checkpoint = AgentRunCheckpoint(driver_code=spec.code, runtime_run_id="opaque:17", status="unknown", data={"cursor": [1, 2]})
    assert checkpoints.assess_checkpoint(checkpoint).execution_strategy == "custom-recover"
    assert checkpoints.rebase_checkpoint(checkpoint).data == {"cursor": [1, 2], "amended": True}
    checkpoint = replace(checkpoint, result=ExecutionResult(prompt="", result="Recorded receipt", tools_used=["save"]))
    original = deepcopy(checkpoint)
    retried = checkpoints.prepare_retry_checkpoint(checkpoint)
    assert retried == original and retried is not checkpoint
    retried.data["cursor"].append(3)
    assert checkpoint == original


@pytest.mark.parametrize("change", ["driver_code", "runtime_run_id"])
def test_retry_preparation_cannot_replace_a_runtime_identity(monkeypatch, change):
    class Policy:
        def prepare_retry(self, checkpoint):
            return replace(checkpoint, **{change: "replacement"})

    monkeypatch.setattr(checkpoints, "checkpoint_policy", lambda _: Policy())
    checkpoint = AgentRunCheckpoint(driver_code="synthetic", runtime_run_id="original", status="running")
    with pytest.raises(HarnessCheckpointError, match="runtime identity"):
        checkpoints.prepare_retry_checkpoint(checkpoint)


def test_retry_with_an_unavailable_driver_keeps_evidence_and_still_blocks_execution():
    from app.agent import has_resumable_run_checkpoint, prepare_run_retry

    data = {"_agent_run_checkpoint": {"driver_code": "unavailable-synthetic-driver",
        "runtime_run_id": "previous-run", "status": "unknown",
        "data": {"receipt": "Preserve uncertain effect"}}}
    original = deepcopy(data)
    assert prepare_run_retry(data) == original
    assert not has_resumable_run_checkpoint(SimpleNamespace(data=data))


def test_driver_can_request_new_inference_without_losing_prior_evidence(monkeypatch):
    from app.agent import facade

    class Policy:
        def prepare_retry(self, checkpoint):
            return None

    monkeypatch.setattr(checkpoints, "checkpoint_policy", lambda _: Policy())
    data = {"_agent_run_checkpoint": {"driver_code": "synthetic", "runtime_run_id": "old",
        "request_run_id": "ba25131c-ae3e-46d9-8ffa-295165e4087c", "status": "failed",
        "data": {"receipt": "saved output"}}, "_agent_run_identity": {"request_run_id": "old"},
        "authorization_requests": ["stale-approval"], "working_set": {"items": ["kept"]}}
    original = deepcopy(data)
    retried = facade.prepare_run_retry(data)
    assert retried["_agent_run_retry_checkpoint"] == original["_agent_run_checkpoint"]
    assert retried["working_set"] == original["working_set"]
    assert "authorization_requests" not in retried
    assert facade._read_run_checkpoint(retried) is None
    assert facade._persisted_request_run_id(retried, driver_code="synthetic") is None
    assert data == original


@pytest.mark.parametrize("data,expected", [
    ({"version": 99, "resume_safe": True}, "unsafe"),
    ({"version": True, "resume_safe": True}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": "invalid"}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "invented"}]}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "started", "effect_policy": "invented"}]}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "started"}]}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "failed", "outcome": "rejected"}]}, "safe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "completed"}]}, "safe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "interrupted", "effect_policy": "read"}]}, "safe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "interrupted", "effect_policy": "idempotent"}]}, "safe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "interrupted", "effect_policy": "non_idempotent"}]}, "unsafe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "interrupted"}]}, "unsafe"),
    ({"version": 4, "resume_safe": False, "effects": [{"status": "interrupted", "effect_policy": "read"}]}, "unsafe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "error_reported", "outcome": "unknown",
        "result": {"schema": "galaris.tool-error/v1", "status": "error", "outcome": "unknown"}}]}, "safe"),
    ({"version": 4, "resume_safe": True, "effects": [{"status": "error_reported", "outcome": "unknown"}]}, "unsafe"),
    ({"version": 3, "resume_safe": True, "effects": [{"status": "error_reported", "outcome": "unknown",
        "result": {"schema": "galaris.tool-error/v1", "status": "error", "outcome": "unknown"}}]}, "unsafe"),
    ({"version": 3, "resume_safe": False, "resume_reconcilable": True, "effects": [{
        "status": "outcome_unknown", "tool_name": "console_exec", "operation_id": "op", "recovery_scope": "server",
    }]}, "reconcile"),
])
def test_internal_recovery_is_fail_closed(data, expected):
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id="r", status="interrupted", data=data)
    assert InternalCheckpointPolicy().assess(checkpoint).state == expected
    native = _native_checkpoint({"driver_code": "internal", "runtime_run_id": "r", "status": "interrupted", "data": data})
    assert native["assessment"]["state"] == expected


@pytest.mark.parametrize("driver,status,data,expected", [
    ("hermes", "running", {"execution_strategy": "direct"}, "unsafe"),  # pending id needs a Kanban receipt
    ("hermes", "running", {"execution_strategy": "kanban", "idempotency_key": "synthetic-admission"}, "reconcile"),
    ("openai_messages", "running", {"version": 1, "run_context": "opaque"}, "safe"),
    ("openai_messages", "interrupted", {"version": 1, "run_context": "opaque"}, "reconcile"),
    ("openai_messages", "failed", {"version": 1, "run_context": "opaque"}, "unsafe"),
    ("openai_messages", "running", {"version": True, "run_context": "opaque"}, "unsafe"),
    ("claude_embedded", "running", {"effects": [{"status": "completed", "tool_name": "file_create"}]}, "unsafe"),
    ("claude_embedded", "running", {"effects": [{"status": "started", "effect_policy": "read"}]}, "reconcile"),
    ("claude_embedded", "interrupted", {"effects": [{"status": "rejected"}]}, "safe"),
    ("claude_embedded", "waiting_for_children", {"child_wait_requested": True, "effects": [{"status": "completed"}]}, "reconcile"),
    ("claude_embedded", "waiting_for_authorization", {"effects": [{"status": "waiting_for_authorization",
        "operation_id": "774a440d-fba4-466d-a767-ced4d8d978b0", "tool_call_id": "synthetic-call",
        "tool_name": "file_create", "effect_policy": "non_idempotent", "arguments": {},
        "result": {"authorization_request_id": "bad-id", "sealed_continuation": "sealed-synthetic"}}]}, "unsafe"),
    ("claude_embedded", "waiting_for_authorization", {"effects": [{"status": "waiting_for_authorization",
        "operation_id": "774a440d-fba4-466d-a767-ced4d8d978b0", "tool_call_id": "synthetic-call",
        "tool_name": "file_create", "effect_policy": "non_idempotent", "arguments": {},
        "result": {"authorization_request_id": "f57e3d95-8ea5-4db4-b744-4e18a8d1bcb1",
                   "sealed_continuation": "sealed-synthetic"}}]}, "reconcile"),
])
def test_native_driver_verdict_matches_the_transition_contract(driver, status, data, expected):
    data = {"format": "galaris.claude-effects/v1", **data} if driver == "claude_embedded" else data
    runtime = "pending:synthetic" if driver == "hermes" else "0" * 64
    raw = {"driver_code": driver, "runtime_run_id": runtime, "status": status, "data": data}
    native = _native_checkpoint(raw)
    checkpoint = AgentRunCheckpoint(driver_code=driver, runtime_run_id=runtime, status=status, data=data)
    assert native["assessment"] == checkpoints.assess_checkpoint(checkpoint).model_dump(mode="json")
    assert native["assessment"]["state"] == expected
    if driver == "openai_messages":
        assert native["retry"] == {"decision": "archive" if data["version"] == 1 and data["version"] is not True else "invalid"}


def test_native_recovery_does_not_conflate_foreign_policy_and_invalid_envelope():
    raw = {"driver_code": "custom-driver", "runtime_run_id": "opaque-id", "status": "running", "data": {"resume_safe": True}}
    assert _native_checkpoint(raw) == {"assessment": None, "retry": None}
    bad = _native_checkpoint({**raw, "schema_version": 2})
    assert bad["assessment"]["state"] == "unsafe" and bad["retry"] == {"decision": "invalid"}


def test_amendment_preserves_effect_evidence_but_discards_old_reasoning():
    data = {"version": 3, "resume_safe": True, "effects": [{"status": "completed", "tool_name": "send"}],
            "message_history": [{"text": "old objective"}]}
    checkpoint = AgentRunCheckpoint(driver_code="internal", runtime_run_id="r", status="interrupted", data=data,
                                    result=ExecutionResult(prompt="old", result="old"))
    rebased = InternalCheckpointPolicy().rebase(checkpoint)
    assert rebased is not None
    assert rebased.data["effects"] == data["effects"]
    assert not rebased.data["message_history"]
    assert rebased.result is None
    assert checkpoint.data["message_history"]


def test_remote_history_cannot_be_rebased_without_driver_support(monkeypatch):
    from bridge.hermes.checkpoint_policy import HermesCheckpointPolicy
    monkeypatch.setattr(checkpoints, "checkpoint_policy", lambda _: HermesCheckpointPolicy())
    with pytest.raises(HarnessCheckpointError):
        checkpoints.rebase_checkpoint(AgentRunCheckpoint(driver_code="remote", runtime_run_id="r", status="running"))


@pytest.mark.parametrize("scenario,active,allowed", [
    ("new", False, True), ("new", True, False),
    ("admitted", False, False), ("admitted", True, False),
    ("safe", False, True), ("safe", True, True),
    ("unsafe", False, False), ("unsafe", True, False),
    ("remote", False, False), ("remote", True, False),
    ("corrupt", False, False), ("mismatch", True, False),
])
def test_amendment_admission_preserves_execution_evidence(scenario, active, allowed):
    from app.agent import objective_amendment_blocker

    data = {}
    if scenario == "admitted":
        data["_agent_run_identity"] = {"driver_code": "hermes", "request_run_id": "admitted-run"}
    elif scenario != "new":
        data["_agent_run_checkpoint"] = {
            "driver_code": "hermes" if scenario == "remote" else "internal",
            "runtime_run_id": "synthetic-run", "status": "running",
            "data": {"version": 4, "resume_safe": True,
                "message_history": [{"text": "Keep original context"}],
                "effects": [{"status": "started" if scenario == "unsafe" else "completed"}]},
        }
        if scenario == "corrupt":
            data["_agent_run_checkpoint"] = {"receipt": "incomplete"}
        if scenario == "mismatch":
            data["_agent_run_identity"] = {"driver_code": "hermes"}
    original = deepcopy(data)
    assert (objective_amendment_blocker(data, execution_active=active) is None) is allowed
    assert data == original


@pytest.mark.parametrize("payload", ["corrupt", {}, {"driver_code": "internal"}, {"schema_version": 99}])
def test_corrupt_checkpoint_never_becomes_a_fresh_run(payload):
    from app.agent import facade
    task = SimpleNamespace(data={facade.RUN_CHECKPOINT_DATA_KEY: payload})
    assert not facade.has_resumable_run_checkpoint(task)
    assert facade.checkpoint_blocks_new_effects(task)
    with pytest.raises(HarnessCheckpointError):
        facade._read_run_checkpoint(task.data)
    with pytest.raises(HarnessCheckpointError):
        facade.prepare_run_retry(task.data)


@pytest.mark.parametrize("retry,checkpoint_safe,expected", [
    ("never", True, False), ("reconcile", False, False), ("reconcile", True, True), ("safe", False, True),
])
def test_structured_failure_governs_retry_even_without_visible_tool_calls(retry, checkpoint_safe, expected, monkeypatch):
    import app.agent
    monkeypatch.setattr(app.agent, "has_resumable_run_checkpoint", lambda _: checkpoint_safe)
    result = ExecutionResult(prompt="", result="failed", success=False,
        failure=HarnessFailure(code="unavailable", message="Lost remote reply", retry=retry))
    task = SimpleNamespace(data={}, get_execution_result=lambda: result)
    assert scheduler._retry_is_safe(task, TaskStatus.DISPATCH) is expected
