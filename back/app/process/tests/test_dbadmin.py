"""Removed technical workflows are purged without touching business processes."""

import asyncio
from datetime import datetime, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
import pytest_asyncio
from sqlalchemy import func, select, text

from app.agent.models import Agent
from app.agent.execution_scope import admitted_scope, amend_scope
from app.process import dbadmin, technical_retirement
from app.process.models import ProcessDefinition, ProcessRun, ProcessRunEvent, ProcessStartJob
from app.process.tests.test_recovery import create_waiting_run
from app.services import ServiceModel
from app.services.authorization_models import ActionAuthorization
from app.task import runner, scheduler, task_service
from app.task.models import Task, TaskAmendment, TaskStatus
from core.database import NativePostgresError, get_db_session
from core.dbadmin import DbAdminRegistry
from core.dbadmin._internal.dataset_merge import run_native_reconciler
from core.dbadmin.datasource import DbAdminNativeReconciler
from core.user import UserModel
from core.util import normalize_html
from modules import load_dbadmin_contributions


_WORKFLOWS = [
    ("agent", "agent_admin", "avatar", dbadmin._purge_avatar_processes),
    ("service", "service_admin", "catalog_refresh", dbadmin._purge_catalog_refresh_processes),
]


@pytest.mark.asyncio
@pytest.mark.parametrize("service_code,engine_code,operation,purge", _WORKFLOWS)
@pytest.mark.parametrize("runtime,checkpoint", [
    (runtime, checkpoint) for runtime in ("legacy", "native")
    for checkpoint in ("none", "safe_internal", "blocked_internal")
] + [("dbadmin", "safe_internal")])
async def test_technical_retirement_resolves_deferred_instructions_before_any_parent_wake(
        dbadmin_db, waiting_run, service_code, engine_code, operation, purge, runtime, checkpoint, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await db.get(ProcessDefinition, run.process_id)
    definition.service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == service_code))
    definition.engine_process_id = f"{engine_code}:{run.launcher_agent_id}:{operation}"
    run.engine_code = engine_code
    approval = await _authorization(db, run)
    run.launch_snapshot = {**run.launch_snapshot, "authorization_permit": str(approval.id)}
    original_objective = normalize_html("Réaliser la synthèse initiale.")
    parent.objective = original_objective
    parent.feedback = "Old incomplete feedback"
    parent.last_error = "Old temporary diagnostic"
    parent.dispatch_result = {"old": True}
    parent.execution_result = {"old": True}
    scope = admitted_scope(parent.id, "Use [reference](console://documents/original.txt).")
    data = {**parent.data, "execution_scope": scope.model_dump(mode="json"), "amendment_count": 1}
    if checkpoint != "none":
        effects = [{"status": "completed", "effect_policy": "read", "tool_name": "file_list"}]
        if checkpoint == "blocked_internal":
            effects.append({"status": "started", "effect_policy": "non_idempotent", "tool_name": "synthetic_change"})
        data["_agent_run_checkpoint"] = {"schema_version": 1, "driver_code": "internal", "status": "interrupted",
            "runtime_run_id": "synthetic-retirement", "data": {"version": 5, "resume_safe": True, "effects": effects}}
        data["_agent_run_identity"] = {"driver_code": "internal"}
    parent.data = data
    first = ("previously ordered amendment", "Conserver le détail de [l’archive](console://documents/new?a=1&amp;b=2).")
    second = ("second ordered amendment", "Relire [l’archive](console://documents/new?a=1&b=2) et la conclusion.")
    rows = []
    for i, (key, instruction) in enumerate((first, second)):
        amendment = TaskAmendment(task_id=parent.id, source_kind="test", source_id="legacy-retirement",
            idempotency_key=key, disposition="AMEND_CURRENT", instruction=instruction,
            created_at=datetime(2026, 8, 2, 1, i, 3, tzinfo=timezone.utc))
        db.add(amendment)
        rows.append(amendment)
    await db.commit()
    parent_id, child_id, run_id, approval_id, definition_id = parent.id, child.id, run.id, approval.id, definition.id
    before = (parent.revision, child.revision)
    wakes = []
    published = []

    async def publish(task):
        published.append(task.id)
        if task.id == parent_id and checkpoint != "blocked_internal" and runtime == "native":
            async with get_db_session() as visible:
                durable = await visible.get(Task, parent_id)
                assert durable is not None and not durable.paused and "et la conclusion." in durable.objective
                assert await visible.get(ProcessRun, run_id) is None

    monkeypatch.setattr(task_service, "publish_updated", publish)
    monkeypatch.setattr(runner, "go_next", lambda task_id, *, fast: wakes.append((task_id, fast)))
    if runtime == "legacy":
        monkeypatch.setattr(dbadmin, "retire_technical", AsyncMock(return_value=False))

    async def retire():
        if runtime == "native":
            assert await technical_retirement.retire_technical(operation), "Rust must resolve a durable pending amendment"
        elif runtime == "dbadmin":
            registry = DbAdminRegistry()
            load_dbadmin_contributions(registry)
            steps = {step.key: step for step in registry.reconcilers}
            key = "app.process.remove_avatar_workflows" if operation == "avatar" else "app.process.remove_catalog_refresh_workflows"
            step = steps[key]
            assert isinstance(step, DbAdminNativeReconciler)
            assert step.depends_on == ("app.services.mandatory.services",)
            await run_native_reconciler(step)
        else:
            await purge(db)
            await db.commit()

    if runtime == "native" and checkpoint == "safe_internal":
        # A late failure must observe the staged changes before rejecting the
        # final delete, then leave no effect or scheduler hint visible.
        await db.execute(text("""
            CREATE FUNCTION public.reject_synthetic_avatar_amendment_retirement() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN
                IF NOT EXISTS (SELECT 1 FROM public.task_amendments amendment
                    JOIN public.tasks task ON task.id=amendment.task_id
                    WHERE amendment.source_id='legacy-retirement' AND amendment.applied_at IS NOT NULL
                    AND NOT task.paused AND task.objective LIKE '%et la conclusion.%') THEN
                    RAISE EXCEPTION 'Synthetic Avatar amendment not staged';
                END IF;
                RAISE EXCEPTION 'Synthetic Avatar retirement rollback';
            END; $$
        """))
        await db.execute(text("""
            CREATE TRIGGER reject_avatar_amendment_retirement BEFORE DELETE ON public.process_definitions
            FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_avatar_amendment_retirement()
        """))
        await db.commit()
        with pytest.raises(NativePostgresError, match="Synthetic Avatar retirement rollback"):
            await retire()
        await db.refresh(parent)
        await db.refresh(child)
        await db.refresh(approval)
        for row in rows:
            await db.refresh(row)
        assert not published and not wakes and (parent.revision, child.revision) == before
        assert parent.paused and child.paused and child.status == TaskStatus.DISPATCH
        assert approval.status == "executing" and all(row.applied_at is None for row in rows)
        assert parent.objective == original_objective and parent.data == data
        assert await db.get(ProcessRun, run_id, populate_existing=True) is not None
        await db.execute(text("DROP TRIGGER reject_avatar_amendment_retirement ON public.process_definitions"))
        await db.execute(text("DROP FUNCTION public.reject_synthetic_avatar_amendment_retirement()"))
        await db.commit()

    await retire()
    await db.refresh(parent)
    await db.refresh(child)
    await db.refresh(approval)
    for row in rows:
        await db.refresh(row)
    assert approval.status == "failed"
    assert await db.get(ProcessRun, run_id, populate_existing=True) is None
    assert await db.get(ProcessDefinition, definition_id, populate_existing=True) is None
    assert child.status == TaskStatus.ERROR and child.data["resolved_by_task_id"] == f"process:{run_id}"
    assert parent.data.get("_agent_run_checkpoint") == data.get("_agent_run_checkpoint")
    assert parent.data.get("_agent_run_identity") == data.get("_agent_run_identity")
    if checkpoint == "blocked_internal":
        assert parent.paused and parent.objective == original_objective
        assert parent.last_error == "Pending instruction cannot yet be applied: The driver cannot safely amend the current execution checkpoint."
        assert parent.data == data and all(row.applied_at is None for row in rows)
        assert not child.data.get("fanned_in") and not wakes
        assert (parent.revision, child.revision) == (before[0]+1, before[1]+1)
    else:
        expected_scope = scope
        for key, instruction in (first, second):
            expected_scope = amend_scope(expected_scope, instruction, f"galaris://task/{parent.id}/amendment/{key}")
        after_first = normalize_html(f"{original_objective}\n\nAdditional instructions received after this Task was created:"
                                     f"\n- {first[1]}")
        assert parent.objective == normalize_html(f"{after_first}\n- {second[1]}")
        assert parent.objective_media_type == "text/html"
        assert parent.data["execution_scope"] == expected_scope.model_dump(mode="json")
        assert parent.data["amendment_count"] == 3 and all(row.applied_at is not None for row in rows)
        assert parent.feedback is None and parent.last_error is None and parent.execution_result is None and parent.dispatch_result is None
        retirement_message = "Avatar generation" if operation == "avatar" else "Catalogue refresh"
        assert not parent.paused and child.data["fanned_in"] and retirement_message in parent.data["collab_context"]
        assert wakes == ([] if runtime == "dbadmin" else [(parent_id, True)])
        assert (parent.revision, child.revision) == (before[0]+1, before[1]+2)
    state = (parent.revision, parent.data, child.revision, child.data, *[row.applied_at for row in rows], wakes[:])
    await db.commit()
    await retire()
    await db.refresh(parent)
    await db.refresh(child)
    for row in rows:
        await db.refresh(row)
    assert (parent.revision, parent.data, child.revision, child.data, *[row.applied_at for row in rows], wakes) == state
    assert child.id == child_id
    if runtime == "dbadmin":
        assert not published and not wakes
        await db.commit()
        # Installation uses the durable claim predicate on its first scan,
        # not the optional in-process hint used by the interactive command.
        claimed = await scheduler._claim_specific(parent_id, priority=0)
        assert claimed is not None
        assert await scheduler._claim_specific(parent_id, priority=0) is None


