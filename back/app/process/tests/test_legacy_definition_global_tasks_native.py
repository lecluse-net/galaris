"""Transfer local non-operational Global Tasks without inventing calls or imports."""

from unittest.mock import AsyncMock

import pytest
from sqlalchemy import select, text

from app.process import definition_migration, process_service, registry
from app.process.bpmn import GALARIS, compile_bpmn
from app.process.dbadmin import register_dbadmin
from app.process.models import ProcessDefinitionRevision, ProcessNodeAttempt, ProcessNodeRun, ProcessRun
from app.process.native_engine import NativeProcessEngine
from app.process.tests.test_bpmn_callable_imports import PACKAGE, definition, importing, invokes, process
from app.process.tests.test_bpmn_global_tasks import non_operational_source, script_source
from app.process.tests.test_legacy_definition_calls_native import _call_projection, _store_xml
from app.process.tests.test_legacy_definition_storage_native import KEY, _compile, _sources, _versions
from app.process.tests.test_native_bpmn import finish_run
from core.dbadmin import DbAdminActionStatus, DbAdminRegistry, DbAdminVerdict, orchestrator
from core.dbadmin.models import DbAdminActionRecord
from core.storage import NativeFileStorage, register_storage, reset_storage_registry


CALLER = "synthetic_linear_live"
COMPETITOR = "DocumentStep"


def _projection(graph):
    expected = _call_projection(graph)
    for node, entry in zip(graph.nodes, expected["nodes"], strict=True):
        if node.global_task is not None:
            entry["global_task"] = node.global_task.model_dump()
    return expected


@pytest.mark.parametrize("kind", ["globalTask", "globalManualTask"])
@pytest.mark.parametrize("qualified", [False, True])
def test_native_local_nonoperational_global_task_matches_the_owner_projection(kind, qualified):
    source = non_operational_source(kind)
    if qualified:
        source = source.replace("<definitions ", f'<definitions xmlns:local="{PACKAGE}" ', 1).replace(
            'calledElement="DocumentStep"', 'calledElement="local:DocumentStep"')
    canonical = compile_bpmn(source)
    binding = canonical.node("document").global_task
    assert binding.local and binding.kind == kind and binding.specification is None and binding.script is None
    assert _compile(source) == _projection(canonical)


def test_exact_registered_qname_is_not_rebound_to_a_same_document_global_task():
    source = definition(GALARIS, '<globalTask id="Process_DocumentStep"/>' + process("Main", invokes("Main", "g:Process_DocumentStep")),
        prefixes=f'xmlns:g="{GALARIS}"')
    canonical = compile_bpmn(source)
    assert canonical.node("Main_call").called_process_code == COMPETITOR and canonical.node("Main_call").global_task is None
    assert _compile(source) == _projection(canonical)


def test_global_task_is_not_a_called_process_with_a_named_start_entry():
    source = non_operational_source("globalManualTask").replace("<definitions ", f'<definitions xmlns:g="{GALARIS}" ', 1)
    invalid = source.replace('targetRef="document"/>', 'targetRef="document"><extensionElements>'
        '<g:calledStartEvent>named_start</g:calledStartEvent></extensionElements></sequenceFlow>')
    assert invalid != source
    with pytest.raises(ValueError, match="requires a BPMN sequence flow into a Call Activity"):
        compile_bpmn(invalid)
    assert _compile(invalid) is None


def test_unported_global_scripts_and_imports_are_not_migrated_as_empty_operations():
    script = script_source(local=True)
    assert compile_bpmn(script).node("handover").global_task.script
    assert _compile(script) is None

    external = "urn:synthetic:unavailable-import"
    imported = definition(PACKAGE, importing(external, "child.bpmn") + process("Main", invokes("Main", "ext:Child")),
        prefixes=f'xmlns:ext="{external}"')
    # The Document export only has the primary XML. The owner's syntax
    # model can preserve an unresolved QName, not the missing imported file.
    assert compile_bpmn(imported).node("Main_call").called_element.namespace == external
    assert _compile(imported) is None


