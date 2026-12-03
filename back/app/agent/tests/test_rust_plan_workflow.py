"""Qualify PLAN with the Rust task driver and a synthetic Responses server."""

import asyncio
import builtins
from datetime import datetime, timedelta, timezone
from importlib.util import resolve_name
import json
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import func, select, update

from app.agent import SCOPE_KEY, HarnessExecutionError, admitted_scope, executor_service, planner_service, planner_state, registry
from app.agent import observers
from app.agent.contracts import (
    LEGACY_LOCAL_READ_TASK_ADMISSION, LEGACY_TASK_CATALOGUE_TRACE_KEY, LEGACY_TASK_SKILL_TRACE_KEY,
    AgentTaskDraft, ExecutionResult, TaskMessage, TaskPhase,
)
from app.agent.facade import build_run_request
from app.agent.models import Agent, Title
from app.agent.task_port import task_port
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_effects, rust_task_loop
from app.harness.skills import LEGACY_GALARIS_READ, read_skill_resource, skill_guide_instructions
from app.llm import LlmProfile, inference_lifecycle, model_usages, profile_service
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import read_inference
from app.llm.models import LLMCall, LLMInferenceAttempt
from app.llm.provider_models import LLM, LLMProvider
from app.llm.purposes import LLMCallPurpose
from app.services import list_available_connection_functions, sync_integrated_service_connections
from app.services.facade import local_task_read_names
from app.services.models import TaskMcpReceipt
from app.skill import skill_service, storage
from app.task import native_plan, scheduler, task_service
from app.task.models import Task, TaskAttempt, TaskStatus
from core.database import get_db_session
from core.util import get_encryption_service
from core.user import UserModel
from tests.conftest import chat_completions_sse, responses_sse


async def _run_scheduled_phase(task_id: UUID) -> None:
    claim = await scheduler._claim_specific(task_id, priority=0)
    assert claim is not None, "A ready Task must be claimable under a fresh lease."
    await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])