@pytest_asyncio.fixture
async def waiting_run(dbadmin_db, monkeypatch):
    owner = UserModel(email="synthetic-process-retirement@example.test", hashed_password="synthetic-unused")
    return await create_waiting_run(dbadmin_db, monkeypatch, owner=owner)


async def _authorization(db, run, *, status="executing"):
    agent_id = run.launcher_agent_id
    owner = await db.scalar(select(Agent.user_id).where(Agent.id == agent_id))
    approval = ActionAuthorization(
        id=uuid4(), operation_key=uuid4().hex, agent_id=agent_id, approver_user_id=owner,
        source="domain", capability_kind="tool", capability_name="synthetic_technical_workflow",
        runtime="internal", context_key=f"task:{run.task_id}", fingerprint="a" * 64,
        configuration_fingerprint="b" * 64, policy_source="test", mode="ask", status=status,
        policy_version=1, preview="Synthetic", dispatch_expected=True,
        encrypted_receipt="synthetic-existing-receipt", encrypted_arguments="synthetic-old-arguments",
    )
    db.add(approval)
    return approval


@pytest.mark.asyncio
@pytest.mark.parametrize("archived_definition", [False, True])
@pytest.mark.parametrize("service_code,engine_code,operation,purge", _WORKFLOWS)
@pytest.mark.parametrize("runtime", ["legacy", "native", "dbadmin"])
async def test_technical_purge_removes_history_and_jobs_wakes_waiter_and_preserves_other_workflows(
        dbadmin_db, waiting_run, archived_definition, service_code, engine_code, operation, purge, runtime, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == service_code))
    definition = await db.get(ProcessDefinition, run.process_id)
    definition.service_id = tool.id
    definition.engine_process_id = f"{engine_code}:{run.launcher_agent_id}:{operation}"
    if archived_definition:
        definition.deleted_at = datetime.now(timezone.utc)
    run.engine_code = engine_code
    child.data = {**child.data, "language": "fr"}
    parent.data = {**parent.data, "language": "en", "collab_rounds": 2, "collab_context": "Earlier contribution"}
    definition_id, run_id, agent_id = definition.id, run.id, run.launcher_agent_id
    unrelated = ProcessDefinition(agent_id=agent_id, service_id=tool.id,
        engine_process_id="synthetic-business-workflow", label="Synthetic business workflow")
    quiescent = ProcessDefinition(agent_id=agent_id, service_id=tool.id,
        engine_process_id=f"{engine_code}:0:{operation}", label="Synthetic eligible workflow")
    db.add_all([unrelated, quiescent])
    await db.flush()
    other_run = ProcessRun(process_id=unrelated.id, launcher_agent_id=agent_id, engine_code="fake",
        correlation_id=uuid4().hex, callback_token=uuid4().hex, status="success", output={"kept": True})
    archived = ProcessRun(process_id=definition_id, launcher_agent_id=agent_id, engine_code=engine_code,
        correlation_id=uuid4().hex, callback_token=uuid4().hex, status="success",
        deleted_at=datetime.now(timezone.utc))
    sibling = Task(parent_id=parent.id, agent_id=agent_id, status=TaskStatus.SUCCESS,
        label="Synthetic completed collaborator", data={"delegated": True, "objective_blocker": "Synthetic blocker"},
        feedback="Synthetic retained result", cost=0.25)
    db.add_all([other_run, archived, sibling, ProcessStartJob(run_id=run_id),
                ProcessRunEvent(run_id=run_id, source="test", event_type="synthetic", payload={})])
    await db.commit()
    other_run_id, unrelated_id, quiescent_id = other_run.id, unrelated.id, quiescent.id
    before_revisions = (parent.revision, child.revision, sibling.revision)
    publish = task_service.publish_updated
    notifications = []
    wakes = []

    async def observe_publish(task):
        if runtime == "native":
            async with get_db_session() as visible:
                assert await visible.get(ProcessRun, run_id) is None
                assert (await visible.get(Task, child.id)).status == TaskStatus.ERROR
                assert not (await visible.get(Task, parent.id)).paused
        notifications.append(task.id)
        await publish(task)

    monkeypatch.setattr(task_service, "publish_updated", observe_publish)
    monkeypatch.setattr(runner, "go_next", lambda task_id, *, fast: wakes.append((task_id, fast)))
    if runtime in {"native", "dbadmin"}:
        monkeypatch.setattr(dbadmin, "_purge_technical_processes", AsyncMock(
            side_effect=AssertionError("A proven Process await must not run through compatibility")))
    else:
        monkeypatch.setattr(dbadmin, "retire_technical", AsyncMock(return_value=False))

    async def retire():
        if runtime != "dbadmin":
            await purge(db)
            return
        registry = DbAdminRegistry()
        load_dbadmin_contributions(registry)
        key = "app.process.remove_avatar_workflows" if operation == "avatar" else "app.process.remove_catalog_refresh_workflows"
        step = next(step for step in registry.reconcilers if step.key == key)
        assert isinstance(step, DbAdminNativeReconciler)
        assert step.depends_on == ("app.services.mandatory.services",)
        await run_native_reconciler(step)

    await retire()
    await db.commit()
    await db.refresh(parent)
    await db.refresh(child)
    await db.refresh(sibling)
    assert not parent.paused and child.status == TaskStatus.ERROR
    assert child.data["resolved_by_task_id"] == f"process:{run_id}"
    assert (parent.revision, child.revision, sibling.revision) == (
        before_revisions[0] + 1, before_revisions[1] + 2, before_revisions[2] + 1)
    assert child.feedback.startswith("Le processus recovery est terminé avec le statut error.")
    assert child.lifecycle_timing["state"] == "finished" and parent.lifecycle_timing["state"] == "queue"
    assert child.data["fanned_in"] and sibling.data["fanned_in"]
    assert sibling.cost == 0.25
    context = parent.data["collab_context"]
    assert context.startswith("Earlier contribution\n\nResults from delegated or requested work follow.")
    assert context.index(f"galaris://task/{child.id}, ERROR") < context.index(f"galaris://task/{sibling.id}, BLOCKED")
    assert "Synthetic blocker\n\nSynthetic retained result" in context
    assert parent.data["collab_rounds"] == 3
    expected_notifications = [] if runtime == "dbadmin" else [child.id, parent.id]
    expected_wakes = [] if runtime == "dbadmin" else [(parent.id, True)]
    assert notifications == expected_notifications and wakes == expected_wakes
    assert await db.scalar(select(func.count()).select_from(ProcessDefinition).where(
        ProcessDefinition.id == definition_id).execution_options(include_historized=True)) == 0
    assert await db.scalar(select(func.count()).select_from(ProcessRun).where(
        ProcessRun.process_id == definition_id).execution_options(include_historized=True)) == 0
    assert await db.scalar(select(func.count()).select_from(ProcessStartJob).where(ProcessStartJob.run_id == run_id)) == 0
    assert await db.scalar(select(func.count()).select_from(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id)) == 0
    assert await db.get(ProcessDefinition, quiescent_id, populate_existing=True) is None
    await db.refresh(other_run)
    assert other_run.id == other_run_id and other_run.output == {"kept": True}
    assert (await db.get(ProcessDefinition, unrelated_id)).engine_process_id == "synthetic-business-workflow"
    await retire()
    await db.commit()
    await db.refresh(other_run)
    assert other_run.status == "success"
    assert notifications == expected_notifications and wakes == expected_wakes
    if runtime == "dbadmin":
        # The next scheduler scan, which does not live in the DbAdmin
        # process, must claim the committed continuation exactly once.
        assert await scheduler._claim_specific(parent.id, priority=0) is not None
        assert await scheduler._claim_specific(parent.id, priority=0) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("service_code,engine_code,operation,purge", _WORKFLOWS)