@pytest.mark.asyncio
async def test_real_atlas_local_globals_transfer_and_resume_without_a_child_or_task(dbadmin_db, monkeypatch, tmp_path):
    db = dbadmin_db
    records = await _sources(db, mixed=False)
    caller, rival = records
    models = [(caller, non_operational_source("globalTask"), non_operational_source("globalManualTask")),
        (rival, non_operational_source("globalManualTask"), non_operational_source("globalTask"))]
    for record, xml, historic in models:
        await _store_xml(db, record, xml, historic)
    await db.execute(text("UPDATE public.process_definitions SET code=:code,engine_process_id=:code WHERE id=:id"),
        {"id": rival["target"], "code": COMPETITOR})
    db.add(ProcessDefinitionRevision(id=rival["revision"], process_id=caller["target"], revision=29, bpmn_xml="Synthetic collision"))
    await db.flush()
    await db.execute(text("ALTER TABLE public.process_definitions DROP COLUMN bpmn_xml CASCADE"))
    await db.execute(text("DELETE FROM public.dbadmin_actions WHERE key=:key"), {"key": KEY})
    await db.commit()
    before = await _versions(db, records)
    await db.commit()

    contributions = DbAdminRegistry()
    register_dbadmin(contributions)
    actions = DbAdminRegistry()
    actions.register_action(next(action for action in contributions.actions if action.key == KEY))
    monkeypatch.setattr(orchestrator, "_load_contributions", lambda _registry: None)
    monkeypatch.setattr(definition_migration, "transfer_definitions", AsyncMock(
        side_effect=AssertionError("The admitted local Global Tasks must not use the Python migration")))
    failed = await orchestrator.synchronize_database(target_registry=actions)
    assert failed.verdict is DbAdminVerdict.FATAL and failed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(issue.object_name == KEY and "copy a legacy BPMN Process revision: SQLSTATE 23505" in issue.message for issue in failed.issues)
    assert await _versions(db, records) == before
    receipt = await db.get(DbAdminActionRecord, KEY)
    assert receipt is not None and receipt.status == "failed" and receipt.checksum == "process-owned-bpmn-and-history-v1"
    await db.execute(text("DELETE FROM public.process_definition_revisions WHERE id=:id"), {"id": rival["revision"]})
    await db.commit()

    resumed = await orchestrator.synchronize_database(target_registry=actions)
    assert resumed.verdict is DbAdminVerdict.CONVERGED and not resumed.transitions.column_added("process_definitions", "bpmn_xml")
    assert any(action.key == KEY and action.status is DbAdminActionStatus.APPLIED for action in resumed.action_results)
    for record, xml, historic in models:
        row = (await db.execute(text("""SELECT d.document_id,d.bpmn_xml,d.agent_id,d.lock_version,p.global_access,p.group_access,
                g.user_id,g.can_write,h.bpmn_xml,h.author_agent_id,h.created_at,o.content,o.deleted_at,run.launch_snapshot
            FROM public.process_definitions d JOIN public.share_configs p ON p.id=d.share_id
            JOIN public.share_grants g ON g.share_id=p.id AND g.user_id=:recipient
            JOIN public.process_definition_revisions h ON h.id=:revision AND h.process_id=d.id
            JOIN public.documents o ON o.id=:document JOIN public.process_runs run ON run.id=:run AND run.process_id=d.id
            WHERE d.id=:identity"""), {"recipient": record["recipient"], "revision": record["revision"], "document": record["source"],
                "run": record["run"], "identity": record["target"]})).one()
        assert row[:12] == (None, xml, record["agent"], 11, 1, 2, record["recipient"], record["archived"],
            historic, record["agent"], record["date"], xml)
        assert row[12] is not None and row[13] == {"original": ["preserved"]}
    transferred = await _versions(db, records)
    await db.commit()
    replay = await orchestrator.synchronize_database(target_registry=actions)
    assert replay.verdict is DbAdminVerdict.CONVERGED and not replay.action_results
    assert await _versions(db, records) == transferred
    await db.commit()

    reset_storage_registry()
    register_storage(NativeFileStorage(tmp_path, max_bytes=2_000_000))
    try:
        registry.register(NativeProcessEngine())
        launched = [await process_service.start_process(agent_id=caller["agent"], workflow_id=code, input_data={})
            for code in (CALLER, COMPETITOR)]
        registry.register(NativeProcessEngine())
        db.expire_all()
        await process_service.process_start_jobs(engine_code="galaris")
        for receipt, (_, xml, _) in zip(launched, models, strict=True):
            finished = await finish_run(db, receipt.run_id)
            assert finished.status == "success", finished.error_message
            assert finished.launch_snapshot["definition"]["xml"] == xml
            assert finished.launch_snapshot["definition"]["revision"] == 2
            assert (await db.scalars(select(ProcessNodeRun.status).where(
                ProcessNodeRun.run_id == finished.id, ProcessNodeRun.node_key == "document"))).one() == "success"
            assert await db.scalar(select(ProcessRun.id).where(ProcessRun.parent_run_id == finished.id)) is None
            assert await db.scalar(select(ProcessNodeAttempt.task_id).join(ProcessNodeRun).where(
                ProcessNodeRun.run_id == finished.id, ProcessNodeAttempt.task_id.is_not(None))) is None
    finally:
        reset_storage_registry()
