"""Collections retain item boundaries even when the static plan budget is small."""

import json
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock
from uuid import uuid4

import pytest
from pydantic import ValidationError

from app.agent.planner_contracts import Plan, PlanStep
from app.agent import planner_collection, planner_service, planner_state
from app.agent.contracts import ExecutionResult, WorkingResource
from app.task import task_service, upsert_working_resource
from app.task.models import Task, TaskStatus
from app.task.workflow import TaskEvent, transition

# Reuse the real isolated Memory actors/storage for the end-to-end inventory workflow.
from app.memory.tests.conftest import agents, memory_storage  # noqa: F401


def collection_step(organization="direct") -> PlanStep:
    return PlanStep.model_validate({
        "label": "Workspace A",
        "objective": "<p>Convert each document faithfully, in order.</p>",
        "tools": ["file_read", "file_create"],
        "organization": organization,
        "collection": {
            "inventory_objective": "<p>Read the existing index and identify remaining documents.</p>",
            "inventory_tools": ["file_read", "file_create"],
            "item_objective": "<p>Read, convert and verify only this document. Record its destination URI.</p>",
        },
    })


def test_repeated_work_is_preserved_as_a_collection() -> None:
    plan = Plan(steps=[collection_step()])
    assert plan.model_dump()["steps"][0]["collection"] is not None


def test_collection_cannot_silently_become_an_executable_leaf() -> None:
    data = collection_step().model_dump()
    data["steps"] = [{"label": "Hidden batch", "objective": "Convert all documents"}]
    with pytest.raises(ValidationError):
        PlanStep.model_validate(data)


@pytest.mark.parametrize("count", [None, 2, 118])
def test_multi_item_leaf_is_rejected(count) -> None:
    with pytest.raises(ValidationError, match="Repeated or unbounded"):
        PlanStep(label="Batch", objective="Convert the batch", item_count=count)


@pytest.mark.parametrize("count", [2, 3, 5])
def test_small_mechanical_batch_stays_one_leaf(count) -> None:
    step = PlanStep.model_validate({
        "label": "Rename known documents",
        "objective": "<p>Apply the supplied names to the listed documents and verify them.</p>",
        "item_count": count,
        "item_work": "mechanical",
    })
    assert step.item_count == count
    assert not step.steps and step.collection is None


@pytest.mark.parametrize("count", [None, 6, 118])
def test_mechanical_batch_cannot_hide_large_or_unknown_work(count) -> None:
    with pytest.raises(ValidationError, match="Repeated or unbounded"):
        PlanStep.model_validate({
            "label": "Batch", "objective": "<p>Rename the documents.</p>",
            "item_count": count, "item_work": "mechanical",
        })


def test_collection_inventory_tools_are_authorized_and_depth_is_not_flattened(monkeypatch) -> None:
    step = collection_step()
    step.collection.inventory_tools.append("external_list")
    assert "external_list" in planner_service._plan_tool_names(Plan(steps=[step]))
    monkeypatch.setattr(planner_service.runtime_settings, "TASK_PLAN_MAX_DEPTH", 1)
    with pytest.raises(ValueError, match="maximum depth"):
        planner_service._validate_plan_depth([step], 1)


def inventory(task_id, count=5):
    return {
        "schema_version": "galaris.collection/v1", "complete": True,
        "collection_task": f"galaris://task/{task_id}", "item_count": count,
        "items": [{"key": f"source-{i}", "label": f"Document {i}",
                   "inputs": {"source_uri": f"https://example.test/doc/{i}"}}
                  for i in range(count)],
    }


@pytest.mark.parametrize("defect", ["duplicate", "count", "incomplete", "oversized"])
def test_incomplete_or_ambiguous_inventory_is_rejected(defect) -> None:
    manifest = inventory(uuid4())
    if defect == "duplicate":
        manifest["items"][1]["key"] = manifest["items"][0]["key"]
    elif defect == "count":
        manifest["item_count"] += 1
    elif defect == "incomplete":
        manifest["complete"] = False
    else:
        manifest = inventory(uuid4(), planner_collection.MAX_COLLECTION_ITEMS + 1)
    with pytest.raises(ValidationError):
        planner_collection.CollectionInventory.model_validate(manifest)