@pytest.mark.asyncio
@pytest.mark.parametrize("fence", ["parked", "expired"])
async def test_initial_plan_cannot_be_written_by_a_parked_or_expired_attempt(inference_db, fence):
    db = inference_db
    lease = uuid4()
    task = Task(
        label="Synthetic PLAN lease fence", objective="<p>Count two fictional entries.</p>",
        status=TaskStatus.PLAN, paused=fence == "parked", lease_token=lease,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=-1 if fence == "expired" else 1),
        attempt_count=1, data={"synthetic_plan_metadata": "retained"},
    )
    db.add(task)
    await db.flush()
    db.add(TaskAttempt(
        task_id=task.id, attempt_number=1, phase="PLAN", status="CLAIMED",
        worker_id="synthetic", lease_token=lease,
    ))
    await db.commit()
    revision = task.revision

    outcome = await native_plan.install(
        task.id, lease, revision, task.objective, task.cost, 0.1,
        {"steps": [{"label": "Count", "objective": task.objective}], "cursor": 0}, {},
    )
    assert outcome == "stale"
    await db.refresh(task)
    assert task.plan is None and task.cost == 0.0 and task.revision == revision
    assert task.data == {"synthetic_plan_metadata": "retained"}


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["new-child", "terminal-evidence", "root-workset"])
async def test_root_plan_finalization_requires_exact_child_set_and_scope(inference_db, change):
    db = inference_db
    now = datetime.now(timezone.utc)
    lease = uuid4()
    step = {"label": "Synthetic leaf", "objective": "<p>Verify the fictional source.</p>"}
    root = Task(id=uuid4(), label="Synthetic completed PLAN", objective=step["objective"], status=TaskStatus.PLAN,
                lease_token=lease, lease_expires_at=now + timedelta(minutes=1), plan={"steps": [step], "cursor": 1},
                data={"working_set": {"resources": []}}, cost=0.1)
    db.add(root)
    await db.flush()
    leaf = Task(label=step["label"], parent_id=root.id, status=TaskStatus.SUCCESS, data={"plan_step": 0},
                feedback="Verified result", cost=0.3)
    leaf.set_execution_result(ExecutionResult(prompt="", result="Verified result", success=True, cost=0.3))
    db.add_all([leaf, TaskAttempt(task_id=root.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                  lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    outcome = ExecutionResult(prompt=root.objective, result="Verified synthetic synthesis", success=True,
                              cost=0.4, metadata={"child_task_ids": [str(leaf.id)]})
    request = native_plan.plan_success_request(
        root, lease, [(0, leaf)], outcome.model_dump(mode="json"), cost=0.5, child_cost=0.3, feedback=outcome.result)
    assert request is not None
    if change == "new-child":
        db.add(Task(label="Late synthetic child", parent_id=root.id, status=TaskStatus.DISPATCH, data={"plan_step": 1}))
    elif change == "terminal-evidence":
        await db.execute(update(Task).where(Task.id == leaf.id).values(feedback="Different completed evidence"))
    else:
        await db.execute(update(Task).where(Task.id == root.id).values(data={"working_set": {"resources": [
            {"reference": "data://00000000-0000-0000-0000-000000000001"},
        ]}}))
    await db.commit()

    assert await native_plan.finalize_plan_success(request) == "stale"
    await db.refresh(root)
    assert root.status == TaskStatus.PLAN and root.lease_token == lease
    assert root.plan == request["original_plan"] and root.cost == 0.1 and root.get_execution_result() is None


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["changed-predecessor", "successor-user-hold", "changed-root-scope"])
async def test_adjacent_plan_leaf_rejects_changed_predecessor_or_authority(inference_db, change):
    db = inference_db
    now = datetime.now(timezone.utc)
    lease = uuid4()
    steps = [{"label": "Collect evidence"}, {"label": "Verify evidence"}]
    root = Task(id=uuid4(), label="Synthetic adjacent PLAN", status=TaskStatus.PLAN, lease_token=lease,
                lease_expires_at=now + timedelta(minutes=1), plan={"steps": steps, "cursor": 0})
    db.add(root)
    await db.flush()
    previous = Task(parent_id=root.id, label=steps[0]["label"], status=TaskStatus.SUCCESS,
                    data={"plan_step": 0}, feedback="Verified result")
    previous.set_execution_result(ExecutionResult(prompt="", result="Verified result", success=True))
    child = Task(parent_id=root.id, label=steps[1]["label"], status=TaskStatus.DISPATCH, paused=True,
                 data={"plan_step": 1, "pause_reasons": ["plan", "approval"], "synthetic_scope": "unchanged"})
    db.add_all([previous, child, TaskAttempt(task_id=root.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                             lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    context = {"language": "en", "plan_mission": None, "plan_root_steps": steps, "plan_path": [1],
               "plan_results": "Verified result", "plan_context": "Verify the synthetic prior result"}
    request = native_plan.advance_plan_leaf_request(root, child, lease, [(0, previous)], 1, context)
    assert request is not None
    if change == "changed-predecessor":
        await db.execute(update(Task).where(Task.id == previous.id).values(feedback="Different completed evidence"))
    elif change == "successor-user-hold":
        await db.execute(update(Task).where(Task.id == child.id).values(
            data={**child.data, "pause_reasons": ["plan", "approval", "user"]}))
    else:
        await db.execute(update(Task).where(Task.id == root.id).values(data={"synthetic_plan_authority": "replaced"}))
    await db.commit()

    assert await native_plan.advance_plan_leaf(request) == "stale"
    await db.refresh(root)
    await db.refresh(child)
    assert root.plan == request["original_plan"] and not root.paused and root.lease_token == lease
    assert child.paused and child.lease_token is None and "plan_context" not in child.data
    assert child.data["synthetic_scope"] == "unchanged"


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["changed-blocker", "leased-suffix", "changed-root-authority"])
async def test_blocked_plan_splice_rejects_changed_generation(inference_db, change):
    db = inference_db
    now = datetime.now(timezone.utc)
    lease, task_id, blocked_id = uuid4(), uuid4(), uuid4()
    steps = [{"label": "Read original register"}, {"label": "Count remaining entries"}]
    recovery_state = {"status": "planning", "blocked_task_id": str(blocked_id), "reason": "BLOCKED: No entries"}
    root = Task(id=task_id, label="Synthetic plan recovery", status=TaskStatus.PLAN, lease_token=lease,
                lease_expires_at=now + timedelta(minutes=1), plan={"steps": steps, "cursor": 0},
                data={"blocked_recovery": recovery_state})
    db.add(root)
    await db.flush()
    blocked = Task(id=blocked_id, parent_id=root.id, label=steps[0]["label"], status=TaskStatus.SUCCESS,
                   feedback="BLOCKED: No entries", data={"plan_step": 0})
    blocked.set_execution_result(ExecutionResult(prompt="", result="BLOCKED: No entries", success=True))
    waiting = Task(parent_id=root.id, label=steps[1]["label"], status=TaskStatus.DISPATCH, paused=True,
                   data={"plan_step": 1, "pause_reasons": ["plan", "approval"]})
    db.add_all([blocked, waiting, TaskAttempt(task_id=root.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                             lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    request = native_plan.blocked_plan_recovery_request(root, blocked, lease, [(1, waiting)],
        inserted={"label": "Read alternate fictional register"}, rationale="Known synthetic alternative", cost=0.1)
    assert request is not None
    if change == "changed-blocker":
        await db.execute(update(Task).where(Task.id == blocked.id).values(feedback="Different completed evidence"))
    elif change == "leased-suffix":
        await db.execute(update(Task).where(Task.id == waiting.id).values(lease_token=uuid4()))
    else:
        await db.execute(update(Task).where(Task.id == root.id).values(
            data={**root.data, "synthetic_scope": "replaced"}))
    await db.commit()

    assert await native_plan.splice_blocked_plan_recovery(request) == "stale"
    await db.refresh(root)
    await db.refresh(blocked)
    await db.refresh(waiting)
    assert root.plan == request["original_plan"] and root.data["blocked_recovery"] == recovery_state and root.cost == 0.0
    assert "plan_blocked_recovered" not in blocked.data
    assert waiting.data["plan_step"] == 1 and task_service.pause_reasons(waiting) == ["plan", "approval"]


@pytest.mark.asyncio
async def test_materialize_leased_collection_wave_reuses_prior_child_and_keeps_stable_identity(inference_db):
    db = inference_db
    lease = uuid4()
    now = datetime.now(timezone.utc)
    parent = Task(label="Synthetic collection", status=TaskStatus.PLAN, lease_token=lease,
                  lease_expires_at=now + timedelta(minutes=1), attempt_count=1,
                  plan={"steps": [{"label": "Previous"}, {"label": "New item"}], "cursor": 1,
                        "collection": {"synthetic": True}})
    db.add(parent)
    await db.flush()
    existing = Task(label="Previous", status=TaskStatus.SUCCESS,
                    parent_id=parent.id, data={"plan_step": 0}, cost=0.1)
    db.add_all([existing, TaskAttempt(task_id=parent.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                     lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    key = f"collection:{parent.id}:item:fixture-key"
    draft = AgentTaskDraft(label="New item", objective="<p>Verify the new item.</p>",
                           status=TaskPhase.DISPATCH, parent_id=parent.id, paused=True,
                           data={"plan_step": 1, "pause_reasons": [task_service.PAUSE_PLAN]},
                           idempotency_key=key)

    children = await task_port.materialize_plan_children(parent, [draft])

    assert children is not None
    previous, received = children
    assert previous.id == existing.id and previous.cost == 0.1 and previous.status == TaskStatus.SUCCESS
    assert received.id == task_service.submission_identity(parent.agent_id, key)
    assert received.paused and received.status == TaskStatus.DISPATCH
    assert [task.id for task in await task_service.get_children(parent.id)] == [previous.id, received.id]


@pytest.mark.asyncio
@pytest.mark.parametrize("fence", ["changed-ancestor-generation", "wrong-current-slot", "leased-group"])
async def test_descendant_materialization_rechecks_exact_unleased_group(inference_db, fence):
    from app.task.schemas import TaskCreate

    db = inference_db
    now = datetime.now(timezone.utc)
    lease = uuid4()
    leaf_step = {"label": "Synthetic leaf", "objective": "<p>Verify the source.</p>"}
    group_step = {"label": "Synthetic group", "steps": [leaf_step]}
    root = Task(id=uuid4(), label="Synthetic root", status=TaskStatus.PLAN, lease_token=lease,
                lease_expires_at=now + timedelta(minutes=1), plan={"steps": [group_step], "cursor": 0}, attempt_count=1)
    db.add(root)
    await db.flush()
    group = Task(label="Synthetic group", status=TaskStatus.PLAN, paused=True, parent_id=root.id,
                 data={"plan_step": 0, "pause_reasons": ["plan"]}, plan={"steps": [leaf_step], "cursor": 0})
    db.add_all([group, TaskAttempt(task_id=root.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                   lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    candidate = await task_service.prepare_creation(TaskCreate(
        label=leaf_step["label"], objective=leaf_step["objective"], status=TaskStatus.DISPATCH,
        paused=True, parent_id=group.id, data={"plan_step": 0, "pause_reasons": ["plan"]},
    ), identity=task_service.plan_descendant_identity(group.agent_id, group.id, 0))
    anchor = native_plan.PreparedMaterializationAnchor(id=root.id, revision=root.revision, step=0,
        scope=None, step_snapshot=group_step)
    request = native_plan.materialization_request(group.id, group.revision, lease, None, [candidate], anchor=anchor)
    assert request is not None
    if fence == "changed-ancestor-generation":
        await db.execute(update(Task).where(Task.id == root.id).values(
            plan={"steps": [{**group_step, "label": "Replacement generation"}], "cursor": 0}))
    elif fence == "wrong-current-slot":
        await db.execute(update(Task).where(Task.id == group.id).values(data={**group.data, "plan_step": 1}))
    else:
        await db.execute(update(Task).where(Task.id == group.id).values(lease_token=uuid4()))
    await db.commit()

    result = await native_plan.materialize_children(request)

    assert result.state == "stale" and result.children == [] and result.created == []
    assert await task_service.get_children(group.id) == []


@pytest.mark.asyncio
@pytest.mark.parametrize(("recursive", "fence"), [
    (False, "changed-group-step"), (False, "wrong-leaf-parent"), (False, "leaf-already-leased"),
    (True, "changed-group-step"), (True, "wrong-leaf-parent"), (True, "leaf-already-leased"),
    (True, "inner-group-already-leased"),
], ids=["changed-group-step", "wrong-leaf-parent", "leaf-already-leased", "deep-changed-group-step",
        "deep-wrong-leaf-parent", "deep-leaf-already-leased", "inner-group-already-leased"])
async def test_initial_group_bootstrap_revalidates_exact_branch_under_lease(inference_db, recursive, fence):
    db = inference_db
    now = datetime.now(timezone.utc)
    lease = uuid4()
    step = {"label": "Synthetic leaf", "objective": "<p>Verify the source.</p>"}
    first_step = {"label": "Synthetic inner branch", "steps": [step]} if recursive else step
    root_step = {"label": "Synthetic branch", "steps": [first_step]}
    root = Task(id=uuid4(), label="Synthetic root", status=TaskStatus.PLAN, lease_token=lease,
                lease_expires_at=now + timedelta(minutes=1), plan={"steps": [root_step], "cursor": 0}, attempt_count=1)
    db.add(root)
    await db.flush()
    group = Task(id=uuid4(), label="Synthetic branch", status=TaskStatus.PLAN, paused=True, parent_id=root.id,
                 data={"plan_step": 0, "pause_reasons": ["plan"]}, plan={"steps": [first_step], "cursor": 0})
    db.add(group)
    await db.flush()
    inner = Task(id=uuid4(), label="Synthetic inner branch", status=TaskStatus.PLAN, paused=True,
                 parent_id=group.id, data={"plan_step": 0, "pause_reasons": ["plan"]},
                 plan={"steps": [step], "cursor": 0}) if recursive else None
    if inner is not None:
        db.add(inner)
        await db.flush()
    leaf_parent = inner or group
    leaf = Task(label="Synthetic leaf", status=TaskStatus.DISPATCH, parent_id=leaf_parent.id, paused=True,
                data={"plan_step": 0, "pause_reasons": ["plan"]})
    db.add_all([leaf, TaskAttempt(task_id=root.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                 lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    context = {"language": "en", "plan_mission": None, "plan_root_steps": [root_step],
               "plan_path": [0], "plan_results": None, "plan_context": None}
    prepared = native_plan.PreparedSubgroup(inner, step, {**context, "plan_path": [0, 0]}) if inner is not None else None
    request = native_plan.group_bootstrap_request(root, lease, group, leaf, 0, root_step, first_step,
        context, {**context, "plan_path": [0, 0, 0] if recursive else [0, 0]}, subgroup=prepared)
    assert request is not None
    if fence == "changed-group-step":
        await db.execute(update(Task).where(Task.id == leaf_parent.id).values(
            plan={"steps": [{**step, "label": "Replacement generation"}], "cursor": 0}))
    elif fence == "wrong-leaf-parent":
        await db.execute(update(Task).where(Task.id == leaf.id).values(parent_id=root.id))
    elif fence == "leaf-already-leased":
        await db.execute(update(Task).where(Task.id == leaf.id).values(lease_token=uuid4()))
    else:
        assert inner is not None
        await db.execute(update(Task).where(Task.id == inner.id).values(lease_token=uuid4()))
    await db.commit()

    assert await native_plan.activate_initial_group(request) == "stale"

    for row in (root, group, leaf):
        await db.refresh(row)
        assert row.revision == 1 and "plan_context" not in (row.data or {})
    assert not root.paused and group.paused and leaf.paused
    if inner is not None:
        await db.refresh(inner)
        assert inner.paused and inner.revision == 1 and "plan_context" not in inner.data


@pytest.mark.asyncio
@pytest.mark.parametrize(("environment", "scenario"), [
    ("dev", None), ("prod", None), ("prod", "decomposition"), ("prod", "synthesis"),
    ("prod", "rejected-decomposition"), ("prod", "changed-planner-model"),
    ("prod", "lost-plan-install-ack"),
    ("prod", "lost-leaf-ack"), ("prod", "leaf-non-plan-hold"),
    ("prod", "lost-child-batch-ack"), ("prod", "child-batch-abort"), ("prod", "lost-initial-group-ack"),
    ("prod", "lost-recursive-branch-ack"),
    ("prod", "lost-descendant-batch-ack"), ("prod", "descendant-batch-abort"),
    ("prod", "lost-root-finalization-ack"),
    ("prod", "lost-leaf-advance-ack"), ("prod", "resume-leaf-cursor"), ("prod", "leaf-advance-other-hold"),
    ("prod", "lost-blocked-recovery-ack"),
    ("prod", "internal-ordinary-leaves"), ("prod", "internal-release-replay"), ("prod", "internal-provider-replay"),
    ("prod", "internal-high-leaf"),
    ("prod", "internal-groq-leaves"), ("prod", "internal-groq-provider-replay"), ("prod", "internal-groq-whole-plan"),
    ("prod", "internal-deepseek-plan-replay"),
    ("prod", "internal-gemini-skill-plan-replay"),
    ("prod", "internal-gemini-skill-read-replay"), ("prod", "internal-gemini-skill-read-service-revoked"),
    ("prod", "internal-skill-provider-replay"), ("prod", "internal-skill-revoked"),
    ("prod", "internal-skill-read-replay"), ("prod", "internal-skill-read-service-revoked"),
    ("prod", "internal-skill-read-task-revoked"), ("prod", "internal-skill-read-extra-catalogue"),
    ("prod", "internal-skill-read-full-catalogue"), ("prod", "internal-skill-read-full-catalogue-revoked"),
    ("prod", "historical-hosted-plan"), ("prod", "historical-hosted-recovery"),
], ids=["dev", "prod", "resume-decomposition", "resume-synthesis",
        "retry-rejected-decomposition", "changed-planner-model", "lost-plan-install-ack",
        "lost-leaf-ack", "leaf-non-plan-hold", "lost-child-batch-ack", "child-batch-abort", "lost-initial-group-ack",
        "lost-recursive-branch-ack", "lost-descendant-batch-ack", "descendant-batch-abort",
        "lost-root-finalization-ack", "lost-leaf-advance-ack", "resume-leaf-cursor", "leaf-advance-other-hold",
        "lost-blocked-recovery-ack", "internal-ordinary-leaves", "internal-release-replay", "internal-provider-replay",
        "internal-high-leaf",
        "internal-groq-leaves", "internal-groq-provider-replay", "internal-groq-whole-plan",
        "internal-deepseek-plan-replay",
        "internal-gemini-skill-plan-replay",
        "internal-gemini-skill-read-replay", "internal-gemini-skill-read-service-revoked",
        "internal-skill-provider-replay", "internal-skill-revoked",
        "internal-skill-read-replay", "internal-skill-read-service-revoked", "internal-skill-read-task-revoked",
        "internal-skill-read-extra-catalogue", "internal-skill-read-full-catalogue",
        "internal-skill-read-full-catalogue-revoked", "historical-hosted-plan", "historical-hosted-recovery"])
async def test_rust_plan_runs_children_and_synthesizes_without_sdk(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, environment, scenario,
):
    db = inference_db
    read_leaves = scenario is not None and scenario.startswith(("internal-skill-read-", "internal-gemini-skill-read-"))
    revoked = scenario is not None and scenario.endswith("-revoked")
    full_reads = scenario in {"internal-skill-read-full-catalogue", "internal-skill-read-full-catalogue-revoked"}
    plan_read_names = sorted({
        "agent_get", "agent_list", "dataset_query", "document_chart", "document_revision_compare",
        "document_revision_list", "document_sharing", "task_get", "team_list", "team_members",
    }) if full_reads else ["task_get"]
    gemini_skill_plan = scenario is not None and scenario.startswith("internal-gemini-skill-")
    skill_leaves = read_leaves or gemini_skill_plan or scenario in {"internal-skill-provider-replay", "internal-skill-revoked"}
    groq_planner = scenario == "internal-groq-whole-plan"
    groq_leaves = groq_planner or scenario in {"internal-groq-leaves", "internal-groq-provider-replay"}
    deepseek_plan = scenario == "internal-deepseek-plan-replay"
    internal_high_leaf = scenario == "internal-high-leaf"
    replay_leaf = deepseek_plan or scenario in {"internal-provider-replay", "internal-groq-provider-replay"} or skill_leaves
    internal_leaves = (replay_leaf or groq_leaves or internal_high_leaf
                       or scenario in {"internal-ordinary-leaves", "internal-release-replay"})
    loses_release_ack = scenario in {"lost-leaf-ack", "internal-release-replay"}
    if skill_leaves:
        assert not rust_driver.settings.is_dev
    else:
        monkeypatch.setattr(rust_driver.settings, "APP_ENV", environment)
    if environment == "dev":
        # Previous dev images register the contribution only at import time.
        monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    else:
        assert registry.get_driver_spec(rust_driver.RUST_HARNESS.code) is rust_driver.RUST_HARNESS
    monkeypatch.setattr(planner_state, "_python_action", lambda _state: pytest.fail(
        "The Rust Planner must decide the next action.",
    ))
    if scenario == "rejected-decomposition":
        # Exercise the explicit retry command after the scheduler exhausts its
        # automatic attempts, without waiting for a real backoff.
        monkeypatch.setattr(planner_service.runtime_settings, "TASK_ACTION_MAX_ATTEMPTS", 1)
    if scenario in {"lost-plan-install-ack", "child-batch-abort", "descendant-batch-abort"}:
        monkeypatch.setattr(planner_service.runtime_settings, "TASK_ACTION_RETRY_BASE_SECONDS", 0.1)

    planner_code = "deepseek" if deepseek_plan else "openai-api"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == planner_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic PLAN provider", catalog_code=planner_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-plan-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"synthetic-plan-{uuid4().hex}",
                llm_name="deepseek-v4-pro" if deepseek_plan else "gpt-4.1" if skill_leaves else "gpt-4o-mini",
                label="Synthetic PLAN model", context_length=32_768,
                cost_per_input_token=1.0, cost_per_output_token=1.0)
    owner = UserModel(email="rust-plan-owner@example.test", hashed_password="unused")
    title = Title(label="Synthetic PLAN role", gender="X")
    db.add_all([model, owner, title])
    await db.flush()
    executor_model = model
    planner_model = model
    if internal_high_leaf:
        planner_model = LLM(provider=provider, code=f"synthetic-plan-high-{uuid4().hex}",
                            llm_name="gpt-4.1-mini", label="Synthetic high-effort PLAN model",
                            context_length=32_768, cost_per_input_token=1.0, cost_per_output_token=1.0)
        db.add(planner_model)
        await db.flush()
    if groq_leaves or gemini_skill_plan:
        executor_code = "gemini" if gemini_skill_plan else "groq"
        base_path = "/v1beta/openai" if gemini_skill_plan else "/openai/v1"
        executor = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == executor_code))
        if executor is None:
            executor = LLMProvider(name=f"Synthetic {executor_code} PLAN executor", catalog_code=executor_code)
            db.add(executor)
        executor.base_url = f"http://127.0.0.1:{unused_tcp_port}{base_path}"
        executor.api_key = get_encryption_service().encrypt(f"synthetic-plan-{executor_code}-key")
        executor.is_active = True
        executor_model = LLM(provider=executor, code=f"synthetic-plan-{executor_code}-{uuid4().hex}",
                             llm_name="gemini-2.5-flash" if gemini_skill_plan else "openai/gpt-oss-20b",
                             label="Synthetic PLAN executor",
                             context_length=32_768, cost_per_input_token=1.0, cost_per_output_token=1.0)
        db.add(executor_model)
        await db.flush()
    profile = LlmProfile(label="Synthetic PLAN profile", text_standard_llm_id=executor_model.id,
                         text_standard_reasoning_effort=("none" if deepseek_plan else "low"
                                                        if groq_leaves or gemini_skill_plan else None),
                         text_high_llm_id=executor_model.id if groq_planner else planner_model.id,
                         text_high_reasoning_effort="none" if deepseek_plan else "low" if groq_planner else None)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"rust-plan-{uuid4().hex}", first_name="Synthetic", last_name="Planner",
                  user_id=owner.id, title_id=title.id, profile_id=profile.id,
                  agent_driver="internal" if internal_leaves else rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    task_connection = None
    revision_connection = None
    chart_connection = None
    if internal_leaves:
        # Leave the mandatory connections present. Use their actual operator
        # policy to qualify a text-only legacy catalogue.
        connection_ids = list(await db.scalars(select(Connection.id).where(
            Connection.agent_id == agent.id, Connection.active.is_(True),
        )))
        for connection_id in connection_ids:
            inventory = await list_available_connection_functions(connection_id)
            for entry in inventory["functions"]:
                if entry["source"] == "native" and entry["name"] == "document_revision_list":
                    revision_connection = connection_id
                if read_leaves and entry["source"] == "native" and entry["name"] in plan_read_names:
                    if full_reads:
                        await set_connection_function_state(connection_id, entry["name"], "enabled", commit=False)
                    if entry["name"] == "task_get":
                        assert entry["effective"] and task_connection is None
                        task_connection = connection_id
                    if entry["name"] == "document_chart":
                        chart_connection = connection_id
                elif entry["source"] == "native" and entry["effective"]:
                    await set_connection_function_state(connection_id, entry["name"], "disabled", commit=False)
    skill = await skill_service.get_by_code("galaris")
    if skill_leaves:
        assert skill.global_enabled and storage.runtime_loading("galaris") == "deferred"
        assert await skill_service.get_assigned_codes(agent.id) == ["galaris"]
    else:
        await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    read_target = None
    if read_leaves:
        assert task_connection is not None
        read_target = Task(label="Synthetic Alpha source", objective="<p>Read the fictional Alpha source.</p>",
                           status=TaskStatus.SUCCESS, agent=agent, requester_user_id=owner.id)
        db.add(read_target)
    root = Task(label="Verify two fictional datasets",
                objective="<p>Independently count Alpha and Beta entries and combine the results.</p>",
                status=TaskStatus.CREATE, forced_route="PLAN", agent=agent, requester_user_id=owner.id,
                data={"synthetic_plan_metadata": "retained"})
    if scenario == "lost-root-finalization-ack":
        # PostgreSQL renders this JSONB number as a decimal, while the
        # application frame uses an exponent. The snapshot is identical.
        root.data = {**root.data, "synthetic_numeric_checkpoint": 0.000001}
    recursive = scenario == "lost-recursive-branch-ack"
    descendant_batch = scenario in {"lost-descendant-batch-ack", "descendant-batch-abort"}
    historical_planner = scenario in {"historical-hosted-plan", "historical-hosted-recovery"}
    blocked_recovery = scenario in {"lost-blocked-recovery-ack", "historical-hosted-recovery"}
    nested = scenario == "lost-initial-group-ack" or recursive or descendant_batch
    inherited_scope = None
    if scenario == "lost-child-batch-ack" or nested or blocked_recovery:
        root.id = uuid4()
        inherited_scope = admitted_scope(root.id, root.objective).model_dump(mode="json")
        root.data = {**root.data, SCOPE_KEY: inherited_scope}
        root.messages = [TaskMessage(external_message_id="fictional-previous", text="Use a verified total.")]
    db.add(root)
    await db.commit()
    task_id = root.id
    target_uri = f"galaris://task/{read_target.id}" if read_target is not None else None
    old_admissions: dict[UUID, StructuredInferenceRequest] = {}
    if historical_planner:
        create = inference_lifecycle.create

        async def create_legacy(request, **kwargs):
            if (isinstance(request, StructuredInferenceRequest) and request.task_id == task_id
                    and request.purpose in {
                        LLMCallPurpose.AGENT_PLANNING, LLMCallPurpose.AGENT_PLANNING_RECOVERY,
                        LLMCallPurpose.AGENT_SYNTHESIS,
                    }):
                assert request.rust_planner and (request.rust_generic_output or request.rust_structured_wire)
                request = request.model_copy(update={"rust_generic_output": False, "rust_structured_wire": False})
                identity = await create(request, **kwargs)
                old_admissions[identity] = request
                return identity
            return await create(request, **kwargs)

        monkeypatch.setattr(inference_lifecycle, "create", create_legacy)

    planner_output = {
        "brief": {"objective": root.objective},
        "steps": [
            {"label": "Count Alpha", "objective": "<p>Count the fictional Alpha entries.</p>", "effort": "standard"},
            {"label": "Count Beta", "objective": "<p>Count the fictional Beta entries.</p>", "effort": "high"},
        ],
    }
    if internal_leaves and not internal_high_leaf:
        planner_output["steps"][1]["effort"] = "standard"
    if groq_planner:
        planner_output["steps"][0]["objective"] = "<p>Count entries in the fictional alpha_v2 register.</p>"
    if skill_leaves:
        planner_output["steps"][0]["objective"] = (
            "<p>Consult the Galaris Long-term memory guide and verify the fictional Alpha entries.</p>"
        )
    if read_leaves:
        planner_output["steps"][0]["objective"] += f"<p>Read {target_uri}.</p>"
        for step in planner_output["steps"]:
            # Compare the selected set with the canonical catalogue without
            # replacing the explicitly ordered planned step.
            step["tools"] = list(reversed(plan_read_names)) if full_reads else plan_read_names
    if inherited_scope is not None:
        for step in planner_output["steps"]:
            step["requirement_ids"] = ["demand"]
    if nested:
        first = planner_output["steps"][0]
        if recursive:
            first = {"label": "Count Alpha scope", "objective": "<p>Check fictional Alpha sources.</p>",
                     "steps": [first], "requirement_ids": ["demand"]}
        planner_output["steps"][0] = {
            "label": "Count Alpha branch", "objective": "<p>Verify the fictional Alpha entries.</p>",
            "steps": [first], "requirement_ids": ["demand"],
        }
        if descendant_batch:
            planner_output["steps"][0]["steps"].append({
                "label": "Check Alpha", "objective": "<p>Independently verify the fictional Alpha total.</p>",
                "requirement_ids": ["demand"],
            })
    results = ["<p>Alpha has 3 fictional entries.</p>", "<p>Beta has 5 fictional entries.</p>"]
    synthesis = "<p>The verified total is 8 fictional entries.</p>"
    text_outputs = [*([results[0]] * (2 if recursive else int(nested))), *results, synthesis]
    if descendant_batch:
        text_outputs.insert(1, "<p>Alpha count independently checked.</p>")
    blocker_text = "BLOCKED: The first fictional source has no Alpha records."
    recovery_step = {"label": "Recover alternate Alpha entries", "objective": "<p>Use the alternate fictional register.</p>",
                     "requirement_ids": ["demand"]}
    if blocked_recovery:
        text_outputs.insert(0, blocker_text)
    sent = []
    text_requests = 0
    skill_section = "Long-term memory"
    skill_guide = (
        skill_guide_instructions("galaris", storage.read_text("galaris", "SKILL.md"), LEGACY_GALARIS_READ)
        if skill_leaves else ""
    )
    skill_chapter = read_skill_resource("galaris", section=skill_section) if skill_leaves else ""
    read_leaf_end = 5 if full_reads else 4

    async def responses(request):
        nonlocal text_requests
        body = await request.json()
        index = len(sent)
        sent.append(body)
        if groq_planner or (groq_leaves and index in {1, 2}):
            assert request.path == "/openai/v1/responses"
            assert request.headers.get("Authorization") == "Bearer synthetic-plan-groq-key"
            assert body["model"] == "openai/gpt-oss-20b" and body["reasoning"] == {"effort": "low"}
            assert not ({"store", "include", "previous_response_id"} & body.keys())
            if index != 0:
                assert not body.get("tools")
        else:
            assert request.path == "/v1/responses"
            assert request.headers.get("Authorization") == "Bearer synthetic-plan-key"
            if deepseek_plan:
                assert index in {0, 3} and body["model"] == "deepseek-v4-pro"
                assert body["reasoning"] == {"effort": "none"} and "thinking" not in body
            if internal_high_leaf:
                assert body["model"] == ("gpt-4o-mini" if index == 1 else "gpt-4.1-mini")
        assert body["stream"] is True
        if any(tool.get("name") == "final_result" for tool in body.get("tools", [])):
            candidate = planner_output
            if scenario == "rejected-decomposition" and index == 0:
                # This is structurally valid but violates the live catalog.
                candidate = {**planner_output, "steps": [
                    {**planner_output["steps"][0], "tools": ["not_in_the_live_catalog"]},
                    planner_output["steps"][1],
                ]}
            if blocked_recovery and index == 2:
                candidate = {"outcome": "REPLAN", "rationale": "An alternate fictional register is available.",
                             "steps": [recovery_step]}
            output = {"type": "function_call", "id": f"plan-output-{index}", "status": "completed",
                      "call_id": f"plan-call-{index}", "name": "final_result", "arguments": json.dumps(candidate)}
        else:
            if skill_leaves and (index in {1, 2, 3} or (read_leaves and index in range(4, read_leaf_end + 2))):
                assert [tool["name"] for tool in body["tools"]] == (
                    ["load_capability", *plan_read_names] if read_leaves else ["load_capability"]
                )
                loader = body["tools"][0]
                assert loader["name"] == "load_capability" and loader["strict"] is True
                assert "capability:deferred_capabilities" in body["instructions"]
                additions = [item for item in body["input"] if item.get("type") == "additional_tools"]
                receipts = [item for item in body["input"] if item.get("type") == "function_call_output"]
                if index in {1, read_leaf_end + 1}:
                    assert not additions and not receipts
                else:
                    [addition] = additions
                    assert [item["name"] for item in addition["tools"]] == [LEGACY_GALARIS_READ]
                    assert receipts[0]["call_id"] == "plan-galaris-load"
                    assert json.loads(receipts[0]["output"]) == {"instructions": skill_guide}
                if 3 <= index <= read_leaf_end:
                    assert receipts[1]["call_id"] == "plan-galaris-read" and receipts[1]["output"] == skill_chapter
                if 4 <= index <= read_leaf_end:
                    assert receipts[2]["call_id"] == "plan-task-get"
                    saved_read = json.loads(receipts[2]["output"])
                    assert saved_read["resource_uri"] == target_uri and saved_read["label"] == "Synthetic Alpha source"
                if full_reads and index == 5:
                    assert receipts[3]["call_id"] == "plan-chart"
                    assert 'data-galaris-chart=' in json.loads(receipts[3]["output"])["html"]
            if skill_leaves and index in {1, 2}:
                name, call_id, arguments = (
                    ("load_capability", "plan-galaris-load", {"id": "galaris"}) if index == 1
                    else (LEGACY_GALARIS_READ, "plan-galaris-read", {"section": skill_section})
                )
                output = {"type": "function_call", "id": f"plan-skill-{index}", "status": "completed",
                          "call_id": call_id, "name": name, "arguments": json.dumps(arguments)}
            elif read_leaves and index == 3:
                output = {"type": "function_call", "id": "plan-local-read", "status": "completed",
                          "call_id": "plan-task-get", "name": "task_get",
                          "arguments": json.dumps({"task_id": target_uri})}
            elif full_reads and index == 4:
                output = {"type": "function_call", "id": "plan-chart-output", "status": "completed",
                          "call_id": "plan-chart", "name": "document_chart", "arguments": json.dumps({
                              "chart_type": "bar", "rows": [{"label": "Synthetic Alpha", "value": 3.0}],
                          })}
            else:
                content = text_outputs[text_requests] if text_requests < len(text_outputs) else synthesis
                text_requests += 1
                output = {"type": "message", "id": f"text-{index}", "role": "assistant", "status": "completed",
                          "content": [{"type": "output_text", "annotations": [], "text": content}]}
        wire = responses_sse({
            "id": f"synthetic-plan-response-{index}", "object": "response", "created_at": 1,
            "status": "completed", "model": body["model"], "output": [output],
            "usage": {"input_tokens": 15, "output_tokens": 5, "total_tokens": 20},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    async def leaf_chat(request):
        nonlocal text_requests
        body = await request.json()
        index = len(sent)
        sent.append(body)
        if gemini_skill_plan:
            second_leaf = read_leaf_end + 1 if read_leaves else 4
            assert index in range(1, second_leaf + 1)
            assert request.path == "/v1beta/openai/chat/completions"
            assert request.headers.get("Authorization") == "Bearer synthetic-plan-gemini-key"
            assert body["model"] == "gemini-2.5-flash" and body["reasoning_effort"] == "low" and body["stream"] is True
            names = [entry["function"]["name"] for entry in body["tools"]]
            assert names == ["load_capability", *(plan_read_names if read_leaves else []),
                             *([LEGACY_GALARIS_READ] if index not in {1, second_leaf} else [])]
            receipts = [item for item in body["messages"] if item.get("role") == "tool"]
            assert len(receipts) == (0 if index == second_leaf else index - 1)
            if receipts:
                assert receipts[0]["tool_call_id"] == "plan-galaris-load"
                assert json.loads(receipts[0]["content"]) == {"instructions": skill_guide}
            if 3 <= index < second_leaf:
                assert receipts[1]["tool_call_id"] == "plan-galaris-read" and receipts[1]["content"] == skill_chapter
            if read_leaves and index == read_leaf_end:
                assert receipts[2]["tool_call_id"] == "plan-task-get"
                saved_read = json.loads(receipts[2]["content"])
                assert saved_read["resource_uri"] == target_uri and saved_read["label"] == "Synthetic Alpha source"
            if index < (read_leaf_end if read_leaves else 3):
                name, call_id, arguments = {
                    1: ("load_capability", "plan-galaris-load", {"id": "galaris"}),
                    2: (LEGACY_GALARIS_READ, "plan-galaris-read", {"section": skill_section}),
                    3: ("task_get", "plan-task-get", {"task_id": target_uri}),
                }[index]
                return web.Response(text=chat_completions_sse(body["model"], tool=(name, call_id, json.dumps(arguments))),
                                    content_type="text/event-stream")
        else:
            assert deepseek_plan and index in {1, 2}
            assert request.headers.get("Authorization") == "Bearer synthetic-plan-key"
            assert body["model"] == "deepseek-v4-pro" and body["thinking"] == {"type": "disabled"}
            assert body["stream"] is True and not body.get("tools")
        answer = text_outputs[text_requests]
        text_requests += 1
        return web.Response(text=chat_completions_sse(body["model"], text=answer), content_type="text/event-stream")

    sdk_imports: list[str] = []
    import_module = builtins.__import__
    legacy_adapters = {
        "app.llm.legacy_inference", "app.llm.legacy_protocol_decoder", "app.llm.legacy_provider_profile",
        "app.llm.pydantic_ai_utils",
    }

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if candidate in legacy_adapters or candidate == "pydantic_ai" or candidate.startswith("pydantic_ai."):
                sdk_imports.append(candidate)
                raise ImportError(f"The PLAN workflow must not import {candidate}.")
        return import_module(name, globals, locals, fromlist, level)

    journaled = asyncio.Event()
    resume_synthesis = scenario in {"synthesis", "lost-root-finalization-ack"}
    if scenario in {"decomposition", "changed-planner-model"} or resume_synthesis:
        target = "_synthesize" if resume_synthesis else "_build_plan"
        invoke = getattr(planner_service, target)

        async def hold_first_result(*args, **kwargs):
            outcome = await invoke(*args, **kwargs)
            if not journaled.is_set():
                journaled.set()
                await asyncio.Future()
            return outcome

        monkeypatch.setattr(planner_service, target, hold_first_result)

    terminal_notifications = []
    terminal_writes = []
    terminal_requests = []
    if scenario == "lost-root-finalization-ack":
        assert native_plan.finalize_plan_success_supported()
        prior_notify = observers.notify_terminal_task
        decode_terminal = native_plan._decode_plan_success
        write_terminal = native_plan.finalize_plan_success

        async def watch_root_terminal(task):
            if task.id == task_id:
                terminal_notifications.append(task.get_execution_result().result)
            await prior_notify(task)

        async def lose_native_finalization_ack(process):
            receipt = await decode_terminal(process)
            terminal_writes.append(receipt.state)
            if terminal_writes == ["installed"]:
                async with get_db_session() as observe:
                    committed = await observe.get(Task, task_id)
                    assert committed.status == TaskStatus.SUCCESS and committed.lease_token is not None
                    assert committed.get_execution_result().result == synthesis
                    assert committed.plan["cursor"] == 2 and committed.plan["accounted_child_cost"] > 0
                    assert committed.data["synthetic_numeric_checkpoint"] == 0.000001
                    assert committed.lifecycle_timing["state"] == "finished"
                    assert terminal_notifications == []
                raise ConnectionError("Synthetic lost committed root PLAN result acknowledgement")
            return receipt

        async def remember_terminal_request(request):
            terminal_requests.append(request)
            return await write_terminal(request)

        monkeypatch.setattr(observers, "notify_terminal_task", watch_root_terminal)
        monkeypatch.setattr(native_plan, "_decode_plan_success", lose_native_finalization_ack)
        monkeypatch.setattr(native_plan, "finalize_plan_success", remember_terminal_request)

    advance_writes = []
    advance_requests = []
    committed_successor = None
    if scenario in {"lost-leaf-advance-ack", "leaf-advance-other-hold"}:
        assert native_plan.advance_plan_leaf_supported()
        advance_leaf = native_plan.advance_plan_leaf
        decode_advance = native_plan._decode_plan_leaf_advance

        async def remember_advance(request):
            advance_requests.append(request)
            return await advance_leaf(request)

        async def observe_advance(process):
            nonlocal committed_successor
            receipt = await decode_advance(process)
            advance_writes.append(receipt.state)
            if advance_writes == ["activated"]:
                async with get_db_session() as observe:
                    committed = await observe.get(Task, task_id)
                    successor = await observe.scalar(select(Task).where(
                        Task.parent_id == task_id, Task.data["plan_step"].as_integer() == 1))
                    assert committed.status == TaskStatus.PLAN and committed.plan["cursor"] == 1
                    assert committed.lease_token is not None and task_service.is_paused_for(committed, task_service.PAUSE_PLAN)
                    assert str(committed.lease_token) not in json.dumps(committed.data)
                    assert successor.status == TaskStatus.DISPATCH and successor.lease_token is None
                    assert results[0] in successor.data["plan_context"]
                    assert successor.data["plan_path"] == [1]
                    assert task_service.pause_reasons(successor) == (
                        [task_service.PAUSE_APPROVAL] if scenario == "leaf-advance-other-hold" else [])
                    committed_successor = successor.id
                if scenario == "lost-leaf-advance-ack":
                    raise ConnectionError("Synthetic lost committed cursor and adjacent leaf release acknowledgement")
            return receipt

        monkeypatch.setattr(native_plan, "advance_plan_leaf", remember_advance)
        monkeypatch.setattr(native_plan, "_decode_plan_leaf_advance", observe_advance)

    recovery_writes = []
    recovery_requests = []
    recovery_installed = asyncio.Event()
    if blocked_recovery:
        assert native_plan.blocked_plan_recovery_supported()
        write_recovery = native_plan.splice_blocked_plan_recovery
        decode_recovery = native_plan._decode_blocked_plan_recovery

        async def lose_recovery_ack(process):
            receipt = await decode_recovery(process)
            recovery_writes.append(receipt.state)
            if recovery_writes == ["installed"]:
                async with get_db_session() as observe:
                    installed = await observe.get(Task, task_id)
                    rows = (await observe.scalars(select(Task).where(Task.parent_id == task_id))).all()
                    assert installed.plan["cursor"] == 1 and len(installed.plan["steps"]) == 3
                    assert installed.data["blocked_recovery"]["status"] == "replan"
                    assert installed.data[SCOPE_KEY] == inherited_scope
                    assert installed.cost > recovery_requests[0]["base_cost"]
                    assert {row.data["plan_step"] for row in rows} == {0, 2}
                    by_slot = {row.data["plan_step"]: row for row in rows}
                    assert by_slot[0].data["plan_blocked_recovered"] and by_slot[0].get_execution_result().result == blocker_text
                    assert by_slot[2].paused and by_slot[2].data[SCOPE_KEY] == inherited_scope
                    assert task_service.pause_reasons(by_slot[2]) == ["plan", "approval"]
                raise ConnectionError("Synthetic lost committed PLAN recovery splice acknowledgement")
            return receipt

        async def stop_after_recovery_commit(request):
            recovery_requests.append(request)
            assert await write_recovery(request) == "replayed"
            recovery_installed.set()
            await asyncio.Future()

        monkeypatch.setattr(native_plan, "splice_blocked_plan_recovery", stop_after_recovery_commit)
        monkeypatch.setattr(native_plan, "_decode_blocked_plan_recovery", lose_recovery_ack)

    install_calls = []
    lost_ack = False
    install = native_plan.install
    if scenario == "lost-plan-install-ack":
        assert native_plan.supported()
        decode = native_plan._decode

        async def observe_install(*args):
            install_calls.append(args)
            return await install(*args)

        async def lose_first_install_ack(process):
            nonlocal lost_ack
            result = await decode(process)
            if result.state == "installed" and not lost_ack:
                # The SQLx command sends this after commit. Replaying under
                # the same live lease proves that the cost and revision are
                # already durable, then the scheduler loses its original ACK.
                lost_ack = True
                assert await install(*install_calls[-1]) == "replayed"
                raise ConnectionError("Synthetic lost PLAN installation acknowledgement")
            return result

        monkeypatch.setattr(native_plan, "install", observe_install)
        monkeypatch.setattr(native_plan, "_decode", lose_first_install_ack)

    activations = []
    if loses_release_ack or scenario == "leaf-non-plan-hold":
        assert native_plan.activation_supported()
        decode_leaf = native_plan._decode_activation

        async def observe_activation_ack(process):
            receipt = await decode_leaf(process)
            activations.append(receipt.state)
            if not loses_release_ack or activations != ["activated"]:
                return receipt
            # Before the workflow receives its ACK, an independent reader
            # must already see both halves of the committed transition.
            async with get_db_session() as observer:
                waiting_parent = await observer.get(Task, task_id)
                ready_child = await observer.scalar(select(Task).where(
                    Task.parent_id == task_id, Task.data["plan_step"].as_integer() == 0,
                ))
                assert waiting_parent is not None and task_service.is_paused_for(waiting_parent, task_service.PAUSE_PLAN)
                assert str(waiting_parent.lease_token) not in json.dumps(waiting_parent.data)
                assert ready_child is not None and not ready_child.paused
            raise ConnectionError("Synthetic lost PLAN leaf activation acknowledgement")

        monkeypatch.setattr(native_plan, "_decode_activation", observe_activation_ack)

    if scenario == "leaf-non-plan-hold":
        prepare = task_service.prepare_creation

        async def create_held_leaf(draft, **kwargs):
            if draft.parent_id == task_id and (draft.data or {}).get("plan_step") == 0:
                draft.data = {**draft.data, "pause_reasons": [task_service.PAUSE_PLAN, task_service.PAUSE_APPROVAL],
                              "synthetic_leaf_metadata": "retained"}
            return await prepare(draft, **kwargs)

        monkeypatch.setattr(task_service, "prepare_creation", create_held_leaf)

    materializations = []
    if scenario == "lost-child-batch-ack":
        assert native_plan.materialization_supported()
        decode_batch = native_plan._decode_materialization

        async def lose_batch_ack(process):
            receipt = await decode_batch(process)
            materializations.append(receipt)
            if len(materializations) > 1:
                return receipt
            assert receipt.state == "materialized"
            async with get_db_session() as observer:
                rows = (await observer.scalars(select(Task).where(Task.parent_id == task_id)
                        .order_by(Task.created_at, Task.id))).all()
                assert [row.id for row in rows] == receipt.created == receipt.children
                assert len(rows) == 2 and all(row.paused and row.status == TaskStatus.DISPATCH for row in rows)
                assert all(row.revision == 1 and row.data[SCOPE_KEY] == inherited_scope for row in rows)
                assert all(row.lifecycle_timing["state"] == "external_wait" and row.lifecycle_timing["enqueued_at"] for row in rows)
                assert all(row.requester_user_id == owner.id and row.messages == root.messages for row in rows)
            raise ConnectionError("Synthetic lost PLAN child batch acknowledgement")

        monkeypatch.setattr(native_plan, "_decode_materialization", lose_batch_ack)

    if scenario == "child-batch-abort":
        materialize = native_plan.materialize_children
        faults = []

        async def abort_batch(request):
            if not faults:
                # The second row references a nonexistent Goal: PostgreSQL
                # must reject the entire actual SQLx insert.
                bad = json.loads(json.dumps(request))
                bad["children"][1]["goal"] = str(uuid4())
                faults.append(bad)
                return await materialize(bad)
            return await materialize(request)

        monkeypatch.setattr(native_plan, "materialize_children", abort_batch)

    descendant_receipts = []
    descendant_faults = []
    if descendant_batch:
        assert native_plan.materialization_supported(descendants=True)
        materialize = native_plan.materialize_children
        decode_batch = native_plan._decode_materialization
        pending_group = None

        async def materialize_descendant_batch(request):
            nonlocal pending_group
            if request["operation"] != "materialize_initial_descendants":
                return await materialize(request)
            assert request["anchor"]["id"] == str(task_id)
            pending_group = UUID(request["parent"])
            try:
                if scenario == "descendant-batch-abort" and not descendant_faults:
                    bad = json.loads(json.dumps(request))
                    bad["children"][1]["goal"] = str(uuid4())
                    descendant_faults.append(bad)
                    return await materialize(bad)
                return await materialize(request)
            finally:
                pending_group = None

        async def observe_descendant_ack(process):
            receipt = await decode_batch(process)
            if pending_group is None:
                return receipt
            descendant_receipts.append(receipt)
            if len(descendant_receipts) == 1:
                assert receipt.state == "materialized"
                async with get_db_session() as observer:
                    group = await observer.get(Task, pending_group)
                    active_root = await observer.get(Task, task_id)
                    rows = (await observer.scalars(select(Task).where(Task.parent_id == pending_group)
                            .order_by(Task.created_at, Task.id))).all()
                    assert active_root.lease_token is not None and not active_root.paused
                    assert group.lease_token is None and group.paused
                    assert len(rows) == 2 and [row.id for row in rows] == receipt.created == receipt.children
                    assert [row.id for row in rows] == [task_service.plan_descendant_identity(agent.id, group.id, i) for i in range(2)]
                    assert all(row.paused and row.lease_token is None and row.status == TaskStatus.DISPATCH for row in rows)
                    assert all(row.data[SCOPE_KEY] == inherited_scope and row.requester_user_id == owner.id
                               and row.messages == root.messages for row in rows)
                if scenario == "lost-descendant-batch-ack":
                    raise ConnectionError("Synthetic lost unleased PLAN descendant batch acknowledgement")
            return receipt

        monkeypatch.setattr(native_plan, "materialize_children", materialize_descendant_batch)
        monkeypatch.setattr(native_plan, "_decode_materialization", observe_descendant_ack)

    group_bootstraps = []
    committed_branch_ids = []
    if nested and not descendant_batch:
        assert native_plan.group_bootstrap_supported(recursive=recursive)
        decode_group = native_plan._decode_group_bootstrap

        async def lose_group_ack(process):
            receipt = await decode_group(process)
            group_bootstraps.append(receipt.state)
            if group_bootstraps != ["activated"]:
                return receipt
            async with get_db_session() as observer:
                waiting_root = await observer.get(Task, task_id)
                branch = await observer.scalar(select(Task).where(Task.parent_id == task_id,
                                                                     Task.data["plan_step"].as_integer() == 0))
                assert branch is not None
                first_descendant = await observer.scalar(select(Task).where(Task.parent_id == branch.id))
                assert first_descendant is not None
                ready = first_descendant
                if recursive:
                    assert first_descendant.status == TaskStatus.PLAN and first_descendant.paused
                    assert first_descendant.lease_token is None and first_descendant.data[SCOPE_KEY] == inherited_scope
                    assert first_descendant.data["plan_path"] == [0, 0]
                    ready = await observer.scalar(select(Task).where(Task.parent_id == first_descendant.id))
                assert waiting_root is not None and task_service.is_paused_for(waiting_root, task_service.PAUSE_PLAN)
                assert str(waiting_root.lease_token) not in json.dumps(waiting_root.data)
                assert branch.status == TaskStatus.PLAN and branch.paused and branch.lease_token is None
                assert ready is not None and ready.status == TaskStatus.DISPATCH and not ready.paused
                assert ready.lease_token is None and branch.data[SCOPE_KEY] == ready.data[SCOPE_KEY] == inherited_scope
                assert branch.data["plan_path"] == [0] and ready.data["plan_path"] == ([0, 0, 0] if recursive else [0, 0])
                number = "1.1.1" if recursive else "1.1"
                assert f"{number}. Count Alpha   <- you are executing this step" in ready.data["plan_context"]
                committed_branch_ids[:] = [branch.id, first_descendant.id, ready.id] if recursive else [branch.id, ready.id]
            raise ConnectionError("Synthetic lost nested PLAN bootstrap acknowledgement")

        monkeypatch.setattr(native_plan, "_decode_group_bootstrap", lose_group_ack)

    async def run_phase_and_resume():
        waiting = asyncio.create_task(journaled.wait())
        worker = asyncio.create_task(_run_scheduled_phase(task_id))
        try:
            await asyncio.wait({waiting, worker}, return_when=asyncio.FIRST_COMPLETED)
            assert journaled.is_set() and not worker.done()
            purpose = LLMCallPurpose.AGENT_SYNTHESIS if resume_synthesis else LLMCallPurpose.AGENT_PLANNING
            committed_id = await db.scalar(select(LLMInferenceAttempt.inference_id).join(
                LLMCall, LLMCall.inference_attempt_id == LLMInferenceAttempt.id,
            ).where(LLMCall.task_id == task_id, LLMCall.purpose == purpose))
            assert committed_id is not None and (await read_inference(committed_id)).status == "completed"
        finally:
            waiting.cancel()
            worker.cancel()
            await asyncio.gather(waiting, worker, return_exceptions=True)
        await db.refresh(root)
        assert worker.cancelled() and root.status == TaskStatus.PLAN and root.lease_token is None
        if resume_synthesis:
            assert root.plan["cursor"] == 2 and root.get_execution_result() is None
        physical_calls_before = len(sent)
        if scenario == "changed-planner-model":
            new_model = LLM(provider=provider, code=f"changed-planner-{uuid4().hex}", llm_name="gpt-4.1-mini",
                            label="Changed synthetic planner", context_length=32_768,
                            cost_per_input_token=1.0, cost_per_output_token=1.0)
            db.add(new_model)
            await db.flush()
            updated = await profile_service.update_profile(profile.id, values={model_usages.PLANNER: str(new_model.id)})
            assert updated is not None
            await db.commit()
        await _run_scheduled_phase(task_id)
        if scenario == "changed-planner-model":
            assert len(sent) == physical_calls_before + 1 and sent[-1]["model"] == "gpt-4.1-mini"
        else:
            assert len(sent) == physical_calls_before, "The new lease must consume the already journaled result."

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    server.router.add_post("/openai/v1/responses", responses)
    server.router.add_post("/v1/chat/completions", leaf_chat)
    server.router.add_post("/v1beta/openai/chat/completions", leaf_chat)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", require_native_import)
        async with asyncio.timeout(30):
            await _run_scheduled_phase(task_id)
            await db.refresh(root)
            assert root.status == TaskStatus.PLAN, root.get_dispatch_result()
            assert root.effort == "high" and sent == []

            if scenario == "rejected-decomposition":
                await _run_scheduled_phase(task_id)
                await db.refresh(root)
                assert root.status == TaskStatus.ERROR and root.plan is None
                assert "not_in_the_live_catalog" in (root.last_error or root.feedback or "")
                assert len(sent) == 1
                assert await task_service.retry(task_id, root.revision) is not None
            if scenario in {"decomposition", "changed-planner-model"}:
                await run_phase_and_resume()
            else:
                await _run_scheduled_phase(task_id)
            if scenario == "lost-plan-install-ack":
                await db.refresh(root)
                assert lost_ack and root.status == TaskStatus.PLAN and root.lease_token is None
                assert not root.paused and root.plan is not None and root.plan["cursor"] == 0
                assert root.cost > 0 and root.data["synthetic_plan_metadata"] == "retained"
                assert not (await db.scalars(select(Task.id).where(Task.parent_id == task_id))).all()
                [old_install] = install_calls
                assert await install(*old_install) == "stale"
                assert len(sent) == 1
                assert root.next_attempt_at is not None
                remaining = (root.next_attempt_at - datetime.now(timezone.utc)).total_seconds()
                if remaining > 0:
                    await asyncio.sleep(remaining)
                await _run_scheduled_phase(task_id)
                assert len(sent) == 1 and len(install_calls) == 1
            if scenario == "child-batch-abort":
                await db.refresh(root)
                assert faults and root.status == TaskStatus.PLAN and not root.paused
                assert root.lease_token is None and root.next_attempt_at is not None
                assert not (await db.scalars(select(Task.id).where(Task.parent_id == task_id))).all()
                assert len(sent) == 1
                remaining = (root.next_attempt_at - datetime.now(timezone.utc)).total_seconds()
                if remaining > 0:
                    await asyncio.sleep(remaining)
                await _run_scheduled_phase(task_id)
                assert len(sent) == 1
            if scenario == "descendant-batch-abort":
                await db.refresh(root)
                assert descendant_faults and root.status == TaskStatus.PLAN and not root.paused
                assert root.lease_token is None and root.next_attempt_at is not None
                group = await db.scalar(select(Task).where(Task.parent_id == task_id, Task.plan.is_not(None),
                                                            Task.data["plan_step"].as_integer() == 0))
                assert group is not None and group.lease_token is None and group.paused
                assert not (await db.scalars(select(Task.id).where(Task.parent_id == group.id))).all()
                assert len(sent) == 1
                remaining = (root.next_attempt_at - datetime.now(timezone.utc)).total_seconds()
                if remaining > 0:
                    await asyncio.sleep(remaining)
                await _run_scheduled_phase(task_id)
                assert len(sent) == 1
            await db.refresh(root)
            assert root.status == TaskStatus.PLAN and root.paused, (root.last_error, root.get_execution_result())
            children = (await db.scalars(select(Task).where(Task.parent_id == task_id).order_by(Task.label))).all()
            first, second = children
            assert first.paused == (scenario == "leaf-non-plan-hold" or nested) and second.paused
            assert [item.effort for item in children] == [
                "standard", "high" if internal_high_leaf or not internal_leaves else "standard",
            ]
            assert [item.label for item in children] == ["Count Alpha branch" if nested else "Count Alpha", "Count Beta"]

            nested_ids = []
            if descendant_batch:
                nested_ids = (await db.scalars(select(Task.id).where(Task.parent_id == first.id)
                    .order_by(Task.data["plan_step"].as_integer()))).all()
                assert len(nested_ids) == 2 and all(receipt.children == list(nested_ids) for receipt in descendant_receipts)
                assert [receipt.state for receipt in descendant_receipts] == (
                    ["materialized", "replayed"] if scenario == "lost-descendant-batch-ack" else ["materialized"])
                if descendant_faults:
                    assert [row["id"] for row in descendant_faults[0]["children"]] == list(map(str, nested_ids))
                leaf_id, later_id = nested_ids
                assert await scheduler._claim_specific(later_id, priority=0) is None
                await _run_scheduled_phase(leaf_id)
                await db.refresh(root)
                await db.refresh(first)
                assert root.paused and first.status == TaskStatus.PLAN and not first.paused
                await _run_scheduled_phase(first.id)
                await db.refresh(root)
                await db.refresh(first)
                assert root.paused and first.paused
                await _run_scheduled_phase(later_id)
            elif nested:
                assert group_bootstraps == ["activated", "replayed"]
                [descendant_id] = (await db.scalars(select(Task.id).where(Task.parent_id == first.id))).all()
                leaf_id = descendant_id
                if recursive:
                    [leaf_id] = (await db.scalars(select(Task.id).where(Task.parent_id == descendant_id))).all()
                nested_ids = [descendant_id, leaf_id] if recursive else [leaf_id]
                assert committed_branch_ids == [first.id, *nested_ids]
                await _run_scheduled_phase(leaf_id)
                await db.refresh(root)
                await db.refresh(first)
                if recursive:
                    assert root.paused and first.paused, "Only the immediate inner group may wake after the leaf."
                    assert await scheduler._claim_specific(first.id, priority=0) is None
                    await _run_scheduled_phase(descendant_id)
                    await db.refresh(root)
                    await db.refresh(first)
                assert root.paused and first.status == TaskStatus.PLAN and not first.paused

            if scenario == "leaf-non-plan-hold":
                assert activations == ["activated"]
                assert task_service.pause_reasons(first) == [task_service.PAUSE_APPROVAL]
                assert first.data["synthetic_leaf_metadata"] == "retained"
                assert await scheduler._claim_specific(first.id, priority=0) is None
                task_service.release(first, task_service.PAUSE_APPROVAL)
                await task_service.save(first)
            if loses_release_ack:
                assert activations == ["activated", "replayed"]
            if scenario == "lost-child-batch-ack":
                assert [receipt.state for receipt in materializations] == ["materialized", "replayed"]
                assert materializations[0].children == materializations[1].children == [child.id for child in children]
            if internal_leaves:
                root_traces = list(await db.scalars(select(TaskAttempt.data).where(TaskAttempt.task_id == root.id)))
                assert any(trace.get("native_plan_graph") for trace in root_traces)
                if not read_leaves:
                    assert any((trace.get("native_plan_leaf") or {}).get("child") == str(first.id)
                               for trace in root_traces), (first.objective, first.requester_user_id, root.requester_user_id)
            read_invocations = []
            if replay_leaf:
                claim = await scheduler._claim_specific(first.id, priority=0)
                assert claim is not None and claim[1] == TaskStatus.DISPATCH
                await db.refresh(first)
                if scenario == "internal-skill-read-extra-catalogue":
                    # The new read was not selected by the PLAN, but the
                    # historical harness would still expose it on demand.
                    assert revision_connection is not None and first.data["plan_tools"] == ["task_get"]
                    await set_connection_function_state(revision_connection, "document_revision_list", "enabled")
                    names = ("document_revision_list", "task_get")
                    assert await local_task_read_names(agent.id, first.id, qualified=names) == names
                    admission = await task_port.execution_admission(first)
                    assert admission is not None and admission.plan_release_attempt_id
                    request = await build_run_request(first)
                    assert request.agent.driver_code == "internal" and "task_admission" not in request.metadata
                    assert len(sent) == 1 and not sdk_imports
                    return
                relay = rust_task_loop.relay_native_turn
                leaf_boundary = read_leaf_end + 1 if read_leaves else 4 if skill_leaves else 2
                skill_invocations = []
                if skill_leaves:
                    settle_skill = rust_task_loop.settle_skill

                    async def observe_skill(*args, **kwargs):
                        skill_invocations.append(args[2])
                        return await settle_skill(*args, **kwargs)

                    monkeypatch.setattr(rust_task_loop, "settle_skill", observe_skill)
                if read_leaves:
                    invoke_read = rust_task_effects._call_tool

                    async def observe_read(*args, **kwargs):
                        read_invocations.append((args[2].operation_id, kwargs.get("verify_read", False)))
                        return await invoke_read(*args, **kwargs)

                    monkeypatch.setattr(rust_task_effects, "_call_tool", observe_read)

                async def lose_provider_ack(*args, **kwargs):
                    result = await relay(*args, **kwargs)
                    if not kwargs["replay"] and len(sent) == leaf_boundary:
                        raise TimeoutError("Synthetic interruption after committed PLAN leaf response")
                    return result

                monkeypatch.setattr(rust_task_loop, "relay_native_turn", lose_provider_ack)
                with pytest.raises(HarnessExecutionError, match="Synthetic interruption"):
                    await executor_service.run(first)
                await db.refresh(first)
                assert first.data["_agent_run_checkpoint"]["driver_code"] == rust_driver.RUST_HARNESS.code
                old_run = first.data["_agent_run_identity"].copy()
                assert len(sent) == leaf_boundary
                if skill_leaves:
                    assert skill_invocations == ["load_capability", LEGACY_GALARIS_READ]
                    assert old_run["task_admission"] == LEGACY_LOCAL_READ_TASK_ADMISSION
                    assert len(old_run[LEGACY_TASK_SKILL_TRACE_KEY]) == 64
                if read_leaves:
                    assert old_run[LEGACY_TASK_CATALOGUE_TRACE_KEY]["names"] == plan_read_names
                    original_reads = (await db.scalars(select(TaskMcpReceipt).where(
                        TaskMcpReceipt.task_id == first.id,
                    ))).all()
                    expected_read_order = ["task_get", "document_chart"] if full_reads else ["task_get"]
                    by_tool = {receipt.tool_name: receipt.operation_uuid for receipt in original_reads}
                    assert len(original_reads) == len(expected_read_order) and set(by_tool) == set(expected_read_order)
                    assert all(receipt.acknowledged and receipt.agent_id == agent.id for receipt in original_reads)
                    operation_ids = [(by_tool[name], False) for name in expected_read_order]
                    assert read_invocations == operation_ids
                first.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
                await db.commit()
                monkeypatch.setattr(scheduler, "_last_lease_recovery", 0.0)
                await scheduler._recover_expired_leases()
                await db.refresh(first)
                await db.refresh(root)
                assert task_service.is_paused_for(root, task_service.PAUSE_PLAN)
                assert first.status == TaskStatus.DISPATCH and first.lease_token is None
                first.next_attempt_at = None
                await db.commit()
                if scenario == "internal-skill-revoked":
                    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
                if scenario in {"internal-skill-read-service-revoked", "internal-gemini-skill-read-service-revoked"}:
                    await set_connection_function_state(task_connection, "task_get", "ask")
                if scenario == "internal-skill-read-full-catalogue-revoked":
                    assert chart_connection is not None
                    await set_connection_function_state(chart_connection, "document_chart", "ask")
                if scenario == "internal-skill-read-task-revoked":
                    read_target.deleted_at = datetime.now(timezone.utc)
                    await db.commit()
                if read_leaves and not revoked:
                    # Current authorization is relevant, not a fresh read of
                    # a field that changed after the original acknowledged read.
                    read_target.label = "Synthetic Alpha source changed after the read"
                    await db.commit()
            await _run_scheduled_phase(first.id)
            await db.refresh(first)
            if replay_leaf:
                assert len(sent) == leaf_boundary, "The recovered leaf must not make a new physical call."
                if skill_leaves:
                    assert skill_invocations == ["load_capability", LEGACY_GALARIS_READ]
                if read_leaves:
                    assert read_invocations == operation_ids
                    assert await db.scalar(select(func.count()).select_from(TaskMcpReceipt).where(
                        TaskMcpReceipt.task_id == first.id,
                    )) == len(operation_ids)
                new_run = await db.scalar(select(TaskAttempt.data["agent_run"]).where(
                    TaskAttempt.task_id == first.id,
                    func.jsonb_typeof(TaskAttempt.data["agent_run"]) == "object",
                ).order_by(TaskAttempt.attempt_number.desc()).limit(1))
                assert new_run is not None
                assert new_run["attempt_id"] != old_run["attempt_id"]
                assert new_run == {**old_run, "attempt_id": new_run["attempt_id"]}
            if revoked:
                await db.refresh(root)
                await db.refresh(second)
                assert first.status == TaskStatus.ERROR and results[0] not in json.dumps(first.execution_result)
                assert root.status == TaskStatus.PLAN and second.paused
                assert not sdk_imports
                [paid_calls, failed_leaf_calls] = [
                    await db.scalar(select(func.count()).select_from(LLMCall).where(LLMCall.task_id == identifier))
                    for identifier in (root.id, first.id)
                ]
                assert (paid_calls, failed_leaf_calls) == (1, read_leaf_end if read_leaves else 3)
                return
            assert first.status == TaskStatus.SUCCESS, first.get_execution_result()
            await db.refresh(root)
            assert root.status == TaskStatus.PLAN and not root.paused

            if scenario == "resume-leaf-cursor":
                previous = await scheduler._claim_specific(task_id, priority=0)
                assert previous is not None
                # The older path committed the cursor alone before its worker died.
                async with get_db_session() as stopped:
                    prior = await stopped.get(Task, task_id)
                    assert prior.plan["cursor"] == 0 and prior.lease_token == previous[-1]
                    prior.plan = {**prior.plan, "cursor": 1}
                await scheduler._release_cancelled_claim(task_id, previous[-1])
                await db.refresh(second)
                assert second.paused
            elif scenario == "leaf-advance-other-hold" or blocked_recovery:
                task_service.suspend(second, task_service.PAUSE_APPROVAL)
                await task_service.save(second)
            if blocked_recovery:
                waiting = asyncio.create_task(recovery_installed.wait())
                worker = asyncio.create_task(_run_scheduled_phase(task_id))
                try:
                    await asyncio.wait({waiting, worker}, return_when=asyncio.FIRST_COMPLETED)
                    assert recovery_installed.is_set() and not worker.done(), recovery_writes
                    assert recovery_writes == ["installed", "replayed"]
                finally:
                    waiting.cancel()
                    worker.cancel()
                    await asyncio.gather(waiting, worker, return_exceptions=True)
                await db.refresh(root)
                assert root.status == TaskStatus.PLAN and root.plan["cursor"] == 1 and root.lease_token is None
                [committed_recovery] = recovery_requests
                assert await write_recovery(committed_recovery) == "stale"
                assert len(sent) == 3  # The accepted Rust REPLAN is already durable.
            await _run_scheduled_phase(task_id)
            await db.refresh(second)
            if blocked_recovery:
                await db.refresh(root)
                assert root.status == TaskStatus.PLAN and root.paused
                assert root.plan["cursor"] == 1 and len(root.plan["steps"]) == 3
                assert second.paused and second.data["plan_step"] == 2
                recovered = await db.scalar(select(Task).where(
                    Task.parent_id == task_id, Task.data["plan_step"].as_integer() == 1))
                assert recovered is not None and not recovered.paused
                assert recovered.data[SCOPE_KEY] == inherited_scope
                assert len(sent) == 3  # Restart materializes the accepted decision, without rebilling.
                await _run_scheduled_phase(recovered.id)
                await _run_scheduled_phase(task_id)
                await db.refresh(second)
                assert task_service.pause_reasons(second) == [task_service.PAUSE_APPROVAL]
                task_service.release(second, task_service.PAUSE_APPROVAL)
                await task_service.save(second)
                children = sorted([*children, recovered], key=lambda child: child.label)
            if scenario in {"lost-leaf-advance-ack", "leaf-advance-other-hold"}:
                await db.refresh(root)
                assert root.status == TaskStatus.PLAN and root.paused
                assert committed_successor == second.id
                assert advance_writes == (["activated", "replayed"] if scenario == "lost-leaf-advance-ack" else ["activated"])
                [committed_advance] = advance_requests
                assert await advance_leaf(committed_advance) == "stale"
            if scenario == "leaf-advance-other-hold":
                assert task_service.pause_reasons(second) == [task_service.PAUSE_APPROVAL]
                assert await scheduler._claim_specific(second.id, priority=0) is None
                task_service.release(second, task_service.PAUSE_APPROVAL)
                await task_service.save(second)
            assert not second.paused
            assert (await db.scalars(select(Task.id).where(Task.parent_id == task_id).order_by(Task.label))).all() == [
                child.id for child in children
            ]
            await _run_scheduled_phase(second.id)
            await db.refresh(second)
            assert second.status == TaskStatus.SUCCESS, second.get_execution_result()
            if resume_synthesis:
                await run_phase_and_resume()
            else:
                await _run_scheduled_phase(task_id)
            await db.refresh(root)
    finally:
        await runner.cleanup()

    assert not sdk_imports
    final = root.get_execution_result()
    assert root.status == TaskStatus.SUCCESS and final is not None and final.result == synthesis
    if scenario == "lost-root-finalization-ack":
        assert terminal_writes == ["installed", "replayed"]
        assert terminal_notifications == [synthesis]
        [committed_request] = terminal_requests
        assert await write_terminal(committed_request) == "stale"
        await db.refresh(root)
        assert root.get_execution_result() == final and root.lifecycle_timing["state"] == "finished"
    assert final.metadata["child_task_ids"] == [str(child.id) for child in children]
    extra_plan = scenario in {"rejected-decomposition", "changed-planner-model"}
    assert len(sent) == (
        read_leaf_end + 3 if read_leaves else 6 if recursive or descendant_batch or blocked_recovery or skill_leaves
        else 5 if extra_plan or nested else 4
    )
    assert results[0] in json.dumps(sent[-2].get("input", sent[-2].get("messages")))
    assert all(result in json.dumps(sent[-1]["input"]) for result in results)
    assert await scheduler._claim_specific(task_id, priority=0) is None
    physical_calls = (await db.scalars(select(LLMCall).where(
        LLMCall.task_id.in_([task_id, *(child.id for child in children), *nested_ids]),
    ))).all()
    assert len(physical_calls) == len(sent) and all(call.cost > 0 for call in physical_calls)
    if groq_leaves:
        for child in children:
            [call] = [row for row in physical_calls if row.task_id == child.id]
            assert call.provider_code == "groq" and call.effective_model == "openai/gpt-oss-20b"
        planner_provider = "groq" if groq_planner else "openai-api"
        assert all(call.provider_code == planner_provider for call in physical_calls if call.task_id == task_id)
    if deepseek_plan:
        assert all(call.provider_code == "deepseek" and call.effective_model == "deepseek-v4-pro"
                   for call in physical_calls)
    if gemini_skill_plan:
        assert all(call.provider_code == "gemini" and call.effective_model == "gemini-2.5-flash"
                   for call in physical_calls if call.task_id != task_id)
    if internal_high_leaf:
        assert {call.task_id: call.llm_id for call in physical_calls if call.task_id != task_id} == {
            children[0].id: executor_model.id, children[1].id: planner_model.id,
        }
    if internal_leaves:
        await db.refresh(agent)
        assert agent.agent_driver == "internal"
        for slot, child in enumerate(children):
            run = await db.scalar(select(TaskAttempt.data["agent_run"]).where(
                TaskAttempt.task_id == child.id, TaskAttempt.data["agent_run"].is_not(None),
                func.jsonb_typeof(TaskAttempt.data["agent_run"]) == "object",
            ).order_by(TaskAttempt.attempt_number.desc()).limit(1))
            assert run is not None
            assert run["driver_code"] == rust_driver.RUST_HARNESS.code
            assert run["configured_driver_code"] == "internal"
            if skill_leaves:
                assert run["task_admission"] == LEGACY_LOCAL_READ_TASK_ADMISSION
                assert run[LEGACY_TASK_SKILL_TRACE_KEY] == old_run[LEGACY_TASK_SKILL_TRACE_KEY]
            if read_leaves:
                assert run[LEGACY_TASK_CATALOGUE_TRACE_KEY] == old_run[LEGACY_TASK_CATALOGUE_TRACE_KEY]
            proof = await db.get(TaskAttempt, UUID(run["legacy_plan_release_attempt"]))
            assert proof is not None and proof.task_id == root.id and proof.phase == "PLAN"
            assert {key: proof.data["native_plan_leaf"][key] for key in ("child", "slot")} == {
                "child": str(child.id), "slot": slot,
            }
    if not extra_plan:
        assert root.cost == pytest.approx(sum(call.cost for call in physical_calls))

    inference_ids = await db.scalars(select(LLMInferenceAttempt.inference_id).join(
        LLMCall, LLMCall.inference_attempt_id == LLMInferenceAttempt.id,
    ).where(LLMCall.task_id == task_id))
    snapshots = {}
    for key in inference_ids:
        snapshot = await read_inference(key)
        snapshots[snapshot.request.purpose] = snapshot
    expected_purposes = {LLMCallPurpose.AGENT_PLANNING, LLMCallPurpose.AGENT_SYNTHESIS}
    if blocked_recovery:
        expected_purposes.add(LLMCallPurpose.AGENT_PLANNING_RECOVERY)
    assert set(snapshots) == expected_purposes
    if historical_planner:
        assert len(old_admissions) == len(expected_purposes)
        assert {snapshot.id: snapshot.request for snapshot in snapshots.values()} == old_admissions
    for snapshot in snapshots.values():
        [attempt] = snapshot.attempts
        assert attempt.result is not None
        assert attempt.result.metadata["inference_backend"] == "rust_planner"
        assert attempt.result.metadata["provider_exchange"] == "rust"