@pytest.mark.parametrize("runtime", ["legacy", "native"])
async def test_quiescent_retirement_matches_legacy_and_rolls_back_a_failed_definition_delete(
        dbadmin_db, waiting_run, service_code, engine_code, operation, purge, runtime, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    run_id, definition_id = run.id, run.process_id
    definition = await db.get(ProcessDefinition, definition_id)
    original_service = definition.service_id
    tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == service_code))
    definition.service_id = tool.id
    definition.engine_process_id = f"{engine_code}:{run.launcher_agent_id}:{operation}"
    run.status = "success"
    run.await_resolved_at = datetime.now(timezone.utc)
    run.launch_snapshot = {"authorization_permit": ""}
    archived = ProcessDefinition(service_id=tool.id, engine_process_id=definition.engine_process_id,
        label="Synthetic second retired workflow", deleted_at=datetime.now(timezone.utc))
    near_match = ProcessDefinition(service_id=tool.id, engine_process_id=f"{definition.engine_process_id}:v2",
        label="Synthetic near match")
    other_service = ProcessDefinition(service_id=original_service, engine_process_id=definition.engine_process_id,
        label="Synthetic wrong Service")
    db.add_all([archived, near_match, other_service])
    await db.flush()
    archived_run = ProcessRun(process_id=archived.id, launcher_agent_id=run.launcher_agent_id,
        engine_code=engine_code, correlation_id=uuid4().hex, callback_token="synthetic-token",
        status="running", deleted_at=datetime.now(timezone.utc), await_task_id=child.id,
        launch_snapshot={"authorization_permit": "not-a-real-permit"})
    db.add_all([archived_run, ProcessStartJob(run_id=run_id),
                ProcessRunEvent(run_id=run_id, source="test", event_type="synthetic", payload={})])
    identities = (definition.id, archived.id, near_match.id, other_service.id)
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_technical_retirement() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'Synthetic Process retirement failure'; END; $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_technical_retirement BEFORE DELETE ON public.process_definitions FOR EACH ROW
        WHEN (OLD.label = 'Synthetic second retired workflow')
        EXECUTE FUNCTION public.reject_synthetic_technical_retirement()
    """))
    await db.commit()

    if runtime == "native":
        legacy = AsyncMock(side_effect=AssertionError("Quiescent retirement must not enter the legacy handler"))
        monkeypatch.setattr(dbadmin, "_purge_technical_processes", legacy)
        failure = NativePostgresError
    else:
        monkeypatch.setattr(dbadmin, "retire_technical", AsyncMock(return_value=False))
        from sqlalchemy.exc import DBAPIError
        failure = DBAPIError

    async def snapshot():
        rows = (await db.execute(text("""
            SELECT d.id, d.xmin::text, r.id AS run_id, r.xmin::text AS run_version
            FROM public.process_definitions d LEFT JOIN public.process_runs r ON r.process_id = d.id
            WHERE d.id = ANY(:ids) ORDER BY d.id, r.id
        """), {"ids": list(identities)})).all()
        jobs = await db.scalar(select(func.count()).select_from(ProcessStartJob).where(ProcessStartJob.run_id == run_id))
        events = await db.scalar(select(func.count()).select_from(ProcessRunEvent).where(ProcessRunEvent.run_id == run_id))
        return rows, jobs, events

    before = await snapshot()
    with pytest.raises(failure, match="Synthetic Process retirement failure"):
        await purge(db)
    await db.rollback()
    assert await snapshot() == before

    await db.execute(text("DROP TRIGGER reject_technical_retirement ON public.process_definitions"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_technical_retirement()"))
    await db.commit()
    await purge(db)
    await db.commit()
    await db.refresh(parent)
    await db.refresh(child)
    assert parent.paused and child.paused and child.status == TaskStatus.DISPATCH
    expected = ([row for row in before[0] if row.id in identities[2:]], 0, 0)
    assert await snapshot() == expected
    await purge(db)
    await db.commit()
    assert await snapshot() == expected


@pytest.mark.asyncio
@pytest.mark.parametrize("service_code,engine_code,operation,purge", _WORKFLOWS)
async def test_native_retirement_finishes_deferred_approvals_in_the_same_transaction(
        dbadmin_db, waiting_run, service_code, engine_code, operation, purge, monkeypatch):
    db = dbadmin_db
    original, _, _ = waiting_run
    agent_id = original.launcher_agent_id
    definition = await db.get(ProcessDefinition, original.process_id)
    definition.service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == service_code))
    definition.engine_process_id = f"{engine_code}:{agent_id}:{operation}"
    definition_id = definition.id
    original.await_task_id = None

    approvals = []
    for run_state, authorization_state, expected in [
        ("success", "executing", "completed"),
        ("running", "executing", "failed"),
        ("waiting", "outcome_unknown", "outcome_unknown"),
        ("error", "approved", "approved"),
        ("cancelled", "completed", "completed"),
    ]:
        run = ProcessRun(process_id=definition_id, launcher_agent_id=agent_id, engine_code=engine_code,
            correlation_id=uuid4().hex, callback_token="synthetic-token", status=run_state)
        approval = await _authorization(db, original, status=authorization_state)
        # Older code accepted more than one textual spelling of the same UUID.
        run.launch_snapshot = {"authorization_permit": approval.id.urn if run_state == "success" else str(approval.id)}
        approvals.append((approval.id, authorization_state, expected))
        db.add(run)
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_authorized_retirement() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'Synthetic authorized retirement failure'; END; $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_authorized_retirement BEFORE DELETE ON public.process_definitions
        FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_authorized_retirement()
    """))
    await db.commit()
    monkeypatch.setattr(dbadmin, "_purge_technical_processes",
        AsyncMock(side_effect=AssertionError("Authorizations without an open Task wait must retire in Rust")))

    async def evidence():
        return {row.id: (row.status, row.finished_at, row.encrypted_receipt, row.encrypted_arguments)
            for row in (await db.execute(select(ActionAuthorization.id, ActionAuthorization.status,
                ActionAuthorization.finished_at, ActionAuthorization.encrypted_receipt,
                ActionAuthorization.encrypted_arguments).where(
                    ActionAuthorization.id.in_([identifier for identifier, _, _ in approvals])))).all()}

    before = await evidence()
    with pytest.raises(NativePostgresError, match="Synthetic authorized retirement failure"):
        await purge(db)
    assert await evidence() == before
    assert await db.scalar(select(ProcessDefinition.id).where(ProcessDefinition.id == definition_id)) == definition_id

    await db.execute(text("DROP TRIGGER reject_authorized_retirement ON public.process_definitions"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_authorized_retirement()"))
    await db.commit()
    await purge(db)
    after = await evidence()
    assert await db.scalar(select(ProcessDefinition.id).where(ProcessDefinition.id == definition_id)) is None
    for identifier, old_status, new_status in approvals:
        if old_status == new_status:
            assert after[identifier] == before[identifier]
        else:
            status, finished_at, receipt, arguments = after[identifier]
            assert status == new_status and finished_at is not None
            assert receipt == before[identifier][2] and arguments is None
    await purge(db)
    assert await evidence() == after


@pytest.mark.asyncio
@pytest.mark.parametrize("candidate_change", ["status", "waiter", "permit"])
async def test_retirement_rechecks_a_run_updated_while_acquiring_its_lock(
        dbadmin_db, committed_database, waiting_run, candidate_change):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await db.get(ProcessDefinition, run.process_id)
    definition.service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "agent"))
    definition.engine_process_id = f"agent_admin:{run.launcher_agent_id}:avatar"
    run.status = "success"
    run.await_task_id = None
    approval = await _authorization(db, run)
    permit_id = approval.id
    run_id = run.id
    if candidate_change != "permit":
        run.launch_snapshot = {"authorization_permit": str(permit_id)}
    await db.commit()
    changed = {
        "status": ("status", "running"),
        "waiter": ("await_task_id", child.id),
        "permit": ("launch_snapshot", {"authorization_permit": str(permit_id)}),
    }[candidate_change]
    setattr(run, *changed)
    await db.flush()

    async with asyncio.TaskGroup() as group:
        retirement = group.create_task(technical_retirement.retire_technical("avatar"))
        try:
            async with asyncio.timeout(5), committed_database() as observer:
                while not await observer.scalar(text("""
                    SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                      AND query LIKE '%WITH runs AS MATERIALIZED%' AND wait_event_type='Lock')
                """)):
                    assert not retirement.done()
                    await observer.rollback()
                    await asyncio.sleep(.01)
            await db.commit()
        finally:
            await db.rollback()
    assert retirement.result() is True
    assert await db.scalar(select(ActionAuthorization.status).where(
        ActionAuthorization.id == permit_id)) == {
            "status": "failed", "permit": "completed", "waiter": "completed",
        }[candidate_change]
    assert await db.scalar(select(ProcessRun.id).where(ProcessRun.id == run_id)) is None
    await db.refresh(child)
    await db.refresh(parent)
    if candidate_change == "waiter":
        assert not parent.paused and child.status == TaskStatus.SUCCESS
    else:
        assert parent.paused and child.status == TaskStatus.DISPATCH


