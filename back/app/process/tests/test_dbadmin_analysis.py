"""Transfer old analysis identities without replaying or rebilling their inference."""

from datetime import datetime, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from sqlalchemy import select, text
from sqlalchemy.exc import DBAPIError

from app.llm.models import LLMCall, LLMCallEvent, LLMDocumentAnalysis, LLMInference, LLMInferenceAttempt
from app.process import dbadmin
from app.process.models import ProcessDefinition, ProcessRun
from app.process.tests.test_dbadmin import waiting_run as waiting_run
from app.services import ServiceModel
from app.task import runner, scheduler
from app.task.models import TaskAmendment, TaskStatus
from core.database import NativePostgresError
from core.i18n import render_prompt, t
from core.dbadmin import DbAdminFatalError, DbAdminReconciler, DbAdminRegistry
from core.dbadmin._internal.dataset_merge import run_native_reconciler
from core.dbadmin.actions import run_reconciler
from core.dbadmin.datasource import DbAdminNativeReconciler
from modules import load_dbadmin_contributions


async def _select_legacy_analysis(db, run):
    definition = await db.get(ProcessDefinition, run.process_id)
    definition.service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "galaris"))
    definition.engine_process_id = f"galaris:{run.launcher_agent_id}:document_analysis"
    return definition


async def _related_inference(db, run, authority):
    request = {"process_run_id": str(run.id), "purpose": "process.document_analysis", "keep": ["original"]}
    inference = LLMInference(id=uuid4(), request=request, authority=authority, status="completed",
        generation=3, revision=9, event_sequence=4)
    db.add(inference)
    await db.flush()
    return inference


async def _run_compiled_reconciler():
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    step = next(step for step in registry.reconcilers if step.key == "app.process.move_document_analyses")
    assert isinstance(step, DbAdminNativeReconciler)
    assert step.depends_on == ("app.services.mandatory.services",)
    await run_native_reconciler(step)