async def complete(task, *, success=True, result="Verified item", cost=0.1):
    transition(task, TaskEvent.START_EXECUTION)
    transition(task, TaskEvent.EXECUTION_SUCCEEDED if success else TaskEvent.EXECUTION_FAILED)
    task.set_execution_result(ExecutionResult(prompt="", result=result, success=success))
    task.feedback = result
    task.cost = cost
    await task_service.save(task)


@pytest.mark.asyncio
@pytest.mark.parametrize("blocked", [False, True])
async def test_closing_report_survives_restart_and_refreshes_on_explicit_retry(inference_db, monkeypatch, blocked):
    from app.task.tests.test_budget import _agents

    db = inference_db
    worker, *_ = await _agents(db)
    monkeypatch.setattr(planner_service, "go_next", MagicMock())
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(planner_service, "_synthesize", AsyncMock(return_value=("Partial result; retry?", 0.0)))
    monkeypatch.setattr(planner_service, "_try_recover_blocked_plan", AsyncMock(return_value=False))
    plan = Plan(steps=[
        PlanStep(label="Completed item", objective="<p>Process first item.</p>"),
        PlanStep(label="Failed item", objective="<p>Process second item.</p>"),
        PlanStep(label="Dependent item", objective="<p>Process dependent item.</p>"),
        PlanStep(label="Closing report", objective="<p>Save observed failures to the requested report.</p>",
                 run_after_failure=True),
    ])
    root = Task(label="Synthetic batch", objective="<p>Process items and save a report even on failure.</p>",
                agent_id=worker.id, status=TaskStatus.PLAN, cost=0.0)
    db.add(root)
    await db.commit()
    root_id = root.id
    monkeypatch.setattr(planner_service, "_build_plan", AsyncMock(return_value=(plan, 0.0, "")))
    await planner_service.advance(root)
    done, failed, dependent, report = sorted(await task_service.get_children(root.id), key=lambda t: t.data["plan_step"])
    await complete(done)
    await planner_service.advance(root)
    await complete(failed, success=blocked, result="BLOCKED: missing source" if blocked else "Synthetic provider failure")
    await planner_service.advance(root)
    assert root.status == TaskStatus.PLAN
    assert report.status == TaskStatus.DISPATCH and not report.paused
    assert dependent.data["plan_skipped"] is True
    assert failed.feedback in report.data["plan_context"]
    ids = [child.id for child in (done, failed, dependent, report)]
    await db.commit()
    db.expunge_all()
    root = await task_service.get_by_id(root_id)
    report = await task_service.get_by_id(ids[-1])
    await planner_service.advance(root)
    assert len(await task_service.get_children(root.id)) == 4
    await complete(report, result="Failure report persisted; ask before retry")
    await planner_service.advance(root)
    assert root.status == TaskStatus.ERROR
    assert root.get_execution_result().success is False
    assert "retry?" in root.feedback
    # No automatic wake-up may reopen a terminal root.
    await planner_service.advance(root)
    assert root.status == TaskStatus.ERROR
    await db.commit()
    db.expunge_all()
    root = await task_service.get_by_id(root_id)
    await task_service.retry(root.id, root.revision)
    await planner_service.advance(root)
    children = [await task_service.get_by_id(identity) for identity in ids]
    done, failed, dependent, report = children
    assert done.status == TaskStatus.SUCCESS
    if blocked:
        # An explicit retry cannot silently treat a successful BLOCKED result as work done.
        assert failed.status == TaskStatus.SUCCESS
        assert dependent.data["plan_skipped"] is True
        assert report.status == TaskStatus.DISPATCH and not report.paused
        await complete(report, result="Source still unavailable; no dependent work executed")
        await planner_service.advance(root)
        assert root.status == TaskStatus.ERROR
        return
    assert failed.status == TaskStatus.DISPATCH and not failed.paused
    assert report.status == TaskStatus.DISPATCH and report.paused
    assert not root.plan.get("failure_task_id")
    for child in (failed, dependent, report):
        await complete(child, result="Verified after explicit retry")
        await planner_service.advance(root)
    assert root.status == TaskStatus.SUCCESS
    assert [child.id for child in sorted(await task_service.get_children(root.id), key=lambda t: t.data["plan_step"])] == ids