@pytest.mark.asyncio
@pytest.mark.parametrize("hold", ["user", "clarify", "sibling"])
async def test_retired_process_does_not_clear_other_task_waits(
        dbadmin_db, waiting_run, hold, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await db.get(ProcessDefinition, run.process_id)
    definition.service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "agent"))
    definition.engine_process_id = f"agent_admin:{run.launcher_agent_id}:avatar"
    if hold == "sibling":
        db.add(Task(parent_id=parent.id, agent_id=parent.agent_id, status=TaskStatus.DISPATCH,
            label="Synthetic pending sibling", data={"delegated": True}))
    else:
        parent.data = {**parent.data, "pause_reasons": ["await", hold]}
    await db.commit()
    old_parent_revision = parent.revision
    wakes = []
    monkeypatch.setattr(runner, "go_next", lambda task_id, *, fast: wakes.append((task_id, fast)))
    monkeypatch.setattr(dbadmin, "_purge_technical_processes", AsyncMock(
        side_effect=AssertionError("Existing holds do not require compatibility")))
    await dbadmin._purge_avatar_processes(db)
    await db.refresh(parent)
    await db.refresh(child)
    assert child.status == TaskStatus.ERROR and not child.paused and parent.paused
    if hold == "clarify":
        assert parent.data["pause_reasons"] == ["clarify"]
        assert parent.revision == old_parent_revision + 1 and child.data["fanned_in"]
        assert wakes == [(parent.id, True)]  # Hint only; the durable clarification still bars a claim.
    else:
        assert parent.revision == old_parent_revision and not child.data.get("fanned_in")
        assert not wakes