async def _observe_versions(db, identities):
    return (await db.execute(text("""
        SELECT 'definition', id::text, xmin::text FROM public.process_definitions WHERE id = ANY(:definitions)
        UNION ALL SELECT 'run', id::text, xmin::text FROM public.process_runs WHERE id = ANY(:runs)
        UNION ALL SELECT 'analysis', id::text, xmin::text FROM public.llm_document_analyses WHERE id = ANY(:runs)
        UNION ALL SELECT 'inference', id::text, xmin::text FROM public.llm_inferences WHERE id = :inference
        UNION ALL SELECT 'attempt', id::text, xmin::text FROM public.llm_inference_attempts WHERE id = :attempt
        UNION ALL SELECT 'call', id::text, xmin::text FROM public.llm_calls WHERE id = :call
        UNION ALL SELECT 'event', id::text, xmin::text FROM public.llm_call_events WHERE id = :event
        ORDER BY 1, 2
    """), identities)).all()


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ["legacy", "native", "dbadmin"])
async def test_analysis_transfer_preserves_paid_history_and_replays_idempotently(
        dbadmin_db, waiting_run, runtime, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await db.get(ProcessDefinition, run.process_id)
    original_service = definition.service_id
    definition = await _select_legacy_analysis(db, run)
    run.status = "success"
    run.await_resolved_at = datetime.now(timezone.utc)
    run.idempotency_key = "synthetic-active-analysis"
    run.input = {"source": "document://synthetic-document"}
    run.output = {"answer": "Synthetic original answer"}
    run.engine_metadata = {"checkpoint": {"next": 2}}
    run.launch_snapshot = {"claimed": False, "workflow_id": "synthetic-frozen"}

    inf = await _related_inference(db, run, {"user": 123, "proof": "synthetic-authority"})
    attempt = LLMInferenceAttempt(id=uuid4(), inference_id=inf.id, number=3,
        status="completed", result={"text": "Synthetic paid result"}, final_sequence=4)
    db.add(attempt)
    await db.flush()
    call = LLMCall(id=uuid4(), inference_attempt_id=attempt.id, process_run_id=run.id,
        purpose="process.document_analysis", agent_id=run.launcher_agent_id, status="success",
        cost=0.25, inference_cost=0.3, total_tokens=81, response_text="Synthetic paid result",
        usage={"_galaris_cost": {"source": "synthetic"}})
    db.add(call)
    await db.flush()
    event = LLMCallEvent(id=uuid4(), call_id=call.id, inference_id=inf.id, sequence=4,
        inference_sequence=4, payload={"kind": "result", "identity": "synthetic"})
    db.add(event)

    archived = ProcessDefinition(service_id=definition.service_id, engine_process_id=definition.engine_process_id,
        label="Synthetic archived analysis definition", deleted_at=datetime.now(timezone.utc))
    wrong_service = ProcessDefinition(service_id=original_service, engine_process_id=definition.engine_process_id,
        label="Synthetic unrelated Service definition")
    business = ProcessDefinition(service_id=definition.service_id, engine_process_id=f"{definition.engine_process_id}:v2",
        label="Synthetic business near match")
    db.add_all([archived, wrong_service, business])
    await db.flush()

    def new_run(definition, key, *, status, **fields):
        return ProcessRun(id=uuid4(), process_id=definition.id, launcher_agent_id=run.launcher_agent_id,
            engine_code="galaris", correlation_id=uuid4().hex, callback_token="synthetic-token",
            idempotency_key=key, status=status, **fields)

    archived_run = new_run(archived, "synthetic-reusable-after-archive", status="unknown",
        error_code="synthetic-error", error_message="")
    queued = new_run(definition, "synthetic-queued-analysis", status="queued")
    already_imported = new_run(definition, "synthetic-original-identical-id", status="success")
    db.add_all([archived_run, queued, already_imported, LLMDocumentAnalysis(
        id=already_imported.id, agent_id=run.launcher_agent_id, status="success",
        input={"kept": True}, authority={"kept": True}, output={"kept": True},
    )])
    ids = {"definitions": [definition.id, archived.id, wrong_service.id, business.id],
           "runs": [run.id, archived_run.id, queued.id, already_imported.id],
           "inference": inf.id, "attempt": attempt.id, "call": call.id, "event": event.id}
    task_id, expected_inputs, expected_checkpoint, expected_output = run.task_id, run.input, run.engine_metadata, run.output
    await db.execute(text("""
        CREATE FUNCTION public.reject_synthetic_analysis_move() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'Synthetic analysis final deletion failure'; END; $$
    """))
    await db.execute(text("""
        CREATE TRIGGER reject_analysis_move BEFORE DELETE ON public.process_definitions FOR EACH ROW
        WHEN (OLD.label = 'Synthetic archived analysis definition')
        EXECUTE FUNCTION public.reject_synthetic_analysis_move()
    """))
    await db.commit()

    if runtime in {"native", "dbadmin"}:
        monkeypatch.setattr(dbadmin, "_move_document_analyses_legacy", AsyncMock(
            side_effect=AssertionError("Eligible analysis must not reach compatibility")))
        error = DbAdminFatalError if runtime == "dbadmin" else NativePostgresError
        diagnostic = "delete migrated analysis Process definition: SQLSTATE P0001"
    else:
        monkeypatch.setattr(dbadmin, "move_document_analyses", AsyncMock(return_value=False))
        error, diagnostic = DBAPIError, "Synthetic analysis final deletion failure"

    async def transfer():
        if runtime == "dbadmin":
            await _run_compiled_reconciler()
        else:
            reconciler = DbAdminReconciler("app.process.move_document_analyses", dbadmin._move_document_analyses)
            assert not await run_reconciler(reconciler)

    before = await _observe_versions(db, ids)
    with pytest.raises(error, match=diagnostic):
        if runtime == "dbadmin":
            await _run_compiled_reconciler()
        else:
            await dbadmin._move_document_analyses(db)
    await db.rollback()
    assert await _observe_versions(db, ids) == before
    await db.execute(text("DROP TRIGGER reject_analysis_move ON public.process_definitions"))
    await db.execute(text("DROP FUNCTION public.reject_synthetic_analysis_move()"))
    await db.commit()

    # The same entry point is used by DbAdmin's dependency planner after mandatory Services.
    await transfer()
    migrated = [await db.get(LLMDocumentAnalysis, identity, populate_existing=True) for identity in ids["runs"]]
    analysis, old, newly_queued, existing = migrated
    assert (analysis.id, analysis.task_id, analysis.idempotency_key, analysis.status) == (
        ids["runs"][0], task_id, "synthetic-active-analysis", "success")
    assert analysis.input == expected_inputs and analysis.checkpoint == expected_checkpoint and analysis.output == expected_output
    assert analysis.dispatch == {"claimed": True, "workflow_id": "synthetic-frozen"}
    assert analysis.authority == {"user": 123, "proof": "synthetic-authority"} and analysis.error is None
    assert old.status == "unknown" and old.idempotency_key is None and old.dispatch == {"claimed": False}
    assert old.error == {"code": "synthetic-error", "message": "Analysis failed"}
    assert newly_queued.status == "running" and newly_queued.authority == {}
    assert existing.input == existing.authority == existing.output == {"kept": True}

    await db.refresh(inf)
    await db.refresh(call)
    await db.refresh(attempt)
    await db.refresh(event)
    await db.refresh(parent)
    await db.refresh(child)
    assert inf.request == {"process_run_id": None, "purpose": "document.analysis", "keep": ["original"]}
    assert (inf.generation, inf.revision, inf.event_sequence) == (3, 9, 4)
    assert (call.process_run_id, call.purpose, call.inference_attempt_id) == (None, "document.analysis", attempt.id)
    assert (call.cost, call.inference_cost, call.total_tokens) == (0.25, 0.3, 81)
    assert call.usage == {"_galaris_cost": {"source": "synthetic"}}
    assert attempt.result == {"text": "Synthetic paid result"} and event.payload["identity"] == "synthetic"
    assert parent.paused and child.paused
    after = await _observe_versions(db, ids)
    assert not any(kind == "run" for kind, _, _ in after)
    assert {int(identity) for kind, identity, _ in after if kind == "definition"} == set(ids["definitions"][2:])
    await db.commit()
    await transfer()
    assert await _observe_versions(db, ids) == after


@pytest.mark.asyncio
@pytest.mark.parametrize("runtime", ["legacy", "native", "dbadmin"])
async def test_live_analysis_adoption_keeps_its_paid_receipt_and_resolves_terminal_success(
        dbadmin_db, waiting_run, runtime, monkeypatch):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await _select_legacy_analysis(db, run)
    run.status = "success"
    run.output = {"answer": "Résultat synthétique", "details": {"n": 2, "ok": True}}
    run.launch_snapshot = {"process_label": "Analyse synthétique", "workflow_id": "different"}
    child.data = {**child.data, "language": "fr"}
    call = LLMCall(id=uuid4(), process_run_id=run.id, purpose="process.document_analysis",
        agent_id=run.launcher_agent_id, status="success", cost=0.25, response_text="Existing paid result")
    db.add(call)
    run_id, definition_id = run.id, definition.id
    wakes = []
    monkeypatch.setattr(runner, "go_next", lambda task_id, *, fast: wakes.append((task_id, fast)))
    if runtime in {"native", "dbadmin"}:
        monkeypatch.setattr(dbadmin, "_move_document_analyses_legacy", AsyncMock(
            side_effect=AssertionError("A proven live analysis must use Rust")))
        await db.execute(text("""
            CREATE FUNCTION public.reject_synthetic_live_analysis_move() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'Synthetic live analysis final deletion failure'; END; $$
        """))
        await db.execute(text("""
            CREATE TRIGGER reject_live_analysis_move BEFORE DELETE ON public.process_definitions FOR EACH ROW
            EXECUTE FUNCTION public.reject_synthetic_live_analysis_move()
        """))
    else:
        monkeypatch.setattr(dbadmin, "move_document_analyses", AsyncMock(return_value=False))
    await db.commit()
    revisions = (parent.revision, child.revision)
    if runtime in {"native", "dbadmin"}:
        error = DbAdminFatalError if runtime == "dbadmin" else NativePostgresError
        with pytest.raises(error, match="delete migrated analysis Process definition"):
            if runtime == "dbadmin":
                await _run_compiled_reconciler()
            else:
                await dbadmin._move_document_analyses(db)
        await db.refresh(child)
        await db.refresh(parent)
        await db.refresh(call)
        assert not wakes and parent.paused and child.paused and child.status == TaskStatus.DISPATCH
        assert (parent.revision, child.revision) == revisions
        assert call.process_run_id == run_id and call.purpose == "process.document_analysis"
        assert await db.get(LLMDocumentAnalysis, run_id) is None
        await db.execute(text("DROP TRIGGER reject_live_analysis_move ON public.process_definitions"))
        await db.execute(text("DROP FUNCTION public.reject_synthetic_live_analysis_move()"))
        await db.commit()

    # Use the normal registered runner and the original Process content. A paid
    # receipt and a terminal success must not be reinterpreted as retirement failure.
    reconciler = DbAdminReconciler("app.process.move_document_analyses", dbadmin._move_document_analyses)
    async def transfer():
        if runtime == "dbadmin":
            await _run_compiled_reconciler()
        else:
            assert not await run_reconciler(reconciler)

    await transfer()
    await db.refresh(child)
    await db.refresh(parent)
    await db.refresh(call)
    analysis = await db.get(LLMDocumentAnalysis, run_id)
    assert analysis is not None and analysis.status == "success" and analysis.output == run.output
    assert (call.process_run_id, call.purpose, call.cost) == (None, "document.analysis", 0.25)
    assert await db.get(ProcessDefinition, definition_id, populate_existing=True) is None
    assert child.status == TaskStatus.SUCCESS and not parent.paused
    assert (parent.revision, child.revision) == (revisions[0] + 1, revisions[1] + 2)
    assert child.feedback == render_prompt(t("process.await_success", "fr"),
        label="Analyse synthétique", status="success", output='{"answer": "Résultat synthétique", "details": {"n": 2, "ok": true}}')
    expected_wakes = [] if runtime == "dbadmin" else [(parent.id, True)]
    assert wakes == expected_wakes
    await db.commit()
    await transfer()
    assert wakes == expected_wakes
    if runtime == "dbadmin":
        assert await scheduler._claim_specific(parent.id, priority=0) is not None
        assert await scheduler._claim_specific(parent.id, priority=0) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_case", ["pending_amendment", "oldest_authority", "checkpoint_authority", "unrelated_checkpoint"])
async def test_analysis_transfer_uses_frozen_authority_and_applies_pending_instructions(
        dbadmin_db, waiting_run, legacy_case):
    db = dbadmin_db
    run, parent, child = waiting_run
    definition = await _select_legacy_analysis(db, run)
    run_id = run.id
    eligible = ProcessDefinition(service_id=definition.service_id, engine_process_id="galaris:0:document_analysis",
        label="Synthetic independent analysis definition")
    db.add(eligible)
    inferences = []
    unrelated_id = None
    if legacy_case != "pending_amendment":
        run.await_task_id = None
        first = await _related_inference(db, run, {"requester_user_id": 41})
        second = await _related_inference(db, run, {"requester_user_id": 42})
        first.created_at = datetime(2026, 8, 1, tzinfo=timezone.utc)
        second.created_at = datetime(2026, 8, 2, tzinfo=timezone.utc)
        inferences = [first, second]
        if legacy_case == "checkpoint_authority":
            run.engine_metadata = {**run.engine_metadata, "pending_inference": str(second.id)}
        elif legacy_case == "unrelated_checkpoint":
            unrelated = LLMInference(id=uuid4(), request={"process_run_id": str(uuid4()), "purpose": "unrelated"},
                authority={"requester_user_id": 99}, status="completed")
            db.add(unrelated)
            unrelated_id = unrelated.id
            run.engine_metadata = {**run.engine_metadata, "pending_inference": str(unrelated_id)}
    else:
        db.add(TaskAmendment(task_id=parent.id, source_kind="synthetic", source_id="fixture",
            idempotency_key="synthetic-pending-analysis-amendment", disposition="AMEND_CURRENT",
            instruction="Preserve the synthetic instruction after finishing the analysis."))
    await db.commit()
    if unrelated_id is not None:
        with pytest.raises(DbAdminFatalError, match="checkpoint belongs to another Process run"):
            await _run_compiled_reconciler()
        assert await db.get(LLMDocumentAnalysis, run_id, populate_existing=True) is None
        assert await db.get(ProcessRun, run_id, populate_existing=True) is not None
        assert await db.get(ProcessDefinition, eligible.id, populate_existing=True) is not None
        unrelated = await db.get(LLMInference, unrelated_id, populate_existing=True)
        assert unrelated is not None and unrelated.request["purpose"] == "unrelated"
        assert unrelated.request["process_run_id"] is not None
        for inference in inferences:
            await db.refresh(inference)
            assert inference.request["process_run_id"] == str(run_id)
        return
    await _run_compiled_reconciler()
    await db.commit()
    assert await db.get(ProcessDefinition, eligible.id, populate_existing=True) is None
    adopted = await db.get(LLMDocumentAnalysis, run_id)
    assert adopted is not None and adopted.status == "running"
    await db.refresh(parent)
    await db.refresh(child)
    if legacy_case == "pending_amendment":
        assert not parent.paused and child.status == TaskStatus.ERROR
        assert "Analysis moved to document_analysis_get" in child.feedback
        assert "Preserve the synthetic instruction" in parent.objective
        assert (await db.scalar(select(TaskAmendment).where(TaskAmendment.task_id == parent.id))).applied_at is not None
    else:
        assert parent.paused and child.paused
        assert adopted.authority == {"requester_user_id": 42 if legacy_case == "checkpoint_authority" else 41}
        for inference, user in zip(inferences, (41, 42), strict=True):
            await db.refresh(inference)
            assert inference.authority == {"requester_user_id": user}
            assert inference.request == {"process_run_id": None, "purpose": "document.analysis", "keep": ["original"]}