@pytest.mark.asyncio
@pytest.mark.parametrize("objective,count,work,effort", [
    ("<p>Rename the three listed documents.</p>", 3, "mechanical", "standard"),
    ("<p>Build one interactive geometry tutorial: research the construction, implement "
     "the explanation and controls, then test and refine the complete experience.</p>",
     1, "substantial", "high"),
])
async def test_single_work_unit_executes_without_inventory_or_replanning(
    db, agents, monkeypatch, objective, count, work, effort,
) -> None:
    worker, _ = agents
    monkeypatch.setattr(planner_service, "go_next", MagicMock())
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(planner_service, "require_agent_profile_model_for_id", AsyncMock(return_value=object()))
    monkeypatch.setattr(planner_service, "run_structured", AsyncMock(
        return_value=SimpleNamespace(output="Work verified", cost=0.0)))
    root = Task(label="Complete assigned work", objective=objective,
                agent_id=worker.id, status=TaskStatus.PLAN, forced_route="PLAN", cost=0.0)
    db.add(root)
    await db.commit()
    plan = Plan(steps=[PlanStep(
        label="Complete assigned work", objective=root.objective,
        item_count=count, item_work=work, effort=effort,
    )])
    build = AsyncMock(return_value=(plan, 0.0, ""))
    monkeypatch.setattr(planner_service, "_build_plan", build)
    await planner_service.advance(root)
    leaf, = await task_service.get_children(root.id)
    assert leaf.status == TaskStatus.DISPATCH and not leaf.paused
    assert not leaf.plan
    assert not await task_service.get_children(leaf.id)
    assert objective in leaf.objective
    assert leaf.effort == effort
    await complete(leaf, result="Assigned work completed and verified")
    await planner_service.advance(root)
    assert root.status == TaskStatus.SUCCESS
    assert [child.id for child in await task_service.get_children(root.id)] == [leaf.id]
    build.assert_awaited_once()


@pytest.mark.asyncio
@pytest.mark.parametrize("organization", ["direct", "tracked"])
@pytest.mark.parametrize("inventory_scheme", ["data", "document"])
async def test_collection_journey_survives_restart_and_retries_only_failed_items(
    inference_db, memory_storage, monkeypatch, organization, inventory_scheme,
) -> None:
    from app.file_share import ResourceContext, resource_create, resource_write
    from app.harness import rust_driver
    from app.task import native_plan, scheduler
    from app.task.tests.test_budget import _agents
    from core.database import get_db_session

    assert planner_state.runtime_binary(planner_state.RuntimeFeature.PLANNER) is not None
    monkeypatch.setattr(planner_state, "_python_action", lambda _state: pytest.fail(
        "The Rust Planner must decide collection transitions."
    ))
    db = inference_db
    worker, *_ = await _agents(db)
    worker.agent_driver = rust_driver.RUST_HARNESS.code
    monkeypatch.setattr(planner_service.runtime_settings, "TASK_PLAN_MAX_LEAVES", 2)
    monkeypatch.setattr(planner_service, "go_next", MagicMock())
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(planner_service, "require_agent_profile_model_for_id", AsyncMock(return_value=object()))
    monkeypatch.setattr(planner_service, "run_structured", AsyncMock(
        return_value=SimpleNamespace(output="Verified collection", cost=0.0)))
    root = Task(label="Convert ordered workspaces", objective="<p>Create a document per source.</p>",
                agent_id=worker.id, status=TaskStatus.PLAN, cost=0.0)
    db.add(root)
    await db.commit()
    root_id = root.id
    plan = Plan(steps=[collection_step(organization), PlanStep(label="Reconcile links", objective="<p>Check cross-item links.</p>")])
    monkeypatch.setattr(planner_service, "_build_plan", AsyncMock(return_value=(plan, 0.0, "")))
    await planner_service.advance(root)
    group, final = sorted(await task_service.get_children(root.id), key=lambda t: t.data["plan_step"])
    assert final.paused
    discovery, = await task_service.get_children(group.id)
    assert discovery.status == TaskStatus.DISPATCH and not discovery.paused
    ctx = ResourceContext(agent_id=worker.id, task_id=discovery.id, runtime="internal")
    manifest = inventory(group.id)
    manifest["items"][0]["key"] = "inventory"  # Item keys cannot collide with discovery.
    if inventory_scheme == "data":
        created = await resource_create(ctx, "data://", json.dumps(manifest).encode(),
                                       name="Synthetic inventory")
        inventory_uri = created.uri
    else:
        # Persisted pre-migration discovery results retain verified Document aliases.
        from app.document import document_service
        legacy = await document_service.create_document(owner_agent_id=worker.id,
            title="Synthetic legacy inventory", content=json.dumps(manifest),
            task_id=discovery.id, document_format="dataset")
        inventory_uri = f"document://{legacy.id}"
    # The harness records successful file operations in the canonical Working Set.
    await upsert_working_resource(discovery.id, WorkingResource(
        resource_type="artifact" if inventory_scheme == "data" else "memory_document",
        role="collection_inventory", reference=inventory_uri,
        producer_task_id=discovery.id, metadata={"produced": True},
    ))
    await complete(discovery, result=json.dumps({"inventory_uri": inventory_uri}))
    await planner_service.resume_parent(discovery)
    group_id = group.id
    discovery_id = discovery.id
    canonical_dataset = inventory_scheme == "data"
    if canonical_dataset:
        assert native_plan.initial_collection_wave_supported()
    wave_states = []
    inventory_read_count = 0
    decode_wave = native_plan._decode_initial_collection_wave
    authorized_read = planner_collection.read_plan_inventory

    async def count_inventory_read(*args, **kwargs):
        nonlocal inventory_read_count
        inventory_read_count += 1
        return await authorized_read(*args, **kwargs)

    async def lose_wave_ack(process):
        receipt = await decode_wave(process)
        wave_states.append(receipt.state)
        if wave_states != ["installed"]:
            return receipt
        # PostgreSQL made all three checkpoints visible before any item
        # Task exists, even though the claimant has not received its ACK.
        async with get_db_session() as observe:
            persisted = await observe.get(Task, group_id)
            assert persisted.lease_token is not None and persisted.status == TaskStatus.PLAN
            assert persisted.plan["inventory"] == manifest and persisted.plan["inventory_uri"] == inventory_uri
            assert persisted.plan["inventory_revision"] == 1 and persisted.plan["cursor"] == 1
            assert [step["collection_key"] for step in persisted.plan["steps"][1:]] == [
                item["key"] for item in manifest["items"][:2]
            ]
            [only_discovery] = await task_service.get_children(group_id)
            assert only_discovery.id == discovery_id and only_discovery.status == TaskStatus.SUCCESS
        raise ConnectionError("Synthetic lost first collection wave acknowledgement")

    monkeypatch.setattr(planner_collection, "read_plan_inventory", count_inventory_read)
    if canonical_dataset:
        # A legacy Document may be adopted by the authorized reader in its
        # current transaction. Its journey need not use the SQLx boundary.
        monkeypatch.setattr(native_plan, "_decode_initial_collection_wave", lose_wave_ack)
    claim = await scheduler._claim_specific(group_id, priority=0)
    assert claim is not None
    await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
    await db.refresh(group)
    if canonical_dataset:
        assert wave_states == ["installed", "replayed"]
    assert inventory_read_count == 1
    children = sorted(await task_service.get_children(group.id), key=lambda t: t.data["plan_step"])
    assert await planner_service._working_set_completion_error(root) is not None
    assert len(children) == 3  # Discovery plus a bounded wave of two documents.
    assert children[1].status == TaskStatus.DISPATCH and not children[1].paused
    assert children[2].paused
    assert children[1].data["organization"] == organization
    assert children[2].data["organization"] == organization
    # Simulate a worker stopping after creating the wave but before activating its leaf.
    task_service.suspend(children[1], task_service.PAUSE_PLAN)
    await task_service.save(children[1])
    await planner_service.advance(group)
    assert not children[1].paused
    group_id, first_id, failed_id = group.id, children[1].id, children[2].id
    output = await resource_create(
        ResourceContext(agent_id=worker.id, task_id=first_id, runtime="internal"),
        "document://", b"<p>Synthetic converted content.</p>", name="Converted document",
    )
    await upsert_working_resource(first_id, WorkingResource(
        resource_type="memory_document", role="referenced_document:output", reference=output.uri,
        producer_task_id=first_id, metadata={"produced": True},
    ))
    await complete(children[1])
    await planner_service.advance(group)
    await complete(children[2], success=False, result="Provider failed")
    await planner_service.advance(group)
    await planner_service.advance(root)
    assert root.status == group.status == TaskStatus.ERROR
    assert final.data["plan_skipped"] is True
    cost_before_retry = root.cost

    # A later edit cannot silently replace the frozen work list.
    await resource_write(ctx, inventory_uri, json.dumps(inventory(group_id, 1)).encode(), expected_revision=1)
    await db.commit()
    db.expunge_all()
    root = await task_service.get_by_id(root_id)
    await task_service.retry(root.id, root.revision)
    await planner_service.advance(root)
    group = await task_service.get_by_id(group_id)
    first = await task_service.get_by_id(first_id)
    failed = await task_service.get_by_id(failed_id)
    assert first.status == TaskStatus.SUCCESS
    assert first.get_execution_result().result == "Verified item"
    assert failed.status == TaskStatus.DISPATCH and not failed.paused
    await complete(failed, cost=0.2)
    if canonical_dataset:
        assert native_plan.next_collection_wave_supported()
        next_wave_states = []
        decode_next_wave = native_plan._decode_next_collection_wave

        async def lose_next_wave_ack(process):
            receipt = await decode_next_wave(process)
            next_wave_states.append(receipt.state)
            if next_wave_states == ["installed"]:
                async with get_db_session() as observe:
                    persisted = await observe.get(Task, group_id)
                    assert persisted.plan["inventory"] == manifest
                    assert persisted.plan["inventory_uri"] == inventory_uri
                    assert persisted.plan["inventory_revision"] == 1
                    assert persisted.plan["cursor"] == 3 and len(persisted.plan["steps"]) == 5
                    assert [step["collection_key"] for step in persisted.plan["steps"][1:]] == [
                        item["key"] for item in manifest["items"][:4]
                    ]
                    children = await task_service.get_children(group_id)
                    assert {child.id for child in children} == {discovery_id, first_id, failed_id}
                raise ConnectionError("Synthetic lost committed post-discovery wave acknowledgement")
            return receipt

        monkeypatch.setattr(native_plan, "_decode_next_collection_wave", lose_next_wave_ack)
        await planner_service.resume_parent(failed)
        next_claim = await scheduler._claim_specific(group_id, priority=0)
        assert next_claim is not None
        await scheduler._run_claimed_action(next_claim[0], next_claim[1], next_claim[-1])
        await db.refresh(group)
        assert group.status == TaskStatus.PLAN and next_wave_states == ["installed", "replayed"]
    else:
        await planner_service.advance(group)
    await planner_service.advance(group)  # Spurious wake-up must not duplicate the wave.
    assert len(await task_service.get_children(group.id)) == 5
    for index in range(3, 6):
        children = sorted(await task_service.get_children(group.id), key=lambda t: t.data["plan_step"])
        await complete(children[index])
        await planner_service.advance(group)
    assert group.status == TaskStatus.SUCCESS
    all_children = await task_service.get_children(group.id)
    assert len(all_children) == 6
    assert len({child.id for child in all_children}) == 6
    await planner_service.advance(root)
    final = next(t for t in await task_service.get_children(root.id) if t.id != group.id)
    assert not final.paused
    await complete(final)
    await planner_service.advance(root)
    assert root.status == TaskStatus.SUCCESS
    assert root.cost == pytest.approx(cost_before_retry + 0.5)
    progress = await planner_service.get_progress(root.id)
    assert progress["done"] == progress["total"] == 7
    assert inventory_read_count == 1
    if canonical_dataset:
        assert wave_states == ["installed", "replayed"]


@pytest.mark.asyncio
@pytest.mark.parametrize("fence", ["revoked-receipt", "changed-discovery-result"])
async def test_first_wave_rechecks_discovery_proof_before_writing(inference_db, fence):
    from datetime import datetime, timedelta, timezone

    from sqlalchemy import update

    from app.task import native_plan
    from app.task.models import TaskAttempt
    from app.task.tests.test_budget import _agents

    db = inference_db
    worker, *_ = await _agents(db)
    now = datetime.now(timezone.utc)
    lease = uuid4()
    step = collection_step().model_dump()
    root = Task(id=uuid4(), label="Synthetic inventory root", status=TaskStatus.PLAN, paused=True,
                agent_id=worker.id, data={"pause_reasons": ["plan"]}, plan={"steps": [step], "cursor": 0})
    db.add(root)
    await db.flush()
    group = Task(id=uuid4(), label="Synthetic collection", status=TaskStatus.PLAN,
                 agent_id=worker.id, parent_id=root.id, data={"plan_step": 0}, lease_token=lease,
                 lease_expires_at=now + timedelta(minutes=1), plan={"steps": [{"label": "Discovery"}],
                    "cursor": 0, "collection": step["collection"], "item_tools": []})
    db.add(group)
    await db.flush()
    discovery = Task(label="Synthetic completed discovery", status=TaskStatus.SUCCESS,
                     agent_id=worker.id, parent_id=group.id, data={"plan_step": 0})
    uri = f"data://{uuid4()}"
    discovery.set_execution_result(ExecutionResult(prompt="", result=json.dumps({"inventory_uri": uri}), success=True))
    db.add_all([discovery, TaskAttempt(task_id=group.id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                      lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    await upsert_working_resource(discovery.id, WorkingResource(resource_type="artifact", role="collection_inventory",
        reference=uri, producer_task_id=discovery.id, metadata={"produced": True}))
    await db.commit()
    manifest = inventory(group.id)
    items = [
        {**PlanStep(label="Verify item", objective="<p>Verify the synthetic item.</p>").model_dump(),
         "collection_key": manifest["items"][0]["key"]},
    ]
    request = native_plan.initial_collection_wave_request(group, discovery, lease, root.id, 0,
        inventory=manifest, inventory_uri=uri, inventory_revision=1, wave_size=1, items=items)
    assert request is not None
    if fence == "revoked-receipt":
        await db.execute(update(Task).where(Task.id == root.id).values(
            data={**(root.data or {}), "working_set": {"resources": []}}))
    else:
        changed = ExecutionResult(prompt="", result=json.dumps({"inventory_uri": f"data://{uuid4()}"}), success=True)
        await db.execute(update(Task).where(Task.id == discovery.id).values(execution_result=changed.model_dump(mode="json")))
    await db.commit()

    assert await native_plan.initialize_collection_wave(request) == "stale"

    await db.refresh(group)
    assert group.lease_token == lease and group.plan == request["original_plan"]
    assert [row.id for row in await task_service.get_children(group.id)] == [discovery.id]


@pytest.mark.asyncio
@pytest.mark.parametrize("concurrent_change", ["terminal-feedback", "frozen-inventory"])
async def test_next_wave_requires_exact_terminal_item_and_frozen_manifest(inference_db, concurrent_change):
    from datetime import datetime, timedelta, timezone

    from sqlalchemy import update

    from app.task import native_plan
    from app.task.models import TaskAttempt
    from app.task.tests.test_budget import _agents

    db = inference_db
    worker, *_ = await _agents(db)
    step = collection_step().model_dump()
    root = Task(id=uuid4(), label="Synthetic inventory root", status=TaskStatus.PLAN, paused=True,
                agent_id=worker.id, data={"pause_reasons": ["plan"]}, plan={"steps": [step], "cursor": 0})
    db.add(root)
    await db.flush()
    group_id, lease = uuid4(), uuid4()
    manifest = inventory(group_id, 2)

    def item(index):
        return {**PlanStep(label="Verify item", objective="<p>Verify the synthetic item.</p>").model_dump(),
                "collection_key": manifest["items"][index]["key"]}

    now = datetime.now(timezone.utc)
    group = Task(id=group_id, label="Synthetic collection", status=TaskStatus.PLAN,
                 agent_id=worker.id, parent_id=root.id, data={"plan_step": 0}, lease_token=lease,
                 lease_expires_at=now + timedelta(minutes=1), plan={
                     "steps": [{"label": "Discovery"}, item(0)], "cursor": 1, "collection": step["collection"],
                     "inventory": manifest, "inventory_uri": f"data://{uuid4()}", "inventory_revision": 1,
                 })
    db.add(group)
    await db.flush()
    completed = Task(
        id=task_service.submission_identity(worker.id, f"collection:{group_id}:item:{manifest['items'][0]['key']}"),
        label="Verified synthetic item", status=TaskStatus.SUCCESS, feedback="Verified item",
        agent_id=worker.id, parent_id=group_id, data={"plan_step": 1},
    )
    completed.set_execution_result(ExecutionResult(prompt="", result="Verified item", success=True))
    db.add_all([completed, TaskAttempt(task_id=group_id, attempt_number=1, phase="PLAN", status="CLAIMED",
                                      lease_token=lease, worker_id="synthetic", started_at=now)])
    await db.commit()
    request = native_plan.next_collection_wave_request(group, completed, lease, root.id, 0, 1, 1, [item(1)])
    assert request is not None
    if concurrent_change == "terminal-feedback":
        await db.execute(update(Task).where(Task.id == completed.id).values(feedback="BLOCKED: output unverified"))
    else:
        altered = {**manifest, "items": [manifest["items"][0], {**manifest["items"][1], "label": "Changed item"}]}
        await db.execute(update(Task).where(Task.id == group_id).values(plan={**group.plan, "inventory": altered}))
    await db.commit()

    assert await native_plan.advance_collection_wave(request) == "stale"
    await db.refresh(group)
    assert group.lease_token == lease and group.plan["cursor"] == 1 and len(group.plan["steps"]) == 2
    assert [row.id for row in await task_service.get_children(group_id)] == [completed.id]


@pytest.mark.asyncio
@pytest.mark.parametrize("record_receipt", [False, True])
@pytest.mark.parametrize("source_kind", ["foreign_dataset", "html"])
async def test_inventory_requires_both_resource_receipt_and_read_permission(
    db, agents, memory_storage, monkeypatch, record_receipt, source_kind,
) -> None:
    from app.file_share import ResourceContext, resource_create
    from app.dataset.facade import DatasetNotFoundError

    worker, other = agents
    group = Task(label="Restricted collection", agent_id=worker.id, status=TaskStatus.PLAN,
                 plan={"collection": collection_step().collection.model_dump()})
    db.add(group)
    await db.flush()
    discovery = Task(label="Discovery", agent_id=worker.id, parent_id=group.id,
                     status=TaskStatus.SUCCESS)
    db.add(discovery)
    await db.commit()
    content = json.dumps(inventory(group.id))
    if source_kind == "foreign_dataset":
        created = await resource_create(
            ResourceContext(agent_id=other.id, runtime="internal"), "data://", content.encode(),
        )
    else:
        from html import escape
        created = await resource_create(
            ResourceContext(agent_id=worker.id, runtime="internal"), "document://",
            f"<pre>{escape(content)}</pre>".encode(),
        )
    discovery.set_execution_result(ExecutionResult(
        prompt="", result=json.dumps({"inventory_uri": created.uri}), success=True,
    ))
    monkeypatch.setattr(task_service.websocket, "emit", AsyncMock())
    if record_receipt:
        await upsert_working_resource(discovery.id, WorkingResource(
            resource_type="artifact", role="collection_inventory", reference=created.uri,
            producer_task_id=discovery.id, metadata={"produced": True},
        ))
    expected = DatasetNotFoundError if record_receipt and source_kind == "foreign_dataset" else ValueError
    with pytest.raises(expected):
        await planner_collection.freeze_inventory(group, discovery)
    assert "inventory" not in group.plan
    assert await task_service.get_children(discovery.id) == []


@pytest.mark.parametrize("wave_size", [7, 30])
def test_large_collection_waves_are_finite_and_empty_inventory_finishes(monkeypatch, wave_size) -> None:
    monkeypatch.setattr(planner_service.runtime_settings, "TASK_PLAN_MAX_LEAVES", wave_size)
    task = Task(label="Many records", plan={
        "collection": collection_step().collection.model_dump(),
        "inventory": inventory(uuid4(), 123), "steps": [{"label": "Discovery"}],
        "item_tools": ["file_read"], "item_effort": "standard",
    })
    sizes = []
    while True:
        before = len(task.plan["steps"])
        if not planner_collection.append_item_wave(task):
            break
        sizes.append(len(task.plan["steps"]) - before)
    assert max(sizes) == wave_size
    assert sum(sizes) == 123
    assert len({step["collection_key"] for step in task.plan["steps"][1:]}) == 123
    # Keep the complete treatment and exact input in each generated item task.
    for step, item in zip(task.plan["steps"][1:], task.plan["inventory"]["items"], strict=True):
        assert task.plan["collection"]["item_objective"] in step["objective"]
        assert item["inputs"]["source_uri"] in step["objective"]
        assert step["item_count"] == 1
        assert step["steps"] == [] and step["collection"] is None
    task.plan = {**task.plan, "inventory": inventory(uuid4(), 0), "steps": [{"label": "Discovery"}]}
    assert not planner_collection.append_item_wave(task)


@pytest.mark.asyncio
@pytest.mark.parametrize("status,held", [(TaskStatus.PLAN, True), (TaskStatus.ERROR, False), (TaskStatus.SUCCESS, False)])
async def test_late_planner_wakeup_cannot_restart_held_or_terminal_work(monkeypatch, status, held) -> None:
    task = Task(label="Stopped collection", status=status,
                paused=held, data={"pause_reasons": ["user"]} if held else None)
    build = AsyncMock()
    monkeypatch.setattr(planner_service, "_build_plan", build)
    await planner_service.advance(task)
    build.assert_not_awaited()
    assert task.status == status


def test_inventory_creation_cannot_satisfy_the_requested_file_deliverable() -> None:
    step = collection_step()
    step.tools = ["file_read"]
    step.artifact_policy = "none"
    root = Task(label="Create report", objective="Create a final .pdf file")
    with pytest.raises(ValueError, match="file-production"):
        planner_service._validate_plan_result_contract(root, Plan(steps=[step]))


@pytest.mark.asyncio
@pytest.mark.parametrize("leased", [False, True])
async def test_retry_waits_for_all_descendants_to_stop_and_release_their_lease(inference_db, leased) -> None:
    db = inference_db
    root = Task(label="Failed plan", status=TaskStatus.ERROR,
                plan={"steps": [{"label": "Item"}], "cursor": 0})
    db.add(root)
    await db.flush()
    child = Task(label="Pending shutdown", parent_id=root.id,
                 status=TaskStatus.ERROR if leased else TaskStatus.EXEC,
                 lease_token=uuid4() if leased else None)
    db.add(child)
    await db.commit()
    with pytest.raises(task_service.TaskEditConflict):
        await task_service.retry(root.id, root.revision)
    assert root.status == TaskStatus.ERROR
    assert child.status == (TaskStatus.ERROR if leased else TaskStatus.EXEC)
